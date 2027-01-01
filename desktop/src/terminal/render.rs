//! Reconcile physical size and remote viewport before painting each frame.
use super::geometry::{cursor_stroke, preview_scale};
use super::*;
use pico_raster::{
    background::MarginColors,
    grid::{RowDamage, decorations},
};
use std::sync::Weak;

// Cache only fully shaped, single-glyph cells. A terminal uses fixed cell
// origins; its cursor, selection, and ANSI colors never affect layout.
#[derive(Clone, Copy)]
struct Glyph {
    font: FontId,
    id: GlyphId,
    baseline: Pixels,
    advance: Pixels,
}
#[derive(Default)]
struct CachedRow {
    runs: Vec<Option<gpui::CachedGlyphs>>,
}

#[derive(Default)]
pub(super) struct GlyphCache {
    metrics: (f32, f32, f32, f32, f32),
    layout: Option<(Bounds<Pixels>, f32, usize)>,
    rows: Vec<CachedRow>,
    fallback: Option<SharedString>,
    primary: pico_raster::Rasterizer,
    other: rustc_hash::FxHashMap<(u8, char), Glyph>,
}
impl GlyphCache {
    fn prepare(&mut self, fs: f32, cw: f32, ch: f32, scale: f32, fit: f32, fallback: Option<&str>) {
        if self.metrics != (fs, cw, ch, scale, fit)
            || self.fallback.as_ref().map(|s| s.as_ref()) != fallback
        {
            self.fallback = fallback.map(|s| SharedString::from(s.to_owned()));
            self.metrics = (fs, cw, ch, scale, fit);
            self.primary.resize(fs * scale, ch * scale);
            self.rows.clear();
            self.other.clear();
        }
    }
    fn paint(
        &mut self,
        text: &str,
        style: u8,
        font: &Font,
        mut origin: Point<Pixels>,
        wide_cell: Option<f32>,
        (fg, bg): (u32, u32),
        w: &mut Window,
        cx: &mut App,
    ) {
        let (fs, cw, ch, scale, fit) = self.metrics;
        let inset =
            |cell, advance: Pixels| px(super::geometry::wide_inset(cell, advance.into(), scale));
        let single = text.chars().next().filter(|c| c.len_utf8() == text.len());
        // Only a miss in the bundled face can populate 'other'. A cached
        // system glyph already establishes coverage for these font metrics.
        let cached = single
            .filter(|c| !c.is_ascii())
            .and_then(|c| self.other.get(&(style, c)).copied());
        if let Some(c) = single
            && cached.is_none()
        {
            match self
                .primary
                .cell_glyph(pico_raster::bundled, c, style as usize, || {
                    // GPUI snaps each origin independently. Measure to the next
                    // snapped edge, including when fitting a remote viewport.
                    let extent = |start: Pixels, step: f32| {
                        (f32::from(start + px(step)) * scale).round()
                            - (f32::from(start) * scale).round()
                    };
                    (extent(origin.x, cw), extent(origin.y, ch), scale * fit)
                }) {
                Ok(Some(m)) => {
                    if m.alpha.is_empty() {
                        return;
                    }
                    if let Some(cell) = wide_cell {
                        origin.x += inset(cell, px(m.advance / scale));
                    }
                    if let Err(error) = w.paint_glyph_mask(
                        origin,
                        point(DevicePixels(m.left), DevicePixels(m.top)),
                        m.key,
                        size(
                            DevicePixels(m.width as i32),
                            DevicePixels(m.height() as i32),
                        ),
                        &m.alpha,
                        fg,
                        bg,
                    ) {
                        eprintln!("pico · {error}");
                    }
                    return;
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!("pico · {error}");
                    return;
                }
            }
        }
        let color = w.terminal_ink(fg);
        let glyph = if let Some(glyph) = cached {
            glyph
        } else {
            // Only resolve missing glyphs on a cache miss. Keep combining
            // marks and variation selectors in the same run as their base.
            let mut face = font.clone();
            if let Some(family) = &self.fallback
                && let Some(ch) = text.chars().next()
                && !w.text_system().has_glyph(font, ch)
            {
                face.family = family.clone();
                if !w.text_system().has_glyph(&face, ch) {
                    face = font.clone();
                }
            }
            let run = TextRun {
                len: text.len(),
                font: face,
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = w
                .text_system()
                .shape_line(text.to_owned().into(), px(fs), &[run], None);
            let simple = line
                .runs
                .first()
                .filter(|r| line.runs.len() == 1 && r.glyphs.len() == 1);
            let Some(r) = simple.filter(|r| {
                single.is_some() && !r.glyphs[0].is_emoji && r.glyphs[0].position.x == px(0.)
            }) else {
                if let Some(cell) = wide_cell {
                    origin.x += inset(cell, line.width);
                }
                let _ = line.paint(origin, px(ch), w, cx);
                return;
            };
            let glyph = Glyph {
                font: r.font_id,
                id: r.glyphs[0].id,
                advance: line.width,
                baseline: (px(ch) + line.ascent - line.descent) * 0.5,
            };
            if let Some(c) = single.filter(|c| !c.is_ascii()) {
                if self.other.len() >= 2048 {
                    self.other.clear();
                }
                self.other.insert((style, c), glyph);
            }
            glyph
        };
        if let Some(cell) = wide_cell {
            origin.x += inset(cell, glyph.advance);
        }
        let _ = w.paint_glyph(
            origin + point(px(0.), glyph.baseline),
            glyph.font,
            glyph.id,
            px(fs),
            color,
        );
    }
}

/// Retain exactly the distinct atlas entries painted by the previous snapshot.
/// A moved placement shares its RenderImage and never needs a second upload.
#[derive(Default)]
pub(super) struct Textures {
    last: Option<Weak<[vt::Placement]>>,
    live: HashMap<ImageId, (Arc<RenderImage>, bool)>,
    mark: bool,
}

impl Textures {
    fn sync(&mut self, images: &Arc<[vt::Placement]>, mut release: impl FnMut(Arc<RenderImage>)) {
        if images.is_empty() && self.live.is_empty() {
            return;
        }
        let now = Arc::downgrade(images);
        if self.last.as_ref().is_some_and(|last| last.ptr_eq(&now)) {
            return;
        }
        self.last = Some(now);
        self.mark = !self.mark;
        for placement in images.iter() {
            let image = &placement.texture;
            self.live
                .entry(image.id)
                .or_insert_with(|| (image.clone(), self.mark))
                .1 = self.mark;
        }
        self.live.retain(|_, (image, mark)| {
            if *mark == self.mark {
                return true;
            }
            release(image.clone());
            false
        });
    }

