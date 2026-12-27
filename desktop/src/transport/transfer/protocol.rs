//! Single-file, text-mode trzsz v1. All local paths come from a matching
//! file-dialog response. Remote names are display suggestions only.
use super::{Event, Transfer};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, Decompress, FlushDecompress, Status, write::ZlibEncoder};
// Required wire checksum for trzsz v1. Authentication belongs to SSH.
use md5::{Digest, Md5};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const HEADER: usize = 64 * 1024;
const ENCODED: usize = 16 * 1024 * 1024;
const DECODED: usize = 12 * 1024 * 1024;
const BAD: &str = "文件传输协议不匹配";
const IO: &str = "文件读写失败";
type Result<T> = std::result::Result<T, &'static str>;

fn check(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(BAD) }
}
fn number(value: &[u8]) -> Result<u64> {
    check(!value.is_empty() && value.len() <= 19 && value.iter().all(u8::is_ascii_digit))?;
    let n = std::str::from_utf8(value)
        .map_err(|_| BAD)?
        .parse::<u64>()
        .map_err(|_| BAD)?;
    check(n <= i64::MAX as u64)?;
    Ok(n)
}

fn filename(name: &str) -> Result<&str> {
    if name.trim().is_empty()
        || matches!(name, "." | "..")
        || name.len() > 255
        || name.chars().any(|c| {
            c.is_control()
                || matches!(c,
          '/'|'\\'|':'|'\u{ad}'|'\u{600}'..='\u{605}'|'\u{61c}'|'\u{6dd}'|'\u{70f}'|
          '\u{890}'..='\u{891}'|'\u{8e2}'|'\u{180e}'|'\u{200b}'..='\u{200f}'|
          '\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'|'\u{fff9}'..='\u{fffb}'|
          '\u{110bd}'|'\u{110cd}'|'\u{13430}'..='\u{1343f}'|'\u{1bca0}'..='\u{1bca3}'|
          '\u{1d173}'..='\u{1d17a}'|'\u{e0001}'|'\u{e0020}'..='\u{e007f}')
        })
    {
        return Err("文件名无效或包含路径");
    }
    Ok(name)
}
fn encode(data: &[u8]) -> Result<String> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
    z.write_all(data).map_err(|_| BAD)?;
    Ok(STANDARD.encode(z.finish().map_err(|_| BAD)?))
}
fn inflate(
    value: &[u8],
    max: usize,
    mut consume: impl FnMut(&[u8]) -> Result<()>,
) -> Result<usize> {
    let data = STANDARD.decode(value).map_err(|_| BAD)?;
    let mut z = Decompress::new(true);
    let mut buffer = [0u8; 32768];
    loop {
        let start = z.total_in() as usize;
        let before = z.total_out() as usize;
        let status = z
            .decompress(&data[start..], &mut buffer, FlushDecompress::None)
            .map_err(|_| BAD)?;
        let size = z.total_out() as usize;
        check(size <= max)?;
        if size > before {
            consume(&buffer[..size - before])?;
        }
        if status == Status::StreamEnd {
            check(z.total_in() as usize == data.len())?;
            return Ok(size);
        }
        check(size > before || z.total_in() as usize > start)?;
    }
}
fn decode(value: &[u8], max: usize) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    inflate(value, max, |part| {
        result.extend_from_slice(part);
        Ok(())
    })?;
    Ok(result)
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    PickUpload,
    Config,
    Num,
    Name,
    Size,
    PickDownload,
    Data,
    Md5,
}
struct Download {
    file: NamedTempFile,
    path: PathBuf,
}
pub(super) struct Session {
    pub id: u64,
    upload: bool,
    newline: &'static str,
    phase: Phase,
    tmux: bool,
    source: Option<File>,
    target: Option<Download>,
    name: String,
    total: u64,
    done: u64,
    sent: usize,
    block: usize,
    hash: Md5,
    packet: Vec<u8>,
    last: Instant,
    progress: Option<Instant>,
}

pub(super) struct Wire<'a> {
    pub pending: &'a mut VecDeque<u8>,
    pub events: &'a mut Vec<Event>,
}

