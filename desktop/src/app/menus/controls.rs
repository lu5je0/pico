//! Inline controls for desktop popup menus. Each row is a single keyboard stop.
use super::*;
use crate::app::icons::icon;

pub(super) fn toggle(on: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .w(px(32.))
        .h(px(18.))
        .px(px(3.))
        .rounded_full()
        .bg(rgb(if on { 0xb4ce95 } else { 0x62645f }))
        .when(on, |d| d.justify_end())
        .child(
            div()
                .size(px(12.))
                .rounded_full()
                .bg(rgb(if on { 0x273424 } else { 0xf0f0ea })),
        )
}

pub(super) fn shortcut(key: String) -> Div {
    div()
        .flex_none()
        .flex()
        .gap(px(4.))
        .children(["Ctrl B".to_string(), key].map(|label| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .min_w(px(20.))
                .px(px(5.))
                .h(px(20.))
                .bg(rgb(0x262726))
                .border_1()
                .border_color(rgb(0x404140))
                .rounded(px(4.))
                .text_size(px(11.))
                .text_color(rgb(0xc5c8c2))
                .child(label)
        }))
}

pub(super) fn palette() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .h(px(28.))
        .px(px(11.))
        .text_size(px(12.))
        .text_color(rgb(0xa7aaa4))
        .child("JetBrains Mono NL · Gruvbox")
        .child(
            div().flex().gap(px(4.)).children(
                [0xfb826f, 0xecc16c, 0xb1c582, 0x8db7ae, 0xca90a8]
                    .map(|color| div().size(px(9.)).rounded(px(2.)).bg(rgb(color))),
            ),
        )
}

impl Desktop {
    pub(super) fn inline_control(
        &self,
        index: usize,
        row: &Item,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let button = |id: &'static str, action: Op, active: bool| {
            div()
                .id((id, index))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .when(active, |d| d.bg(rgb(0x51524f)))
                .when(!active && self.menu_keyboard.is_none(), |d| {
                    d.hover(|h| h.bg(rgb(0x474946)))
                })
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.selected = index;
                    s.perform(action.clone(), w, cx);
                }))
        };
        let control = div()
            .w(px(114.))
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .p(px(2.))
            .bg(rgb(0x232423))
            .border_1()
            .border_color(rgb(0x474946))
            .rounded(px(7.))
            .text_size(px(12.));
        let control = if let Op::VerticalTabs(_) = row.op {
            let vertical = self.settings.tabs.vertical_tabs;
            control
                .gap(px(2.))
                .children([(false, "水平"), (true, "垂直")].map(|(value, label)| {
                    button(label, Op::VerticalTabs(value), value == vertical)
                        .flex_1()
                        .when(value != vertical, |d| d.text_color(rgb(0xb1b3ae)))
                        .child(label)
                }))
        } else {
            let decrease = row.op.step(false)?;
            control
                .child(
                    button("decrease", decrease, false)
                        .w(px(25.))
                        .child(icon("minus", 15., 0xe7e8e3)),
                )
                .child(div().flex_1().text_center().child(row.detail.clone()))
                .child(
                    button("increase", row.op.clone(), false)
                        .w(px(25.))
                        .child(icon("plus", 15., 0xe7e8e3)),
                )
        };
        Some(
            div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .rounded(px(6.))
                .when(
                    self.menu_keyboard.is_some() && index == self.selected,
                    |d| d.bg(rgb(0x3c3e3d)),
                )
                .px(px(11.))
                .h(px(40.))
                .when(!row.icon.is_empty(), |d| {
                    d.child(icon(row.icon, 15., 0xb8bcb8)).gap(px(10.))
                })
                .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
                .child(control),
        )
    }
}
