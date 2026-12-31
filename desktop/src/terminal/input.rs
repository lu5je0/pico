//! Keyboard, clipboard and IME input. Preedit text never enters the PTY.
use super::*;
use std::ops::Range;

impl Pane {
    pub fn send(&mut self, data: &[u8], cx: &mut Context<Self>) {
        if self.copying() || data.is_empty() {
            return;
        }
        if self.generation == 0 {
            if self.early_keys.len() + data.len() <= 65536 {
                self.early_keys.extend_from_slice(data)
            }
            return;
        }
        let scrolled = self.vt.bottom();
        if scrolled {
            self.frame = None;
        }
        let selected = self.selection.take().is_some();
        self.echo.arm(Instant::now());
        self.raw(data);
        if self.grouped {
            cx.emit(Notice::GroupInput);
        }
        if scrolled || selected {
            cx.notify()
        }
    }
    pub fn paste_item(&mut self, item: ClipboardItem, cx: &mut Context<Self>) {
        if self.vt.mode(5522) {
            if let Some(entry) = item.entries().first() {
                if let Err(e) = self.send_paste_event(clipboard::mime(entry), cx) {
                    eprintln!("{e}");
                }
            }
        } else if let Some(text) = item.text() {
            self.paste_text(&text, cx)
        }
    }
    pub fn send_paste_event(&mut self, mime: &str, cx: &mut Context<Self>) -> anyhow::Result<()> {
        anyhow::ensure!(self.paste_events(), "当前程序未开启 OSC 5522 粘贴事件");
        let event = self.vt.paste_event(mime);
        anyhow::ensure!(!event.is_empty(), "无法生成 OSC 5522 粘贴事件");
        self.send(&event, cx);
        Ok(())
    }
    pub fn bracketed_paste(&self) -> bool {
        self.vt.mode(2004)
    }
    pub fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.replace('\x1b', "").replace("\r\n", "\n");
        let text = if self.bracketed_paste() {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text.replace('\n', "\r")
        };
        self.send(text.as_bytes(), cx)
    }
    pub fn visible(&mut self) -> String {
        let f = self.frame.get_or_insert_with(|| self.vt.frame());
        selected(f, 0, f.cells.len().saturating_sub(1))
    }
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some((a, b)) = self.selection {
            let f = self.frame.get_or_insert_with(|| self.vt.frame());
            let text = selected(f, a.min(b), a.max(b));
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
        }
    }
}
fn selected(f: &Frame, a: usize, b: usize) -> String {
    let cols = f.cols as usize;
    let mut out = String::new();
    for i in a..=b.min(f.cells.len().saturating_sub(1)) {
        let c = &f.cells[i];
        if c.flags & 16 == 0 {
            if c.text.is_empty() {
                out.push(' ')
            } else {
                out.push_str(&c.text)
            }
        }
        if (i + 1) % cols == 0 || i == b {
            out.truncate(out.trim_end_matches(' ').len());
            if i != b {
                out.push('\n')
            }
        }
    }
    out
}
impl EntityInputHandler for Pane {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units = self.preedit.encode_utf16().collect::<Vec<_>>();
        let slice = units.get(r.clone())?;
        *actual = Some(r);
        String::from_utf16(slice).ok()
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let n = self.preedit.encode_utf16().count();
        Some(UTF16Selection {
            range: n..n,
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.preedit.is_empty()).then(|| 0..self.preedit.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit.clear();
        cx.notify()
    }
    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        s: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !s.is_empty() {
            self.pointer_on_input(cx);
        }
        if !self.preedit.is_empty() {
            self.preedit.clear();
            cx.notify();
        }
        self.send(s.as_bytes(), cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        s: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.copying() {
            return;
        }
        self.preedit = s.replace(['\r', '\n'], "");
        if !self.preedit.is_empty() {
            self.pointer_on_input(cx);
        }
        cx.notify()
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        w: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(candidate_bounds(
            self.ime,
            w.scale_factor(),
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
        ))
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(0)
    }
}

// Match Kitty's Wayland cursor rectangle: leave a quarter of a physical
// row between preedit and candidates, without moving the painted text.
fn candidate_bounds(mut caret: Bounds<Pixels>, scale: f32, wayland: bool) -> Bounds<Pixels> {
    if wayland && scale > 0. {
        let gap = (f32::from(caret.size.height) * scale * 0.25).floor() / scale;
        caret.origin.y += px(gap);
    }
    caret
}

#[cfg(test)]
mod tests {
    use super::candidate_bounds;
    use gpui::{Bounds, point, px, size};

    #[test]
    fn candidate_spacing_uses_whole_physical_pixels_only_on_wayland() {
        let caret = Bounds::new(point(px(37.), px(10.)), size(px(9.), px(22.)));
        for (scale, gap) in [(1., 5.), (1.25, 4.8), (2., 5.5)] {
            let report = candidate_bounds(caret, scale, true);
            assert!((f32::from(report.origin.y) - 10. - gap).abs() < 0.001);
            assert_eq!(report.origin.x, caret.origin.x);
            assert_eq!(report.size, caret.size);
            assert_eq!(candidate_bounds(caret, scale, false), caret);
        }
        assert_eq!(caret.origin.y, px(10.));
    }
}
