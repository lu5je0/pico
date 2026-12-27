use crate::{
    config::FONT,
    transport::{Event, Pty, Relay, RemoteSession, Target},
    vt::{Frame, Terminal},
};
use gpui::{prelude::*, *};
use std::{collections::HashMap, ops::Range, path::PathBuf, sync::Arc, time::Duration};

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
    grid: (u16, u16, u16, u16),
    selection: Option<(usize, usize)>,
    dragging: bool,
    wheel: f32,
    preedit: String,
    ime: Bounds<Pixels>,
    frame: Option<Frame>,
    generation: u64,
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
        let mut p = Self {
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
            selection: None,
            dragging: false,
            wheel: 0.,
            preedit: String::new(),
            ime: Bounds::default(),
            frame: None,
            generation: 0,
        };
        p.start(cx);
        p
    }
    fn start(&mut self, cx: &mut Context<Self>) {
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
                                    if !reply.is_empty() {
                                        p.raw(&reply);
                                    }
                                    p.frame = None;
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
    pub fn send(&mut self, data: &[u8], cx: &mut Context<Self>) {
        if data.is_empty() {
            return;
        }
        self.vt.bottom();
        self.selection = None;
        self.frame = None;
        self.raw(data);
        cx.notify()
    }
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace('\x1b', "").replace("\r\n", "\n");
            let text = if self.vt.mode(2004) {
                format!("\x1b[200~{text}\x1b[201~")
            } else {
                text.replace('\n', "\r")
            };
            self.send(text.as_bytes(), cx)
        }
    }
    pub fn visible(&mut self) -> String {
        let f = self.frame.get_or_insert_with(|| self.vt.frame());
        selected(f, 0, f.cells.len().saturating_sub(1))
    }
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some((a, b)) = self.selection {
            let f = self.frame.get_or_insert_with(|| self.vt.frame());
            let text = selected(f, a.min(b), a.max(b));
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
        }
    }
    fn index(&self, pt: Point<Pixels>) -> usize {
        let x = (f32::from(pt.x - self.bounds.left()) / self.cell.0)
            .floor()
            .clamp(0., self.grid.0 as f32 - 1.) as usize;
        let y = (f32::from(pt.y - self.bounds.top()) / self.cell.1)
            .floor()
            .clamp(0., self.grid.1 as f32 - 1.) as usize;
        y * self.grid.0 as usize + x
    }
    fn report(&self, pt: Point<Pixels>, button: u8, up: bool) -> bool {
        if !(self.vt.mode(1000) || self.vt.mode(1002) || self.vt.mode(1003)) {
            return false;
        }
        let i = self.index(pt);
        let cols = self.grid.0 as usize;
        let (x, y) = (i % cols + 1, i / cols + 1);
        if self.vt.mode(1006) {
            let end = if up { 'm' } else { 'M' };
            self.raw(format!("\x1b[<{button};{x};{y}{end}").as_bytes());
        } else {
            self.raw(&[
                27,
                91,
                77,
                32 + if up { 3 } else { button },
                (x + 32).min(255) as u8,
                (y + 32).min(255) as u8,
            ])
        }
        true
    }
    fn down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(w);
        cx.emit(Notice::Focus);
        let code = match e.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            _ => 2,
        };
        if !e.modifiers.shift && self.report(e.position, code, false) {
            self.dragging = false;
            return;
        }
        if code != 0 {
            self.paste(cx);
            return;
        }
        let idx = self.index(e.position);
        self.dragging = true;
        self.selection = Some((idx, idx));
        if e.click_count >= 2 {
            let f = self.frame.get_or_insert_with(|| self.vt.frame());
            let width = f.cols as usize;
            let l = idx / width * width;
            let r = l + width - 1;
            let (mut a, mut b) = (idx, idx);
            if e.click_count == 2 {
                let word = |i: usize| {
                    f.cells
                        .get(i)
                        .is_some_and(|c| !c.text.trim().is_empty() || c.flags & 16 != 0)
                };
                while a > l && word(a - 1) {
                    a -= 1
                }
                while b < r && word(b + 1) {
                    b += 1
                }
            } else {
                a = l;
                b = r
            }
            self.selection = Some((a, b));
            self.dragging = false;
        }
        cx.notify()
    }
    fn moved(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging && e.dragging() {
            if let Some((start, _)) = self.selection {
                self.selection = Some((start, self.index(e.position)));
                cx.notify()
            }
        } else if !e.modifiers.shift && (self.vt.mode(1003) || e.dragging() && self.vt.mode(1002)) {
            self.report(e.position, if e.dragging() { 32 } else { 35 }, false);
        }
    }
    fn up(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let code = match e.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            _ => 2,
        };
        if !self.dragging && !e.modifiers.shift {
            self.report(e.position, code, true);
        }
        if self.dragging && self.selection.is_some_and(|(a, b)| a == b) {
            self.selection = None;
        }
        self.dragging = false;
        cx.notify()
    }
    fn scroll(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let d = f32::from(e.delta.pixel_delta(px(self.cell.1)).y) / self.cell.1;
        if e.modifiers.control {
            if d != 0. {
                cx.emit(Notice::Zoom(d.signum()))
            }
            return;
        }
        self.wheel += d;
        let n = self.wheel.trunc() as i32;
        self.wheel -= n as f32;
        if n == 0 {
            return;
        }
        let count = n.unsigned_abs().min(80);
        let btn = if n > 0 { 64 } else { 65 };
        if !e.modifiers.shift && self.report(e.position, btn, false) {
            for _ in 1..count {
                self.report(e.position, btn, false);
            }
        } else if self.vt.mode(1049) || self.vt.mode(47) {
            for _ in 0..count {
                self.raw(if n > 0 { b"\x1b[A" } else { b"\x1b[B" })
            }
        } else {
            self.vt.scroll(n);
            self.selection = None;
            self.frame = None;
            cx.notify()
        }
    }
    fn paint(&mut self, area: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
        let zoom = w.scale_factor().max(1.);
        let snap = |n: f32| (n * zoom).round() / zoom;
        let fs = self.pt * 96. / 72.;
        let (cw, ch) = (snap(fs * 0.6).max(1.), snap(fs * 1.34).max(1.));
        let cols = (f32::from(area.size.width) / cw).floor().clamp(2., 512.) as u16;
        let rows = (f32::from(area.size.height) / ch).floor().clamp(1., 512.) as u16;
        let dims = (
            cols,
            rows,
            (cw * zoom).round() as u16,
            (ch * zoom).round() as u16,
        );
        self.bounds = area;
        self.cell = (cw, ch);
        if self.grid != dims {
            self.grid = dims;
            self.vt.resize(cols, rows, dims.2, dims.3);
            if let Some(p) = self.pty.as_ref() {
                p.resize(
                    cols,
                    rows,
                    cols.saturating_mul(dims.2),
                    rows.saturating_mul(dims.3),
                );
            }
            self.frame = None;
            self.selection = None
        }
        let focused = self.focus.is_focused(w);
        let frame = self.frame.get_or_insert_with(|| self.vt.frame());
        let cursor = frame.cursor;
        if !self.textures.is_empty() {
            let current = frame
                .images
                .iter()
                .map(|i| (i.id, i.number))
                .collect::<std::collections::HashSet<_>>();
            self.textures.retain(|key, texture| {
                if current.contains(key) {
                    true
                } else {
                    cx.drop_image(texture.clone(), Some(w));
                    false
                }
            });
        }
        let mut images = |window: &mut Window, lo: i32, hi: i32| {
            for img in &frame.images {
                if img.z < lo || img.z > hi {
                    continue;
                }
                let key = (img.id, img.number);
                if let std::collections::hash_map::Entry::Vacant(slot) = self.textures.entry(key) {
                    let mut pixels = img.rgba.to_vec();
                    for px in pixels.chunks_exact_mut(4) {
                        px.swap(0, 2);
                    }
                    let Some(buf) =
                        image::RgbaImage::from_raw(img.image_width, img.image_height, pixels)
                    else {
                        continue;
                    };
                    slot.insert(Arc::new(RenderImage::new([image::Frame::new(buf)])));
                }
                let origin = area.origin + point(px(img.x as f32 / zoom), px(img.y as f32 / zoom));
                let size = size(px(img.width as f32 / zoom), px(img.height as f32 / zoom));
                let _ = window.paint_image(
                    Bounds::new(origin, size),
                    Corners::default(),
                    self.textures[&key].clone(),
                    0,
                    false,
                );
            }
        };
        images(w, i32::MIN, -1073741825);
        let sel = self.selection.map(|(a, b)| a.min(b)..=a.max(b));
        let pos = |x: usize, y: usize| {
            point(
                area.left() + px(cw * x as f32),
                area.top() + px(ch * y as f32),
            )
        };
        let rect =
            |x: usize, y: usize, n: usize| Bounds::new(pos(x, y), size(px(cw * n as f32), px(ch)));
        let base = font(FONT);
        let mut bold = base.clone();
        bold.weight = FontWeight::BOLD;
        let mut italic = base.clone();
        italic.style = FontStyle::Italic;
        let mut bi = bold.clone();
        bi.style = FontStyle::Italic;
        let fonts = [base, bold, italic, bi];
        let cols = frame.cols as usize;
        for (row, cells) in frame.cells.chunks(cols).enumerate() {
            let mut x = 0;
            while x < cols {
                let chosen = |idx: usize| {
                    sel.as_ref()
                        .is_some_and(|s| s.contains(&(row * cols + idx)))
                };
                let bg = |idx: usize| if chosen(idx) { 0x413e3d } else { cells[idx].bg };
                let color = bg(x);
                let mut end = x + 1;
                while end < cols && bg(end) == color {
                    end += 1
                }
                if color != PAPER {
                    w.paint_quad(fill(rect(x, row, end - x), rgb(color)))
                }
                x = end;
            }
        }
        images(w, -1073741824, -1);
        if let Some((x, y, shape)) = cursor {
            let mut r = rect(x as usize, y as usize, 1);
            self.ime = r;
            if focused && self.preedit.is_empty() {
                if shape == 1 {
                    r.size.width = px(1.8)
                }
                if shape == 2 {
                    r.origin.y += px(ch - 2.);
                    r.size.height = px(2.)
                }
                w.paint_quad(fill(r, rgb(0xecdbb2)));
            } else if !focused {
                w.paint_quad(outline(r, rgb(0x928374), BorderStyle::Solid));
            }
        } else {
            self.ime = rect(0, 0, 1)
        }
        for (y, cells) in frame.cells.chunks(cols).enumerate() {
            let mut x = 0;
            while x < cols {
                let c = &cells[x];
                if c.flags & 16 != 0 || c.text.is_empty() {
                    x += 1;
                    continue;
                }
                let start = x;
                let style = |j: usize| {
                    let cell = &cells[j];
                    let fg = if focused && cursor == Some((j as u16, y as u16, 0)) {
                        0x191919
                    } else if sel.as_ref().is_some_and(|s| s.contains(&(y * cols + j))) {
                        0xc1c1c1
                    } else {
                        cell.fg
                    };
                    (fg, cell.flags)
                };
                let (fg, flags) = style(x);
                x += 1;
                // Shape ASCII runs together. Wide glyphs always start on the VT cell boundary.
                if c.text.is_ascii() {
                    while x < cols && style(x) == (fg, flags) && cells[x].text.is_ascii() {
                        x += 1
                    }
                    while x > start + 1 && cells[x - 1].text.is_empty() {
                        x -= 1
                    }
                }
                let text = if x == start + 1 {
                    c.text.clone()
                } else {
                    let mut s = String::with_capacity(x - start);
                    for z in &cells[start..x] {
                        if z.text.is_empty() {
                            s.push(' ')
                        } else {
                            s.push_str(&z.text)
                        }
                    }
                    s
                };
                let width = if text.is_ascii() { Some(px(cw)) } else { None };
                let run = TextRun {
                    len: text.len(),
                    font: fonts[(flags & 3) as usize].clone(),
                    color: rgb(fg).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = w
                    .text_system()
                    .shape_line(text.into(), px(fs), &[run], width);
                let _ = line.paint(pos(start, y), px(ch), w, cx);
                for offset in [
                    if flags & 4 != 0 { ch - 2. } else { -1. },
                    if flags & 8 != 0 { ch * 0.54 } else { -1. },
                ] {
                    if offset >= 0. {
                        let mut r = rect(start, y, x - start);
                        r.origin.y += px(offset);
                        r.size.height = px(1.);
                        w.paint_quad(fill(r, rgb(fg)))
                    }
                }
            }
        }
        images(w, 0, i32::MAX);
        if !self.preedit.is_empty() {
            let run = TextRun {
                len: self.preedit.len(),
                font: fonts[0].clone(),
                color: rgb(PAPER).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line =
                w.text_system()
                    .shape_line(self.preedit.clone().into(), px(fs), &[run], None);
            let mut r = self.ime;
            r.size.width = line.width + px(5.);
            r.origin.x = r.left().min(area.right() - r.size.width).max(area.left());
            w.paint_quad(fill(r, rgb(0xebdcb2)));
            let _ = line.paint(r.origin + point(px(2.), px(0.)), px(ch), w, cx);
        }
    }
}

fn selected(f: &Frame, a: usize, b: usize) -> String {
    let cols = f.cols as usize;
    let mut out = String::new();
    for i in a..=b.min(f.cells.len().saturating_sub(1)) {
        let c = &f.cells[i];
        if c.flags & 16 == 0 {
            if c.text.is_empty() {
                out.push(' ')
            } else {
                out.push_str(&c.text)
            }
        }
        if (i + 1) % cols == 0 || i == b {
            out.truncate(out.trim_end_matches(' ').len());
            if i != b {
                out.push('\n')
            }
        }
    }
    out
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focus = self.focus.clone();
        div()
            .id("pty")
            .relative()
            .size_full()
            .bg(rgb(PAPER))
            .overflow_hidden()
            .track_focus(&focus)
            .cursor_text()
            .p(px(self.padding))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::up))
            .on_mouse_move(cx.listener(Self::moved))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        if focus.is_focused(w) {
                            w.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity.clone()),
                                cx,
                            );
                        }
                        w.with_content_mask(Some(ContentMask { bounds }), |w| {
                            entity.update(cx, |p, cx| p.paint(bounds, w, cx))
                        });
                    },
                )
                .size_full(),
            )
            .when_some(self.exit.clone(), |node, reason| {
                node.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .bg(rgb(0x393a39))
                        .px_3()
                        .py_2()
                        .text_sm()
                        .text_color(rgb(0xfcc73c))
                        .child(if self.end_request() {
                            reason
                        } else {
                            format!("{}   ·   Enter 重连", reason)
                        }),
                )
            })
    }
}
impl EntityInputHandler for Pane {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units = self.preedit.encode_utf16().collect::<Vec<_>>();
        let slice = units.get(r.clone())?;
        *actual = Some(r);
        String::from_utf16(slice).ok()
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let n = self.preedit.encode_utf16().count();
        Some(UTF16Selection {
            range: n..n,
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.preedit.is_empty()).then(|| 0..self.preedit.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit.clear();
        cx.notify()
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        s: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit.clear();
        self.send(s.as_bytes(), cx);
        cx.notify()
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        s: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = s.replace(['\r', '\n'], "");
        cx.notify()
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.ime)
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(0)
    }
}
