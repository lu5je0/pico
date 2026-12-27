use crate::terminal::Pane;
use gpui::Entity;
pub type View = Entity<Pane>;

#[derive(Clone)]
pub enum Node {
    Leaf(View),
    Split {
        vertical: bool,
        fraction: f32,
        left: Box<Node>,
        right: Box<Node>,
    },
}
impl Node {
    pub fn leaves(&self) -> Vec<View> {
        match self {
            Self::Leaf(v) => vec![v.clone()],
            Self::Split { left, right, .. } => {
                let mut list = left.leaves();
                list.extend(right.leaves());
                list
            }
        }
    }
    pub fn split(&mut self, at: &View, other: &View, vertical: bool) {
        match self {
            Self::Leaf(v) if v == at => {
                *self = Self::Split {
                    vertical,
                    fraction: 0.5,
                    left: Box::new(Self::Leaf(v.clone())),
                    right: Box::new(Self::Leaf(other.clone())),
                }
            }
            Self::Leaf(_) => {}
            Self::Split { left, right, .. } => {
                left.split(at, other, vertical);
                right.split(at, other, vertical)
            }
        }
    }
    pub fn swap(&mut self, a: &View, b: &View) {
        match self {
            Self::Leaf(v) if v == a => *v = b.clone(),
            Self::Leaf(v) if v == b => *v = a.clone(),
            Self::Leaf(_) => {}
            Self::Split { left, right, .. } => {
                left.swap(a, b);
                right.swap(a, b)
            }
        }
    }
    pub fn remove(&mut self, at: &View) -> bool {
        match self {
            Self::Leaf(v) => v == at,
            Self::Split { left, right, .. } => {
                if left.remove(at) {
                    *self = (**right).clone()
                } else if right.remove(at) {
                    *self = (**left).clone()
                }
                false
            }
        }
    }
    pub fn equalize(&mut self) {
        if let Self::Split {
            left,
            right,
            fraction,
            vertical,
        } = self
        {
            left.equalize();
            right.equalize();
            let n = left.units(*vertical);
            *fraction = n / (n + right.units(*vertical));
        }
    }
    fn units(&self, axis: bool) -> f32 {
        match self {
            Self::Leaf(_) => 1.,
            Self::Split {
                left,
                right,
                vertical,
                ..
            } if *vertical == axis => left.units(axis) + right.units(axis),
            Self::Split { left, right, .. } => left.units(axis).max(right.units(axis)),
        }
    }
    pub fn set_ratio(&mut self, path: &[bool], value: f32) {
        if let Self::Split {
            fraction,
            left,
            right,
            ..
        } = self
        {
            if path.is_empty() {
                *fraction = value.clamp(0.10, 0.90)
            } else if path[0] {
                right.set_ratio(&path[1..], value)
            } else {
                left.set_ratio(&path[1..], value)
            }
        }
    }
}

#[derive(Clone)]
pub struct Tab {
    pub key: usize,
    pub root: Node,
    pub active: View,
}
impl Tab {
    pub fn new(pane: View) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self {
            key: NEXT.fetch_add(1, Ordering::Relaxed),
            root: Node::Leaf(pane.clone()),
            active: pane,
        }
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
