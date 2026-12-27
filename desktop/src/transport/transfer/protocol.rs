//! Desktop adapter for the shared protocol. Only a matching dialog supplies
//! a path. A completed download is published atomically, after verification.
use super::{Event, Transfer};
use pico_core::trzsz::{BAD, Host, IO, Protocol, Result, filename};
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

pub(super) struct Wire<'a> {
    pub pending: &'a mut VecDeque<u8>,
    pub events: &'a mut Vec<Event>,
}

#[derive(Default)]
struct Files {
    source: Option<File>,
    target: Option<(NamedTempFile, PathBuf)>,
    progress: Option<Instant>,
}

pub(super) struct Session {
    pub id: u64,
    protocol: Protocol,
    files: Files,
    last: Instant,
}

impl Session {
    pub fn new(mode: u8, windows: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            protocol: Protocol::new(mode, windows),
            files: Files::default(),
            last: Instant::now(),
        }
    }
    pub fn picking(&self) -> bool {
        self.protocol.picking()
    }
    pub fn expired(&self) -> bool {
        self.last.elapsed() >= Duration::from_secs(if self.picking() { 300 } else { 60 })
    }
    pub fn partial(&self) -> bool {
        self.protocol.partial()
    }
    fn drive<T>(
        &mut self,
        w: &mut Wire,
        op: impl FnOnce(&mut Protocol, &mut DesktopHost) -> Result<T>,
    ) -> Result<T> {
        self.last = Instant::now();
        op(
            &mut self.protocol,
            &mut DesktopHost {
                id: self.id,
                files: &mut self.files,
                pending: w.pending,
                events: w.events,
            },
        )
    }
    pub fn start(&mut self, w: &mut Wire) -> Result<()> {
        self.drive(w, |protocol, host| protocol.start(host))
    }
    pub fn choose(&mut self, path: &Path, w: &mut Wire) -> Result<()> {
        if !self.picking() || !path.is_absolute() {
            return Err(BAD);
        }
        let base = filename(
            path.file_name()
                .and_then(|s| s.to_str())
                .ok_or("文件名不是有效的 UTF-8")?,
        )?;
        let size = if self.protocol.upload() {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .map_err(|_| "无法打开所选文件")?;
            let metadata = file.metadata().map_err(|_| IO)?;
            if !metadata.is_file() {
                return Err("请选择普通文件");
            }
            self.files.source = Some(file);
            metadata.len()
        } else {
            if path.symlink_metadata().is_ok() {
                return Err("文件已存在，请另选保存位置");
            }
            let file = tempfile::Builder::new()
                .prefix(".pico-download-")
                .tempfile_in(path.parent().ok_or(IO)?)
                .map_err(|_| "无法创建临时文件")?;
            self.files.target = Some((file, path.to_owned()));
            0
        };
        self.drive(w, |p, host| p.selected(base, size, host))
    }
    pub fn push(&mut self, part: &[u8], complete: bool, w: &mut Wire) -> Result<bool> {
        self.drive(w, |p, host| p.push(part, complete, host))
    }
    pub fn finish(mut self, problem: Option<&str>, reply: bool, w: &mut Wire) {
        let success = problem.is_none();
        if reply {
            let _ = self.drive(w, |p, host| p.finish(success, host));
        }
        w.events.push(Event::Transfer(Transfer::Finished {
            id: self.id,
            success,
            detail: problem.map_or_else(|| self.protocol.success_message(), str::to_owned),
        }));
    }
}

struct DesktopHost<'a> {
    id: u64,
    files: &'a mut Files,
    pending: &'a mut VecDeque<u8>,
    events: &'a mut Vec<Event>,
}
impl Host for DesktopHost<'_> {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.pending.extend(bytes);
        Ok(())
    }
    fn terminal(&mut self, bytes: &[u8]) -> Result<()> {
        self.events.push(Event::Data(bytes.to_vec()));
        Ok(())
    }
    fn pick(&mut self, upload: bool, name: &str, size: u64) -> Result<()> {
        self.events.push(Event::Transfer(Transfer::Pick {
            id: self.id,
            upload,
            name: name.to_owned(),
            size,
        }));
        Ok(())
    }
    fn read(&mut self, dst: &mut [u8]) -> Result<usize> {
        self.files
            .source
            .as_mut()
            .ok_or(IO)?
            .read_exact(dst)
            .map_err(|_| IO)?;
        Ok(dst.len())
    }
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let (file, _) = self.files.target.as_mut().ok_or(IO)?;
        file.write_all(bytes).map_err(|_| IO)
    }
    fn commit(&mut self, upload: bool) -> Result<()> {
        if upload {
            self.files.source = None;
        } else {
            let (file, path) = self.files.target.take().ok_or(IO)?;
            file.as_file().sync_all().map_err(|_| IO)?;
            file.persist_noclobber(path)
                .map_err(|_| "保存失败，目标已存在或不可写")?;
        }
        Ok(())
    }
    fn progress(&mut self, upload: bool, name: &str, done: u64, total: u64) -> Result<()> {
        if done != total
            && self
                .files
                .progress
                .is_some_and(|t| t.elapsed() < Duration::from_millis(80))
        {
            return Ok(());
        }
        self.files.progress = Some(Instant::now());
        self.events.push(Event::Transfer(Transfer::Progress {
            id: self.id,
            upload,
            name: name.to_owned(),
            done,
            total,
        }));
        Ok(())
    }
}