    pub(super) fn release(&mut self, cx: &mut App) {
        for (_, (texture, _)) in self.live.drain() {
            cx.drop_image(texture, None);
        }
    }
}

fn draw_image(
    window: &mut Window,
    image: &vt::Placement,
    origin: Point<Pixels>,
    zoom: f32,
) -> bool {
    let corner = origin + point(px(image.x as f32 / zoom), px(image.y as f32 / zoom));
    let size = size(
        px(image.width as f32 / zoom),
        px(image.height as f32 / zoom),
    );
    window
        .paint_image(
            Bounds::new(corner, size),
            Corners::default(),
            image.texture.clone(),
            0,
            false,
        )
        .is_ok()
}

/// A full-size opaque foreground image can replace all glyphs and the cursor.
/// Do not use this shortcut for translucent images, cropped pages, background
/// placements or mixed layers: all three Kitty z ranges must compose normally.
fn covers_terminal(img: &vt::Placement, width: u32, height: u32) -> bool {
    img.z >= 0
        && img.opaque
        && img.x == 0
        && img.y == 0
        && img.width >= width
        && img.height >= height
}

impl Pane {
    pub fn invalidate_grid(&mut self, cx: &mut Context<Self>) {
        self.frame = None;
        self.resize_retry = false;
        cx.notify();
    }
    pub(super) fn invalidate_copy_glyphs(&mut self) {
        self.glyphs.rows.clear();
    }
    fn paint(
        &mut self,
        area: Bounds<Pixels>,
        hovered: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<MarginColors> {
        self.owner_window = Some(w.window_handle());
        self.pointer_hover(hovered && w.is_window_active() && !cx.has_active_drag(), cx);
        self.link_hover = None;
        self.repaint.begin_paint();
        let zoom = w.scale_factor().max(1.);
        let (fs, cw, ch) = super::geometry::cell_metrics(self.pt, zoom);
        let cols = super::geometry::whole_cells(f32::from(area.size.width), cw, zoom, 2);
        let rows = super::geometry::whole_cells(f32::from(area.size.height), ch, zoom, 1);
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
                return None;
            }
            self.resize_retry = false;
            self.grid = dims;
            if let Some(p) = self.pty.as_ref() {
                let (c, r, w, h) = self.physical_grid();
                p.resize(c, r, w, h);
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
                // Occluded or initially unfocused windows may not receive
                // another frame until the pointer enters the window.
                cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(40))
                        .await;
                    let _ = weak.update(cx, |p, cx| {
                        if p.generation == 0 && p.initial_layout == Some(dims) && p.grid == dims {
                            p.start(cx);
                            cx.notify();
                        }
                    });
                })
                .detach();
                return None;
            }
            // Several paints can precede the first compositor placement.
            // An unfocused window still starts via the bounded timer above.
            if !w.is_window_active() {
                return None;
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
        // The display transform never changes the PTY or remote grid size.
        let fit = fit * self.presentation_scale;
        let (cw, ch, fs) = (cw * fit, ch * fit, fs * fit);
        let (view_cols, view_rows) = self.canvas_size();
        let (used_w, used_h) = (cw * view_cols as f32, ch * view_rows as f32);
        let area = Bounds::new(
            point(
                px(pico_raster::grid::origin(
                    area.left().into(),
                    area.size.width.into(),
                    used_w,
                    zoom,
                    [self.insets.left, self.insets.right],
                )),
                px(pico_raster::grid::origin(
                    area.top().into(),
                    area.size.height.into(),
                    used_h,
                    zoom,
                    [self.insets.top, self.insets.bottom],
                )),
            ),
            size(px(used_w), px(used_h)),
        );
        // Cell hit testing, Kitty graphics, composition and text all use one origin.
        self.bounds = area;
        self.cell = (cw, ch);
        let focused = self.focus.is_focused(w) && w.is_window_active();
        let copying = self.copy_mode.is_some();
        let hover_cell = if hovered {
            self.hover_cell(w.mouse_position(), w.modifiers().shift)
        } else {
            None
        };
        let frame = if let Some(mode) = self.copy_mode.as_mut() {
            mode.frame(view_cols, view_rows)
        } else {
            self.frame.get_or_insert_with(|| self.vt.frame())
        };
        self.link_hover = hover_cell
            .and_then(|i| frame.web_link(i))
            .map(|link| link.cells);
        let cursor = frame.cursor_span(focused, !self.preedit.is_empty());
        self.textures
            .sync(&frame.images, |image| cx.drop_image(image, Some(w)));
        // Keep the last anchor only while the insertion point is outside the viewport.
        if let Some((x, y)) = frame.ime_cell() {
            let next = Bounds::new(
                area.origin + point(px(cw * x as f32), px(ch * y as f32)),
                size(px(cw), px(ch)),
            );
            if focused && (!self.ime_focused || self.ime != next) {
                w.invalidate_character_coordinates();
            }
            self.ime = next;
        }
        self.ime_focused = focused;
        let covered = GridPaint {
            glyphs: &mut self.glyphs,
            vt: (!copying).then_some(&mut self.vt),
            grid: self.grid,
            selection: self.selection,
            link_hover: self.link_hover.as_ref(),
            fallback_font: self.fallback_font.as_deref(),
        }
        .draw(frame, area, (fs, cw, ch, fit), focused, cursor, w, cx);
        if !self.preedit.is_empty() && self.preedit.is_ascii() {
            let base = font(FONT);
            self.glyphs.prepare(
                fs,
                cw,
                ch,
                w.scale_factor(),
                fit,
                self.fallback_font.as_deref(),
            );
            let mut r = self.ime;
            r.size.width = px(cw * self.preedit.len() as f32);
            r.origin.x = r.left().min(area.right() - r.size.width).max(area.left());
            w.paint_quad(fill(r, rgb(0xebdcb2)));
            for (i, _) in self.preedit.char_indices() {
                self.glyphs.paint(
                    &self.preedit[i..i + 1],
                    0,
                    &base,
                    r.origin + point(px(i as f32 * cw), px(0.)),
                    None,
                    (PAPER, 0xebdcb2),
                    w,
                    cx,
                );
            }
        } else if !self.preedit.is_empty() {
            let run = TextRun {
                len: self.preedit.len(),
                font: font(FONT),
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
        self.adaptive_background.then(|| {
            if covered {
                MarginColors::solid(frame.margins.base)
            } else {
                frame.margins.clone()
            }
        })
    }

    // Retain only the displayed cells and their visual resources. A closing
    // animation must never keep the PTY, SSH lease or input handlers alive.
    pub(crate) fn snapshot(&mut self, cx: &mut Context<Self>) -> Option<Entity<FrozenPane>> {
        if self.bounds.is_empty() {
            return None;
        }
        let (cols, rows) = self.canvas_size();
        let frame = if let Some(mode) = &mut self.copy_mode {
            mode.frame(cols, rows).clone()
        } else {
            self.frame.take().unwrap_or_else(|| self.vt.frame())
        };
        let image = FrozenPane {
            frame,
            grid: self.grid,
            cell: self.cell,
            initial_scale: self.presentation_scale,
            offset: self.grid_offset,
            pt: self.pt,
            fallback: self.fallback_font.clone(),
            selection: self.selection,
            adaptive: self.adaptive_background,
            glyphs: std::mem::take(&mut self.glyphs),
            textures: std::mem::take(&mut self.textures),
        };
        Some(cx.new(|cx| {
            cx.on_release(|pane: &mut FrozenPane, cx| pane.textures.release(cx))
                .detach();
            image
        }))
    }
}

pub(crate) struct FrozenPane {
    initial_scale: f32,
    frame: Frame,
    grid: (u16, u16, u16, u16),
    cell: (f32, f32),
    offset: Point<Pixels>,
    pt: f32,
    fallback: Option<String>,
    selection: Option<(usize, usize)>,
    adaptive: bool,
    glyphs: GlyphCache,
    textures: Textures,
}

impl FrozenPane {
    pub(crate) fn element(image: Entity<Self>, scale: f32) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, _, w, cx| {
                image.update(cx, |s, cx| {
                    let ratio = scale / s.initial_scale;
                    let (cw, ch) = (s.cell.0 * ratio, s.cell.1 * ratio);
                    let (fs, width, _) = super::geometry::cell_metrics(s.pt, w.scale_factor());
                    let fit = cw / width;
                    let area = Bounds::new(
                        bounds.origin
                            + s.offset
                            + point(
                                px((s.cell.0 - cw) * s.frame.cols as f32 * 0.5),
                                px((s.cell.1 - ch) * s.frame.rows as f32 * 0.5),
                            ),
                        size(px(cw * s.frame.cols as f32), px(ch * s.frame.rows as f32)),
                    );
                    let covered = w.with_content_mask(Some(ContentMask { bounds: area }), |w| {
                        GridPaint {
                            glyphs: &mut s.glyphs,
                            vt: None,
                            grid: s.grid,
                            selection: s.selection,
                            link_hover: None,
                            fallback_font: s.fallback.as_deref(),
                        }
                        .draw(
                            &s.frame,
                            area,
                            (fs * fit, cw, ch, fit),
                            false,
                            None,
                            w,
                            cx,
                        )
                    });
                    if s.adaptive {
                        if covered {
                            paint_margins(
                                area,
                                ch,
                                w,
                                area,
                                &MarginColors::solid(s.frame.margins.base),
                            );
                        } else {
                            paint_margins(area, ch, w, area, &s.frame.margins);
                        }
                    }
                });
            },
        )
        .size_full()
    }
}

