//! Build the current menu and merge saved handles with live session lists.
use super::*;

pub(super) fn matches_route(p: &Profile, row: &RemoteSession) -> bool {
    let a = &p.address;
    row.matches_target(
        p.jump.is_some(),
        &a.host,
        &a.user,
        if a.port == 0 { 22 } else { a.port },
    )
}
// Only a live gateway listing can supply a destination missing on this device.
// A saved route owns its rows even if persistence was explicitly turned off.
pub(super) fn gateway_sessions<'a>(
    settings: &'a Settings,
    live: &'a HashMap<String, Vec<RemoteSession>>,
    open: &'a terminal::OpenSessions,
) -> impl Iterator<Item = (&'a Profile, &'a RemoteSession)> {
    settings
        .servers
        .iter()
        .filter(|p| p.persistent && p.jump.is_none())
        .flat_map(move |gateway| {
            live.get(&gateway.id)
                .into_iter()
                .flatten()
                .filter(move |row| {
                    row.port != 0
                        && !open.contains(Some(&gateway.address), &row.id)
                        && !settings
                            .servers
                            .iter()
                            .any(|p| p.jump.as_ref() == Some(&gateway.id) && matches_route(p, row))
                })
                .map(move |row| (gateway, row))
        })
}

pub(super) fn address(p: &Profile) -> String {
    let a = &p.address;
    let mut addr = a.host.clone();
    if !a.user.is_empty() {
        addr = format!("{}@{addr}", a.user)
    }
    if a.port > 0 && a.port != 22 {
        addr = format!("{addr}:{}", a.port)
    }
    addr
}
impl Desktop {
    pub(in crate::app) fn session_dot(&self, cx: &App) -> Option<u32> {
        let open = cx.global::<terminal::OpenSessions>();
        let remote = self.settings.servers.iter().any(|p| {
            p.persistent
                && self.live.get(&first_hop(p)).is_some_and(|r| {
                    r.iter().any(|v| {
                        matches_route(p, v)
                            && !open
                                .contains(Some(&self.settings.via(p).unwrap_or(p).address), &v.id)
                    })
                })
        });
        if remote
            || gateway_sessions(&self.settings, &self.live, open)
                .next()
                .is_some()
        {
            Some(sessions::REMOTE_DOT)
        } else if self
            .local_sessions
            .rows
            .iter()
            .any(|r| !open.contains(None, &r.id))
        {
            Some(sessions::LOCAL_DOT)
        } else {
            None
        }
    }
    pub(super) fn menu_items(&self, cx: &App) -> Vec<Item> {
        use Op::*;
        let mut rows = vec![];

        match &self.overlay {
            Layer::Settings => {
                let count = self
                    .recovery(cx)
                    .iter()
                    .filter(|item| !item.nested())
                    .count();
                rows.push(Item::new(
                    "server",
                    "服务器",
                    format!("{} 台", self.settings.servers.len()),
                    Go(Layer::Hosts),
                ));
                rows.push(Item::new(
                    "recover",
                    "恢复会话",
                    format!("{count} 个"),
                    Go(Layer::Sessions),
                ));
                rows.push(Item::new("paint", "外观", "", Go(Layer::Appearance)).section());
                rows.push(
                    Item::new("shell", "本地终端持久化", "", LocalPersistence)
                        .toggle(self.settings.local_persistence),
                );
                rows.push(Item::new("refresh", "重新加载配置", "R", Reload).section());
            }
            Layer::Sessions => unreachable!("recovery has its own panel"),
            Layer::Hosts | Layer::Servers(_) | Layer::GroupServers(_) => {
                for p in &self.settings.servers {
                    let detail = self
                        .settings
                        .via(p)
                        .map(|v| format!("经 {}", v.name))
                        .unwrap_or_else(|| address(p));
                    rows.push(
                        Item::new("server", &p.name, detail, Connect(p.id.clone()))
                            .extra(Edit(Some(p.id.clone()))),
                    );
                }
                rows.push(Item::new("plus", "添加服务器", "", Edit(None)).section());
            }
            Layer::Gateways => {
                let p = &self.editor.as_ref().unwrap().profile;
                rows.push(Item::new(
                    if p.jump.is_none() { "check" } else { "shell" },
                    "直连",
                    "不使用跳板机",
                    SetJump(None),
                ));
                for via in self
                    .settings
                    .servers
                    .iter()
                    .filter(|s| s.jump.is_none() && s.id != p.id)
                {
                    let chosen = p.jump.as_ref() == Some(&via.id);
                    rows.push(Item::new(
                        if chosen { "check" } else { "server" },
                        &via.name,
                        address(via),
                        SetJump(Some(via.id.clone())),
                    ));
                }
            }
            Layer::Host => {
                let e = self.editor.as_ref().unwrap();
                let p = &e.profile;
                let exists = self.settings.profile(&p.id).is_some();
                rows.push(Item::new(
                    "right",
                    "跳板机",
                    self.settings
                        .via(p)
                        .map(|p| p.name.as_str())
                        .unwrap_or("直连"),
                    Jump,
                ));
                rows.push(Item::new("history", "持久化", "", Persist).toggle(p.persistent));
                if !p.address.credential.is_empty() {
                    rows.push(Item::new(
                        "close",
                        "清除已保存的密码",
                        if e.clear { "保存后清除" } else { "保留" },
                        Clear,
                    ))
                }
                rows.push(Item::new("check", "保存", "Enter", Save(false)));
                rows.push(Item::new("shell", "保存并连接", "", Save(true)));
                if exists {
                    rows.push(Item::new("copy", "复制服务器", "", Duplicate));
                    rows.push(Item::new(
                        "server",
                        "安装或升级 pico-server",
                        "已保存的配置",
                        Go(Layer::Install(p.id.clone())),
                    ));
                    rows.push(Item::new(
                        "close",
                        "删除服务器",
                        "",
                        Go(Layer::Delete(p.id.clone())),
                    ));
                }
            }
            Layer::Delete(_) => rows.push(Item::new("close", "确认删除", "", Drop)),
            Layer::Install(_) => rows.push(Item::new("server", "安装并连接", "", Install)),
            Layer::End(source, token) => {
                rows.push(Item::new(
                    "close",
                    match source {
                        SessionSource::Local => "结束本地会话",
                        SessionSource::Ssh(_) | SessionSource::Jump(_) => "结束远端会话",
                    },
                    "",
                    End,
                ));
                if let SessionSource::Ssh(profile) = source
                    && self
                        .settings
                        .profile(profile)
                        .is_some_and(|p| !self.live.contains_key(&first_hop(p)))
                    && self
                        .recovery_menu
                        .handles
                        .iter()
                        .any(|h| h.profile == *profile && h.id == *token)
                {
                    rows.push(Item::new(
                        "history",
                        "仅移除本机记录",
                        "保留远端会话",
                        ForgetHandle(profile.clone(), token.clone()),
                    ));
                }
            }
            Layer::Appearance => {
                let s = &self.settings;
                rows.push(Item::new(
                    "",
                    "终端字号",
                    format!("{} pt", s.font_size),
                    Font(0.5),
                ));
                rows.push(Item::new(
                    "",
                    "标签字号",
                    format!("{} px", s.tab_font_size),
                    TabFont(0.5),
                ));
                rows.push(Item::new(
                    "",
                    "标签页布局",
                    "",
                    VerticalTabs(!s.tabs.vertical_tabs),
                ));
                rows.push(
                    Item::new("", "终端边距", format!("{} px", s.padding), Padding(1.)).section(),
                );
                rows.push(
                    Item::new("", "边距跟随终端背景", "", AdaptiveBackground)
                        .toggle(s.adaptive_background),
                );
                let insets = if s.safe_area == config::Insets::default() {
                    "无"
                } else {
                    "自定义"
                };
                rows.push(Item::new("", "安全区", insets, Go(Layer::SafeArea)));
                rows.push(
                    Item::new("", "步进缩放", "", StepResize)
                        .toggle(s.step_resize)
                        .section(),
                );
                rows.push(Item::new("", "垂直同步", "", Vsync).toggle(s.vsync));
            }
            Layer::SafeArea => {
                let mut insets = self.settings.safe_area;
                let unit = if cfg!(target_os = "macos") {
                    "pt"
                } else {
                    "px"
                };
                for (side, icon, label) in [
                    (Side::Top, "up", "上"),
                    (Side::Right, "right", "右"),
                    (Side::Bottom, "down", "下"),
                    (Side::Left, "back", "左"),
                ] {
                    let value = *side.value(&mut insets);
                    rows.push(Item::new(
                        icon,
                        label,
                        format!("{value} {unit}"),
                        Inset(side, 1.),
                    ));
                }
                rows.push(Item::new("refresh", "四边清零", "", ResetInsets));
            }
            Layer::Grouping(..) => {
                let custom = self.settings.tabs.custom_tab_groups;
                rows.push(Item::new(
                    if custom { "server" } else { "check" },
                    "按主机",
                    "",
                    CustomGroups(false),
                ));
                rows.push(Item::new(
                    if custom { "check" } else { "layers" },
                    "自定义分组",
                    "",
                    CustomGroups(true),
                ));
            }
            Layer::GroupMenu(id, name, at) => {
                if !matches!(id, chrome::Host::Ungrouped) {
                    rows.push(Item::new(
                        "edit",
                        "重命名分组",
                        name,
                        Go(Layer::Name(
                            NameTarget::Group(id.clone(), name.clone()),
                            Some(*at),
                        )),
                    ));
                }
                rows.push(Item::new(
                    "plus",
                    "新建分组",
                    "移入当前标签",
                    Go(Layer::Name(
                        NameTarget::NewGroup {
                            key: self.tabs[self.tab].key,
                            from_move: false,
                        },
                        Some(*at),
                    )),
                ));
                if !matches!(id, chrome::Host::Custom(None) | chrome::Host::Ungrouped) {
                    rows.push(Item::new(
                        "layers",
                        "解散分组",
                        "保留标签",
                        DissolveGroup(id.clone()),
                    ));
                }
            }
            Layer::MoveGroup(key, anchor) => {
                let Some(i) = self.tab_index(*key) else {
                    return rows;
                };
                let current = &self.tabs[i].sidebar_group;
                let mut names = std::collections::HashSet::new();
                for name in self
                    .tabs
                    .iter()
                    .filter_map(|tab| tab.sidebar_group.as_ref())
                {
                    if names.insert(name) {
                        rows.push(Item::new(
                            if self.settings.tabs.custom_tab_groups
                                && current.as_ref() == Some(name)
                            {
                                "check"
                            } else {
                                "folder"
                            },
                            name,
                            "",
                            AssignGroup(*key, Some(name.clone())),
                        ));
                    }
                }
                rows.push(Item::new(
                    if self.settings.tabs.custom_tab_groups && current.is_none() {
                        "check"
                    } else {
                        "shell"
                    },
                    "未分组",
                    "",
                    AssignGroup(*key, None),
                ));
                rows.push(
                    Item::new(
                        "plus",
                        "新建分组",
                        "",
                        Go(Layer::Name(
                            NameTarget::NewGroup {
                                key: *key,
                                from_move: true,
                            },
                            *anchor,
                        )),
                    )
                    .section(),
                );
            }
            Layer::Name(..) => rows.push(Item::new("check", "确定", "Enter", SaveName)),
            Layer::TabMenu(key, anchor) => {
                let key = *key;
                let Some(i) = self.tab_index(key) else {
                    return rows;
                };
                let tabs = &self.settings.tabs;
                let label = if tabs.vertical_tabs {
                    "在下方新建标签页"
                } else {
                    "在右侧新建标签页"
                };
                rows.push(Item::new("newtab", label, "", NewTabAfter(key)));
                rows.push(Item::new(
                    "edit",
                    "重命名标签",
                    "",
                    Go(Layer::Name(NameTarget::Tab(key), *anchor)),
                ));
                rows.push(Item::new("split", "左右分屏", "%", Split(key, true)).section());
                rows.push(Item::new("split-h", "上下分屏", "\"", Split(key, false)));
                rows.push(
                    Item::new("move", "移至分组", "", Go(Layer::MoveGroup(key, *anchor))).section(),
                );
                if !tabs.vertical_tabs {
                    let mode = if tabs.custom_tab_groups {
                        "自定义"
                    } else {
                        "按主机"
                    };
                    rows.push(Item::new(
                        "layers",
                        "分组方式",
                        mode,
                        Go(Layer::Grouping(key, *anchor)),
                    ));
                }
                let close = Item::new("close", "关闭标签", "", Close(key));
                if self.can_hide_tab(i, cx) {
                    rows.push(Item::new("hide", "隐藏并保留会话", "", HideTab(key)).section());
                    rows.push(close);
                } else {
                    rows.push(close.section());
                }
            }
            Layer::Tabs | Layer::Move => {
                for (n, t) in self.tabs.iter().enumerate() {
                    if n == self.tab && self.overlay == Layer::Move {
                        continue;
                    }
                    rows.push(Item::new(
                        if n == self.tab { "check" } else { "shell" },
                        t.title(cx),
                        (n + 1).to_string(),
                        Tab(n),
                    ))
                }
            }
            Layer::Swap => {
                for v in self.tabs[self.tab].root.leaves() {
                    if v != self.active() {
                        rows.push(Item::new("shell", v.read(cx).title(), "", Swap(v)))
                    }
                }
            }
            Layer::Hints => {
                for hint in &self.hints {
                    rows.push(Item::new("right", hint, "", Hint(hint.clone())))
                }
            }
            Layer::None | Layer::NewTab => {}
        }
        if !self.filter.is_empty() {
            let needle = self.filter.to_lowercase();
            rows.retain(|r| {
                format!("{} {}", r.name, r.detail)
                    .to_lowercase()
                    .contains(&needle)
            })
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::{HashMap, Profile, Settings, gateway_sessions, sessions, terminal};
    #[test]
    fn gateway_only_lists_unsaved_jump_destinations() {
        let mut settings = Settings::default();
        let gateway: Profile =
            serde_json::from_str(r#"{"name":"gateway","id":"g","host":"gw"}"#).unwrap();
        settings.servers.push(gateway.clone());
        let live = HashMap::from([("g".to_owned(), pico_core::sessions::parse(&serde_json::json!({
            "version":1, "sessions":[
                {"id":"a".repeat(32),"pid":12,"clients":0,"rows":24,"cols":80,"host":"","user":"","port":0,"last_activity":1},
                {"id":"b".repeat(32),"pid":13,"clients":1,"rows":24,"cols":80,"host":"::1","user":"dev","port":2200,"last_activity":1}
            ]
        }).to_string()).unwrap())]);
        let open = terminal::OpenSessions::default();
        let visible = |settings: &Settings| {
            gateway_sessions(settings, &live, &open)
                .map(|(p, r)| sessions::GatewaySession::new(p, r).label())
                .collect::<Vec<_>>()
        };
        assert_eq!(visible(&settings), ["dev@[::1]:2200"]);
        settings.servers[0].persistent = false;
        assert!(visible(&settings).is_empty());
        settings.servers[0].persistent = true;
        settings.servers.push(
            serde_json::from_str(
                r#"{"name":"box","id":"b","jump":"g","user":"dev","host":"[::1]","port":2200}"#,
            )
            .unwrap(),
        );
        assert!(visible(&settings).is_empty());
        settings.servers[1].persistent = false;
        assert!(visible(&settings).is_empty());
        settings.servers[1].address.port = 22;
        assert_eq!(visible(&settings).len(), 1);
    }
}
