//! Keyboard dispatch and configuration reload.
use super::extensions::Input;
use super::*;

impl Desktop {
    // Re-evaluate each window using its own screen, even at equal scale factors.
    pub(super) fn sync_layout(&self, cx: &mut Context<Self>) {
        let layout = self.settings.layout.clone();
        let tabs = self.settings.tabs;
        let origin = cx.entity_id();
        cx.defer(move |cx| {
            for handle in cx
                .windows()
                .into_iter()
                .filter_map(|h| h.downcast::<Desktop>())
            {
                let _ = handle.update(cx, |desktop, w, cx| {
                    if cx.entity_id() == origin {
                        return;
                    }
                    let delta = desktop.pt - desktop.settings.font_size;
                    desktop.settings.layout = layout.clone();
                    desktop.settings.tabs = tabs;
                    desktop.settings.select_display(w);
                    w.set_vsync(desktop.settings.vsync);
                    desktop.zoom(desktop.settings.font_size + delta, cx);
                });
            }
        });
    }

    pub(super) fn reload(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        let mut next = Settings::load()?;
        next.select_display(w);
        placement::prepare(&next, cx)?;
        self.extensions = Extensions::load(&config::directory())?;
        self.keys = next.layout.keys.clone();
        self.prefix = false;
        self.settings = next;
        self.placement.update(&self.settings, w, cx);
        w.set_vsync(self.settings.vsync);
        self.sync_layout(cx);
        self.zoom(self.settings.font_size, cx);
        Ok(())
    }
    pub(super) fn lua_error(&mut self, e: anyhow::Error, w: &mut Window, cx: &mut Context<Self>) {
        self.popup(Layer::Settings, w, cx);
        self.message = format!("Lua · {e:#}");
    }

    pub(super) fn handle_input(
        &mut self,
        input: Input<'_>,
        v: &View,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let source = input.paste_source();
        let result = match &self.extensions {
            Some(ext) => ext.input(input, v, cx),
            None if matches!(input, Input::Paste(_)) => Ok(Effect::NativePaste(source.read(cx))),
            None => return false,
        };
        let result = result.and_then(|effect| {
            if effect == Effect::Pass {
                return Ok(false);
            }
            v.update(cx, |p, cx| -> Result<()> {
                match effect {
                    Effect::Pass | Effect::Consume | Effect::NativePaste(None) => {}
                    Effect::NativePaste(Some(item)) => p.paste_item(item, source, cx),
                    Effect::Paste(text) => p.paste_text(&text, cx),
                    Effect::Send(data) => p.send(&data, cx),
                    Effect::Key(k) => {
                        p.send(&keys::encode(&k, p.app_cursor(), p.kitty_keyboard()), cx)
                    }
                    Effect::Prepare {
                        item,
                        complete,
                        image_filter,
                    } => p.prepare_paste(item, complete, image_filter, cx)?,
                    Effect::Image(mime) => p.send_paste_event(mime, source, cx)?,
                }
                Ok(())
            })?;
            Ok(true)
        });
        match result {
            Ok(handled) => handled,
            Err(e) => {
                self.lua_error(e, w, cx);
                true
            }
        }
    }

