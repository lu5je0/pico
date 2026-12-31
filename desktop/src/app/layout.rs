use crate::terminal::Pane;
use gpui::Entity;
pub type View = Entity<Pane>;

pub type Node = pico_core::splits::Node<View>;

#[derive(Clone)]
pub struct Tab {
    pub key: usize,
    // UI grouping is independent of the persistent split layout ID.
    pub custom_title: Option<String>,
    pub sidebar_group: Option<String>,
    pub skip_host_group: bool,
    pub group: String,
    pub saved: Option<crate::transport::layouts::Snapshot>,
    pub writer: crate::transport::layouts::Writer,
    pub root: Node,
    pub active: View,
}
impl Tab {
    pub fn new(pane: View) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self {
            custom_title: None,
            sidebar_group: None,
            skip_host_group: false,
            group: crate::transport::session_id(),
            saved: None,
            writer: Default::default(),
            key: NEXT.fetch_add(1, Ordering::Relaxed),
            root: Node::Leaf(pane.clone()),
            active: pane,
        }
    }
    pub fn title(&self, cx: &gpui::App) -> String {
        self.custom_title
            .clone()
            .unwrap_or_else(|| self.active.read(cx).title())
    }
    pub fn next(&self) -> View {
        let list = self.root.leaves();
        let idx = list.iter().position(|v| v == &self.active).unwrap_or(0);
        list[(idx + 1) % list.len()].clone()
    }
    pub fn remove(&mut self, view: &View) -> bool {
        if self.root.remove(view) {
            return true;
        }
        if self.active == *view {
            self.active = self.root.leaves().pop().unwrap()
        }
        false
    }
}
