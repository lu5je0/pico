use super::*;
use crate::{field::Field, transport::SshHost, ui::icon};
use config::same_host;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layer {
    None,
    Settings,
    Servers(i32),
    Sessions,
    Tabs,
    Move,
    Swap,
    Hints,
    TabMenu,
    Hosts,
    Host,
    Keys,
    Binding,
    Appearance,
    Delete(String),
    Install(String),
    End(String, String),
}
pub struct Editor {
    fields: Vec<Entity<Field>>,
    profile: Option<Profile>,
    original: String,
    trust: bool,
    clear: bool,
    busy: bool,
}

#[derive(Clone)]
enum Op {
    Go(Layer),
    Back,
    Refresh,
    Reload,
    Connect(String),
    Edit(Option<String>),
    Duplicate,
    Drop,
    Install,
    Persist,
    Jump,
    Trust,
    Clear,
    Save(bool),
    Binding(String),
    Apply,
    Font(f32),
    Padding(f32),
    Border,
    Resume(String, String),
    Stop(String, String),
    End,
    Tab(usize),
    Hint(String),
    Swap(View),
    Split(bool),
    Close,
}
struct Item {
    icon: &'static str,
    name: String,
    detail: String,
    op: Op,
    extra: Option<Op>,
}
impl Item {
    fn new(icon: &'static str, name: impl Into<String>, detail: impl Into<String>, op: Op) -> Self {
        Self {
            icon,
            name: name.into(),
            detail: detail.into(),
            op,
            extra: None,
        }
    }
    fn extra(mut self, op: Op) -> Self {
        self.extra = Some(op);
        self
    }
}

