//! A pane owns one VT, its PTY and the latest frame. Session events are
//! applied on the UI thread in the order emitted by the transport.
mod clipboard;
pub(crate) use clipboard::PasteSource;
mod copy_mode;
mod echo;
mod file_drop;
pub(crate) mod geometry;
mod ime;
mod input;
mod lifetime;
pub(crate) use lifetime::OpenSessions;
mod links;
mod mouse;
pub(crate) mod notify;
mod paste;
pub(crate) use paste::ImageFilter;
mod program;
pub(crate) use program::{Program, Programs};
mod render;
pub(crate) use render::FrozenPane;
mod transfer;
mod vt;

use crate::{
    config::FONT,
    transport::{Event, ExitReason, JumpLogin, Pty, Relay, RemoteSession, Target},
};
use gpui::{prelude::*, *};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use vt::{CursorKind, Frame, Terminal};

pub const PAPER: u32 = 0x252525;

// Both observers can skip ordinary text up to the first OSC. A trailing
// ESC may be the first byte of an introducer split across PTY reads.
#[derive(Clone, Copy)]
struct OscChunk<'a> {
    bytes: &'a [u8],
    from_osc: &'a [u8],
}

impl<'a> OscChunk<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        static OSC: LazyLock<memchr::memmem::Finder<'static>> =
            LazyLock::new(|| memchr::memmem::Finder::new(b"\x1b]"));
        let start = OSC
            .find(bytes)
            .unwrap_or_else(|| bytes.len() - usize::from(bytes.ends_with(b"\x1b")));
        Self {
            bytes,
            from_osc: &bytes[start..],
        }
    }
}

