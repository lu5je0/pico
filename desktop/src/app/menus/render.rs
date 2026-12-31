//! GPUI overlay presentation and pointer interactions.
use super::*;
use crate::app::icons::icon;

// Use the pane's route even if its saved profile changed after connecting.
fn persistence_host(settings: &Settings, target: &Target) -> String {
    let Target::Ssh { host, jump, .. } = target else {
        return String::new();
    };
    let (role, owner) = match jump {
        Some(gateway) => ("跳板机", gateway),
        None => ("目标机", host),
    };
    let name = settings
        .servers
        .iter()
        .find(|p| config::same_host(&p.address, owner))
        .map_or(owner.host.as_str(), |p| p.name.as_str());
    format!("持久化 · {role} {name}")
}

impl Desktop {
    pub(in crate::app) fn render_overlay(
        &mut self,
        width: f32,
        height: f32,
        stroke: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.overlay == Layer::NewTab {
            let panel = self.render_picker(width, height, cx);
            return self.overlay_with_panel(panel, true, cx);
        }
        let (menu_id, x, size) = match &self.overlay {
            Layer::Settings => ("pico", 5., 272.),
            Layer::Hosts => ("服务器", 5., 366.),
            Layer::Gateways => ("选择跳板机", 5., 415.),
            Layer::GroupServers(_) => ("选择新标签的服务器", 5., 382.),
            Layer::Servers(x) => ("连接服务器", *x as f32 - 20., 382.),
            Layer::Host => ("服务器配置", 5., 415.),
            Layer::Sessions => {
                let size = 456.;
                let right = if cfg!(target_os = "macos") { 5. } else { 89. };
                let x = if self.settings.tabs.vertical_tabs {
                    5.
                } else {
                    width - size - right
                };
                ("恢复会话", x, size)
            }
            Layer::Appearance => ("外观", 5., 290.),
            Layer::SafeArea => ("安全区", 5., 290.),
            Layer::Move => ("移到其他标签", 74., 300.),
            Layer::Swap => ("交换分屏", 74., 300.),
            Layer::Hints => ("选择路径", 74., 470.),
            Layer::Grouping => ("分组方式", 6., 246.),
            Layer::MoveGroup(_) => ("移至分组", stroke + self.rail.tab_left(self.tab), 265.),
            Layer::GroupMenu(..) => ("分组", 6., 240.),
            Layer::Name(target, _) => (
                match target {
                    NameTarget::Tab(_) => "重命名标签",
                    NameTarget::Group(..) => "重命名分组",
                    NameTarget::NewGroup(_) => "新建分组",
                },
                6.,
                268.,
            ),
            Layer::TabMenu(_) => (
                "tab-context-menu",
                stroke + self.rail.tab_left(self.tab),
                265.,
            ),
            Layer::Delete(_) => ("删除服务器", 5., 320.),
            Layer::Install(_) => ("安装 pico-server", 5., 365.),
            Layer::End(..) => ("结束会话", 5., 365.),
            _ => ("切换标签", 74., 320.),
        };
        let size = f32::min(size, width - 14.);
        let x = x.clamp(5., (width - size - 5.).max(5.));
        let rows = self.menu_items(cx);
        let info = match &self.overlay {
            Layer::Sessions if self.remote_stopping.is_some() => "正在结束远端会话…".into(),
            Layer::Sessions if self.local_sessions.stopping.is_some() => "正在结束本地会话…".into(),
            Layer::Sessions if self.local_sessions.querying => "正在查询会话…".into(),
            Layer::Sessions if self.local_sessions.failed => {
                "本地会话查询失败，请刷新后重试".into()
            }
            Layer::Sessions if self.querying > 0 => format!("正在查询 {} 台服务器…", self.querying),
            Layer::Sessions if !self.errors.is_empty() => format!(
                "{} 台未能查询，请检查登录凭据和持久化服务",
                self.errors.len()
            ),
            Layer::Sessions if rows.is_empty() && self.filter.is_empty() => {
                "暂无可恢复的会话".to_string()
            }
            Layer::Sessions if !rows.is_empty() => {
                "加入后共享画面和输入。右侧 × 可结束会话。".to_string()
            }
            Layer::Name(NameTarget::Tab(_), _) => "留空可恢复自动标题".into(),
            Layer::Name(NameTarget::NewGroup(_), _) if !self.settings.tabs.custom_tab_groups => {
                "创建后切换到自定义分组，并移入此标签".into()
            }
            Layer::Name(NameTarget::NewGroup(_), _) => "创建后移入此标签".into(),
            Layer::TabMenu(_) => {
                let tab = &self.tabs[self.tab];
                let pane = tab.active.read(cx);
                let mut label = if pane.id.is_some() {
                    persistence_host(&self.settings, &pane.target)
                } else {
                    String::new()
                };
                if !label.is_empty() && !matches!(tab.root, Node::Leaf(_)) {
                    label.insert_str(0, "当前分屏 · ");
                }
                label
            }
            Layer::Host if self.editor.as_ref().unwrap().profile.persistent => {
                let profile = &self.editor.as_ref().unwrap().profile;
                match self.settings.via(profile) {
                    Some(gateway) => format!("持久化将由跳板机 {} 托管", gateway.name),
                    None => "持久化将由目标机托管".into(),
                }
            }
            Layer::Install(id) => self
                .settings
                .profile(id)
                .map(|p| {
                    format!(
                        "将在 {} 的 ~/.local/bin 安装程序，通过 systemd 用户服务运行。",
                        self.settings.via(p).unwrap_or(p).name
                    )
                })
                .unwrap_or_default(),
            Layer::Delete(id) => self
                .settings
                .profile(id)
                .map(|p| format!("删除 {} 的本机配置和密钥环密码？", p.name))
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
            Layer::Appearance => "JetBrains Mono NL   ·   Gruvbox".into(),
            Layer::SafeArea => "调整整个终端区的留白，左右键微调".into(),
            _ if rows.is_empty() => "没有匹配项".into(),
            _ => String::new(),
        };
        let back = matches!(
            self.overlay,
            Layer::Hosts
                | Layer::Sessions
                | Layer::Host
                | Layer::Gateways
                | Layer::Appearance
                | Layer::SafeArea
                | Layer::Install(_)
                | Layer::Delete(_)
                | Layer::End(..)
        );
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
        // Keep it through submenus, even if selecting a tab scrolled the strip.
        let anchor = match &self.overlay {
            Layer::TabMenu(at) | Layer::MoveGroup(at) | Layer::Name(_, at) => *at,
            Layer::GroupMenu(_, _, at) => Some(*at),
            _ => None,
        };
        let footer = self.settings.tabs.vertical_tabs
            && matches!(self.overlay, Layer::Grouping | Layer::Name(_, None));
        let tab_menu = matches!(self.overlay, Layer::TabMenu(_));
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
            .max_h(px((height - if footer { 52. } else { 12. }).max(52.)))
            .flex()
            .flex_col()
            .occlude()
            .overflow_y_scroll()
            .p(px(6.))
            .bg(rgb(0x2d2e2d))
            .text_color(rgb(0xe4e5e2))
            .border_1()
            .border_color(rgb(0x555654))
            .shadow_lg()
            .rounded(px(10.))
            .text_size(px(14.))
            .line_height(px(20.));
        if !tab_menu {
            menu = menu.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .px(px(4.))
                    .h(px(32.))
                    .items_center()
                    .flex_shrink_0()
                    .when(back, |d| d.child(button("back", Op::Back)))
                    .child(
                        div()
                            .pl(px(5.))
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
                    .when(self.overlay == Layer::Sessions, |d| {
                        d.child(button("refresh", Op::Refresh))
                    })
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
        if self.overlay == Layer::Host
            && let Some(editor) = &self.editor
        {
            for (i, field) in editor.fields.iter().enumerate() {
                menu = menu.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .p(px(4.))
                        .h(px(41.))
                        .child(
                            div()
                                .w(px(65.))
                                .pl(px(6.))
                                .text_size(px(13.))
                                .text_color(rgb(0xc9c9c5))
                                .child(["名称", "地址", "用户名", "端口", "私钥", "密码"][i]),
                        )
                        .child(div().flex_1().min_w_0().h_full().child(field.clone())),
                )
            }
        }
        let divider = || {
            div()
                .flex_shrink_0()
                .mx(px(5.))
                .my(px(4.))
                .h(px(1.))
                .bg(rgb(0x434442))
        };
        if !tab_menu {
            menu = menu.child(divider());
        }
        for (idx, r) in rows.into_iter().enumerate() {
            if let Op::Inset(side, _) = r.op {
                let adjust = |id: &'static str, label: &'static str, delta: f32| {
                    div()
                        .id((id, idx))
                        .size(px(27.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(self.menu_keyboard.is_none(), |d| {
                            d.hover(|d| d.bg(rgb(0x515250)))
                        })
                        .child(label)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.selected = idx;
                            s.perform(Op::Inset(side, delta), w, cx);
                        }))
                };
                menu = menu.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .rounded(px(6.))
                        .when(self.menu_keyboard.is_some() && idx == self.selected, |d| {
                            d.bg(rgb(0x3c3e3d))
                        })
                        .px(px(10.))
                        .h(px(35.))
                        .child(icon(r.icon, 15., 0xb8bcb8))
                        .child(div().pl(px(10.)).flex_1().child(r.name))
                        .child(adjust("decrease", "−", -1.))
                        .child(
                            div()
                                .w(px(72.))
                                .text_center()
                                .text_size(px(13.))
                                .child(r.detail),
                        )
                        .child(adjust("increase", "+", 1.)),
                );
                continue;
            }
            let alert = matches!(r.op, Op::Drop | Op::End | Op::Go(Layer::Delete(_)));
            let color = if alert { 0xf1a28f } else { 0xe1e1dc };
            let detail = r.detail;
            let op = r.op;
            let group = matches!(op, Op::ResumeGroup(_));
            let session = group || matches!(op, Op::Resume(..));
            let nested = r.nested;
            let title = div().text_color(rgb(color)).child(r.name);
            let caption = div()
                .truncate()
                .text_size(px(12.))
                .text_color(rgb(0xb6b9b5))
                .child(detail);
            let content = if session {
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
                    .child(caption.max_w(px(size * 0.51)))
            };
            let selected = self.menu_keyboard.is_some()
                && idx == self.selected
                && self.overlay != Layer::Host
                && !alert;
            let mut strip = div()
                .when(session, |d| {
                    d.rounded(px(6.))
                        .pr(px(4.))
                        .when(selected, |d| d.bg(rgb(0x393b3a)))
                        .when(self.menu_keyboard.is_none(), |d| {
                            d.hover(|d| d.bg(rgb(0x464846)))
                        })
                })
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(if session { 50. } else { 35. }))
                .child(
                    div()
                        .id(("entry", idx))
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .items_center()
                        .gap(px(10.))
                        .rounded(px(6.))
                        .px(px(10.))
                        .cursor_pointer()
                        .when(selected && !session, |d| d.bg(rgb(0x3c3e3d)))
                        .when(!session && self.menu_keyboard.is_none(), |d| {
                            d.hover(|d| d.bg(rgb(0x4b4c4a)))
                        })
                        .when(session, |d| d.pr(px(4.)))
                        .on_click(cx.listener(move |s, _, w, cx| s.perform(op.clone(), w, cx)))
                        .when(nested, |d| d.pl(px(30.)))
                        .child(icon(
                            r.icon,
                            if group { 20. } else { 15. },
                            if alert {
                                color
                            } else if group {
                                0xaacd9b
                            } else {
                                0xb8bcb8
                            },
                        ))
                        .child(content)
                        .when_some(r.action, |d, label| {
                            d.child(
                                div()
                                    .flex_none()
                                    .w(px(60.))
                                    .text_center()
                                    .text_size(px(12.))
                                    .text_color(rgb(0xffd19e))
                                    .child(label),
                            )
                        }),
                );
            if let Some(extra) = r.extra {
                let stop = matches!(extra, Op::Stop(..));
                let name = if let Op::Expand(key) = &extra {
                    if self.expanded_group.as_ref() == Some(key) {
                        "down"
                    } else {
                        "right"
                    }
                } else if stop {
                    "close"
                } else {
                    "edit"
                };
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
                            d.hover(|d| d.bg(rgb(if stop { 0x70443d } else { 0x575a56 })))
                        })
                        .child(icon(name, 15., 0xbebfba))
                        .on_click(cx.listener(move |s, _, w, cx| s.perform(extra.clone(), w, cx))),
                );
            }
            menu = menu.child(strip);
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
    use super::{Relay, Settings, persistence_host, transport};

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
        settings.servers[1].jump = None;
        assert_eq!(
            persistence_host(&settings, &existing),
            "持久化 · 跳板机 gateway"
        );
        assert_eq!(
            persistence_host(&settings, &route(&settings)),
            "持久化 · 目标机 box"
        );
        settings.servers[0].address.host = "new".into();
        assert_eq!(persistence_host(&settings, &existing), "持久化 · 跳板机 gw");
    }
}
