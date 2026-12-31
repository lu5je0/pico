//! Server editor and asynchronous credential persistence.
use super::*;
use crate::{config::same_host, transport::SshHost};
use anyhow::Context as _;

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
            profile: p,
            after_tab,
            clear: false,
            busy: false,
        });
    }
    pub(super) fn save_host(
        &mut self,
        connect: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let e = self.editor.as_mut().unwrap();
        let mut p = e.profile.clone();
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
