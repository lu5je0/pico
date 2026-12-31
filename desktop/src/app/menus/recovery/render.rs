use super::*;
use crate::app::icons::icon;
use std::time::{SystemTime, UNIX_EPOCH};

fn elapsed(now: u64, last: u64) -> String {
    match now.saturating_sub(last) {
        0..60 => "刚刚".into(),
        s @ 60..3600 => format!("{} 分钟前", s / 60),
        s @ 3600..86400 => format!("{} 小时前", s / 3600),
        s => format!("{} 天前", s / 86400),
    }
}

fn heading(state: State, first: bool) -> Div {
    let online = state == State::Online;
    div()
        .when(!first, |d| {
            d.child(
                div()
                    .h(px(1.))
                    .mx(px(11.))
                    .mt(px(7.))
                    .mb(px(4.))
                    .bg(rgb(0x404145)),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .h(px(31.))
                .px(px(12.))
                .text_color(rgb(0xa9abae))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .when(online, |d| {
                    d.child(div().size(px(6.)).rounded_full().bg(rgb(0x88d7aa)))
                })
                .child(match state {
                    State::Detached => "已断开",
                    State::Online => "在线",
                    State::Saved => "本机记录",
                })
                .when(online, |d| {
                    d.child(div().flex_1()).child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(0xaeb0b5))
                            .child("加入后共享画面和输入"),
                    )
                }),
        )
}

