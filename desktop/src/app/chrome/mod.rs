//! Window frame, resize hit areas and drag gestures.
mod group_drag;
mod resize;
mod sidebar;
pub(super) use sidebar::{Host, Sidebar};
mod splits;
mod tabs;

use super::*;

// The GPUI shader samples out to three standard deviations, not one CSS
// blur radius. Keep the entire shadow, including its offset, inside the buffer.
pub(super) const RAIL_LEFT: f32 = if cfg!(target_os = "macos") { 123. } else { 45. };
pub(super) const BAR_HEIGHT: f32 = if cfg!(target_os = "macos") { 28. } else { 33. };
const KEY_SIGMA: f32 = 18.;
const KEY_OFFSET: f32 = 18.;
pub const SHADOW_MARGIN: f32 = KEY_OFFSET + 3. * KEY_SIGMA;
pub enum Drag {
    Right(sidebar::RightDrag),
    Tab {
        key: usize,
        origin: f32,
        press: Point<Pixels>,
        #[cfg(target_os = "macos")]
        preview: Option<mac::TabPreview>,
        #[cfg(target_os = "linux")]
        preview: Option<Subscription>,
        start: usize,
        slots: motion::TabPositions,
        group: Option<Box<group_drag::GroupDrag>>,
        target: motion::GroupTarget,
    },
    Sidebar(sidebar::Resize),
    Divider {
        path: Vec<bool>,
        vertical: bool,
        initial: f32,
        span: f32,
        at: f32,
    },
}
impl Desktop {
    fn horizontal_drag_target(
        &self,
        key: usize,
        target: motion::GroupTarget,
    ) -> Option<&Option<String>> {
        if self.rail.is_vertical()
            || !self.settings.tabs.custom_tab_groups
            || self.tabs.get(self.tab)?.key != key
        {
            return None;
        }
        match target {
            motion::GroupTarget::Keep => None,
            motion::GroupTarget::Outside => Some(&None),
            motion::GroupTarget::Member(i) => Some(&self.tabs.get(i)?.sidebar_group),
        }
    }

    fn drag_title(&self, cx: &App) -> String {
        if let Some(Drag::Tab { group: Some(g), .. }) = &self.drag {
            g.title.clone()
        } else {
            self.tabs[self.tab].title(cx)
        }
    }

