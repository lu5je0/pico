//! Freedesktop notifications. All bus calls and signals stay off the UI thread.
use super::{Event, Request};
use async_channel::{Receiver, Sender};
use futures_lite::StreamExt;
use std::collections::HashMap;
use zbus::{Connection, Proxy, message::Message, zvariant::Value};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

fn plain(body: &str) -> String {
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

enum Input {
    Request(Request),
    Signal(Message),
}

pub(super) async fn run(requests: Receiver<Request>, events: Sender<Event>) -> zbus::Result<()> {
    let connection = Connection::session().await?;
    let proxy = Proxy::new(&connection, SERVICE, PATH, SERVICE).await?;
    let signals = proxy.receive_all_signals().await?;
    let inputs = requests.map(Input::Request).or(signals.map(Input::Signal));
    futures_lite::pin!(inputs);
    let mut handles = HashMap::<u64, u32>::new();
    while let Some(input) = inputs.next().await {
        match input {
            Input::Request(Request::Show(key, msg)) => {
                let old = handles.get(&key).copied().unwrap_or(0);
                let actions = if msg.no_focus && !msg.report {
                    vec![]
                } else {
                    vec!["default", "打开"]
                };
                let mut hints = HashMap::from([
                    ("desktop-entry", Value::from("io.pico.desktop")),
                    ("urgency", Value::from(msg.urgency.unwrap_or(1))),
                ]);
                if msg.silent {
                    hints.insert("suppress-sound", Value::from(true));
                }
                let args = (
                    "pico",
                    old,
                    "io.pico.desktop",
                    msg.title,
                    plain(&msg.body),
                    actions,
                    hints,
                    msg.timeout.unwrap_or(-1),
                );
                let result: zbus::Result<u32> = proxy.call("Notify", &args).await;
                match result {
                    Ok(id) => {
                        handles.insert(key, id);
                    }
                    Err(e) => {
                        handles.remove(&key);
                        eprintln!("Pico 发送桌面通知失败 · {e}");
                        let _ = events.send(Event::Closed(key)).await;
                    }
                }
            }
            Input::Request(Request::Close(key)) => {
                if let Some(id) = handles.remove(&key) {
                    let _: zbus::Result<()> = proxy.call("CloseNotification", &(id,)).await;
                    let _ = events.send(Event::Closed(key)).await;
                }
            }
            Input::Signal(signal) => {
                let head = signal.header();
                let Some(member) = head.member() else {
                    continue;
                };
                let (id, clicked) = match member.as_str() {
                    "ActionInvoked" => {
                        let Ok((id, action)) = signal.body().deserialize::<(u32, String)>() else {
                            continue;
                        };
                        if action != "default" {
                            continue;
                        }
                        (id, true)
                    }
                    "NotificationClosed" => {
                        let Ok((id, _)) = signal.body().deserialize::<(u32, u32)>() else {
                            continue;
                        };
                        (id, false)
                    }
                    _ => continue,
                };
                if let Some((&key, _)) = handles.iter().find(|(_, v)| **v == id) {
                    handles.remove(&key);
                    let _ = events
                        .send(if clicked {
                            Event::Activated(key)
                        } else {
                            Event::Closed(key)
                        })
                        .await;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Event, PATH, Request, SERVICE, run};
    use crate::terminal::notify::Message;
    use async_channel::Sender;
    use std::collections::HashMap;

    struct Mock(Sender<(u32, String, String)>);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Mock {
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            _app: String,
            old: u32,
            _icon: String,
            title: String,
            body: String,
            _actions: Vec<String>,
            _hints: HashMap<String, zbus::zvariant::OwnedValue>,
            _timeout: i32,
        ) -> u32 {
            self.0.send((old, title, body)).await.unwrap();
            37
        }
        fn close_notification(&self, _id: u32) {}
    }

    #[test]
    #[ignore = "Only run inside an isolated dbus-run-session with PICO_TEST_PRIVATE_BUS=1"]
    fn private_notification_bus() {
        assert_eq!(std::env::var("PICO_TEST_PRIVATE_BUS").as_deref(), Ok("1"));
        futures_lite::future::block_on(async {
            let (tx, rx) = async_channel::bounded(8);
            let server = zbus::connection::Builder::session()
                .unwrap()
                .name(SERVICE)
                .unwrap()
                .serve_at(PATH, Mock(tx))
                .unwrap()
                .build()
                .await
                .unwrap();
            let (commands, requests) = async_channel::bounded(8);
            let (events, results) = async_channel::bounded(8);
            futures_lite::future::race(
                async {
                    run(requests, events).await.unwrap();
                    panic!("unexpected shutdown")
                },
                async {
                    for old in [0, 37] {
                        let mut m = Message::default();
                        m.title = "测试".into();
                        m.body = "<b>&".into();
                        commands.send(Request::Show(5, m)).await.unwrap();
                        assert_eq!(
                            rx.recv().await.unwrap(),
                            (old, "测试".into(), "&lt;b&gt;&amp;".into())
                        );
                    }
                    server
                        .emit_signal(
                            None::<&str>,
                            PATH,
                            SERVICE,
                            "ActionInvoked",
                            &(37u32, "default"),
                        )
                        .await
                        .unwrap();
                    assert!(matches!(results.recv().await, Ok(Event::Activated(5))));
                    commands
                        .send(Request::Show(6, Message::default()))
                        .await
                        .unwrap();
                    assert_eq!(rx.recv().await.unwrap().0, 0);
                    commands.send(Request::Close(6)).await.unwrap();
                    assert!(matches!(results.recv().await, Ok(Event::Closed(6))));
                },
            )
            .await;
        });
    }
}