struct GridPaint<'a> {
    glyphs: &'a mut GlyphCache,
    vt: Option<&'a mut Terminal>,
    grid: (u16, u16, u16, u16),
    selection: Option<(usize, usize)>,
    link_hover: Option<&'a std::ops::Range<usize>>,
    fallback_font: Option<&'a str>,
}

impl GridPaint<'_> {
    fn draw(
        &mut self,
        frame: &Frame,
        area: Bounds<Pixels>,
        (fs, cw, ch, fit): (f32, f32, f32, f32),
        focused: bool,
        cursor: Option<vt::CursorSpan>,
        w: &mut Window,
        cx: &mut App,
    ) -> bool {
        // A clipped pane may expose only the padding. GPUI
        // doesn't open a glyph layer for a completely clipped grid.
        if area.intersect(&w.content_mask().bounds).is_empty() {
            return false;
        }
        let zoom = w.scale_factor().max(1.) / fit;
        let images = |window: &mut Window, lo: i32, hi: i32| {
            for img in frame.images.iter().filter(|img| (lo..=hi).contains(&img.z)) {
                draw_image(window, img, area.origin, zoom);
            }
        };
        let grid_width = u32::from(frame.cols) * u32::from(self.grid.2);
        let grid_height = u32::from(frame.rows) * u32::from(self.grid.3);
        let covered = matches!(frame.images.as_ref(),[img] if covers_terminal(img,grid_width,grid_height)
            && draw_image(w,img,area.origin,zoom));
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
        if !covered {
            images(w, i32::MIN, -1073741825);
            let mut bold = base.clone();
            // GPUI's rasterizer gives weight 700 a darker stem than Kitty.
            // Only adjust SGR 1, leaving normal text and cell metrics unchanged.
            bold.weight = FontWeight::SEMIBOLD;
            let mut italic = base.clone();
            italic.style = FontStyle::Italic;
            let mut bi = bold.clone();
            bi.style = FontStyle::Italic;
            let fonts = [base.clone(), bold, italic, bi];
            let cols = frame.cols as usize;
            w.paint_layer(area, |w| {
                for (row, cells) in frame.cells.chunks(cols).enumerate() {
                    if sel.is_none() && frame.background_rows[row / 64] & (1 << (row % 64)) == 0 {
                        continue;
                    }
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
            });
            images(w, -1073741824, -1);
            let scale = w.scale_factor();
            let mut paint_cursor = |span: vt::CursorSpan, color| {
                let r = rect(span.x, span.y, span.cols);
                span.kind.paint(
                    [
                        r.left().into(),
                        r.top().into(),
                        r.size.width.into(),
                        r.size.height.into(),
                    ],
                    cursor_stroke(1.5, scale),
                    cursor_stroke(2., scale),
                    cursor_stroke(1., scale),
                    |[x, y, dx, dy]| {
                        w.paint_quad(fill(
                            Bounds::new(point(px(x), px(y)), size(px(dx), px(dy))),
                            rgb(color),
                        ))
                    },
                );
            };
            for extra in frame.extras.iter() {
                let mut span = vt::CursorSpan::extra(extra.cell as usize, cols, extra.kind);
                if !focused {
                    span.kind = CursorKind::Outline;
                }
                paint_cursor(span, extra.fill);
            }
            if let Some(span) = cursor {
                paint_cursor(span, 0xecdbb2);
            }
            self.glyphs
                .prepare(fs, cw, ch, w.scale_factor(), fit, self.fallback_font);
            let layout = (area, cw, cols);
            if self.glyphs.layout != Some(layout) {
                self.glyphs.rows.clear();
                self.glyphs.layout = Some(layout);
            }
            self.glyphs
                .rows
                .resize_with(frame.rows as usize, CachedRow::default);
            // Moving toward the top edge is safe when the source is fully
            // visible. The GPU clips against the translated destination.
            let can_shift = fit == 1. && area.intersect(&w.content_mask().bounds) == area;
            // The foreground grid shares one draw order. Keep the cursor
            // underneath it and positive-z Kitty graphics above it.
            w.paint_layer(area, |w| {
                for (y, cells) in frame.cells.chunks(cols).enumerate() {
                    let (damage, shifted) = self
                        .vt
                        .as_deref_mut()
                        .map_or((RowDamage::ALL, 0), |vt| vt.take_damage(y));
                    // Do not replay a selection, cursor or hovered link as plain text.
                    let link = self
                        .link_hover
                        .filter(|s| s.start < (y + 1) * cols && s.end > y * cols);
                    let transient = link.is_some()
                        || cursor.is_some_and(|c| c.y == y && c.kind == CursorKind::Block)
                        || !frame.extras.is_empty()
                        || sel
                            .as_ref()
                            .is_some_and(|s| *s.start() < (y + 1) * cols && *s.end() >= y * cols);
                    // The bottom row may have clipped overhanging glyphs.
                    let scroll = shifted != 0
                        && !transient
                        && can_shift
                        && y + shifted + 1 < frame.rows as usize;
                    let delta = if scroll { shifted } else { 0 };
                    let dy = -(delta as i32) * i32::from(self.grid.3);
                    let source = y + delta;
                    let mut row = std::mem::take(&mut self.glyphs.rows[source]);
                    // Keep the original single run for full rewrites, static
                    // rows and scrolling. Split only on sparse edits.
                    let whole = transient
                        || if scroll || damage.is_empty() {
                            row.runs.len() <= 1
                        } else {
                            damage.dense(cols)
                        };
                    let width = if whole { cols } else { RowDamage::WIDTH };
                    let runs = cols.div_ceil(width);
                    if row.runs.len() != runs || transient {
                        row.runs.clear();
                        row.runs.resize_with(runs, || None);
                    }
                    for (block, cached) in row.runs.iter_mut().enumerate() {
                        let offset = block * width;
                        let range = offset..(offset + width).min(cols);
                        if !scroll && (damage.contains(block) || (whole && !damage.is_empty())) {
                            *cached = None;
                        }
                        w.paint_cached_glyphs(cached, dy, |w| {
                            let colors = |x: usize| {
                                if focused && !frame.extras.is_empty() {
                                    let i = (y * cols + x) as u32;
                                    if let Ok(k) = frame.extras.binary_search_by_key(&i, |c| c.cell)
                                    {
                                        let c = frame.extras[k];
                                        if c.kind & 3 == 0 {
                                            return (c.ink, c.fill);
                                        }
                                    }
                                }
                                if cursor.is_some_and(|span| span.inverts(x, y)) {
                                    (0x191919, 0xecdbb2)
                                } else if sel.as_ref().is_some_and(|s| s.contains(&(y * cols + x)))
                                {
                                    (0xc1c1c1, 0x413e3d)
                                } else {
                                    (cells[x].fg, cells[x].bg)
                                }
                            };
                            let mut decorated = false;
                            for (i, c) in cells[range.clone()].iter().enumerate() {
                                if c.flags & 16 != 0 || c.text.is_empty() {
                                    continue;
                                }
                                decorated |= c.flags & 12 != 0;
                                if c.text == " " {
                                    continue;
                                }
                                let style = c.flags & 3;
                                // The mask painter snaps both axes in physical pixels.
                                let x = offset + i;
                                self.glyphs.paint(
                                    &c.text,
                                    style,
                                    &fonts[style as usize],
                                    pos(x, y),
                                    (c.glyph_width() == 2).then_some(cw),
                                    colors(x),
                                    w,
                                    cx,
                                );
                            }
                            if decorated || link.is_some() {
                                for x in range.clone() {
                                    let c = &cells[x];
                                    if c.flags & 16 != 0 || c.text.is_empty() {
                                        continue;
                                    }
                                    let flags = c.flags
                                        | if link.is_some_and(|s| s.contains(&(y * cols + x))) {
                                            4
                                        } else {
                                            0
                                        };
                                    for offset in decorations(flags, ch, 1.) {
                                        for col in x..(x + c.glyph_width()).min(cols) {
                                            let mut r = rect(col, y, 1);
                                            r.origin.y += px(offset);
                                            r.size.height = px(1.);
                                            w.paint_quad(fill(r, rgb(colors(col).0)));
                                        }
                                    }
                                }
                            }
                        });
                    }
                    if transient {
                        row.runs.clear();
                    }
                    self.glyphs.rows[y] = row;
                }
            });
            images(w, 0, i32::MAX);
        }
        covered
    }
}