impl Session {
    pub fn new(mode: u8, windows: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            upload: mode == b'R',
            newline: if windows { "!\n" } else { "\n" },
            phase: Phase::PickUpload,
            tmux: false,
            source: None,
            target: None,
            name: String::new(),
            total: 0,
            done: 0,
            sent: 0,
            block: HEADER,
            hash: Md5::new(),
            packet: Vec::new(),
            last: Instant::now(),
            progress: None,
        }
    }
    pub fn picking(&self) -> bool {
        matches!(self.phase, Phase::PickUpload | Phase::PickDownload)
    }
    pub fn expired(&self) -> bool {
        self.last.elapsed() >= Duration::from_secs(if self.picking() { 300 } else { 60 })
    }
    pub fn partial(&self) -> bool {
        !self.packet.is_empty()
    }
    fn send(&self, w: &mut Wire, tag: &str, value: impl std::fmt::Display) {
        w.pending
            .extend(format!("#{tag}:{value}{}", self.newline).bytes());
    }
    fn ask(&self, w: &mut Wire) {
        w.events.push(Event::Transfer(Transfer::Pick {
            id: self.id,
            upload: self.upload,
            name: self.name.clone(),
            size: self.total,
        }));
    }
    pub fn start(&mut self, mode: u8, w: &mut Wire) -> Result<()> {
        match mode {
            b'R' => {
                self.ask(w);
                Ok(())
            }
            b'S' => self.confirm(w),
            _ => Err("请使用 trz 或 tsz 传输单个文件"),
        }
    }
    fn confirm(&mut self, w: &mut Wire) -> Result<()> {
        let act = serde_json::json!({"lang":"rust","version":"1.0.0","confirm":true,
            "protocol":1,"binary":false,"support_dir":false,"newline":self.newline});
        self.send(w, "ACT", encode(act.to_string().as_bytes())?);
        self.phase = Phase::Config;
        Ok(())
    }
    pub fn choose(&mut self, path: &Path, w: &mut Wire) -> Result<()> {
        self.last = Instant::now();
        check(path.is_absolute())?;
        let base = filename(
            path.file_name()
                .and_then(|s| s.to_str())
                .ok_or("文件名不是有效的 UTF-8")?,
        )?;
        if self.phase == Phase::PickUpload {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .map_err(|_| "无法打开所选文件")?;
            let metadata = file.metadata().map_err(|_| IO)?;
            if !metadata.is_file() {
                return Err("请选择普通文件");
            }
            self.total = metadata.len();
            self.name = base.to_owned();
            self.source = Some(file);
            self.confirm(w)?;
        } else if self.phase == Phase::PickDownload {
            if path.symlink_metadata().is_ok() {
                return Err("文件已存在，请另选保存位置");
            }
            let file = tempfile::Builder::new()
                .prefix(".pico-download-")
                .tempfile_in(path.parent().ok_or(IO)?)
                .map_err(|_| "无法创建临时文件")?;
            self.target = Some(Download {
                file,
                path: path.to_owned(),
            });
            self.phase = if self.total == 0 {
                Phase::Md5
            } else {
                Phase::Data
            };
            self.send(w, "SUCC", self.total);
            self.report(w);
        } else {
            return Err(BAD);
        }
        Ok(())
    }

    pub fn push(&mut self, part: &[u8], complete: bool, w: &mut Wire) -> Result<bool> {
        self.last = Instant::now();
        let max = if self.phase == Phase::Data && !self.upload {
            ENCODED
        } else {
            HEADER
        };
        if self.packet.len() + part.len() > max {
            return Err("传输块过大");
        }
        self.packet.extend_from_slice(part);
        if !complete {
            return Ok(false);
        }
        let mut packet = std::mem::take(&mut self.packet);
        while packet
            .last()
            .is_some_and(|b| *b == b'\r' || (self.newline.len() == 2 && *b == b'!'))
        {
            packet.pop();
        }
        let mut line = packet.as_slice();
        if (self.tmux || self.phase == Phase::Config) && !line.starts_with(b"#") {
            if let Some(start) = line.iter().rposition(|b| *b == b'#') {
                line = &line[start..];
            }
        }
        if !line.is_empty() {
            let colon = line.iter().take(10).position(|b| *b == b':').ok_or(BAD)?;
            let (tag, value) = (&line[..colon], &line[colon + 1..]);
            if matches!(tag, b"#fail" | b"#FAIL" | b"#EXIT") {
                return Err("远端已结束传输");
            }
            if self.phase == Phase::Config {
                check(tag == b"#CFG")?;
                let config: serde_json::Value =
                    serde_json::from_slice(&decode(value, HEADER)?).map_err(|_| BAD)?;
                check(config.is_object())?;
                if ["binary", "directory", "fork"]
                    .iter()
                    .any(|k| config[*k].as_bool() == Some(true))
                    || config.get("client_files").is_some()
                    || config["protocol"].as_u64().unwrap_or(1) > 1
                {
                    return Err("仅支持普通单文件传输");
                }
                if self.upload && config["overwrite"].as_bool() == Some(true) {
                    return Err("为避免覆盖，请使用不带 -y 的 trz");
                }
                self.tmux = config["tmux_output_junk"].as_bool().unwrap_or(false);
                if let Some(n) = config["bufsize"].as_u64() {
                    self.block = n.min(HEADER as u64) as usize;
                    check(self.block > 0)?;
                }
                self.phase = Phase::Num;
                if self.upload {
                    self.send(w, "NUM", 1);
                }
            } else if self.upload {
                check(tag == b"#SUCC")?;
                if self.upload_ack(value, w)? {
                    return Ok(true);
                }
            } else if self.download(tag, value, w)? {
                return Ok(true);
            }
        }
        packet.clear();
        self.packet = packet;
        Ok(false)
    }
    fn upload_ack(&mut self, value: &[u8], w: &mut Wire) -> Result<bool> {
        match self.phase {
            Phase::Num => {
                check(number(value)? == 1)?;
                self.send(w, "NAME", encode(self.name.as_bytes())?);
                self.phase = Phase::Name;
            }
            Phase::Name => {
                filename(std::str::from_utf8(&decode(value, 255)?).map_err(|_| BAD)?)?;
                self.send(w, "SIZE", self.total);
                self.phase = Phase::Size;
            }
            Phase::Size | Phase::Data => {
                if self.phase == Phase::Size {
                    check(number(value)? == self.total)?;
                } else {
                    check(number(value)? == self.sent as u64)?;
                    self.done += self.sent as u64;
                }
                self.report(w);
                if self.done == self.total {
                    self.source = None;
                    self.send(w, "MD5", encode(&self.hash.clone().finalize())?);
                    self.phase = Phase::Md5;
                } else {
                    let n = (self.total - self.done).min(self.block as u64) as usize;
                    let mut chunk = vec![0; n];
                    self.source
                        .as_mut()
                        .ok_or(IO)?
                        .read_exact(&mut chunk)
                        .map_err(|_| IO)?;
                    self.hash.update(&chunk);
                    self.send(w, "DATA", encode(&chunk)?);
                    self.sent = n;
                    self.phase = Phase::Data;
                }
            }
            Phase::Md5 => {
                if self.hash.clone().finalize().as_slice() != decode(value, 16)? {
                    return Err("上传文件校验失败");
                }
                return Ok(true);
            }
            _ => return Err(BAD),
        }
        Ok(false)
    }
    fn download(&mut self, tag: &[u8], value: &[u8], w: &mut Wire) -> Result<bool> {
        match (self.phase, tag) {
            (Phase::Num, b"#NUM") => {
                if number(value)? != 1 {
                    return Err("请一次发送一个文件");
                }
                self.send(w, "SUCC", 1);
                self.phase = Phase::Name;
            }
            (Phase::Name, b"#NAME") => {
                let name = String::from_utf8(decode(value, 255)?).map_err(|_| BAD)?;
                filename(&name)?;
                self.name = name;
                self.send(w, "SUCC", encode(self.name.as_bytes())?);
                self.phase = Phase::Size;
            }
            (Phase::Size, b"#SIZE") => {
                self.total = number(value)?;
                self.phase = Phase::PickDownload;
                self.ask(w);
            }
            (Phase::Data, b"#DATA") => {
                let limit = (self.total - self.done).min(DECODED as u64) as usize;
                let dest = &mut self.target.as_mut().ok_or(IO)?.file;
                let n = inflate(value, limit, |block| {
                    dest.write_all(block).map_err(|_| IO)?;
                    self.hash.update(block);
                    Ok(())
                })?;
                check(n > 0)?;
                self.done += n as u64;
                self.report(w);
                self.send(w, "SUCC", n);
                if self.done == self.total {
                    self.phase = Phase::Md5;
                }
            }
            (Phase::Md5, b"#MD5") => {
                let hash = self.hash.clone().finalize();
                if hash.as_slice() != decode(value, 16)? {
                    return Err("下载文件校验失败");
                }
                let dest = self.target.take().ok_or(IO)?;
                dest.file.as_file().sync_all().map_err(|_| IO)?;
                dest.file
                    .persist_noclobber(dest.path)
                    .map_err(|_| "保存失败，目标已存在或不可写")?;
                self.send(w, "SUCC", encode(&hash)?);
                return Ok(true);
            }
            _ => return Err(BAD),
        }
        Ok(false)
    }
    fn report(&mut self, w: &mut Wire) {
        if self.done != self.total
            && self
                .progress
                .is_some_and(|t| t.elapsed() < Duration::from_millis(80))
        {
            return;
        }
        self.progress = Some(Instant::now());
        w.events.push(Event::Transfer(Transfer::Progress {
            id: self.id,
            upload: self.upload,
            name: self.name.clone(),
            done: self.done,
            total: self.total,
        }));
    }
    pub fn finish(self, problem: Option<&str>, reply: bool, w: &mut Wire) {
        let detail = if let Some(error) = problem {
            error.to_owned()
        } else {
            format!(
                "{} {}",
                if self.upload {
                    "已上传"
                } else {
                    "已接收"
                },
                self.name
            )
        };
        if reply {
            let (tag, msg) = if problem.is_none() {
                ("EXIT", detail.as_str())
            } else if self.phase == Phase::PickUpload {
                ("ACT", r#"{"confirm":false}"#)
            } else if self.upload
                && matches!(
                    self.phase,
                    Phase::Name | Phase::Size | Phase::Data | Phase::Md5
                )
            {
                // Only clean up a partial file created by this upload. We
                // rejected overwrite mode before disclosing the filename.
                ("fail", "Stopped and deleted")
            } else {
                ("fail", "Stopped")
            };
            if let Ok(payload) = encode(msg.as_bytes()) {
                self.send(w, tag, payload);
            }
        }
        w.events.push(Event::Transfer(Transfer::Finished {
            id: self.id,
            success: problem.is_none(),
            detail,
        }));
    }
}
