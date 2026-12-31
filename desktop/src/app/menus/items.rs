//! Build the current menu and merge saved handles with live session lists.
use super::*;

fn matches_route(p: &Profile, row: &RemoteSession) -> bool {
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
fn gateway_sessions<'a>(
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

fn mark(on: bool) -> &'static str {
    if on { "已开启" } else { "关闭" }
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
    fn session_item(
        &self,
        source: SessionSource,
        name: &str,
        id: &str,
        row: Option<&RemoteSession>,
    ) -> Item {
        let action = if row.is_some_and(|r| r.clients > 0) {
            "加入"
        } else {
            "恢复"
        };
        let detail = match row {
            Some(r) => {
                let unit = if source == SessionSource::Local {
                    "个窗口"
                } else {
                    "台"
                };
                let creator = if source == SessionSource::Local {
                    Some("桌面端".to_owned())
                } else {
                    r.creator()
                }
                .map(|n| format!("{n} 发起  ·  "))
                .unwrap_or_default();
                format!(
                    "{creator}{} × {}   ·   {} {unit}在线",
                    r.cols, r.rows, r.clients
                )
            }
            None => "本机记录".into(),
        };
        let mut item = Item::new(
            "shell",
            format!("{name}   ·   {:.8}", id),
            detail,
            Op::Resume(source.clone(), id.into()),
        )
        .extra(Op::Stop(source.clone(), id.into()));
        item.action = Some(action);
        if let Some(r) = row
            && let Some(layout) = &r.layout
        {
            let scope = if source == SessionSource::Local {
                "local".into()
            } else {
                format!(
                    "ssh:{}",
                    source
                        .gateway_id(&self.settings)
                        .expect("listing has an owner")
                )
            };
            item.member = Some(groups::Member {
                source,
                scope,
                token: id.to_owned(),
                name: name.into(),
                layout: layout.clone(),
                creator: r.creator().unwrap_or_default(),
                online: r.clients > 0,
            });
        }
        item
    }
    fn group_items(&self, items: Vec<Item>) -> Vec<Item> {
        let mut out = Vec::with_capacity(items.len());
        use pico_core::splits::{Candidate, groups};
        let rows = items
            .iter()
            .enumerate()
            .map(|(i, item)| match &item.member {
                Some(m) => Candidate(
                    m.scope.clone(),
                    m.token.clone(),
                    m.layout.group.clone(),
                    m.layout.path.clone(),
                    m.layout.focus,
                    false,
                ),
                None => Candidate(
                    String::new(),
                    i.to_string(),
                    String::new(),
                    String::new(),
                    false,
                    false,
                ),
            })
            .collect::<Vec<_>>();
        let mut slots = items.into_iter().map(Some).collect::<Vec<_>>();
        for bucket in groups(&rows) {
            let children = bucket
                .members
                .iter()
                .map(|&i| slots[i].take().unwrap())
                .collect::<Vec<_>>();
            if children.len() == 1 {
                out.extend(children);
                continue;
            }
            let group: Vec<_> = children.iter().filter_map(|r| r.member.clone()).collect();
            let head = &group[0];
            let key = head.key();
            let same_host = group.iter().all(|v| v.name == head.name);
            let name = if same_host {
                head.name.clone()
            } else {
                format!("{} 等", head.name)
            };
            let creator = if head.source == SessionSource::Local {
                "桌面端发起  ·  ".into()
            } else if !head.creator.is_empty() {
                format!("{} 发起  ·  ", head.creator)
            } else {
                String::new()
            };
            let online = if group.iter().any(|m| m.online) {
                "有设备在线"
            } else {
                "已断开"
            };
            let mut header = Item::new(
                "split",
                name,
                format!("{creator}{} 个分屏  ·  {online}", group.len()),
                Op::ResumeGroup(group),
            )
            .extra(Op::Expand(key.clone()));
            header.action = Some("恢复整组");
            out.push(header);
            if self.expanded_group.as_ref() == Some(&key) || !self.filter.is_empty() {
                for mut child in children {
                    child.nested = true;
                    let m = child.member.as_ref().unwrap();
                    child.name = format!(
                        "{}  ·  {:.8}{}",
                        m.layout.label(),
                        m.token,
                        if m.layout.focus {
                            "  ·  上次焦点"
                        } else {
                            ""
                        },
                    );
                    if !same_host {
                        child.name.push_str("  ·  ");
                        child.name.push_str(&m.name);
                    }
                    out.push(child);
                }
            }
        }
        out
    }
    fn recovery(&self, cx: &App) -> Vec<Item> {
        let mut items = Vec::new();
        let open = cx.global::<terminal::OpenSessions>();
        for row in &self.local_sessions.rows {
            if open.contains(None, &row.id) {
                continue;
            }
            items.push(self.session_item(SessionSource::Local, "本机", &row.id, Some(row)));
        }
        let mut seen = std::collections::HashSet::new();
        let handles = self.settings.handles();
        for p in &self.settings.servers {
            if !p.persistent {
                continue;
            }
            let key = first_hop(p);
            let mut add = |id: &str, row: Option<&RemoteSession>| {
                if !open.contains(Some(&self.settings.via(p).unwrap_or(p).address), id)
                    && seen.insert((key.clone(), id.to_owned()))
                {
                    items.push(self.session_item(
                        SessionSource::Ssh(p.id.clone()),
                        &match self.settings.via(p) {
                            Some(via) => format!("{} · 经 {}", p.name, via.name),
                            None => format!("{} · 直连", p.name),
                        },
                        id,
                        row,
                    ));
                }
            };
            if let Some(rows) = self.live.get(&key) {
                for row in rows.iter().filter(|r| matches_route(p, r)) {
                    add(&row.id, Some(row))
                }
            } else {
                for h in handles.iter().filter(|h| h.profile == p.id) {
                    add(&h.id, None)
                }
            }
        }
        for (gateway, row) in gateway_sessions(&self.settings, &self.live, open) {
            if seen.insert((gateway.id.clone(), row.id.clone())) {
                let session = sessions::GatewaySession::new(gateway, row);
                let name = format!("{} · 经 {}", session.label(), gateway.name);
                items.push(self.session_item(
                    SessionSource::Jump(session.into()),
                    &name,
                    &row.id,
                    Some(row),
                ));
            }
        }
        self.group_items(items)
    }
    pub(super) fn menu_items(&self, cx: &App) -> Vec<Item> {
        use Op::*;
        let mut rows = vec![];

        match &self.overlay {
            Layer::Settings => {
                rows.push(Item::new(
                    "recover",
                    "恢复会话",
                    if self.session_dot(cx).is_some() {
                        "有会话"
                    } else {
                        ""
                    },
                    Go(Layer::Sessions),
                ));
                rows.push(Item::new(
                    "plus",
                    "连接服务器",
                    "右键 ＋",
                    Go(Layer::Servers(25)),
                ));
                rows.push(Item::new(
                    "server",
                    "管理服务器".to_owned(),
                    format!("{} 台", self.settings.servers.len()),
                    Go(Layer::Hosts),
                ));
                rows.push(Item::new(
                    "shell",
                    "本地终端持久化",
                    mark(self.settings.local_persistence),
                    LocalPersistence,
                ));
                rows.push(Item::new(
                    "settings",
                    "外观",
                    format!("{} pt", self.settings.font_size),
                    Go(Layer::Appearance),
                ));
                rows.push(Item::new("refresh", "重新加载配置", "Ctrl B   R", Reload));
            }
            Layer::Sessions => {
                rows = self.recovery(cx);
            }
            Layer::Hosts | Layer::Servers(_) | Layer::GroupServers(_) => {
                for p in &self.settings.servers {
                    let detail = self
                        .settings
                        .via(p)
                        .map(|v| format!("经 {}", v.name))
                        .unwrap_or_else(|| address(p));
                    let mut r = Item::new("server", &p.name, detail, Connect(p.id.clone()));
                    if self.overlay == Layer::Hosts {
                        r.op = Edit(Some(p.id.clone()))
                    } else {
                        r.extra = Some(Edit(Some(p.id.clone())))
                    }
                    rows.push(r);
                }
                rows.push(Item::new("plus", "添加服务器", "", Edit(None)));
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
                rows.push(Item::new("history", "持久化", mark(p.persistent), Persist));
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
                        .settings
                        .handles()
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
                rows.push(Item::new(
                    "sidebar",
                    "标签页布局",
                    if self.settings.tabs.vertical_tabs {
                        "垂直"
                    } else {
                        "水平"
                    },
                    VerticalTabs,
                ));
                rows.push(Item::new(
                    "plus",
                    "增大字号",
                    format!("{} pt", self.settings.font_size),
                    Font(0.5),
                ));
                rows.push(Item::new("down", "减小字号", "−0.5 pt", Font(-0.5)));
                rows.push(Item::new(
                    "plus",
                    "增大标签字号",
                    format!("{} px", self.settings.tab_font_size),
                    TabFont(0.5),
                ));
                rows.push(Item::new("down", "减小标签字号", "−0.5 px", TabFont(-0.5)));
                rows.push(Item::new(
                    "plus",
                    "增加终端边距",
                    format!("{} px", self.settings.padding),
                    Padding(1.),
                ));
                rows.push(Item::new("down", "减少终端边距", "−1 px", Padding(-1.)));
                rows.push(Item::new(
                    "settings",
                    "边距跟随终端背景",
                    mark(self.settings.adaptive_background),
                    AdaptiveBackground,
                ));
                rows.push(Item::new(
                    "right",
                    "安全区",
                    "四边留白",
                    Go(Layer::SafeArea),
                ));
                rows.push(Item::new(
                    "settings",
                    "步进缩放",
                    mark(self.settings.step_resize),
                    StepResize,
                ));
                rows.push(Item::new(
                    "settings",
                    "垂直同步",
                    mark(self.settings.vsync),
                    Vsync,
                ));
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
            Layer::Grouping => {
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
                        NameTarget::NewGroup(self.tabs[self.tab].key),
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
            Layer::MoveGroup(anchor) => {
                let current = &self.tabs[self.tab].sidebar_group;
                let mut names = std::collections::HashSet::new();
                for name in self
                    .tabs
                    .iter()
                    .filter_map(|tab| tab.sidebar_group.as_ref())
                {
                    if names.insert(name) {
                        rows.push(Item::new(
                            if current.as_ref() == Some(name) {
                                "check"
                            } else {
                                "folder"
                            },
                            name,
                            "",
                            AssignGroup(Some(name.clone())),
                        ));
                    }
                }
                rows.push(Item::new(
                    if current.is_none() { "check" } else { "shell" },
                    "未分组",
                    "",
                    AssignGroup(None),
                ));
                rows.push(Item::new(
                    "plus",
                    "新建分组",
                    "",
                    Go(Layer::Name(
                        NameTarget::NewGroup(self.tabs[self.tab].key),
                        *anchor,
                    )),
                ));
            }
            Layer::Name(..) => rows.push(Item::new("check", "确定", "Enter", SaveName)),
            Layer::TabMenu(anchor) => {
                let key = self.tabs[self.tab].key;
                if self.in_named_group(cx) {
                    let label = if self.settings.tabs.vertical_tabs {
                        "在下方新建标签页"
                    } else {
                        "在右侧新建标签页"
                    };
                    rows.push(Item::new("plus", label, "", NewTabAfter(key)));
                }
                rows.push(Item::new(
                    "edit",
                    "重命名标签",
                    "",
                    Go(Layer::Name(NameTarget::Tab(key), *anchor)),
                ));
                if !self.settings.tabs.vertical_tabs {
                    rows.push(Item::new("layers", "分组方式", "", Go(Layer::Grouping)));
                }
                rows.push(Item::new(
                    "plus",
                    "新建分组",
                    "移入此标签",
                    Go(Layer::Name(NameTarget::NewGroup(key), *anchor)),
                ));
                if self.settings.tabs.custom_tab_groups {
                    rows.push(Item::new(
                        "layers",
                        "移至分组",
                        "",
                        Go(Layer::MoveGroup(*anchor)),
                    ));
                }
                rows.push(Item::new("close", "关闭标签", "", Close));
                if self.can_hide_tab(cx) {
                    rows.push(Item::new(
                        "hide",
                        "隐藏并保留会话",
                        "",
                        HideTab(self.tabs[self.tab].key),
                    ));
                }
                rows.push(Item::new("shell", "左右分屏", "Ctrl B   %", Split(true)));
                rows.push(Item::new("shell", "上下分屏", "Ctrl B   \"", Split(false)));
                rows.push(Item::new("recover", "恢复会话", "", Go(Layer::Sessions)));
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
