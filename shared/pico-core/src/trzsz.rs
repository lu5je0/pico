//! Text-mode trzsz v1 for terminals. One transfer at a time, no directory,
//! tunnels or remote file-system access. Hosts own the chooser and streams.
#[cfg(feature = "ffi")]
mod ffi;

use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, Decompress, FlushDecompress, Status, write::ZlibEncoder};
// Required wire checksum for trzsz v1. Authentication belongs to SSH.
use md5::{Digest, Md5};
use std::io::Write;

pub const MARK: &[u8] = b"::TRZSZ:TRANSFER:";
pub const MAX_MARK: usize = 128;
pub const REMOTE_END: &str = "远端已结束传输";

#[derive(Debug)]
pub struct Trigger {
    pub mode: u8,
    pub id: Option<String>,
    pub windows: bool,
}
pub fn marker(s: &[u8]) -> Option<Trigger> {
    if s.len() >= MAX_MARK {
        return None;
    }
    let body = std::str::from_utf8(s.strip_prefix(MARK)?)
        .ok()?
        .trim_end_matches('\r');
    let mut fields = body.split(':');
    let mode = match fields.next()?.as_bytes() {
        [c @ (b'R' | b'S' | b'D' | b'F')] => *c,
        _ => return None,
    };
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    let mut version = fields.next()?.split('.');
    if !(0..3).all(|_| version.next().is_some_and(digits)) || version.next().is_some() {
        return None;
    }
    let id = fields.next();
    if id.is_some_and(|id| !digits(id))
        || fields
            .next()
            .is_some_and(|port| port.parse::<u16>().is_err())
        || fields.next().is_some()
    {
        return None;
    }
    let windows = id.is_some_and(|s| s == "1" || (s.len() == 13 && s.ends_with("10")));
    Some(Trigger {
        mode,
        id: id.filter(|s| s.len() >= 13).map(str::to_owned),
        windows,
    })
}

const HEADER: usize = 64 * 1024;
const ENCODED: usize = 16 * 1024 * 1024;
const DECODED: usize = 12 * 1024 * 1024;
pub const BAD: &str = "文件传输协议不匹配";
pub const IO: &str = "文件读写失败";
pub type Result<T> = std::result::Result<T, &'static str>;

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

pub fn filename(name: &str) -> Result<&str> {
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
    Start,
    PickUpload,
    Config,
    Num,
    Name,
    Size,
    PickDownload,
    Data,
    Md5,
}

/// Callbacks are synchronous, except that pick() schedules a dialog and the
/// host answers later with selected(). No path or credential crosses this API.
pub trait Host {
    fn send(&mut self, frame: &[u8]) -> Result<()>;
    fn pick(&mut self, upload: bool, name: &str, total: u64) -> Result<()>;
    fn read(&mut self, dst: &mut [u8]) -> Result<usize>;
    fn write(&mut self, data: &[u8]) -> Result<()>;
    fn commit(&mut self, upload: bool) -> Result<()>;
    fn progress(&mut self, upload: bool, name: &str, done: u64, total: u64) -> Result<()>;
    fn terminal(&mut self, bytes: &[u8]) -> Result<()>;
}

pub struct Protocol {
    mode: u8,
    upload: bool,
    newline: &'static str,
    phase: Phase,
    tmux: bool,
    name: String,
    total: u64,
    done: u64,
    sent: usize,
    block: usize,
    hash: Md5,
    packet: Vec<u8>,
}

