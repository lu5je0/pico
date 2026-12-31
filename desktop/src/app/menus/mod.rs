//! Shared menu state, actions and keyboard navigation.
mod actions;
mod field;
mod items;
mod picker;
mod profiles;
mod render;

use super::*;
pub(super) use field::Field;
pub(super) use picker::Picker;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NameTarget {
    Tab(usize),
    NewGroup(usize),
    Group(chrome::Host, String),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Layer {
    None,
    Settings,
    Servers(i32),
    GroupServers(usize),
    NewTab,
    Sessions,
    Tabs,
    Move,
    Swap,
    Hints,
    TabMenu(Option<Point<Pixels>>),
    Grouping,
    MoveGroup(Option<Point<Pixels>>),
    GroupMenu(chrome::Host, String, Point<Pixels>),
    Name(NameTarget, Option<Point<Pixels>>),
    Hosts,
    Host,
    Gateways,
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
    profile: Profile,
    after_tab: Option<usize>,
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
    Local(Option<PathBuf>),
    Edit(Option<String>),
    Duplicate,
    Drop,
    Install,
    Persist,
    Jump,
    SetJump(Option<String>),
    Clear,
    Save(bool),
    Font(f32),
    TabFont(f32),
    Padding(f32),
    AdaptiveBackground,
    Inset(Side, f32),
    ResetInsets,
    VerticalTabs,
    CustomGroups(bool),
    AssignGroup(Option<String>),
    DissolveGroup(chrome::Host),
    SaveName,
    SidebarWidth(u16),
    StepResize,
    Vsync,
    LocalPersistence,
    Resume(SessionSource, String),
    ResumeGroup(Vec<groups::Member>),
    Expand(String),
    Stop(SessionSource, String),
    ForgetHandle(String, String),
    End,
    Tab(usize),
    Hint(String),
    Swap(View),
    Split(bool),
    NewTabAfter(usize),
    HideTab(usize),
    Close,
}
struct Item {
    icon: &'static str,
    name: String,
    detail: String,
    op: Op,
    extra: Option<Op>,
    member: Option<groups::Member>,
    nested: bool,
    action: Option<&'static str>,
}
impl Item {
    fn new(icon: &'static str, name: impl Into<String>, detail: impl Into<String>, op: Op) -> Self {
        Self {
            icon,
            name: name.into(),
            detail: detail.into(),
            op,
            extra: None,
            member: None,
            nested: false,
            action: None,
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
        self.menu_keyboard = None;
        self.picker = None;
        self.name_field = None;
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
    pub(super) fn change_sidebar(&mut self, columns: u16, w: &mut Window, cx: &mut Context<Self>) {
        self.perform(Op::SidebarWidth(columns), w, cx);
        if !self.message.is_empty() {
            let message = std::mem::take(&mut self.message);
            self.popup(Layer::Appearance, w, cx);
            self.message = message;
        }
    }
    pub(super) fn popup(&mut self, layer: Layer, w: &mut Window, cx: &mut Context<Self>) {
        self.selected = 0;
        self.menu_keyboard = None;
        self.message.clear();
        self.filter.clear();
        self.keys.reset();
        self.prefix = false;
        let keep_editor = matches!(
            (&self.overlay, &layer),
            (Layer::Host, Layer::Gateways) | (Layer::Gateways, Layer::Host)
        );
        self.name_field = match &layer {
            Layer::Name(target, _) => {
                let (initial, placeholder) = match target {
                    NameTarget::Tab(_) => (self.tabs[self.tab].title(cx), "自动标题"),
                    NameTarget::NewGroup(_) => (String::new(), "分组名称"),
                    NameTarget::Group(_, name) => (name.clone(), "分组名称"),
                };
                Some(cx.new(|cx| Field::name(initial, placeholder, cx)))
            }
            _ => None,
        };
        self.overlay = layer;
        if !keep_editor {
            self.editor = None;
        }
        self.picker = (self.overlay == Layer::NewTab).then(|| self.new_tab_picker(w, cx));
        if let Some(field) = &self.name_field {
            field.read(cx).focus_handle(cx).focus(w);
        } else if self.picker.is_none() {
            self.focus.focus(w);
        }
        self.sync_ime(w, cx);
        cx.notify()
    }
    fn searchable(&self) -> bool {
        matches!(
            self.overlay,
            Layer::Tabs
                | Layer::Gateways
                | Layer::Hosts
                | Layer::Servers(_)
                | Layer::GroupServers(_)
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
        let first = self.menu_keyboard.is_none();
        if self.picker.is_some() {
            let handled = self.picker_key(k, w, cx);
            if self.picker.is_some() {
                self.menu_keyboard = Some(w.mouse_position());
                cx.notify();
            }
            return handled;
        }
        self.menu_keyboard = Some(w.mouse_position());
        if k.key == "escape" {
            self.perform(Op::Back, w, cx);
            return true;
        }
        if let Some(f) = &self.name_field {
            if k.key == "enter" && !f.read(cx).composing() {
                self.perform(Op::SaveName, w, cx);
                return true;
            }
            return false;
        }
        if self.overlay == Layer::Host
            && let Some(e) = &self.editor
        {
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
                self.perform(Op::Save(false), w, cx);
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
            "down" | "tab" => self.selected = if first { 0 } else { (self.selected + 1) % n },
            "up" => {
                self.selected = if first {
                    n - 1
                } else {
                    (self.selected + n - 1) % n
                }
            }
            "right" | "left" if self.overlay == Layer::Sessions => {
                if let Some(Op::Expand(key)) =
                    rows.get(self.selected).and_then(|r| r.extra.as_ref())
                {
                    self.expanded_group = (k.key == "right").then(|| key.clone());
                }
            }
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
