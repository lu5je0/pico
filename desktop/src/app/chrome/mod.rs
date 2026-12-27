//! Window frame, resize hit areas and drag gestures.
mod resize;
mod splits;
mod tabs;

use super::*;

// The GPUI shader samples out to three standard deviations, not one CSS
// blur radius. Keep the entire shadow, including its offset, inside the buffer.
pub(super) const RAIL_LEFT: f32 = if cfg!(target_os = "macos") { 123. } else { 45. };
const KEY_SIGMA: f32 = 12.;
const KEY_OFFSET: f32 = 12.;
pub const SHADOW_MARGIN: f32 = KEY_OFFSET + 3. * KEY_SIGMA;
pub enum Drag {
    Tab {
        key: usize,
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
impl Desktop {
    fn drag_layer(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        let pos = w.mouse_position();
        let sz = w.viewport_size();
        let detached = !self.rail.inside(pos);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor(CursorStyle::ClosedHand)
            .on_mouse_move(cx.listener(Self::move_drag))
            .when(detached, |layer| {
                layer.child(
                    div()
                        .absolute()
                        .flex()
                        .items_center()
                        .gap_2()
                        .left(px((f32::from(pos.x) - 86.)
                            .clamp(2., (f32::from(sz.width) - 180.).max(2.))))
                        .top(px((f32::from(pos.y) - 16.)
                            .clamp(2., (f32::from(sz.height) - 36.).max(2.))))
                        .h(px(32.))
                        .w(px(176.))
                        .px_3()
                        .rounded(px(7.))
                        .bg(rgb(0x515254))
                        .border_1()
                        .border_color(rgb(0x848586))
                        .text_color(rgb(0xeeeeee))
                        .text_size(px(14.))
                        .child("↗")
                        .child(div().truncate().child(self.active().read(cx).title())),
                )
            })
    }
    fn finish_drag(&mut self, e: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if let Drag::Tab { key, .. } = drag {
            self.motion.hover = None;
            if !self.rail.inside(e.position) {
                self.drop_tab(key, e.position, w, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn move_drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !e.dragging() {
            if self.drag.take().is_some() {
                cx.notify();
            }
            return;
        }
        match &self.drag {
            Some(Drag::Tab {
                key,
                pos,
                start,
                width,
                ..
            }) => {
                if self.tabs.get(self.tab).map(|t| t.key) != Some(*key) {
                    self.drag = None;
                    cx.notify();
                    return;
                }
                if !self.rail.inside(e.position) {
                    cx.notify();
                    return;
                }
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
        let floating = !cfg!(target_os = "macos") && !tiled && self.settings.border;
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
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_drag))
            // Occluding handles and the temporary drag layer exclude this
            // root from the hover set. Catch releases there as well.
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_drag))
            .child(surface)
            .when(
                !cfg!(target_os = "macos") && !tiled && self.drag.is_none(),
                |d| d.children(resize::handles(sz, inset)),
            )
            .map(|d| match self.drag {
                // Keep the cursor stable even if a fast drag outruns layout
                // or crosses another divider. Don't send motion to a PTY.
                Some(Drag::Tab { .. }) => d.child(self.drag_layer(w, cx)),
                Some(Drag::Divider { vertical, .. }) => d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .cursor(splits::divider_cursor(vertical))
                        .on_mouse_move(cx.listener(Self::move_drag)),
                ),
                _ => d,
            })
    }
}