    fn drag_layer(&self, w: &Window, cx: &mut Context<Self>) -> Div {
        let pos = w.mouse_position();
        let sz = w.viewport_size();
        // X11 uses a layer inside the source window. On Wayland the seat
        // owns the preview so the window's clip cannot pin it to the edge.
        let detached = !cfg!(target_os = "macos") && !sizing::wayland() && !self.rail.inside(pos);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor(CursorStyle::ClosedHand)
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
                        .child(div().truncate().child(self.drag_title(cx))),
                )
            })
    }
    fn finish_drag(&mut self, e: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        let right = matches!(self.drag, Some(Drag::Right(_)));
        if e.button
            != if right {
                MouseButton::Right
            } else {
                MouseButton::Left
            }
        {
            return;
        }
        let Some(drag) = self.drag.take() else { return };
        if let Drag::Right(gesture) = drag {
            self.finish_right_drag(gesture, e.position, w, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Drag::Sidebar(resize) = &drag
            && resize.cols != resize.initial
            && self.settings.tabs.vertical_tabs
        {
            self.change_sidebar(resize.cols, w, cx);
        }
        if let Drag::Tab {
            key,
            press,
            group,
            target,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            preview,
            ..
        } = drag
        {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            drop(preview);
            self.motion.hover = None;
            if let Some(group) = group {
                self.finish_group(*group, e.position, w, cx);
            } else if !self.rail.inside(e.position) {
                self.drop_tabs(vec![key], false, e.position, w, cx);
            } else if sidebar::dragged(press, e.position) {
                if self.rail.is_vertical() {
                    self.move_to_sidebar_group(key, e.position);
                } else if let Some(name) = self.horizontal_drag_target(key, target) {
                    self.tabs[self.tab].sidebar_group = name.clone();
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn pointer_motion(&mut self, e: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if self.menu_keyboard.is_some_and(|at| at != e.position) {
            self.menu_keyboard = None;
            cx.notify();
        }
        if self.drag.is_none() {
            return;
        }
        let button = if matches!(self.drag, Some(Drag::Right(_))) {
            MouseButton::Right
        } else {
            MouseButton::Left
        };
        if e.pressed_button != Some(button) {
            self.drag = None;
            cx.notify();
            return;
        }
        cx.stop_propagation();
        match &mut self.drag {
            Some(Drag::Right(gesture)) => {
                gesture.update(e.position);
                cx.notify();
            }
            Some(Drag::Tab {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                preview,
                key,
                press,
                start,
                slots,
                group,
                target,
                ..
            }) => {
                if let Some(g) = group {
                    if !g.valid(&self.tabs) {
                        self.drag = None;
                        cx.notify();
                        return;
                    }
                    g.moving |= sidebar::dragged(*press, e.position);
                    if !g.moving {
                        return;
                    }
                    g.slide = None;
                } else if self.tabs.get(self.tab).map(|t| t.key) != Some(*key) {
                    self.drag = None;
                    cx.notify();
                    return;
                }
                if !self.rail.inside(e.position) {
                    let title = || {
                        group
                            .as_ref()
                            .map_or_else(|| self.tabs[self.tab].title(cx), |g| g.title.clone())
                    };
                    #[cfg(target_os = "linux")]
                    if sizing::wayland() {
                        if preview.is_some() {
                            return;
                        }
                        let title = title();
                        match tabs::drag_cursor(_w, cx, &title) {
                            Ok(cursor) => *preview = Some(cursor),
                            Err(error) => {
                                eprintln!("无法显示标签拖动预览 · {error:#}");
                                self.drag = None;
                            }
                        }
                        cx.notify();
                        return;
                    }
                    #[cfg(target_os = "macos")]
                    preview
                        .get_or_insert_with(|| mac::TabPreview::new(&title()))
                        .move_to(_w, e.position);
                    cx.notify();
                    return;
                }
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                preview.take();
                let dx = f32::from(e.position.x - press.x);
                if let Some(g) = group {
                    g.update(slots, dx);
                    cx.notify();
                    return;
                }
                if let Some(new) = self.rail.reorder(&mut self.tabs, self.tab, e.position) {
                    self.tab = new;
                    cx.notify();
                    return;
                }
                let new = if self.settings.tabs.custom_tab_groups
                    && sidebar::dragged(*press, e.position)
                {
                    let (index, membership) = slots.grouped_drop(
                        *start,
                        dx,
                        self.rail.strip_x(e.position),
                        self.tabs.len(),
                    );
                    *target = membership;
                    index
                } else {
                    *target = motion::GroupTarget::Keep;
                    slots.nearest(*start, dx, self.tabs.len())
                };
                if self.tab != new {
                    let t = self.tabs.remove(self.tab);
                    self.tabs.insert(new, t);
                    self.tab = new;
                }
                cx.notify()
            }
            Some(Drag::Sidebar(resize)) => {
                if resize.adjust(f32::from(e.position.x)) {
                    cx.notify()
                }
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
                    .set_ratio(path, *initial + (pos - *at) / span.max(1.));
                cx.notify()
            }
            None => {}
        }
    }
}

// Mask off pixels hidden under the opaque terminal. Snap the shared seams
// to device pixels so two translucent edges never blend at the same sample.
fn paint_perimeter(
    w: &mut Window,
    rect: Bounds<Pixels>,
    band: Pixels,
    mut paint: impl FnMut(&mut Window),
) {
    let scale = w.scale_factor();
    let snap = |p: Pixels| (p * scale).round() / scale;
    let inner = rect.dilate(-band);
    if inner.size.width <= px(1.) || inner.size.height <= px(1.) {
        return paint(w);
    }
    let top = snap(inner.top());
    let bottom = snap(inner.bottom());
    let left = snap(inner.left());
    let right = snap(inner.right());
    for (a, b) in [
        (rect.origin, point(rect.right(), top)),
        (point(rect.left(), bottom), rect.bottom_right()),
        (point(rect.left(), top), point(left, bottom)),
        (point(right, top), point(rect.right(), bottom)),
    ] {
        let bounds = Bounds::from_corners(a, b);
        w.with_content_mask(Some(ContentMask { bounds }), |w| paint(w));
    }
}

impl Render for Desktop {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !matches!(self.drag, Some(Drag::Divider { .. })) {
            self.store_groups(cx);
        }
        let viewport = w.viewport_size();
        let tiled = sizing::tiled(w);
        let floating = !cfg!(target_os = "macos") && !tiled && self.settings.border;
        let wayland = sizing::wayland();
        let inset = if floating && wayland {
            SHADOW_MARGIN
        } else {
            0.
        };
        let stroke: f32 = if floating { 1. } else { 0. };
        let radius: f32 = if floating { 10. } else { 0. };
        let steps = self
            .settings
            .step_resize
            .then(|| sizing::Steps::new(self.pt, &self.settings, w.scale_factor(), stroke));
        #[cfg(target_os = "macos")]
        mac::style(w, steps.map(|s| s.step()));
        // Wayland applies the grid to actual configure events. Painting at
        // a different size would desynchronize the frame and resize grips.
        let grid = steps
            .filter(|_| wayland && !tiled)
            .map(|step| (step, inset));
        if self.resize_grid != grid {
            self.resize_grid = grid;
            // Initial size, scale, safe area and zoom can change without
            // an interactive configure. Align the first settled frame too.
            if grid.is_some() {
                self.schedule_resize(w, cx);
            }
            w.set_resize_constraint(grid.map(|(step, inset)| {
                Box::new(move |size| step.nearest(size, inset))
                    as Box<dyn Fn(Size<Pixels>) -> Size<Pixels>>
            }));
        }
        let sz = viewport;
        let width = (f32::from(sz.width) - 2. * (inset + stroke)).max(100.);
        let height = (f32::from(sz.height) - 2. * (inset + stroke) - BAR_HEIGHT).max(1.);
        let safe = self.settings.safe_area;
        let safe_width = (width - safe.left - safe.right).max(1.);
        let safe_height = (height - safe.top - safe.bottom).max(1.);
        w.set_client_inset(px(inset));
        if self.tabs.is_empty() {
            return div().id("desktop");
        }
        let title = self.tabs[self.tab].title(cx);
        #[cfg(target_os = "macos")]
        let title = tabs::native_title(&title);
        #[cfg(not(target_os = "macos"))]
        let title = title.as_str();
        if self.window_title.as_deref() != Some(title) {
            if title.is_empty() {
                w.set_window_title("pico");
            } else {
                w.set_window_title(&format!("{title} — pico"));
            }
            self.window_title = Some(title.to_owned());
        }
        if self.settings.tabs.vertical_tabs != self.rail.is_vertical() {
            self.motion = motion::Motion::default();
            self.sidebar.reset_selection();
        }
        let (side, side_width) = if self.settings.tabs.vertical_tabs {
            let (side, width) = self.vertical_sidebar(safe_width, height, inset + stroke, w, cx);
            (Some(side), width)
        } else {
            (None, 0.)
        };
        let bar = self
            .bar(width, side_width, w, cx)
            .rounded_t(px((radius - 1.0_f32).max(0.)));
        let deck = self.paint_tree(
            &self.tabs[self.tab].root,
            vec![],
            (safe_width - side_width).max(1.),
            safe_height,
            cx,
        );
        let surface_size = size(sz.width - px(2. * inset), sz.height - px(2. * inset));
        let mut surface = div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(surface_size.width)
            .h(surface_size.height)
            .bg(rgb(terminal::PAPER))
            .rounded(px(radius))
            .when(floating, |d| d.p(px(stroke)))
            .overflow_hidden()
            .child(bar)
            .child(
                div()
                    .flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .children(side)
                    .child(
                        div()
                            .relative()
                            .min_h_0()
                            .min_w_0()
                            .flex_1()
                            .pt(px(safe.top))
                            .pr(px(safe.right))
                            .pb(px(safe.bottom))
                            .pl(px(safe.left))
                            .overflow_hidden()
                            .child(deck),
                    ),
            );
        if self.overlay != Layer::None {
            surface = surface.child(self.render_overlay(width, height, stroke, cx));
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
            .map(|d| {
                #[cfg(target_os = "macos")]
                let d = d
                    .on_action(mac::confirm_quit)
                    .on_action(mac::minimize_window)
                    .when(self.editor.is_none() && self.name_field.is_none(), |d| {
                        d.on_action(cx.listener(Self::global_command))
                    });
                d
            })
            .on_key_down(cx.listener(Self::on_key))
            // Capture a grabbed pointer even beyond the source window, before
            // any terminal or resize handle can consume the release.
            .child({
                let dragging = self.drag.is_some();
                let keyboard = self.menu_keyboard;
                let motion = cx.listener(Self::pointer_motion);
                let release = cx.listener(Self::finish_drag);
                canvas(
                    |_, _, _| (),
                    move |_, _, w, _| {
                        w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                            if phase == DispatchPhase::Capture
                                && (dragging
                                    || e.dragging()
                                    || keyboard.is_some_and(|at| at != e.position))
                            {
                                motion(e, w, cx);
                            }
                        });
                        w.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                            if phase == DispatchPhase::Capture
                                && matches!(e.button, MouseButton::Left | MouseButton::Right)
                            {
                                release(e, w, cx);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0()
            })
            .when(inset > 0., |d| {
                let active = w.is_window_active();
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, w, _| {
                            let shadow = BoxShadow {
                                color: rgba(if active { 0x000000b3 } else { 0x00000066 }).into(),
                                offset: point(px(0.), px(KEY_OFFSET)),
                                blur_radius: px(KEY_SIGMA),
                                spread_radius: px(0.),
                            };
                            // Include the offset so the top strip also intersects the
                            // unblurred shadow bounds used by GPUI's scene culling.
                            paint_perimeter(w, bounds, px(inset + KEY_OFFSET + 2.), |w| {
                                w.paint_shadows(
                                    bounds.dilate(-px(inset)),
                                    px(radius).into(),
                                    std::slice::from_ref(&shadow),
                                );
                            });
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            })
            .child(surface)
            .when(floating, |d| {
                // AppKit puts a thin dark keyline *outside* its light rim.
                // Keep both outside the content so the last cell never loses a pixel.
                let scale = w.scale_factor();
                let rim = px(scale.round().max(1.) / scale);
                let line = px(1. / scale);
                let active = w.is_window_active();
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, w, _| {
                            let edge =
                                |r: Bounds<Pixels>, radius: f32, thickness: Pixels, color: u32| {
                                    quad(
                                        r,
                                        px(radius),
                                        rgba(0),
                                        thickness,
                                        rgba(color),
                                        BorderStyle::Solid,
                                    )
                                };
                            // Split at a physical pixel boundary. A half-pixel seam can
                            // otherwise be clipped out of both strips at fractional DPI.
                            let seam = bounds.top() + px(BAR_HEIGHT + stroke);
                            let mut title = bounds;
                            title.size.height = (seam * scale).round() / scale - bounds.top();
                            let mut body = bounds;
                            body.origin.y = title.bottom();
                            body.size.height -= title.size.height;
                            paint_perimeter(w, bounds.dilate(line), px(radius + 3.), |w| {
                                if inset > 0. {
                                    w.paint_quad(edge(
                                        bounds.dilate(line),
                                        radius + f32::from(line),
                                        line,
                                        if active { 0x000000ee } else { 0x000000c0 },
                                    ));
                                }
                                // The active Kitty rim samples #4d4e4d over its
                                // titlebar and #3b3b3b over the terminal.
                                for (clip, tint) in [
                                    (title, if active { 0x4d4e4dff } else { 0x424242ff }),
                                    (body, if active { 0x3b3b3bff } else { 0x393939ff }),
                                ] {
                                    w.with_content_mask(Some(ContentMask { bounds: clip }), |w| {
                                        w.paint_quad(edge(bounds, radius, rim, tint))
                                    });
                                }
                            });
                        },
                    )
                    .absolute()
                    .top(px(inset))
                    .left(px(inset))
                    .w(surface_size.width)
                    .h(surface_size.height),
                )
            })
            .when(
                !cfg!(target_os = "macos") && !tiled && self.drag.is_none(),
                |d| d.children(resize::handles(sz, inset, steps.map(|s| s.hints()))),
            )
            .map(|d| match self.drag {
                // Keep the cursor stable even if a fast drag outruns layout
                // or crosses another divider. Don't send motion to a PTY.
                Some(Drag::Tab { .. }) => d.child(self.drag_layer(w, cx)),
                Some(Drag::Right(ref gesture)) if gesture.moving => d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .cursor(CursorStyle::ClosedHand),
                ),
                Some(Drag::Sidebar(_)) | Some(Drag::Divider { .. }) => d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .cursor(splits::divider_cursor(!matches!(
                            self.drag,
                            Some(Drag::Divider {
                                vertical: false,
                                ..
                            })
                        ))),
                ),
                _ => d,
            })
    }
}