fn button(name: &'static str) -> Stateful<Div> {
    div()
        .id(name)
        .size(px(27.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|d| d.bg(rgba(0xffffff12)))
        .child(icon(name, 16., 0xb8babd))
}

impl Desktop {
    fn recovery_header(&self, count: usize, cx: &Context<Self>) -> Div {
        let header = div()
            .flex()
            .items_center()
            .pl(px(11.))
            .pr(px(3.))
            .gap(px(5.))
            .h(px(37.))
            .flex_shrink_0();
        if let Some((field, _)) = &self.recovery_menu.search {
            return header
                .gap(px(10.))
                .child(icon("search", 16., 0xb8babd))
                .child(div().h_full().min_w_0().flex_1().child(field.clone()))
                .child(
                    button("close")
                        .on_click(cx.listener(|s, _, w, cx| s.close_session_search(w, cx))),
                );
        }
        header
            .when(self.recovery_menu.from_settings, |d| {
                d.pl(px(2.)).child(
                    button("back").on_click(cx.listener(|s, _, w, cx| s.perform(Op::Back, w, cx))),
                )
            })
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xf0f0f1))
                    .child("恢复会话"),
            )
            .child(
                div()
                    .ml(px(3.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .min_w(px(22.))
                    .px(px(5.))
                    .h(px(18.))
                    .bg(rgb(0x3e3f43))
                    .text_color(rgb(0xc6c8cd))
                    .text_size(px(12.))
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .child(
                button("search")
                    .on_click(cx.listener(|s, _, w, cx| s.search_sessions(String::new(), w, cx))),
            )
            .child(
                button("refresh")
                    .on_click(cx.listener(|s, _, w, cx| s.perform(Op::Refresh, w, cx))),
            )
    }

    fn recovery_status(&self) -> Option<String> {
        if self.remote_stopping.is_some() {
            return Some("正在结束远端会话…".into());
        }
        if self.local_sessions.stopping.is_some() {
            return Some("正在结束本地会话…".into());
        }
        if self.querying > 0 {
            return Some(format!("正在查询 {} 台服务器…", self.querying));
        }
        if self.local_sessions.querying {
            return Some("正在查询本地会话…".into());
        }
        let mut errors = vec![];
        if self.local_sessions.failed {
            errors.push("本地会话查询失败".into());
        }
        if !self.errors.is_empty() {
            errors.push(format!(
                "{} 台服务器查询失败，请检查凭据和持久化服务",
                self.errors.len()
            ));
        }
        (!errors.is_empty()).then(|| errors.join("，"))
    }

    pub(in crate::app::menus) fn render_recovery(
        &mut self,
        width: f32,
        height: f32,
        stroke: f32,
        cx: &Context<Self>,
    ) -> Div {
        let size = (width - 12.).clamp(1., 368.);
        let rows = self.recovery(cx);
        let count = rows.iter().filter(|r| !r.nested()).count();
        self.selected = self.selected.min(rows.len().saturating_sub(1));
        let mut panel = div()
            .absolute()
            .top(px(crate::app::chrome::BAR_HEIGHT + 8.))
            .left(px(stroke + self.recovery_left(width, size)))
            .w(px(size))
            .occlude()
            .rounded(px(15.))
            .shadow_lg()
            .bg(rgb(0x292a2d))
            .border_1()
            .border_color(rgb(0x505155))
            .flex()
            .flex_col()
            .p(px(8.))
            .pb(px(10.))
            .line_height(px(18.))
            .child(self.recovery_header(count, cx));
        let status = self.recovery_status();
        let note = |text: String| {
            div()
                .px(px(11.))
                .py(px(5.))
                .text_size(px(12.))
                .text_color(rgb(0xf2bd8e))
                .child(text)
        };
        if let Some(msg) = &status {
            panel = panel.child(note(msg.clone()));
        }
        if !self.message.is_empty() {
            panel = panel.child(note(self.message.clone()));
        }
        if rows.is_empty() {
            if status.is_none() && self.message.is_empty() {
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(9.))
                        .h(px(77.))
                        .text_size(px(13.))
                        .text_color(rgb(0xb0b3ba))
                        .child(icon("recover", 18., 0xa2a5ab))
                        .child(if self.filter.is_empty() {
                            "暂无可恢复的会话"
                        } else {
                            "没有匹配的会话"
                        }),
                );
            }
            return panel;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut list = div()
            .id("recovery-list")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px((height
                - 116.
                - if status.is_some() || !self.message.is_empty() {
                    80.
                } else {
                    0.
                })
            .clamp(64., 550.)))
            .overflow_y_scroll()
            .track_scroll(&self.recovery_menu.scroll);
        let mut section = None;
        for (i, row) in rows.into_iter().enumerate() {
            // One scroll child per keyboard target, including its heading.
            let mut item = div().flex().flex_col().flex_shrink_0();
            if !row.nested() && section != Some(row.state) {
                item = item.child(heading(row.state, section.is_none()));
                section = Some(row.state);
            }
            list = list.child(item.child(self.recovery_row(i, row, now, cx)));
        }
        panel.child(list)
    }

    fn recovery_row(&self, idx: usize, row: Row, now: u64, cx: &Context<Self>) -> Stateful<Div> {
        let active = self.selected == idx;
        let nested = row.nested();
        let group = row.group_key();
        let online = row.state == State::Online;
        let mut entry = div()
            .id(("resume", idx))
            .relative()
            .flex()
            .items_center()
            .px(px(11.))
            .gap(px(12.))
            .rounded(px(9.))
            .when(active, |d| d.bg(rgb(0x3c3d41)))
            .cursor_pointer()
            .on_mouse_move(cx.listener(move |s, _, _, cx| {
                if s.selected != idx && s.menu_keyboard.is_none() {
                    s.selected = idx;
                    cx.notify();
                }
            }));
        if nested {
            entry = entry
                .h(px(34.))
                .pl(px(27.))
                .gap(px(8.))
                .text_size(px(12.5))
                .text_color(rgb(0xe4e5e6))
                .child(
                    div()
                        .h_full()
                        .w(px(10.))
                        .border_l_1()
                        .border_color(rgb(0x515359)),
                )
                .child(div().truncate().min_w_0().child(row.title))
                .child(
                    div()
                        .font_family(config::FONT)
                        .text_size(px(11.5))
                        .text_color(rgb(0xa9acb2))
                        .child(row.detail),
                )
                .child(div().flex_1())
                .when(!active && row.child_focus == Some(true), |d| {
                    d.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(0xf2bd8e))
                            .child("上次焦点"),
                    )
                });
        } else {
            let (glyph, fg, bg) = match &row.op {
                Op::ResumeGroup(_) => ("multigrid", 0xffc48f, 0x4b3e34),
                Op::Resume(SessionSource::Local, _) => ("shell", 0xb5c9f3, 0x353e50),
                _ if online => ("server", 0x97d8b5, 0x2c433b),
                _ => ("server", 0xc1b5ef, 0x403953),
            };
            let mut title = div()
                .flex()
                .items_center()
                .gap(px(5.))
                .line_height(px(19.))
                .text_size(px(14.5))
                .text_color(rgb(0xf4f4f5))
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().truncate().min_w_0().child(row.title));
            if let Some(key) = group.clone() {
                let expanded = self.recovery_menu.is_open(&key, &self.filter);
                title = title.child(
                    div()
                        .id(("expand", idx))
                        .size(px(19.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .hover(|d| d.bg(rgba(0xffffff14)))
                        .child(icon(if expanded { "down" } else { "right" }, 14., 0xc0c1c6))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            s.recovery_menu.toggle(key.clone(), &s.filter);
                            s.selected = idx;
                            cx.notify();
                        })),
                );
            }
            entry = entry
                .h(px(56.))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(33.))
                        .rounded(px(9.))
                        .bg(rgb(bg))
                        .child(icon(glyph, 18., fg)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(title)
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(rgb(0xa8abb1))
                                .child(row.detail),
                        ),
                );
        }
        if active {
            let label = match (group.is_some(), online) {
                (true, false) => "恢复整组",
                (true, true) => "加入整组",
                (false, true) => "加入",
                _ => "恢复",
            };
            entry = entry.child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .h(px(26.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .text_color(rgb(if online { 0x183626 } else { 0x402b1b }))
                    .bg(rgb(if online { 0x99d7b7 } else { 0xffc796 }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .child(label)
                    .child(icon("enter", 13., if online { 0x183626 } else { 0x402b1b })),
            );
        } else if online || !nested {
            let text = match row.state {
                State::Online => "加入".into(),
                State::Saved => "未确认".into(),
                State::Detached => elapsed(now, row.activity),
            };
            entry = entry.child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(rgb(if online { 0x99d7b7 } else { 0xa4a7ad }))
                    .child(text),
            );
        }
        // Keep the hit target mounted across the hover transition. A fast
        // press can arrive before the selected row has been painted.
        if let Op::Resume(source, id) = &row.op {
            let more = Op::Stop(source.clone(), id.clone());
            entry = entry.when(active, |d| d.pr(px(50.))).child(
                button("more")
                    .id(("session-more", idx))
                    .absolute()
                    .right(px(11.))
                    .top(px(if nested { 3.5 } else { 14.5 }))
                    .when(!active, |d| d.opacity(0.))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.perform(more.clone(), w, cx)
                    })),
            );
        }
        entry.on_click(cx.listener(move |s, _, w, cx| s.perform(row.op.clone(), w, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::elapsed;

    #[test]
    fn relative_time_handles_clock_skew_and_unit_boundaries() {
        for (age, text) in [
            (0, "刚刚"),
            (59, "刚刚"),
            (60, "1 分钟前"),
            (3599, "59 分钟前"),
            (3600, "1 小时前"),
            (86400, "1 天前"),
        ] {
            assert_eq!(elapsed(100_000, 100_000 - age), text);
        }
        assert_eq!(elapsed(20, 25), "刚刚");
    }
}
