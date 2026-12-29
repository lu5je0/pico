//! One recoverable tab per split tree. Keys are scoped to one first-hop account.
use super::*;
use anyhow::{Context as _, ensure};
use pico_core::sessions::Layout;
use transport::layouts::Snapshot;

#[derive(Clone)]
pub(super) struct Member {
    pub source: SessionSource,
    pub token: String,
    pub layout: Layout,
    pub scope: String,
    pub name: String,
    pub creator: String,
    pub online: bool,
}
impl Member {
    pub fn key(&self) -> String {
        format!("{}:{}", self.scope, self.layout.group)
    }
    pub fn order(&self) -> Vec<bool> {
        order(&self.layout.path)
    }
}
use pico_core::splits::{SplitPlan as Plan, collect, order, ratio};

// Compare the live tree to the last submitted state in place. Terminal redraws
// should not build vectors or allocate a path string for every pane.
fn unchanged(
    node: &Node,
    active: &View,
    saved: &[(String, Layout)],
    depth: usize,
    cx: &App,
) -> bool {
    match node {
        Node::Leaf(v) => matches!(saved, [(id, l)] if l.path.len()==depth &&
            l.focus==(v==active) && v.read(cx).id.as_ref()==Some(id)),
        Node::Split {
            vertical,
            fraction,
            left,
            right,
        } => {
            let (a, b) = if *vertical {
                (b'L', b'R')
            } else {
                (b'U', b'D')
            };
            let split = saved.partition_point(|(_, l)| l.path.as_bytes().get(depth) == Some(&a));
            if split == 0 || split == saved.len() {
                return false;
            }
            let path = &saved[split].1.path;
            path.as_bytes().get(depth) == Some(&b)
                && path
                    .get(depth + 1..depth + 4)
                    .and_then(|s| s.parse::<usize>().ok())
                    == Some(ratio(*fraction))
                && unchanged(left, active, &saved[..split], depth + 4, cx)
                && unchanged(right, active, &saved[split..], depth + 4, cx)
        }
    }
}
fn owner(target: &Target) -> Option<&transport::SshHost> {
    match target {
        Target::Local { .. } | Target::Mux { .. } => None,
        Target::Ssh { host, jump, .. } => Some(jump.as_ref().unwrap_or(host)),
    }
}
impl Tab {
    fn snapshot(&self, cx: &App) -> Option<Snapshot> {
        if matches!(self.root, Node::Leaf(_))
            || self
                .saved
                .as_ref()
                .is_some_and(|s| unchanged(&self.root, &self.active, &s.panes, 0, cx))
        {
            return None;
        }
        let mut parts = vec![];
        collect(&self.root, "", &mut parts);
        let first = self.active.read(cx);
        let mut panes = vec![];
        for (v, path) in parts {
            let pane = v.read(cx);
            if !terminal::OpenSessions::matches(owner(&first.target), owner(&pane.target)) {
                return None;
            }
            let layout = Layout {
                group: self.group.clone(),
                path,
                focus: v == self.active,
            };
            panes.push((pane.id.clone()?, layout));
        }
        Some(Snapshot {
            socket: first.multiplex.clone(),
            panes,
        })
    }
}

impl Desktop {
    pub(super) fn store_groups(&mut self, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            let Some(snapshot) = tab.snapshot(cx) else {
                continue;
            };
            tab.saved = Some(snapshot.clone());
            if !tab.writer.submit(snapshot) {
                continue;
            }
            let writer = tab.writer.clone();
            cx.spawn(async move |s, cx| {
                let job = cx
                    .background_executor()
                    .spawn(async move { writer.run() })
                    .await;
                if let Err(err) = job {
                    eprintln!("无法保存分屏 · {err}");
                    let _ = s.update(cx, |s, cx| {
                        s.message = format!("无法保存分屏 · {err}");
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }
    pub(super) fn resume_group(
        &mut self,
        mut group: Vec<Member>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        group.sort_by_key(Member::order);
        ensure!(
            group.len() >= 2
                && group
                    .iter()
                    .all(|m| m.key() == group[0].key() && m.layout.valid()),
            "分组已改变，请刷新"
        );
        let paths = group
            .iter()
            .map(|m| m.layout.path.as_str())
            .collect::<Vec<_>>();
        let plan = Plan::build(&paths, 0, 0)?;
        let focus = pico_core::splits::focus(group.iter().map(|m| m.layout.focus));
        let mut targets = vec![];
        for m in &group {
            let token = &m.token;
            let relay = Relay::Resume(token.clone());
            let (target, profile, label) = match &m.source {
                SessionSource::Local => {
                    self.local_sessions.check(token)?;
                    (
                        Target::Local {
                            cwd: None,
                            relay,
                            launch: None,
                        },
                        None,
                        "本机".into(),
                    )
                }
                SessionSource::Jump(s) => (s.target(&self.settings, token)?, None, s.label()),
                SessionSource::Ssh(id) => {
                    let p = self
                        .settings
                        .profile(id)
                        .filter(|p| p.persistent)
                        .context("服务器配置已改变")?;
                    (
                        self.settings.target(p, relay)?,
                        Some(id.clone()),
                        p.name.clone(),
                    )
                }
            };
            if m.source != SessionSource::Local {
                let key = m.source.gateway_id(&self.settings)?;
                ensure!(
                    !self
                        .remote_stopping
                        .as_ref()
                        .is_some_and(|(id, t)| *id == key && t == token),
                    "正在结束会话"
                );
                ensure!(
                    self.live.get(&key).is_some_and(|rows| rows
                        .iter()
                        .any(|r| &r.id == token && r.layout.as_ref() == Some(&m.layout))),
                    "会话已改变，请刷新"
                );
            }
            ensure!(
                !cx.global::<terminal::OpenSessions>()
                    .contains(owner(&target), token),
                "会话已打开，请刷新"
            );
            targets.push((target, profile, label));
        }
        let panes = targets
            .into_iter()
            .map(|(t, p, n)| self.create(t, p, n, w, cx))
            .collect::<Vec<_>>();
        let mut tab = Tab::new(panes[focus].clone());
        tab.root = plan.mount(&panes);
        // A restore by itself is a read. Only an edit to the resulting tab
        // should create a new group, especially if siblings are open elsewhere.
        let mut parts = Vec::new();
        collect(&tab.root, "", &mut parts);
        tab.saved = Some(Snapshot {
            socket: None,
            panes: parts
                .into_iter()
                .zip(group)
                .map(|((v, path), m)| {
                    (
                        m.token,
                        Layout {
                            path,
                            focus: v == tab.active,
                            group: tab.group.clone(),
                        },
                    )
                })
                .collect(),
        });
        self.tabs.push(tab);
        self.switch(self.tabs.len() - 1, w, cx);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::{Plan, order};
    use Plan::*;
    #[test]
    fn recover_tree_and_prune() {
        let mut paths = ["R410D380", "R410U380", "L410"];
        paths.sort_by_key(|p| order(p));
        assert_eq!(
            Plan::build(&paths, 0, 0).unwrap(),
            Split(
                true,
                410,
                Box::new(Leaf(0)),
                Box::new(Split(false, 380, Box::new(Leaf(1)), Box::new(Leaf(2))))
            )
        );
        assert_eq!(
            Plan::build(&paths[1..], 0, 0).unwrap(),
            Split(false, 380, Box::new(Leaf(0)), Box::new(Leaf(1)))
        );
        assert!(Plan::build(&["L400", "R500"], 0, 0).is_err());
    }
}
