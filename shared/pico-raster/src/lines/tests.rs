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
fn rounded_corners_join_the_exact_pixels_of_horizontal_and_vertical_strokes() {
    let mut raster = Rasterizer::default();
    for (w, h, scale) in [
        (9, 19, 1.),
        (14, 30, 5. / 3.),
        (17, 37, 2.),
        (18, 38, 2.),
        (25, 55, 3.),
    ] {
        raster.resize(14. * scale, h as f32);
        let mut pixels = |ch, style| {
            let mask = raster
                .cell_glyph(bundled, ch, style, || (w as f32, h as f32, scale))
                .unwrap()
                .unwrap();
            let mut cell = vec![0; w * h];
            for (row, ink) in mask.alpha.chunks_exact(mask.width).enumerate() {
                let start = (mask.top as usize + row) * w + mask.left as usize;
                cell[start..start + ink.len()].copy_from_slice(ink);
            }
            cell
        };
        let horizontal = pixels('─', 0);
        let vertical = pixels('│', 0);
        for (ch, right, down) in [
            ('╭', true, true),
            ('╮', false, true),
            ('╯', false, false),
            ('╰', true, false),
        ] {
            for style in 0..4 {
                let arc = pixels(ch, style);
                assert!(arc.iter().any(|&a| a > 0 && a < 255));
                let x = if right { w - 1 } else { 0 };
                let y = if down { h - 1 } else { 0 };
                for row in 0..h {
                    let i = row * w + x;
                    assert_eq!(arc[i], horizontal[i], "{ch} {w}×{h} row {row}");
                }
                assert_eq!(&arc[y * w..(y + 1) * w], &vertical[..w], "{ch} {w}×{h}");
            }
        }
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
                let (px, py) = (x + i % m.width, y + i / m.width);
                if !matches!(ch, '╭'..='╰') {
                    assert_eq!(v, 255);
                }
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

#[test]
fn grid_masks_have_distinct_keys_and_never_load_a_font() {
    let mut raster = Rasterizer::default();
    let symbols: Vec<_> = super::GRID_SYMBOL_RANGES
        .iter()
        .cloned()
        .flatten()
        .collect();
    assert_eq!(symbols.len(), 449);
    for ch in ['A', '汉', '◆', '\u{2900}', '\u{e0c0}'] {
        assert!(!super::is_grid_symbol(ch));
    }
    let mut keys = std::collections::HashSet::new();
    for (w, h, scale) in [
        (9, 19, 1.),
        (14, 30, 5. / 3.),
        (17, 37, 2.),
        (18, 37, 2.),
        (25, 55, 3.),
    ] {
        for &ch in &symbols {
            let m = raster
                .cell_glyph(
                    |_| panic!("font requested"),
                    ch,
                    0,
                    || (w as f32, h as f32, scale),
                )
                .unwrap()
                .unwrap();
            assert!(keys.insert(m.key), "{ch:?}");
            assert!(m.left as usize + m.width <= w && m.top as usize + m.height() <= h);
            assert_eq!(m.alpha.iter().any(|&a| a != 0), ch != '\u{2800}', "{ch:?}");
        }
    }
}

#[test]
fn double_and_mixed_lines_join_on_the_same_pixels() {
    let mut lines = super::Lines::default();
    for (w, h, scale) in [
        (9, 19, 1.),
        (14, 30, 5. / 3.),
        (17, 37, 2.),
        (18, 38, 2.),
        (25, 55, 3.),
    ] {
        let mut pixels = |ch| lines.get(ch, || (w as f32, h as f32, scale)).alpha.clone();
        let horizontal = pixels('═');
        let vertical = pixels('║');
        for (ch, sides) in [
            ('╔', [false, true, false, true]),
            ('╗', [true, false, false, true]),
            ('╚', [false, true, true, false]),
            ('╝', [true, false, true, false]),
            ('╠', [false, true, true, true]),
            ('╣', [true, false, true, true]),
            ('╦', [true, true, false, true]),
            ('╩', [true, true, true, false]),
            ('╬', [true; 4]),
        ] {
            for offset in 0..3 {
                let ch = char::from_u32(ch as u32 - offset).unwrap();
                let ink = pixels(ch);
                let stroke = scale.ceil() as usize;
                let center =
                    |i: usize, len| i + stroke / 2 >= len / 2 && i < len / 2 + stroke.div_ceil(2);
                for (side, x) in [(0, 0), (1, w - 1)] {
                    for y in 0..h {
                        let i = y * w + x;
                        let on = if offset == 1 {
                            center(y, h)
                        } else {
                            horizontal[i] != 0
                        };
                        assert_eq!(ink[i] != 0, sides[side] && on, "{ch} at {x},{y}");
                    }
                }
                for (side, y) in [(2, 0), (3, h - 1)] {
                    for x in 0..w {
                        let i = y * w + x;
                        let on = if offset == 2 {
                            center(x, w)
                        } else {
                            vertical[i] != 0
                        };
                        assert_eq!(ink[i] != 0, sides[side] && on, "{ch} at {x},{y}");
                    }
                }
            }
        }
        for ch in ['╬', '╪', '╫'] {
            assert_eq!(pixels(ch)[h / 2 * w + w / 2] != 0, ch != '╬');
        }
    }
}

#[test]
fn blocks_and_separators_share_the_same_cut() {
    let mut lines = super::Lines::default();
    for (w, h) in [(9, 19), (14, 30), (17, 37), (24, 49), (25, 55)] {
        let mut pixels = |ch| lines.get(ch, || (w as f32, h as f32, 2.)).alpha.clone();
        for (a, b) in [
            ('▀', '▄'),
            ('▌', '▐'),
            ('▚', '▞'),
            ('░', '▓'),
            ('◢', '◤'),
            ('◣', '◥'),
            ('\u{e0b0}', '\u{e0d7}'),
            ('\u{e0b2}', '\u{e0d6}'),
        ] {
            for (p, q) in pixels(a).into_iter().zip(pixels(b)) {
                assert!((p as i16 + q as i16 - 255).abs() <= 1, "{a} {b}");
            }
        }
        let mut last = 0;
        for ch in '▁'..='█' {
            let area = pixels(ch).into_iter().filter(|&a| a == 255).count();
            assert!(area > last);
            last = area;
        }
        assert_eq!(last, w * h);
        for (a, b) in [
            ('\u{e0b0}', '\u{e0b2}'),
            ('\u{e0b1}', '\u{e0b3}'),
            ('◖', '◗'),
            ('╱', '╲'),
        ] {
            let mut mirror = pixels(a);
            for row in mirror.chunks_exact_mut(w) {
                row.reverse();
            }
            assert_eq!(mirror, pixels(b));
        }
    }
}

#[test]
fn braille_keeps_the_eight_unicode_dot_positions() {
    let mut lines = super::Lines::default();
    for code in 0x2800..=0x28ff {
        let mask = lines.get(char::from_u32(code).unwrap(), || (17., 37., 2.));
        for (bit, (x, y)) in [
            (2, 3),
            (2, 12),
            (2, 21),
            (10, 3),
            (10, 12),
            (10, 21),
            (2, 30),
            (10, 30),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(mask.alpha[y * 17 + x] != 0, code & (1 << bit) != 0);
        }
        assert_eq!(
            mask.alpha.iter().filter(|&&p| p > 0).count(),
            16 * (code as u8).count_ones() as usize
        );
    }
}
