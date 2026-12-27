//! A pane owns one VT, its PTY and the latest frame. Session events are
//! applied on the UI thread in the order emitted by the transport.
mod geometry;
mod input;
mod mouse;
mod render;
mod vt;

use crate::{
    config::FONT,
    transport::{Event, Pty, Relay, RemoteSession, Target},
};
use gpui::{prelude::*, *};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use vt::{CursorKind, Frame, Terminal};

pub const PAPER: u32 = 0x252525;
pub enum Notice {
    Focus,
    Changed,
    Closed,
    Found(Vec<RemoteSession>),
    Zoom(f32),
}
pub struct Pane {
    pub target: Target,
    pub profile: Option<String>,
    pub label: String,
    pub id: Option<String>,
    pub exit: Option<String>,
    pub pt: f32,
    pub padding: f32,
    textures: HashMap<(u32, u64), Arc<RenderImage>>,
    vt: Terminal,
    pty: Option<Pty>,
    focus: FocusHandle,
    cell: (f32, f32),
    bounds: Bounds<Pixels>,
    // grid is the client's physical PTY offer. The remote canvas can have
    // another aspect ratio while this device is watching the active client.
    grid: (u16, u16, u16, u16),
    viewport: Option<(u16, u16, bool)>,
    selection: Option<(usize, usize)>,
    dragging: bool,
    wheel: f32,
    preedit: String,
    ime: Bounds<Pixels>,
    ime_focused: bool,
    frame: Option<Frame>,
    generation: u64,
    // Don't let the login shell draw its first prompt using provisional columns.
    initial_layout: Option<(u16, u16, u16, u16)>,
    early_keys: Vec<u8>,
    resize_retry: bool,
}
impl EventEmitter<Notice> for Pane {}
impl Focusable for Pane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Pane {
    pub fn new(
        target: Target,
        profile: Option<String>,
        label: String,
        pt: f32,
        padding: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|p, cx| {
            for (_, texture) in p.textures.drain() {
                cx.drop_image(texture, None)
            }
        })
        .detach();
        Self {
            textures: HashMap::new(),
            target,
            profile,
            label,
            id: None,
            exit: None,
            pt,
            padding,
            vt: Terminal::new(100, 32),
            pty: None,
            focus: cx.focus_handle(),
            cell: (10., 22.),
            bounds: Bounds::default(),
            grid: (100, 32, 10, 22),
            viewport: None,
            selection: None,
            dragging: false,
            wheel: 0.,
            preedit: String::new(),
            ime: Bounds::default(),
            ime_focused: false,
            frame: None,
            generation: 0,
            initial_layout: None,
            early_keys: Vec::new(),
            resize_retry: false,
        }
    }
    fn start(&mut self, cx: &mut Context<Self>) {
        self.viewport = None;
        self.generation += 1;
        let generation = self.generation;
        let (tx, rx) = async_channel::bounded(32);
        let (cols, rows, w, h) = self.grid;
        self.exit = None;
        self.id = None;
        self.selection = None;
        self.frame = None;
        self.preedit.clear();
        let start = Pty::spawn(
            &self.target,
            cols,
            rows,
            cols.saturating_mul(w),
            rows.saturating_mul(h),
            tx,
        );
        match start {
            Err(e) => {
                self.exit = Some(format!("{e:#}"));
                cx.notify();
                return;
            }
            Ok(p) => self.pty = Some(p),
        }
        if !self.early_keys.is_empty() {
            let keys = std::mem::take(&mut self.early_keys);
            self.raw(&keys);
        }
        cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < 16 {
                    match rx.try_recv() {
                        Ok(x) => batch.push(x),
                        Err(_) => break,
                    }
                }
                if this
                    .update(cx, |p, cx| {
                        if p.generation != generation {
                            return false;
                        }
                        let title = p.vt.title();
                        for event in batch {
                            match event {
                                Event::Data(data) => {
                                    let reply = p.vt.write(&data);
                                    if !reply.is_empty() && !p.previewing() {
                                        p.raw(&reply);
                                    }
                                    p.frame = None;
                                }
                                Event::Viewport { cols, rows, owner } => {
                                    // Apply before the following snapshot bytes, even in a hidden tab.
                                    if p.vt.resize(cols, rows, p.grid.2, p.grid.3) {
                                        let changed = p.previewing() == owner;
                                        p.viewport = Some((cols, rows, owner));
                                        let reply = p.vt.drain_replies();
                                        if owner && !reply.is_empty() {
                                            p.raw(&reply)
                                        }
                                        p.frame = None;
                                        p.selection = None;
                                        if changed {
                                            cx.emit(Notice::Changed);
                                        }
                                    }
                                }
                                Event::Persistent(id) => {
                                    p.id = Some(id);
                                    cx.emit(Notice::Changed);
                                }
                                Event::Sessions(list) => cx.emit(Notice::Found(list)),
                                Event::Exit(msg) => {
                                    p.pty = None;
                                    p.exit = Some(msg);
                                    cx.emit(Notice::Closed);
                                }
                            }
                        }
                        if p.profile.is_none() && p.vt.title() != title {
                            cx.emit(Notice::Changed);
                        }
                        cx.notify();
                        true
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
                if !rx.is_empty() {
                    Timer::after(Duration::from_millis(1)).await;
                }
            }
        })
        .detach();
    }
    fn end_request(&self) -> bool {
        matches!(
            self.target,
            Target::Ssh {
                relay: Relay::End(_),
                ..
            }
        )
    }
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if self.exit.is_none() || self.end_request() {
            return;
        }
        if let Target::Ssh { relay, .. } = &mut self.target {
            *relay = match self.id.take() {
                None if matches!(relay, Relay::Resume(_))
                    && self.exit.as_deref() != Some("远端会话已结束") =>
                {
                    relay.clone()
                }
                Some(id) if self.exit.as_deref() != Some("远端会话已结束") => {
                    Relay::Resume(id)
                }
                _ if matches!(relay, Relay::Off) => Relay::Off,
                _ => Relay::Auto(crate::transport::session_id()),
            }
        }
        self.vt = Terminal::new(self.grid.0, self.grid.1);
        self.vt
            .resize(self.grid.0, self.grid.1, self.grid.2, self.grid.3);
        self.start(cx);
        cx.emit(Notice::Changed);
        cx.notify()
    }
    pub fn title(&self) -> String {
        if self.profile.is_some() {
            return self.label.clone();
        }
        let title = self.vt.title();
        if !title.trim().is_empty() {
            return title
                .chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect();
        }
        self.label.clone()
    }
    pub fn cwd(&self) -> Option<PathBuf> {
        self.pty.as_ref().and_then(|p| p.cwd())
    }
    pub fn app_cursor(&self) -> bool {
        self.vt.mode(1)
    }
    pub fn is_local(&self) -> bool {
        matches!(self.target, Target::Local { .. })
    }
    fn raw(&self, data: &[u8]) {
        if let Some(p) = &self.pty {
            p.write(data)
        }
    }
    pub fn previewing(&self) -> bool {
        matches!(self.viewport, Some((_, _, false)))
    }
    fn canvas_size(&self) -> (u16, u16) {
        self.viewport
            .map(|(c, r, _)| (c, r))
            .unwrap_or((self.grid.0, self.grid.1))
    }
}
