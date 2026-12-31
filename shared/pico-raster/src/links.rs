//! Hit-test only the visible token under the pointer, in terminal cells.
//! Soft wraps join rows, while a hard newline always ends a link.
use crate::grid::Cell;
use std::ops::Range;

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

/// Visible cell range plus the original text, before URL normalization.
/// The application validates the candidate before enabling any action.
pub fn web_candidate(cells: &[Cell], cols: usize, mut at: usize) -> Option<(String, Range<usize>)> {
    if cells.get(at)?.flags & SPACER != 0 {
        at = at.checked_sub(1)?;
        if cells[at].glyph_width() != 2 {
            return None;
        }
    }
    if !part(&cells[at]) {
        return None;
    }
    let joins = |i: usize| !i.is_multiple_of(cols) || cells[i - 1].flags & WRAP != 0;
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
                        (n == 0 || joins(i + n)) && c.text.eq_ignore_ascii_case(&scheme[n..n + 1])
                    })
                })
            })
    })?;
    let mut token = String::new();
    let mut end = start;
    for (i, c) in cells.iter().enumerate().skip(start) {
        if i > start && (!joins(i) || !part(c)) {
            break;
        }
        if i - start >= MAX_CELLS {
            return None;
        }
        token.push_str(&c.text);
        end = i + 1;
    }
    let link = trim_end(&token);
    if link.split_once("://")?.1.starts_with('/') {
        return None;
    }
    let trimmed = link.len();
    // Trimming only removes single-cell ASCII punctuation. Measure the
    // visible text, never the percent-encoded URL returned by the platform.
    end -= token.len() - trimmed;
    token.truncate(trimmed);
    (at < end).then_some((token, start..end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_url_marks_only_the_hit_and_excludes_trailing_punctuation() {
        let url = "https://example.org";
        let cells: Vec<_> = format!("{url} ({url}).")
            .chars()
            .map(|c| Cell {
                text: c.to_string(),
                ..Cell::default()
            })
            .collect();
        let second = url.len() + 2;
        for start in [0, second] {
            assert_eq!(
                web_candidate(&cells, cells.len(), start + 5),
                Some((url.to_owned(), start..start + url.len()))
            );
        }
        assert_eq!(web_candidate(&cells, cells.len(), second + url.len()), None);
    }
}
