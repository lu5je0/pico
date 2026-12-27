//! Remote connection routing and background discovery.
use super::*;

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
    pub(super) fn open_session(&self, token: &str, cx: &App) -> Option<(usize, View)> {
        self.tabs.iter().enumerate().find_map(|(i, t)| {
            t.root
                .leaves()
                .into_iter()
                .find(|v| v.read(cx).id.as_deref() == Some(token))
                .map(|v| (i, v))
        })
    }
    pub(super) fn refresh_sessions(&mut self, cx: &mut Context<Self>) {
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
