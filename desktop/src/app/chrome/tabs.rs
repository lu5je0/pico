//! Tab strip, motion and window controls.
mod bands;
use super::*;
use crate::app::{
    icons::icon,
    motion::{GAP, Label, MAX_WIDTH, PLUS_WIDTH},
};

const MAC: bool = cfg!(target_os = "macos");
const H: f32 = if MAC { 24. } else { 28. };
const MENU_WIDTH: f32 = 35.;
const MENU_GAP: f32 = 5.;
const MIN_TAB: f32 = if MAC { 60. } else { 70. };

fn tab_divider(scale: f32, center: f32, progress: f32, opacity: f32) -> AnyElement {
    let height = 13. * progress;
    // Rounding the two edges separately can turn identical lines into
    // alternating one- and two-pixel strokes on the same display.
    let physical = (1.5 * scale).round().max(1.);
    let left = (center * scale - physical * 0.5).round() / scale;
    div()
        .absolute()
        .left(px(left))
        .top(px((BAR_HEIGHT - height) * 0.5))
        .h(px(height))
        .w(px(physical / scale))
        .rounded_full()
        .bg(rgba(0xffffff25))
        .opacity(progress * opacity)
        .into_any_element()
}

#[cfg(target_os = "linux")]
fn drag_svg(title: &str) -> String {
    // OSC titles can come from a remote shell. Only interpolate escaped,
    // bounded text into the preview, never raw markup.
    let label = title
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{fffe}' | '\u{ffff}'))
        .take(64)
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="176" height="40">
            <rect x=".5" y="7.5" width="175" height="32" rx="7" fill="#515254" stroke="#848586"/>
            <path d="M81 8 88 1 95 8" fill="#515254" stroke="#bdbdbd" stroke-linejoin="round"/>
            <path d="M13 28 23 18M15 18H23V26" fill="none" stroke="#eee" stroke-width="1.6"/>
            <clipPath id="label"><rect x="32" y="9" width="134" height="29"/></clipPath>
            <text x="33" y="29" font-family="Noto Sans, DejaVu Sans, sans-serif" font-size="14" fill="#eee" clip-path="url(#label)">{label}</text>
        </svg>"##
    )
}

#[cfg(target_os = "linux")]
pub(super) fn drag_cursor(w: &Window, cx: &App, title: &str) -> Result<Subscription> {
    w.show_drag_cursor(drag_svg(title).as_bytes(), point(88, 1), cx)
}

#[cfg(all(test, target_os = "linux"))]
mod drag_tests {
    #[test]
    fn drag_title_is_plain_text() {
        let svg = super::drag_svg("dev & </text><image/>\n");
        assert!(svg.contains("dev &amp; &lt;/text&gt;&lt;image/&gt;</text>"));
        assert!(!svg.contains("<image"));
    }
}

fn spinner(text: &str) -> Option<char> {
    text.chars()
        .next()
        .filter(|ch| ('\u{2800}'..='\u{28ff}').contains(ch))
}

// AppKit invalidates the mouse cursor when NSWindow's title changes.
// Keep the animated cell in the tab strip and only publish its stable label.
pub(super) fn native_title(text: &str) -> &str {
    match spinner(text) {
        Some(ch) => text[ch.len_utf8()..].trim_start(),
        None => text,
    }
}

#[cfg(test)]
mod title_tests {
    use super::native_title;
    #[test]
    fn native_title_ignores_animation_but_tracks_real_changes() {
        for frame in ["⠋ Codex", "⠙ Codex", "⠹Codex", "⠸ Codex", "Codex"] {
            assert_eq!(native_title(frame), "Codex");
        }
        assert_eq!(native_title("⠇  审查代码"), "审查代码");
        assert_eq!(native_title("zsh"), "zsh");
        assert_eq!(native_title("build ⠙"), "build ⠙");
        assert_eq!(native_title("⠁"), "");
    }
}

