//! Local and remote session routing and background discovery.
use super::*;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GatewaySession {
    gateway: String,
    address: transport::SshHost,
    row: Arc<RemoteSession>,
}

impl GatewaySession {
    pub fn new(gateway: &Profile, row: &RemoteSession) -> Self {
        Self {
            gateway: gateway.id.clone(),
            address: gateway.address.clone(),
            row: Arc::new(row.clone()),
        }
    }

    pub fn label(&self) -> String {
        let r = &self.row;
        let host = if r.host.contains(':') {
            format!("[{}]", r.host)
        } else {
            r.host.clone()
        };
        let port = if r.port == 22 {
            String::new()
        } else {
            format!(":{}", r.port)
        };
        format!("{}@{host}{port}", r.user)
    }

    pub(super) fn target(&self, settings: &Settings, token: &str) -> Result<Target> {
        anyhow::ensure!(
            token == self.row.id
                && self.row.port != 0
                && settings
                    .profile(&self.gateway)
                    .is_some_and(|p| p.persistent && p.jump.is_none() && p.address == self.address),
            "跳板机或会话已变更，请刷新"
        );
        Ok(Target::Ssh {
            host: transport::SshHost {
                host: self.row.host.clone(),
                user: self.row.user.clone(),
                port: self.row.port,
                ..Default::default()
            },
            jump: Some(self.address.clone()),
            relay: Relay::JoinJump(self.row.clone()),
        })
    }
}

pub(super) const LOCAL_DOT: u32 = 0x83b8ed;
pub(super) const REMOTE_DOT: u32 = 0x9dd08e;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SessionSource {
    Local,
    Ssh(String),
    Jump(Arc<GatewaySession>),
}

impl SessionSource {
    pub(super) fn gateway_id(&self, settings: &Settings) -> Result<String> {
        match self {
            Self::Ssh(id) => settings
                .profile(id)
                .map(first_hop)
                .ok_or_else(|| anyhow::anyhow!("配置不存在")),
            Self::Jump(s) => Ok(s.gateway.clone()),
            Self::Local => anyhow::bail!("请选择远端会话"),
        }
    }
    fn matches(&self, target: &Target, profile: Option<&str>) -> bool {
        match (self, target) {
            (Self::Local, Target::Local { .. }) => true,
            (
                Self::Jump(s),
                Target::Ssh {
                    jump: Some(g),
                    relay: Relay::JoinJump(row),
                    ..
                },
            ) => g == &s.address && s.row.same_jump(row),
            (Self::Ssh(id), Target::Ssh { .. }) => profile == Some(id.as_str()),
            _ => false,
        }
    }
}

// An explicit close supersedes an older background query. Detached local
// panes become visible together, even if a previous query is in flight.
#[derive(Default)]
pub(super) struct LocalSessions {
    pub rows: Vec<RemoteSession>,
    pub querying: bool,
    pub failed: bool,
    pub stopping: Option<String>,
    revision: u64,
    local_detaches: u64,
}

impl LocalSessions {
    pub fn replace(&mut self, rows: Vec<RemoteSession>) {
        self.rows = rows;
        self.failed = false;
        self.revision += 1;
    }

    pub fn remove(&mut self, id: &str) {
        self.rows.retain(|r| r.id != id);
        self.revision += 1;
    }

    pub(super) fn check(&self, id: &str) -> Result<()> {
        anyhow::ensure!(
            self.rows.iter().any(|row| row.id == id) && pico_core::sessions::valid_id(id),
            "本地会话已不存在，请刷新"
        );
        anyhow::ensure!(self.stopping.as_deref() != Some(id), "正在结束该会话");
        Ok(())
    }
}

pub(super) fn first_hop(p: &Profile) -> String {
    p.jump.clone().unwrap_or_else(|| p.id.clone())
}

