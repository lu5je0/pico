use super::*;
use crate::motion::{GAP, Label, MAX_WIDTH, PLUS_WIDTH};
use gpui::{prelude::*, *};

// The GPUI shader samples out to three standard deviations, not one CSS
// blur radius. Keep the entire shadow, including its offset, inside the buffer.
const KEY_SIGMA: f32 = 12.;
const KEY_OFFSET: f32 = 12.;
pub const SHADOW_MARGIN: f32 = KEY_OFFSET + 3. * KEY_SIGMA;

pub struct Icons;
impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let shape = match path {
            "paw.svg" => {
                "M3.1 11.4 3.9 4.2Q4 2.9 5.3 3.7L9 6Q12 5.2 15 6L18.7 3.7Q20 2.9 20.1 4.2L20.9 11.4C23.6 17.8 18 20.9 12 20.9S.4 17.8 3.1 11.4Z M7 10.8l2.5 2-2.5 2 M17 10.8l-2.5 2 2.5 2 M10.7 16.4h2.6"
            }
            "settings.svg" => {
                "M10 2h4l.8 2.7 2 .9 2.5-1.3 2.4 3-1.8 2.1.5 2.2 2.2 1.3-1 3.7-2.7.2-1.5 1.7.3 2.7-3.5 1.5-1.9-2.1h-2.1l-1.9 2-3.4-1.8.6-2.6-1.4-1.7-2.8-.4-.7-3.6 2.3-1.3.5-2.1-1.6-2.3 2.4-2.7 2.6 1.2 2-.9Z M15.7 12a3.7 3.7 0 1 1-7.4 0 3.7 3.7 0 0 1 7.4 0"
            }
            "history.svg" => "M3 5v6h6 M3 11a9 9 0 1 1 2 7 M12 7v5l4 2",
            "plus.svg" => "M5 12h14 M12 5v14",
            "close.svg" => "M5 5l14 14 M5 19L19 5",
            "down.svg" => "M5 9l7 6 7-6",
            "minimize.svg" => "M5 9.2l7 5.6 7-5.6",
            "maximize.svg" => "M5 14.8l7-5.6 7 5.6",
            "up.svg" => "M5 15l7-6 7 6",
            "server.svg" => {
                "M4 3h16a1 1 0 0 1 1 1v6H3V4a1 1 0 0 1 1-1Z M3 14h18v6a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1Z M7 6.5h1 M7 17.5h1"
            }
            "shell.svg" => "M4 5l7 7-7 7 M13 19h7",
            "right.svg" => "M9 5l7 7-7 7",
            "back.svg" => "M14 5l-7 7 7 7",
            "check.svg" => "M4 12l5 5L20 6",
            "edit.svg" => "M4 16L17 3l4 4L8 20l-5 1z M14 6l4 4",
            "refresh.svg" => {
                "M20 3v6h-6 M4 21v-6h6 M20 9a8.5 8.5 0 0 0-15-3 M4 15a8.5 8.5 0 0 0 15 3"
            }
            "copy.svg" => "M9 8h12v13H9z M6 16H3V3h12v2",
            _ => return Ok(None),
        };
        let data = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path d="{shape}" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
        );
        Ok(Some(Cow::Owned(data.into_bytes())))
    }
    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(vec![])
    }
}
pub fn icon(name: &'static str, n: f32, color: u32) -> Svg {
    svg()
        .path(format!("{name}.svg"))
        .size(px(n))
        .text_color(rgb(color))
}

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
    fn tool(name: &'static str, n: f32, width: f32, lit: bool) -> Stateful<Div> {
        div()
            .id(name)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(px(width))
            .h(px(28.))
            .rounded(px(6.))
            .when(lit, |d| d.bg(rgb(0x525352)))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(0x515250)))
            .child(icon(name, n, if lit { 0xffe0b8 } else { 0xe8c9a5 }))
    }
    fn bar(&mut self, width: f32, w: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let count = self.tabs.len();
        let space = (width - 45. - PLUS_WIDTH - 98.).max(70.);
        let capacity = (((space + GAP) / (70. + GAP)).floor() as usize)
            .max(1)
            .min(count);
        let tw = ((space + GAP) / capacity as f32 - GAP).clamp(70., MAX_WIDTH);
        if self.tab < self.tab_start {
            self.tab_start = self.tab
        }
        if self.tab >= self.tab_start + capacity {
            self.tab_start = self.tab + 1 - capacity
        }
        self.tab_start = self.tab_start.min(count - capacity);
        let bg = if w.is_window_active() {
            0x393a39
        } else {
            0x2c2c2c
        };
        let mut bar = div()
            .id("title")
            .flex()
            .flex_shrink_0()
            .w_full()
            .h(px(33.))
            .px(px(5.))
            .items_center()
            .bg(rgb(bg))
            .text_size(px(14.))
            .line_height(px(20.))
            .on_scroll_wheel(cx.listener(|s, e: &ScrollWheelEvent, w, cx| {
                let dy = e.delta.pixel_delta(px(20.)).y;
                if dy != px(0.) {
                    let n = s.tabs.len();
                    s.switch((s.tab + if dy > px(0.) { n - 1 } else { 1 }) % n, w, cx)
                }
            }))
            .child(
                Self::tool("paw", 21., 35., self.overlay == Layer::Settings)
                    .relative()
                    .when(self.has_sessions(), |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .right(px(2.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(0x9dd08e)),
                        )
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.popup(Layer::Settings, w, cx))),
            )
            .child(div().w(px(5.)).flex_shrink_0());
        let labels = (self.tab_start..self.tab_start + capacity)
            .map(|i| {
                let tab = &self.tabs[i];
                let p = tab.active.read(cx);
                Label {
                    index: i,
                    key: tab.key,
                    title: if p.previewing() {
                        format!("{} · 预览", p.title())
                    } else {
                        p.title()
                    },
                    active: i == self.tab,
                    dot: if p.exit.is_some() {
                        Some(0xfe6142)
                    } else if p.id.is_some() {
                        Some(0x9dd08e)
                    } else {
                        None
                    },
                }
            })
            .collect();
        let drag = match self.drag {
            Some(Drag::Tab { origin, pos, .. })
                if (f32::from(w.mouse_position().x) - pos).abs() >= 4. =>
            {
                Some((
                    self.tabs[self.tab].key,
                    (origin + f32::from(w.mouse_position().x) - pos)
                        .clamp(0., (space - tw).max(0.)),
                ))
            }
            _ => None,
        };
        let strip = self.motion.sample(
            labels,
            (width, w.scale_factor(), self.tab_start),
            tw,
            drag,
            std::time::Instant::now(),
        );
        if strip.moving {
            w.request_animation_frame();
        }
        let mut rail = div()
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |e, w, _| {
                if e.click_count == 2 {
                    w.zoom_window()
                } else {
                    w.start_window_move()
                }
            })
            .on_mouse_down(MouseButton::Right, |e, w, _| w.show_window_menu(e.position));
        for tick in strip.chips {
            let i = tick.label.index;
            let key = tick.label.key;
            let active = tick.label.active;
            let title = tick.label.title;
            let x = tick.x;
            let chip = div()
                .id(("tab", key))
                .absolute()
                .top(px(2.5))
                .left(px(x))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .w(px(tick.width))
                .h(px(28.))
                .overflow_hidden()
                .opacity(tick.opacity)
                .bg(rgb(tick.bg))
                .text_color(rgb(tick.fg))
                .when(!tick.closing, |chip| {
                    chip.on_hover(cx.listener(move |s, over: &bool, _, cx| {
                        if *over {
                            s.motion.hover = Some(key)
                        } else if s.motion.hover == Some(key) {
                            s.motion.hover = None
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            s.switch(i, w, cx);
                            s.drag = Some(Drag::Tab {
                                origin: x,
                                pos: f32::from(e.position.x),
                                start: i,
                                width: tw + GAP,
                            });
                            cx.stop_propagation()
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |s, _, w, cx| {
                            s.close_tab(i, w, cx);
                            cx.stop_propagation()
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |s, _, w, cx| {
                            s.switch(i, w, cx);
                            s.popup(Layer::TabMenu, w, cx);
                            cx.stop_propagation();
                        }),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .pl(px(9.))
                        .pr(px(25.))
                        .overflow_hidden()
                        .when_some(tick.label.dot, |d, color| {
                            d.child(div().size(px(6.)).mr(px(6.)).rounded_full().bg(rgb(color)))
                        })
                        .child(div().truncate().child(title)),
                )
                .child(
                    div()
                        .id(("close", key))
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .size(px(20.))
                        .rounded_full()
                        .flex()
                        .justify_center()
                        .items_center()
                        .when(!tick.closing, |d| {
                            d.cursor_pointer()
                                .hover(|d| d.bg(rgba(0xffffff32)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.close_tab(i, w, cx)
                                }))
                        })
                        .child(icon(
                            "close",
                            11.5,
                            if active { 0xc2c2c3 } else { 0x909195 },
                        )),
                );
            rail = rail.child(chip);
        }
        let add = div()
            .id("plus")
            .absolute()
            .top(px(2.5))
            .left(px(strip.plus))
            .w(px(PLUS_WIDTH))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .cursor_pointer()
            .bg(rgba(0xffffff00 | (strip.tint * 31.) as u32))
            .child(icon("plus", 20., 0xacadac))
            .on_hover(cx.listener(|s, over: &bool, _, cx| {
                s.motion.plus_hover = *over;
                cx.notify()
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.popup(
                        Layer::Servers(
                            (f32::from(e.position.x)
                                - f32::from(w.client_inset().unwrap_or(px(0.))))
                                as i32,
                        ),
                        w,
                        cx,
                    )
                }),
            )
            .on_click(cx.listener(|s, _, w, cx| s.local(s.active().read(cx).cwd(), None, w, cx)));
        bar = bar.child(rail.child(add)).when(self.prefix, |d| {
            d.child(
                div()
                    .px_2()
                    .text_color(rgb(0xe8d4a4))
                    .text_size(px(12.))
                    .child("Ctrl+B"),
            )
        });
        for (i, name) in ["minimize", "maximize", "close"].iter().enumerate() {
            bar = bar.child(
                div()
                    .id(("win", i))
                    .h(px(28.))
                    .w(px(28.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .items_center()
                    .group("window-control")
                    .relative()
                    .on_click(cx.listener(move |_, _, w, _| match i {
                        0 => w.minimize_window(),
                        1 => w.zoom_window(),
                        _ => w.remove_window(),
                    }))
                    .child(icon(name, if i == 2 { 15.5 } else { 17. }, 0xf8f8f8))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(0.)
                            .group_hover("window-control", |d| d.opacity(1.))
                            .child(icon(name, if i == 2 { 16.5 } else { 18. }, 0xffffff)),
                    ),
            );
        }
        bar
    }
    fn paint_tree(
        &self,
        node: &Node,
        path: Vec<bool>,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            Node::Leaf(v) => div()
                .relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(v.clone())
                .into_any_element(),
            Node::Split {
                vertical,
                fraction,
                left,
                right,
            } => {
                let axis = *vertical;
                let frac = *fraction;
                let span = if axis { width } else { height };
                let a = (span - 1.) * frac;
                let b = (span - 1.) - a;
                let mut lp = path.clone();
                lp.push(false);
                let mut rp = path.clone();
                rp.push(true);
                let first = self.paint_tree(
                    left,
                    lp,
                    if axis { a } else { width },
                    if axis { height } else { a },
                    cx,
                );
                let second = self.paint_tree(
                    right,
                    rp,
                    if axis { b } else { width },
                    if axis { height } else { b },
                    cx,
                );
                let divider = div()
                    .id(("divider", right.leaves()[0].entity_id()))
                    .absolute()
                    .map(|d| {
                        if axis {
                            d.left(px(a - 3.))
                                .w(px(7.))
                                .h_full()
                                .cursor(CursorStyle::ResizeLeftRight)
                        } else {
                            d.top(px(a - 3.))
                                .h(px(7.))
                                .w_full()
                                .cursor(CursorStyle::ResizeUpDown)
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                            s.drag = Some(Drag::Divider {
                                path: path.clone(),
                                vertical: axis,
                                initial: frac,
                                span,
                                at: f32::from(if axis { e.position.x } else { e.position.y }),
                            });
                            cx.stop_propagation();
                        }),
                    );
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .when(!axis, |d| d.flex_col())
                    .child(
                        div()
                            .flex_shrink_0()
                            .map(|d| {
                                if axis {
                                    d.h_full().w(px(a))
                                } else {
                                    d.w_full().h(px(a))
                                }
                            })
                            .child(first),
                    )
                    .child(div().flex_shrink_0().bg(rgb(0x504945)).map(|d| {
                        if axis {
                            d.w(px(1.)).h_full()
                        } else {
                            d.h(px(1.)).w_full()
                        }
                    }))
                    .child(div().flex_1().min_w_0().min_h_0().size_full().child(second))
                    .child(divider)
                    .into_any_element()
            }
        }
    }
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
            .bg(rgb(pane::PAPER))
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