impl Protocol {
    pub fn new(mode: u8, windows: bool) -> Self {
        Self {
            mode,
            upload: mode == b'R',
            newline: if windows { "!\n" } else { "\n" },
            phase: Phase::Start,
            tmux: false,
            name: String::new(),
            total: 0,
            done: 0,
            sent: 0,
            block: HEADER,
            hash: Md5::new(),
            packet: Vec::new(),
        }
    }
    pub fn picking(&self) -> bool {
        matches!(self.phase, Phase::PickUpload | Phase::PickDownload)
    }
    pub fn partial(&self) -> bool {
        !self.packet.is_empty()
    }
    pub fn upload(&self) -> bool {
        self.upload
    }
    fn send(&self, host: &mut impl Host, tag: &str, value: impl std::fmt::Display) -> Result<()> {
        host.send(format!("#{tag}:{value}{}", self.newline).as_bytes())
    }
    pub fn start(&mut self, host: &mut impl Host) -> Result<()> {
        check(self.phase == Phase::Start)?;
        match self.mode {
            b'R' => {
                self.phase = Phase::PickUpload;
                host.pick(true, "", 0)
            }
            b'S' => self.confirm(host),
            _ => Err("请使用 trz 或 tsz 传输单个文件"),
        }
    }
    fn confirm(&mut self, host: &mut impl Host) -> Result<()> {
        let act = serde_json::json!({"lang":"rust","version":"1.0.0","confirm":true,
            "protocol":1,"binary":false,"support_dir":false,"newline":self.newline});
        self.send(host, "ACT", encode(act.to_string().as_bytes())?)?;
        self.phase = Phase::Config;
        Ok(())
    }
    pub fn selected(&mut self, name: &str, size: u64, host: &mut impl Host) -> Result<()> {
        match self.phase {
            Phase::PickUpload => {
                check(size <= i64::MAX as u64)?;
                self.name = filename(name)?.to_owned();
                self.total = size;
                self.confirm(host)
            }
            Phase::PickDownload => {
                self.phase = if self.total == 0 {
                    Phase::Md5
                } else {
                    Phase::Data
                };
                self.send(host, "SUCC", self.total)?;
                self.report(host)
            }
            _ => Err(BAD),
        }
    }
    fn report(&self, host: &mut impl Host) -> Result<()> {
        host.progress(self.upload, &self.name, self.done, self.total)
    }

