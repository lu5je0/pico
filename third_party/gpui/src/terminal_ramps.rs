//! The terminal atlas is A8 and sampled on physical pixel boundaries.
//! Cache src-over RGBA for repeated ink/paper pairs only. Both desktop
//! shaders compute the same transfer function directly for other colors.
use std::sync::LazyLock;

type Ramp = [[u16; 4]; 256];
type Pair = (u32, u32);
const CAPACITY: usize = 16;
const NEW_PER_FRAME: usize = 8;
pub(crate) const DIRECT: u32 = 0xff000000;

#[derive(Default)]
pub(crate) struct TerminalRamps {
    keys: Vec<Pair>,
    rows: Vec<Ramp>,
    candidates: [u64; 32],
    remapped: [u32; CAPACITY],
    last: Option<(Pair, u32)>,
    used: u16,
    built: usize,
}

impl TerminalRamps {
    pub fn clear(&mut self) {
        self.last = None;
        self.used = 0;
        self.built = 0;
        self.candidates.fill(0);
        self.remapped.fill(0);
    }

    // Preserve slot numbers when the first visible color changes (e.g. a
    // scroll). The GPU can then reuse entire rows without rewriting sprites.
    // Scenes alternate, so reconcile only when the palette actually changed.
    pub fn align(&mut self, prev: &Self) {
        debug_assert_eq!(self.used, 0);
        if self.keys != prev.keys && prev.used != 0 {
            self.keys.clone_from(&prev.keys);
            self.rows.clone_from(&prev.rows);
        }
    }

    pub fn slot(&mut self, ink: u32, paper: u32) -> u32 {
        let key = (ink & 0xffffff, paper & 0xffffff);
        if let Some((prev, slot)) = self.last
            && prev == key
        {
            return slot;
        }
        let slot = if let Some(index) = self.keys.iter().position(|&k| k == key) {
            index
        } else {
            if self.used == u16::MAX || self.built == NEW_PER_FRAME {
                return DIRECT | key.1;
            }
            // A single-use gradient must never generate one table per glyph.
            // Hash collisions affect admission only, never color selection.
            let tag = (u64::from(key.0) << 24 | u64::from(key.1)) + 1;
            let index = (tag.wrapping_mul(0x9e3779b97f4a7c15) >> 59) as usize;
            if std::mem::replace(&mut self.candidates[index], tag) != tag {
                return DIRECT | key.1;
            }
            let n = self.used.trailing_ones() as usize;
            if n == self.keys.len() {
                self.keys.push(key);
                self.rows.push(build(key));
            } else {
                self.keys[n] = key;
                self.rows[n] = build(key);
            }
            self.built += 1;
            n
        };
        self.used |= 1 << slot;
        let id = slot as u32 + 1;
        self.last = Some((key, id));
        id
    }

    pub fn replay(&mut self, prev: &Self, slot: &mut u32) {
        if (1..DIRECT).contains(slot) {
            *slot = self.remap(prev, *slot);
        }
    }

    pub fn remap(&mut self, prev: &Self, slot: u32) -> u32 {
        // A scene replays from exactly one prior frame. Active slots never
        // move during this frame; direct colors can still be admitted later.
        let i = slot as usize - 1;
        if self.remapped[i] != 0 {
            return self.remapped[i];
        }
        let (ink, paper) = prev.keys[i];
        let current = self.slot(ink, paper);
        if current < DIRECT {
            self.remapped[i] = current;
        }
        current
    }

    pub fn data(&self) -> &[[u16; 4]] {
        // A storage binding must have a nonzero size even in UI-only frames.
        if self.used == 0 {
            return &[[0; 4]];
        }
        self.rows[..CAPACITY - self.used.leading_zeros() as usize].as_flattened()
    }
}