impl Desktop {
    pub(super) fn sessions_changed(&mut self, cx: &mut Context<Self>) {
        self.load_recovery_handles();
        if self.local_sessions.local_detaches
            != cx.global::<terminal::OpenSessions>().local_detaches
        {
            self.refresh_local(cx);
        }
        for (server, token) in &cx.global::<terminal::OpenSessions>().closed {
            let Some(server) = server else {
                self.local_sessions.remove(token);
                continue;
            };
            self.session_revision += 1;
            for (key, rows) in &mut self.live {
                if self.settings.profile(key).is_some_and(|p| {
                    terminal::OpenSessions::matches(Some(&p.address), Some(server))
                }) {
                    rows.retain(|r| r.id != *token);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn connect(
        &mut self,
        p: &Profile,
        policy: Option<Relay>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.create_profile_view(p, policy, w, cx) {
            Ok(v) => self.add_tab(v, w, cx),
            Err(err) => {
                self.message = err.to_string();
                cx.notify()
            }
        }
    }

    pub(super) fn create_profile_view(
        &mut self,
        p: &Profile,
        policy: Option<Relay>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<View> {
        let policy = policy.unwrap_or_else(|| {
            if p.persistent {
                Relay::Auto(transport::session_id())
            } else {
                Relay::Off
            }
        });
        let target = self.settings.target(p, policy)?;
        Ok(self.create(target, Some(p.id.clone()), p.name.clone(), w, cx))
    }
    pub(super) fn open_session(
        &self,
        source: &SessionSource,
        token: &str,
        cx: &App,
    ) -> Option<(usize, View)> {
        self.tabs.iter().enumerate().find_map(|(i, t)| {
            t.root
                .leaves()
                .into_iter()
                .find(|v| {
                    let p = v.read(cx);
                    source.matches(&p.target, p.profile.as_deref())
                        && p.session_id() == Some(token)
                        && p.profile.as_ref().is_none_or(|id| {
                            self.settings
                                .profile(id)
                                .is_some_and(|s| self.settings.matches_target(s, &p.target))
                        })
                })
                .map(|v| (i, v))
        })
    }
    pub(super) fn resume_session(
        &mut self,
        source: SessionSource,
        token: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if source == SessionSource::Local {
            self.local_sessions.check(&token)?;
        } else {
            let key = source.gateway_id(&self.settings)?;
            anyhow::ensure!(
                !self
                    .remote_stopping
                    .as_ref()
                    .is_some_and(|(p, id)| p == &key && id == &token),
                "正在结束该会话"
            );
        }
        if let Some((idx, view)) = self.open_session(&source, &token, cx) {
            self.tabs[idx].active = view.clone();
            self.switch(idx, w, cx);
            if view.read(cx).exit.is_some() {
                self.restart_pane(&view, cx)?;
            }
            return Ok(());
        }
        let relay = Relay::Resume(token.clone());
        match source {
            SessionSource::Local => self.local_with_policy(None, None, relay, w, cx),
            SessionSource::Jump(s) => {
                let target = s.target(&self.settings, &token)?;
                let pane = self.create(target, None, s.label(), w, cx);
                self.add_tab(pane, w, cx);
            }
            SessionSource::Ssh(id) => {
                let profile = self
                    .settings
                    .profile(&id)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("配置不存在"))?;
                self.connect(&profile, Some(relay), w, cx);
            }
        }
        Ok(())
    }

    fn refresh_local(&mut self, cx: &mut Context<Self>) {
        if self.local_sessions.querying {
            return;
        }
        self.local_sessions.querying = true;
        self.local_sessions.local_detaches = cx.global::<terminal::OpenSessions>().local_detaches;
        let revision = self.local_sessions.revision;
        cx.spawn(async move |s, cx| {
            let result = cx
                .background_executor()
                .spawn(async { transport::discover_local() })
                .await;
            let _ = s.update(cx, |s, cx| {
                let local = &mut s.local_sessions;
                local.querying = false;
                if local.local_detaches != cx.global::<terminal::OpenSessions>().local_detaches {
                    s.refresh_local(cx);
                } else if revision == local.revision {
                    match result {
                        Ok(rows) => local.replace(rows),
                        Err(_) => local.failed = true,
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn restart_pane(&self, view: &View, cx: &mut Context<Self>) -> Result<()> {
        let pane = view.read(cx);
        if let Some(id) = &pane.profile {
            let profile = self
                .settings
                .profile(id)
                .ok_or_else(|| anyhow::anyhow!("配置不存在"))?;
            let same = self.settings.matches_target(profile, &pane.target);
            let existing = pane.session_id().filter(|_| same);
            let policy = match existing {
                Some(id) => Relay::Resume(id.into()),
                None if profile.persistent => Relay::Auto(transport::session_id()),
                None => Relay::Off,
            };
            let target = self.settings.target(profile, policy)?;
            view.update(cx, |p, cx| {
                if !same {
                    p.id = None;
                }
                p.target = target;
                p.label = profile.name.clone();
                p.restart(cx)
            });
        } else {
            view.update(cx, |p, cx| p.restart(cx));
        }
        Ok(())
    }

    pub(super) fn end_remote(
        &mut self,
        source: SessionSource,
        token: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        anyhow::ensure!(self.remote_stopping.is_none(), "请等待上一个远端会话结束");
        let key = source.gateway_id(&self.settings)?;
        let target = match &source {
            SessionSource::Jump(s) => s.target(&self.settings, &token)?,
            SessionSource::Ssh(profile) => {
                let p = self
                    .settings
                    .profile(profile)
                    .ok_or_else(|| anyhow::anyhow!("配置不存在"))?;
                self.settings.target(p, Relay::End(token.clone()))?
            }
            SessionSource::Local => unreachable!(),
        };
        self.remote_stopping = Some((key.clone(), token.clone()));
        self.popup(Layer::Sessions, w, cx);
        cx.spawn(async move |s, cx| {
            let id = token.clone();
            let request = target.clone();
            let result = cx
                .background_executor()
                .spawn(async move { transport::stop_remote(&request, &id) })
                .await;
            let _ = s.update(cx, |s, cx| {
                s.remote_stopping = None;
                match result {
                    Ok(()) => {
                        s.session_revision += 1;
                        if let Target::Ssh { host, jump, .. } = &target
                            && s.settings
                                .profile(&key)
                                .is_some_and(|p| p.address == *jump.as_ref().unwrap_or(host))
                            && let Some(rows) = s.live.get_mut(&key)
                        {
                            rows.retain(|r| r.id != token);
                        }
                        if let SessionSource::Ssh(profile) = source
                            && s.settings
                                .profile(&profile)
                                .is_some_and(|p| s.settings.matches_target(p, &target))
                            && let Err(e) = config::forget(&profile, &token)
                        {
                            s.message = format!("清除会话记录失败 · {e}");
                        }
                        s.load_recovery_handles();
                    }
                    Err(e) if s.overlay == Layer::Sessions => {
                        s.message = format!("结束远端会话失败 · {e}")
                    }
                    Err(e) => eprintln!("结束远端会话失败 · {e}"),
                }
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    pub(super) fn end_local(
        &mut self,
        token: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.local_sessions.check(&token)?;
        anyhow::ensure!(
            self.local_sessions.stopping.is_none(),
            "请等待上一个会话结束"
        );
        self.local_sessions.stopping = Some(token.clone());
        self.popup(Layer::Sessions, w, cx);
        cx.spawn(async move |s, cx| {
            let id = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move { transport::stop_local(&id) })
                .await;
            let _ = s.update(cx, |s, cx| {
                s.local_sessions.stopping = None;
                match result {
                    Ok(()) => s.local_sessions.remove(&token),
                    Err(e) if s.overlay == Layer::Sessions => {
                        s.message = format!("结束本地会话失败 · {e}")
                    }
                    Err(e) => eprintln!("结束本地会话失败 · {e}"),
                }
                s.refresh_local(cx);
                cx.notify();
            });
        })
        .detach();
        Ok(())
    }

    pub(super) fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
        self.load_recovery_handles();
        self.refresh_local(cx);
        if self.querying != 0 {
            return;
        }
        let revision = self.session_revision;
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
                        if revision != s.session_revision
                            || !s.settings.profile(&key).is_some_and(|p| p.address == host)
                        {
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
}

#[cfg(test)]
mod tests {
    use super::{LocalSessions, Relay, RemoteSession, SessionSource, Target};

    #[test]
    fn gateway_snapshot_is_bound_to_original_account_and_process() {
        let mut settings = super::Settings::default();
        settings.servers.push(
            serde_json::from_str(
                r#"{"name":"gateway","id":"gw","host":"jump","user":"dev","vault_credential":"0123456789abcdef0123456789abcdef"}"#,
            )
            .unwrap(),
        );
        let row = RemoteSession {
            id: "a1".repeat(16),
            pid: 42,
            clients: 0,
            rows: 24,
            cols: 80,
            host: "box".into(),
            user: "work".into(),
            port: 22,
            last_activity: 10,
            origin_hex: String::new(),
            layout: None,
        };
        let session = super::GatewaySession::new(&settings.servers[0], &row);
        let target = session.target(&settings, &row.id).unwrap();
        let Target::Ssh { host, jump, relay } = &target else {
            panic!()
        };
        assert_eq!(jump.as_ref(), Some(&settings.servers[0].address));
        assert!(host.credential.is_empty() && host.identity.is_empty());
        assert!(matches!(relay, Relay::JoinJump(_)));
        assert!(crate::transport::validate(host, jump.as_ref(), relay).is_ok());
        assert!(crate::transport::validate(host, None, relay).is_err());
        assert!(session.target(&settings, &"b2".repeat(16)).is_err());
        settings.servers[0].address.user = "other".into();
        assert!(session.target(&settings, &row.id).is_err());
    }

    #[test]
    fn identical_session_ids_do_not_cross_sources() {
        let id = "01".repeat(16);
        let local = Target::Local {
            cwd: None,
            launch: None,
            relay: Relay::Resume(id.clone()),
        };
        let ssh = Target::Ssh {
            host: Default::default(),
            jump: None,
            relay: Relay::Resume(id),
        };
        let remote = SessionSource::Ssh("server".into());
        assert!(SessionSource::Local.matches(&local, None));
        assert!(!SessionSource::Local.matches(&ssh, None));
        assert!(!remote.matches(&local, Some("server")));
        assert!(!remote.matches(&ssh, Some("other")));
        assert!(remote.matches(&ssh, Some("server")));
    }

    #[test]
    fn local_actions_require_a_current_listing_and_ignore_stopping_sessions() {
        let mut local = LocalSessions::default();
        let id = "a1".repeat(16);
        assert!(local.check(&id).is_err());
        local.replace(vec![RemoteSession {
            id: id.clone(),
            pid: 101,
            clients: 0,
            rows: 25,
            cols: 80,
            host: String::new(),
            user: String::new(),
            port: 0,
            last_activity: 1,
            origin_hex: String::new(),
            layout: None,
        }]);
        let revision = local.revision;
        assert!(local.check(&id).is_ok());
        assert!(local.check(&"b2".repeat(16)).is_err());
        local.stopping = Some(id.clone());
        assert!(local.check(&id).is_err());
        local.stopping = None;
        local.remove(&id);
        assert_ne!(revision, local.revision);
        assert!(local.check(&id).is_err());
    }
}
