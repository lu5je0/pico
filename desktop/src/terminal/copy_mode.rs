//! Vim-style navigation over a point-in-time copy of this pane. The live VT
//! keeps consuming output, including protocol replies, behind the snapshot.
use super::{
    Notice, Pane, Terminal,
    vt::{Cell, Frame},
};
use crate::keys::KeyMap;
use gpui::{ClipboardItem, Context, Keystroke};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
enum Visual {
    Char,
    Line,
    Block,
}
enum Result {
    Stay,
    Exit,
    Yank(String),
}

pub(super) struct CopyMode {
    cells: Vec<Cell>,
    width: usize,
    cursor: usize,
    goal: usize,
    top: usize,
    left: usize,
    rows: usize,
    anchor: Option<(usize, Visual)>,
    count: usize,
    pending: Option<char>,
    input: Option<String>,
    reverse: bool,
    query: String,
    hits: Vec<(usize, usize)>,
    view: Option<Frame>,
}

impl CopyMode {
    fn capture(vt: &mut Terminal) -> Self {
        let (total, offset) = vt.scrollbar();
        let current = vt.frame();
        let width = current.cols as usize;
        let rows = current.rows as usize;
        let total = total.max(offset + rows);
        // Bound memory even for an exceptionally tall history. Always keep
        // the current viewport in the captured interval.
        let capacity = (1_048_576 / width).max(rows);
        let start = total.saturating_sub(capacity).min(offset);
        let end = total.min(start + capacity);
        let mut cells = Vec::with_capacity((end - start) * width);
        let mut y = start;
        while y < end {
            let page_start = y.min(total - rows);
            vt.seek(page_start);
            let page = vt.frame();
            let n = (end - y).min(rows - (y - page_start));
            let i = (y - page_start) * width;
            cells.extend_from_slice(&page.cells[i..i + n * width]);
            y += n;
        }
        vt.seek(offset);
        let top = offset - start;
        let (x, y, _) = current.cursor.unwrap_or((0, 0, 0));
        let cursor = ((top + y as usize) * width + x as usize).min(cells.len() - 1);
        let mut mode = Self {
            cells,
            width,
            rows,
            cursor,
            goal: 0,
            top,
            left: 0,
            anchor: None,
            count: 0,
            pending: None,
            input: None,
            reverse: false,
            query: String::new(),
            hits: vec![],
            view: None,
        };
        mode.cursor = mode.clamp(cursor);
        mode.goal = mode.cursor % width;
        mode
    }
    fn lines(&self) -> usize {
        self.cells.len() / self.width
    }
    fn row(&self) -> usize {
        self.cursor / self.width
    }
    fn end(&self, row: usize) -> usize {
        let start = row * self.width;
        start
            + self.cells[start..start + self.width]
                .iter()
                .rposition(|c| !c.text.is_empty() && c.flags & 16 == 0)
                .unwrap_or(0)
    }
    fn clamp(&self, mut at: usize) -> usize {
        at = at.min(self.cells.len() - 1);
        at = at.min(self.end(at / self.width));
        if at % self.width > 0 && self.cells[at].flags & 16 != 0 {
            at -= 1
        }
        at
    }
    fn vertical(&mut self, delta: isize) {
        let row = self
            .row()
            .saturating_add_signed(delta)
            .min(self.lines() - 1);
        self.cursor = self.clamp(row * self.width + self.goal);
        self.view = None;
    }
    fn class(&self, i: usize, big: bool) -> u8 {
        let cell = &self.cells[i];
        let ch = cell.text.chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            0
        } else if big || ch.is_alphanumeric() || ch == '_' {
            1
        } else {
            2
        }
    }
    fn step(&self, i: usize, forward: bool) -> Option<usize> {
        let mut next = i.checked_add_signed(if forward { 1 } else { -1 })?;
        while self.cells.get(next)?.flags & 16 != 0 {
            next = next.checked_add_signed(if forward { 1 } else { -1 })?;
        }
        Some(next)
    }
    fn word(&self, mut i: usize, kind: char) -> usize {
        let big = kind.is_uppercase();
        let kind = kind.to_ascii_lowercase();
        let forward = kind != 'b';
        let same = |a: usize, b: usize| {
            self.class(a, big) == self.class(b, big)
                && (a / self.width == b / self.width || self.cells[a.max(b) - 1].flags & 64 != 0)
        };
        if kind == 'w' {
            while let Some(j) = self.step(i, true) {
                if !same(i, j) {
                    i = j;
                    break;
                }
                i = j;
            }
        } else if let Some(j) = self.step(i, forward) {
            i = j
        }
        while self.class(i, big) == 0 {
            let Some(j) = self.step(i, forward) else {
                return self.clamp(i);
            };
            i = j;
        }
        if kind != 'w' {
            while let Some(j) = self.step(i, forward) {
                if !same(i, j) {
                    break;
                }
                i = j;
            }
        }
        i
    }
    fn word_range(&self, big: bool, around: bool) -> (usize, usize) {
        let class = self.class(self.cursor, big);
        let mut a = self.cursor;
        let mut b = a;
        while let Some(prev) = self.step(a, false) {
            if prev / self.width != self.row() || self.class(prev, big) != class {
                break;
            }
            a = prev;
        }
        while let Some(next) = self.step(b, true) {
            if next > self.end(self.row()) || self.class(next, big) != class {
                break;
            }
            b = next;
        }
        if around {
            let end = b;
            while let Some(next) = self.step(b, true) {
                if next > self.end(self.row()) || self.class(next, big) != 0 {
                    break;
                }
                b = next;
            }
            if b == end {
                while let Some(prev) = self.step(a, false) {
                    if prev / self.width != self.row() || self.class(prev, big) != 0 {
                        break;
                    }
                    a = prev;
                }
            }
        }
        (a, b)
    }
    fn search(&mut self, query: String) {
        self.query = query;
        self.hits.clear();
        let mut line = String::new();
        let mut indexes = vec![];
        for (i, c) in self.cells.iter().enumerate() {
            if c.flags & 16 == 0 {
                let text = if c.text.is_empty() { " " } else { &c.text };
                line.push_str(text);
                indexes.resize(line.len(), i);
            }
            if ((i + 1) % self.width == 0 && c.flags & 64 == 0) || i + 1 == self.cells.len() {
                for (start, found) in line.match_indices(&self.query) {
                    self.hits
                        .push((indexes[start], indexes[start + found.len() - 1]));
                }
                line.clear();
                indexes.clear();
            }
        }
    }
    fn next_match(&mut self, back: bool, n: usize) {
        let len = self.hits.len();
        if len == 0 {
            return;
        }
        let index = if back {
            (self.hits.partition_point(|&(start, _)| start < self.cursor) + len - n % len) % len
        } else {
            (self
                .hits
                .partition_point(|&(start, _)| start <= self.cursor)
                + n
                - 1)
                % len
        };
        self.cursor = self.hits[index].0;
    }
    fn range(&self, a: usize, b: usize, kind: Visual, row: usize) -> Option<(usize, usize)> {
        let w = self.width;
        let (lo, hi) = (a.min(b), a.max(b));
        if row < lo / w || row > hi / w {
            return None;
        }
        let start = row * w;
        let (l, r) = match kind {
            Visual::Line => (start, start + w - 1),
            Visual::Char => (lo.max(start), hi.min(start + w - 1)),
            Visual::Block => (start + (a % w).min(b % w), start + (a % w).max(b % w)),
        };
        let l = if l > start && self.cells[l].flags & 16 != 0 {
            l - 1
        } else {
            l
        };
        Some((l, (r + self.cells[r].glyph_width() - 1).min(start + w - 1)))
    }
    fn yank(&self, a: usize, b: usize, kind: Visual) -> Result {
        let mut text = String::new();
        let last = a.max(b) / self.width;
        for row in a.min(b) / self.width..=last {
            let (l, r) = self.range(a, b, kind, row).unwrap();
            let before = text.len();
            for c in &self.cells[l..=r] {
                if c.flags & 16 != 0 {
                    continue;
                }
                if c.text.is_empty() {
                    text.push(' ')
                } else {
                    text.push_str(&c.text)
                }
            }
            let wrap = kind != Visual::Block && self.cells[r].flags & 64 != 0;
            if !wrap {
                if kind == Visual::Line || r % self.width == self.width - 1 {
                    text.truncate(before + text[before..].trim_end_matches(' ').len());
                }
                if row != last {
                    text.push('\n')
                }
            }
        }
        Result::Yank(text)
    }

    fn key(&mut self, key: &Keystroke, keys: &KeyMap) -> Result {
        // A search string or the argument of a character find is literal.
        let k = if self.input.is_some() || matches!(self.pending, Some('f' | 'F' | 't' | 'T')) {
            key
        } else {
            keys.copy_command(key)
        };
        let m = k.modifiers;
        let key = if m.shift {
            k.key.to_uppercase()
        } else {
            k.key.clone()
        };
        let key = key.as_str();
        self.view = None;
        if m.control && key == "c" {
            return Result::Exit;
        }
        if m.platform
            && key == "c"
            && let Some((at, mode)) = self.anchor
        {
            return self.yank(at, self.cursor, mode);
        }
        if let Some(input) = self.input.as_mut() {
            match key {
                "escape" => self.input = None,
                "enter" => {
                    let query = self.input.take().unwrap();
                    if !query.is_empty() {
                        self.search(query);
                    }
                    self.next_match(self.reverse, 1);
                    self.goal = self.cursor % self.width;
                }
                "backspace" => {
                    input.pop();
                }
                "space" => input.push(' '),
                _ if !m.control && !m.platform && key.chars().count() == 1 && input.len() < 512 => {
                    input.push_str(key)
                }
                _ => {}
            }
            return Result::Stay;
        }
        if key == "escape" {
            if self.anchor.take().is_some() || self.pending.is_some() || self.count != 0 {
                self.pending = None;
                self.count = 0;
                return Result::Stay;
            }
            return Result::Exit;
        }
        if m.platform || m.alt {
            return Result::Stay;
        }
        if matches!(self.pending, Some('f' | 'F' | 't' | 'T')) {
            let find = self.pending.take().unwrap();
            let n = std::mem::take(&mut self.count).max(1);
            let forward = find.is_lowercase();
            let target = if key == "space" { " " } else { key };
            let mut pos = self.cursor;
            for _ in 0..n {
                loop {
                    let Some(next) = self.step(pos, forward) else {
                        return Result::Stay;
                    };
                    if next / self.width != self.row() {
                        return Result::Stay;
                    }
                    pos = next;
                    let text = &self.cells[pos].text;
                    if text == target || text.is_empty() && target == " " {
                        break;
                    }
                }
            }
            if matches!(find, 't' | 'T') {
                pos = self.step(pos, !forward).unwrap_or(pos);
            }
            self.cursor = self.clamp(pos);
            self.goal = self.cursor % self.width;
            return Result::Stay;
        }
        if !m.control
            && key.len() == 1
            && key.as_bytes()[0].is_ascii_digit()
            && (key != "0" || self.count > 0)
        {
            self.count = (self.count * 10 + (key.as_bytes()[0] - b'0') as usize).min(9999);
            return Result::Stay;
        }
        let count = std::mem::take(&mut self.count);
        let n = count.max(1);
        let pending = self.pending.take();
        let old = self.cursor;
        let w = self.width;
        let row = self.row();
        let mut linewise = false;
        let mut vertical = false;
        let motion = if m.control {
            match key {
                "v" => "block",
                "d" => "half-down",
                "u" => "half-up",
                "f" => "pagedown",
                "b" => "pageup",
                _ => return Result::Stay,
            }
        } else {
            key
        };
        match motion {
            "q" => return Result::Exit,
            "i" if pending.is_none() && self.anchor.is_none() => return Result::Exit,
            "f" | "F" | "t" | "T" => {
                self.count = count;
                self.pending = key.chars().next();
                return Result::Stay;
            }
            "i" | "a" if pending == Some('y') || self.anchor.is_some() => {
                self.pending = Some(match (motion, pending) {
                    ("i", Some('y')) => 'I',
                    ("a", Some('y')) => 'A',
                    ("i", _) => 'i',
                    _ => 'a',
                });
                return Result::Stay;
            }
            "w" | "W" if matches!(pending, Some('i' | 'a' | 'I' | 'A')) => {
                let (a, b) = self.word_range(motion == "W", matches!(pending, Some('a' | 'A')));
                if matches!(pending, Some('I' | 'A')) {
                    return self.yank(a, b, Visual::Char);
                }
                self.anchor = Some((a, Visual::Char));
                self.cursor = b;
            }
            "v" | "V" | "block" => {
                let kind = match motion {
                    "V" => Visual::Line,
                    "block" => Visual::Block,
                    _ => Visual::Char,
                };
                self.anchor = match self.anchor {
                    Some((_, mode)) if mode == kind => None,
                    Some((at, _)) => Some((at, kind)),
                    None => Some((old, kind)),
                };
            }
            "o" if self.anchor.is_some() => {
                let (start, _) = self.anchor.as_mut().unwrap();
                std::mem::swap(start, &mut self.cursor);
            }
            "y" => {
                if let Some((at, mode)) = self.anchor {
                    return self.yank(at, old, mode);
                }
                if pending == Some('y') {
                    return self.yank(old, (row + n - 1).min(self.lines() - 1) * w, Visual::Line);
                }
                self.pending = Some('y');
                self.count = count;
                return Result::Stay;
            }
            "Y" => return self.yank(old, (row + n - 1).min(self.lines() - 1) * w, Visual::Line),
            "/" | "?" => {
                self.input = Some(String::new());
                self.reverse = motion == "?";
                return Result::Stay;
            }
            "n" | "N" => self.next_match(self.reverse ^ (motion == "N"), n),
            "h" | "left" | "l" | "right" => {
                let forward = matches!(motion, "l" | "right");
                for _ in 0..n {
                    let Some(to) = self.step(self.cursor, forward) else {
                        break;
                    };
                    if to / w != row || to > self.end(row) {
                        break;
                    }
                    self.cursor = to;
                }
            }
            "j" | "down" | "k" | "up" | "half-up" | "half-down" | "pageup" | "pagedown" => {
                let steps = match motion {
                    "half-up" | "half-down" => (self.rows / 2).max(1),
                    "pageup" | "pagedown" => self.rows.saturating_sub(2).max(1),
                    _ => 1,
                };
                let sign = if matches!(motion, "k" | "up" | "half-up" | "pageup") {
                    -1
                } else {
                    1
                };
                self.vertical(sign * (steps * n) as isize);
                vertical = true;
                linewise = true;
            }
            "0" | "home" => self.cursor = row * w,
            "^" => {
                self.cursor = (row * w..=self.end(row))
                    .find(|i| self.class(*i, false) != 0)
                    .unwrap_or(row * w)
            }
            "$" | "end" => self.cursor = self.end((row + n - 1).min(self.lines() - 1)),
            "w" | "e" | "b" | "W" | "E" | "B" => {
                let kind = motion.chars().next().unwrap();
                for _ in 0..n {
                    let to = self.word(self.cursor, kind);
                    if to == self.cursor {
                        break;
                    }
                    self.cursor = to;
                }
            }
            "g" if pending != Some('g') => {
                self.pending = Some('g');
                self.count = count;
                return Result::Stay;
            }
            "g" | "G" | "H" | "M" | "L" => {
                self.cursor = w * match motion {
                    "g" => n - 1,
                    "G" if count > 0 => n - 1,
                    "G" => self.lines() - 1,
                    "H" => self.top,
                    "M" => self.top + self.rows / 2,
                    _ => self.top + self.rows - 1,
                }
                .min(self.lines() - 1);
                linewise = true;
            }
            _ => return Result::Stay,
        }
        if pending == Some('y') {
            let mut to = self.cursor;
            if matches!(motion, "w" | "W" | "l" | "right") && to > old {
                to = self.step(to, false).unwrap_or(to);
            }
            return self.yank(old, to, if linewise { Visual::Line } else { Visual::Char });
        }
        if !vertical {
            self.goal = self.cursor % w;
        }
        Result::Stay
    }

    pub(super) fn label(&self) -> String {
        if let Some(input) = &self.input {
            return format!("{}{}", if self.reverse { '?' } else { '/' }, input);
        }
        let mode = match self.anchor.map(|(_, m)| m) {
            None => "NORMAL",
            Some(Visual::Char) => "VISUAL",
            Some(Visual::Line) => "V-LINE",
            Some(Visual::Block) => "V-BLOCK",
        };
        let tail = if !self.query.is_empty() {
            format!("  ·  /{}  [{}]", self.query, self.hits.len())
        } else {
            String::new()
        };
        format!("{mode}  {} / {}{tail}", self.row() + 1, self.lines())
    }
    pub(super) fn indicator_top(&self) -> bool {
        self.row() >= self.top + self.rows.saturating_sub(2)
    }

    pub(super) fn frame(&mut self, cols: u16, rows: u16) -> &Frame {
        let (w, h) = (cols as usize, rows as usize);
        self.rows = h;
        let (row, col) = (self.row(), self.cursor % self.width);
        self.top = self.top.min(row).max((row + 1).saturating_sub(h));
        self.left = self
            .left
            .min(col)
            .max((col + self.cells[self.cursor].glyph_width().min(w)).saturating_sub(w));
        if self
            .view
            .as_ref()
            .is_none_or(|f| f.cols != cols || f.rows != rows)
        {
            let mut cells = vec![Cell::default(); w * h];
            let mut hit = self
                .hits
                .partition_point(|&(_, b)| b < self.top * self.width);
            for y in 0..h.min(self.lines() - self.top) {
                let line = self.top + y;
                let start = line * self.width + self.left;
                let selected = self
                    .anchor
                    .and_then(|(a, kind)| self.range(a, self.cursor, kind, line));
                for x in 0..w.min(self.width.saturating_sub(self.left)) {
                    let index = start + x;
                    let c = &mut cells[y * w + x];
                    *c = self.cells[index].clone();
                    while self.hits.get(hit).is_some_and(|&(_, b)| b < index) {
                        hit += 1
                    }
                    if selected.is_some_and(|(l, r)| index >= l && index <= r) {
                        c.bg = 0x465a63;
                        c.fg = 0xfbf1c7;
                    } else if self.hits.get(hit).is_some_and(|&(a, _)| a <= index) {
                        c.bg = 0xa47731;
                        c.fg = 0xffffff;
                    }
                }
            }
            // Search and visual-mode colors only exist in the decorated copy.
            let margins = pico_raster::background::MarginColors::sample(cols, rows, |x, y| {
                if self.left + x < self.width && self.top + y < self.lines() {
                    self.cells[(self.top + y) * self.width + self.left + x].bg
                } else {
                    super::PAPER
                }
            });
            self.view = Some(Frame {
                cols,
                rows,
                margins,
                cells: cells.into(),
                background_rows: [u64::MAX; 16],
                cursor: Some(((col - self.left) as u16, (row - self.top) as u16, 0)),
                ime_position: None,
                pending_wrap: false,
                extras: Arc::default(),
                images: Arc::default(),
            });
        }
        self.view.as_ref().unwrap()
    }
}

