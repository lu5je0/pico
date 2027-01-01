//! A pane, not a window or a particular PTY connection, owns the session.
//! Moving its GPUI entity between windows does not release the pane.
use super::*;
use crate::transport::{self, SshHost};
use std::{cell::RefCell, rc::Rc, thread::JoinHandle};

#[derive(Default)]
pub(crate) struct OpenSessions {
    panes: HashMap<EntityId, (Option<SshHost>, String)>,
    jobs: Rc<RefCell<Vec<JoinHandle<()>>>>,
    pub closed: Vec<(Option<SshHost>, String)>,
    pub local_detaches: u64,
}
impl Global for OpenSessions {}

impl OpenSessions {
    /// Relinquish only this pane's stop-on-release ownership. Dropping
    /// the transport will disconnect it without forgetting the bookmark.
    pub(crate) fn detach(&mut self, entity: EntityId) {
        if let Some((None, _)) = self.panes.remove(&entity) {
            self.local_detaches += 1;
        }
    }

    /// The whole app is leaving. Release the PTY transports normally without
    /// treating window destruction as explicit per-tab stop requests.
    #[cfg(target_os = "macos")]
    pub(crate) fn detach_on_quit(cx: &mut App) {
        cx.global_mut::<Self>().panes.clear();
    }

    pub fn init(cx: &mut App) {
        let jobs = cx.default_global::<Self>().jobs.clone();
        // GPUI releases the last window between calling the quit observers
        // and polling their futures. Stop on the workers, then drain them once.
        cx.on_app_quit(move |_| {
            let jobs = jobs.clone();
            async move {
                let deadline = Instant::now() + Duration::from_secs(6);
                while jobs.borrow().iter().any(|j| !j.is_finished()) {
                    if Instant::now() >= deadline {
                        eprintln!("等待持久化会话结束超时");
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        })
        .detach();
    }

    pub fn matches(a: Option<&SshHost>, b: Option<&SshHost>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.host.eq_ignore_ascii_case(&b.host)
                    && a.user == b.user
                    && (if a.port == 0 { 22 } else { a.port })
                        == (if b.port == 0 { 22 } else { b.port })
            }
            _ => false,
        }
    }

    pub fn contains(&self, server: Option<&SshHost>, token: &str) -> bool {
        self.panes
            .values()
            .any(|(host, id)| id == token && Self::matches(host.as_ref(), server))
    }

    pub(super) fn track(target: &Target, cx: &mut Context<Pane>) {
        let (server, relay) = match target {
            Target::Mux { .. } => return,
            Target::Local { relay, .. } => (None, relay),
            Target::Ssh { host, jump, relay } => (Some(jump.as_ref().unwrap_or(host)), relay),
        };
        let entity = cx.entity_id();
        let index = cx.default_global::<Self>();
        match relay {
            Relay::Auto(id) | Relay::Resume(id) | Relay::Install(id) => {
                index.panes.insert(entity, (server.cloned(), id.clone()));
            }
            Relay::JoinJump(row) => {
                index
                    .panes
                    .insert(entity, (server.cloned(), row.id.clone()));
            }
            Relay::End(_) | Relay::Off => {
                index.panes.remove(&entity);
            }
        }
    }

    pub(super) fn release(entity: EntityId, pane: &mut Pane, cx: &mut App) {
        let index = cx.default_global::<Self>();
        let Some(key) = index.panes.remove(&entity) else {
            return;
        };
        if index.contains(key.0.as_ref(), &key.1) {
            return;
        }
        // Closing explicitly also drops the local resume bookmark. A killed
        // client never runs this hook. Discovery remains server-authoritative.
        if let (Some(profile), Some(id)) = (&pane.profile, &pane.id)
            && let Err(e) = crate::config::forget(profile, id)
        {
            eprintln!("清除会话记录失败 · {e}");
        }
        // GPUI coalesces global notifications when a tab owns several panes.
        // Let all windows invalidate their discovery snapshots as one batch.
        index.closed.push(key);
        let first = index.closed.len() == 1;
        let jobs = index.jobs.clone();
        if first {
            cx.defer(|cx| cx.global_mut::<Self>().closed.clear());
        }
        let job = if let Some(pty) = pane.pty.take() {
            pty.end()
        } else if let Some(id) = pane.id.clone()
            && !matches!(
                pane.exit,
                Some(ExitReason::LocalEnded | ExitReason::RemoteEnded | ExitReason::SshClosed)
            )
        {
            // A disconnected tab has no control channel. Use the original
            // route and the same validated stop as the recovery menu.
            let target = pane.target.clone();
            std::thread::spawn(move || {
                let result = match target {
                    Target::Mux { .. } => return,
                    Target::Local { .. } => transport::stop_local(&id),
                    Target::Ssh { .. } => transport::stop_remote(&target, &id),
                };
                if let Err(e) = result {
                    eprintln!("结束已断开的会话失败 · {e:#}");
                }
            })
        } else {
            return;
        };
        let mut jobs = jobs.borrow_mut();
        jobs.retain(|j| !j.is_finished());
        jobs.push(job);
    }
}

#[cfg(test)]
mod tests {
    use super::{OpenSessions, SshHost};

    #[test]
    fn same_session_requires_same_server_account() {
        let host = SshHost {
            host: "Jump".into(),
            user: "alice".into(),
            ..Default::default()
        };
        let mut alias = SshHost {
            host: "jump".into(),
            port: 22,
            ..host.clone()
        };
        assert!(OpenSessions::matches(None, None));
        assert!(!OpenSessions::matches(None, Some(&host)));
        assert!(OpenSessions::matches(Some(&host), Some(&alias)));
        alias.port = 2200;
        assert!(!OpenSessions::matches(Some(&host), Some(&alias)));
        alias.port = 22;
        alias.user = "bob".into();
        assert!(!OpenSessions::matches(Some(&host), Some(&alias)));
    }
}
