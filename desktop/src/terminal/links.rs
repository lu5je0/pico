//! Hit-test only the visible token under the pointer, in terminal cells.
//! Soft wraps join rows, while a hard newline always ends a link.
use super::vt::{Cell, Frame};

const SPACER: u8 = 16;
const WRAP: u8 = 64;
const MAX_CELLS: usize = 4096;

fn part(c: &Cell) -> bool {
    c.flags & SPACER != 0
        || (!c.text.is_empty()
            && !c.text.chars().any(|ch| {
                ch.is_whitespace()
                    || ch.is_control()
                    || "<>\"'\x60\\，。！？；：、（）【】《》“”‘’".contains(ch)
            }))
}

fn trim_end(mut text: &str) -> &str {
    let mut balance = [0i32; 3];
    for b in text.bytes() {
        match b {
            b'(' => balance[0] += 1,
            b')' => balance[0] -= 1,
            b'[' => balance[1] += 1,
            b']' => balance[1] -= 1,
            b'{' => balance[2] += 1,
            b'}' => balance[2] -= 1,
            _ => {}
        }
    }
    while let Some(b) = text.as_bytes().last() {
        match b {
            b'.' | b',' | b';' | b':' | b'!' | b'?' => (),
            b')' if balance[0] < 0 => balance[0] += 1,
            b']' if balance[1] < 0 => balance[1] += 1,
            b'}' if balance[2] < 0 => balance[2] += 1,
            _ => break,
        }
        text = &text[..text.len() - 1];
    }
    text
}

impl Frame {
    pub(super) fn web_link(&self, mut at: usize) -> Option<String> {
        let cells = &self.cells;
        let cols = usize::from(self.cols);
        if cells.get(at)?.flags & SPACER != 0 {
            at = at.checked_sub(1)?;
            if cells[at].glyph_width() != 2 {
                return None;
            }
        }
        if !part(&cells[at]) {
            return None;
        }
        let joins = |i: usize| i % cols != 0 || cells[i - 1].flags & WRAP != 0;
        let mut left = at;
        while left > 0 && joins(left) && part(&cells[left - 1]) {
            left -= 1;
            if at - left >= MAX_CELLS {
                return None;
            }
        }
        // Avoid allocating on ordinary text and on full-screen repaints.
        let start = (left..=at).find(|&i| {
            cells[i].text.eq_ignore_ascii_case("h")
                && ["https://", "http://"].iter().any(|scheme| {
                    cells.get(i..i + scheme.len()).is_some_and(|s| {
                        s.iter().enumerate().all(|(n, c)| {
                            (n == 0 || joins(i + n))
                                && c.text.eq_ignore_ascii_case(&scheme[n..n + 1])
                        })
                    })
                })
        })?;
        let mut token = String::new();
        let mut offset = 0;
        for (i, c) in cells.iter().enumerate().skip(start) {
            if i > start && (!joins(i) || !part(c)) {
                break;
            }
            if i - start >= MAX_CELLS {
                return None;
            }
            if i == at {
                offset = token.len();
            }
            token.push_str(&c.text);
        }
        let link = trim_end(&token);
        if offset >= link.len() || link.split_once("://")?.1.starts_with('/') {
            return None;
        }
        let url = url::Url::parse(link).ok()?;
        (url.has_host() && matches!(url.scheme(), "http" | "https")).then(|| url.into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::vt::Terminal;
    use super::Frame;

    fn frame(cols: u16, text: &str) -> Frame {
        let mut vt = Terminal::new(cols, 8);
        vt.write(text.as_bytes());
        vt.frame()
    }

    #[test]
    fn hit_test_wraps_and_line_breaks() {
        let link = "https://example.org/test?q=1&b=2#abc";
        let f = frame(10, link);
        for i in 0..link.len() {
            assert_eq!(f.web_link(i).as_deref(), Some(link));
        }
        let f = frame(19, "https://example.org\r\nnext");
        assert_eq!(f.web_link(18).as_deref(), Some("https://example.org/"));
        assert_eq!(f.web_link(19), None);
    }

    #[test]
    fn web_links_keep_balanced_brackets_and_ignore_punctuation() {
        let link = "http://[::1]:8080/a(b)";
        let f = frame(80, &format!("({link}). 其他"));
        assert_eq!(f.web_link(0), None);
        assert_eq!(f.web_link(link.len()).as_deref(), Some(link));
        assert_eq!(f.web_link(link.len() + 1), None);
        let f = frame(80, "看：https://example.org/猫。");
        for i in [24, 25] {
            assert_eq!(
                f.web_link(i).as_deref(),
                Some("https://example.org/%E7%8C%AB")
            );
        }
        assert_eq!(f.web_link(26), None);
    }

    #[test]
    fn rejects_invalid_and_non_web_links() {
        for s in [
            "file:///tmp/a",
            "javascript:alert(1)",
            "https://",
            "http:///bad",
            "https://[abc",
            "http://localhost:70000",
        ] {
            assert_eq!(frame(80, s).web_link(1), None, "{s}");
        }
    }
}