// At tab sizes some fonts draw the empty Braille cells almost as brightly
// as the filled ones. Keep a stable advance and paint only the set dots.
pub(super) fn tab_title(
    w: &Window,
    mut text: String,
    width: f32,
    em: f32,
    color: u32,
    directory: Option<(String, u32)>,
) -> Div {
    let mask = spinner(&text);
    let mut title = div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .max_w(px(width));
    let mut available = width;
    if let Some(ch) = mask {
        text.drain(..ch.len_utf8());
        let advance = (em * 0.65).round();
        available -= advance;
        let mut glyph = div().relative().flex_shrink_0().w(px(advance)).h(px(em));
        let step = em / 4.;
        let dot = (step * 0.65).max(1.5);
        for (row, bits) in [[0, 3], [1, 4], [2, 5], [6, 7]].iter().enumerate() {
            for (col, bit) in bits.iter().enumerate() {
                if (ch as u32) & (1 << bit) != 0 {
                    glyph = glyph.child(
                        div()
                            .absolute()
                            .rounded_full()
                            .size(px(dot))
                            .bg(rgb(color))
                            .left(px((advance - step - dot) * 0.5 + col as f32 * step))
                            .top(px((step - dot) * 0.5 + row as f32 * step)),
                    );
                }
            }
        }
        title = title.child(glyph);
    }
    // A width-constrained flex child can clip the last glyph before GPUI
    // applies text overflow. Measure at the tab font size, on grapheme edges.
    use unicode_segmentation::UnicodeSegmentation;
    let shape = |value: &str| {
        let run = TextRun {
            len: value.len(),
            font: font(".SystemUIFont"),
            color: rgb(color).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        w.text_system()
            .shape_line(value.to_owned().into(), px(em), &[run], None)
    };
    let line = shape(&text);
    if line.width > px(available) {
        let limit = px(available - 1.) - shape("…").width;
        let cut = text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|i| line.x_for_index(*i) <= limit)
            .last()
            .unwrap_or(0);
        text.truncate(cut);
        if limit >= px(0.) {
            text.push('…')
        }
    }
    title = title.child(div().whitespace_nowrap().child(text));
    let remaining = px(available - 8.) - line.width;
    if let Some((mut path, tint)) = directory
        && remaining >= px(em)
    {
        let shaped = shape(&path);
        if shaped.width > remaining {
            // Keep the useful end of a long directory. Do not split a cluster.
            let skip = shaped.width - remaining + shape("…").width;
            let Some((cut, _)) = path
                .grapheme_indices(true)
                .find(|(index, _)| shaped.x_for_index(*index) >= skip)
            else {
                return title;
            };
            path.replace_range(..cut, "…");
        }
        title = title.child(
            div()
                .ml(px(6.))
                .whitespace_nowrap()
                .text_color(rgb(tint))
                .child(path),
        );
    }
    title
}

