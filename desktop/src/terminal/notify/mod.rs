//! Desktop notifications use a process-private token, never an OSC id, as
//! their native handle. A reconnect, moved pane or closed tab cannot redirect
//! a click to another shell.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod protocol;
use super::{Notice, OscChunk, Pane};
use async_channel::Sender;
use gpui::{App, Entity, Global, WeakEntity, Window};
pub(crate) use protocol::Command;
pub(super) use protocol::Decoder;
use protocol::{Message, reply};
use std::{collections::BTreeMap, time::Instant};

enum Request {
    Show(u64, Message),
    Close(u64),
}
#[derive(Debug)]
enum Event {
    Activated(u64),
    Closed(u64),
}
struct Route {
    pane: WeakEntity<Pane>,
    generation: u64,
    id: String,
    focus: bool,
    report: bool,
    close_report: bool,
}
impl Route {
    fn belongs_to(&self, pane: &Entity<Pane>, cx: &App) -> bool {
        self.pane.entity_id() == pane.entity_id() && self.generation == pane.read(cx).generation
    }
}

struct Hub {
    requests: Sender<Request>,
    routes: BTreeMap<u64, Route>,
    serial: u64,
    started: Instant,
    count: u32,
}
impl Global for Hub {}

fn init(cx: &mut App) {
    let (requests, rx) = async_channel::bounded(64);
    let (tx, events) = async_channel::bounded(256);
    #[cfg(target_os = "linux")]
    cx.background_executor()
        .spawn(async move {
            if let Err(e) = linux::run(rx, tx).await {
                eprintln!("Pico 通知服务不可用 · {e:#}");
            }
        })
        .detach();
    #[cfg(target_os = "macos")]
    macos::install(rx, tx, cx);
    cx.set_global(Hub {
        requests,
        routes: BTreeMap::new(),
        serial: 0,
        started: Instant::now(),
        count: 0,
    });
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            let _ = cx.update(|cx| {
                let routes = &mut cx.global_mut::<Hub>().routes;
                let activation = matches!(event, Event::Activated(_));
                let route = match event {
                    Event::Activated(key) | Event::Closed(key) => routes.remove(&key),
                };
                let Some(route) = route else { return };
                let _ = route.pane.update(cx, |p, cx| {
                    if p.generation != route.generation {
                        return;
                    }
                    if activation && route.focus {
                        cx.emit(Notice::Activate);
                    }
                    if p.previewing() {
                        return;
                    }
                    if activation && route.report {
                        p.raw(reply(&route.id, "", "").as_bytes());
                    }
                    if route.close_report {
                        p.raw(reply(&route.id, ":p=close", "").as_bytes());
                    }
                });
            });
        }
    })
    .detach();
}

pub(crate) fn dispatch(
    cmd: &Command,
    pane: &Entity<Pane>,
    selected_tab: bool,
    w: &Window,
    cx: &mut App,
) {
    let p = pane.read(cx);
    let visible = selected_tab && w.is_window_active();
    let focused = visible && p.focus.is_focused(w);
    let generation = p.generation;
    let id = match cmd {
        Command::Query(_) => unreachable!("answered synchronously"),
        Command::Alive(id) => {
            let ids = cx
                .try_global::<Hub>()
                .into_iter()
                .flat_map(|hub| hub.routes.values())
                .filter(|r| !r.id.is_empty() && r.belongs_to(pane, cx))
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
                .join(",");
            if !p.previewing() {
                p.raw(reply(id, ":p=alive", &ids).as_bytes());
            }
            return;
        }
        Command::Close(id) => id,
        Command::Show(msg) => {
            if !msg.allowed(focused, visible) {
                return;
            }
            &msg.id
        }
    };
    let key = cx.try_global::<Hub>().and_then(|hub| {
        hub.routes
            .iter()
            .find(|(_, r)| !id.is_empty() && r.id == *id && r.belongs_to(pane, cx))
            .map(|(&key, _)| key)
    });
    let Command::Show(msg) = cmd else {
        if let Some(key) = key {
            let _ = cx.global::<Hub>().requests.try_send(Request::Close(key));
        }
        return;
    };
    if cx
        .try_global::<Hub>()
        .is_none_or(|h| h.requests.is_closed())
    {
        init(cx);
    }
    let hub = cx.global_mut::<Hub>();
    if hub.started.elapsed().as_secs() >= 1 {
        hub.started = Instant::now();
        hub.count = 0;
    }
    if hub.count >= 12 {
        return;
    }
    hub.count += 1;
    let key = key.unwrap_or_else(|| {
        hub.serial += 1;
        hub.serial
    });
    if hub
        .requests
        .try_send(Request::Show(key, msg.clone()))
        .is_err()
    {
        return;
    }
    hub.routes.insert(
        key,
        Route {
            pane: pane.downgrade(),
            generation,
            id: id.clone(),
            focus: !msg.no_focus,
            report: msg.report,
            close_report: msg.close_report,
        },
    );
    if hub.routes.len() > 128
        && let Some((old, _)) = hub.routes.pop_first()
    {
        let _ = hub.requests.try_send(Request::Close(old));
    }
}

impl Pane {
    pub(super) fn observe_notifications(
        &mut self,
        chunk: OscChunk<'_>,
        cx: &mut gpui::Context<Self>,
    ) {
        let pty = self.pty.as_ref();
        let preview = self.previewing();
        self.notifications.feed(chunk, |cmd| {
            if let Command::Query(id) = cmd {
                const BASE: &str = "a=focus,report:c=1:o=always,unfocused,invisible:p=title,body,close,alive:s=system,silent";
                #[cfg(target_os = "linux")]
                let features = format!("{BASE}:u=0,1,2:w=1");
                #[cfg(target_os = "macos")]
                let features = BASE;
                if !preview && let Some(link) = pty {
                    link.write(reply(&id, ":p=?", &features).as_bytes());
                }
            } else {
                cx.emit(Notice::Notification(cmd));
            }
        });
    }
}
