//! Shared menu state, actions and keyboard navigation.
mod actions;
mod controls;
mod field;
mod items;
mod picker;
mod profiles;
mod recovery;
mod render;
mod server;

use super::*;
pub(super) use field::Field;
pub(super) use picker::Picker;
pub(super) use recovery::RecoveryMenu;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NameTarget {
    Tab(usize),
    NewGroup { key: usize, from_move: bool },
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
    // Keep the clicked tab stable across submenus and background PTY exits.
    TabMenu(usize, Option<Point<Pixels>>),
    Grouping(usize, Option<Point<Pixels>>),
    MoveGroup(usize, Option<Point<Pixels>>),
    GroupMenu(chrome::Host, String, Point<Pixels>),
    Name(NameTarget, Option<Point<Pixels>>),
    Hosts,
    Host,
    Gateways,
    Service,
    Appearance,
    Behavior,
    SafeArea,
    Delete(String),
    Install(String),
    End(SessionSource, String),
}

impl Layer {
    fn parent(&self, vertical_tabs: bool) -> Option<Self> {
        match *self {
            Self::Name(
                NameTarget::NewGroup {
                    key,
                    from_move: true,
                },
                anchor,
            ) => Some(Self::MoveGroup(key, anchor)),
            Self::MoveGroup(key, anchor) | Self::Name(NameTarget::Tab(key), anchor) => {
                Some(Self::TabMenu(key, anchor))
            }
            Self::Grouping(key, anchor) if !vertical_tabs => Some(Self::TabMenu(key, anchor)),
            Self::Gateways | Self::Service | Self::Delete(_) => Some(Self::Host),
            Self::Install(_) => Some(Self::Service),
            Self::Sessions | Self::Hosts | Self::Appearance | Self::Behavior => {
                Some(Self::Settings)
            }
            Self::Host => Some(Self::Hosts),
            Self::End(..) => Some(Self::Sessions),
            Self::SafeArea => Some(Self::Appearance),
            _ => None,
        }
    }

    pub(super) fn tab_key(&self) -> Option<usize> {
        match self {
            Self::TabMenu(key, _)
            | Self::MoveGroup(key, _)
            | Self::Grouping(key, _)
            | Self::Name(NameTarget::Tab(key) | NameTarget::NewGroup { key, .. }, _)
            | Self::GroupServers(key) => Some(*key),
            _ => None,
        }
    }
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
    service: Option<Result<transport::ServiceInfo>>,
    checking: Option<Task<()>>,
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
    ChooseKey,
    Reveal,
    CheckService,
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
    VerticalTabs(bool),
    CustomGroups(bool),
    AssignGroup(usize, Option<String>),
    DissolveGroup(chrome::Host),
    SaveName,
    SidebarWidth(u16),
    RememberWindow,
    StepResize,
    SplitAnimation,
    Vsync,
    LocalPersistence,
    CopyOnSelect,
    Resume(SessionSource, String),
    ResumeGroup(Vec<groups::Member>),
    Stop(SessionSource, String),
    ForgetHandle(String, String),
    End,
    Tab(usize),
    Hint(String),
    Swap(View),
    Split(usize, bool),
    NewTabAfter(usize),
    HideTab(usize),
    Close(usize),
}
impl Op {
    // A stepper occupies a single keyboard stop, regardless of direction.
    fn step(&self, increase: bool) -> Option<Self> {
        let sign = if increase { 1. } else { -1. };
        Some(match *self {
            Self::Font(d) => Self::Font(sign * d.abs()),
            Self::TabFont(d) => Self::TabFont(sign * d.abs()),
            Self::Padding(d) => Self::Padding(sign * d.abs()),
            Self::Inset(side, d) => Self::Inset(side, sign * d.abs()),
            _ => return None,
        })
    }
}

struct Item {
    section: bool,
    toggle: Option<bool>,
    icon: &'static str,
    name: String,
    detail: String,
    op: Op,
    extra: Option<Op>,
}
impl Item {
    fn new(icon: &'static str, name: impl Into<String>, detail: impl Into<String>, op: Op) -> Self {
        Self {
            section: false,
            toggle: None,
            icon,
            name: name.into(),
            detail: detail.into(),
            op,
            extra: None,
        }
    }
    fn section(mut self) -> Self {
        self.section = true;
        self
    }
    fn toggle(mut self, on: bool) -> Self {
        self.toggle = Some(on);
        self
    }
    fn extra(mut self, op: Op) -> Self {
        self.extra = Some(op);
        self
    }
}
impl Desktop {
    pub(super) fn dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.recovery_menu = RecoveryMenu::default();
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
    pub(super) fn load_recovery_handles(&mut self) {
        if !matches!(self.overlay, Layer::Sessions | Layer::End(..)) {
            return;
        }
        match self.settings.handles() {
            Ok(handles) => self.recovery_menu.handles = handles,
            Err(e) => {
                self.recovery_menu.handles.clear();
                self.message = format!("{e:#}");
            }
        }
    }