impl Pane {
    pub fn copying(&self) -> bool {
        self.copy_mode.is_some()
    }
    pub fn enter_copy(&mut self, cx: &mut Context<Self>) {
        self.copy_mode = Some(CopyMode::capture(&mut self.vt));
        self.selection = None;
        self.link_press = None;
        self.mouse_press = Default::default();
        self.preedit.clear();
        cx.emit(Notice::ImeChanged);
        cx.notify()
    }
    pub fn copy_key(&mut self, key: &Keystroke, keys: &KeyMap, cx: &mut Context<Self>) {
        let Some(mode) = self.copy_mode.as_mut() else {
            return;
        };
        let outcome = mode.key(key, keys);
        if !matches!(outcome, Result::Stay) {
            if let Result::Yank(text) = outcome
                && !text.is_empty()
            {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            self.copy_mode = None;
            self.frame = None;
            self.invalidate_copy_glyphs();
            cx.emit(Notice::ImeChanged);
        }
        cx.notify()
    }
    pub(super) fn scroll_copy(&mut self, lines: f32, cx: &mut Context<Self>) {
        if let Some(mode) = self.copy_mode.as_mut() {
            mode.vertical(-lines.round() as isize);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(mode: &mut CopyMode, keys: &str) -> Option<String> {
        feed_mapped(mode, &KeyMap::default(), keys)
    }
    fn feed_mapped(mode: &mut CopyMode, map: &KeyMap, keys: &str) -> Option<String> {
        for key in keys.split_whitespace() {
            match mode.key(&crate::keys::parse_key(key).unwrap(), map) {
                Result::Yank(text) => return Some(text),
                Result::Exit => panic!("unexpected exit"),
                Result::Stay => {}
            }
        }
        None
    }
    #[test]
    fn visual_selection_does_not_tint_the_margin() {
        let mut vt = Terminal::new(8, 3);
        vt.write(b"\x1b[48;2;44;46;52m\x1b[2Jone\r\ntwo\r\n\x1b[48;2;33;36;41m\x1b[2Kthree");
        let margins = vt.frame().margins;
        let mut mode = CopyMode::capture(&mut vt);
        feed(&mut mode, "g g shift+v 2 j");
        let frame = mode.frame(8, 3);
        assert!(frame.cells.iter().all(|cell| cell.bg == 0x465a63));
        assert_eq!(frame.margins.base, 0x2c2e34);
        assert_eq!(frame.margins, margins);
    }

    #[test]
    fn preserves_history_viewport_and_snapshot() {
        let mut vt = Terminal::new(24, 4);
        for n in 0..19 {
            vt.write(format!("log-{n:02}\r\n").as_bytes());
        }
        vt.scroll(3);
        let saved = vt.scrollbar();
        assert!(saved.1 > 0);
        let mut mode = CopyMode::capture(&mut vt);
        assert_eq!(vt.scrollbar(), saved);
        vt.write(b"changed\r\n");
        assert_eq!(
            feed(&mut mode, "g g shift+v 2 j y").unwrap(),
            "log-00\nlog-01\nlog-02"
        );
        assert_eq!(feed(&mut mode, "escape shift+g k y y").unwrap(), "log-18");
    }
    #[test]
    fn wide_cells_visual_words_search_and_soft_wrap() {
        let mut vt = Terminal::new(12, 5);
        vt.write("one 你好\r\nalpha beta\r\n123456789012345".as_bytes());
        let mut m = CopyMode::capture(&mut vt);
        assert_eq!(feed(&mut m, "g g w v l y").unwrap(), "你好");
        assert_eq!(
            feed(&mut m, "escape / b e t a enter v e y").unwrap(),
            "beta"
        );
        assert_eq!(
            feed(&mut m, "escape 3 shift+g shift+v j y").unwrap(),
            "123456789012345"
        );
    }
    #[test]
    fn word_objects_and_character_find() {
        let mut vt = Terminal::new(24, 2);
        vt.write(b"alpha beta: gamma");
        let mut m = CopyMode::capture(&mut vt);
        assert_eq!(feed(&mut m, "0 w y i w").unwrap(), "beta");
        assert_eq!(feed(&mut m, "0 f b v i shift+w y").unwrap(), "beta:");
        assert_eq!(feed(&mut m, "escape 0 v t space y").unwrap(), "alpha");
    }

    #[test]
    fn alternate_screen_and_resizing_keep_live_output_separate() {
        let mut vt = Terminal::new(24, 4);
        vt.write(b"secret\x1b[?1049h\x1b[Hmonitor active");
        let mut m = CopyMode::capture(&mut vt);
        vt.write(b"\x1b[Hupdated now");
        assert_eq!(feed(&mut m, "g g y y").unwrap(), "monitor active");
        for (cols, rows) in [(4, 2), (1, 1), (30, 6)] {
            feed(&mut m, "g g shift+4");
            let view = m.frame(cols, rows);
            assert_eq!(view.cells.len(), usize::from(cols) * usize::from(rows));
            let (x, y, _) = view.cursor.unwrap();
            assert!(x < cols && y < rows);
        }
        assert!(vt.frame().cells[0].text == "u");
    }

    #[test]
    fn mapped_line_edges_work_during_selection_and_yank() {
        let mut vt = Terminal::new(24, 4);
        vt.write("   中文 one\r\n  next".as_bytes());
        let map = KeyMap::from_toml("[keys.copy]\nH='^'\nL='$'").unwrap();
        let mut m = CopyMode::capture(&mut vt);
        assert_eq!(
            feed_mapped(&mut m, &map, "g g shift+h v shift+l y").unwrap(),
            "中文 one"
        );
        let mut m = CopyMode::capture(&mut vt);
        assert_eq!(
            feed_mapped(&mut m, &map, "shift+h y shift+l").unwrap(),
            "next"
        );
        assert!(matches!(
            m.key(&crate::keys::parse_key("i").unwrap(), &map),
            Result::Exit
        ));
    }

    #[test]
    fn mapped_letters_stay_literal_in_search_and_find() {
        let mut vt = Terminal::new(24, 3);
        vt.write(b"Hx LHi");
        let mut mode = CopyMode::capture(&mut vt);
        let map = KeyMap::from_toml("[keys.copy]\nH='^'\nL='$'").unwrap();
        feed_mapped(&mut mode, &map, "0 f shift+l");
        assert_eq!(mode.cursor, 3);
        feed_mapped(&mut mode, &map, "/ shift+h i enter");
        assert_eq!(mode.query, "Hi");
        assert_eq!(mode.cursor, 4);
        assert_eq!(feed_mapped(&mut mode, &map, "v i w y").unwrap(), "LHi");
    }

    #[test]
    fn block_and_read_only_keys() {
        let mut vt = Terminal::new(12, 3);
        vt.write(b"one\r\ntwo\r\nthree");
        let mut m = CopyMode::capture(&mut vt);
        assert_eq!(feed(&mut m, "d x p g g ctrl+v j l y").unwrap(), "on\ntw");
        feed(&mut m, "escape shift+g");
        let frame = m.frame(3, 2);
        assert_eq!(frame.cursor, Some((0, 1, 0)));
    }
}
