//! A separate DBusMenu connection per window keeps the exported paths and
//! action targets scoped to that window, even while another one is active.
use super::{
    Desktop,
    global_menu::{Command, MENUS},
};
use async_channel::Sender;
use futures_lite::StreamExt;
use gpui::{Context, Task, Window};
use std::collections::HashMap;
use zbus::{
    Connection, fdo,
    zvariant::{ObjectPath, Value},
};

const PATH: &str = "/io/pico/Menu";
const REGISTRAR: &str = "com.canonical.AppMenu.Registrar";
type Props = HashMap<String, Value<'static>>;
type Layout = (i32, Props, Vec<Value<'static>>);

struct Node {
    parent: i32,
    label: &'static str,
    command: Option<Command>,
}
struct Export {
    nodes: Vec<Node>,
    actions: Sender<Command>,
}
impl Export {
    fn new(actions: Sender<Command>) -> Self {
        let mut nodes = vec![Node {
            parent: -1,
            label: "",
            command: None,
        }];
        for (name, items) in MENUS {
            let parent = nodes.len() as i32;
            nodes.push(Node {
                parent: 0,
                label: name,
                command: None,
            });
            for item in *items {
                nodes.push(Node {
                    parent,
                    label: item.as_ref().map_or("", |e| e.label),
                    command: item.as_ref().map(|e| e.command),
                });
            }
        }
        Self { nodes, actions }
    }
    fn properties(&self, id: i32, names: &[String]) -> fdo::Result<Props> {
        let item = self
            .nodes
            .get(id as usize)
            .ok_or_else(|| fdo::Error::InvalidArgs("Unknown menu item".into()))?;
        let mut values = Props::new();
        let mut add = |key: &str, value: Value<'static>| {
            if names.is_empty() || names.iter().any(|name| name == key) {
                values.insert(key.into(), value);
            }
        };
        if id != 0 && item.label.is_empty() {
            add("type", "separator".into());
        } else {
            add("label", item.label.into());
            add("enabled", true.into());
            add("visible", true.into());
            if item.command.is_none() {
                add("children-display", "submenu".into());
            }
        }
        Ok(values)
    }
    fn layout(&self, id: i32, depth: i32, props: &[String]) -> fdo::Result<Layout> {
        let values = self.properties(id, props)?;
        let mut children = vec![];
        if depth != 0 {
            for (child, node) in self.nodes.iter().enumerate() {
                if node.parent == id {
                    let tree =
                        self.layout(child as i32, if depth < 0 { -1 } else { depth - 1 }, props)?;
                    children.push(Value::from(tree));
                }
            }
        }
        Ok((id, values, children))
    }
    fn fire(&self, id: i32, event: &str) -> bool {
        let Some(item) = self.nodes.get(id as usize) else {
            return false;
        };
        if event == "clicked"
            && let Some(command) = item.command
        {
            return self.actions.try_send(command).is_ok();
        }
        true
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Export {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }
    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(out_args("revision", "layout"))]
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> fdo::Result<(u32, Layout)> {
        Ok((1, self.layout(parent_id, recursion_depth, &property_names)?))
    }
    fn get_group_properties(
        &self,
        mut ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, Props)> {
        if ids.is_empty() {
            ids.extend(0..self.nodes.len() as i32);
        }
        ids.into_iter()
            .filter_map(|id| self.properties(id, &property_names).ok().map(|p| (id, p)))
            .collect()
    }
    fn get_property(&self, id: i32, name: String) -> fdo::Result<Value<'static>> {
        self.properties(id, &[])?
            .remove(&name)
            .ok_or(fdo::Error::UnknownProperty(name))
    }
    fn event(&self, id: i32, event_id: &str, _data: Value<'_>, _timestamp: u32) -> fdo::Result<()> {
        if self.fire(id, event_id) {
            Ok(())
        } else {
            Err(fdo::Error::InvalidArgs("Invalid menu event".into()))
        }
    }
    fn event_group(&self, events: Vec<(i32, String, Value<'_>, u32)>) -> Vec<i32> {
        events
            .into_iter()
            .filter_map(|(id, e, _, _)| (!self.fire(id, &e)).then_some(id))
            .collect()
    }
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }
    #[zbus(out_args("updatesNeeded", "idErrors"))]
    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (
            vec![],
            ids.into_iter()
                .filter(|i| self.nodes.get(*i as usize).is_none())
                .collect(),
        )
    }
}

async fn register_x11(conn: Connection, xid: u32) -> zbus::Result<()> {
    let bus = fdo::DBusProxy::new(&conn).await?;
    let mut changes = bus
        .receive_name_owner_changed_with_args(&[(0, REGISTRAR)])
        .await?;
    let path = ObjectPath::try_from(PATH)?;
    let body = (xid, path);
    let register = || {
        conn.call_method(
            Some(REGISTRAR),
            "/com/canonical/AppMenu/Registrar",
            Some(REGISTRAR),
            "RegisterWindow",
            &body,
        )
    };
    if bus.name_has_owner(REGISTRAR.try_into()?).await? {
        let _ = register().await;
    }
    while let Some(change) = changes.next().await {
        if change.args()?.new_owner().is_some() {
            let _ = register().await;
        }
    }
    Ok(())
}

pub(super) fn install(w: &Window, cx: &mut Context<Desktop>) -> Task<()> {
    let (tx, rx) = async_channel::bounded(32);
    let connection = cx.background_executor().spawn(async move {
        zbus::connection::Builder::session()?
            .serve_at(PATH, Export::new(tx))?
            .build()
            .await
    });
    cx.spawn_in(w, async move |weak, cx| {
        let Ok(conn) = connection.await else { return };
        let Some(service) = conn.unique_name() else {
            return;
        };
        let Ok(xid) = weak.update_in(cx, |_, w, _| w.set_app_menu(service.as_str(), PATH)) else {
            return;
        };
        let _watch = xid.map(|id| {
            cx.background_executor()
                .spawn(register_x11(conn.clone(), id))
        });
        while let Ok(action) = rx.recv().await {
            if weak
                .update_in(cx, |app, w, cx| app.global_command(&action, w, cx))
                .is_err()
            {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exported_layout_and_events_are_window_scoped() {
        let (tx, rx) = async_channel::bounded(1);
        let export = Export::new(tx);
        let (_, (_, root, children)) = export.get_layout(0, -1, vec![]).unwrap();
        assert_eq!(root["children-display"], Value::from("submenu"));
        assert_eq!(children.len(), 2);
        let (_, (_, _, shell)) = export.get_layout(3, 1, vec![]).unwrap();
        assert_eq!(shell.len(), 9);
        assert!(export.get_layout(3, 0, vec![]).unwrap().1.2.is_empty());
        assert_eq!(
            export.get_property(7, "type".into()).unwrap(),
            Value::from("separator")
        );
        assert_eq!(
            export.get_group_properties(vec![1, 7], vec!["label".into()])[0]
                .1
                .len(),
            1
        );
        assert!(export.fire(5, "opened"));
        assert!(rx.try_recv().is_err());
        assert!(export.fire(5, "clicked"));
        assert_eq!(rx.try_recv().unwrap(), Command::NewTab);
        assert!(!export.fire(-1, "clicked"));
        assert!(export.get_layout(99, 1, vec![]).is_err());
        drop(rx);
        assert!(!export.fire(5, "clicked"));
    }
}
