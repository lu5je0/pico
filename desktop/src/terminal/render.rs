//! Reconcile physical size and remote viewport before painting each frame.
use super::geometry::{centered_origin, preview_scale};
use super::*;

impl Pane {
    pub fn invalidate_grid(&mut self, cx: &mut Context<Self>) {
        self.frame = None;
        self.resize_retry = false;
        cx.notify();
    }
    fn paint(&mut self, area: Bounds<Pixels>, w: &mut Window, cx: &mut Context<Self>) {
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
        if self.grid != dims {
            let (vt_cols, vt_rows) = self
                .viewport
                .map(|(c, r, _)| (c, r))
                .unwrap_or((cols, rows));
            if !self.vt.resize(vt_cols, vt_rows, dims.2, dims.3) {
                if !self.resize_retry {
                    self.resize_retry = true;
                    w.request_animation_frame();
                }
                return;
            }
            self.resize_retry = false;
            self.grid = dims;
            if let Some(p) = self.pty.as_ref() {
                p.resize(
                    cols,
                    rows,
                    cols.saturating_mul(dims.2),
                    rows.saturating_mul(dims.3),
                );
            }
            // Mode 2048 writes a reply during resize, without another read.
            let reply = self.vt.drain_replies();
            if !reply.is_empty() && !self.previewing() {
                self.raw(&reply);
            }
            self.frame = None;
            self.selection = None
        }
        if self.generation == 0 {
            // Wayland's initial configure and the window manager's placement can
            // land in consecutive frames. Publish the first stable grid via
            // TIOCSWINSZ before exec; never filter zsh's PROMPT_EOL_MARK.
            if self.initial_layout.replace(dims) != Some(dims) {
                w.request_animation_frame();
                return;
            }
            self.start(cx);
        }
        let fit = if self.viewport.is_some() {
            preview_scale(
                self.canvas_size(),
                (cw, ch),
                (area.size.width.into(), area.size.height.into()),
            )
        } else {
            1.
        };
        let (cw, ch, fs) = (cw * fit, ch * fit, fs * fit);
        let (view_cols, view_rows) = self.canvas_size();
        let (used_w, used_h) = (cw * view_cols as f32, ch * view_rows as f32);
        let area = Bounds::new(
            point(
                px(centered_origin(
                    area.left().into(),
                    area.size.width.into(),
                    used_w,
                    zoom,
                )),
                px(centered_origin(
                    area.top().into(),
                    area.size.height.into(),
                    used_h,
                    zoom,
                )),
            ),
            size(px(used_w), px(used_h)),
        );
        // Cell hit testing, Kitty graphics, composition and text all use one origin.
        self.bounds = area;
        let zoom = zoom / fit;
        self.cell = (cw, ch);
        let focused = self.focus.is_focused(w) && w.is_window_active();
        let frame = self.frame.get_or_insert_with(|| self.vt.frame());
        let cursor = frame.cursor_span(focused, !self.preedit.is_empty());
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
        // GPUI's rasterizer gives weight 700 a darker stem than Kitty.
        // Only adjust SGR 1, leaving normal text and cell metrics unchanged.
        bold.weight = FontWeight::SEMIBOLD;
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
        if let Some(span) = cursor {
            let mut r = rect(span.x, span.y, span.cols);
            match span.kind {
                CursorKind::Preedit => {}
                CursorKind::Outline => {
                    w.paint_quad(outline(r, rgb(0x928374), BorderStyle::Solid));
                }
                kind => {
                    if kind == CursorKind::Beam {
                        r.size.width = px(cw.min(1.8));
                    } else if kind == CursorKind::Underline {
                        let thickness = ch.min(2.);
                        r.origin.y += px(ch - thickness);
                        r.size.height = px(thickness);
                    }
                    w.paint_quad(fill(r, rgb(0xecdbb2)));
                }
            }
        }
        // Avoid publishing a transient (0,0) while a TUI hides the cursor to redraw.
        if let Some((x, y)) = frame.ime_cell() {
            let next = rect(x, y, 1);
            if focused && (!self.ime_focused || self.ime != next) {
                w.invalidate_character_coordinates();
            }
            self.ime = next;
        }
        self.ime_focused = focused;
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
                    let fg = if cursor.is_some_and(|span| span.inverts(j, y)) {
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
                    while x < cols && cells[x].flags == flags && cells[x].text.is_ascii() {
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
                let ascii = text.is_ascii();
                let run = TextRun {
                    len: text.len(),
                    font: fonts[(flags & 3) as usize].clone(),
                    color: rgb(if ascii { 0xffffff } else { fg }).into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = w
                    .text_system()
                    .shape_line(text.into(), px(fs), &[run], None);
                if ascii {
                    // Layout does not depend on cursor/selection/ANSI colors.
                    // Byte indices are cell offsets for this ASCII-only run.
                    let baseline = (px(ch) + line.ascent - line.descent) * 0.5;
                    for shaped in &line.runs {
                        for glyph in &shaped.glyphs {
                            let col = start + glyph.index;
                            if col >= x || cells[col].text.is_empty() || cells[col].text == " " {
                                continue;
                            }
                            let mut origin = pos(col, y);
                            origin.x = px(snap(origin.x.into()));
                            origin.y += baseline;
                            let _ = w.paint_glyph(
                                origin,
                                shaped.font_id,
                                glyph.id,
                                px(fs),
                                rgb(style(col).0).into(),
                            );
                        }
                    }
                } else {
                    let _ = line.paint(pos(start, y), px(ch), w, cx);
                }
                for offset in [
                    if flags & 4 != 0 { ch - 2. } else { -1. },
                    if flags & 8 != 0 { ch * 0.54 } else { -1. },
                ] {
                    if offset >= 0. {
                        let span = (x - start).max(c.glyph_width()).min(cols - start);
                        for col in start..start + span {
                            let mut r = rect(col, y, 1);
                            r.origin.y += px(offset);
                            r.size.height = px(1.);
                            w.paint_quad(fill(r, rgb(style(col).0)));
                        }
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
impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let focus = self.focus.clone();
        div()
            .id("pty")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&focus)
            .when(!self.tracks_mouse(), |el| el.cursor_text())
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
