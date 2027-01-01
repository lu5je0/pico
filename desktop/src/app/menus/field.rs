//! Single-line GPUI text field. Selection and layout use UTF-8 byte offsets;
//! only the platform input methods expose UTF-16 code units.
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementInputHandler,
    EntityInputHandler, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, ShapedLine, SharedString, TextRun, UTF16Selection, Window,
    canvas, div, fill, point, prelude::*, px, rgb, size,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

const MASK: &str = "•";

fn single_line(text: &str) -> String {
    text.trim_end_matches(['\r', '\n'])
        .replace("\r\n", " ")
        .replace(['\r', '\n', '\t', '\u{2028}', '\u{2029}'], " ")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn from_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let offset = |units: usize| {
        let mut count = 0;
        for (byte, c) in text.char_indices() {
            count += c.len_utf16();
            if count > units {
                return byte;
            }
        }
        text.len()
    };
    let start = offset(range.start);
    start..offset(range.end).max(start)
}

struct Editor {
    text: String,
    anchor: usize,
    caret: usize,
    marked: Option<Range<usize>>,
}

impl Editor {
    fn new(value: &str) -> Self {
        let text = single_line(value);
        let caret = text.len();
        Self {
            text,
            anchor: caret,
            caret,
            marked: None,
        }
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    // Only mask glyphs may enter GPUI's shaped-line and glyph caches.
    fn masked_offset(&self, byte: usize) -> usize {
        self.text[..byte].graphemes(true).count() * MASK.len()
    }

    fn unmasked_offset(&self, byte: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .nth(byte / MASK.len())
            .map_or(self.text.len(), |(offset, _)| offset)
    }

    fn utf16(&self, bytes: Range<usize>) -> Range<usize> {
        let start = self.text[..bytes.start].encode_utf16().count();
        start..start + self.text[bytes].encode_utf16().count()
    }

    fn move_to(&mut self, offset: usize, extend: bool) {
        self.marked = None;
        self.caret = offset;
        if !extend {
            self.anchor = offset;
        }
    }

    fn step(&self, right: bool, word: bool) -> usize {
        let (left, tail) = self.text.split_at(self.caret);
        match (right, word) {
            (false, false) => left
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i),
            (true, false) => self.caret + tail.graphemes(true).next().map_or(0, str::len),
            (false, true) => left
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(i, _)| i),
            (true, true) => tail
                .unicode_word_indices()
                .next()
                .map_or(self.text.len(), |(i, word)| self.caret + i + word.len()),
        }
    }

    fn replace(&mut self, explicit: Option<Range<usize>>, input: &str) -> Range<usize> {
        let range = explicit
            .map(|r| from_utf16(&self.text, r))
            .or_else(|| self.marked.take())
            .unwrap_or_else(|| self.selection());
        let text = single_line(input);
        let inserted = range.start..range.start + text.len();
        self.text.replace_range(range, &text);
        self.move_to(inserted.end, false);
        inserted
    }

    fn compose(&mut self, range: Option<Range<usize>>, text: &str, selected: Option<Range<usize>>) {
        let marked = self.replace(range, text);
        if marked.is_empty() {
            return;
        }
        // The IME's selection is relative to the new composition, not the document.
        if let Some(selected) = selected {
            let offsets = from_utf16(&self.text[marked.clone()], selected);
            self.anchor = marked.start + offsets.start;
            self.caret = marked.start + offsets.end;
        }
        self.marked = Some(marked);
    }
}

pub struct Field {
    focus: FocusHandle,
    editor: Editor,
    placeholder: SharedString,
    line: ShapedLine,
    origin: Point<Pixels>,
    scroll: Pixels,
    dragging: bool,
    password: bool,
    revealed: bool,
    inline: bool,
    pub(super) trailing_button: bool,
}

