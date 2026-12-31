//! Combine the local and SSH listings before ordering recoverable tabs.
use super::*;
use crate::app::menus::items::{gateway_sessions, matches_route};
use pico_core::splits::{Candidate, groups as split_groups};
use std::cmp::Reverse;

impl Desktop {
    pub(in crate::app::menus) fn recovery(&self, cx: &App) -> Vec<Row> {
        let mut items = Vec::new();
        let open = cx.global::<terminal::OpenSessions>();
        for row in &self.local_sessions.rows {
            if open.contains(None, &row.id) {
                continue;
            }
            items.push(Leaf::new(
                SessionSource::Local,
                "本地终端".into(),
                String::new(),
                "local".into(),
                &row.id,
                Some(row),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for p in &self.settings.servers {
            if !p.persistent {
                continue;
            }
            let key = first_hop(p);
            let mut add = |id: &str, row: Option<&RemoteSession>| {
                if !open.contains(Some(&self.settings.via(p).unwrap_or(p).address), id)
                    && seen.insert((key.clone(), id.to_owned()))
                {
                    items.push(Leaf::new(
                        SessionSource::Ssh(p.id.clone()),
                        p.name.clone(),
                        self.settings
                            .via(p)
                            .map_or_else(|| "直连".into(), |via| format!("经 {}", via.name)),
                        format!("ssh:{key}"),
                        id,
                        row,
                    ));
                }
            };
            if let Some(rows) = self.live.get(&key) {
                for row in rows.iter().filter(|r| matches_route(p, r)) {
                    add(&row.id, Some(row))
                }
            } else if self.overlay == Layer::Sessions {
                for h in self
                    .recovery_menu
                    .handles
                    .iter()
                    .filter(|h| h.profile == p.id)
                {
                    add(&h.id, None)
                }
            }
        }
        for (gateway, row) in gateway_sessions(&self.settings, &self.live, open) {
            if seen.insert((gateway.id.clone(), row.id.clone())) {
                let session = sessions::GatewaySession::new(gateway, row);
                let name = session.label();
                items.push(Leaf::new(
                    SessionSource::Jump(session.into()),
                    name,
                    format!("经 {}", gateway.name),
                    format!("ssh:{}", gateway.id),
                    &row.id,
                    Some(row),
                ));
            }
        }
        let query = if self.overlay == Layer::Sessions {
            self.filter.as_str()
        } else {
            ""
        };
        arrange(items, |key| self.recovery_menu.is_open(key, query), query)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum State {
    Detached,
    Online,
    Saved,
}

pub(in crate::app::menus) struct Row {
    pub(super) title: String,
    pub(super) detail: String,
    pub(super) state: State,
    pub(super) activity: u64,
    pub(super) op: Op,
    pub(super) child_focus: Option<bool>,
}

impl Row {
    pub(in crate::app::menus) fn nested(&self) -> bool {
        self.child_focus.is_some()
    }

    pub(super) fn group_key(&self) -> Option<String> {
        match &self.op {
            Op::ResumeGroup(group) => group.first().map(groups::Member::key),
            _ => None,
        }
    }
}

struct Leaf {
    row: Row,
    route: String,
    member: Option<groups::Member>,
    search: String,
}

impl Leaf {
    fn new(
        source: SessionSource,
        name: String,
        route: String,
        scope: String,
        id: &str,
        data: Option<&RemoteSession>,
    ) -> Self {
        let short = format!("{id:.8}");
        let local = source == SessionSource::Local;
        let creator = data.and_then(RemoteSession::creator).unwrap_or_default();
        let (state, detail) = match data {
            None => (State::Saved, format!("{short}   ·   {route}")),
            Some(r) if r.clients > 0 => {
                let unit = if local { "个窗口" } else { "台设备" };
                (
                    State::Online,
                    format!("{short}   ·   {} {unit}在线", r.clients),
                )
            }
            Some(r) if local => (
                State::Detached,
                format!("{short}   ·   {} × {}", r.cols, r.rows),
            ),
            Some(_) => (State::Detached, format!("{short}   ·   {route}")),
        };
        let member = data
            .and_then(|r| r.layout.clone())
            .map(|layout| groups::Member {
                source: source.clone(),
                token: id.to_owned(),
                scope,
                layout,
            });
        let search = format!("{name} {id} {route} {creator} {detail}").to_lowercase();
        Self {
            row: Row {
                title: name,
                detail,
                state,
                activity: data.map_or(0, |r| r.last_activity),
                op: Op::Resume(source, id.into()),
                child_focus: None,
            },
            member,
            route,
            search,
        }
    }
}

// Sort whole split trees, never their individual leaves. A search hit retains
// its parent and the full resume operation even when other leaves are hidden.
fn arrange(items: Vec<Leaf>, is_open: impl Fn(&str) -> bool, query: &str) -> Vec<Row> {
    let query = query.trim().to_lowercase();
    let candidates = items
        .iter()
        .enumerate()
        .map(|(i, item)| match &item.member {
            Some(m) => Candidate(
                m.scope.clone(),
                m.token.clone(),
                m.layout.group.clone(),
                m.layout.path.clone(),
                m.layout.focus,
                false,
            ),
            None => Candidate(
                String::new(),
                i.to_string(),
                String::new(),
                String::new(),
                false,
                false,
            ),
        })
        .collect::<Vec<_>>();
    let mut buckets = split_groups(&candidates);
    buckets.sort_by_cached_key(|b| {
        let rows = b.members.iter().map(|&i| &items[i].row);
        (
            rows.clone().map(|r| r.state).max(),
            Reverse(rows.map(|r| r.activity).max()),
        )
    });
    let mut slots = items.into_iter().map(Some).collect::<Vec<_>>();
    let mut out = vec![];
    for bucket in buckets {
        let mut children = bucket
            .members
            .into_iter()
            .map(|i| slots[i].take().unwrap())
            .collect::<Vec<_>>();
        if !children.iter().any(|c| c.search.contains(&query)) {
            continue;
        }
        if children.len() == 1 {
            out.push(children.pop().unwrap().row);
            continue;
        }
        // Only candidates with layout metadata can share a bucket.
        let members = children
            .iter_mut()
            .map(|c| c.member.take().unwrap())
            .collect::<Vec<_>>();
        let head = &children[0];
        let same = children
            .iter()
            .all(|c| c.row.title == head.row.title && c.route == head.route);
        let title = if same {
            head.row.title.clone()
        } else {
            format!("{} 等", head.row.title)
        };
        let mut detail = format!("{} 个分屏", members.len());
        if !head.route.is_empty() && same {
            detail.push_str(&format!("   ·   {}", head.route));
        }
        let show = is_open(&members[0].key());
        let state = children.iter().map(|c| c.row.state).max().unwrap();
        let activity = children.iter().map(|c| c.row.activity).max().unwrap();
        let mut nested = vec![];
        if show {
            for (child, member) in children.into_iter().zip(&members) {
                if !child.search.contains(&query) {
                    continue;
                }
                let mut row = child.row;
                let mut position = member.layout.label();
                if position.chars().count() == 1 {
                    position.push('侧');
                }
                row.title = if same {
                    position
                } else {
                    format!("{position} · {}", row.title)
                };
                row.detail = format!("{:.8}", member.token);
                row.child_focus = Some(member.layout.focus);
                nested.push(row);
            }
        }
        out.push(Row {
            title,
            detail,
            state,
            activity,
            op: Op::ResumeGroup(members),
            child_focus: None,
        });
        out.extend(nested);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Leaf, Op, RemoteSession, SessionSource, State, arrange};
    use pico_core::sessions::Layout;

    fn leaf(token: &str, clients: u32, activity: u64, path: &str) -> Leaf {
        let session = RemoteSession {
            id: token.repeat(32),
            pid: 23,
            clients,
            rows: 25,
            cols: 80,
            user: String::new(),
            host: String::new(),
            port: 0,
            last_activity: activity,
            origin_hex: String::new(),
            layout: (!path.is_empty()).then(|| Layout {
                group: "1".repeat(32),
                path: path.into(),
                focus: path == "R500",
            }),
        };
        Leaf::new(
            SessionSource::Local,
            "本地终端".into(),
            String::new(),
            "local".into(),
            &session.id,
            Some(&session),
        )
    }

    #[test]
    fn sort_whole_trees_by_online_state_then_latest_activity() {
        let rows = arrange(
            vec![
                leaf("a", 1, 120, ""),
                leaf("b", 0, 20, ""),
                leaf("c", 0, 200, "R500"),
                Leaf::new(
                    SessionSource::Ssh("gateway".into()),
                    "build".into(),
                    "直连".into(),
                    "ssh:gateway".into(),
                    &"d".repeat(32),
                    None,
                ),
                leaf("e", 1, 15, "L500"),
                leaf("f", 0, 61, ""),
            ],
            |_| false,
            "",
        );
        assert_eq!(
            rows.iter()
                .map(|r| (r.state, r.activity))
                .collect::<Vec<_>>(),
            [
                (State::Detached, 61),
                (State::Detached, 20),
                (State::Online, 200),
                (State::Online, 120),
                (State::Saved, 0)
            ]
        );
        assert!(matches!(rows[2].op, Op::ResumeGroup(_)));
    }

    #[test]
    fn filtering_one_child_keeps_its_parent_scope_and_full_restore_plan() {
        let items = || vec![leaf("c", 0, 2, "R500"), leaf("d", 0, 1, "L500")];
        let rows = arrange(items(), |_| true, "CCC");
        assert_eq!(rows.len(), 2);
        assert!(matches!(&rows[0].op,Op::ResumeGroup(group) if group.len()==2));
        assert_eq!(rows[1].child_focus, Some(true));
        assert!(matches!(&rows[1].op,Op::Resume(SessionSource::Local,id) if *id=="c".repeat(32)));
        let key = rows[0].group_key().unwrap();
        let all = arrange(items(), |k| k == key, "");
        assert_eq!(
            all.iter()
                .skip(1)
                .map(|r| r.title.as_str())
                .collect::<Vec<_>>(),
            ["左侧", "右侧"]
        );
        assert_eq!(arrange(items(), |k| k == "ssh:other", "").len(), 1);
        assert!(arrange(items(), |_| false, "no-match").is_empty());
    }
}
