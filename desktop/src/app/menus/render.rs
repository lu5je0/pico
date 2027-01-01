//! GPUI overlay presentation and pointer interactions.
use super::*;
use crate::app::icons::icon;

// Use the pane's route even if its saved profile changed after connecting.
fn connection_details(
    settings: &Settings,
    target: &Target,
    persistent: bool,
    connected: bool,
) -> String {
    let Target::Ssh { host, jump, .. } = target else {
        return String::new();
    };
    let name = |host: &transport::SshHost| {
        settings
            .servers
            .iter()
            .find(|p| config::same_host(&p.address, host))
            .map_or_else(|| host.host.clone(), |p| p.name.clone())
    };
    let mut path = vec!["本机".to_owned()];
    path.extend(jump.iter().map(name));
    path.push(name(host));
    let mut details = path.join(" → ");
    if persistent {
        details.push_str(&format!("\n会话由 {} 保留", path[1]));
    } else if connected {
        details.push_str("\n普通 SSH");
    }
    details
}

impl Desktop {
    pub(in crate::app) fn render_overlay(
        &mut self,
        width: f32,
        height: f32,
        stroke: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.overlay == Layer::Sessions {
            let panel = self.render_recovery(width, height, stroke, cx);
            return self.overlay_with_panel(panel, false, cx);
        }
        if self.overlay == Layer::NewTab {
            let panel = self.render_picker(width, height, cx);
            return self.overlay_with_panel(panel, true, cx);
        }
        let tab_left = |key| {
            self.tab_index(key)
                .map_or(5., |i| stroke + self.rail.tab_left(i))
        };
        let (menu_id, x, size) = match &self.overlay {
            Layer::Settings => ("pico", 5., 312.),
            Layer::Hosts => ("服务器", 5., 366.),
            Layer::Gateways => ("选择跳板机", 5., 415.),
            Layer::GroupServers(_) => ("选择新标签的服务器", 5., 382.),
            Layer::Servers(x) => ("连接服务器", *x as f32 - 20., 382.),
            Layer::Host => {
                let exists = self
                    .editor
                    .as_ref()
                    .is_some_and(|e| self.settings.profile(&e.profile.id).is_some());
                (
                    if exists {
                        "编辑服务器"
                    } else {
                        "添加服务器"
                    },
                    5.,
                    440.,
                )
            }
            Layer::Service => ("会话服务", 5., 420.),
            Layer::Appearance => ("外观", 5., 350.),
            Layer::Behavior => ("终端行为", 5., 312.),
            Layer::SafeArea => ("安全区", 5., 350.),
            Layer::Move => ("移到其他标签", 74., 300.),
            Layer::Swap => ("交换分屏", 74., 300.),
            Layer::Hints => ("选择路径", 74., 470.),
            Layer::Grouping(..) => ("分组方式", 6., 246.),
            Layer::MoveGroup(key, _) => ("移至分组", tab_left(*key), 265.),
            Layer::GroupMenu(..) => ("分组", 6., 240.),
            Layer::Name(target, _) => (
                match target {
                    NameTarget::Tab(_) => "重命名标签",
                    NameTarget::Group(..) => "重命名分组",
                    NameTarget::NewGroup { .. } => "新建分组",
                },
                6.,
                268.,
            ),
            Layer::TabMenu(key, _) => ("tab-context-menu", tab_left(*key), 260.),
            Layer::Delete(_) => ("删除服务器", 5., 320.),
            Layer::Install(_) => (self.editor.as_ref().unwrap().install_label(), 5., 395.),
            Layer::End(..) => ("结束会话", stroke + self.recovery_left(width, 365.), 365.),
            _ => ("切换标签", 74., 320.),
        };
        let size = f32::min(size, width - 14.);
        let x = x.clamp(5., (width - size - 5.).max(5.));
        let rows = self.menu_items(cx);
        let info = match &self.overlay {
            Layer::Name(NameTarget::Tab(_), _) => "留空可恢复自动标题".into(),
            Layer::Name(NameTarget::NewGroup { .. }, _)
                if !self.settings.tabs.custom_tab_groups =>
            {
                "创建后切换到自定义分组，并移入此标签".into()
            }
            Layer::Name(NameTarget::NewGroup { .. }, _) => "创建后移入此标签".into(),
            Layer::TabMenu(key, _) => {
                let Some(i) = self.tab_index(*key) else {
                    return div().into_any_element();
                };
                let tab = &self.tabs[i];
                let pane = tab.active.read(cx);
                let mut label = connection_details(
                    &self.settings,
                    &pane.target,
                    pane.id.is_some(),
                    pane.multiplex.is_some(),
                );
                if !label.is_empty() && !matches!(tab.root, Node::Leaf(_)) {
                    label.insert_str(0, "当前分屏 · ");
                }
                label
            }
            Layer::Host | Layer::Service => String::new(),
            Layer::Install(_) => self.editor.as_ref().unwrap().confirmation(&self.settings),
            Layer::Delete(id) => self
                .settings
                .profile(id)
                .map(|p| format!("删除 {} 的本机配置和已保存的密码？", p.name))
                .unwrap_or_default(),
            Layer::End(SessionSource::Local, token) => format!(
                "这会结束本机 {} 的 Shell 及其中的程序，所有窗口都会断开。",
                &token[..8]
            ),
            Layer::End(SessionSource::Jump(session), token) => format!(
                "结束 {} 的会话 {}？所有已连接设备都会断开。",
                session.label(),
                &token[..8]
            ),
            Layer::End(SessionSource::Ssh(profile), token) => format!(
                "结束 {} 的会话 {}？所有已连接设备都会断开。",
                self.settings
                    .profile(profile)
                    .map_or("远端", |p| p.name.as_str()),
                &token[..8]
            ),
            Layer::MoveGroup(..) if !self.settings.tabs.custom_tab_groups => {
                "移入后切换到自定义分组".into()
            }
            Layer::SafeArea => "调整每个分屏的四边留白，左右键微调".into(),
            _ if rows.is_empty() => "没有匹配项".into(),
            _ => String::new(),
        };
        let info = if let Layer::End(source, token) = &self.overlay
            && let Some(details) = self.session_details(source, token)
        {
            format!("{details}\n{info}")
        } else {
            info
        };
        let back = self
            .overlay
            .parent(self.settings.tabs.vertical_tabs)
            .is_some();
        let button = |name: &'static str, op: Op| {
            div()
                .id(name)
                .size(px(25.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .when(self.menu_keyboard.is_none(), |d| {
                    d.hover(|s| s.bg(rgb(0x4a4b49)))
                })
                .child(icon(name, 15., 0xd1d1ce))
                .on_click(cx.listener(move |s, _, w, cx| s.perform(op.clone(), w, cx)))
        };
        // The mouse-down point is already in GPUI window coordinates.
        // Keep it through submenus, even if the tab strip moves.
        let anchor = match &self.overlay {
            Layer::TabMenu(_, at)
            | Layer::MoveGroup(_, at)
            | Layer::Grouping(_, at)
            | Layer::Name(_, at) => *at,
            Layer::GroupMenu(_, _, at) => Some(*at),
            _ => None,
        };
        let footer = self.settings.tabs.vertical_tabs
            && matches!(
                self.overlay,
                Layer::Grouping(_, None) | Layer::Name(_, None)
            );
        let tab_menu = matches!(self.overlay, Layer::TabMenu(..));
        let appearance = self.overlay == Layer::Appearance;
        let host = self.overlay == Layer::Host;
        let mut menu = div()
            .id(ElementId::Name(SharedString::from(menu_id)))
            .when(anchor.is_none(), |d| {
                let d = d.absolute().left(px(x));
                if footer {
                    d.bottom(px(45.))
                } else {
                    d.top(px(crate::app::chrome::BAR_HEIGHT + 4.))
                }
            })
            .w(px(size))
            .max_h(px((height
                - if anchor.is_some() || host { 10. } else { 52. })
            .max(52.)))
            .flex()
            .flex_col()
            .occlude()
            .when(!host, |d| d.overflow_y_scroll())
            .p(px(if tab_menu { 5. } else { 7. }))
            .bg(rgb(0x2c2d2c))
            .text_color(rgb(0xe4e5e2))
            .border_1()
            .border_color(rgb(0x555654))
            .shadow_lg()
            .rounded(px(if tab_menu { 11. } else { 13. }))
            .text_size(px(14.))
            .line_height(px(20.));
        if !tab_menu {
            menu = menu.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .px(px(4.))
                    .h(px(36.))
                    .items_center()
                    .flex_shrink_0()
                    .when(back, |d| d.child(button("back", Op::Back)))
                    .child(
                        div()
                            .pl(px(5.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(menu_id),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(rgb(0xb8c69c))
                            .child(self.filter.clone()),
                    )
                    .child(button("close", Op::Go(Layer::None))),
            );
        }
        // A tab context menu starts at the pointer with its first action.
        // Keep route details and any error below the actions, only if present.
        let mut footer_notes = Vec::new();
        for (msg, col) in [(info, 0xafb2ae), (self.message.clone(), 0xf2b483)] {
            if msg.is_empty() {
                continue;
            }
            let note = div()
                .flex_shrink_0()
                .px(px(10.))
                .py(px(5.))
                .text_size(px(12.))
                .text_color(rgb(col))
                .child(msg);
            if tab_menu {
                footer_notes.push(note);
            } else {
                menu = menu.child(note);
            }
        }
        if let Some(field) = &self.name_field {
            menu = menu.child(
                div()
                    .h(px(40.))
                    .flex_shrink_0()
                    .p(px(4.))
                    .child(field.clone()),
            );
        }
        if let Some(editor) = &self.editor {
            match self.overlay {
                Layer::Host => {
                    menu = menu
                        .child(
                            div()
                                .id("host-fields")
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(editor.host_form(&self.settings, cx)),
                        )
                        .child(editor.host_buttons(&self.settings, cx))
                }
                Layer::Service => menu = menu.child(editor.service_details(&self.settings)),
                _ => {}
            }
        }
        let divider = || {
            div()
                .flex_shrink_0()
                .mx(px(7.))
                .my(px(if tab_menu { 4. } else { 6. }))
                .h(px(1.))
                .bg(rgb(0x434442))
        };
        if !tab_menu && self.overlay != Layer::Host {
            menu = menu.child(divider());
        }
        for (idx, r) in rows.into_iter().enumerate() {
            if r.section && idx != 0 {
                menu = menu.child(divider());
            }
            if let Some(row) = self.inline_control(idx, &r, cx) {
                menu = menu.child(row);
                continue;
            }
            let alert = matches!(
                r.op,
                Op::Close(_) | Op::Drop | Op::End | Op::Go(Layer::Delete(_))
            );
            let color = if alert { 0xf1a28f } else { 0xe1e1dc };
            let arrow = matches!(
                r.op,
                Op::Go(
                    Layer::Hosts
                        | Layer::Sessions
                        | Layer::Appearance
                        | Layer::Behavior
                        | Layer::Install(_)
                        | Layer::SafeArea
                        | Layer::MoveGroup(..)
                        | Layer::Grouping(..)
                ) | Op::CheckService
            );
            let shortcut = matches!(r.op, Op::Reload | Op::Split(..));
            let badge = matches!(r.op, Op::Go(Layer::Sessions)) && self.session_dot(cx).is_some();
            let server = matches!(r.op, Op::Connect(_));
            let detail = r.detail;
            let op = r.op;
            let title = div().text_color(rgb(color)).child(r.name);
            let caption = div()
                .truncate()
                .text_size(px(12.))
                .text_color(rgb(0xb6b9b5))
                .child(detail.clone());
            let content = if server {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(title.w_full().truncate())
                    .child(caption.w_full())
            } else {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .child(title.flex_1().min_w_0().truncate())
                    .when(badge, |d| {
                        d.child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .mr(px(7.))
                                .bg(rgb(0xeab180)),
                        )
                    })
                    .when(shortcut, |d| d.child(controls::shortcut(detail)))
                    .when(!shortcut, |d| d.child(caption.max_w(px(size * 0.51))))
                    .when_some(r.toggle, |d, on| d.child(controls::toggle(on)))
                    .when(arrow, |d| d.child(icon("right", 14., 0x999c96).ml(px(7.))))
            };
            let selected =
                self.menu_keyboard.is_some() && idx == self.selected && self.overlay != Layer::Host;
            let mut strip = div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(if server {
                    51.
                } else if appearance {
                    40.
                } else if tab_menu {
                    31.
                } else {
                    37.
                }))
                .child(
                    div()
                        .id(("entry", idx))
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .items_center()
                        .gap(px(if tab_menu { 9. } else { 12. }))
                        .rounded(px(6.))
                        .px(px(if tab_menu { 9. } else { 11. }))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(rgb(0x3c3e3d)))
                        .when(self.menu_keyboard.is_none(), |d| {
                            d.hover(|d| d.bg(rgb(0x4b4c4a)))
                        })
                        .on_click(cx.listener(move |s, _, w, cx| s.perform(op.clone(), w, cx)))
                        .when(!r.icon.is_empty(), |d| {
                            d.child(icon(r.icon, 17., if alert { color } else { 0xbfc2bd }))
                        })
                        .child(content),
                );
            if let Some(extra) = r.extra {
                strip = strip.child(
                    div()
                        .id(("extra", idx))
                        .size(px(29.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(self.menu_keyboard.is_none(), |d| {
                            d.hover(|d| d.bg(rgb(0x575a56)))
                        })
                        .child(icon("edit", 15., 0xbebfba))
                        .on_click(cx.listener(move |s, _, w, cx| s.perform(extra.clone(), w, cx))),
                );
            }
            menu = menu.child(strip);
        }
        if appearance {
            menu = menu.child(divider()).child(controls::palette());
        }
        if !footer_notes.is_empty() {
            menu = menu.child(divider()).children(footer_notes);
        }
        if let Some(at) = anchor {
            return self.overlay_with_panel(anchored().position(at).child(menu), false, cx);
        }
        self.overlay_with_panel(menu, false, cx)
    }

    fn overlay_with_panel(
        &self,
        panel: impl IntoElement,
        centered: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .absolute()
            .inset_0()
            .when(centered, |d| d.flex().items_center().justify_center())
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .when(centered, |d| d.bg(rgba(0x080a0a76)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| {
                            s.perform(Op::Go(Layer::None), w, cx);
                            cx.stop_propagation()
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|s, _, w, cx| {
                            s.perform(Op::Go(Layer::None), w, cx);
                            cx.stop_propagation()
                        }),
                    ),
            )
            .child(panel)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Relay, Settings, connection_details, transport};

    #[test]
    fn active_session_host_survives_route_edits() {
        let mut settings = Settings::default();
        settings.servers = serde_json::from_str(
            r#"[
            {"name":"gateway","id":"g","host":"gw"},
            {"name":"box","id":"b","host":"target","jump":"g"}
        ]"#,
        )
        .unwrap();
        let route = |s: &Settings| {
            s.target(&s.servers[1], Relay::Auto(transport::session_id()))
                .unwrap()
        };
        let existing = route(&settings);
        assert_eq!(
            connection_details(&settings, &existing, false, false),
            "本机 → gateway → box"
        );
        assert_eq!(
            connection_details(&settings, &existing, false, true),
            "本机 → gateway → box\n普通 SSH"
        );
        settings.servers[1].jump = None;
        assert_eq!(
            connection_details(&settings, &existing, true, true),
            "本机 → gateway → box\n会话由 gateway 保留"
        );
        assert_eq!(
            connection_details(&settings, &route(&settings), true, true),
            "本机 → box\n会话由 box 保留"
        );
        settings.servers[0].address.host = "new".into();
        assert_eq!(
            connection_details(&settings, &existing, true, true),
            "本机 → gw → box\n会话由 gw 保留"
        );
    }
}
