//! Position whole terminal cells in physical pixels, within the reserved insets.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// A complete UTF-8 grapheme. Empty for unprinted cells and wide spacers.
    pub text: String,
    pub fg: u32,
    pub bg: u32,
    /// Bold, italic, underline, strike, spacer, wide lead, soft wrap after cell (bits 0 through 6).
    pub flags: u8,
}

/// Track exact changes to the resolved grid across snapshots. A bit
/// covers 32 adjacent columns, up to the terminal limit of 1024 columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowDamage(u32);

impl RowDamage {
    pub const WIDTH: usize = 32;
    pub const ALL: Self = Self(u32::MAX);

    #[inline]
    pub fn mark(&mut self, column: usize) {
        self.0 |= 1 << (column / Self::WIDTH);
    }

    pub fn contains(self, block: usize) -> bool {
        self.0 & (1 << block) != 0
    }

    /// A single draw is cheaper when most of the row needs new glyphs.
    pub fn dense(self, columns: usize) -> bool {
        self.0.count_ones() as usize * Self::WIDTH * 2 >= columns
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl Cell {
    /// Zero denotes an empty cell in the VT. A cluster starting with the
    /// same character must still be replaced when its combining marks go away.
    #[inline]
    pub fn matches_codepoint(&self, cp: u32) -> bool {
        match cp {
            0 => self.text.is_empty(),
            1..=127 => self.text.as_bytes() == [cp as u8],
            _ => self
                .text
                .chars()
                .next()
                .is_some_and(|ch| ch as u32 == cp && ch.len_utf8() == self.text.len()),
        }
    }

    /// Background runs are painted separately. A blank cell can still
    /// contribute a line decoration, including a space under a link.
    pub fn has_ink(&self) -> bool {
        self.flags & 16 == 0 && !self.text.is_empty() && (self.text != " " || self.flags & 12 != 0)
    }

    /// A spacer can also be the last cell before a soft wrap. Only the
    /// explicit wide lead flag proves a glyph occupies two columns.
    pub fn glyph_width(&self) -> usize {
        glyph_width(self.flags)
    }
}

pub fn glyph_width(flags: u8) -> usize {
    if flags & 32 != 0 { 2 } else { 1 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Block,
    Beam,
    Underline,
    Outline,
    Preedit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorSpan {
    pub x: usize,
    pub y: usize,
    pub cols: usize,
    pub kind: CursorKind,
}

impl CursorSpan {
    pub fn new(x: usize, y: usize, columns: usize, flags: u8, kind: CursorKind) -> Self {
        Self {
            x,
            y,
            cols: glyph_width(flags).min(columns - x),
            kind,
        }
    }

    /// The extra-cursor protocol packs the wide bit above the shape.
    pub fn extra(cell: usize, columns: usize, flags: u32) -> Self {
        let x = cell % columns;
        Self {
            x,
            y: cell / columns,
            cols: (1 + ((flags >> 2) & 1) as usize).min(columns - x),
            kind: CursorKind::from_shape(flags as u8),
        }
    }

    pub fn inverts(self, x: usize, y: usize) -> bool {
        self.kind == CursorKind::Block && y == self.y && (self.x..self.x + self.cols).contains(&x)
    }
}

impl CursorKind {
    pub fn from_shape(shape: u8) -> Self {
        match shape & 3 {
            1 => Self::Beam,
            2 => Self::Underline,
            _ => Self::Block,
        }
    }

    /// Emit [left, top, width, height] in the caller's coordinate units.
    pub fn paint(
        self,
        [x, y, w, h]: [f32; 4],
        beam: f32,
        underline: f32,
        border: f32,
        mut fill: impl FnMut([f32; 4]),
    ) {
        match self {
            Self::Preedit => {}
            Self::Block => fill([x, y, w, h]),
            Self::Beam => fill([x, y, w.min(beam), h]),
            Self::Underline => {
                let t = h.min(underline);
                fill([x, y + h - t, w, t]);
            }
            Self::Outline => {
                let t = border.min(w / 2.).min(h / 2.);
                fill([x, y, w, t]);
                fill([x, y + h - t, w, t]);
                if h > 2. * t {
                    fill([x, y + t, t, h - 2. * t]);
                    fill([x + w - t, y + t, t, h - 2. * t]);
                }
            }
        }
    }
}

/// Underline and strike positions relative to the top of a cell.
pub fn decorations(flags: u8, height: f32, stroke: f32) -> impl Iterator<Item = f32> {
    [(4, (height - 2. * stroke).max(0.)), (8, height * 0.54)]
        .into_iter()
        .filter_map(move |(mask, offset)| (flags & mask != 0).then_some(offset))
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            text: String::new(),
            fg: 0xecdbb2,
            bg: 0x252525,
            flags: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edge {
    pub inset: f32,
    divider: bool,
}

impl Edge {
    pub fn new(padding: f32, safe: f32, divider: bool) -> Self {
        let inset = if divider {
            padding.max(safe)
        } else {
            padding + safe
        };
        Self { inset, divider }
    }
}

/// `start` and `available` already exclude the two minimum insets. On split
/// axes, center across the full pane and clamp to those minima. This also
/// divides the space released when a whole column or row no longer fits.
/// Unsplit axes keep the requested outer insets and split only the remainder.
pub fn origin(start: f32, available: f32, used: f32, scale: f32, [first, last]: [Edge; 2]) -> f32 {
    let spare = ((available - used) * scale).round().max(0.);
    let offset = if first.divider || last.divider {
        let leading = (first.inset * scale).round();
        let trailing = (last.inset * scale).round();
        ((leading + spare + trailing) / 2.).floor() - leading
    } else {
        (spare / 2.).floor()
    };
    ((start * scale).round() + offset.clamp(0., spare)) / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scalar_must_match_the_entire_cell() {
        let mut cell = Cell::default();
        assert!(cell.matches_codepoint(0));
        for ch in ['x', 'é', '中', '𠀀'] {
            cell.text = ch.to_string();
            assert!(cell.matches_codepoint(ch as u32));
            assert!(!cell.matches_codepoint(0));
            cell.text.push('\u{301}');
            assert!(!cell.matches_codepoint(ch as u32));
        }
    }

    #[test]
    fn glyph_damage_covers_block_boundaries_and_the_last_column() {
        let mut damage = RowDamage::default();
        assert!(damage.is_empty());
        damage.mark(31);
        assert!(damage.contains(0));
        assert!(!damage.contains(1));
        assert!(!damage.dense(100));
        damage.mark(32);
        assert!(damage.contains(1));
        assert!(damage.dense(100));
        damage.mark(1023);
        assert!(damage.contains(31));
        assert!(!damage.dense(1024));
        assert!(RowDamage::ALL.dense(1024));
    }

    #[test]
    fn cursor_and_decorations_respect_glyph_and_grid_bounds() {
        use super::{CursorKind, CursorSpan, decorations};
        let cursor = |x| CursorSpan::new(x, 0, 4, 32, CursorKind::Block);
        assert_eq!(cursor(1), CursorSpan::extra(1, 4, 4));
        assert_eq!(cursor(3), CursorSpan::extra(3, 4, 4));
        assert!(cursor(1).inverts(2, 0));
        assert_eq!(cursor(3).cols, 1);
        let mut rects = vec![];
        for shape in [0, 1, 2] {
            CursorKind::from_shape(shape).paint([4., 6., 16., 20.], 3., 2., 1., |r| rects.push(r));
        }
        assert_eq!(
            rects,
            [[4., 6., 16., 20.], [4., 6., 3., 20.], [4., 24., 16., 2.]]
        );
        assert_eq!(decorations(12, 20., 2.).collect::<Vec<_>>(), [16., 10.8]);
        assert_eq!(decorations(4, 1., 2.).next(), Some(0.));
        assert_eq!(decorations(32, 20., 1.).count(), 0);
    }

    #[test]
    fn divider_consumes_padding_and_spare_pixels_before_moving_the_grid() {
        // 113 px, 2 px padding each side, ten 10 px columns. The original
        // leading/trailing gaps are 6 and 7, including the odd spare pixel.
        for safe in 0..=21 {
            let safe = safe as f32;
            let divider = Edge::new(2., safe, true);
            let outside = Edge::new(2., 0., false);
            let available = 113. - outside.inset - divider.inset;
            let used = (available / 10.).floor() * 10.;
            let grid = |a: Edge, b| origin(a.inset, available, used, 1., [a, b]);
            assert_eq!(grid(divider, outside), safe.max(6.));
            assert_eq!(113. - grid(outside, divider) - used, safe.max(7.));
        }
    }

    #[test]
    fn fractional_scale_reuses_the_centered_gap_in_device_pixels() {
        let scale = 1.5;
        // 99 device pixels with six 15-pixel cells leave 4 before and 5 after.
        for (safe, expected) in [(2., 4.), (4., 6.), (8., 12.)] {
            let first = Edge::new(0., safe, true);
            let available = 66. - first.inset;
            let used = (available / 10.).floor() * 10.;
            let x = origin(
                first.inset,
                available,
                used,
                scale,
                [first, Edge::default()],
            );
            assert_eq!((x * scale).round(), expected);
        }
    }

    #[test]
    fn opposing_dividers_share_spare_space_and_respect_both_minima() {
        let edges = [Edge::new(0., 6., true), Edge::new(0., 2., true)];
        assert_eq!(origin(6., 101., 100., 1., edges), 6.);
        assert_eq!(origin(6., 101., 80., 1., edges), 14.);
        assert_eq!(origin(6., 100., 100., 2., edges), 6.);
    }

    #[test]
    fn retina_split_balances_the_status_line_with_a_lost_column() {
        // 1498 physical pixels, 87 columns of 17 px. The 19 remaining pixels
        // used to land 15/4 at the outer edge and divider, respectively.
        for edges in [
            [Edge::new(0., 1., false), Edge::new(0., 2., true)],
            [Edge::new(0., 2., true), Edge::new(0., 1., false)],
            [Edge::new(0., 2., false), Edge::new(0., 2., true)],
        ] {
            let available = 749. - edges[0].inset - edges[1].inset;
            let x = origin(57. + edges[0].inset, available, 739.5, 2., edges);
            let left = (x - 57.) * 2.;
            assert_eq!((left, 1498. - left - 1479.), (9., 10.));
        }
    }

    #[test]
    fn split_centers_across_cell_boundaries_without_crossing_either_minimum() {
        for scale in [1., 1.5, 2.] {
            for (a, b) in [(false, true), (true, false), (true, true)] {
                for (first, last) in [(0., 2.), (4., 4.), (16., 3.), (3., 16.)] {
                    let edges = [Edge::new(2., first, a), Edge::new(2., last, b)];
                    let l = (edges[0].inset * scale).round();
                    let r = (edges[1].inset * scale).round();
                    for span in 130..230 {
                        let available = span as f32 - l - r;
                        for pitch in [17., 37.] {
                            let used = (available / pitch).floor() * pitch;
                            let left =
                                (origin(l / scale, available / scale, used / scale, scale, edges)
                                    * scale)
                                    .round();
                            let right = span as f32 - used - left;
                            assert!(left >= l && right >= r);
                            assert!(
                                (left - right).abs() <= 1.
                                    || left == l && left > right
                                    || right == r && right > left
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unsplit_axis_preserves_asymmetric_outer_insets() {
        let edges = [Edge::new(2., 10., false), Edge::new(2., 0., false)];
        assert_eq!(origin(12., 109., 100., 1., edges), 16.);
    }
}
