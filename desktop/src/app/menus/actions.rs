//! Dispatch menu operations, including explicit install and end requests.
use super::*;
use anyhow::Context as _;

impl Desktop {
    pub(super) fn perform(&mut self, op: Op, w: &mut Window, cx: &mut Context<Self>) {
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
            Local(cwd) => self.local(cwd, None, w, cx),
            Back => match self.overlay.parent(self.settings.tabs.vertical_tabs) {
                Some(parent) => self.popup(parent, w, cx),
                None => self.dismiss(w, cx),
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
                self.reload(w, cx)?;
                self.refresh_sessions(cx);
                self.dismiss(w, cx)
            }
            Edit(Some(id)) => self.edit_host(
                Some(self.settings.profile(&id).context("配置不存在")?.clone()),
                w,
                cx,
            ),
            Connect(id) => self.connect_from_menu(
                &self.settings.profile(&id).context("配置不存在")?.clone(),
                w,
                cx,
            )?,
            ResumeGroup(group) => self.resume_group(group, w, cx)?,
            Resume(source, token) => self.resume_session(source, token, w, cx)?,
            Edit(None) => self.edit_host(None, w, cx),
            Duplicate => {
                let mut p = self.editor.as_ref().unwrap().draft(cx)?;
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
                    next.save_servers()?;
                    self.settings.servers = next.servers;
                    self.live.remove(id);
                    cx.background_executor()
                        .spawn(async move {
                            let _ = transport::clear_password(&old.address);
                        })
                        .detach();
                    self.popup(Layer::Hosts, w, cx)
                }
            }
            CheckService => self.check_service(cx),
            ChooseKey => self.choose_key(cx),
            Reveal => self.editor.as_ref().unwrap().fields[5].update(cx, |f, cx| f.reveal(cx)),
            Jump => self.popup(Layer::Gateways, w, cx),
            SetJump(id) => {
                let e = self.editor.as_mut().context("未打开服务器编辑器")?;
                if e.profile.jump != id {
                    e.profile.jump = id;
                    e.checking = None;
                    e.service = None;
                    self.check_service(cx);
                }
                self.popup(Layer::Host, w, cx);
            }
            Persist | Clear => {
                let e = self.editor.as_mut().context("未打开服务器编辑器")?;
                if matches!(op, Persist) {
                    e.profile.persistent = !e.profile.persistent;
                    if e.profile.persistent {
                        self.check_service(cx);
                    } else {
                        e.service = None;
                        e.checking = None;
                    }
                } else {
                    e.clear = !e.clear;
                }
            }
            Install => {
                if let Layer::Install(id) = &self.overlay {
                    let mut next = Settings::load()?;
                    let e = self.editor.as_ref().context("未打开服务器编辑器")?;
                    anyhow::ensure!(
                        &e.profile.id == id
                            && e.saved_route(&next, cx)
                            && next.via(&e.profile) == self.settings.via(&e.profile),
                        "连接配置已变更，请重新打开服务器配置并核对托管主机"
                    );
                    anyhow::ensure!(
                        e.profile.jump.is_none() || !e.profile.address.user.is_empty(),
                        "经跳板机保留会话需要填写目标用户名"
                    );
                    let p = next
                        .servers
                        .iter_mut()
                        .find(|p| &p.id == id)
                        .context("配置不存在")?;
                    p.persistent = true;
                    let p = p.clone();
                    next.save_servers()?;
                    self.settings.servers = next.servers;
                    self.connect(&p, Some(Relay::Install(transport::session_id())), w, cx)
                }
            }
            DissolveGroup(id) => {
                self.dissolve_group(id, cx)?;
                self.dismiss(w, cx)
            }
            AssignGroup(key, name) => {
                let i = self.tab_index(key).context("标签已关闭")?;
                if !self.settings.tabs.custom_tab_groups {
                    self.apply(CustomGroups(true), w, cx)?;
                }
                self.tabs[i].sidebar_group = name;
                self.dismiss(w, cx)
            }
            SaveName => {
                let Layer::Name(target, _) = self.overlay.clone() else {
                    return Ok(());
                };
                let name = self
                    .name_field
                    .as_ref()
                    .context("请输入名称")?
                    .read(cx)
                    .value()
                    .trim()
                    .to_owned();
                if let NameTarget::Tab(key) = target {
                    anyhow::ensure!(name.chars().count() <= 128, "标签名称不能超过 128 个字符");
                    let tab = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.key == key)
                        .context("标签已关闭")?;
                    tab.custom_title = (!name.is_empty()).then_some(name);
                } else {
                    anyhow::ensure!(
                        (1..=48).contains(&name.chars().count()) && name != "未分组",
                        "请填写 1–48 个字符的名称，不能使用「未分组」"
                    );
                    match target {
                        NameTarget::NewGroup { key, .. } => {
                            let i = self.tab_index(key).context("标签已关闭")?;
                            anyhow::ensure!(
                                !self
                                    .tabs
                                    .iter()
                                    .any(|t| t.sidebar_group.as_ref() == Some(&name)),
                                "已有同名分组"
                            );
                            if !self.settings.tabs.custom_tab_groups {
                                self.apply(CustomGroups(true), w, cx)?;
                            }
                            self.tabs[i].sidebar_group = Some(name);
                        }
                        NameTarget::Group(id, _) => self.rename_group(id, name, cx)?,
                        NameTarget::Tab(_) => unreachable!(),
                    }
                }
                self.dismiss(w, cx)
            }
            Save(connect) => self.save_host(connect, w, cx)?,
            Font(_) | TabFont(_) | Padding(_) | AdaptiveBackground | Inset(..) | ResetInsets
            | VerticalTabs(_) | CustomGroups(_) | SidebarWidth(_) | RememberWindow | StepResize
            | SplitAnimation | Vsync | LocalPersistence | CopyOnSelect => {
                let mut s = self.settings.clone();
                match op {
                    Font(d) => s.font_size = (s.font_size + d).clamp(6., 40.),
                    TabFont(d) => s.tab_font_size = (s.tab_font_size + d).clamp(9., 18.),
                    Padding(d) => s.padding = (s.padding + d).clamp(0., 32.),
                    AdaptiveBackground => s.adaptive_background = !s.adaptive_background,
                    Inset(side, delta) => {
                        let edge = side.value(&mut s.safe_area);
                        *edge = (*edge + delta).clamp(0., 160.);
                    }
                    ResetInsets => s.safe_area = config::Insets::default(),
                    CustomGroups(custom) => s.tabs.custom_tab_groups = custom,
                    VerticalTabs(vertical) => s.tabs.vertical_tabs = vertical,
                    SidebarWidth(cols) => s.tabs.sidebar_columns = cols,
                    RememberWindow => {
                        s.remember_window = !s.remember_window;
                        placement::prepare(&s, cx)?;
                    }
                    StepResize => s.step_resize = !s.step_resize,
                    SplitAnimation => s.split_animation = !s.split_animation,
                    Vsync => s.vsync = !s.vsync,
                    CopyOnSelect => s.copy_on_select = !s.copy_on_select,
                    LocalPersistence => s.local_persistence = !s.local_persistence,
                    _ => unreachable!(),
                }
                if matches!(op, VerticalTabs(_) | CustomGroups(_) | SidebarWidth(_)) {
                    s.save_tab_state()?;
                } else {
                    s.save_preferences()?;
                }
                let delta = if matches!(op, Font(_)) {
                    0.
                } else {
                    self.pt - self.settings.font_size
                };
                self.settings = s;
                if matches!(op, RememberWindow) {
                    self.placement.update(&self.settings, w, cx);
                }
                w.set_vsync(self.settings.vsync);
                self.zoom(self.settings.font_size + delta, cx);
                self.sync_layout(cx);
                if matches!(op, CustomGroups(false)) {
                    for tab in &mut self.tabs {
                        tab.skip_host_group = false;
                    }
                }
                if matches!(op, CustomGroups(_)) {
                    self.dismiss(w, cx);
                }
                if matches!(op, LocalPersistence) {
                    self.message = "仅影响新终端，原会话仍可恢复。".into();
                }
            }
            Stop(source, token) => self.popup(Layer::End(source, token), w, cx),
            ForgetHandle(profile, token) => {
                config::forget(&profile, &token)?;
                self.popup(Layer::Sessions, w, cx);
            }
            End => match &self.overlay {
                Layer::End(SessionSource::Local, token) => self.end_local(token.clone(), w, cx)?,
                Layer::End(source, token) => {
                    self.end_remote(source.clone(), token.clone(), w, cx)?;
                }
                _ => {}
            },
            Split(key, axis) => {
                self.split_tab(self.tab_index(key).context("标签已关闭")?, axis, w, cx)
            }
            NewTabAfter(key) => {
                let i = self.tab_index(key).context("标签已关闭")?;
                self.group_add(i, i + 1, w, cx)?;
            }
            HideTab(key) => self.hide_tab(self.tab_index(key).context("标签已关闭")?, w, cx),
            Close(key) => self.close_tab(self.tab_index(key).context("标签已关闭")?, w, cx),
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
                    self.insert(idx, v, true, w, cx)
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
}
