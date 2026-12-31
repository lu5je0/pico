//! Solid box-drawing strokes live on the cell grid, not the font baseline.
//! A glyph is a set of left, right, up and down arms. Values are stroke
//! weights (0 absent, 1 light, 2 heavy), in Unicode order.
use super::Mask;
use std::collections::HashMap;

pub(super) fn arms(ch: char) -> Option<[usize; 4]> {
    const STRAIGHT: [[usize; 4]; 4] = [
        [1, 1, 0, 0],
        [2, 2, 0, 0],
        [0, 0, 1, 1],
        [0, 0, 2, 2], // ─━│┃
    ];
    #[rustfmt::skip]
    const JOINS: [[usize; 4]; 64] = [
        [0,1,0,1], [0,2,0,1], [0,1,0,2], [0,2,0,2], // ┌┍┎┏
        [1,0,0,1], [2,0,0,1], [1,0,0,2], [2,0,0,2], // ┐┑┒┓
        [0,1,1,0], [0,2,1,0], [0,1,2,0], [0,2,2,0], // └┕┖┗
        [1,0,1,0], [2,0,1,0], [1,0,2,0], [2,0,2,0], // ┘┙┚┛
        [0,1,1,1], [0,2,1,1], [0,1,2,1], [0,1,1,2], // ├┝┞┟
        [0,1,2,2], [0,2,2,1], [0,2,1,2], [0,2,2,2], // ┠┡┢┣
        [1,0,1,1], [2,0,1,1], [1,0,2,1], [1,0,1,2], // ┤┥┦┧
        [1,0,2,2], [2,0,2,1], [2,0,1,2], [2,0,2,2], // ┨┩┪┫
        [1,1,0,1], [2,1,0,1], [1,2,0,1], [2,2,0,1], // ┬┭┮┯
        [1,1,0,2], [2,1,0,2], [1,2,0,2], [2,2,0,2], // ┰┱┲┳
        [1,1,1,0], [2,1,1,0], [1,2,1,0], [2,2,1,0], // ┴┵┶┷
        [1,1,2,0], [2,1,2,0], [1,2,2,0], [2,2,2,0], // ┸┹┺┻
        [1,1,1,1], [2,1,1,1], [1,2,1,1], [2,2,1,1], // ┼┽┾┿
        [1,1,2,1], [1,1,1,2], [1,1,2,2], [2,1,2,1], // ╀╁╂╃
        [1,2,2,1], [2,1,1,2], [1,2,1,2], [2,2,2,1], // ╄╅╆╇
        [2,2,1,2], [2,1,2,2], [1,2,2,2], [2,2,2,2], // ╈╉╊╋
    ];
    #[rustfmt::skip]
    const ENDS: [[usize; 4]; 12] = [
        [1,0,0,0], [0,0,1,0], [0,1,0,0], [0,0,0,1], // ╴╵╶╷
        [2,0,0,0], [0,0,2,0], [0,2,0,0], [0,0,0,2], // ╸╹╺╻
        [1,2,0,0], [0,0,1,2], [2,1,0,0], [0,0,2,1], // ╼╽╾╿
    ];
    let i = ch as usize;
    match i {
        0x2500..=0x2503 => Some(STRAIGHT[i - 0x2500]),
        0x250c..=0x254b => Some(JOINS[i - 0x250c]),
        0x2574..=0x257f => Some(ENDS[i - 0x2574]),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Lines(HashMap<u64, Mask>);

impl Lines {
    pub(super) fn get(
        &mut self,
        ch: char,
        weights: [usize; 4],
        cell: impl FnOnce() -> (f32, f32, f32),
    ) -> &Mask {
        let (width, height, scale) = cell();
        let w = (width as usize).clamp(1, 4095);
        let h = (height as usize).clamp(1, 4095);
        let light = (scale.ceil() as usize).clamp(1, 255);
        // On fractional displays snap the two-point stroke independently:
        // at 5/3 scale the light and heavy strokes are 2 and 3 pixels.
        let heavy = ((scale * 2.).round() as usize).clamp(1, 511);
        // A disjoint atlas namespace. Neighboring cells in a scaled preview
        // can have different extents even at the same font size.
        let key = (1u64 << 63)
            | ((w as u64) << 36)
            | ((h as u64) << 24)
            | ((heavy as u64) << 15)
            | ((light as u64) << 7)
            | (ch as u64 & 127);
        if self.0.len() >= 512 {
            self.0.clear();
        }
        self.0.entry(key).or_insert_with(|| {
            let [l, r, u, d] = weights.map(|i| [0, light, heavy][i]);
            let (cx, cy) = (w / 2, h / 2);
            // Cropping the ink keeps a full-height thin line cheap in the atlas.
            let x0 = if l > 0 {
                0
            } else {
                cx.saturating_sub(u.max(d) / 2)
            };
            let x1 = if r > 0 {
                w
            } else {
                (cx + u.max(d).div_ceil(2)).min(w)
            };
            let y0 = if u > 0 {
                0
            } else {
                cy.saturating_sub(l.max(r) / 2)
            };
            let y1 = if d > 0 {
                h
            } else {
                (cy + l.max(r).div_ceil(2)).min(h)
            };
            let width = x1 - x0;
            let mut alpha = Vec::with_capacity(width * (y1 - y0));
            for y in y0..y1 {
                for x in x0..x1 {
                    let vertical = if y < cy { u } else { d };
                    let horizontal = if x < cx { l } else { r };
                    let inside = |pos: usize, center: usize, n: usize| {
                        pos + n / 2 >= center && pos < center + n.div_ceil(2)
                    };
                    // Extend the horizontal arm through the vertical stroke
                    // at corners to avoid a missing quadrant at the bend.
                    let bend = if l == 0 || r == 0 {
                        l.max(r)
                    } else {
                        horizontal
                    };
                    let ink = inside(x, cx, vertical)
                        || inside(y, cy, horizontal)
                        || (inside(x, cx, u.max(d)) && inside(y, cy, bend));
                    alpha.push(if ink { 255 } else { 0 });
                }
            }
            Mask {
                key,
                left: x0 as i32,
                top: y0 as i32,
                width,
                alpha,
                advance: w as f32,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Rasterizer, bundled};

    #[test]
    fn guides_are_solid_and_end_at_cell_boundaries() {
        let mut r = Rasterizer::default();
        for (w, h) in [(17, 37), (19, 41), (18, 40), (19, 40)] {
            r.resize(31., h as f32);
            for style in 0..4 {
                let cell = || (w as f32, h as f32, 2.);
                let v = r.cell_glyph(bundled, '│', style, cell).unwrap().unwrap();
                assert_eq!(
                    (v.left, v.top, v.width, v.height()),
                    (w / 2 - 1, 0, 2, h as usize)
                );
                assert!(v.alpha.iter().all(|&a| a == 255));
                let b = r.cell_glyph(bundled, '─', style, cell).unwrap().unwrap();
                assert_eq!(
                    (b.left, b.top, b.width, b.height()),
                    (0, h / 2 - 1, w as usize, 2)
                );
                assert!(b.alpha.iter().all(|&a| a == 255));
            }
        }
    }

    #[test]
    fn fractional_scale_snaps_strokes_independently() {
        let mut r = Rasterizer::default();
        r.resize(27.77778, 37.);
        for (ch, w) in [('│', 2), ('┃', 3)] {
            let m = r
                .cell_glyph(bundled, ch, 0, || (17., 37., 5. / 3.))
                .unwrap()
                .unwrap();
            assert_eq!((m.left, m.width, m.height()), (7, w, 37));
        }
    }

    #[test]
    fn junctions_are_closed_and_tile_keys_track_grid_changes() {
        let mut r = Rasterizer::default();
        r.resize(31., 41.);
        let mut keys = std::collections::HashSet::new();
        for (w, h, scale) in [
            (19., 41., 2.),
            (19., 40., 2.),
            (18., 41., 2.),
            (19., 41., 1.),
        ] {
            for ch in '─'..='╿' {
                let Some(weights) = super::arms(ch) else {
                    continue;
                };
                let m = r
                    .cell_glyph(bundled, ch, 0, || (w, h, scale))
                    .unwrap()
                    .unwrap();
                assert!(keys.insert(m.key));
                let (x, y) = (m.left as usize, m.top as usize);
                assert!(x + m.width <= w as usize && y + m.height() <= h as usize);
                let mut edges = [0; 4];
                for (i, &v) in m.alpha.iter().enumerate() {
                    if v == 0 {
                        continue;
                    }
                    assert_eq!(v, 255);
                    let (px, py) = (x + i % m.width, y + i / m.width);
                    for (n, touch) in [px == 0, px + 1 == w as usize, py == 0, py + 1 == h as usize]
                        .into_iter()
                        .enumerate()
                    {
                        edges[n] += touch as usize;
                    }
                }
                assert_eq!(edges, weights.map(|n| n * scale as usize), "{ch}");
                if ch == '┌' {
                    let ink = |x: usize, y: usize| m.alpha[y * m.width + x] == 255;
                    assert!(ink(0, 0) && ink(m.width - 1, 0) && ink(0, m.height() - 1));
                    assert!(!ink(m.width - 1, m.height() - 1));
                }
            }
        }
        let pipe = r
            .cell_glyph(bundled, '|', 0, || unreachable!())
            .unwrap()
            .unwrap();
        assert!(pipe.height() < 41 && pipe.top > 0);
    }
}