    pub(super) fn on_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.key == "escape" && self.drag.take().is_some() {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.overlay != Layer::None {
            if self.menu_key(key, w, cx) {
                cx.stop_propagation()
            }
            return;
        }
        let v = self.active();
        let had_prefix = self.prefix;
        let normalized = keys::normalized(key);
        if v.read(cx).copying() {
            cx.stop_propagation();
            v.update(cx, |p, cx| p.copy_key(&normalized, &self.keys, cx));
            return;
        }
        if !had_prefix && self.handle_input(Input::Key(&normalized), &v, w, cx) {
            cx.stop_propagation();
            return;
        }
        let command = self.keys.press_normalized(normalized);
        self.prefix = false;
        if command.is_none()
            && v.read(cx).ime_enabled()
            && key.modifiers.is_subset_of(&Modifiers::shift())
            && key
                .key_char
                .as_ref()
                .is_some_and(|s| !s.is_empty() && !s.chars().any(char::is_control))
        {
            return; // GPUI delivers committed text through EntityInputHandler, including IME input.
        }
        cx.stop_propagation();
        let action = command.unwrap_or_else(|| {
            let pane = v.read(cx);
            Action::Send(keys::encode(
                key,
                pane.app_cursor(),
                key.modifiers.platform && pane.kitty_keyboard(),
            ))
        });
        let n = self.tabs.len();
        match action {
            Action::Prefix => self.prefix = true,
            Action::CopyMode => v.update(cx, |p, cx| p.enter_copy(cx)),
            Action::NewTab => self.local(v.read(cx).cwd(), None, w, cx),
            Action::NewTabPicker => self.popup(Layer::NewTab, w, cx),
            Action::NewWindow => open(First::Local(v.read(cx).cwd()), Some(w), cx),
            Action::ClosePane => self.remove(&v, w, cx),
            Action::NextTab => self.switch((self.tab + 1) % n, w, cx),
            Action::PreviousTab => self.switch((self.tab + n - 1) % n, w, cx),
            Action::GotoTab(i) => self.switch(
                if i < 0 {
                    n - 1
                } else {
                    (i - 1).max(0) as usize
                },
                w,
                cx,
            ),
            Action::NextPane => {
                self.tabs[self.tab].active = self.tabs[self.tab].next();
                self.dismiss(w, cx)
            }
            Action::MovePane => {
                let other = self.tabs[self.tab].next();
                self.tabs[self.tab].root.swap(&v, &other);
            }
            Action::ResetSizes => self.tabs[self.tab].root.equalize(),
            Action::SplitVertical => self.split(true, w, cx),
            Action::SplitHorizontal => self.split(false, w, cx),
            Action::DetachPane => {
                if self.tabs[self.tab].root.leaves().len() > 1 {
                    self.tabs[self.tab].remove(&v);
                    self.add_tab(v, w, cx)
                }
            }
            Action::DetachWindow => {
                if n > 1 || self.tabs[self.tab].root.leaves().len() > 1 {
                    match create_window(
                        First::Pane(v.clone()),
                        Some(w),
                        opening_display(Some(w), cx),
                        cx,
                    ) {
                        Ok(_) => self.remove_at(self.tab, &v, w, cx),
                        Err(e) => {
                            self.popup(Layer::Settings, w, cx);
                            self.message = format!("无法分离窗口 · {e:#}");
                        }
                    }
                }
            }
            Action::MoveToTab => self.popup(Layer::Move, w, cx),
            Action::SwapPane => self.popup(Layer::Swap, w, cx),
            Action::TabPicker => self.popup(Layer::Tabs, w, cx),
            Action::Hints => {
                self.hints = v
                    .update(cx, |p, _| p.visible())
                    .split_whitespace()
                    .map(|s| s.trim_matches(['"', '\'', ',', ';', ':', '(', ')']))
                    .filter(|s| s.contains('/') || s.contains('.'))
                    .map(str::to_owned)
                    .take(99)
                    .collect();
                self.popup(Layer::Hints, w, cx);
            }
            Action::Settings => self.popup(Layer::Settings, w, cx),
            Action::Reload => {
                if let Err(e) = self.reload(w, cx) {
                    self.popup(Layer::Settings, w, cx);
                    self.message = format!("{e:#}")
                }
            }
            Action::Copy => v.update(cx, |p, cx| p.copy(cx)),
            Action::Paste => {
                self.handle_input(Input::Paste(terminal::PasteSource::System), &v, w, cx);
            }
            Action::FontIncrease => self.zoom(self.pt + 1., cx),
            Action::FontDecrease => self.zoom(self.pt - 1., cx),
            Action::FontReset => self.zoom(self.settings.font_size, cx),
            Action::EnableIme => {
                v.update(cx, |p, cx| p.enable_ime(cx));
                w.blur();
                v.read(cx).focus_handle(cx).focus(w);
            }
            Action::Send(data) => {
                if v.read(cx).exit.is_some() && key.key == "enter" {
                    if let Err(e) = self.restart_pane(&v, cx) {
                        self.popup(Layer::Sessions, w, cx);
                        self.message = e.to_string();
                    }
                } else {
                    v.update(cx, |p, cx| p.send(&data, cx));
                    if !had_prefix {
                        return;
                    }
                }
            }
        }
        cx.notify()
    }
}
