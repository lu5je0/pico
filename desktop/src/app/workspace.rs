//! Pane lifetime, tab selection and split operations.
use super::extensions::Input;
use super::*;
use crate::transport::ExitReason;

impl Desktop {
    pub(super) fn active(&self) -> View {
        self.tabs[self.tab].active.clone()
    }
    pub(super) fn tab_index(&self, key: usize) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.key == key)
    }
    pub(super) fn find(&self, view: &View) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| t.root.leaves().contains(view))
    }
    // Called only on focus/overlay transitions and changes to the active pane's mode.
    pub(super) fn sync_ime(&mut self, w: &Window, cx: &App) {
        // Any pending language request belongs to the previous input context.
        self.ime_switch = None;
        let enabled = self.overlay != Layer::None || self.active().read(cx).ime_enabled();
        if self.window_ime != Some(enabled) {
            w.set_ime_enabled(enabled);
            self.window_ime = Some(enabled);
        }
    }
    fn accepts_language_request(&self, p: &View, w: &Window, cx: &App) -> bool {
        let pane = p.read(cx);
        self.overlay == Layer::None
            && w.is_window_active()
            && self.active() == *p
            && pane.focus_handle(cx).is_focused(w)
            && pane.exit.is_none()
            && !pane.previewing()
            && pane.ime_enabled()
    }
    fn request_english(&mut self, p: &View, w: &Window, cx: &mut Context<Self>) {
        if self.ime_switch.is_some() || !self.accepts_language_request(p, w, cx) {
            return;
        }
        let pane = p.clone();
        #[cfg(target_os = "macos")]
        let helper = cx.background_executor().spawn(async { mac_ime::launch() });
        self.ime_switch = Some(cx.spawn_in(w, async move |weak, cx| {
            let focused = || {
                weak.update_in(cx, |s, w, cx| s.accepts_language_request(&pane, w, cx))
                    .unwrap_or(false)
            };
            #[cfg(target_os = "linux")]
            let result = fcitx::switch_english(focused).await;
            #[cfg(target_os = "macos")]
            let result = mac_ime::switch_english(helper, focused).await;
            if let Err(e) = result {
                eprintln!("无法切换输入法到英文 · {e:#}");
            }
            let _ = weak.update(cx, |s, _| s.ime_switch = None);
        }));
    }
    pub(super) fn watch(&mut self, p: &View, w: &mut Window, cx: &mut Context<Self>) {
        let subscription = cx.subscribe_in(p, w, |s, p, e, w, cx| {
            let Some(index) = s.find(p) else { return };
            match e {
                Notice::Notification(cmd) => {
                    terminal::notify::dispatch(cmd, p, index == s.tab, w, cx);
                    return;
                }
                Notice::Activate => {
                    s.tabs[index].active = p.clone();
                    s.switch(index, w, cx);
                    cx.activate(true);
                    w.activate_window();
                    return;
                }
                Notice::ProgramChanged(status) => {
                    if let Some(ext) = &s.extensions
                        && let Err(e) = ext.changed(p, status.as_ref(), cx)
                    {
                        eprintln!("Lua · program_changed · {e:#}");
                    }
                    return;
                }
                Notice::LaunchFailed => {
                    s.remove(p, w, cx);
                    return;
                }
                Notice::Control(request) => {
                    s.control(request, p, index, w, cx);
                    return;
                }
                Notice::GroupInput => {
                    if matches!(s.tabs[index].root, Node::Split { .. }) {
                        for v in s.tabs[index].root.leaves() {
                            if &v != p {
                                v.read(cx).follow_input();
                            }
                        }
                    }
                    return;
                }
                // Animated titles must not run the session bookmark code.
                Notice::TitleChanged => {
                    if &s.tabs[index].active == p {
                        cx.notify();
                    }
                    return;
                }
                Notice::ImeChanged => {
                    if s.overlay == Layer::None && p.read(cx).focus_handle(cx).is_focused(w) {
                        s.sync_ime(w, cx);
                    }
                    return;
                }
                Notice::RequestEnglish => {
                    s.request_english(p, w, cx);
                    return;
                }
                Notice::Focus => {
                    s.tabs[index].active = p.clone();
                    s.tab = index;
                    s.sync_ime(w, cx);
                    s.keys.reset();
                    s.prefix = false;
                }
                Notice::Closed | Notice::Changed => {
                    let pane = p.read(cx);
                    if matches!(e, Notice::Closed)
                        && matches!(
                            pane.exit,
                            Some(ExitReason::LocalEnded | ExitReason::ShellExited(_))
                        )
                    {
                        if let Some(id) = pane.session_id() {
                            s.local_sessions.remove(id);
                        }
                        s.remove(p, w, cx);
                        return;
                    }
                    if matches!(e, Notice::Closed)
                        && matches!(
                            pane.exit,
                            Some(ExitReason::RemoteEnded | ExitReason::SshClosed)
                        )
                    {
                        let session = pane.session_id().or_else(|| match &pane.target {
                            Target::Ssh {
                                relay: Relay::End(id),
                                ..
                            } => Some(id.as_str()),
                            _ => None,
                        });
                        if let (Some(profile), Some(id)) = (&pane.profile, session) {
                            if let Some(route) = s.settings.profile(profile)
                                && s.settings.matches_target(route, &pane.target)
                                && let Some(rows) = s.live.get_mut(&first_hop(route))
                            {
                                rows.retain(|r| r.id != id)
                            }
                            if let Err(e) = config::forget(profile, id) {
                                eprintln!("清除会话记录失败 · {e}")
                            }
                        }
                        s.remove(p, w, cx);
                        return;
                    }
                    if let (Some(profile), Some(id), Target::Ssh { host, jump, .. }) =
                        (&pane.profile, &pane.id, &pane.target)
                        && s.settings
                            .profile(profile)
                            .is_some_and(|route| s.settings.matches_target(route, &pane.target))
                        && let Err(e) = config::remember(profile, host, jump, id)
                    {
                        eprintln!("保存会话失败 · {e}")
                    }
                }
                Notice::Found(rows) => {
                    let pane = p.read(cx);
                    if pane.is_local() {
                        s.local_sessions.replace(rows.clone());
                    } else if let Some(id) = pane
                        .profile
                        .as_ref()
                        .and_then(|id| s.settings.profile(id))
                        .filter(|route| s.settings.matches_target(route, &pane.target))
                        .map(first_hop)
                    {
                        s.live.insert(id.clone(), rows.clone());
                        s.errors.remove(&id);
                    }
                }
                Notice::Wheel(event) => {
                    let speed = s
                        .extensions
                        .as_ref()
                        .map_or(Ok(1.), |ext| ext.scroll_speed(p, cx));
                    match speed {
                        Ok(speed) => p.update(cx, |pane, cx| pane.apply_scroll(event, speed, cx)),
                        Err(e) => s.lua_error(e, w, cx),
                    }
                    return;
                }
                Notice::Paste(source) => {
                    s.handle_input(Input::Paste(*source), p, w, cx);
                    return;
                }
                Notice::Zoom(d) => s.zoom(s.pt + *d, cx),
            }
            cx.notify()
        });
        self.subscriptions.insert(p.entity_id(), subscription);
    }
    pub(super) fn create(
        &mut self,
        target: Target,
        profile: Option<String>,
        name: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> View {
        let v = cx.new(|cx| Pane::new(target, profile, name, self.pt, &self.settings, cx));
        self.watch(&v, w, cx);
        v
    }
    pub(super) fn add_tab(&mut self, p: View, w: &mut Window, cx: &mut Context<Self>) {
        self.tabs.push(Tab::new(p));
        self.switch(self.tabs.len() - 1, w, cx);
    }
    pub(super) fn switch(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tab = index;
        self.dismiss(w, cx);
    }
    pub(super) fn local(
        &mut self,
        cwd: Option<PathBuf>,
        split: Option<bool>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.local_with_policy(cwd, split, self.local_relay(), w, cx);
    }
    pub(super) fn local_relay(&self) -> Relay {
        if self.settings.local_persistence {
            Relay::Auto(transport::session_id())
        } else {
            Relay::Off
        }
    }
    pub(super) fn local_with_policy(
        &mut self,
        cwd: Option<PathBuf>,
        split: Option<bool>,
        relay: Relay,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = self.create_local(cwd, relay, None, w, cx);
        if let Some(axis) = split {
            self.insert(self.tab, p, axis, w, cx)
        } else {
            self.add_tab(p, w, cx)
        }
    }
    pub(super) fn create_local(
        &mut self,
        cwd: Option<PathBuf>,
        relay: Relay,
        launch: Option<Box<transport::control::Launch>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> View {
        let label = std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_string())
            })
            .unwrap_or_else(|| "Shell".into());
        self.create(Target::Local { cwd, relay, launch }, None, label, w, cx)
    }
    pub(super) fn insert(
        &mut self,
        i: usize,
        v: View,
        axis: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = &mut self.tabs[i];
        t.root.split(&t.active, &v, axis);
        if self.settings.split_animation {
            self.split_motion = chrome::SplitMotion::open(t, &v);
        }
        t.active = v;
        self.dismiss(w, cx);
    }
    pub(super) fn remove(&mut self, view: &View, w: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.find(view) else { return };
        if i == self.tab && self.settings.split_animation {
            self.split_motion =
                chrome::SplitMotion::close(&self.tabs[i], view, self.split_motion.as_ref(), cx);
        }
        self.remove_at(i, view, w, cx);
    }

    pub(super) fn remove_at(
        &mut self,
        i: usize,
        view: &View,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let background = i != self.tab;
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
        if background
            && self
                .overlay
                .tab_key()
                .is_some_and(|key| self.tab_index(key).is_none())
        {
            self.dismiss(w, cx);
        } else if background || matches!(self.overlay, Layer::Sessions | Layer::End(..)) {
            self.tab = self.tab.min(self.tabs.len() - 1);
            cx.notify();
        } else {
            self.switch(self.tab.min(self.tabs.len() - 1), w, cx)
        }
    }
    pub(super) fn can_hide_tab(&self, i: usize, cx: &App) -> bool {
        // Hiding removes every split. An ordinary PTY would be lost.
        self.tabs.get(i).is_some_and(|tab| {
            tab.root
                .leaves()
                .iter()
                .all(|v| v.read(cx).session_id().is_some())
        })
    }

    pub(super) fn hide_tab(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_hide_tab(i, cx) {
            return;
        }
        let sessions = cx.global_mut::<terminal::OpenSessions>();
        for v in self.tabs[i].root.leaves() {
            sessions.detach(v.entity_id());
        }
        self.close_tab(i, w, cx);
    }

    pub(super) fn close_tab(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        self.remove_tabs(i..i + 1, w, cx);
    }

    pub(super) fn remove_tabs(
        &mut self,
        range: std::ops::Range<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Preserve the current pane if it stayed behind and focus only once.
        if self.tab >= range.end {
            self.tab -= range.len();
        } else if range.contains(&self.tab) {
            self.tab = range.start;
        }
        for tab in self.tabs.drain(range) {
            for v in tab.root.leaves() {
                self.subscriptions.remove(&v.entity_id());
            }
        }
        if self.tabs.is_empty() {
            w.remove_window();
            return;
        }
        self.switch(self.tab.min(self.tabs.len() - 1), w, cx)
    }
    pub(super) fn ssh_split_view(
        &mut self,
        source: &View,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<View>> {
        let Some((link, cwd)) = source.read(cx).ssh_split()? else {
            return Ok(None);
        };
        let label = link.label.clone();
        Ok(Some(self.create(
            Target::Mux { link, cwd },
            None,
            label,
            w,
            cx,
        )))
    }

    pub(super) fn split(&mut self, axis: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.split_tab(self.tab, axis, w, cx)
    }

    pub(super) fn split_tab(
        &mut self,
        i: usize,
        axis: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = self.tabs[i].active.clone();
        match self.ssh_split_view(&v, w, cx) {
            Ok(Some(view)) => return self.insert(i, view, axis, w, cx),
            Err(e) => {
                self.popup(Layer::TabMenu(self.tabs[i].key, None), w, cx);
                self.message = e.to_string();
                return;
            }
            Ok(None) => {}
        }
        if let Some(p) = v
            .read(cx)
            .profile
            .as_deref()
            .and_then(|id| self.settings.profile(id))
            .cloned()
        {
            if let Ok(next) = self.create_profile_view(&p, None, w, cx) {
                self.insert(i, next, axis, w, cx)
            }
        } else {
            let next = self.create_local(v.read(cx).cwd(), self.local_relay(), None, w, cx);
            self.insert(i, next, axis, w, cx)
        }
    }
    pub(super) fn apply_pane_appearance(&self, view: &View, cx: &mut Context<Self>) {
        view.update(cx, |p, cx| {
            p.pt = self.pt;
            p.adaptive_background = self.settings.adaptive_background;
            p.set_mouse_hide_wait(self.settings.mouse_hide_wait);
            p.copy_on_select = self.settings.copy_on_select;
            p.fallback_font.clone_from(&self.settings.fallback_font);
            cx.notify()
        })
    }

    pub(super) fn zoom(&mut self, new: f32, cx: &mut Context<Self>) {
        self.pt = new.clamp(6., 40.);
        for tab in &self.tabs {
            for view in tab.root.leaves() {
                self.apply_pane_appearance(&view, cx);
            }
        }
        cx.notify()
    }
}
