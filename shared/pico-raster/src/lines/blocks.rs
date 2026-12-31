//! Integer partitions of a cell. Adjacent pieces share the same cut even
//! when the cell width or height is not divisible by eight.
use super::Tile;

fn eighth(len: usize, part: usize) -> i32 {
    // Distribute remainder pixels near the middle before widening edge bars.
    const ORDER: [usize; 8] = [3, 4, 2, 5, 6, 1, 7, 0];
    let extra = ORDER[..len % 8].iter().filter(|&&i| i < part).count();
    (len / 8 * part + extra) as i32
}

impl Tile {
    pub(super) fn block(&mut self, ch: char) {
        let (w, h) = (self.w as i32, self.h as i32);
        match ch {
            '█' => self.pixels.fill(255),
            '▀' => self.rect(0, 0, w, eighth(self.h, 4).max(1)),
            '▁'..='▇' => {
                let top = eighth(self.h, '█' as usize - ch as usize);
                self.rect(0, top.min(h - 1), w, h);
            }
            '▉'..='▏' => {
                let right = eighth(self.w, '▐' as usize - ch as usize);
                self.rect(0, 0, right.max(1), h);
            }
            '▐' => self.rect(eighth(self.w, 4).min(w - 1), 0, w, h),
            '▔' => self.rect(0, 0, w, eighth(self.h, 1).max(1)),
            '▕' => self.rect(eighth(self.w, 7).min(w - 1), 0, w, h),
            '░'..='▓' => self.shade(ch),
            '▖'..='▟' => {
                // Low to high bits: top left, top right, bottom left, bottom right.
                let quadrants = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][ch as usize - '▖' as usize];
                let (cx, cy) = (self.w / 2, self.h / 2);
                self.paint(|x, y| {
                    let bit = usize::from(x >= cx) + 2 * usize::from(y >= cy);
                    if quadrants & (1 << bit) != 0 { 255 } else { 0 }
                });
            }
            _ => unreachable!(),
        }
    }

    fn shade(&mut self, ch: char) {
        // Keep the checkerboard phase continuous across odd-sized cells.
        let (w, h) = (self.w, self.h);
        let step = (w / 12).max(1);
        let nx = (w / step / 2 * 2).max(2);
        let ny = (h / step / 2 * 2).max(2);
        self.paint(|x, y| {
            let col = x * nx / w;
            let row = y * ny / h;
            // Continue the stipple on leftover pixels at lower intensity.
            // A constant alpha would draw a stripe at each cell boundary.
            let extra_x = x >= (col * w).div_ceil(nx) + step;
            let extra_y = y >= (row * h).div_ceil(ny) + step;
            if extra_x || extra_y {
                let even = (if extra_x { row } else { col }) % 2 == 0;
                let dot = if even { 70 } else { 0 };
                return match ch {
                    '░' => dot,
                    '▒' => {
                        if even {
                            120
                        } else {
                            30
                        }
                    }
                    _ => 255 - dot,
                };
            }
            let light = row % 2 == 0 && col % 2 == 0;
            let ink = match ch {
                '░' => light,
                '▒' => (col + row) % 2 == 0,
                _ => !light,
            };
            if ink { 255 } else { 0 }
        });
    }

    pub(super) fn braille(&mut self, bits: u8) {
        // Unicode numbers the top three dots down each column, then dots 7–8.
        let dot = |len: usize, count: usize, i: usize| {
            let size = (len / (2 * count)).max(1);
            // Distribute leftover pixels across gaps, keeping dot sizes uniform.
            let extra = len.saturating_sub(2 * count * size);
            let gap = size + extra / count;
            let larger = extra % count;
            let first = (gap + usize::from(larger > 0)) / 2;
            let start = first + i * (size + gap) + i.min(larger.saturating_sub(1));
            (start as i32, (start + size) as i32)
        };
        for (row, pair) in [[0, 3], [1, 4], [2, 5], [6, 7]].into_iter().enumerate() {
            let (top, bottom) = dot(self.h, 4, row);
            for (col, bit) in pair.into_iter().enumerate() {
                if bits & (1 << bit) != 0 {
                    let (left, right) = dot(self.w, 2, col);
                    self.rect(left, top, right, bottom);
                }
            }
        }
    }
}
