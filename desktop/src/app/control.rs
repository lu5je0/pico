//! Window operations are scoped to the tab of the requesting local PTY.
use super::*;
use crate::transport::control::{Action, Launch, Request};
use serde_json::json;

impl Desktop {
    pub(super) fn control(
        &mut self,
        request: &Request,
        source: &View,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reply = &request.response;
        if !source.read(cx).is_local() {
            return reply.error("仅支持本机终端");
        }
        let tab = &self.tabs[index];
        match &request.action {
            Action::SshSession(link) => {
                source.update(cx, |pane, _| pane.register_ssh(link.clone(), reply.clone()));
                reply.reply(&json!({"ok": true}));
            }
            Action::List => {
                let panes = tab
                    .root
                    .leaves()
                    .into_iter()
                    .map(|v| {
                        let pane = v.read(cx);
                        json!({
                            "id": v.entity_id().as_u64(),
                            "caller": &v == source,
                            "active": v == tab.active,
                            "local": pane.is_local(),
                            "persistent": pane.session_id().is_some()
                        })
                    })
                    .collect::<Vec<_>>();
                reply.reply(&json!(panes));
            }
            Action::Focus(id) | Action::Close(id) => {
                let Some(view) = tab
                    .root
                    .leaves()
                    .into_iter()
                    .find(|v| v.entity_id().as_u64() == *id)
                else {
                    return reply.error("当前标签内找不到指定窗格");
                };
                reply.reply(&json!({"ok":true}));
                if matches!(&request.action, Action::Focus(_)) {
                    self.tabs[index].active = view;
                    self.switch(index, w, cx);
                } else {
                    self.remove(&view, w, cx);
                }
            }
            Action::Open(open) => {
                let launch = (!open.argv.is_empty()).then(|| {
                    Box::new(Launch {
                        argv: open.argv.clone(),
                        response: reply.clone(),
                        wait: open.wait,
                    })
                });
                let relay = if launch.is_none() && self.settings.local_persistence {
                    Relay::Auto(transport::session_id())
                } else {
                    Relay::Off
                };
                let inherited = if open.inherit_ssh {
                    match self.ssh_split_view(source, w, cx) {
                        Ok(view) => view,
                        Err(e) => return reply.error(&e.to_string()),
                    }
                } else {
                    None
                };
                let view = inherited.unwrap_or_else(|| {
                    self.create_local(Some(open.cwd.clone()), relay, launch, w, cx)
                });
                let id = view.entity_id().as_u64();
                if let Some(split) = open.split {
                    self.tabs[index].root.split_at(
                        source,
                        &view,
                        split.vertical,
                        split.before,
                        split.size,
                    );
                    if self.settings.split_animation && (index == self.tab || !open.keep_focus) {
                        self.split_motion = chrome::SplitMotion::open(&self.tabs[index], &view);
                    }
                    if !open.keep_focus {
                        self.tabs[index].active = view;
                        self.switch(index, w, cx)
                    }
                } else {
                    self.add_tab(view, w, cx);
                }
                // A program can fail to spawn. Its PTY acknowledges only after exec.
                if open.argv.is_empty() {
                    reply.reply(&json!({"id": id}));
                }
                cx.notify();
            }
        }
    }
}
