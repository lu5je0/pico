//! Terminal foreground data has a longer lifetime than GPUI's transient UI.
//! Rows are immutable. The frame only orders them and supplies vertical offsets.
use crate::{
    AtlasTextureId, MonochromeSprite,
    terminal_ramps::{DIRECT, TerminalRamps},
};
use collections::FxHashMap;
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone)]
pub(crate) struct Row {
    pub order: u32,
    pub operation: usize,
    pub texture: AtlasTextureId,
    id: u64,
    glyphs: Arc<Vec<MonochromeSprite>>,
    dy: i32,
    slots: u32,
}

impl Row {
    pub fn new(glyphs: Vec<MonochromeSprite>, slots: u32) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            order: glyphs[0].order,
            operation: 0,
            texture: glyphs[0].tile.texture_id,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            glyphs: Arc::new(glyphs),
            dy: 0,
            slots,
        }
    }

    pub fn replay(
        &self,
        order: u32,
        dy: i32,
        ramps: &mut TerminalRamps,
        prev: &TerminalRamps,
    ) -> Self {
        // The lookup palette is frame-local. Only rebuild a row when one
        // of its actual entries moved. Direct RGB colors need no remapping.
        let mut bits = self.slots;
        while bits != 0 {
            let slot = bits.trailing_zeros() + 1;
            if ramps.remap(prev, slot) != slot {
                let mut glyphs = self.glyphs.as_ref().clone();
                let mut slots = 0;
                for glyph in &mut glyphs {
                    ramps.replay(prev, &mut glyph.text_background);
                    slots |= slot_bit(glyph.text_background);
                }
                return Self {
                    order,
                    dy: self.dy + dy,
                    ..Self::new(glyphs, slots)
                };
            }
            bits &= bits - 1;
        }
        Self {
            order,
            dy: self.dy + dy,
            ..self.clone()
        }
    }
}

pub(crate) fn slot_bit(slot: u32) -> u32 {
    if (1..DIRECT).contains(&slot) {
        1 << (slot - 1)
    } else {
        0
    }
}

// Each 16-instance draw block maps to a persistent slot. The shader clips
// unused lanes in a row's last block. All rows sharing an atlas draw together.
pub(crate) const LANES: usize = 16;
pub(crate) type Block = [u32; 4];

#[derive(Default)]
pub(crate) struct Grid {
    pub blocks: Vec<Block>,
    last: Vec<Block>,
    ranges: Vec<usize>,
    live: FxHashMap<u64, Range<usize>>,
    previous: FxHashMap<u64, Range<usize>>,
    free: Vec<u32>,
    capacity: usize,
}
impl Grid {
    pub fn batch(&self, rows: Range<usize>) -> &[Block] {
        &self.blocks[self.ranges[rows.start]..self.ranges[rows.end]]
    }

