//! Application state and window lifetime. The workspace owns its pane
//! subscriptions, while session discovery and menus operate on that state.
mod chrome;
mod commands;
mod control;
mod extensions;
use extensions::{Effect, Extensions};
#[cfg(target_os = "linux")]
mod dbus_menu;
#[cfg(target_os = "linux")]
mod fcitx;
mod global_menu;
mod groups;
mod icons;
mod layout;
#[cfg(target_os = "macos")]
pub(crate) mod mac;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod mac_ime;
mod menus;
mod motion;
mod placement;
mod sessions;
mod sizing;
mod tab_drop;
mod workspace;

use crate::{
    config::{self, Profile, Settings},
    keys::{self, Action, KeyMap},
    terminal::{self, Notice, Pane},
    transport::{self, Relay, RemoteSession, Target},
};
use anyhow::Result;
use chrome::Drag;
use gpui::{prelude::*, *};
pub(crate) use icons::{Icons, icon};
use layout::{Node, Tab, View};
use menus::{Editor, Layer};
use sessions::{LocalSessions, SessionSource, first_hop};
use std::{collections::HashMap, path::PathBuf};

struct Desktop {
    tabs: Vec<Tab>,
    tab: usize,
    subscriptions: HashMap<EntityId, Subscription>,
    settings: Settings,
    placement: placement::Placement,
    keys: KeyMap,
    extensions: Option<Extensions>,
    pt: f32,
    overlay: Layer,
    recovery_menu: menus::RecoveryMenu,
    recovery_inset: std::rc::Rc<std::cell::Cell<f32>>,
    window_ime: Option<bool>,
    ime_switch: Option<Task<()>>,
    #[cfg(target_os = "linux")]
    _menu: Task<()>,
    window_title: Option<String>,
    focus: FocusHandle,
    editor: Option<Editor>,
    name_field: Option<Entity<menus::Field>>,
    picker: Option<menus::Picker>,
    message: String,
    selected: usize,
    menu_keyboard: Option<Point<Pixels>>,
    prefix: bool,
    filter: String,
    hints: Vec<String>,
    drag: Option<Drag>,
    local_sessions: LocalSessions,
    remote_stopping: Option<(String, String)>,
    session_revision: u64,
    live: HashMap<String, Vec<RemoteSession>>,
    errors: HashMap<String, String>,
    querying: usize,
    tab_start: usize,
    sidebar: chrome::Sidebar,
    rail: tab_drop::Rail,
    resize_task: Option<Task<()>>,
    resize_grid: Option<(sizing::Steps, f32)>,
    motion: motion::Motion,
    split_motion: Option<chrome::SplitMotion>,
}
pub(crate) enum First {
    Local(Option<PathBuf>),
    Ssh(String),
    Pane(View),
    Detached(Vec<Tab>, usize, f32),
}
// The originating window owns keyboard and menu commands. An external
// launch has no originating window and uses the pointer's screen on macOS.
fn opening_display(_source: Option<&Window>, _cx: &App) -> Option<DisplayId> {
    #[cfg(target_os = "macos")]
    {
        match _source {
            Some(w) => w.display(_cx).map(|d| d.id()),
            None => mac::pointer_display(None, _cx),
        }
    }
    #[cfg(not(target_os = "macos"))]
    None
}
pub(crate) fn open(first: First, source: Option<&Window>, cx: &mut App) {
    if let Err(err) = create_window(first, source, opening_display(source, cx), cx) {
        eprintln!("无法打开 pico 窗口 · {err:#}");
        if cx.windows().is_empty() {
            std::process::exit(1)
        }
    }
}
fn create_window(
    first: First,
    source: Option<&Window>,
    display_id: Option<DisplayId>,
    cx: &mut App,
) -> Result<WindowHandle<Desktop>> {
    let settings = Settings::load()?;
    let (bounds, placement) = placement::Placement::new(source, display_id, &settings, cx)?;
    let options = WindowOptions {
        display_id,
        titlebar: cfg!(target_os = "macos").then(|| TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(480.), px(360.))),
        window_decorations: Some(WindowDecorations::Client),
        window_background: if cfg!(target_os = "macos") {
            WindowBackgroundAppearance::Opaque
        } else {
            WindowBackgroundAppearance::Transparent
        },
        app_id: Some("io.pico.desktop".into()),
        ..Default::default()
    };
    cx.open_window(options, move |w, cx| {
        cx.new(|cx| Desktop::new(first, settings, placement, w, cx))
    })
}

