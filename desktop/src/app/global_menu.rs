//! The native menu belongs to a window. Never route commands by tab title.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = pico, no_json)]
pub(super) enum Command {
    Settings,
    NewOSWindow,
    NewTab,
    NewWindow,
    CloseOSWindow,
    CloseTab,
    CloseWindow,
    Reset,
}

pub(super) struct Entry {
    pub command: Command,
    pub label: &'static str,
    #[cfg(target_os = "macos")]
    pub key: &'static str,
}
const fn entry(command: Command, label: &'static str, _key: &'static str) -> Option<Entry> {
    Some(Entry {
        command,
        label,
        #[cfg(target_os = "macos")]
        key: _key,
    })
}

pub(super) const MENUS: &[(&str, &[Option<Entry>])] = &[
    ("pico", &[entry(Command::Settings, "设置…", "cmd-,")]),
    (
        "Shell",
        &[
            entry(Command::NewOSWindow, "New OS Window", "cmd-shift-t"),
            entry(Command::NewTab, "New Tab", "cmd-t"),
            entry(Command::NewWindow, "New Window", "cmd-enter"),
            None,
            entry(Command::CloseOSWindow, "Close OS Window", "cmd-shift-w"),
            entry(Command::CloseTab, "Close Tab", "cmd-w"),
            entry(Command::CloseWindow, "Close Window", "cmd-shift-d"),
            None,
            entry(Command::Reset, "Reset", "cmd-alt-r"),
        ],
    ),
];

impl Desktop {
    pub(super) fn global_command(
        &mut self,
        action: &Command,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.is_empty() || self.editor.is_some() {
            return;
        }
        self.keys.reset();
        self.prefix = false;
        if self.overlay != Layer::None {
            self.dismiss(w, cx);
        }
        let pane = self.active();
        match action {
            Command::Settings => self.popup(Layer::Settings, w, cx),
            Command::NewOSWindow => open(First::Local(pane.read(cx).cwd()), Some(w), cx),
            Command::NewTab => self.local(pane.read(cx).cwd(), None, w, cx),
            Command::NewWindow => self.split(true, w, cx),
            Command::CloseOSWindow => w.remove_window(),
            Command::CloseTab => self.close_tab(self.tab, w, cx),
            Command::CloseWindow => self.remove(&pane, w, cx),
            Command::Reset => pane.update(cx, |p, cx| p.reset_screen(cx)),
        }
        cx.notify();
    }
}