    pub(super) fn popup(&mut self, layer: Layer, w: &mut Window, cx: &mut Context<Self>) {
        if layer
            .tab_key()
            .is_some_and(|key| self.tab_index(key).is_none())
        {
            return self.dismiss(w, cx);
        }
        self.selected = 0;
        self.menu_keyboard = None;
        self.message.clear();
        self.filter.clear();
        self.keys.reset();
        self.prefix = false;
        let keep_editor = matches!(
            layer,
            Layer::Host | Layer::Gateways | Layer::Service | Layer::Install(_) | Layer::Delete(_)
        );
        self.name_field = match &layer {
            Layer::Name(target, _) => {
                let (initial, placeholder) = match target {
                    NameTarget::Tab(key) => {
                        let Some(tab) = self.tabs.iter().find(|t| t.key == *key) else {
                            return self.dismiss(w, cx);
                        };
                        (tab.title(cx), "自动标题")
                    }
                    NameTarget::NewGroup { .. } => (String::new(), "分组名称"),
                    NameTarget::Group(_, name) => (name.clone(), "分组名称"),
                };
                Some(cx.new(|cx| Field::name(initial, placeholder, cx)))
            }
            _ => None,
        };
        if layer == Layer::Sessions && !matches!(self.overlay, Layer::End(..)) {
            self.recovery_menu = RecoveryMenu::new(self.overlay == Layer::Settings);
        } else if !matches!(layer, Layer::End(..) | Layer::Sessions) {
            self.recovery_menu = RecoveryMenu::default();
        }
        self.recovery_menu.search = None;
        self.overlay = layer;
        self.load_recovery_handles();
        if !keep_editor {
            self.editor = None;
        }
        self.picker = (self.overlay == Layer::NewTab).then(|| self.new_tab_picker(w, cx));
        if let Some(field) = &self.name_field {
            field.read(cx).focus_handle(cx).focus(w);
        } else if self.overlay == Layer::Host
            && let Some(e) = &self.editor
        {
            e.fields[0].read(cx).focus_handle(cx).focus(w);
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
        if self.overlay == Layer::Sessions {
            return self.recovery_key(k, w, cx);
        }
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
        if let Some(row) = rows.get(self.selected) {
            let action = match k.key.as_str() {
                "f2" if matches!(row.extra, Some(Op::Edit(_))) => row.extra.clone(),
                "left" | "right" if matches!(row.op, Op::VerticalTabs(_)) => {
                    Some(Op::VerticalTabs(k.key == "right"))
                }
                "left" | "-" => row.op.step(false),
                "right" | "+" | "=" => row.op.step(true),
                _ => None,
            };
            if let Some(action) = action {
                self.perform(action, w, cx);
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

#[cfg(test)]
mod control_tests {
    use super::{Layer, NameTarget, Op, Side};
    use gpui::{point, px};

    #[test]
    fn service_and_confirmation_return_to_the_editor() {
        assert_eq!(
            Layer::Install("h".into()).parent(false),
            Some(Layer::Service)
        );
        for layer in [Layer::Service, Layer::Gateways, Layer::Delete("h".into())] {
            assert_eq!(layer.parent(false), Some(Layer::Host));
        }
        assert_eq!(Layer::Host.parent(false), Some(Layer::Hosts));
    }

    #[test]
    fn tab_submenus_keep_the_clicked_tab_and_pointer_on_back() {
        let anchor = Some(point(px(81.), px(24.)));
        let key = 17;
        let new = Layer::Name(
            NameTarget::NewGroup {
                key,
                from_move: true,
            },
            anchor,
        );
        let groups = Layer::MoveGroup(key, anchor);
        let rename = Layer::Name(NameTarget::Tab(key), anchor);
        let grouping = Layer::Grouping(key, anchor);
        assert_eq!(new.tab_key(), Some(key));
        assert_eq!(new.parent(true), Some(groups.clone()));
        for layer in [groups, rename, grouping] {
            assert_eq!(layer.tab_key(), Some(key));
            assert_eq!(layer.parent(false), Some(Layer::TabMenu(key, anchor)));
        }
        assert_eq!(Layer::Grouping(key, None).parent(true), None);
    }

    #[test]
    fn menu_steps_match_mouse_and_keyboard_in_both_directions() {
        for sign in [-1., 1.] {
            let up = sign > 0.;
            assert!(matches!(Op::Font(0.5).step(up), Some(Op::Font(d)) if d == sign * 0.5));
            assert!(matches!(Op::TabFont(0.5).step(up), Some(Op::TabFont(d)) if d == sign * 0.5));
            assert!(matches!(Op::Padding(1.).step(up), Some(Op::Padding(d)) if d == sign));
            assert!(
                matches!(Op::Inset(Side::Right, 1.).step(up), Some(Op::Inset(Side::Right, d)) if d == sign)
            );
            assert!(Op::Close(1).step(up).is_none());
        }
    }
}