fn paint_margins(
    area: Bounds<Pixels>,
    ch: f32,
    w: &mut Window,
    bounds: Bounds<Pixels>,
    margins: &MarginColors,
) {
    let outer = w.content_mask().bounds;
    if outer.is_empty() {
        return;
    }
    let edges = |r: Bounds<Pixels>| [r.left(), r.top(), r.right(), r.bottom()];
    margins.paint(
        edges(outer),
        edges(bounds.intersect(&area)),
        |row| area.top() + px(ch * row as f32),
        |[l, t, r, b], color| {
            // The pane already paints PAPER beneath the grid and margins.
            if color != PAPER {
                w.paint_quad(fill(
                    Bounds::from_corners(point(l, t), point(r, b)),
                    rgb(color),
                ));
            }
        },
    );
}
impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let pixels = self.pixels.clone();
        self.drawn_mouse_mode = self.tracks_mouse();
        let focus = self.focus.clone();
        div()
            .id("pty")
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&focus)
            .on_key_down(cx.listener(|p, _, _, cx| p.pointer_on_input(cx)))
            .when(!self.drawn_mouse_mode, |el| el.cursor_text())
            .pt(px(self.insets.top.inset))
            .pr(px(self.insets.right.inset))
            .pb(px(self.insets.bottom.inset))
            .pl(px(self.insets.left.inset))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|p, _, _, cx| p.finish_selection(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|p, _, _, _| p.cancel_middle()),
            )
            // GPUI models file drags as left-button motion. Keep those events
            // out of mouse-reporting programs until a drop is accepted.
            .on_mouse_move(cx.listener(|p, e, w, cx| {
                if !cx.has_active_drag() {
                    p.moved(e, w, cx);
                }
            }))
            .on_hover(cx.listener(|p, over: &bool, _, cx| {
                p.pointer_hover(*over, cx);
                if !*over && p.link_hover.is_some() {
                    cx.notify();
                }
            }))
            .on_modifiers_changed(cx.listener(|p, _, w, cx| {
                p.update_link_hover(w.mouse_position(), w.modifiers().shift, cx);
            }))
            .on_drop(cx.listener(Self::drop_files))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .child(
                canvas(
                    |bounds, w, _| w.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, w, cx| {
                        if focus.is_focused(w) {
                            w.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, entity.clone()),
                                cx,
                            );
                        }
                        w.paint_dynamic_canvas(&pixels, cx, move |w, cx| {
                            entity.update(cx, |p, cx| {
                                let margins =
                                    w.with_content_mask(Some(ContentMask { bounds }), |w| {
                                        p.paint(
                                            bounds,
                                            w.is_window_hovered() && hitbox.is_hovered(w),
                                            w,
                                            cx,
                                        )
                                    });
                                // An entering pane can be partly clipped on the left or top.
                                // Measure from its own canvas, independent of that clip.
                                p.grid_offset = p.bounds.origin - bounds.origin
                                    + point(px(p.insets.left.inset), px(p.insets.top.inset));
                                if let Some(margins) = margins {
                                    paint_margins(p.bounds, p.cell.1, w, bounds, &margins);
                                }
                                if matches!(p.pointer, mouse::Pointer::Hidden) {
                                    w.set_cursor_style(CursorStyle::None, &hitbox);
                                } else if p.link_hover.is_some() {
                                    w.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                                }
                            })
                        });
                    },
                )
                .size_full(),
            )
            .when_some(self.copy_mode.as_ref(), |node, mode| {
                node.child(
                    div()
                        .absolute()
                        .right(px(6.))
                        .when(mode.indicator_top(), |d| d.top(px(5.)))
                        .when(!mode.indicator_top(), |d| d.bottom(px(5.)))
                        .max_w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .rounded(px(4.))
                        .px(px(10.))
                        .py(px(4.))
                        .bg(rgb(0xebdbb2))
                        .text_color(rgb(0x252525))
                        .text_size(px(13.))
                        .font_family(FONT)
                        .child(mode.label()),
                )
            })
            .when_some(self.transfer_card(cx), |node, card| node.child(card))
            .when_some(self.exit.as_ref(), |node, reason| {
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
                            reason.to_string()
                        } else {
                            format!("{}   ·   Enter 重连", reason)
                        }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> vt::Placement {
        let pixels = image::RgbaImage::new(1, 1);
        let texture = Arc::new(RenderImage::new([image::Frame::new(pixels)]));
        vt::Placement {
            id: 7,
            number: texture.id.0 as u64,
            texture,
            x: 0,
            y: 0,
            width: 1080,
            height: 1107,
            image_width: 1,
            image_height: 1,
            opaque: true,
            z: 0,
        }
    }

    #[::core::prelude::v1::test]
    fn only_an_opaque_cover_can_skip_text() {
        let mut img = image();
        assert!(covers_terminal(&img, 1080, 1107));
        assert!(!covers_terminal(&img, 1081, 1107));
        assert!(!covers_terminal(&img, 1080, 1108));
        img.z = -1;
        assert!(!covers_terminal(&img, 1080, 1107));
        img.z = 0;
        img.opaque = false;
        assert!(!covers_terminal(&img, 1080, 1107));
        img.opaque = true;
        img.y = 1;
        assert!(!covers_terminal(&img, 1080, 1107));
    }

    #[::core::prelude::v1::test]
    fn moving_or_repeating_a_placement_keeps_one_texture() {
        let mut textures = Textures::default();
        let first = image();
        let mut moved = first.clone();
        moved.y = 9;
        let items: Arc<[vt::Placement]> = vec![first.clone(), moved.clone()].into();
        let mut dropped = Vec::new();
        let mut release = |img: Arc<RenderImage>| dropped.push(img.id);
        textures.sync(&items, &mut release);
        textures.sync(&items, &mut release);
        textures.sync(&vec![moved].into(), &mut release);
        assert_eq!(textures.live.len(), 1);
        let next = image();
        textures.sync(&vec![next.clone()].into(), &mut release);
        textures.sync(&Arc::default(), &mut release);
        assert_eq!(dropped, [first.texture.id, next.texture.id]);
    }
}
