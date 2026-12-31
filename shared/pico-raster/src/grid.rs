//! Position a whole-cell grid inside the space left by pane insets.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edge {
    pub inset: f32,
    // Part of the inset that can consume otherwise unused grid pixels.
    extra: f32,
}

impl Edge {
    pub fn new(padding: f32, safe: f32, divider: bool) -> Self {
        if divider {
            let inset = padding.max(safe);
            Self {
                inset,
                extra: inset - padding,
            }
        } else {
            Self {
                inset: padding + safe,
                extra: 0.,
            }
        }
    }
}

/// The layout has already reserved each edge's minimum. Reconstruct the
/// centered grid without the divider minimum, then shift it only as needed.
/// Work in device pixels so an odd spare pixel stays on the trailing edge.
pub fn origin(
    start: f32,
    available: f32,
    used: f32,
    scale: f32,
    [first, last]: [Edge; 2],
    cell: Option<f32>,
) -> f32 {
    let spare = ((available - used) * scale).round().max(0.);
    let leading = (first.extra * scale).round();
    let trailing = (last.extra * scale).round();
    let original = spare + leading + trailing;
    let mut offset = (original / 2.).floor() - leading;
    // If the minimum cost a whole cell, keep the reclaimed pixels away
    // from that divider. A fixed remote viewport doesn't drop cells.
    if let Some(pitch) = cell
        && original >= (pitch * scale).round()
    {
        if leading > 0. && trailing == 0. {
            offset = 0.;
        } else if trailing > 0. && leading == 0. {
            offset = spare;
        }
    }
    ((start * scale).round() + offset.clamp(0., spare)) / scale
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let grid = |a: Edge, b| origin(a.inset, available, used, 1., [a, b], Some(10.));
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
                Some(10.),
            );
            assert_eq!((x * scale).round(), expected);
        }
    }

    #[test]
    fn opposing_dividers_share_spare_space_and_respect_both_minima() {
        let edges = [Edge::new(0., 6., true), Edge::new(0., 2., true)];
        assert_eq!(origin(6., 101., 100., 1., edges, Some(10.)), 6.);
        assert_eq!(origin(6., 101., 80., 1., edges, None), 14.);
        assert_eq!(origin(6., 100., 100., 2., edges, Some(10.)), 6.);
    }
}