// An incomplete synchronized update must not stall a broken terminal forever.
const HOLD_LIMIT: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Repaint {
    requested: bool,
    deadline: Option<Instant>,
    timer_running: bool,
    timed_out: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Presentation {
    Ready,
    Waiting,
    StartTimer,
}

impl Repaint {
    fn output(&mut self, held: bool, completed: bool, now: Instant) -> Presentation {
        // A read may contain the end of one frame and the start of the next.
        // A completed epoch still needs a paint even when the mode stayed set.
        if !held || completed {
            self.deadline = None;
            self.timed_out = false;
            return Presentation::Ready;
        }
        if self.timed_out {
            return Presentation::Ready;
        }
        self.deadline.get_or_insert(now + HOLD_LIMIT);
        if std::mem::replace(&mut self.timer_running, true) {
            Presentation::Waiting
        } else {
            Presentation::StartTimer
        }
    }

    fn request(&mut self) -> bool {
        !std::mem::replace(&mut self.requested, true)
    }

    fn begin_paint(&mut self) {
        self.requested = false;
    }
}

pub enum Notice {
    Notification(notify::Command),
    Activate,
    ProgramChanged(Option<Program>),
    LaunchFailed,
    GroupInput,
    Control(crate::transport::control::Request),
    Focus,
    ImeChanged,
    RequestEnglish,
    TitleChanged,
    Changed,
    Closed,
    Found(Vec<RemoteSession>),
    Zoom(f32),
    Wheel(ScrollWheelEvent),
    Paste(PasteSource),
}
pub struct Pane {
    pub target: Target,
    pub profile: Option<String>,
    pub label: String,
    pub id: Option<String>,
    pub multiplex: Option<std::path::PathBuf>,
    pub exit: Option<ExitReason>,
    pub pt: f32,
    pub fallback_font: Option<String>,
    pub insets: Edges<pico_raster::grid::Edge>,
    pub adaptive_background: bool,
    textures: render::Textures,
    glyphs: render::GlyphCache,
    repaint: Repaint,
    pixels: Entity<()>,
    drawn_mouse_mode: bool,
    transfer: Option<transfer::TransferCard>,
    paste_job: Option<paste::Job>,
    last_title: String,
    last_directory: String,
    ssh_lease: Option<(
        crate::transport::mux::Mux,
        crate::transport::control::Response,
    )>,
    vt: Terminal,
    pty: Option<Pty>,
    focus: FocusHandle,
    cell: (f32, f32),
    bounds: Bounds<Pixels>,
    grid_offset: Point<Pixels>,
    pub(crate) presentation_scale: f32,
    // grid is the client's physical PTY offer. The remote canvas can have
    // another aspect ratio while this device is watching the active client.
    grid: (u16, u16, u16, u16),
    grouped: bool,
    viewport: Option<(u16, u16, bool)>,
    selection: Option<(usize, usize)>,
    copy_mode: Option<copy_mode::CopyMode>,
    mouse_press: mouse::Press,
    pub(crate) copy_on_select: bool,
    link_hover: Option<std::ops::Range<usize>>,
    link_press: Option<(Point<Pixels>, links::WebLink)>,
    wheel: mouse::Wheel,
    mouse_hide_wait: f64,
    pointer: mouse::Pointer,
    preedit: String,
    ime: Bounds<Pixels>,
    ime_focused: bool,
    ime_mode: ime::Ime,
    notifications: notify::Decoder,
    frame: Option<Frame>,
    generation: u64,
    // Don't let the login shell draw its first prompt using provisional columns.
    initial_layout: Option<(u16, u16, u16, u16)>,
    early_keys: Vec<u8>,
    echo: echo::Echo,
    owner_window: Option<AnyWindowHandle>,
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
        settings: &crate::config::Preferences,
        cx: &mut Context<Self>,
    ) -> Self {
        let entity = cx.entity_id();
        OpenSessions::track(&target, cx);
        cx.on_release(move |p, cx| {
            OpenSessions::release(entity, p, cx);
            p.textures.release(cx);
        })
        .detach();
        Self {
            textures: render::Textures::default(),
            glyphs: Default::default(),
            repaint: Repaint::default(),
            pixels: cx.new(|_| ()),
            drawn_mouse_mode: false,
            transfer: None,
            paste_job: None,
            last_title: String::new(),
            last_directory: String::new(),
            ssh_lease: None,
            target,
            profile,
            label,
            id: None,
            multiplex: None,
            exit: None,
            pt,
            insets: settings.pane_insets(Edges::default()),
            adaptive_background: settings.adaptive_background,
            fallback_font: settings.fallback_font.clone(),
            vt: Terminal::new(100, 32),
            pty: None,
            focus: cx.focus_handle(),
            cell: (10., 22.),
            bounds: Bounds::default(),
            grid_offset: Point::default(),
            presentation_scale: 1.,
            grid: (100, 32, 10, 22),
            grouped: false,
            viewport: None,
            selection: None,
            copy_mode: None,
            mouse_press: Default::default(),
            copy_on_select: settings.copy_on_select,
            link_hover: None,
            link_press: None,
            wheel: mouse::Wheel::default(),
            mouse_hide_wait: settings.mouse_hide_wait,
            pointer: Default::default(),
            preedit: String::new(),
            ime: Bounds::default(),
            ime_focused: false,
            ime_mode: ime::Ime::default(),
            notifications: Default::default(),
            frame: None,
            generation: 0,
            initial_layout: None,
            early_keys: Vec::new(),
            echo: Default::default(),
            owner_window: None,
            resize_retry: false,
        }
    }
    fn start(&mut self, cx: &mut Context<Self>) {
        self.copy_mode = None;
        self.notifications = Default::default();
        self.grouped = false;
        self.viewport = None;
        self.repaint = Repaint::default();
        self.echo = echo::Echo::default();
        self.last_title.clear();
        self.last_directory.clear();
        self.ssh_lease = None;
        self.paste_job = None;
        self.multiplex = None;
        self.transfer = None;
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
        // A command belongs to this launch only. Do not keep its arguments
        // or the requesting socket in the pane after the worker takes over.
        let mut launch = match &mut self.target {
            Target::Local { launch, .. } => launch.take(),
            _ => None,
        };
        match start {
            Err(e) => {
                if let Some(job) = launch {
                    job.response.error(&format!("{e:#}"));
                    cx.emit(Notice::LaunchFailed);
                    return;
                }
                self.exit = Some(ExitReason::Failed(format!("{e:#}")));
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
            let mut login: Option<JumpLogin> = None;
            while let Ok(first) = rx.recv().await {
                let mut interactive = None;
                if this
                    .update(cx, |p, cx| {
                        if p.generation != generation {
                            return false;
                        }
                        let ime_before = p.ime_enabled();
                        let composing = !p.preedit.is_empty();
                        let epoch = p.vt.sync_epoch();
                        let mut painted = false;
                        let mut force = false;
                        // Drain one bounded burst in wire order without staging a
                        // second Vec. Keep the main thread available for input.
                        let until = Instant::now() + Duration::from_millis(3);
                        let remaining = std::iter::from_fn(|| {
                            if Instant::now() >= until {
                                None
                            } else {
                                rx.try_recv().ok()
                            }
                        });
                        for event in std::iter::once(first).chain(remaining).take(32) {
                            match event {
                                Event::Data(data) => {
                                    if login.as_mut().is_some_and(|auth| !auth.feed(&data)) {
                                        login = None;
                                    }
                                    let chunk = OscChunk::new(&data);
                                    p.observe_notifications(chunk, cx);
                                    p.ime_mode.feed(chunk);
                                    if p.ime_mode.bypass {
                                        p.preedit.clear();
                                    }
                                    let reply = p.feed_terminal(&data, cx);
                                    if !reply.is_empty() && !p.previewing() {
                                        p.raw(&reply);
                                    }
                                    painted = true;
                                }
                                Event::ProgramStarted => {
                                    if let Some(job) = launch.take() {
                                        job.response.reply(
                                            &serde_json::json!({"id": cx.entity_id().as_u64()}),
                                        );
                                    }
                                }
                                Event::Control(request) => cx.emit(Notice::Control(request)),
                                Event::Viewport {
                                    cols,
                                    rows,
                                    owner,
                                    grouped,
                                } => {
                                    p.grouped = grouped;
                                    // Apply before the following snapshot bytes, even in a hidden tab.
                                    if p.vt.resize(cols, rows, p.grid.2, p.grid.3) {
                                        let changed = p.previewing() == owner;
                                        if grouped && changed && owner {
                                            // Clear the outer PTY tag so an identical future
                                            // takeover generates a fresh SIGWINCH.
                                            if let Some(link) = &p.pty {
                                                let (c, r, w, h) = p.physical_grid();
                                                link.resize(c, r, w, h);
                                            }
                                        }
                                        p.viewport = Some((cols, rows, owner));
                                        let reply = p.vt.drain_replies();
                                        if owner && !reply.is_empty() {
                                            p.raw(&reply)
                                        }
                                        force = true;
                                        p.selection = None;
                                        if changed {
                                            cx.emit(Notice::Changed);
                                        }
                                    }
                                }
                                Event::Transfer(event) => {
                                    if matches!(event, crate::transport::Transfer::Pick { .. }) {
                                        p.paste_job = None;
                                    }
                                    p.transfer_event(event, cx)
                                }
                                Event::SshReady(socket) => p.multiplex = Some(socket),
                                Event::Persistent(id, mux) => {
                                    login = JumpLogin::new(&p.target);
                                    p.multiplex = mux;
                                    p.id = Some(id);
                                    cx.emit(Notice::Changed);
                                }
                                Event::Sessions(list) => cx.emit(Notice::Found(list)),
                                Event::Exit(msg) => {
                                    p.paste_job = None;
                                    p.vt.programs.clear();
                                    p.transfer = None;
                                    force = true;
                                    p.pty = None;
                                    if let Some(job) = launch.take() {
                                        job.response.error(&msg.to_string());
                                        cx.emit(Notice::LaunchFailed);
                                    } else {
                                        let failure =
                                            login.take().and_then(|auth| auth.failure(&msg));
                                        p.exit = Some(msg);
                                        if let Some(reason) = failure {
                                            // Release the ended session before replacing its status.
                                            // Enter must re-read the profile and start a fresh login.
                                            OpenSessions::release(cx.entity_id(), p, cx);
                                            p.id = None;
                                            p.multiplex = None;
                                            p.exit = Some(ExitReason::Failed(reason));
                                        }
                                        cx.emit(Notice::Closed);
                                    }
                                }
                            }
                        }
                        // Input routing must not wait for a paint or synchronized output.
                        // Only the last mode in this ordered batch can see the next key.
                        if p.vt.programs.take_changed() {
                            cx.emit(Notice::ProgramChanged(p.vt.programs.get("")));
                        }
                        if p.ime_enabled() != ime_before {
                            cx.emit(Notice::ImeChanged);
                        }
                        if p.ime_mode.take_english() && p.ime_enabled() && !p.previewing() {
                            cx.emit(Notice::RequestEnglish);
                        }
                        if let Some(pty) = p.pty.as_ref() {
                            pty.output_drained();
                        }
                        if painted || force {
                            let held = !force && p.vt.mode(2026);
                            let complete = epoch != p.vt.sync_epoch();
                            let now = Instant::now();
                            match p.repaint.output(held, complete, now) {
                                Presentation::Ready => {
                                    let refresh =
                                        force || complete || (composing && p.preedit.is_empty());
                                    let published = p.publish(refresh, cx);
                                    if published && painted && !force && !held {
                                        let output = if complete {
                                            echo::Output::Synchronized
                                        } else if rx.is_empty() {
                                            echo::Output::Drained
                                        } else {
                                            echo::Output::Queued
                                        };
                                        if p.echo.ready(now, output) {
                                            interactive =
                                                p.owner_window.map(|w| (w, p.focus.clone()));
                                        }
                                    }
                                }
                                Presentation::StartTimer => p.watch_hold(cx),
                                Presentation::Waiting => {}
                            }
                        }
                        true
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
                // Redraw only after the entity borrow and its notifications
                // have finished. Tab moves can change the owning window.
                if let Some((handle, focus)) = interactive {
                    let _ = handle.update(cx, |_, w, cx| {
                        if focus.is_focused(w) && w.is_window_active() {
                            w.present_interactive(cx);
                        }
                    });
                }
                if !rx.is_empty() {
                    // Yield once to the foreground executor without imposing
                    // a millisecond of latency on every queued image burst.
                    let mut yielded = false;
                    std::future::poll_fn(|task| {
                        if std::mem::replace(&mut yielded, true) {
                            std::task::Poll::Ready(())
                        } else {
                            task.waker().wake_by_ref();
                            std::task::Poll::Pending
                        }
                    })
                    .await;
                }
            }
        })
        .detach();
    }
    fn publish(&mut self, force: bool, cx: &mut Context<Self>) -> bool {
        let layout = self.exit.is_some() || self.tracks_mouse() != self.drawn_mouse_mode;
        let title = self.vt.title();
        // OSC 7 can change without an OSC title change. Keep layout independent
        // of process inspection and avoid allocating a path on every repaint.
        let mut buffer = [0; 4096];
        let directory = self.vt.pwd_in(&mut buffer).unwrap_or_default();
        if title != self.last_title || directory != self.last_directory {
            if directory != self.last_directory {
                directory.clone_into(&mut self.last_directory);
            }
            self.last_title = title;
            cx.emit(Notice::TitleChanged);
        }
        // An unchanged image fragment needs neither a paint nor the
        // immediate presentation slot reserved for the completed frame.
        if !force
            && !layout
            && self
                .frame
                .as_ref()
                .is_some_and(|f| self.vt.unchanged_upload(f))
        {
            return false;
        }
        // Snapshot lazily at the next actual paint.
        self.frame = None;
        let first = self.repaint.request();
        if layout {
            cx.notify();
        } else if first {
            App::notify(cx, self.pixels.entity_id());
        }
        true
    }

    fn watch_hold(&self, cx: &mut Context<Self>) {
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let mut delay = HOLD_LIMIT;
            loop {
                Timer::after(delay).await;
                // One watchdog follows consecutive frames. A completed frame
                // needs neither an extra wakeup nor a second redraw.
                let next = this.update(cx, |p, cx| {
                    if generation != p.generation {
                        return None;
                    }
                    if let Some(deadline) = p.repaint.deadline.take() {
                        if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                            p.repaint.deadline = Some(deadline);
                            return Some(remaining);
                        }
                        p.repaint.timed_out = true;
                        p.publish(true, cx);
                    }
                    p.repaint.timer_running = false;
                    None
                });
                let Ok(Some(remaining)) = next else { break };
                delay = remaining;
            }
        })
        .detach();
    }

    /// The confirmed ID (or the explicit recovery request while attaching).
    /// Auto requests can fall back to an ordinary shell, so their proposed
    /// token alone never identifies a persistent session.
    pub fn session_id(&self) -> Option<&str> {
        self.id.as_deref().or_else(|| match &self.target {
            Target::Local {
                relay: Relay::Resume(id),
                ..
            }
            | Target::Ssh {
                relay: Relay::Resume(id),
                ..
            } => Some(id.as_str()),
            Target::Ssh {
                relay: Relay::JoinJump(row),
                ..
            } => Some(&row.id),
            _ => None,
        })
    }
    fn end_request(&self) -> bool {
        matches!(
            self.target,
            Target::Local {
                relay: Relay::End(_),
                ..
            } | Target::Ssh {
                relay: Relay::End(_),
                ..
            }
        )
    }
    // Recreate only the emulator. Do not restart the PTY, detach SSH or
    // send a reset command into the foreground program.
    pub fn reset_screen(&mut self, cx: &mut Context<Self>) {
        self.copy_mode = None;
        self.invalidate_copy_glyphs();
        let (cols, rows) = self.canvas_size();
        self.vt = Terminal::new(cols, rows);
        self.vt.resize(cols, rows, self.grid.2, self.grid.3);
        self.selection = None;
        self.mouse_press = Default::default();
        self.link_press = None;
        self.link_hover = None;
        self.preedit.clear();
        self.enable_ime(cx);
        self.ime_mode = ime::Ime::default();
        self.frame = None;
        self.repaint = Repaint::default();
        self.last_title.clear();
        self.last_directory.clear();
        cx.emit(Notice::ProgramChanged(None));
        cx.emit(Notice::TitleChanged);
        cx.notify();
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if self.exit.is_none() || self.end_request() {
            return;
        }
        let ended = matches!(
            self.exit,
            Some(ExitReason::RemoteEnded | ExitReason::LocalEnded)
        );
        if let Target::Local { relay, .. } | Target::Ssh { relay, .. } = &mut self.target {
            *relay = match self.id.take() {
                _ if matches!(relay, Relay::JoinJump(_)) => relay.clone(),
                None if matches!(relay, Relay::Resume(_)) && !ended => relay.clone(),
                Some(id) if !ended => Relay::Resume(id),
                _ if matches!(relay, Relay::Off) => Relay::Off,
                _ => Relay::Auto(crate::transport::session_id()),
            };
        }
        self.enable_ime(cx);
        self.ime_mode = ime::Ime::default();
        self.vt = Terminal::new(self.grid.0, self.grid.1);
        self.vt
            .resize(self.grid.0, self.grid.1, self.grid.2, self.grid.3);
        OpenSessions::track(&self.target, cx);
        self.start(cx);
        cx.emit(Notice::Changed);
        cx.notify()
    }
    pub fn reported_directory(&self) -> &str {
        &self.last_directory
    }
    pub fn title(&self) -> String {
        let title = &self.last_title;
        if !title.trim().is_empty() {
            return title
                .chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect();
        }
        self.label.clone()
    }
    pub fn register_ssh(
        &mut self,
        link: crate::transport::mux::Mux,
        lease: crate::transport::control::Response,
    ) {
        // Never let a previous shell's OSC 7 become the new host's cwd.
        self.vt.clear_pwd();
        self.last_directory.clear();
        self.ssh_lease = Some((link, lease));
    }

    pub fn ssh_link(&self) -> Option<&crate::transport::mux::Mux> {
        match &self.target {
            Target::Mux { link, .. } => Some(link),
            _ => self
                .ssh_lease
                .as_ref()
                .filter(|(_, lease)| !lease.disconnected())
                .map(|(link, _)| link),
        }
    }

    pub fn ssh_split(&self) -> anyhow::Result<Option<(crate::transport::mux::Mux, PathBuf)>> {
        let Some(link) = self.ssh_link() else {
            return Ok(None);
        };
        let cwd = self
            .vt
            .reported_pwd()
            .ok_or_else(|| anyhow::anyhow!("未收到有效的远端目录，请在 Shell 提示符出现后重试"))?;
        Ok(Some((link.clone(), cwd)))
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        self.pty
            .as_ref()
            .and_then(|p| p.cwd())
            .or_else(|| match &self.target {
                Target::Local { cwd, .. } => cwd.clone(),
                Target::Ssh { .. } | Target::Mux { .. } => None,
            })
    }
    pub fn ime_enabled(&self) -> bool {
        self.copy_mode.is_none() && !self.ime_mode.bypass
    }
    pub fn enable_ime(&mut self, cx: &mut Context<Self>) {
        if self.ime_mode.bypass {
            self.ime_mode.bypass = false;
            cx.emit(Notice::ImeChanged);
        }
    }
    pub fn programs(&self) -> &Programs {
        &self.vt.programs
    }
    pub fn paste_events(&self) -> bool {
        self.vt.mode(5522)
    }
    pub fn kitty_keyboard(&self) -> bool {
        self.vt.kitty_keyboard()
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
    fn physical_grid(&self) -> (u16, u16, u16, u16) {
        let (c, r, w, h) = self.grid;
        (c, r, c.saturating_mul(w), r.saturating_mul(h))
    }
    pub fn follow_input(&self) {
        let (cols, rows, w, h) = self.physical_grid();
        if let Some((w, h)) = pico_core::viewport::group_size(self.grouped, self.previewing(), w, h)
            && let Some(link) = &self.pty
        {
            link.resize(cols, rows, w, h);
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

#[cfg(test)]
mod repaint_tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn coalesces_output_without_losing_following_frames() {
        let mut gate = Repaint::default();
        let now = Instant::now();
        assert_eq!(gate.output(true, false, now), Presentation::StartTimer);
        for _ in 0..38 {
            assert_eq!(gate.output(true, false, now), Presentation::Waiting);
        }
        assert_eq!(gate.output(true, true, now), Presentation::Ready);
        assert!(gate.request());
        assert_eq!(gate.output(false, true, now), Presentation::Ready);
        assert!(!gate.request());
        gate.begin_paint();
        assert!(gate.request());
        assert_eq!(gate.output(true, false, now), Presentation::Waiting);
        assert_eq!(gate.deadline, Some(now + HOLD_LIMIT));
    }
}
