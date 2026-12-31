//! Terminal margins use cell backgrounds before cursor and selection overlays.
use std::{ops::Range, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarginColors {
    pub base: u32,
    bands: Arc<[Band]>,
}

#[derive(Debug, PartialEq, Eq)]
struct Band {
    rows: Range<usize>,
    color: u32,
}

impl MarginColors {
    pub fn solid(base: u32) -> Self {
        Self {
            base,
            bands: Arc::default(),
        }
    }

    pub fn sample(cols: u16, rows: u16, bg: impl Fn(usize, usize) -> u32) -> Self {
        let base = dominant(cols, rows, &bg);
        let width = usize::from(cols);
        let mut bands: Vec<Band> = Vec::new();
        for y in 0..usize::from(rows) {
            let color = bg(0, y);
            // Require matching ends and at least 90% coverage. Most rows
            // match the base, so we only inspect one cell on those rows.
            if color == base || bg(width - 1, y) != color {
                continue;
            }
            let allowed = width / 10;
            if (1..width - 1)
                .filter(|&x| bg(x, y) != color)
                .nth(allowed)
                .is_some()
            {
                continue;
            }
            if let Some(last) = bands
                .last_mut()
                .filter(|b| b.rows.end == y && b.color == color)
            {
                last.rows.end += 1;
            } else {
                bands.push(Band {
                    rows: y..y + 1,
                    color,
                });
            }
        }
        Self {
            base,
            bands: bands.into(),
        }
    }

    /// Split only the two side margins at grid row boundaries. The visible
    /// grid may be clipped, so map rows from the original grid origin.
    pub fn paint<T: Ord + Copy>(
        &self,
        pane: [T; 4],
        grid: [T; 4],
        row_y: impl Fn(usize) -> T,
        mut fill: impl FnMut([T; 4], u32),
    ) {
        for [l, mut t, r, b] in margins(pane, grid) {
            if t >= grid[1] && b <= grid[3] {
                for band in self.bands.iter() {
                    let start = row_y(band.rows.start).clamp(t, b);
                    let end = row_y(band.rows.end).clamp(start, b);
                    if t < start {
                        fill([l, t, r, start], self.base);
                    }
                    if start < end {
                        fill([l, start, r, end], band.color);
                    }
                    t = end;
                    if t == b {
                        break;
                    }
                }
            }
            if t < b {
                fill([l, t, r, b], self.base);
            }
        }
    }
}

/// Matching edges represent the whole row for the margin vote. When they
/// differ, sample across the row so a narrow gutter can't outweigh the editor.
pub fn dominant(cols: u16, rows: u16, mut background: impl FnMut(usize, usize) -> u32) -> u32 {
    const SIDE: usize = 12;
    let (cols, rows) = (usize::from(cols), usize::from(rows));
    assert!(cols > 0 && rows > 0);
    let (nx, ny) = (cols.min(SIDE), rows.min(SIDE));
    let mut buffer = [0; SIDE * SIDE];
    let samples = &mut buffer[..nx * ny];
    for (j, row) in samples.chunks_exact_mut(nx).enumerate() {
        let y = (2 * j + 1) * rows / (2 * ny);
        let left = background(0, y);
        let right = background(cols - 1, y);
        if left == right {
            row.fill(left);
        } else {
            row[0] = left;
            row[nx - 1] = right;
            for i in 1..nx - 1 {
                row[i] = background((2 * i + 1) * cols / (2 * nx), y);
            }
        }
    }
    let first = samples[0];
    if samples.iter().all(|&color| color == first) {
        return first;
    }
    samples.sort_unstable();
    let mut best = first;
    let mut votes = 0;
    for group in samples.chunk_by(|a, b| a == b) {
        if group.len() > votes || (group.len() == votes && group[0] == first) {
            best = group[0];
            votes = group.len();
        }
    }
    best
}

/// Non-overlapping strips outside the grid, in [left, top, right, bottom]
/// coordinates. Clamp oversized grids to their pane during a resize.
pub fn margins<T: Ord + Copy>(
    [l, t, r, b]: [T; 4],
    [x0, y0, x1, y1]: [T; 4],
) -> impl Iterator<Item = [T; 4]> {
    let top = y0.clamp(t, b);
    let bottom = y1.clamp(t, b);
    [
        [l, t, r, top],
        [l, bottom, r, b],
        [l, top, x0.min(r), bottom],
        [x1.max(l), top, r, bottom],
    ]
    .into_iter()
    .filter(|[left, top, right, bottom]| left < right && top < bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_beats_gutter_status_and_command_line() {
        let mut reads = 0;
        let color = dominant(180, 32, |x, y| {
            reads += 1;
            match (x, y) {
                (_, 30..) => 0x212429,
                (0..35, _) => 0x252525,
                _ => 0x2c2e34,
            }
        });
        assert_eq!(color, 0x2c2e34);
        assert!(reads <= 144);
    }

    #[test]
    fn inset_diff_does_not_tint_the_sides_or_bottom() {
        const EDITOR: u32 = 0x2c2e34;
        const STATUS: u32 = 0x202329;
        // Neovim's floating diff covers most of the viewport but stops
        // before both edges. Its title and the status line are separate.
        for split in [false, true] {
            let colors = MarginColors::sample(88, 52, |x, y| match (x, y) {
                (_, 50) => STATUS,
                (28..=57, 4) => 0x41454f,
                (6..=42, 10..=45) if split => 0x53393e,
                (47..=85, 10..=45) if split => 0x394634,
                _ if split => EDITOR,
                (6..=85, 10..=38) => 0x394634,
                _ => EDITOR,
            });
            assert_eq!(colors.base, EDITOR);
            assert_eq!(
                &*colors.bands,
                &[Band {
                    rows: 50..51,
                    color: STATUS
                }]
            );
        }
    }

    #[test]
    fn small_views_vote_by_frequency() {
        assert_eq!(dominant(1, 1, |_, _| 42), 42);
        assert_eq!(dominant(2, 1, |x, _| [9, 2][x]), 9);
        assert_eq!(dominant(5, 1, |x, _| [9, 2, 1, 2, 3][x]), 2);
    }

    #[test]
    fn bands_require_matching_ends_and_ninety_percent_coverage() {
        let colors = MarginColors::sample(10, 10, |x, y| match (x, y) {
            (4, 0) | (9, 2) | (3..=4, 3) => 0,
            (_, 0..=3) => 1,
            (_, 4) => 2,
            _ => 0,
        });
        assert_eq!(colors.base, 0);
        assert_eq!(
            &*colors.bands,
            &[
                Band {
                    rows: 0..2,
                    color: 1
                },
                Band {
                    rows: 4..5,
                    color: 2
                },
            ]
        );
        let narrow = MarginColors::sample(9, 3, |x, y| u32::from(y == 1 && x != 1));
        assert!(narrow.bands.is_empty());
    }

    #[test]
    fn bands_fill_only_visible_sides_and_leave_top_and_bottom_alone() {
        let colors = MarginColors::sample(10, 5, |_, y| if y == 0 || y == 4 { 2 } else { 1 });
        let mut strips = Vec::new();
        colors.paint(
            [0, 0, 14, 14],
            [2, 2, 12, 12],
            |y| 2 + y * 2,
            |rect, color| strips.push((rect, color)),
        );
        assert_eq!(
            strips,
            [
                ([0, 0, 14, 2], 1),
                ([0, 12, 14, 14], 1),
                ([0, 2, 2, 4], 2),
                ([0, 4, 2, 10], 1),
                ([0, 10, 2, 12], 2),
                ([12, 2, 14, 4], 2),
                ([12, 4, 14, 10], 1),
                ([12, 10, 14, 12], 2),
            ]
        );
        strips.clear();
        colors.paint(
            [1, 3, 10, 8],
            [2, 2, 12, 12],
            |y| 2 + y * 2,
            |rect, color| strips.push((rect, color)),
        );
        assert_eq!(strips, [([1, 3, 2, 4], 2), ([1, 4, 2, 8], 1)]);
    }

    #[test]
    fn fill_only_the_space_outside_the_grid() {
        let pane = [1, 2, 9, 12];
        assert_eq!(margins(pane, pane).count(), 0);
        assert_eq!(margins(pane, [0, 0, 20, 20]).count(), 0);
        assert_eq!(
            margins(pane, [2, 3, 7, 9]).collect::<Vec<_>>(),
            [[1, 2, 9, 3], [1, 9, 9, 12], [1, 3, 2, 9], [7, 3, 9, 9]]
        );
    }
}
