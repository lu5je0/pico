//! Recoverable tabs have their own list, independent of the settings menu.
mod model;
mod render;

use super::*;
use model::{Row, State};

#[derive(Default)]
pub(in crate::app) struct RecoveryMenu {
    pub(super) handles: Vec<config::Handle>,
    expanded: Option<String>,
    collapsed_hits: std::collections::HashSet<String>,
    scroll: ScrollHandle,
    pub(super) search: Option<(Entity<Field>, Subscription)>,
    from_settings: bool,
}

impl RecoveryMenu {
    fn is_open(&self, key: &str, query: &str) -> bool {
        if query.trim().is_empty() {
            self.expanded.as_deref() == Some(key)
        } else {
            !self.collapsed_hits.contains(key)
        }
    }

    fn toggle(&mut self, key: String, query: &str) {
        if query.trim().is_empty() {
            self.expanded = (!self.is_open(&key, query)).then_some(key);
        } else if !self.collapsed_hits.remove(&key) {
            self.collapsed_hits.insert(key);
        }
    }

    pub(super) fn new(from_settings: bool) -> Self {
        Self {
            from_settings,
            ..Self::default()
        }
    }
}

impl Desktop {
    pub(super) fn session_details(&self, source: &SessionSource, token: &str) -> Option<String> {
        let rows = match source {
            SessionSource::Local => &self.local_sessions.rows,
            _ => self.live.get(&source.gateway_id(&self.settings).ok()?)?,
        };
        let row = rows.iter().find(|r| r.id == token)?;
        let creator = if *source == SessionSource::Local {
            Some("桌面端".to_string())
        } else {
            row.creator()
        };
        let prefix = creator
            .map(|name| format!("{name} 发起   ·   "))
            .unwrap_or_default();
        Some(format!(
            "{prefix}{} × {}   ·   {} 在线",
            row.cols, row.rows, row.clients
        ))
    }

    fn search_sessions(&mut self, initial: String, w: &mut Window, cx: &mut Context<Self>) {
        self.recovery_menu.collapsed_hits.clear();
        self.filter = initial.clone();
        let field = cx.new(|cx| Field::inline_search(initial, "搜索主机或会话 ID", cx));
        let changes = cx.observe(&field, |s, f, cx| {
            if s.recovery_menu
                .search
                .as_ref()
                .is_none_or(|(field, _)| *field != f)
            {
                return;
            }
            let value = f.read(cx).value();
            if s.filter != value {
                s.recovery_menu.collapsed_hits.clear();
                s.filter = value;
                s.selected = 0;
                s.recovery_menu.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        field.read(cx).focus_handle(cx).focus(w);
        self.recovery_menu.search = Some((field, changes));
        self.selected = 0;
        self.recovery_menu.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn close_session_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.recovery_menu.search = None;
        self.filter.clear();
        self.selected = 0;
        self.recovery_menu.scroll.scroll_to_item(0);
        self.focus.focus(w);
        cx.notify();
    }

    pub(super) fn recovery_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let search = &self.recovery_menu.search;
        if search.as_ref().is_some_and(|(f, _)| f.read(cx).composing()) {
            return false;
        }
        let key = k.key.as_str();
        match key {
            "escape" => {
                if search.is_some() {
                    self.close_session_search(w, cx)
                } else if self.recovery_menu.from_settings {
                    self.perform(Op::Back, w, cx)
                } else {
                    self.dismiss(w, cx)
                }
                return true;
            }
            "up" | "down" | "tab" | "enter" => {}
            _ if search.is_some() => return false,
            "left" | "right" => {}
            _ => {
                if let Some(text) = &k.key_char
                    && !k.modifiers.control
                    && !k.modifiers.platform
                    && !text.chars().any(char::is_control)
                {
                    self.search_sessions(text.clone(), w, cx);
                }
                return true;
            }
        }
        let rows = self.recovery(cx);
        if rows.is_empty() {
            return true;
        }
        let n = rows.len();
        self.selected = self.selected.min(n - 1);
        self.menu_keyboard = Some(w.mouse_position());
        let row = &rows[self.selected];
        match key {
            "enter" => {
                self.perform(row.op.clone(), w, cx);
                return true;
            }
            "left" | "right" => {
                if key == "left" && row.nested() {
                    while self.selected > 0 && rows[self.selected].nested() {
                        self.selected -= 1;
                    }
                }
                if let Some(id) = rows[self.selected].group_key() {
                    self.recovery_menu.expanded = (key == "right").then_some(id);
                }
            }
            _ => {
                let reverse = key == "up" || (key == "tab" && k.modifiers.shift);
                self.selected = (self.selected + if reverse { n - 1 } else { 1 }) % n;
            }
        }
        self.recovery_menu.scroll.scroll_to_item(self.selected);
        cx.notify();
        true
    }

    // Store the distance to the nearest edge, so resizing the window does
    // not move the panel away from the button between layout passes.
    pub(in crate::app) fn recovery_anchor(&self, width: f32) -> impl IntoElement + use<> {
        let inset = self.recovery_inset.clone();
        let vertical = self.settings.tabs.vertical_tabs;
        let open = matches!(self.overlay, Layer::Sessions | Layer::End(..));
        canvas(
            move |bounds, window, _| {
                let origin = (f32::from(window.viewport_size().width) - width) / 2.;
                let distance = if vertical {
                    f32::from(bounds.left()) - origin
                } else {
                    origin + width - f32::from(bounds.right())
                };
                if inset.replace(distance) != distance && open {
                    window.refresh();
                }
            },
            |_, _, _, _| (),
        )
        .absolute()
        .inset_0()
    }

    pub(super) fn recovery_left(&self, width: f32, size: f32) -> f32 {
        let inset = self.recovery_inset.get();
        let x = if self.settings.tabs.vertical_tabs {
            inset
        } else {
            width - size - inset
        };
        x.clamp(6., (width - size - 6.).max(6.))
    }
}