    /// # Safety
    /// `mapped` must return a writable, coherent mapping of the allocated
    /// size. The previous submission using this buffer must be complete.
    pub unsafe fn upload<B>(
        &mut self,
        rows: &[Row],
        buffer: &mut Option<B>,
        mut allocate: impl FnMut(Option<B>, usize) -> B,
        mapped: impl Fn(&B) -> *mut u8,
    ) {
        let address =
            std::cell::Cell::new(buffer.as_ref().map(&mapped).unwrap_or(std::ptr::null_mut()));
        self.prepare(
            rows,
            |bytes| {
                let next = allocate(buffer.take(), bytes);
                address.set(mapped(&next));
                *buffer = Some(next);
            },
            |offset, glyphs| {
                // Offsets come from distinct, in-bounds slots, in glyph units.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        glyphs.as_ptr().cast::<u8>(),
                        address.get().add(offset * size_of::<MonochromeSprite>()),
                        std::mem::size_of_val(glyphs),
                    );
                }
            },
        );
    }

    /// Each backend owns one grid per in-flight buffer. A buffer can only
    /// be written after its prior GPU submission has completed.
    pub fn prepare(
        &mut self,
        rows: &[Row],
        mut resize: impl FnMut(usize),
        mut write: impl FnMut(usize, &[MonochromeSprite]),
    ) {
        let needed: usize = rows.iter().map(|r| r.glyphs.len().div_ceil(LANES)).sum();
        if needed > self.capacity || (self.capacity > 256 && needed * 4 < self.capacity) {
            self.capacity = needed.max(64).next_power_of_two();
            resize(self.capacity * LANES * size_of::<MonochromeSprite>());
            self.live.clear();
            self.free.clear();
            self.free.extend((0..self.capacity as u32).rev());
        }
        std::mem::swap(&mut self.previous, &mut self.live);
        std::mem::swap(&mut self.last, &mut self.blocks);
        self.blocks.clear();
        self.ranges.clear();
        // Reserve the slots of surviving rows before recycling any others.
        for row in rows {
            if let Some(range) = self.previous.remove(&row.id) {
                self.live.insert(row.id, range);
            }
        }
        for (_, range) in self.previous.drain() {
            self.free
                .extend(self.last[range].iter().map(|b| b[0] / LANES as u32));
        }
        std::mem::swap(&mut self.previous, &mut self.live);
        for row in rows {
            let start = self.blocks.len();
            self.ranges.push(start);
            if let Some(range) = self.live.get(&row.id) {
                // A repeated operation in a scene shares its GPU slots.
                for i in range.clone() {
                    let b = self.blocks[i];
                    self.blocks.push([b[0], b[1], row.dy as u32, 1]);
                }
            } else if let Some(range) = self.previous.get(&row.id) {
                self.blocks.extend(
                    self.last[range.clone()]
                        .iter()
                        .map(|b| [b[0], b[1], row.dy as u32, 1]),
                );
            } else {
                for chunk in row.glyphs.chunks(LANES) {
                    let offset = self.free.pop().expect("grid capacity") as usize * LANES;
                    write(offset, chunk);
                    self.blocks
                        .push([offset as u32, chunk.len() as u32, row.dy as u32, 1]);
                }
            }
            self.live.insert(row.id, start..self.blocks.len());
        }
        self.previous.clear();
        self.ranges.push(self.blocks.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AtlasTextureKind, AtlasTile, TileId};

    fn row(n: usize) -> Row {
        let glyph = MonochromeSprite {
            order: 0,
            text_background: DIRECT,
            bounds: Default::default(),
            content_mask: Default::default(),
            color: Default::default(),
            transformation: Default::default(),
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Monochrome,
                },
                tile_id: TileId(0),
                padding: 0,
                bounds: Default::default(),
            },
        };
        Row::new(vec![glyph; n], 0)
    }

    #[test]
    fn scrolling_and_repeated_rows_reuse_resident_blocks() {
        let mut grid = Grid::default();
        let a = row(LANES + 1);
        let b = row(4);
        let mut written = 0;
        grid.prepare(
            &[a.clone(), b.clone()],
            |_| {},
            |_, chunk| written += chunk.len(),
        );
        assert_eq!(written, LANES + 5);
        let base = grid.batch(0..1)[0][0];
        let shifted = a.replay(1, -27, &mut Default::default(), &Default::default());
        grid.prepare(
            &[b, shifted, a],
            |_| panic!(),
            |_, _| panic!("redundant upload"),
        );
        assert_eq!(
            grid.batch(1..2)[0],
            [base, LANES as u32, (-27i32) as u32, 1]
        );
        assert_eq!(grid.batch(1..2)[1][1], 1);
        assert_eq!(grid.batch(2..3)[0], [base, LANES as u32, 0, 1]);
    }

    #[test]
    fn evict_only_dead_rows_and_reupload_after_resize() {
        let mut grid = Grid::default();
        let a = row(1);
        grid.prepare(&[a.clone(), row(1)], |_| {}, |_, _| {});
        let dead = grid.batch(1..2)[0][0];
        grid.prepare(
            &[row(1), a.clone()],
            |_| panic!(),
            |offset, _| assert_eq!(offset as u32, dead),
        );
        assert_eq!(grid.batch(0..1)[0][0], dead);
        let mut bytes = 0;
        let mut written = 0;
        grid.prepare(
            &[a, row(65 * LANES)],
            |n| bytes = n,
            |_, chunk| written += chunk.len(),
        );
        assert_eq!(written, 65 * LANES + 1);
        assert!(bytes >= written * size_of::<MonochromeSprite>());
        grid.prepare(&[], |_| {}, |_, _| panic!());
        assert!(grid.batch(0..0).is_empty());
        assert_eq!(grid.free.len(), grid.capacity);
    }
}