impl Field {
    pub fn new(value: String, placeholder: &str, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            editor: Editor::new(&value),
            placeholder: single_line(placeholder).into(),
            line: ShapedLine::default(),
            origin: Point::default(),
            scroll: px(0.),
            dragging: false,
            password: false,
            revealed: false,
            inline: false,
            trailing_button: false,
        }
    }

    pub fn name(value: String, placeholder: &str, cx: &mut Context<Self>) -> Self {
        let mut field = Self::new(value, placeholder, cx);
        field.editor.anchor = 0;
        field
    }
    pub fn password(saved: bool, cx: &mut Context<Self>) -> Self {
        let mut field = Self::new(String::new(), if saved { "已保存" } else { "可选" }, cx);
        field.password = true;
        field
    }

    pub fn search(cx: &mut Context<Self>) -> Self {
        Self::inline_search(String::new(), "搜索主机名、地址或用户名", cx)
    }

    pub(super) fn inline_search(value: String, placeholder: &str, cx: &mut Context<Self>) -> Self {
        let mut field = Self::new(value, placeholder, cx);
        field.inline = true;
        field
    }

    pub fn composing(&self) -> bool {
        self.editor.marked.is_some()
    }

    pub(super) fn set_path(&mut self, path: &str, cx: &mut Context<Self>) {
        self.editor = Editor::new(path);
        cx.notify();
    }

    pub(super) fn reveal(&mut self, cx: &mut Context<Self>) {
        self.revealed = !self.revealed;
        cx.notify();
    }

    pub(super) fn masked(&self) -> bool {
        self.password && !self.revealed
    }

    pub(super) fn is_empty(&self) -> bool {
        self.editor.text.is_empty()
    }

    pub fn value(&self) -> String {
        self.editor.text.clone()
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let shortcut = (mods.control || mods.platform) && !mods.alt;
        let e = &mut self.editor;
        let selected = e.selection();
        if self.password
            && (matches!(key, "copy" | "cut")
                || (mods.control || mods.platform) && matches!(key, "c" | "x" | "insert")
                || mods.shift && key == "delete")
        {
            cx.stop_propagation();
            return;
        }
        match key {
            "a" if shortcut => {
                e.move_to(0, false);
                e.move_to(e.text.len(), true);
            }
            "c" | "x" if shortcut => {
                if !selected.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(e.text[selected].to_owned()));
                    if key == "x" {
                        e.replace(None, "");
                    }
                }
            }
            "v" | "paste" | "insert"
                if key == "paste"
                    || (key == "v" && shortcut)
                    || (key == "insert" && mods.shift) =>
            {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    e.replace(None, &text);
                }
            }
            "left" | "right" => {
                let right = key == "right";
                let offset = if !mods.shift && !selected.is_empty() {
                    if right { selected.end } else { selected.start }
                } else {
                    e.step(right, shortcut || mods.alt)
                };
                e.move_to(offset, mods.shift);
            }
            "home" => e.move_to(0, mods.shift),
            "end" => e.move_to(e.text.len(), mods.shift),
            "backspace" | "delete" => {
                if selected.is_empty() {
                    let offset = e.step(key == "delete", shortcut || mods.alt);
                    e.move_to(offset, true);
                }
                e.replace(None, "");
            }
            // Leave printable text to the platform IME. Enter, Escape and
            // Tab (including Shift+Tab) are handled by the enclosing form.
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn index_at(&self, x: Pixels) -> usize {
        let byte = self.line.closest_index_for_x(x - self.origin.x);
        if self.masked() {
            return self.editor.unmasked_offset(byte);
        }
        let text = &self.editor.text;
        if byte >= text.len() {
            return text.len();
        }
        text.grapheme_indices(true)
            .map(|(offset, _)| offset)
            .take_while(|&offset| offset <= byte)
            .last()
            .unwrap_or(0)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        let offset = self.index_at(event.position.x);
        let e = &mut self.editor;
        e.move_to(offset, event.modifiers.shift);
        self.dragging = event.click_count == 1;
        if event.click_count >= 3 || self.password && event.click_count == 2 {
            e.anchor = 0;
            e.caret = e.text.len();
        } else if event.click_count == 2 {
            let at = offset.min(e.text.len().saturating_sub(1));
            if let Some((start, word)) = e
                .text
                .split_word_bound_indices()
                .find(|(i, word)| *i + word.len() > at)
            {
                e.anchor = start;
                e.caret = start + word.len();
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.dragging && event.dragging() {
            let offset = self.index_at(event.position.x);
            if offset != self.editor.caret {
                self.editor.move_to(offset, true);
                cx.notify();
            }
        }
    }

    fn x_at(&self, byte: usize) -> Pixels {
        let offset = if self.masked() {
            self.editor.masked_offset(byte)
        } else {
            byte
        };
        self.line.x_for_index(offset)
    }

    fn rect(&self, range: Range<usize>) -> Bounds<Pixels> {
        let x = self.x_at(range.start);
        let width = (self.x_at(range.end) - x).max(px(1.));
        Bounds::new(
            point(self.origin.x + x, self.origin.y),
            size(width, px(20.)),
        )
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.handle_input(
            &self.focus,
            ElementInputHandler::new(bounds, cx.entity()),
            cx,
        );
        let focused = self.focus.is_focused(window);
        let empty = self.editor.text.is_empty();
        let text = if empty {
            self.placeholder.clone()
        } else if self.masked() {
            MASK.repeat(self.editor.text.graphemes(true).count()).into()
        } else {
            self.editor.text.clone().into()
        };
        let run = TextRun {
            len: text.len(),
            font: window.text_style().font(),
            color: rgb(if !empty {
                0xefe1bf
            } else if self.inline {
                0xa6aaa2
            } else {
                0x8f8b80
            })
            .into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = if self.inline { 15. } else { 14. };
        self.line = window
            .text_system()
            .shape_line(text, px(font_size), &[run], None);
        let caret = self.editor.caret;
        let x = self.x_at(caret);
        let available = (bounds.size.width - px(1.)).max(px(0.));
        self.scroll = self
            .scroll
            .min(self.line.width - available)
            .min(x)
            .max(x - available)
            .max(px(0.));
        self.origin = point(
            bounds.origin.x - self.scroll,
            bounds.origin.y + (bounds.size.height - px(20.)) / 2.,
        );
        let selection = self.editor.selection();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused && !selection.is_empty() {
                window.paint_quad(fill(self.rect(selection.clone()), rgb(0x435955)));
            }
            let mut origin = self.origin;
            if self.inline && empty && focused {
                origin.x += px(3.);
            }
            let _ = self.line.paint(origin, px(20.), window, cx);
            if focused {
                if let Some(marked) = self.editor.marked.clone() {
                    let mut underline = self.rect(marked);
                    underline.origin.y += px(19.);
                    underline.size.height = px(1.);
                    window.paint_quad(fill(underline, rgb(0x94b3a8)));
                }
                if selection.is_empty() {
                    window.paint_quad(fill(self.rect(caret..caret), rgb(0xefe1bf)));
                }
            }
        });
    }
}

