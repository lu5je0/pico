//! Shared menu state, actions and keyboard navigation.
mod actions;
mod field;
mod items;
mod profiles;
mod render;

use super::*;
use field::Field;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layer {
    None,
    Settings,
    Servers(i32),
    Sessions,
    Tabs,
    Move,
    Swap,
    Hints,
    TabMenu,
    Hosts,
    Host,
    Keys,
    Binding,
    Appearance,
    SafeArea,
    Delete(String),
    Install(String),
    End(SessionSource, String),
}

#[derive(Clone, Copy)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    fn value(self, insets: &mut config::Insets) -> &mut f32 {
        match self {
            Self::Top => &mut insets.top,
            Self::Right => &mut insets.right,
            Self::Bottom => &mut insets.bottom,
            Self::Left => &mut insets.left,
        }
    }
}

pub struct Editor {
    fields: Vec<Entity<Field>>,
    profile: Option<Profile>,
    original: String,
    clear: bool,
    busy: bool,
}

#[derive(Clone)]
enum Op {
    Go(Layer),
    Back,
    Refresh,
    Reload,
    Connect(String),
    Edit(Option<String>),
    Duplicate,
    Drop,
    Install,
    Persist,
    Jump,
    Clear,
    Save(bool),
    Binding(String),
    Apply,
    Font(f32),
    TabFont(f32),
    Padding(f32),
    Inset(Side, f32),
    ResetInsets,
    StepResize,
    Vsync,
    LocalPersistence,
    Resume(SessionSource, String),
    Stop(SessionSource, String),
    ForgetHandle(String, String),
    End,
    Tab(usize),
    Hint(String),
    Swap(View),
    Split(bool),
    Close,
}
struct Item {
    icon: &'static str,
    name: String,
    detail: String,
    op: Op,
    extra: Option<Op>,
}
impl Item {
    fn new(icon: &'static str, name: impl Into<String>, detail: impl Into<String>, op: Op) -> Self {
        Self {
            icon,
            name: name.into(),
            detail: detail.into(),
            op,
            extra: None,
        }
    }
    fn extra(mut self, op: Op) -> Self {
        self.extra = Some(op);
        self
    }
}
impl Desktop {
    pub(super) fn dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Layer::None;
        self.message.clear();
        self.editor = None;
        self.filter.clear();
        self.keys.reset();
        self.prefix = false;
        if !self.tabs.is_empty() {
            self.active().read(cx).focus_handle(cx).focus(w);
            self.sync_ime(w, cx);
        }
        cx.notify()
    }
    pub(super) fn popup(&mut self, layer: Layer, w: &mut Window, cx: &mut Context<Self>) {
        self.selected = 0;
        self.message.clear();
        self.filter.clear();
        self.keys.reset();
        self.prefix = false;
        self.overlay = layer;
        self.editor = None;
        self.focus.focus(w);
        self.sync_ime(w, cx);
        cx.notify()
    }
    fn searchable(&self) -> bool {
        matches!(
            self.overlay,
            Layer::Keys
                | Layer::Tabs
                | Layer::Hosts
                | Layer::Servers(_)
                | Layer::Hints
                | Layer::Sessions
                | Layer::Swap
                | Layer::Move
        )
    }
    pub(super) fn menu_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if k.key == "escape" {
            self.perform(Op::Back, w, cx);
            return true;
        }
        if let Some(e) = &self.editor {
            if k.key == "tab" {
                let n = e.fields.len();
                let i = e
                    .fields
                    .iter()
                    .position(|f| f.read(cx).focus_handle(cx).is_focused(w))
                    .unwrap_or(0);
                e.fields[(if k.modifiers.shift { i + n - 1 } else { i + 1 }) % n]
                    .read(cx)
                    .focus_handle(cx)
                    .focus(w);
            } else if k.key == "enter" {
                self.perform(
                    if self.overlay == Layer::Host {
                        Op::Save(false)
                    } else {
                        Op::Apply
                    },
                    w,
                    cx,
                );
            } else {
                return false;
            }
            return true;
        }
        let rows = self.menu_items(cx);
        let n = rows.len().max(1);
        if let Some(Op::Inset(side, _)) = rows.get(self.selected).map(|row| &row.op) {
            let delta = match k.key.as_str() {
                "left" | "-" => Some(-1.),
                "right" | "+" | "=" => Some(1.),
                _ => None,
            };
            if let Some(delta) = delta {
                self.perform(Op::Inset(*side, delta), w, cx);
                return true;
            }
        }
        match k.key.as_str() {
            "down" | "tab" => self.selected = (self.selected + 1) % n,
            "up" => self.selected = (self.selected + n - 1) % n,
            "enter" => {
                if let Some(r) = rows.get(self.selected) {
                    self.perform(r.op.clone(), w, cx)
                }
            }
            "backspace" => {
                self.filter.pop();
                self.selected = 0
            }
            _ => {
                if self.searchable()
                    && let Some(c) = &k.key_char
                    && !c.chars().any(char::is_control)
                {
                    self.filter += c;
                    self.selected = 0;
                }
            }
        }
        cx.notify();
        true
    }
}
