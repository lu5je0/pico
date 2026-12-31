//! Terminal margins use cell backgrounds before cursor and selection overlays.

/// Sample the centers of evenly spaced blocks. A wide status bar or gutter
/// gets only its share of the vote. On a tie prefer the first sampled color.
pub fn dominant(cols: u16, rows: u16, mut background: impl FnMut(usize, usize) -> u32) -> u32 {
    const SIDE: usize = 12;
    let (cols, rows) = (usize::from(cols), usize::from(rows));
    assert!(cols > 0 && rows > 0);
    let (nx, ny) = (cols.min(SIDE), rows.min(SIDE));
    let mut samples = [0; SIDE * SIDE];
    let mut count = 0;
    for j in 0..ny {
        let y = (2 * j + 1) * rows / (2 * ny);
        for i in 0..nx {
            let x = (2 * i + 1) * cols / (2 * nx);
            samples[count] = background(x, y);
            count += 1;
        }
    }
    let first = samples[0];
    let samples = &mut samples[..count];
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
    fn small_views_vote_by_frequency() {
        assert_eq!(dominant(1, 1, |_, _| 42), 42);
        assert_eq!(dominant(2, 1, |x, _| [9, 2][x]), 9);
        assert_eq!(dominant(5, 1, |x, _| [9, 2, 1, 2, 3][x]), 2);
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
