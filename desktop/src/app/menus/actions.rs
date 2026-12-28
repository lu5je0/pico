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
            Back => match self.overlay {
                Layer::Sessions | Layer::Keys | Layer::Hosts | Layer::Appearance => {
                    self.popup(Layer::Settings, w, cx)
                }
                Layer::Host | Layer::Install(_) | Layer::Delete(_) => {
                    self.popup(Layer::Hosts, w, cx)
                }
                Layer::End(..) => self.popup(Layer::Sessions, w, cx),
                Layer::Binding => self.popup(Layer::Keys, w, cx),
                Layer::SafeArea => self.popup(Layer::Appearance, w, cx),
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
            Resume(source, token) => self.resume_session(source, token, w, cx)?,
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
            Jump | Persist | Clear => {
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
                    }
                    Persist => p.persistent = !p.persistent,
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
            Font(_) | Padding(_) | Inset(..) | ResetInsets | StepResize | Vsync
            | LocalPersistence => {
                let mut s = Settings::load()?;
                match op {
                    Font(d) => s.font_size = (s.font_size + d).clamp(6., 40.),
                    Padding(d) => s.padding = (s.padding + d).clamp(0., 32.),
                    Inset(side, delta) => {
                        let edge = side.value(&mut s.safe_area);
                        *edge = (*edge + delta).clamp(0., 160.);
                    }
                    ResetInsets => s.safe_area = config::Insets::default(),
                    StepResize => s.step_resize = !s.step_resize,
                    Vsync => s.vsync = !s.vsync,
                    LocalPersistence => s.local_persistence = !s.local_persistence,
                    _ => unreachable!(),
                }
                s.save()?;
                self.settings = s;
                if matches!(op, Font(_) | Padding(_)) {
                    self.zoom(self.settings.font_size, cx);
                }
                if matches!(op, Vsync) {
                    self.sync_vsync(cx);
                }
                if matches!(op, LocalPersistence) {
                    let enabled = self.settings.local_persistence;
                    self.message = "仅影响新终端，原会话仍可恢复。".into();
                    cx.defer(move |cx| {
                        for win in cx
                            .windows()
                            .into_iter()
                            .filter_map(|h| h.downcast::<Desktop>())
                        {
                            let _ = win.update(cx, |other, _, cx| {
                                other.settings.local_persistence = enabled;
                                cx.notify();
                            });
                        }
                    });
                }
            }
            Stop(source, token) => self.popup(Layer::End(source, token), w, cx),
            ForgetHandle(profile, token) => {
                self.settings.forget(&profile, &token)?;
                self.popup(Layer::Sessions, w, cx);
            }
            End => match &self.overlay {
                Layer::End(SessionSource::Local, token) => self.end_local(token.clone(), w, cx)?,
                Layer::End(SessionSource::Ssh(id), token) => {
                    self.end_remote(id.clone(), token.clone(), w, cx)?;
                }
                _ => {}
            },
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
}