impl Desktop {
    pub(super) fn tab_label(&self, i: usize, cx: &App) -> Label {
        let tab = &self.tabs[i];
        let p = tab.active.read(cx);
        Label {
            index: i,
            key: tab.key,
            title: if p.previewing() {
                format!("{} · 预览", tab.title(cx))
            } else {
                tab.title(cx)
            },
            active: i == self.tab,
            directory: None,
            accent: 0xffb784,
            divider: false,
            dot: if p.exit.is_some() {
                Some(0xfe6142)
            } else if p.id.is_some() {
                Some(if p.is_local() {
                    sessions::LOCAL_DOT
                } else {
                    sessions::REMOTE_DOT
                })
            } else {
                None
            },
        }
    }
    pub(super) fn tab_events(
        chip: Stateful<Div>,
        i: usize,
        key: usize,
        x: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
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
                    key,
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    preview: None,
                    origin: x,
                    press: e.position,
                    start: i,
                    slots: s.rail.positions.clone(),
                    group: None,
                    target: motion::GroupTarget::Keep,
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
            cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                if s.settings.tabs.vertical_tabs {
                    s.drag = Some(Drag::Right(sidebar::RightDrag::tab(key, e.position)));
                    cx.notify();
                } else {
                    s.popup(Layer::TabMenu(key, Some(e.position)), w, cx);
                }
                cx.stop_propagation();
            }),
        )
    }
    fn menu_button(lit: bool) -> Stateful<Div> {
        // Bare filenames can parse as URI authorities. Resolve the local asset explicitly.
        let cat = ImageSource::Resource(Resource::Embedded("panel.svg".into()));
        div()
            .id("panel")
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(px(MENU_WIDTH))
            .h(px(H))
            .rounded(px(6.))
            .when(lit, |d| d.bg(rgb(0x525352)))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(0x515250)))
            // GPUI's svg() tints a monochrome mask. Keep the launcher colors here.
            .child(img(cat).size(px(if MAC { 18. } else { 21. })))
    }
    pub(super) fn bar(
        &mut self,
        width: f32,
        side_width: f32,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let bg = if self.settings.tabs.vertical_tabs {
            sidebar::BACKGROUND
        } else if w.is_window_active() {
            0x27272a
        } else {
            0x232326
        };
        let recovery = self.session_dot(cx);
        let bar = div()
            .id("title")
            .relative()
            .overflow_hidden()
            .flex()
            .flex_shrink_0()
            .w_full()
            .h(px(BAR_HEIGHT))
            .pl(px(super::RAIL_LEFT - MENU_WIDTH - MENU_GAP))
            .pr(px(5.))
            .items_center()
            .bg(rgb(bg))
            .when(self.settings.tabs.vertical_tabs, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px((side_width - 1.).max(0.)))
                        .right_0()
                        .border_l_1()
                        .border_color(rgb(sidebar::DIVIDER))
                        .bg(rgb(0x2c2e34)),
                )
            })
            .text_size(px(self.settings.tab_font_size))
            .line_height(px(20.))
            .on_scroll_wheel(cx.listener(|s, e: &ScrollWheelEvent, w, cx| {
                let dy = e.delta.pixel_delta(px(20.)).y;
                if dy != px(0.) {
                    let n = s.tabs.len();
                    s.switch((s.tab + if dy > px(0.) { n - 1 } else { 1 }) % n, w, cx)
                }
            }))
            .child(
                Self::menu_button(self.overlay == Layer::Settings)
                    .relative()
                    .when_some(
                        recovery.filter(|_| self.settings.tabs.vertical_tabs),
                        |d, color| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(3.))
                                    .right(px(2.))
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(rgb(color)),
                            )
                        },
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.popup(Layer::Settings, w, cx))),
            )
            .child(div().w(px(MENU_GAP)).flex_shrink_0());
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
        if self.settings.tabs.vertical_tabs {
            // Preserve the native traffic lights and the cat even at the
            // narrowest sidebar width. The + remains a distinct hit target.
            let edge = side_width.max(super::RAIL_LEFT + PLUS_WIDTH + 5.);
            #[cfg(target_os = "macos")]
            mac::tab_controls(
                w,
                super::RAIL_LEFT - MENU_WIDTH - MENU_GAP,
                edge,
                BAR_HEIGHT,
                0.,
            );
            let room =
                (width - edge - if MAC { 22. } else { 106. } - if self.prefix { 68. } else { 0. })
                    .max(0.);
            let label = self.side_label(self.tab, w, room, 0xefe1bf, cx);
            let rail = rail
                .flex()
                .items_center()
                .child(
                    div()
                        .w(px(edge - super::RAIL_LEFT))
                        .flex_shrink_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_end()
                        .pr(px(5.))
                        .child(Self::add_button(cx, 0xcbbb99).hover(|d| d.bg(rgba(0xffffff1c)))),
                )
                .child(div().pl(px(12.)).min_w_0().overflow_hidden().child(label));
            return self.finish_bar(bar.child(rail), cx);
        }
        let count = self.tabs.len();
        let space = (width
            - super::RAIL_LEFT
            - 2. * PLUS_WIDTH
            - GAP
            - if MAC { 12. } else { 98. }
            - if self.prefix { 68. } else { 0. })
        .max(MIN_TAB);
        let capacity = (((space + GAP) / (MIN_TAB + GAP)).floor() as usize)
            .max(1)
            .min(count);
        if self.tab < self.tab_start {
            self.tab_start = self.tab
        }
        if self.tab >= self.tab_start + capacity {
            self.tab_start = self.tab + 1 - capacity
        }
        self.tab_start = self.tab_start.min(count - capacity);
        let mut labels: Vec<_> = (self.tab_start..self.tab_start + capacity)
            .map(|i| self.tab_label(i, cx))
            .collect();
        let now = std::time::Instant::now();
        let layout = (width, w.scale_factor(), self.tab_start);
        let snap = self.motion.should_snap(layout);
        let mut lifted = div().absolute().inset_0();
        let positions =
            self.layout_bands(&mut rail, &mut lifted, &mut labels, space, w, cx, now, snap);
        let tw = positions.width;
        self.rail.update(w.viewport_size(), width, positions);
        let drag = match self.drag {
            Some(Drag::Tab {
                origin,
                press,
                group: None,
                ..
            }) if self.rail.inside(w.mouse_position())
                && f32::from(w.mouse_position().x - press.x).abs() >= 4. =>
            {
                Some((
                    self.tabs[self.tab].key,
                    (origin + f32::from(w.mouse_position().x - press.x))
                        .clamp(0., (space - tw).max(0.)),
                ))
            }
            _ => None,
        };
        let strip = self
            .motion
            .sample(labels, layout, &self.rail.positions, drag, now);
        #[cfg(target_os = "macos")]
        mac::tab_controls(
            w,
            super::RAIL_LEFT - MENU_WIDTH - MENU_GAP,
            super::RAIL_LEFT + strip.plus + PLUS_WIDTH,
            BAR_HEIGHT,
            PLUS_WIDTH + 6.,
        );
        if strip.moving {
            w.request_animation_frame();
        }
        for tick in strip.chips {
            let i = tick.label.index;
            let key = tick.label.key;
            // Center the title and directory on the tab itself. Keep both
            // edges clear even when the close button fades in on hover.
            let inset_x = if tick.width < 90. { 20. } else { 24. };
            let room = (tick.width - 2. * inset_x).max(0.);
            let title = tab_title(
                w,
                tick.label.title,
                room,
                self.settings.tab_font_size,
                tick.fg,
                tick.label.directory.map(|d| {
                    (
                        d,
                        if tick.label.active {
                            0xc0c2c8
                        } else {
                            0x959ba5
                        },
                    )
                }),
            );
            let x = tick.x;
            let inset = 5. + (1. - tick.selection) * (H * 0.5 - 6.);
            let clipped = tick.visible_width + 0.01 < tick.width;
            let chip = div()
                .id(("tab", key))
                .absolute()
                .top(px((BAR_HEIGHT - H) * 0.5))
                .left(px(if clipped { 0. } else { x }))
                .flex()
                .justify_center()
                .items_center()
                .rounded(px(5.))
                .w(px(tick.width))
                .h(px(H))
                .overflow_hidden()
                .opacity(tick.opacity)
                .bg(rgba(0xffffff00 | (tick.hover * 13.) as u32))
                .when(drag.is_some_and(|(k, _)| k == key), |chip| {
                    chip.bg(rgb(0x353538)).shadow_md()
                })
                .when(tick.selection > 0., |chip| {
                    let accent = tick.label.accent;
                    chip.child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(5.))
                            .opacity(tick.selection)
                            .bg(linear_gradient(
                                90.,
                                linear_color_stop(rgba((accent << 8) | 43), 0.),
                                linear_color_stop(rgba(0xffffff09), 1.),
                            ))
                            .child(
                                div()
                                    .absolute()
                                    .left(px(4.))
                                    .top(px(inset))
                                    .bottom(px(inset))
                                    .w(px(2.5))
                                    .rounded_full()
                                    .bg(rgb(accent)),
                            ),
                    )
                })
                .text_color(rgb(tick.fg))
                .when(!tick.closing, |chip| Self::tab_events(chip, i, key, x, cx))
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .when_some(tick.label.dot, |d, color| {
                            d.child(
                                div()
                                    .absolute()
                                    .left(px(-10.))
                                    .size(px(5.))
                                    .rounded_full()
                                    .bg(rgb(color)),
                            )
                        })
                        .child(title),
                )
                .child(
                    div()
                        .id(("close", key))
                        .absolute()
                        .top(px((H - 20.) / 2.))
                        .right(px(4.))
                        .size(px(20.))
                        .rounded_full()
                        .flex()
                        .justify_center()
                        .items_center()
                        .opacity(tick.close_opacity)
                        .when(
                            !tick.closing && (tick.label.active || self.motion.hover == Some(key)),
                            |d| {
                                d.cursor_pointer()
                                    .hover(|d| d.bg(rgba(0xffffff32)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        cx.stop_propagation();
                                        s.close_tab(i, w, cx)
                                    }))
                            },
                        )
                        .child(icon(
                            "close",
                            if MAC { 10. } else { 11.5 },
                            tick.close_color,
                        )),
                );
            let held = self
                .rail
                .positions
                .slide
                .as_ref()
                .is_some_and(|s| s.held.contains(&i));
            let layer = if held { &mut lifted } else { &mut rail };
            if tick.divider > 0. {
                layer.extend([tab_divider(
                    w.scale_factor(),
                    x + tick.visible_width + GAP * 0.5,
                    tick.divider,
                    tick.opacity,
                )]);
            }
            layer.extend([if clipped {
                div()
                    .absolute()
                    .left(px(x))
                    .top_0()
                    .h_full()
                    .w(px(tick.visible_width))
                    .overflow_hidden()
                    .child(chip)
                    .into_any_element()
            } else {
                chip.into_any_element()
            }]);
        }
        if self.rail.positions.slide.is_some() {
            rail = rail.child(lifted);
        }
        let add = Self::add_button(cx, 0xacadac)
            .absolute()
            .top(px((BAR_HEIGHT - H) * 0.5))
            .left(px(strip.plus))
            .bg(rgba(0xffffff00 | (strip.tint * 31.) as u32))
            .on_hover(cx.listener(|s, over: &bool, _, cx| {
                s.motion.plus_hover = *over;
                cx.notify()
            }));
        let recover = div()
            .id("recover")
            .relative()
            .child(self.recovery_anchor(width))
            .w(px(PLUS_WIDTH))
            .h(px(H))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|d| d.bg(rgba(0xffffff15)))
            .when(self.overlay == Layer::Sessions, |d| d.bg(rgb(0x403b37)))
            .child(icon(
                "recover",
                if MAC { 16. } else { 18. },
                if self.overlay == Layer::Sessions {
                    0xffc695
                } else {
                    0xacadac
                },
            ))
            .when_some(recovery, |d, color| {
                d.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .right(px(2.))
                        .size(px(5.))
                        .rounded_full()
                        .bg(rgb(color)),
                )
            })
            .on_click(cx.listener(|s, _, w, cx| {
                s.refresh_sessions(cx);
                s.popup(Layer::Sessions, w, cx)
            }));
        self.finish_bar(bar.child(rail.child(add)).child(recover), cx)
    }

    fn add_button(cx: &mut Context<Self>, color: u32) -> Stateful<Div> {
        div()
            .id("plus")
            .w(px(PLUS_WIDTH))
            .h(px(H))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(if MAC { 6. } else { 7. }))
            .cursor_pointer()
            .child(icon("plus", if MAC { 16. } else { 20. }, color))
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
            .on_click(cx.listener(|s, _, w, cx| s.local(s.active().read(cx).cwd(), None, w, cx)))
    }
    fn finish_bar(&self, mut bar: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        bar = bar.when(self.prefix, |d| {
            d.child(
                div()
                    .px_2()
                    .text_color(rgb(0xe8d4a4))
                    .text_size(px(12.))
                    .child("Ctrl+B"),
            )
        });
        if cfg!(target_os = "macos") {
            return bar;
        }
        for (i, name) in ["minimize", "maximize", "close"].iter().enumerate() {
            bar = bar.child(
                div()
                    .id(("win", i))
                    .h(px(H))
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
}