fn build((ink, paper): Pair) -> Ramp {
    static MASK: LazyLock<[f32; 256]> =
        LazyLock::new(|| std::array::from_fn(|i| (i as f32 / 255.).powf(1. / 1.7)));
    static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
        std::array::from_fn(|i| {
            let x = i as f32 / 255.;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let rgb = |c: u32| {
        [
            (c >> 16) as usize,
            (c >> 8 & 255) as usize,
            (c & 255) as usize,
        ]
    };
    let fg = rgb(ink).map(|c| LINEAR[c]);
    let bg = rgb(paper).map(|c| LINEAR[c]);
    let base = rgb(paper).map(|c| c as f32 / 255.);
    let weight =
        0.5 * (1. + 0.2126 * (bg[0] - fg[0]) + 0.7152 * (bg[1] - fg[1]) + 0.0722 * (bg[2] - fg[2]));
    let mask = &*MASK;
    std::array::from_fn(|i| {
        if i == 0 {
            return [0; 4];
        }
        let t = i as f32 / 255.;
        let a = (1.3 * (t + (mask[i] - t) * weight)).min(1.);
        if a == 1. {
            let [r, g, b] = rgb(ink).map(|c| c as u16 * 257);
            return [r, g, b, 65535];
        }
        // Compensate for src-over in the sRGB swapchain without making
        // partially covered pixels opaque over images or adjacent glyphs.
        let mut opacity = a;
        let mut delta = [0.; 3];
        for k in 0..3 {
            let v = bg[k] + (fg[k] - bg[k]) * a;
            let value = if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            delta[k] = value - base[k];
            opacity = opacity.max(delta[k] / (1. - base[k]).max(1e-5));
        }
        let opacity = opacity.min(1.);
        let pack = |v: f32| (v * 65535. + 0.5) as u16;
        [
            pack(base[0] + delta[0] / opacity),
            pack(base[1] + delta[1] / opacity),
            pack(base[2] + delta[2] / opacity),
            pack(opacity),
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn palette_replay_and_recycling() {
        let mut prev = TerminalRamps::default();
        assert_eq!(prev.slot(0xffffff, 0), DIRECT);
        assert_eq!(prev.slot(0xffffff, 0), 1);
        assert_eq!(prev.slot(0, 0xffffff), DIRECT | 0xffffff);
        assert_eq!(prev.slot(0, 0xffffff), 2);
        assert_eq!(prev.slot(0xffffff, 0), 1);
        assert_eq!(prev.data()[0], [0; 4]);
        assert_eq!(prev.data()[255], [65535; 4]);
        assert_eq!(prev.data()[511], [0, 0, 0, 65535]);
        let mut next = TerminalRamps::default();
        assert_eq!(next.remap(&prev, 2), DIRECT | 0xffffff);
        assert_eq!(next.remap(&prev, 2), 1);
        assert_eq!(next.data(), &prev.data()[256..]);
        prev.clear();
        assert_eq!(prev.data().len(), 1);
        assert_eq!(prev.slot(0, 0xffffff), 2);
        assert_eq!(&prev.data()[256..], next.data());
        next.clear();
        next.align(&prev);
        assert_eq!(next.slot(0, 0xffffff), 2);
        assert_eq!(next.remap(&prev, 1), 1);
        assert_eq!(next.data(), prev.data());
    }

    #[test]
    fn gradients_and_palette_churn_are_bounded() {
        let mut ramps = TerminalRamps::default();
        for i in 0..3600 {
            assert_eq!(ramps.slot(i, i + 1), DIRECT | (i + 1));
        }
        assert_eq!(ramps.built, 0);
        for frame in 0..4 {
            ramps.clear();
            for i in 0..100 {
                let c = frame * 100 + i;
                ramps.slot(c, 0);
                let slot = ramps.slot(c, 0);
                if slot < DIRECT {
                    assert_eq!(ramps.keys[slot as usize - 1], (c, 0));
                }
            }
            assert!(ramps.built <= NEW_PER_FRAME);
            assert!(ramps.rows.len() <= CAPACITY);
        }
    }
}
