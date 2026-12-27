mod config;
mod field;
mod keys;
mod layout;
mod menus;
mod motion;
mod pane;
mod transport;
mod ui;
mod vt;

use anyhow::{Context as _, Result};
use config::{Profile, Settings};
use gpui::{prelude::*, *};
use keys::{Action, KeyMap};
use layout::{Node, Tab, View};
use menus::{Editor, Layer};
use pane::{Notice, Pane};
use std::{borrow::Cow, collections::HashMap, path::PathBuf};
use transport::{Relay, RemoteSession, Target};
use ui::Drag;

struct Desktop {
    tabs: Vec<Tab>,
    tab: usize,
    subscriptions: HashMap<EntityId, Subscription>,
    settings: Settings,
    keys: KeyMap,
    key_text: String,
    pt: f32,
    overlay: Layer,
    focus: FocusHandle,
    editor: Option<Editor>,
    message: String,
    selected: usize,
    prefix: bool,
    filter: String,
    hints: Vec<String>,
    drag: Option<Drag>,
    live: HashMap<String, Vec<RemoteSession>>,
    errors: HashMap<String, String>,
    querying: usize,
    tab_start: usize,
    motion: motion::Motion,
}
enum First {
    Local(Option<PathBuf>),
    Ssh(String),
    Pane(View),
}
fn open(first: First, cx: &mut App) {
    let margin = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        2. * ui::SHADOW_MARGIN
    } else {
        0.
    };
    let bounds = Bounds::centered(None, size(px(1113. + margin), px(883. + margin)), cx);
    let options = WindowOptions {
        titlebar: None,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(480.), px(360.))),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("io.pico.desktop".into()),
        ..Default::default()
    };
    if let Err(err) = cx.open_window(options, move |w, cx| {
        cx.new(|cx| Desktop::new(first, w, cx))
    }) {
        eprintln!("无法打开 pico 窗口 · {err:#}");
        if cx.windows().is_empty() {
            std::process::exit(1)
        }
    }
}

