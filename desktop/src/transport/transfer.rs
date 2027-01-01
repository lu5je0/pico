//! Filter local shells and interactive SSH PTYs. Control channels and passive
//! viewers never initiate a transfer or reply to a transfer marker.
mod protocol;
use super::{Event, Transfer};
use protocol::{Session, Wire};
use std::{
    collections::VecDeque,
    path::PathBuf,
    time::{Duration, Instant},
};

use pico_core::zmodem::{MARK, MAX_MARK, REMOTE_END, marker};

// The third byte of ** CAN B is much rarer in text than '*'. Searching
// from byte two gives the candidate's offset directly. A trailing '*' or
// '**' can still be the start of a marker split across reads.
fn marker_candidate(bytes: &[u8]) -> Option<usize> {
    if let Some(tail) = bytes.get(2..)
        && let Some(pos) = memchr::memchr(MARK[2], tail)
    {
        return Some(pos);
    }
    if bytes.ends_with(b"**") {
        Some(bytes.len() - 2)
    } else if bytes.ends_with(b"*") {
        Some(bytes.len() - 1)
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scope {
    Raw,
    Local,
    Remote,
    Shared,
    Viewport,
}

pub(super) struct Filter {
    scope: Scope,
    owner: bool,
    armed: Option<Instant>,
    active: Option<Session>,
    probe: Vec<u8>,
    shown: usize,
    events: Vec<Event>,
}
impl Filter {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            owner: scope != Scope::Viewport,
            armed: None,
            active: None,
            probe: Vec::new(),
            shown: 0,
            events: Vec::new(),
        }
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Event> + '_ {
        self.events.drain(..)
    }
    fn stop(&mut self, error: &str, notify: bool, out: &mut VecDeque<u8>) {
        if let Some(session) = self.active.take() {
            session.finish(
                Some(error),
                notify,
                &mut Wire {
                    pending: out,
                    events: &mut self.events,
                },
            );
        }
    }
    pub fn cancel(&mut self, id: u64, out: &mut VecDeque<u8>) {
        if self.active.as_ref().is_some_and(|s| s.id == id) {
            self.stop("已取消传输", true, out);
        }
    }
    pub fn choose(
        &mut self,
        id: u64,
        path: anyhow::Result<Option<PathBuf>>,
        out: &mut VecDeque<u8>,
    ) {
        let Some(s) = self.active.as_mut().filter(|s| s.id == id && s.picking()) else {
            return;
        };
        let path = match path {
            Ok(Some(path)) => path,
            Ok(None) => return self.stop("已取消传输", true, out),
            Err(e) => return self.stop(&format!("文件选择器出错 · {e:#}"), true, out),
        };
        if let Err(error) = s.choose(
            &path,
            &mut Wire {
                pending: out,
                events: &mut self.events,
            },
        ) {
            self.stop(error, true, out);
        }
    }
    pub fn input(&mut self, data: Vec<u8>, out: &mut VecDeque<u8>) {
        if self.active.is_some() {
            if data.contains(&3) {
                self.stop("已取消传输", true, out);
            }
            return;
        }
        // Relay 1.3.0 lacks ownership reports. Only the tab which submitted
        // a command may handle the subsequent transfer, never a passive peer.
        if self.scope == Scope::Shared && data.iter().any(|c| matches!(c, b'\n' | b'\r')) {
            self.armed = Some(Instant::now());
        }
        if out.is_empty() {
            *out = data.into();
        } else {
            out.extend(data);
        }
    }
    fn close_verified_download(&mut self, eof: bool, out: &mut VecDeque<u8>) {
        if let Some(session) = self.active.take_if(|s| s.ready_to_close(eof)) {
            session.close_download(&mut Wire {
                pending: out,
                events: &mut self.events,
            });
        }
    }
    pub fn remaining(&self) -> Option<Duration> {
        self.active.as_ref().map(Session::remaining)
    }
    pub fn tick(&mut self, out: &mut VecDeque<u8>) {
        self.close_verified_download(false, out);
        if self.active.as_ref().is_some_and(Session::expired) {
            self.stop("文件传输超时", true, out);
        }
    }
    pub fn eof(&mut self, out: &mut VecDeque<u8>) {
        self.close_verified_download(true, out);
        self.stop("连接已关闭", false, out);
        self.probe.drain(..std::mem::take(&mut self.shown));
        if !self.probe.is_empty() {
            self.events
                .push(Event::Data(std::mem::take(&mut self.probe)));
        }
    }

    pub fn event(&mut self, event: Event, out: &mut VecDeque<u8>) {
        match event {
            Event::Data(bytes) if bytes.is_empty() => {}
            Event::Viewport { owner, .. } => {
                self.owner = owner;
                if !owner {
                    if self.active.is_some() {
                        out.clear();
                    }
                    self.stop("会话已由其他终端接管", false, out);
                    self.probe.clear();
                    self.shown = 0;
                }
                self.events.push(event);
            }
            Event::Data(bytes)
                if self.scope != Scope::Raw
                    && self.owner
                    && (self.scope != Scope::Shared
                        || self.active.is_some()
                        || self
                            .armed
                            .is_some_and(|t| t.elapsed() <= Duration::from_secs(10))) =>
            {
                self.feed(bytes, out);
            }
            other => self.events.push(other),
        }
    }

    fn feed(&mut self, mut bytes: Vec<u8>, out: &mut VecDeque<u8>) {
        if !self.probe.is_empty() {
            self.probe.append(&mut bytes);
            bytes = std::mem::take(&mut self.probe);
        }
        let shown = std::mem::take(&mut self.shown);
        if self.active.is_none() {
            let mut offset = 0;
            while let Some(i) = marker_candidate(&bytes[offset..]) {
                let pos = offset + i;
                let tail = &bytes[pos..];
                offset = pos + 1;
                if tail.len() < MAX_MARK {
                    if MARK.starts_with(tail)
                        || tail.starts_with(MARK)
                            && tail[MARK.len()..].iter().all(u8::is_ascii_hexdigit)
                    {
                        self.probe.extend_from_slice(tail);
                        // Keep a copy for fragmented markers without delaying typed stars.
                        self.shown = tail.len().min(2);
                        bytes.truncate(pos + self.shown);
                        break;
                    }
                } else if let Some(mode) = marker(&tail[..MAX_MARK]) {
                    if pos > shown {
                        self.events.push(Event::Data(bytes[shown..pos].to_vec()));
                    }
                    let mut s = Session::new(mode);
                    let mut wire = Wire {
                        pending: out,
                        events: &mut self.events,
                    };
                    self.armed = None;
                    if let Err(err) = s.start(&mut wire) {
                        s.finish(Some(err), true, &mut wire);
                        return;
                    }
                    self.active = Some(s);
                    bytes.drain(..pos + MAX_MARK);
                    break;
                }
            }
        }
        if bytes.is_empty() {
            return;
        }
        let Some(s) = self.active.as_mut() else {
            if bytes.len() > shown {
                if shown != 0 {
                    bytes.drain(..shown);
                }
                self.events.push(Event::Data(bytes));
            }
            return;
        };
        let mut wire = Wire {
            pending: out,
            events: &mut self.events,
        };
        match s.push(&bytes, &mut wire) {
            Ok(false) => {}
            Ok(true) => self.active.take().unwrap().finish(None, true, &mut wire),
            Err(err) => self.stop(err, err != REMOTE_END, out),
        }
    }
}
#[cfg(test)]
mod local_loopback;
#[cfg(test)]
mod tests;
