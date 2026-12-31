//! Antialiased shapes sampled at pixel centers. Signed distances are in
//! physical pixels so a diagonal keeps its weight at different aspect ratios.
use super::Tile;

fn coverage(distance: f32) -> u8 {
    ((0.5 - distance).clamp(0., 1.) * 255.).round() as u8
}

impl Tile {
    pub(super) fn shape(&mut self, ch: char) {
        let (w, h) = (self.w as f32, self.h as f32);
        let (cx, cy) = (w / 2., h / 2.);
        let stroke = self.light as f32;
        let radius = cx.min(cy);
        let diag = w.hypot(h);
        let slant = w.hypot(cy);
        self.paint(|col, row| {
            let (x, y) = (col as f32 + 0.5, row as f32 + 0.5);
            let (dx, dy) = (x - cx, y - cy);
            let falling = (dx * h - dy * w) / diag;
            let rising = (dx * h + dy * w) / diag;
            let distance = match ch {
                '╱' | '\u{e0bb}' | '\u{e0bd}' => rising.abs() - stroke / 2.,
                '╲' | '\u{e0b9}' | '\u{e0bf}' => falling.abs() - stroke / 2.,
                '╳' => rising.abs().min(falling.abs()) - stroke / 2.,
                '◢' | '\u{e0ba}' => -rising,
                '◣' | '\u{e0b8}' => falling,
                '◤' | '\u{e0bc}' => rising,
                '◥' | '\u{e0be}' => -falling,
                '\u{e0b0}'..='\u{e0b3}' | '\u{e0d6}' | '\u{e0d7}' => {
                    let inset = match ch {
                        '\u{e0b0}' | '\u{e0b1}' | '\u{e0d7}' => w - x,
                        _ => x,
                    };
                    let edge = (dy.abs() * w - inset * cy) / slant;
                    match ch {
                        '\u{e0b1}' | '\u{e0b3}' => edge.abs() - stroke / 2.,
                        '\u{e0d6}' | '\u{e0d7}' => -edge,
                        _ => edge,
                    }
                }
                '◖' | '◗' | '\u{e0b4}'..='\u{e0b7}' => {
                    let u = match ch {
                        '◗' | '\u{e0b4}' | '\u{e0b5}' => x,
                        _ => w - x,
                    };
                    let edge = ((u / w).hypot(dy / cy) - 1.) * w.min(cy);
                    if matches!(ch, '\u{e0b5}' | '\u{e0b7}') {
                        (edge + stroke / 2.).abs() - stroke / 2.
                    } else {
                        edge
                    }
                }
                '●' => dx.hypot(dy) - radius,
                '◉' => {
                    let r = dx.hypot(dy);
                    let ring = (radius / 7.5).max(1.);
                    (r - radius * 2. / 3.).min((r - radius + ring / 2.).abs() - ring / 2.)
                }
                '○' | '◜'..='◡' => {
                    let width = if ch == '○' { 1. } else { stroke };
                    let ring = (dx.hypot(dy) - radius + width / 2.).abs() - width / 2.;
                    match ch {
                        '◜' => ring.max(dx).max(dy),
                        '◝' => ring.max(-dx).max(dy),
                        '◞' => ring.max(-dx).max(-dy),
                        '◟' => ring.max(dx).max(-dy),
                        '◠' => ring.max(dy),
                        '◡' => ring.max(-dy),
                        _ => ring,
                    }
                }
                _ => unreachable!(),
            };
            coverage(distance)
        });
    }
}
