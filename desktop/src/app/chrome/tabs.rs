//! Tab strip, motion and window controls.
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
#[cfg(any(target_os = "macos", test))]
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
fn tab_title(w: &Window, mut text: String, width: f32, em: f32, color: u32) -> Div {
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
    title.child(div().whitespace_nowrap().child(text))
}

impl Desktop {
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
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let count = self.tabs.len();
        let space = (width
            - super::RAIL_LEFT
            - PLUS_WIDTH
            - if cfg!(target_os = "macos") { 12. } else { 98. })
        .max(MIN_TAB);
        let capacity = (((space + GAP) / (MIN_TAB + GAP)).floor() as usize)
            .max(1)
            .min(count);
        let tw = ((space + GAP) / capacity as f32 - GAP).clamp(MIN_TAB, MAX_WIDTH);
        if self.tab < self.tab_start {
            self.tab_start = self.tab
        }
        if self.tab >= self.tab_start + capacity {
            self.tab_start = self.tab + 1 - capacity
        }
        self.tab_start = self.tab_start.min(count - capacity);
        self.rail
            .update(w.viewport_size(), width, tw + GAP, self.tab_start, capacity);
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
            .h(px(BAR_HEIGHT))
            .pl(px(super::RAIL_LEFT - MENU_WIDTH - MENU_GAP))
            .pr(px(5.))
            .items_center()
            .bg(rgb(bg))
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
                    .when_some(self.session_dot(cx), |d, color| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .right(px(2.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(color)),
                        )
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.popup(Layer::Settings, w, cx))),
            )
            .child(div().w(px(MENU_GAP)).flex_shrink_0());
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
                        Some(if p.is_local() {
                            sessions::LOCAL_DOT
                        } else {
                            sessions::REMOTE_DOT
                        })
                    } else {
                        None
                    },
                }
            })
            .collect();
        let drag = match self.drag {
            Some(Drag::Tab { origin, pos, .. })
                if self.rail.inside(w.mouse_position())
                    && (f32::from(w.mouse_position().x) - pos).abs() >= 4. =>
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
        #[cfg(target_os = "macos")]
        mac::tab_controls(
            w,
            super::RAIL_LEFT - MENU_WIDTH - MENU_GAP,
            super::RAIL_LEFT + strip.plus + PLUS_WIDTH,
            BAR_HEIGHT,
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
            let room = (tick.width - 34. - if tick.label.dot.is_some() { 12. } else { 0. }).max(0.);
            let title = tab_title(
                w,
                tick.label.title,
                room,
                self.settings.tab_font_size,
                tick.fg,
            );
            let x = tick.x;
            let chip = div()
                .id(("tab", key))
                .absolute()
                .top(px((BAR_HEIGHT - H) * 0.5))
                .left(px(x))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(if MAC { 6. } else { 7. }))
                .w(px(tick.width))
                .h(px(H))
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
                                key,
                                #[cfg(any(target_os = "macos", target_os = "linux"))]
                                preview: None,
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
                            d.child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(6.))
                                    .mr(px(6.))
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
                            if MAC { 10. } else { 11.5 },
                            if active { 0xc2c2c3 } else { 0x909195 },
                        )),
                );
            rail = rail.child(chip);
        }
        let add = div()
            .id("plus")
            .absolute()
            .top(px((BAR_HEIGHT - H) * 0.5))
            .left(px(strip.plus))
            .w(px(PLUS_WIDTH))
            .h(px(H))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(if MAC { 6. } else { 7. }))
            .cursor_pointer()
            .bg(rgba(0xffffff00 | (strip.tint * 31.) as u32))
            .child(icon("plus", if MAC { 16. } else { 20. }, 0xacadac))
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
