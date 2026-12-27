//! Window frame, resize hit areas and drag gestures.
mod splits;
mod tabs;

use super::*;

// The GPUI shader samples out to three standard deviations, not one CSS
// blur radius. Keep the entire shadow, including its offset, inside the buffer.
const KEY_SIGMA: f32 = 12.;
const KEY_OFFSET: f32 = 12.;
pub const SHADOW_MARGIN: f32 = KEY_OFFSET + 3. * KEY_SIGMA;
pub enum Drag {
    Tab {
        origin: f32,
        pos: f32,
        start: usize,
        width: f32,
    },
    Divider {
        path: Vec<bool>,
        vertical: bool,
        initial: f32,
        span: f32,
        at: f32,
    },
}
fn edge(pt: Point<Pixels>, sz: Size<Pixels>, margin: f32) -> Option<ResizeEdge> {
    let range = px(margin + 2.);
    let left = pt.x < range;
    let top = pt.y < range;
    let right = pt.x > sz.width - range;
    let bottom = pt.y > sz.height - range;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(ResizeEdge::TopLeft),
        (_, true, true, _) => Some(ResizeEdge::TopRight),
        (true, _, _, true) => Some(ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(ResizeEdge::BottomRight),
        (true, ..) => Some(ResizeEdge::Left),
        (_, true, ..) => Some(ResizeEdge::Right),
        (_, _, true, _) => Some(ResizeEdge::Top),
        (_, _, _, true) => Some(ResizeEdge::Bottom),
        _ => None,
    }
}
impl Desktop {
    fn move_drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !e.dragging() {
            self.drag = None;
            return;
        }
        match &self.drag {
            Some(Drag::Tab {
                pos, start, width, ..
            }) => {
                let new = (*start as i32 + ((f32::from(e.position.x) - pos) / width).round() as i32)
                    .clamp(0, self.tabs.len() as i32 - 1) as usize;
                if self.tab != new {
                    let t = self.tabs.remove(self.tab);
                    self.tabs.insert(new, t);
                    self.tab = new;
                }
                cx.notify()
            }
            Some(Drag::Divider {
                path,
                vertical,
                initial,
                span,
                at,
            }) => {
                let pos = f32::from(if *vertical {
                    e.position.x
                } else {
                    e.position.y
                });
                self.tabs[self.tab]
                    .root
                    .set_ratio(path, *initial + (pos - at) / span.max(1.));
                cx.notify()
            }
            None => {}
        }
    }
}
impl Render for Desktop {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sz = w.viewport_size();
        let tiled = w.is_maximized()
            || w.is_fullscreen()
            || matches!(w.window_decorations(),Decorations::Client{tiling,..} if tiling.top||tiling.bottom||tiling.left||tiling.right);
        let floating = !tiled && self.settings.border;
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let inset = if floating && wayland {
            SHADOW_MARGIN
        } else {
            0.
        };
        let stroke = if floating { 1. } else { 0. };
        let radius: f32 = if floating { 10. } else { 0. };
        let width = (f32::from(sz.width) - 2. * (inset + stroke)).max(100.);
        let height = (f32::from(sz.height) - 2. * (inset + stroke) - 33.).max(1.);
        w.set_client_inset(px(inset));
        if self.tabs.is_empty() {
            return div().id("desktop");
        }
        let title = self.active().read(cx).title();
        w.set_window_title(&format!("{title} — pico"));
        let bar = self
            .bar(width, w, cx)
            .rounded_t(px((radius - 1.0_f32).max(0.)));
        let deck = self.paint_tree(&self.tabs[self.tab].root, vec![], width, height, cx);
        let mut surface = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(terminal::PAPER))
            .rounded(px(radius))
            .when(floating, |d| d.border_1().border_color(rgb(0x535452)))
            .when(inset > 0., |d| {
                d.shadow(vec![
                    BoxShadow {
                        color: rgba(0x0000003c).into(),
                        offset: point(px(0.), px(KEY_OFFSET)),
                        blur_radius: px(KEY_SIGMA),
                        spread_radius: px(0.),
                    },
                    BoxShadow {
                        color: rgba(0x0000001f).into(),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(6.),
                        spread_radius: px(0.),
                    },
                ])
            })
            .overflow_hidden()
            .child(bar)
            .child(
                div()
                    .relative()
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .child(deck),
            );
        if self.overlay != Layer::None {
            surface = surface.child(self.render_overlay(width, height, w, cx));
        }
        div()
            .id("desktop")
            .relative()
            .size_full()
            .p(px(inset))
            .font_family(".SystemUIFont")
            .text_color(rgb(0xefe1bf))
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(Self::move_drag))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    if s.drag.take().is_some() {
                        cx.notify()
                    }
                }),
            )
            .on_mouse_down(MouseButton::Left, move |e, w, cx| {
                if !tiled && let Some(side) = edge(e.position, sz, inset) {
                    w.start_window_resize(side);
                    cx.stop_propagation()
                }
            })
            .child(surface)
    }
}