    /// The adapter splits at LF so that bytes after EXIT are returned to the
    /// terminal immediately. A split line retains only one bounded wire block.
    pub fn push(&mut self, part: &[u8], complete: bool, host: &mut impl Host) -> Result<bool> {
        let max = if self.phase == Phase::Data && !self.upload {
            ENCODED
        } else {
            HEADER
        };
        if part.len() > max.saturating_sub(self.packet.len()) {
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
            // Ctrl-C can restore the shell without a protocol failure tag.
            if line[0] == 0x1b {
                let mut visible = line.to_vec();
                visible.push(10);
                host.terminal(&visible)?;
                return Err(REMOTE_END);
            }
            let colon = line.iter().take(10).position(|b| *b == b':').ok_or(BAD)?;
            let (tag, value) = (&line[..colon], &line[colon + 1..]);
            if matches!(tag, b"#fail" | b"#FAIL" | b"#EXIT") {
                return Err(REMOTE_END);
            }
            if self.phase == Phase::Config {
                check(tag == b"#CFG")?;
                let config: serde_json::Value =
                    serde_json::from_slice(&decode(value, HEADER)?).map_err(|_| BAD)?;
                check(config.is_object())?;
                if ["binary", "directory", "fork", "overwrite"]
                    .iter()
                    .any(|k| config.get(*k).is_some_and(|v| !v.is_boolean()))
                    || config.get("protocol").is_some_and(|v| v.as_u64().is_none())
                {
                    return Err(BAD);
                }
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
                if let Some(value) = config.get("bufsize") {
                    let n = value.as_u64().ok_or(BAD)?;
                    self.block = n.min(HEADER as u64) as usize;
                    check(self.block > 0)?;
                }
                self.phase = Phase::Num;
                if self.upload {
                    self.send(host, "NUM", 1)?;
                }
            } else if self.upload {
                check(tag == b"#SUCC")?;
                if self.upload_ack(value, host)? {
                    return Ok(true);
                }
            } else if self.download(tag, value, host)? {
                return Ok(true);
            }
        }
        packet.clear();
        self.packet = packet;
        Ok(false)
    }
    fn upload_ack(&mut self, value: &[u8], host: &mut impl Host) -> Result<bool> {
        match self.phase {
            Phase::Num => {
                check(number(value)? == 1)?;
                self.send(host, "NAME", encode(self.name.as_bytes())?)?;
                self.phase = Phase::Name;
            }
            Phase::Name => {
                filename(std::str::from_utf8(&decode(value, 255)?).map_err(|_| BAD)?)?;
                self.send(host, "SIZE", self.total)?;
                self.phase = Phase::Size;
            }
            Phase::Size | Phase::Data => {
                if self.phase == Phase::Size {
                    check(number(value)? == self.total)?;
                } else {
                    check(number(value)? == self.sent as u64)?;
                    self.done += self.sent as u64;
                }
                self.report(host)?;
                if self.done == self.total {
                    host.commit(true)?;
                    self.send(host, "MD5", encode(&self.hash.clone().finalize())?)?;
                    self.phase = Phase::Md5;
                } else {
                    let n = (self.total - self.done).min(self.block as u64) as usize;
                    let mut chunk = vec![0; n];
                    let n = host.read(&mut chunk)?;
                    check(n > 0 && n <= chunk.len())?;
                    chunk.truncate(n);
                    self.hash.update(&chunk);
                    self.send(host, "DATA", encode(&chunk)?)?;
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
    fn download(&mut self, tag: &[u8], value: &[u8], host: &mut impl Host) -> Result<bool> {
        match (self.phase, tag) {
            (Phase::Num, b"#NUM") => {
                if number(value)? != 1 {
                    return Err("请一次发送一个文件");
                }
                self.send(host, "SUCC", 1)?;
                self.phase = Phase::Name;
            }
            (Phase::Name, b"#NAME") => {
                let name = String::from_utf8(decode(value, 255)?).map_err(|_| BAD)?;
                filename(&name)?;
                self.name = name;
                self.send(host, "SUCC", encode(self.name.as_bytes())?)?;
                self.phase = Phase::Size;
            }
            (Phase::Size, b"#SIZE") => {
                self.total = number(value)?;
                self.phase = Phase::PickDownload;
                host.pick(false, &self.name, self.total)?;
            }
            (Phase::Data, b"#DATA") => {
                let limit = (self.total - self.done).min(DECODED as u64) as usize;

                let n = inflate(value, limit, |block| {
                    host.write(block)?;
                    self.hash.update(block);
                    Ok(())
                })?;
                check(n > 0)?;
                self.done += n as u64;
                self.report(host)?;
                self.send(host, "SUCC", n)?;
                if self.done == self.total {
                    self.phase = Phase::Md5;
                }
            }
            (Phase::Md5, b"#MD5") => {
                let hash = self.hash.clone().finalize();
                if hash.as_slice() != decode(value, 16)? {
                    return Err("下载文件校验失败");
                }
                host.commit(false)?;
                self.send(host, "SUCC", encode(&hash)?)?;
                return Ok(true);
            }
            _ => return Err(BAD),
        }
        Ok(false)
    }

    pub fn success_message(&self) -> String {
        format!(
            "{} {}",
            if self.upload {
                "已上传"
            } else {
                "已接收"
            },
            self.name
        )
    }

    /// Only ask to remove a partial upload once the filename was sent.
    /// Overwrite mode is rejected before disclosing that name.
    pub fn finish(&self, success: bool, host: &mut impl Host) -> Result<()> {
        let (tag, msg) = if success {
            ("EXIT", self.success_message())
        } else if matches!(self.phase, Phase::Start | Phase::PickUpload) {
            ("ACT", r#"{"confirm":false}"#.to_owned())
        } else if self.upload
            && matches!(
                self.phase,
                Phase::Name | Phase::Size | Phase::Data | Phase::Md5
            )
        {
            ("fail", "Stopped and deleted".to_owned())
        } else {
            ("fail", "Stopped".to_owned())
        };
        self.send(host, tag, encode(msg.as_bytes())?)
    }
}

#[cfg(test)]
mod tests;