fn matches_route(p: &Profile, row: &RemoteSession) -> bool {
    if p.jump.is_none() {
        return row.host.is_empty();
    }
    let a = &p.address;
    a.host
        .trim_matches(['[', ']'])
        .eq_ignore_ascii_case(row.host.trim_matches(['[', ']']))
        && (if a.port == 0 { 22 } else { a.port }) == row.port
        && a.user == row.user
}
fn mark(on: bool) -> &'static str {
    if on { "已开启" } else { "关闭" }
}
fn address(p: &Profile) -> String {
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
    pub(super) fn has_sessions(&self) -> bool {
        self.settings.servers.iter().any(|p| {
            p.persistent
                && self
                    .live
                    .get(&first_hop(p))
                    .is_some_and(|r| r.iter().any(|v| matches_route(p, v)))
        })
    }
    fn recovery(&self, cx: &App) -> Vec<Item> {
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let handles = self.settings.handles();
        for p in &self.settings.servers {
            if !p.persistent {
                continue;
            }
            let key = first_hop(p);
            let mut add = |id: &str, info: String, online: bool| {
                if !seen.insert(id.to_owned()) {
                    return;
                }
                let action = if self
                    .open_session(id, cx)
                    .is_some_and(|(_, v)| v.read(cx).exit.is_none())
                {
                    "切换"
                } else if !online {
                    "恢复"
                } else {
                    "加入"
                };
                let title = format!("{}   ·   {}", p.name, &id[..8]);
                items.push(
                    Item::new(
                        "shell",
                        title,
                        format!("{info}    {action}"),
                        Op::Resume(p.id.clone(), id.into()),
                    )
                    .extra(Op::Stop(p.id.clone(), id.into())),
                );
            };
            if let Some(rows) = self.live.get(&key) {
                for row in rows.iter().filter(|r| matches_route(p, r)) {
                    add(
                        &row.id,
                        format!("{} × {}   ·   {} 台在线", row.cols, row.rows, row.clients),
                        row.clients != 0,
                    )
                }
            } else {
                for h in handles.iter().filter(|h| h.profile == p.id) {
                    add(&h.id, "本机记录".into(), false)
                }
            }
        }
        items
    }
    fn menu_items(&self, cx: &App) -> Vec<Item> {
        use Op::*;
        let mut rows = vec![];

        match &self.overlay {
            Layer::Settings => {
                rows.push(Item::new(
                    "server",
                    "服务器".to_owned(),
                    format!("{} 台", self.settings.servers.len()),
                    Go(Layer::Hosts),
                ));
                rows.push(Item::new("shell", "快捷键", "Kitty", Go(Layer::Keys)));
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
            Layer::Hosts | Layer::Servers(_) => {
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
            Layer::Host => {
                let e = self.editor.as_ref().unwrap();
                let p = e.profile.as_ref().unwrap();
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
                if p.jump.is_some() && p.persistent {
                    rows.push(Item::new(
                        "check",
                        "允许跳板机使用目标密码",
                        mark(e.trust),
                        Trust,
                    ))
                }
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
                        "安装或升级持久化服务",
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
            Layer::End(..) => rows.push(Item::new("close", "结束远端会话", "", End)),
            Layer::Appearance => {
                rows.push(Item::new(
                    "plus",
                    "增大字号",
                    format!("{} pt", self.settings.font_size),
                    Font(0.5),
                ));
                rows.push(Item::new("down", "减小字号", "−0.5 pt", Font(-0.5)));
                rows.push(Item::new(
                    "plus",
                    "增加终端边距",
                    format!("{} px", self.settings.padding),
                    Padding(1.),
                ));
                rows.push(Item::new("down", "减少终端边距", "−1 px", Padding(-1.)));
                rows.push(Item::new(
                    "settings",
                    "圆角边框和阴影",
                    mark(self.settings.border),
                    Border,
                ));
            }
            Layer::Keys => {
                rows.push(Item::new("plus", "新增快捷键", "", Binding(String::new())));
                for line in keys::mappings(&self.key_text) {
                    let mut it = line.split_whitespace().skip(1);
                    let binding = it.next().unwrap_or("");
                    rows.push(Item::new(
                        "edit",
                        binding,
                        it.collect::<Vec<_>>().join(" "),
                        Binding(line.clone()),
                    ))
                }
            }
            Layer::Binding => rows.push(Item::new("check", "保存快捷键", "Enter", Apply)),
            Layer::TabMenu => {
                rows.push(Item::new("close", "关闭标签", "", Close));
                rows.push(Item::new("shell", "左右分屏", "Ctrl B   %", Split(true)));
                rows.push(Item::new("shell", "上下分屏", "Ctrl B   \"", Split(false)));
                rows.push(Item::new("history", "恢复会话", "", Go(Layer::Sessions)));
            }
            Layer::Tabs | Layer::Move => {
                for (n, t) in self.tabs.iter().enumerate() {
                    if n == self.tab && self.overlay == Layer::Move {
                        continue;
                    }
                    rows.push(Item::new(
                        if n == self.tab { "check" } else { "shell" },
                        t.active.read(cx).title(),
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
            Layer::None => {}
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

    fn edit_host(&mut self, p: Option<Profile>, w: &mut Window, cx: &mut Context<Self>) {
        let p = p.unwrap_or_else(|| Profile {
            id: transport::session_id(),
            name: String::new(),
            address: SshHost::default(),
            jump: None,
            persistent: true,
        });
        self.popup(Layer::Host, w, cx);
        let a = &p.address;
        let trust = self
            .settings
            .via(&p)
            .is_some_and(|g| transport::gateway_trusted(a, &g.address));
        let mut fields = vec![];
        for (s, hint) in [
            (p.name.clone(), "名称"),
            (a.host.clone(), "主机地址或 SSH 别名"),
            (a.user.clone(), "用户名 · 默认使用 SSH 配置"),
            (
                if a.port == 0 {
                    String::new()
                } else {
                    a.port.to_string()
                },
                "端口 · 默认 22",
            ),
            (a.identity.clone(), "私钥路径 · 可选"),
        ] {
            fields.push(cx.new(|cx| Field::new(s, hint, cx)))
        }
        fields.push(cx.new(Field::password));
        fields[0].read(cx).focus_handle(cx).focus(w);
        self.editor = Some(Editor {
            fields,
            profile: Some(p),
            original: String::new(),
            trust,
            clear: false,
            busy: false,
        });
    }
    fn save_host(&mut self, connect: bool, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        let e = self.editor.as_mut().unwrap();
        let mut p = e.profile.clone().unwrap();
        let get = |i: usize| e.fields[i].read(cx).value().trim().to_owned();
        p.name = get(0);
        let port = get(3);
        let mut a = SshHost {
            host: get(1),
            user: get(2),
            identity: get(4),
            port: if port.is_empty() {
                0
            } else {
                port.parse::<u16>()
                    .ok()
                    .filter(|&n| n > 0)
                    .context("请输入 1–65535 之间的端口")?
            },
            ..Default::default()
        };
        let old = p.address;
        let password = e.fields[5].read(cx).value();
        if same_host(&old, &a) && !e.clear {
            a.credential = old.credential.clone()
        }
        p.address = a;
        let gw = self.settings.via(&p).map(|g| g.address.clone());
        let trust = e.trust && p.persistent;
        if let Some(g) = &gw
            && !p.address.credential.is_empty()
            && password.is_empty()
            && transport::gateway_trusted(&p.address, g) != trust
            && p.persistent
        {
            anyhow::bail!("变更跳板机授权时请重新输入密码，或清除已存密码")
        }
        if p.persistent && p.jump.is_some() && p.address.user.is_empty() {
            anyhow::bail!("跳板持久会话需要填写目标用户名")
        }
        let mut settings = Settings::load()?;
        let changed = !password.is_empty() || old.credential != p.address.credential;
        if let Some(slot) = settings.servers.iter_mut().find(|v| v.id == p.id) {
            *slot = p.clone()
        } else {
            settings.servers.push(p.clone())
        }
        settings.check()?;
        if trust && password.is_empty() && p.address.credential.is_empty() && !e.clear {
            anyhow::bail!("请填写需要保存的目标密码")
        }
        if !changed {
            settings.save()?;
            self.saved(settings, p, connect, w, cx);
            return Ok(());
        }
        e.busy = true;
        self.message = "正在更新系统密钥环…".into();
        cx.spawn_in(w, async move |s, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if !password.is_empty() {
                        let token = transport::save_password(
                            &p.address,
                            &password,
                            gw.as_ref().filter(|_| trust),
                        )?;
                        p.address.credential = token;
                        settings
                            .servers
                            .iter_mut()
                            .find(|v| v.id == p.id)
                            .unwrap()
                            .address = p.address.clone();
                    }
                    if let Err(e) = settings.save() {
                        if !password.is_empty() {
                            let _ = transport::clear_password(&p.address);
                        }
                        return Err(e);
                    }
                    if !old.credential.is_empty() {
                        let _ = transport::clear_password(&old);
                    }
                    Ok((settings, p))
                })
                .await;
            let _ = s.update_in(cx, |s, w, cx| match result {
                Ok((cfg, p)) => s.saved(cfg, p, connect, w, cx),
                Err(err) => {
                    if let Some(e) = s.editor.as_mut() {
                        e.busy = false
                    }
                    s.message = err.to_string();
                    cx.notify()
                }
            });
        })
        .detach();
        Ok(())
    }
    fn saved(
        &mut self,
        settings: Settings,
        p: Profile,
        connect: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings = settings;
        self.live.clear();
        self.refresh_sessions(cx);
        if connect {
            self.connect(&p, None, w, cx)
        } else {
            self.popup(Layer::Hosts, w, cx)
        }
    }

    fn perform(&mut self, op: Op, w: &mut Window, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.busy) {
            return;
        }
        self.message.clear();
        if let Err(e) = self.apply(op, w, cx) {
            self.message = format!("{e:#}")
        }
        cx.notify();
    }
    fn apply(&mut self, op: Op, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        use Op::*;
        match op {
            Back => match self.overlay {
                Layer::Keys | Layer::Hosts | Layer::Appearance => {
                    self.popup(Layer::Settings, w, cx)
                }
                Layer::Host | Layer::Install(_) | Layer::Delete(_) => {
                    self.popup(Layer::Hosts, w, cx)
                }
                Layer::End(..) => self.popup(Layer::Sessions, w, cx),
                Layer::Binding => self.popup(Layer::Keys, w, cx),
                _ => self.dismiss(w, cx),
            },
            Go(Layer::None) => self.dismiss(w, cx),
            Go(layer) => {
                if layer == Layer::Sessions {
                    self.refresh_sessions(cx)
                }
                self.popup(layer, w, cx)
            }
            Refresh => self.refresh_sessions(cx),
            Reload => {
                self.reload(cx)?;
                self.refresh_sessions(cx);
                self.dismiss(w, cx)
            }
            Edit(Some(id)) => self.edit_host(
                Some(self.settings.profile(&id).context("配置不存在")?.clone()),
                w,
                cx,
            ),
            Connect(id) => self.connect(
                &self.settings.profile(&id).context("配置不存在")?.clone(),
                None,
                w,
                cx,
            ),
            Resume(id, token) => self.connect(
                &self.settings.profile(&id).context("配置不存在")?.clone(),
                Some(Relay::Resume(token)),
                w,
                cx,
            ),
            Edit(None) => self.edit_host(None, w, cx),
            Duplicate => {
                let mut p = self.editor.as_ref().unwrap().profile.clone().unwrap();
                p.name += " 副本";
                p.address.credential.clear();
                p.id = transport::session_id();
                self.edit_host(Some(p), w, cx)
            }
            Drop => {
                if let Layer::Delete(id) = &self.overlay {
                    let mut next = Settings::load()?;
                    let old = next.profile(id).context("配置不存在")?.clone();
                    if next.servers.iter().any(|v| v.jump.as_ref() == Some(id)) {
                        anyhow::bail!("请先取消其他服务器对这台跳板机的引用")
                    }
                    next.servers.retain(|v| &v.id != id);
                    next.save()?;
                    self.settings = next;
                    self.live.remove(id);
                    cx.background_executor()
                        .spawn(async move {
                            let _ = transport::clear_password(&old.address);
                        })
                        .detach();
                    self.popup(Layer::Hosts, w, cx)
                }
            }
            Jump | Persist | Clear | Trust => {
                let e = self.editor.as_mut().unwrap();
                let p = e.profile.as_mut().unwrap();
                match op {
                    Jump => {
                        let mut options = vec![None];
                        options.extend(
                            self.settings
                                .servers
                                .iter()
                                .filter(|v| v.jump.is_none() && v.id != p.id)
                                .map(|v| Some(v.id.clone())),
                        );
                        if options.len() < 2 {
                            anyhow::bail!("请先添加另一台直连服务器")
                        }
                        let pos = options.iter().position(|o| o == &p.jump).unwrap_or(0);
                        p.jump = options[(pos + 1) % options.len()].clone();
                        e.trust = self
                            .settings
                            .via(p)
                            .is_some_and(|g| transport::gateway_trusted(&p.address, &g.address));
                    }
                    Persist => p.persistent = !p.persistent,
                    Trust => {
                        e.trust = !e.trust;
                        if e.trust {
                            self.message =
                                "仅信任自己的跳板机。新建持久化连接时，跳板机可读取目标密码。"
                                    .into()
                        }
                    }
                    Clear => e.clear = !e.clear,
                    _ => {}
                }
            }
            Install => {
                if let Layer::Install(id) = &self.overlay {
                    let mut next = Settings::load()?;
                    let p = next
                        .servers
                        .iter_mut()
                        .find(|p| &p.id == id)
                        .context("配置不存在")?;
                    p.persistent = true;
                    let p = p.clone();
                    next.save()?;
                    self.settings = next;
                    self.connect(&p, Some(Relay::Install(transport::session_id())), w, cx)
                }
            }
            Save(connect) => self.save_host(connect, w, cx)?,
            Binding(line) => {
                self.popup(Layer::Binding, w, cx);
                let field = cx.new(|cx| Field::new(line.clone(), "map alt+t new_tab", cx));
                field.read(cx).focus_handle(cx).focus(w);
                self.editor = Some(Editor {
                    fields: vec![field],
                    profile: None,
                    original: line,
                    trust: false,
                    clear: false,
                    busy: false,
                })
            }
            Apply => {
                let editor = self.editor.as_ref().unwrap();
                let entry = editor.fields[0].read(cx).value();
                let mut cfg = config::shortcuts()?;
                let old = editor.original.split_whitespace().nth(1);
                if let Some(previous) = old
                    && Some(previous) != entry.split_whitespace().nth(1)
                {
                    cfg.push_str(&format!("\nmap {previous} no_op\n"));
                }
                if entry.trim().is_empty() && old.is_none() {
                    anyhow::bail!("请输入按键映射")
                }
                if !entry.trim().is_empty() && !entry.trim().starts_with("map ") {
                    anyhow::bail!("按键映射以 map 开头")
                }
                cfg.push_str(&format!("\n{}\n", entry.trim()));
                config::save_keys(&cfg)?;
                self.reload(cx)?;
                self.popup(Layer::Keys, w, cx)
            }
            Font(_) | Padding(_) | Border => {
                let mut s = Settings::load()?;
                match op {
                    Font(d) => s.font_size = (s.font_size + d).clamp(6., 40.),
                    Padding(d) => s.padding = (s.padding + d).clamp(0., 32.),
                    _ => s.border = !s.border,
                }
                s.save()?;
                self.settings = s;
                self.zoom(self.settings.font_size, cx);
            }
            Stop(id, token) => self.popup(Layer::End(id, token), w, cx),
            End => {
                if let Layer::End(id, token) = &self.overlay {
                    let p = self.settings.profile(id).context("配置不存在")?.clone();
                    self.connect(&p, Some(Relay::End(token.clone())), w, cx);
                }
            }
            Split(axis) => self.split(axis, w, cx),
            Close => self.close_tab(self.tab, w, cx),
            Tab(n) => {
                if self.overlay == Layer::Move {
                    let v = self.active();
                    let mut idx = n;
                    if self.tabs[self.tab].remove(&v) {
                        self.tabs.remove(self.tab);
                        if self.tab < n {
                            idx -= 1
                        }
                    }
                    self.tab = idx;
                    self.insert(v, true, w, cx)
                } else {
                    self.switch(n, w, cx)
                }
            }
            Swap(v) => {
                let this = self.active();
                self.tabs[self.tab].root.swap(&v, &this);
                self.dismiss(w, cx)
            }
            Hint(s) => {
                self.active().update(cx, |p, cx| p.send(s.as_bytes(), cx));
                self.dismiss(w, cx)
            }
        }
        Ok(())
    }
    fn searchable(&self) -> bool {
        matches!(
            self.overlay,
            Layer::Keys
                | Layer::Tabs
                | Layer::Hosts
                | Layer::Servers(_)
                | Layer::Hints
                | Layer::Sessions
                | Layer::Swap
                | Layer::Move
        )
    }
    pub(super) fn menu_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if k.key == "escape" {
            self.perform(Op::Back, w, cx);
            return true;
        }
        if let Some(e) = &self.editor {
            if k.key == "tab" {
                let n = e.fields.len();
                let i = e
                    .fields
                    .iter()
                    .position(|f| f.read(cx).focus_handle(cx).is_focused(w))
                    .unwrap_or(0);
                e.fields[(if k.modifiers.shift { i + n - 1 } else { i + 1 }) % n]
                    .read(cx)
                    .focus_handle(cx)
                    .focus(w);
            } else if k.key == "enter" {
                self.perform(
                    if self.overlay == Layer::Host {
                        Op::Save(false)
                    } else {
                        Op::Apply
                    },
                    w,
                    cx,
                );
            } else {
                return false;
            }
            return true;
        }
        let rows = self.menu_items(cx);
        let n = rows.len().max(1);
        match k.key.as_str() {
            "down" | "tab" => self.selected = (self.selected + 1) % n,
            "up" => self.selected = (self.selected + n - 1) % n,
            "enter" => {
                if let Some(r) = rows.get(self.selected) {
                    self.perform(r.op.clone(), w, cx)
                }
            }
            "backspace" => {
                self.filter.pop();
                self.selected = 0
            }
            _ => {
                if self.searchable()
                    && let Some(c) = &k.key_char
                    && !c.chars().any(char::is_control)
                {
                    self.filter += c;
                    self.selected = 0;
                }
            }
        }
        cx.notify();
        true
    }

    pub(super) fn render_overlay(
        &mut self,
        width: f32,
        height: f32,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, x, size) = match &self.overlay {
            Layer::Settings => ("设置", 5., 260.),
            Layer::Hosts => ("服务器", 5., 366.),
            Layer::Servers(x) => ("连接服务器", *x as f32 - 20., 382.),
            Layer::Host => ("服务器配置", 5., 415.),
            Layer::Sessions => ("恢复会话", 37., 456.),
            Layer::Keys => ("快捷键", 5., 500.),
            Layer::Binding => ("编辑快捷键", 5., 500.),
            Layer::Appearance => ("外观", 5., 290.),
            Layer::Move => ("移到其他标签", 74., 300.),
            Layer::Swap => ("交换分屏", 74., 300.),
            Layer::Hints => ("选择路径", 74., 470.),
            Layer::TabMenu => ("当前标签", 74., 265.),
            Layer::Delete(_) => ("删除服务器", 5., 320.),
            Layer::Install(_) => ("安装持久化服务", 5., 365.),
            Layer::End(..) => ("结束会话", 37., 365.),
            _ => ("切换标签", 74., 320.),
        };
        let size = f32::min(size, width - 14.);
        let x = x.clamp(5., (width - size - 5.).max(5.));
        let rows = self.menu_items(cx);
        let info = match &self.overlay {
            Layer::Sessions if self.querying > 0 => format!("正在查询 {} 台服务器…", self.querying),
            Layer::Sessions if !self.errors.is_empty() => format!(
                "{} 台未能查询，请检查登录凭据和持久化服务",
                self.errors.len()
            ),
            Layer::Sessions if rows.is_empty() && self.filter.is_empty() => {
                "暂无可恢复的会话".to_string()
            }
            Layer::Sessions if !rows.is_empty() => {
                "加入后共享画面和输入。右侧 × 可结束远端会话。".to_string()
            }
            Layer::Host
                if self
                    .editor
                    .as_ref()
                    .unwrap()
                    .profile
                    .as_ref()
                    .unwrap()
                    .jump
                    .is_some() =>
            {
                "持久化服务运行在跳板机上".into()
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
            Layer::End(..) => "这会关闭所有已连接设备上的同一会话。".into(),
            Layer::Appearance => "JetBrains Mono NL   ·   Gruvbox".into(),
            Layer::Binding => "使用 Kitty 的 map 语法。清空并保存可取消映射。".into(),
            Layer::Keys => config::directory().join("keys.conf").display().to_string(),
            _ if rows.is_empty() => "没有匹配项".into(),
            _ => String::new(),
        };
        let back = matches!(
            self.overlay,
            Layer::Hosts
                | Layer::Host
                | Layer::Keys
                | Layer::Binding
                | Layer::Appearance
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
                .hover(|s| s.bg(rgb(0x4a4b49)))
                .child(icon(name, 15., 0xd1d1ce))
                .on_click(cx.listener(move |s, _, w, cx| s.perform(op.clone(), w, cx)))
        };
        let mut menu = div()
            .id(ElementId::Name(SharedString::from(title)))
            .absolute()
            .left(px(x))
            .top(px(37.))
            .w(px(size))
            .max_h(px((height - 12.).max(52.)))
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
            .line_height(px(20.))
            .child(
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
                            .child(title),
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
        for (msg, col) in [(info, 0xafb2ae), (self.message.clone(), 0xf2b483)] {
            if !msg.is_empty() {
                menu = menu.child(
                    div()
                        .flex_shrink_0()
                        .px(px(10.))
                        .py(px(5.))
                        .text_size(px(12.))
                        .text_color(rgb(col))
                        .child(msg),
                )
            }
        }
        if let Some(editor) = &self.editor {
            for (i, field) in editor.fields.iter().enumerate() {
                menu = menu.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .p(px(4.))
                        .h(px(41.))
                        .when(editor.profile.is_some(), |d| {
                            d.child(
                                div()
                                    .w(px(65.))
                                    .pl(px(6.))
                                    .text_size(px(13.))
                                    .text_color(rgb(0xc9c9c5))
                                    .child(["名称", "地址", "用户名", "端口", "私钥", "密码"][i]),
                            )
                        })
                        .child(div().flex_1().min_w_0().h_full().child(field.clone())),
                )
            }
        }
        menu = menu.child(
            div()
                .flex_shrink_0()
                .mx(px(5.))
                .my(px(4.))
                .h(px(1.))
                .bg(rgb(0x434442)),
        );
        for (idx, r) in rows.into_iter().enumerate() {
            let alert = matches!(r.op, Op::Drop | Op::End | Op::Go(Layer::Delete(_)));
            let color = if alert { 0xf1a28f } else { 0xe1e1dc };
            let detail = r.detail;
            let op = r.op;
            let mut strip = div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(35.))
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
                        .when(
                            idx == self.selected && self.editor.is_none() && !alert,
                            |d| d.bg(rgb(0x3c3e3d)),
                        )
                        .hover(|d| d.bg(rgb(0x4b4c4a)))
                        .on_click(cx.listener(move |s, _, w, cx| s.perform(op.clone(), w, cx)))
                        .child(icon(r.icon, 15., if alert { color } else { 0xb8bcb8 }))
                        .child(
                            div()
                                .text_color(rgb(color))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(r.name),
                        )
                        .child(
                            div()
                                .max_w(px(size * 0.51))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(0xb6b9b5))
                                .child(detail),
                        ),
                );
            if let Some(extra) = r.extra {
                let name = if matches!(extra, Op::Stop(..)) {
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
                        .hover(|d| d.bg(rgb(0x484946)))
                        .child(icon(name, 15., 0xbebfba))
                        .on_click(cx.listener(move |s, _, w, cx| s.perform(extra.clone(), w, cx))),
                );
            }
            menu = menu.child(strip);
        }
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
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
            .child(menu)
            .into_any_element()
    }
}
