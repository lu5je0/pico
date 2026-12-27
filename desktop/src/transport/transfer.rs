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

const MARK: &[u8] = b"::TRZSZ:TRANSFER:";
const MAX_MARK: usize = 128;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scope {
    Raw,
    Local,
    Remote,
    Shared,
    Viewport,
}

struct Trigger {
    mode: u8,
    id: Option<String>,
    windows: bool,
}
fn marker(s: &[u8]) -> Option<Trigger> {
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

pub(super) struct Filter {
    scope: Scope,
    owner: bool,
    armed: Option<Instant>,
    active: Option<Session>,
    last_id: Option<String>,
    probe: Vec<u8>,
    shown: usize,
    discard_line: bool,
    draining: Option<Instant>,
    events: Vec<Event>,
}
impl Filter {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            owner: scope != Scope::Viewport,
            armed: None,
            active: None,
            last_id: None,
            probe: Vec::new(),
            shown: 0,
            discard_line: false,
            draining: None,
            events: Vec::new(),
        }
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Event> + '_ {
        self.events.drain(..)
    }
    fn stop(&mut self, error: &str, notify: bool, out: &mut VecDeque<u8>) {
        if let Some(session) = self.active.take() {
            self.discard_line = session.partial();
            self.draining = Some(Instant::now());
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
    pub fn choose(&mut self, id: u64, path: Option<PathBuf>, out: &mut VecDeque<u8>) {
        let Some(s) = self.active.as_mut().filter(|s| s.id == id && s.picking()) else {
            return;
        };
        let Some(path) = path else {
            self.cancel(id, out);
            return;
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
        out.extend(data);
    }
    pub fn tick(&mut self, out: &mut VecDeque<u8>) {
        if self
            .draining
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.draining = None;
            self.discard_line = false;
        }
        if self.active.as_ref().is_some_and(Session::expired) {
            self.stop("文件传输超时", true, out);
        }
    }
    pub fn eof(&mut self, out: &mut VecDeque<u8>) {
        self.stop("连接已关闭", false, out);
        if self.shown < self.probe.len() {
            self.events
                .push(Event::Data(self.probe[self.shown..].to_vec()));
        }
    }

    pub fn event(&mut self, event: Event, out: &mut VecDeque<u8>) {
        match event {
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
                // No extra allocation or copy on ordinary terminal output or
                // the large base64 Kitty graphics packets.
                if self.probe.is_empty()
                    && self.active.is_none()
                    && self.draining.is_none()
                    && !self.discard_line
                    && !bytes.contains(&b':')
                {
                    self.events.push(Event::Data(bytes));
                } else {
                    self.feed(bytes, out);
                }
            }
            other => self.events.push(other),
        }
    }

    fn feed(&mut self, mut bytes: Vec<u8>, out: &mut VecDeque<u8>) {
        let mut pos = 0;
        if !self.probe.is_empty() {
            let mut joined = std::mem::take(&mut self.probe);
            joined.extend_from_slice(&bytes);
            bytes = joined;
            pos = std::mem::take(&mut self.shown);
        }
        let mut scan = 0;
        while pos < bytes.len() {
            if self.discard_line {
                let Some(n) = bytes[pos..].iter().position(|b| *b == b'\n') else {
                    return;
                };
                pos += n + 1;
                scan = pos;
                self.discard_line = false;
                continue;
            }
            if self.draining.is_some() {
                // The next response may have been in flight at cancellation.
                const TAGS: &[&[u8]] = &[b"#DATA:", b"#SUCC:", b"#FAIL:", b"#fail:", b"#EXIT:"];
                let tail = &bytes[pos..];
                if TAGS.iter().any(|tag| tail.starts_with(tag)) {
                    self.discard_line = true;
                    continue;
                }
                if TAGS.iter().any(|tag| tag.starts_with(tail)) {
                    self.probe.extend_from_slice(tail);
                    return;
                }
                self.draining = None;
            }
            if let Some(s) = &mut self.active {
                let tail = &bytes[pos..];
                let n = tail.iter().position(|b| *b == b'\n').unwrap_or(tail.len());
                let complete = n < tail.len();
                pos += n + usize::from(complete);
                scan = pos;
                let mut wire = Wire {
                    pending: out,
                    events: &mut self.events,
                };
                match s.push(&tail[..n], complete, &mut wire) {
                    Ok(false) => {}
                    Ok(true) => self.active.take().unwrap().finish(None, true, &mut wire),
                    Err(error) => {
                        self.stop(error, error != "远端已结束传输", out);
                        self.discard_line = !complete;
                    }
                }
                continue;
            }
            let Some(n) = bytes[scan..].iter().position(|b| *b == b':') else {
                break;
            };
            let at = scan + n;
            scan = at + 1;
            let tail = &bytes[at..];
            if !tail.starts_with(MARK) && !MARK.starts_with(tail) {
                continue;
            }
            let candidate = &tail[..tail.len().min(MAX_MARK)];
            let Some(end) = candidate.iter().position(|b| *b == b'\n') else {
                if tail.len() >= MAX_MARK
                    || (tail.len() > MARK.len()
                        && tail[MARK.len()..].iter().enumerate().any(|(i, b)| {
                            !(b.is_ascii_digit()
                                || matches!(b, b'.' | b':' | b'\r')
                                || (i == 0 && b"SRDF".contains(b)))
                        }))
                {
                    continue;
                }
                // Show punctuation immediately, keeping it only as detector state.
                self.shown = if tail.len() <= 2 {
                    tail.len()
                } else {
                    pos.saturating_sub(at)
                };
                self.probe.extend_from_slice(tail);
                bytes.truncate(at + self.shown);
                break;
            };
            let Some(trigger) = marker(&candidate[..end]) else {
                continue;
            };
            if at > pos {
                self.events.push(Event::Data(bytes[pos..at].to_vec()));
            }
            pos = at + end + 1;
            scan = pos;
            if trigger.id.is_some() && self.last_id == trigger.id {
                continue;
            }
            self.last_id = trigger.id;
            self.armed = None;
            let mut session = Session::new(trigger.mode, trigger.windows);
            let mut wire = Wire {
                pending: out,
                events: &mut self.events,
            };
            match session.start(trigger.mode, &mut wire) {
                Ok(()) => self.active = Some(session),
                Err(err) => session.finish(Some(err), true, &mut wire),
            }
        }
        if pos == 0 && !bytes.is_empty() {
            self.events.push(Event::Data(bytes));
        } else if pos < bytes.len() {
            self.events.push(Event::Data(bytes[pos..].to_vec()));
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod local_loopback;