impl Focusable for Field {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let border = if self.focus.is_focused(window) {
            0x94b3a8
        } else {
            0x464743
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .when(!self.inline, |d| {
                d.bg(rgb(0x222323))
                    .border_1()
                    .border_color(rgb(border))
                    .rounded(px(6.))
                    .px(px(9.))
                    .when(self.trailing_button, |d| d.pr(px(35.)))
            })
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|field, _, _, _| field.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|field, _, _, _| field.dragging = false),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        view.update(cx, |field, cx| field.paint(bounds, window, cx));
                    },
                )
                .size_full(),
            )
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = from_utf16(&self.editor.text, range);
        let units = self.editor.utf16(bytes.clone());
        *adjusted = Some(units.clone());
        if self.password {
            // Do not disclose surrounding text to the platform's IME. The
            // length must still agree with its UTF-16 selection coordinates.
            return Some(MASK.repeat(units.len()));
        }
        Some(self.editor.text[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let e = &self.editor;
        Some(UTF16Selection {
            range: e.utf16(e.selection()),
            reversed: e.caret < e.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.editor.marked.clone().map(|r| self.editor.utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.editor.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.replace(range, text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.compose(range, text, selected);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.rect(from_utf16(&self.editor.text, range)))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let byte = self.index_at(position.x);
        Some(self.editor.utf16(0..byte).end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masked_offsets_follow_whole_graphemes() {
        let e = Editor::new("a\u{301}👩‍💻中");
        for (index, byte) in [0, "a\u{301}".len(), "a\u{301}👩‍💻".len(), e.text.len()]
            .into_iter()
            .enumerate()
        {
            assert_eq!(e.masked_offset(byte), index * MASK.len());
            assert_eq!(e.unmasked_offset(index * MASK.len()), byte);
        }
    }

    #[test]
    fn composition_relative_to_surrogate_pair() {
        let mut e = Editor::new("甲🙂bc");
        e.compose(Some(3..4), "nihao", Some(2..2));
        assert_eq!(e.text, "甲🙂nihaoc");
        assert_eq!(e.utf16(e.selection()), 5..5);
        e.compose(None, "你好", Some(2..2));
        assert_eq!(e.text, "甲🙂你好c");
        e.replace(None, "您好");
        assert_eq!(e.text, "甲🙂您好c");
        assert!(e.marked.is_none());
        assert_eq!(e.utf16(e.selection()), 5..5);
    }

    #[test]
    fn edit_whole_graphemes_and_sanitize_single_line_paste() {
        let mut e = Editor::new("a\u{301}👩‍💻中");
        e.move_to(e.step(false, false), false);
        e.move_to(e.step(false, false), true);
        assert_eq!(&e.text[e.selection()], "👩‍💻");
        e.replace(None, "abc\r\ndef\tghi\n");
        assert_eq!(e.text, "a\u{301}abc def ghi中");
        e.move_to(0, false);
        assert_eq!(e.step(true, false), "a\u{301}".len());
    }
}