impl Desktop {
    fn new(first: First, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut message = String::new();
        let settings = Settings::load().unwrap_or_else(|e| {
            message = format!("{e:#}");
            Settings::default()
        });
        let key_text = config::shortcuts().unwrap_or_else(|e| {
            message = e.to_string();
            String::new()
        });
        let mut s = Self {
            tabs: vec![],
            tab: 0,
            subscriptions: HashMap::new(),
            pt: settings.font_size,
            settings,
            keys: KeyMap::from_config(&key_text),
            key_text,
            overlay: Layer::None,
            focus: cx.focus_handle(),
            editor: None,
            message: String::new(),
            selected: 0,
            prefix: false,
            filter: String::new(),
            hints: Vec::new(),
            drag: None,
            live: HashMap::new(),
            errors: HashMap::new(),
            querying: 0,
            tab_start: 0,
            motion: motion::Motion::default(),
        };
        match first {
            First::Pane(p) => {
                s.watch(&p, w, cx);
                s.add_tab(p, w, cx)
            }
            First::Local(cwd) => s.local(cwd, None, w, cx),
            First::Ssh(name) => {
                if let Some(p) = s
                    .settings
                    .servers
                    .iter()
                    .find(|p| p.name == name || p.id == name)
                    .cloned()
                {
                    s.connect(&p, None, w, cx)
                } else {
                    s.local(None, None, w, cx);
                    message = format!("未找到服务器 {name}");
                }
            }
        }
        if !message.is_empty() {
            s.popup(Layer::Settings, w, cx);
            s.message = message
        }
        s.refresh_sessions(cx);
        // A stationary terminal might not emit output for hours. Invalidate
        // its visible panes on compositor configure, including scale changes.
        let mut last = (
            w.viewport_size(),
            w.scale_factor(),
            w.is_maximized(),
            w.is_fullscreen(),
        );
        cx.observe_window_bounds(w, move |s, w, cx| {
            let bounds = (
                w.viewport_size(),
                w.scale_factor(),
                w.is_maximized(),
                w.is_fullscreen(),
            );
            if bounds == last {
                return;
            }
            last = bounds;
            if let Some(tab) = s.tabs.get(s.tab) {
                for view in tab.root.leaves() {
                    view.update(cx, |p, cx| p.invalidate_grid(cx));
                }
            }
            cx.notify();
            w.refresh();
            // Repaint once after the compositor has committed the new surface.
            w.on_next_frame(|w, _| w.refresh());
        })
        .detach();
        cx.observe_window_activation(w, |s, w, cx| {
            if !w.is_window_active() {
                s.keys.reset();
                s.prefix = false;
                s.drag = None;
            }
            cx.notify();
        })
        .detach();
        s
    }
    fn active(&self) -> View {
        self.tabs[self.tab].active.clone()
    }
    fn find(&self, view: &View) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| t.root.leaves().contains(view))
    }
    fn watch(&mut self, p: &View, w: &mut Window, cx: &mut Context<Self>) {
        let subscription = cx.subscribe_in(p, w, |s, p, e, w, cx| {
            let Some(index) = s.find(p) else { return };
            match e {
                Notice::Focus => {
                    s.tabs[index].active = p.clone();
                    s.tab = index;
                    s.keys.reset();
                    s.prefix = false;
                }
                Notice::Closed | Notice::Changed => {
                    let pane = p.read(cx);
                    if matches!(e, Notice::Closed)
                        && (pane.is_local()
                            || matches!(
                                pane.exit.as_deref(),
                                Some("远端会话已结束" | "SSH 会话已关闭")
                            ))
                    {
                        let session = pane.id.as_ref().or_else(|| match &pane.target {
                            Target::Ssh {
                                relay: Relay::End(id) | Relay::Resume(id),
                                ..
                            } => Some(id),
                            _ => None,
                        });
                        if let Some(id) = session {
                            for rows in s.live.values_mut() {
                                rows.retain(|r| r.id != *id)
                            }
                            if let Err(e) = s.settings.forget(id) {
                                eprintln!("清除会话记录失败 · {e}")
                            }
                        }
                        s.remove(p, w, cx);
                        return;
                    }
                    if let (Some(profile), Some(id), Target::Ssh { host, jump, .. }) =
                        (&pane.profile, &pane.id, &pane.target)
                        && let Err(e) = s.settings.remember(profile, host, jump, id)
                    {
                        eprintln!("保存会话失败 · {e}")
                    }
                }
                Notice::Found(rows) => {
                    if let Some(id) = p
                        .read(cx)
                        .profile
                        .as_ref()
                        .and_then(|id| s.settings.profile(id))
                        .map(first_hop)
                    {
                        s.live.insert(id.clone(), rows.clone());
                        s.errors.remove(&id);
                    }
                }
                Notice::Zoom(d) => s.zoom(s.pt + *d, cx),
            }
            cx.notify()
        });
        self.subscriptions.insert(p.entity_id(), subscription);
    }
    fn create(
        &mut self,
        target: Target,
        profile: Option<String>,
        name: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> View {
        let v = cx.new(|cx| Pane::new(target, profile, name, self.pt, self.settings.padding, cx));
        self.watch(&v, w, cx);
        v
    }
    fn add_tab(&mut self, p: View, w: &mut Window, cx: &mut Context<Self>) {
        self.tabs.push(Tab::new(p));
        self.switch(self.tabs.len() - 1, w, cx);
    }
    fn switch(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tab = index;
        self.dismiss(w, cx);
    }
    fn dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Layer::None;
        self.message.clear();
        self.editor = None;
        self.filter.clear();
        self.keys.reset();
        self.prefix = false;
        if !self.tabs.is_empty() {
            self.active().read(cx).focus_handle(cx).focus(w);
        }
        cx.notify()
    }
    fn popup(&mut self, layer: Layer, w: &mut Window, cx: &mut Context<Self>) {
        self.selected = 0;
        self.message.clear();
        self.filter.clear();
        self.keys.reset();
        self.prefix = false;
        self.overlay = layer;
        self.editor = None;
        self.focus.focus(w);
        cx.notify()
    }
    fn local(
        &mut self,
        cwd: Option<PathBuf>,
        split: Option<bool>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_string())
            })
            .unwrap_or_else(|| "Shell".into());
        let p = self.create(Target::Local { cwd }, None, label, w, cx);
        if let Some(axis) = split {
            self.insert(p, axis, w, cx)
        } else {
            self.add_tab(p, w, cx)
        }
    }
    fn insert(&mut self, v: View, axis: bool, w: &mut Window, cx: &mut Context<Self>) {
        let t = &mut self.tabs[self.tab];
        t.root.split(&t.active, &v, axis);
        t.active = v;
        self.dismiss(w, cx);
    }
    fn connect(
        &mut self,
        p: &Profile,
        policy: Option<Relay>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Relay::Resume(token)) = &policy {
            if let Some((idx, view)) = self.open_session(token, cx) {
                self.tabs[idx].active = view.clone();
                self.switch(idx, w, cx);
                if view.read(cx).exit.is_some() {
                    view.update(cx, |p, cx| p.restart(cx))
                }
                return;
            }
        }
        let policy = policy.unwrap_or_else(|| {
            if p.persistent {
                Relay::Auto(transport::session_id())
            } else {
                Relay::Off
            }
        });
        match self.settings.target(p, policy) {
            Ok(t) => {
                let v = self.create(t, Some(p.id.clone()), p.name.clone(), w, cx);
                self.add_tab(v, w, cx);
            }
            Err(err) => {
                self.message = err.to_string();
                cx.notify()
            }
        }
    }
    fn open_session(&self, token: &str, cx: &App) -> Option<(usize, View)> {
        self.tabs.iter().enumerate().find_map(|(i, t)| {
            t.root
                .leaves()
                .into_iter()
                .find(|v| v.read(cx).id.as_deref() == Some(token))
                .map(|v| (i, v))
        })
    }
    fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
        if self.querying != 0 {
            return;
        }
        self.errors.clear();
        let mut hosts = Vec::new();
        for s in &self.settings.servers {
            if !s.persistent {
                continue;
            }
            let key = first_hop(s);
            if let Some(first) = self.settings.profile(&key)
                && !hosts.iter().any(|(k, _)| k == &key)
            {
                hosts.push((key, first.address.clone()))
            }
        }
        self.querying = hosts.len();
        if hosts.is_empty() {
            cx.notify();
            return;
        }
        // Bound background work even with a long list of saved hosts.
        let (tx, rx) = async_channel::unbounded();
        for host in hosts {
            let _ = tx.try_send(host);
        }
        drop(tx);
        for _ in 0..2 {
            let rx = rx.clone();
            cx.spawn(async move |s, cx| {
                while let Ok((key, host)) = rx.recv().await {
                    let probe = host.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move { transport::discover(&probe) })
                        .await;
                    if s.update(cx, |s, cx| {
                        s.querying = s.querying.saturating_sub(1);
                        if !s.settings.profile(&key).is_some_and(|p| p.address == host) {
                            cx.notify();
                            return;
                        }
                        match result {
                            Ok(rows) => {
                                s.live.insert(key, rows);
                            }
                            Err(e) => {
                                s.errors.insert(key, e.to_string());
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.notify()
    }
    fn remove(&mut self, view: &View, w: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.find(view) else { return };
        self.subscriptions.remove(&view.entity_id());
        if self.tabs[i].remove(view) {
            self.tabs.remove(i);
            if i < self.tab {
                self.tab -= 1
            }
        }
        if self.tabs.is_empty() {
            w.remove_window();
            return;
        }
        self.switch(self.tab.min(self.tabs.len() - 1), w, cx)
    }
    fn close_tab(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        for v in self.tabs[i].root.leaves() {
            self.subscriptions.remove(&v.entity_id());
        }
        self.tabs.remove(i);
        if self.tabs.is_empty() {
            w.remove_window();
            return;
        }
        if i < self.tab {
            self.tab -= 1
        }
        self.switch(self.tab.min(self.tabs.len() - 1), w, cx)
    }
    fn split(&mut self, axis: bool, w: &mut Window, cx: &mut Context<Self>) {
        let v = self.active();
        if let Some(p) = v
            .read(cx)
            .profile
            .as_deref()
            .and_then(|id| self.settings.profile(id))
            .cloned()
        {
            let policy = if p.persistent {
                Relay::Auto(transport::session_id())
            } else {
                Relay::Off
            };
            if let Ok(t) = self.settings.target(&p, policy) {
                let next = self.create(t, Some(p.id), p.name, w, cx);
                self.insert(next, axis, w, cx)
            }
        } else {
            self.local(v.read(cx).cwd(), Some(axis), w, cx)
        }
    }
    fn zoom(&mut self, new: f32, cx: &mut Context<Self>) {
        self.pt = new.clamp(6., 40.);
        for tab in &self.tabs {
            for view in tab.root.leaves() {
                view.update(cx, |p, cx| {
                    p.pt = self.pt;
                    p.padding = self.settings.padding;
                    cx.notify()
                })
            }
        }
        cx.notify()
    }
    fn reload(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let next = Settings::load()?;
        let keys = config::shortcuts()?;
        self.key_text = keys;
        self.keys = KeyMap::from_config(&self.key_text);
        self.settings = next;
        self.zoom(self.settings.font_size, cx);
        Ok(())
    }
    fn on_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if self.overlay != Layer::None {
            if self.menu_key(key, w, cx) {
                cx.stop_propagation()
            }
            return;
        }
        let v = self.active();
        let command = self.keys.press(key);
        self.prefix = false;
        if command.is_none()
            && key.modifiers.is_subset_of(&Modifiers::shift())
            && key
                .key_char
                .as_ref()
                .is_some_and(|s| !s.is_empty() && !s.chars().any(char::is_control))
        {
            return; // GPUI delivers committed text through EntityInputHandler, including IME input.
        }
        cx.stop_propagation();
        let action =
            command.unwrap_or_else(|| Action::Send(keys::encode(key, v.read(cx).app_cursor())));
        let n = self.tabs.len();
        match action {
            Action::Prefix => self.prefix = true,
            Action::NewTab => self.local(v.read(cx).cwd(), None, w, cx),
            Action::NewWindow => open(First::Local(v.read(cx).cwd()), cx),
            Action::ClosePane => self.remove(&v, w, cx),
            Action::NextTab => self.switch((self.tab + 1) % n, w, cx),
            Action::PreviousTab => self.switch((self.tab + n - 1) % n, w, cx),
            Action::GotoTab(i) => self.switch(
                if i < 0 {
                    n - 1
                } else {
                    (i - 1).max(0) as usize
                },
                w,
                cx,
            ),
            Action::NextPane => {
                self.tabs[self.tab].active = self.tabs[self.tab].next();
                self.dismiss(w, cx)
            }
            Action::MovePane => {
                let other = self.tabs[self.tab].next();
                self.tabs[self.tab].root.swap(&v, &other);
            }
            Action::ResetSizes => self.tabs[self.tab].root.equalize(),
            Action::SplitVertical => self.split(true, w, cx),
            Action::SplitHorizontal => self.split(false, w, cx),
            Action::DetachPane => {
                if self.tabs[self.tab].root.leaves().len() > 1 {
                    self.tabs[self.tab].remove(&v);
                    self.add_tab(v, w, cx)
                }
            }
            Action::DetachWindow => {
                if n > 1 || self.tabs[self.tab].root.leaves().len() > 1 {
                    self.remove(&v, w, cx);
                    open(First::Pane(v), cx);
                }
            }
            Action::MoveToTab => self.popup(Layer::Move, w, cx),
            Action::SwapPane => self.popup(Layer::Swap, w, cx),
            Action::TabPicker => self.popup(Layer::Tabs, w, cx),
            Action::Hints => {
                self.hints = v
                    .update(cx, |p, _| p.visible())
                    .split_whitespace()
                    .map(|s| s.trim_matches(['"', '\'', ',', ';', ':', '(', ')']))
                    .filter(|s| s.contains('/') || s.contains('.'))
                    .map(str::to_owned)
                    .take(99)
                    .collect();
                self.popup(Layer::Hints, w, cx);
            }
            Action::Settings => self.popup(Layer::Settings, w, cx),
            Action::Reload => {
                if let Err(e) = self.reload(cx) {
                    self.popup(Layer::Settings, w, cx);
                    self.message = e.to_string()
                }
            }
            Action::Copy => v.update(cx, |p, cx| p.copy(cx)),
            Action::Paste => v.update(cx, |p, cx| p.paste(cx)),
            Action::FontIncrease => self.zoom(self.pt + 1., cx),
            Action::FontDecrease => self.zoom(self.pt - 1., cx),
            Action::FontReset => self.zoom(self.settings.font_size, cx),
            Action::EnableIme => {
                w.blur();
                v.read(cx).focus_handle(cx).focus(w);
            }
            Action::Send(data) => {
                if v.read(cx).exit.is_some() && key.key == "enter" {
                    v.update(cx, |p, cx| p.restart(cx))
                } else {
                    v.update(cx, |p, cx| p.send(&data, cx))
                }
            }
        }
        cx.notify()
    }
}
fn first_hop(p: &Profile) -> String {
    p.jump.clone().unwrap_or_else(|| p.id.clone())
}

fn main() {
    if transport::askpass() {
        return;
    }
    let mut args = std::env::args().skip(1);
    let first = match args.next().as_deref() {
        None => First::Local(std::env::current_dir().ok()),
        Some("--connect") => First::Ssh(args.next().expect("--connect 需要服务器名称")),
        Some("--version" | "-V") => {
            println!("pico {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some("--help" | "-h") => {
            println!(
                "pico [--connect NAME | --version]\n配置目录 {}",
                config::directory().display()
            );
            return;
        }
        Some(s) => {
            eprintln!("未知参数 {s}");
            std::process::exit(2)
        }
    };
    Application::new().with_assets(ui::Icons).run(move |cx| {
        if let Err(e) = cx
            .text_system()
            .add_fonts(vec![Cow::Borrowed(include_bytes!(
                "../../assets/JetBrainsMonoNLNerdFontMono-Regular.ttf"
            ))])
        {
            eprintln!("无法加载内置字体 · {e}");
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        open(first, cx);
        cx.activate(true)
    })
}
