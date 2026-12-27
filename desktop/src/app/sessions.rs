//! Local and remote session routing and background discovery.
use super::*;

pub(super) const LOCAL_DOT: u32 = 0x83b8ed;
pub(super) const REMOTE_DOT: u32 = 0x9dd08e;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SessionSource {
    Local,
    Ssh(String),
}

impl SessionSource {
    fn matches(&self, target: &Target, profile: Option<&str>) -> bool {
        match (self, target) {
            (Self::Local, Target::Local { .. }) => true,
            (Self::Ssh(id), Target::Ssh { .. }) => profile == Some(id.as_str()),
            _ => false,
        }
    }
}

// A list obtained during attach or an explicit close supersedes an older
// background query. Local IDs never go into the SSH handle file.
#[derive(Default)]
pub(super) struct LocalSessions {
    pub rows: Vec<RemoteSession>,
    pub querying: bool,
    pub failed: bool,
    pub stopping: Option<String>,
    revision: u64,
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

    fn check(&self, id: &str) -> Result<()> {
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
    pub(super) fn connect(
        &mut self,
        p: &Profile,
        policy: Option<Relay>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                    source.matches(&p.target, p.profile.as_deref()) && p.session_id() == Some(token)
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
        }
        if let Some((idx, view)) = self.open_session(&source, &token, cx) {
            self.tabs[idx].active = view.clone();
            self.switch(idx, w, cx);
            if view.read(cx).exit.is_some() {
                view.update(cx, |p, cx| p.restart(cx))
            }
            return Ok(());
        }
        let relay = Relay::Resume(token);
        match source {
            SessionSource::Local => self.local_with_policy(None, None, relay, w, cx),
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
        let revision = self.local_sessions.revision;
        cx.spawn(async move |s, cx| {
            let result = cx
                .background_executor()
                .spawn(async { transport::discover_local() })
                .await;
            let _ = s.update(cx, |s, cx| {
                let local = &mut s.local_sessions;
                local.querying = false;
                if revision == local.revision {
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
        self.refresh_local(cx);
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
}

#[cfg(test)]
mod tests {
    use super::{LocalSessions, Relay, RemoteSession, SessionSource, Target};

    #[test]
    fn identical_session_ids_do_not_cross_sources() {
        let id = "01".repeat(16);
        let local = Target::Local {
            cwd: None,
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
