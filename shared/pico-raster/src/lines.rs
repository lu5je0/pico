//! Grid-aligned terminal symbols, independent of the text face and baseline.
mod blocks;
mod shapes;
use super::Mask;
use std::collections::HashMap;

/// Atlas clients need the same set of size-dependent masks as the rasterizer.
pub const GRID_SYMBOL_RANGES: &[std::ops::RangeInclusive<char>] = &[
    '─'..='▟',
    '◉'..='◉',
    '○'..='○',
    '●'..='●',
    '◖'..='◗',
    '◜'..='◥',
    '\u{2800}'..='\u{28ff}',
    '\u{e0b0}'..='\u{e0bf}',
    '\u{e0d6}'..='\u{e0d7}',
];

#[inline]
pub(super) fn is_grid_symbol(ch: char) -> bool {
    ch >= '─' && GRID_SYMBOL_RANGES.iter().any(|range| range.contains(&ch))
}

// Stroke weights in left, right, up, down order (0 absent, 1 light, 2 heavy).
fn arms(ch: char) -> Option<[usize; 4]> {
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
        0x256d..=0x2570 => Some(JOINS[[0, 4, 12, 8][i - 0x256d]]), // ╭╮╯╰
        0x2574..=0x257f => Some(ENDS[i - 0x2574]),
        _ => None,
    }
}

// Measure from the outside corner of the cropped mask. Mirroring this
// coordinate keeps all four bends on the same pixel edges as ─ and │.
fn corner_alpha(x: usize, y: usize, radius: f32, stroke: usize) -> u8 {
    let half = stroke as f32 * 0.5;
    let x = x as f32 + 0.5 - half;
    let y = y as f32 + 0.5 - half;
    let distance = if x.max(y) >= radius {
        x.min(y).abs()
    } else {
        ((radius - x).hypot(radius - y) - radius).abs()
    };
    ((half + 0.5 - distance).clamp(0., 1.) * 255.).round() as u8
}

#[derive(Default)]
pub(super) struct Lines(HashMap<u64, Mask>);

impl Lines {
    pub(super) fn get(&mut self, ch: char, cell: impl FnOnce() -> (f32, f32, f32)) -> &Mask {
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
            | ((w as u64) << 50)
            | ((h as u64) << 38)
            | ((heavy as u64) << 29)
            | ((light as u64) << 21)
            | ch as u64;
        if self.0.len() >= 512 && !self.0.contains_key(&key) {
            self.0.clear();
        }
        self.0.entry(key).or_insert_with(|| {
            let Some(weights) = arms(ch) else {
                let mut tile = Tile {
                    w,
                    h,
                    light,
                    heavy,
                    pixels: vec![0; w * h],
                };
                match ch {
                    '┄'..='┋' | '╌'..='╏' => tile.dashes(ch),
                    '═'..='╬' => tile.double(ch),
                    '▀'..='▟' => tile.block(ch),
                    '\u{2800}'..='\u{28ff}' => tile.braille(ch as u8),
                    _ => tile.shape(ch),
                }
                return Mask {
                    key,
                    left: 0,
                    top: 0,
                    width: w,
                    alpha: tile.pixels,
                    advance: w as f32,
                };
            };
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
            // Leave at least one straight pixel before the next cell.
            let rounded = matches!(ch, '╭'..='╰');
            let radius = (w.min(h) / 2).saturating_sub(1) as f32;
            for y in y0..y1 {
                for x in x0..x1 {
                    if rounded {
                        let dx = if r > 0 { x - x0 } else { x1 - 1 - x };
                        let dy = if d > 0 { y - y0 } else { y1 - 1 - y };
                        alpha.push(corner_alpha(dx, dy, radius, light));
                        continue;
                    }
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

struct Tile {
    w: usize,
    h: usize,
    light: usize,
    heavy: usize,
    pixels: Vec<u8>,
}

impl Tile {
    fn rect(&mut self, left: i32, top: i32, right: i32, bottom: i32) {
        let l = left.clamp(0, self.w as i32) as usize;
        let r = right.clamp(l as i32, self.w as i32) as usize;
        for y in top.max(0)..bottom.min(self.h as i32) {
            let i = y as usize * self.w;
            self.pixels[i + l..i + r].fill(255);
        }
    }

    fn paint(&mut self, alpha: impl Fn(usize, usize) -> u8) {
        for (y, row) in self.pixels.chunks_exact_mut(self.w).enumerate() {
            for (x, pixel) in row.iter_mut().enumerate() {
                *pixel = alpha(x, y);
            }
        }
    }

    fn dashes(&mut self, ch: char) {
        let count = match ch {
            '┄'..='┇' => 3,
            '┈'..='┋' => 4,
            _ => 2,
        };
        let vertical = ch as u32 & 2 != 0;
        let stroke = if ch as u32 & 1 == 0 {
            self.light
        } else {
            self.heavy
        } as i32;
        let (len, span) = if vertical {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        let start = (span / 2) as i32 - stroke / 2;
        // Center a gap on the cell boundary. Keep all full dashes the same length.
        let period = (len / count).max(1);
        let gap = len / 8;
        for pos in (gap.div_ceil(2)..len).step_by(period) {
            let a = pos as i32;
            let b = (pos + period - gap) as i32;
            if vertical {
                self.rect(start, a, start + stroke, b);
            } else {
                self.rect(a, start, b, start + stroke);
            }
        }
    }

    fn double(&mut self, ch: char) {
        // Each triple has a double horizontal, a double vertical, then both.
        let (horizontal, vertical, double_h, double_v) = match ch {
            '═' => ([true; 2], [false; 2], true, false),
            '║' => ([false; 2], [true; 2], false, true),
            _ => {
                let n = ch as usize - '╒' as usize;
                let [l, r, u, d] =
                    arms(['┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼'][n / 3]).unwrap();
                ([l != 0, r != 0], [u != 0, d != 0], n % 3 != 1, n % 3 != 0)
            }
        };
        let gap = (self.light + self.heavy).div_ceil(2);
        let offset = |len: usize, double| {
            if double {
                gap.min((len / 2).saturating_sub(self.light / 2)) as i32
            } else {
                0
            }
        };
        let dx = offset(self.w, double_v);
        let dy = offset(self.h, double_h);
        self.rails(false, horizontal, vertical, dy, dx);
        self.rails(true, vertical, horizontal, dx, dy);
    }

    // Work along one axis, transposing for vertical strokes. In a double bend
    // the inner rails stop at the near intersection, the outer rails go past
    // the center to the far intersection. A mixed crossing stays continuous.
    fn rails(&mut self, transpose: bool, arms: [bool; 2], cross: [bool; 2], gap: i32, other: i32) {
        let (len, span) = if transpose {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        let center = (len / 2) as i32;
        let stroke = self.light as i32;
        for (i, shift) in [-gap, gap].into_iter().enumerate() {
            if gap == 0 && i == 1 {
                break;
            }
            let near = if gap == 0 {
                cross == [true; 2] && arms != [true; 2]
            } else {
                cross[i]
            };
            let offset = if near { -other } else { other };
            let a = (span / 2) as i32 + shift - stroke / 2;
            let mut line = |l, r| {
                if transpose {
                    self.rect(a, l, a + stroke, r);
                } else {
                    self.rect(l, a, r, a + stroke);
                }
            };
            if arms[0] {
                line(0, center + offset + (stroke + 1) / 2);
            }
            if arms[1] {
                line(center - offset - stroke / 2, len as i32);
            }
        }
    }
}

#[cfg(test)]
mod tests;
