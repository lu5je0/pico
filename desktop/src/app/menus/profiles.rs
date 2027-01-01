//! Server editor and asynchronous credential persistence.
use super::*;
use crate::{config::same_host, transport::SshHost};
use anyhow::Context as _;

impl Editor {
    pub(super) fn draft(&self, cx: &App) -> Result<Profile> {
        let mut p = self.profile.clone();
        let get = |i: usize| self.fields[i].read(cx).value().trim().to_owned();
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
        if same_host(&old, &a) && !self.clear {
            a.credential = old.credential.clone()
        }
        p.address = a;
        Ok(p)
    }

    // Installation connects using the saved route. The confirmation may enable
    // session retention, but must never silently discard other draft changes.
    pub(super) fn saved_route(&self, settings: &Settings, cx: &App) -> bool {
        let Some(saved) = settings.profile(&self.profile.id) else {
            return false;
        };
        self.fields[5].read(cx).is_empty()
            && self.draft(cx).is_ok_and(|mut draft| {
                draft.persistent = saved.persistent;
                draft == *saved
            })
    }
}

impl Desktop {
    // Keep the source identity, not its position: a different tab may exit
    // while the server picker or credential dialog is open.
    fn server_tab_anchor(&self) -> Option<usize> {
        match self.overlay {
            Layer::GroupServers(key) => Some(key),
            Layer::Host => self.editor.as_ref().and_then(|e| e.after_tab),
            _ => None,
        }
    }

    pub(super) fn connect_from_menu(
        &mut self,
        p: &Profile,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let after = self
            .server_tab_anchor()
            .map(|key| {
                self.tabs
                    .iter()
                    .position(|t| t.key == key)
                    .context("原标签已关闭")
            })
            .transpose()?;
        let next = self.create_profile_view(p, None, w, cx)?;
        if let Some(i) = after {
            self.insert_group_tab(i, i + 1, next, w, cx);
        } else {
            self.add_tab(next, w, cx);
        }
        Ok(())
    }

    pub(super) fn edit_host(&mut self, p: Option<Profile>, w: &mut Window, cx: &mut Context<Self>) {
        let p = p.unwrap_or_else(|| Profile {
            id: transport::session_id(),
            name: String::new(),
            address: SshHost::default(),
            jump: None,
            persistent: true,
        });
        let after_tab = self.server_tab_anchor();
        self.popup(Layer::Host, w, cx);
        let a = &p.address;
        let mut fields = vec![];
        for (s, hint) in [
            (p.name.clone(), "名称"),
            (a.host.clone(), "主机地址或 SSH 别名"),
            (a.user.clone(), "默认使用 SSH 配置"),
            (
                if a.port == 0 {
                    String::new()
                } else {
                    a.port.to_string()
                },
                "默认 22",
            ),
            (a.identity.clone(), "选择文件或输入路径（可选）"),
        ] {
            fields.push(cx.new(|cx| Field::new(s, hint, cx)))
        }
        fields.push(cx.new(|cx| Field::password(!a.credential.is_empty(), cx)));
        for field in &fields[4..] {
            field.update(cx, |f, _| f.trailing_button = true);
        }
        for field in &fields {
            cx.observe(field, |_, _, cx| cx.notify()).detach();
        }
        fields[0].read(cx).focus_handle(cx).focus(w);
        self.editor = Some(Editor {
            fields,
            profile: p,
            after_tab,
            clear: false,
            busy: false,
            checking: None,
            service: None,
        });
        self.check_service(cx);
    }

    pub(super) fn check_service(&mut self, cx: &mut Context<Self>) {
        let e = self.editor.as_mut().unwrap();
        if !e.profile.persistent || !e.saved_route(&self.settings, cx) || e.checking.is_some() {
            return;
        }
        let owner = self
            .settings
            .via(&e.profile)
            .unwrap_or(&e.profile)
            .address
            .clone();
        // Closing the editor or changing route drops this task, so a late
        // result cannot overwrite a different host's status.
        e.checking = Some(cx.spawn(async move |desktop, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { transport::service_info(&owner) })
                .await;
            let _ = desktop.update(cx, |s, cx| {
                if let Some(e) = &mut s.editor {
                    e.service = Some(result);
                    e.checking = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn choose_key(&self, cx: &mut Context<Self>) {
        let field = self.editor.as_ref().unwrap().fields[4].clone();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择私钥".into()),
        });
        cx.spawn(async move |desktop, cx| {
            let path: Result<_> =
                async { Ok(picker.await??.and_then(|paths| paths.into_iter().next())) }.await;
            let _ = desktop.update(cx, |s, cx| {
                if !s
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.fields[4] == field && !e.busy)
                {
                    return;
                }
                match path {
                    Ok(Some(path)) => match path.to_str() {
                        Some(path) => field.update(cx, |f, cx| f.set_path(path, cx)),
                        None => s.message = "私钥路径不是有效的 UTF-8".into(),
                    },
                    Ok(None) => return,
                    Err(err) => s.message = format!("选择私钥失败，{err}"),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn save_host(
        &mut self,
        connect: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let e = self.editor.as_mut().unwrap();
        let mut p = e.draft(cx)?;
        let old = e.profile.address.clone();
        let password = e.fields[5].read(cx).value();
        if p.persistent && p.jump.is_some() && p.address.user.is_empty() {
            anyhow::bail!("经跳板机保留会话需要填写目标用户名")
        }
        let mut settings = Settings::load()?;
        let changed = !password.is_empty() || old.credential != p.address.credential;
        if let Some(slot) = settings.servers.iter_mut().find(|v| v.id == p.id) {
            *slot = p.clone()
        } else {
            settings.servers.push(p.clone())
        }
        settings.check()?;
        if !changed {
            settings.save_servers()?;
            self.saved(settings, p, connect, w, cx);
            return Ok(());
        }
        e.busy = true;
        self.message = "正在更新本机密码库…".into();
        cx.spawn_in(w, async move |s, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if !password.is_empty() {
                        let token = transport::save_password(&p.address, &password)?;
                        p.address.credential = token;
                        settings
                            .servers
                            .iter_mut()
                            .find(|v| v.id == p.id)
                            .unwrap()
                            .address = p.address.clone();
                    }
                    if let Err(e) = settings.save_servers() {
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
        self.settings.servers = settings.servers;
        self.live.clear();
        self.refresh_sessions(cx);
        if connect {
            if let Err(err) = self.connect_from_menu(&p, w, cx) {
                if let Some(editor) = self.editor.as_mut() {
                    editor.busy = false;
                }
                self.message = err.to_string();
                cx.notify();
            }
        } else {
            self.popup(Layer::Hosts, w, cx)
        }
    }
}