impl Desktop {
    fn new(
        first: First,
        mut settings: Settings,
        placement: placement::Placement,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut message = String::new();
        settings.select_display(w);
        w.set_vsync(settings.vsync);
        let extensions = Extensions::load(&config::directory()).unwrap_or_else(|e| {
            message = format!("{e:#}");
            None
        });
        let mut s = Self {
            tabs: vec![],
            tab: 0,
            subscriptions: HashMap::new(),
            pt: settings.font_size,
            keys: settings.layout.keys.clone(),
            settings,
            placement,
            extensions,
            overlay: Layer::None,
            recovery_menu: Default::default(),
            recovery_inset: Default::default(),
            window_ime: None,
            ime_switch: None,
            #[cfg(target_os = "linux")]
            _menu: dbus_menu::install(w, cx),
            window_title: None,
            focus: cx.focus_handle(),
            editor: None,
            name_field: None,
            picker: None,
            message: String::new(),
            selected: 0,
            menu_keyboard: None,
            prefix: false,
            filter: String::new(),
            hints: Vec::new(),
            drag: None,
            local_sessions: LocalSessions::default(),
            remote_stopping: None,
            session_revision: 0,
            live: HashMap::new(),
            errors: HashMap::new(),
            querying: 0,
            tab_start: 0,
            sidebar: Default::default(),
            rail: Default::default(),
            resize_task: None,
            resize_grid: None,
            motion: motion::Motion::default(),
            split_motion: None,
        };
        cx.observe_global::<terminal::OpenSessions>(Self::sessions_changed)
            .detach();
        match first {
            First::Detached(tabs, active, delta) => {
                s.pt = (s.pt + delta).clamp(6., 40.);
                s.receive_tabs(tabs, active, 0, w, cx);
            }
            First::Pane(p) => {
                s.watch(&p, w, cx);
                s.add_tab(p, w, cx);
                s.zoom(s.pt, cx);
            }
            First::Local(cwd) => s.local(cwd, None, w, cx),
            First::Ssh(name) => {
                if let Some(p) = s
                    .settings
                    .servers
                    .iter()
                    .find(|p| p.name == name || p.id == name)
                    .cloned()
                {
                    s.connect(&p, None, w, cx)
                } else {
                    s.local(None, None, w, cx);
                    message = format!("未找到服务器 {name}");
                }
            }
        }
        if !message.is_empty() {
            s.popup(Layer::Settings, w, cx);
            s.message = message
        }
        s.refresh_sessions(cx);
        s.placement.update(&s.settings, w, cx);
        cx.on_release(|s, cx| {
            if s.settings.remember_window {
                placement::save(cx);
            }
        })
        .detach();
        // A stationary terminal might not emit output for hours. Invalidate
        // its visible panes on compositor configure, including scale changes.
        let mut last = (
            w.viewport_size(),
            w.scale_factor(),
            w.is_maximized(),
            w.is_fullscreen(),
        );
        cx.observe_window_bounds(w, move |s, w, cx| {
            let bounds = (
                w.viewport_size(),
                w.scale_factor(),
                w.is_maximized(),
                w.is_fullscreen(),
            );
            let zoom_delta = s.pt - s.settings.font_size;
            let moved = s.settings.select_display(w);
            if moved {
                w.set_vsync(s.settings.vsync);
                s.zoom(s.settings.font_size + zoom_delta, cx);
            }
            s.placement.update(&s.settings, w, cx);
            if bounds == last && !moved {
                return;
            }
            let changed = last.0 != bounds.0
                && last.1 == bounds.1
                && last.2 == bounds.2
                && last.3 == bounds.3;
            last = bounds;
            if changed || moved {
                s.schedule_resize(w, cx);
            }
            if let Some(tab) = s.tabs.get(s.tab) {
                for view in tab.root.leaves() {
                    view.update(cx, |p, cx| p.invalidate_grid(cx));
                }
            }
            cx.notify();
            w.refresh();
            // Repaint once after the compositor has committed the new surface.
            w.on_next_frame(|w, _| w.refresh());
        })
        .detach();
        cx.observe_window_activation(w, |s, w, cx| {
            if w.is_window_active() {
                s.placement.update(&s.settings, w, cx);
            } else {
                s.ime_switch = None;
                s.keys.reset();
                s.prefix = false;
                s.drag = None;
            }
            cx.notify();
        })
        .detach();
        s
    }
}
