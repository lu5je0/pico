//! Desktop adapter for the shared protocol. Only a matching dialog supplies
//! a path. A completed download is published atomically, after verification.
use super::{Event, Transfer};
use pico_core::zmodem::{Host, IO, Protocol, Result, filename};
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
    saved: Option<PathBuf>,
    progress: Option<Instant>,
    speed: Speed,
}

#[derive(Default)]
struct Speed {
    start: Option<Instant>,
    samples: VecDeque<(Instant, u64)>,
}

impl Speed {
    // Sample in the transport thread, after the save dialog. UI scheduling
    // and the final handshake do not change the measured payload rate.
    fn sample(&mut self, now: Instant, done: u64, total: u64) -> Option<u64> {
        let start = *self.start.get_or_insert(now);
        while self
            .samples
            .get(1)
            .is_some_and(|(t, _)| now.duration_since(*t) >= Duration::from_secs(1))
        {
            self.samples.pop_front();
        }
        let (since, before) = if done == total {
            (start, 0)
        } else {
            self.samples.front().copied().unwrap_or((start, 0))
        };
        self.samples.push_back((now, done));
        let secs = now.duration_since(since).as_secs_f64();
        (secs > 0.0 && done > 0).then(|| (done.saturating_sub(before) as f64 / secs).round() as u64)
    }
}

pub(super) struct Session {
    pub id: u64,
    protocol: Protocol,
    files: Files,
    last: Instant,
}

impl Session {
    pub fn new(mode: u8) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            protocol: Protocol::new(mode),
            files: Files::default(),
            last: Instant::now(),
        }
    }
    pub fn picking(&self) -> bool {
        self.protocol.picking()
    }
    pub fn ready_to_close(&self, eof: bool) -> bool {
        self.protocol.awaiting_close() && (eof || self.last.elapsed() >= Duration::from_secs(2))
    }
    pub fn close_download(mut self, w: &mut Wire) {
        let problem = self.drive(w, |p, host| p.close_download(host)).err();
        self.finish(problem, false, w);
    }
    fn timeout(&self) -> Duration {
        Duration::from_secs(if self.picking() { 300 } else { 60 })
    }
    pub fn expired(&self) -> bool {
        self.last.elapsed() >= self.timeout()
    }
    pub fn remaining(&self) -> Duration {
        let timeout = if self.protocol.awaiting_close() {
            Duration::from_secs(2)
        } else {
            self.timeout()
        };
        timeout.saturating_sub(self.last.elapsed())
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
        if !path.is_absolute() {
            return Err("请选择绝对路径");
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
    pub fn push(&mut self, part: &[u8], w: &mut Wire) -> Result<bool> {
        self.drive(w, |p, host| p.push(part, host))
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
            saved: self.files.saved.filter(|_| success),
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
            file.persist_noclobber(&path)
                .map_err(|_| "保存失败，目标已存在或不可写")?;
            self.files.saved = Some(path);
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
        let now = Instant::now();
        self.files.progress = Some(now);
        let bytes_per_second = self.files.speed.sample(now, done, total);
        self.events.push(Event::Transfer(Transfer::Progress {
            id: self.id,
            upload,
            name: name.to_owned(),
            done,
            total,
            bytes_per_second,
        }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_publication_never_offers_the_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("taken.txt");
        let mut session = Session::new(b'S');
        session.files.target = Some((NamedTempFile::new_in(dir.path()).unwrap(), path.clone()));
        std::fs::write(&path, "existing").unwrap();
        let mut wire = Wire {
            pending: &mut VecDeque::new(),
            events: &mut Vec::new(),
        };
        let error = session
            .drive(&mut wire, |_, host| host.commit(false))
            .unwrap_err();
        session.finish(Some(error), false, &mut wire);
        assert!(matches!(
            wire.events.as_slice(),
            [Event::Transfer(Transfer::Finished {
                success: false,
                saved: None,
                ..
            })]
        ));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "existing");
    }

    #[test]
    fn rate_uses_recent_bytes_then_total_average() {
        let mut speed = Speed::default();
        let t = Instant::now();
        assert_eq!(speed.sample(t, 0, 8192), None);
        assert_eq!(
            speed.sample(t + Duration::from_millis(500), 1024, 8192),
            Some(2048)
        );
        assert_eq!(
            speed.sample(t + Duration::from_millis(1500), 5120, 8192),
            Some(4096)
        );
        assert_eq!(
            speed.sample(t + Duration::from_secs(2), 8192, 8192),
            Some(4096)
        );
        assert_eq!(Speed::default().sample(t, 0, 0), None);
    }
}
