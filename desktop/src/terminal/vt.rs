//! Owned libghostty-vt terminal and snapshots for one desktop tab.
use super::clipboard::{Bridge, Callbacks, ClipboardAccess};
use pico_raster::{background::MarginColors, grid::RowDamage};
use std::{
    collections::HashMap,
    ffi::c_void,
    io::Cursor,
    ptr::NonNull,
    slice,
    sync::{Arc, Once},
};

const PNG_SCRATCH_BUDGET: usize = 24 * 1024 * 1024;

/// A Kitty image in physical viewport pixels. Clip to the terminal viewport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub id: u32,
    /// Cache token changes for new pixels or a different source crop.
    pub number: u64,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub image_width: u32,
    pub image_height: u32,
    /// Already cropped and converted to GPUI's straight-alpha BGRA8.
    pub texture: Arc<gpui::RenderImage>,
    pub opaque: bool,
    pub z: i32,
}

pub use pico_raster::grid::Cell;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub cols: u16,
    pub rows: u16,
    /// Exactly rows * cols cells, in row-major order.
    pub cells: Arc<[Cell]>,
    pub background_rows: [u64; 16],
    pub margins: MarginColors,
    /// Glyph-leading viewport coordinates and shape (block = 0, beam = 1, underline = 2).
    pub cursor: Option<(u16, u16, u8)>,
    pub ime_position: Option<(u16, u16)>,
    pub pending_wrap: bool,
    pub(crate) extras: Arc<[ExtraCursor]>,
    pub images: Arc<[Placement]>,
}

pub(crate) use pico_raster::grid::{CursorKind, CursorSpan};

impl Frame {
    // The VT cursor can be left on the previous line while the next printable
    // grapheme is already destined for column zero. At the bottom it scrolls.
    pub fn ime_cell(&self) -> Option<(usize, usize)> {
        let (x, y) = self.ime_position?;
        if self.pending_wrap {
            Some((0, (y + 1).min(self.rows.saturating_sub(1)) as usize))
        } else {
            Some((x as usize, y as usize))
        }
    }

    pub(crate) fn cursor_span(&self, focused: bool, composing: bool) -> Option<CursorSpan> {
        let (x, y, shape) = self.cursor?;
        let (x, y, cols) = (x as usize, y as usize, self.cols as usize);
        if x >= cols || y >= self.rows as usize {
            return None;
        }
        let flags = self.cells.get(y * cols + x)?.flags;
        let kind = if !focused {
            CursorKind::Outline
        } else if composing {
            CursorKind::Preedit
        } else {
            CursorKind::from_shape(shape)
        };
        Some(CursorSpan::new(x, y, cols, flags, kind))
    }
}

// These layouts mirror desktop/native/vt.c. Only the bridge knows the
// libghostty ABI. Its pointers never escape this module.
#[repr(C)]
struct RenderCell {
    fg: u32,
    bg: u32,
    // Zero means text starts with a native-endian u32 codepoint.
    // Otherwise len is the UTF-8 byte count of a complete cluster.
    len: u16,
    flags: u8,
    text: [u8; 5],
    extra: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExtraCursor {
    pub cell: u32,
    pub kind: u32,
    pub ink: u32,
    pub fill: u32,
}

#[derive(Default)]
#[repr(C)]
struct FrameInfo {
    cols: u16,
    rows: u16,
    x: u16,
    y: u16,
    ime_x: u16,
    ime_y: u16,
    shape: u8,
    pending_wrap: bool,
    scroll_lines: u16,
    dirty: [u64; 16],
    from_below: [u64; 16],
    ink_only: [u64; 16],
    image_generation: u64,
    extras: *const ExtraCursor,
    extra_count: usize,
    spans: *const [u16; 2],
}

#[derive(Default)]
#[repr(C)]
struct ImageInfo {
    generation: u64,
    id: u32,
    x: i32,
    y: i32,
    z: i32,
    width: u32,
    height: u32,
    sx: u32,
    sy: u32,
    sw: u32,
    sh: u32,
}

// An image ID has one generation at a time, possibly with multiple
// visible source crops. Only keep textures from the most recent frame.
type ImageKey = (u32, u32, u32, u32, u32);
type ImageCache = HashMap<ImageKey, CachedTexture>;

struct CachedTexture {
    generation: u64,
    texture: Arc<gpui::RenderImage>,
    opaque: bool,
}

// The C side has checked the PNG signature and IHDR size before allocating
// a bounded destination. Keep decoder scratch space bounded independently.
fn decode_png(bytes: &[u8], rgba: &mut [u8], width: u32, height: u32) -> Option<()> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: PNG_SCRATCH_BUDGET,
        },
    );
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_ignore_text_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if (info.width, info.height) != (width, height)
        || info.animation_control.is_some()
        || reader.output_buffer_size()? > rgba.len()
    {
        return None;
    }
    let frame = reader.next_frame(rgba).ok()?;
    reader.finish().ok()?;
    if frame.bit_depth != png::BitDepth::Eight || (frame.width, frame.height) != (width, height) {
        return None;
    }
    // Expand back to front in the preallocated destination to avoid a
    // second temporary bitmap. Palette and tRNS are expanded by png.
    let channels = match frame.color_type {
        png::ColorType::Rgba => return Some(()),
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Grayscale => 1,
        png::ColorType::Indexed => return None,
    };
    for i in (0..rgba.len() / 4).rev() {
        let at = i * channels;
        let v = rgba[at];
        let color = match channels {
            3 => [v, rgba[at + 1], rgba[at + 2], 255],
            2 => [v, v, v, rgba[at + 1]],
            _ => [v, v, v, 255],
        };
        rgba[4 * i..4 * i + 4].copy_from_slice(&color);
    }
    Some(())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn paw_decode_png(
    data: *const u8,
    len: usize,
    rgba: *mut u8,
    width: u32,
    height: u32,
) -> bool {
    // SAFETY: decode_png in native/vt.c provides disjoint, initialized buffers
    // of the exact lengths below. No borrowed references leave this callback.
    std::panic::catch_unwind(|| unsafe {
        decode_png(
            slice::from_raw_parts(data, len),
            slice::from_raw_parts_mut(rgba, width as usize * height as usize * 4),
            width,
            height,
        )
        .is_some()
    })
    .unwrap_or(false)
}

unsafe extern "C" {
    fn paw_vt_image_budget() -> usize;
    fn paw_vt_setup() -> bool;
    fn paw_vt_new(cols: u16, rows: u16) -> *mut c_void;
    fn paw_vt_free(v: *mut c_void);
    fn paw_vt_write(
        v: *mut c_void,
        bytes: *const u8,
        n: usize,
        len: *mut usize,
        clipboard: *const Callbacks,
        programs: *mut c_void,
    ) -> *const u8;
    fn paw_vt_resize(v: *mut c_void, cols: u16, rows: u16, width: u16, height: u16) -> bool;
    fn paw_vt_scrollbar(v: *mut c_void, total: *mut u64, offset: *mut u64) -> bool;
    fn paw_vt_seek(v: *mut c_void, row: usize);
    fn paw_vt_scroll(v: *mut c_void, lines: i32, bottom: bool) -> bool;
    fn paw_vt_kitty_keyboard(v: *const c_void) -> bool;
    fn paw_vt_paste_event(v: *mut c_void, mime: *const u8, len: usize, primary: bool) -> bool;
    fn paw_vt_mode(v: *const c_void, number: u16) -> bool;
    fn paw_vt_pwd(v: *const c_void, buf: *mut u8, capacity: usize) -> usize;
    fn paw_vt_clear_pwd(v: *mut c_void);
    fn paw_vt_title(v: *const c_void, len: *mut usize) -> *const u8;
    fn paw_vt_frame(v: *mut c_void, info: *mut FrameInfo) -> *const RenderCell;
    fn paw_vt_sync_epoch(v: *const c_void) -> u64;
    fn paw_vt_receiving_image(v: *const c_void) -> bool;
    fn paw_vt_images(v: *mut c_void) -> bool;
    fn paw_vt_copy_bgra(
        v: *mut c_void,
        image: *const ImageInfo,
        dst: *mut u8,
        len: usize,
        opaque: *mut bool,
    ) -> bool;
    fn paw_vt_next_image(v: *mut c_void, image: *mut ImageInfo) -> bool;
}

/// A terminal has one owner. Access it serially even if moved to a worker.
pub struct Terminal {
    native: NonNull<c_void>,
    pub(super) programs: super::program::Programs,
    pending_paint: Vec<RowDamage>,
    scroll_lines: usize,
    from_below: [u64; 16],
    cells: Arc<[Cell]>,
    cell_cols: u16,
    background_rows: [u64; 16],
    margins: MarginColors,
    images: Arc<[Placement]>,
    image_generation: Option<u64>,
    image_cache: ImageCache,
}

// SAFETY: All native allocations belong to this instance. Callbacks run
// synchronously on the caller's thread with no thread-affine resources.
// NonNull keeps Terminal !Sync, so a concurrent caller must use a lock.
unsafe impl Send for Terminal {}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: Only new() constructs a Terminal and it is never duplicated.
        unsafe { paw_vt_free(self.native.as_ptr()) }
    }
}

// Bound allocations while the window is minimized or during transient resizes.
fn dimensions(cols: u16, rows: u16) -> (u16, u16) {
    let cols = cols.clamp(1, 1024);
    let max_rows = (524_288 / u32::from(cols)).min(1024) as u16;
    (cols, rows.clamp(1, max_rows))
}

impl Terminal {
    pub fn new(cols: u16, rows: u16) -> Self {
        static SETUP: Once = Once::new();
        // SAFETY: Install the process-global, stateless PNG callback once,
        // before any terminal thread can enter libghostty.
        SETUP.call_once(|| assert!(unsafe { paw_vt_setup() }, "PNG callback unavailable"));
        let (cols, rows) = dimensions(cols, rows);
        // SAFETY: The grid is non-empty and bounded. We take sole ownership.
        let ptr = unsafe { paw_vt_new(cols, rows) };
        Self {
            programs: Default::default(),
            native: NonNull::new(ptr).expect("unable to allocate libghostty terminal"),
            pending_paint: Vec::new(),
            scroll_lines: 0,
            from_below: [0; 16],
            cells: Arc::default(),
            cell_cols: 0,
            background_rows: [0; 16],
            margins: MarginColors::solid(super::PAPER),
            images: Arc::default(),
            image_generation: None,
            image_cache: ImageCache::new(),
        }
    }

    /// Feed remote output and return only protocol replies destined for the PTY.
    pub fn write(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.feed(bytes, std::ptr::null())
    }

    pub(super) fn write_with_clipboard(
        &mut self,
        bytes: &[u8],
        clipboard: &mut dyn ClipboardAccess,
    ) -> Vec<u8> {
        let mut bridge = Bridge::new(clipboard);
        self.feed(bytes, &bridge.callbacks())
    }

    fn feed(&mut self, bytes: &[u8], clipboard: *const Callbacks) -> Vec<u8> {
        let mut len = 0;
        // SAFETY: Input is read synchronously. The response is borrowed from
        // this terminal and copied before another operation may invalidate it.
        unsafe {
            let ptr = paw_vt_write(
                self.native.as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                &mut len,
                clipboard,
                std::ptr::from_mut(&mut self.programs).cast(),
            );
            if len == 0 || ptr.is_null() {
                Vec::new()
            } else {
                slice::from_raw_parts(ptr, len).to_vec()
            }
        }
    }

    /// Retrieve replies generated outside write(), e.g. mode 2048 reports.
    /// A zero-length write drains the bridge without feeding the VT parser.
    pub fn drain_replies(&mut self) -> Vec<u8> {
        self.write(&[])
    }

    /// Update the PTY geometry only on success, then forward drain_replies().
    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u16, cell_h: u16) -> bool {
        let (cols, rows) = dimensions(cols, rows);
        // Ghostty positions are in cells. A fixed-pixel image may have the
        // same placement generation even though its pixel origin has moved.
        self.image_generation = None;
        // SAFETY: The dimensions are valid and the terminal exclusively held.
        unsafe {
            paw_vt_resize(
                self.native.as_ptr(),
                cols,
                rows,
                cell_w.clamp(1, 4096),
                cell_h.clamp(1, 4096),
            )
        }
    }

    pub(super) fn scrollbar(&self) -> (usize, usize) {
        let (mut total, mut offset) = (0, 0);
        // SAFETY: both output pointers are valid for this synchronous query.
        unsafe {
            paw_vt_scrollbar(self.native.as_ptr(), &mut total, &mut offset);
        }
        (total as usize, offset as usize)
    }
    pub(super) fn seek(&mut self, row: usize) {
        // SAFETY: libghostty clamps the viewport row to the active screen.
        unsafe { paw_vt_seek(self.native.as_ptr(), row) }
    }

    /// Positive values reveal older lines, negative values scroll toward the bottom.
    pub fn scroll(&mut self, lines: i32) {
        // SAFETY: The bridge widens the delta to a 64-bit intptr_t before negation.
        unsafe {
            paw_vt_scroll(self.native.as_ptr(), lines, false);
        }
    }

    pub fn bottom(&mut self) -> bool {
        // SAFETY: The owned handle is live for the duration of the call.
        unsafe { paw_vt_scroll(self.native.as_ptr(), 0, true) }
    }

    pub fn kitty_keyboard(&self) -> bool {
        // SAFETY: Read-only query on the active screen of a live terminal.
        unsafe { paw_vt_kitty_keyboard(self.native.as_ptr()) }
    }

    pub(super) fn paste_event(&mut self, mime: &str, primary: bool) -> Vec<u8> {
        // SAFETY: the MIME name remains borrowed through the synchronous call.
        if unsafe { paw_vt_paste_event(self.native.as_ptr(), mime.as_ptr(), mime.len(), primary) } {
            self.drain_replies()
        } else {
            Vec::new()
        }
    }
    /// Query a DEC private mode, e.g. 1 for cursor keys or 2004 for bracketed paste.
    pub fn mode(&self, n: u16) -> bool {
        // SAFETY: Read-only query on a live terminal.
        unsafe { paw_vt_mode(self.native.as_ptr(), n) }
    }

    /// Number of completed render holds, including resets and resizes.
    pub fn sync_epoch(&self) -> u64 {
        // SAFETY: Read-only query on a live terminal.
        unsafe { paw_vt_sync_epoch(self.native.as_ptr()) }
    }

    // A partial upload may share a read with visible text or the end of
    // another image. Reuse the existing row and placement caches to check
    // for those changes without parsing the wire a second time.
    pub(super) fn unchanged_upload(&mut self, previous: &Frame) -> bool {
        // SAFETY: Read-only query on a live terminal.
        let receiving = unsafe { paw_vt_receiving_image(self.native.as_ptr()) };
        receiving && self.frame() == *previous
    }

    pub fn clear_pwd(&mut self) {
        // SAFETY: This VT is exclusively borrowed.
        unsafe { paw_vt_clear_pwd(self.native.as_ptr()) }
    }

    pub fn reported_pwd(&self) -> Option<std::path::PathBuf> {
        self.pwd_in(&mut [0; 4096]).map(Into::into)
    }

    pub(super) fn pwd_in<'a>(&self, bytes: &'a mut [u8; 4096]) -> Option<&'a str> {
        // SAFETY: pico_cwd checks capacity and only writes into this buffer.
        let n = unsafe { paw_vt_pwd(self.native.as_ptr(), bytes.as_mut_ptr(), bytes.len()) };
        let path = std::str::from_utf8(&bytes[..n]).ok()?;
        (!path.is_empty()).then_some(path)
    }

    pub fn title(&self) -> String {
        let mut len = 0;
        // SAFETY: The title belongs to this terminal until the next mutation.
        unsafe {
            let ptr = paw_vt_title(self.native.as_ptr(), &mut len);
            if len == 0 || ptr.is_null() {
                return String::new();
            }
            String::from_utf8_lossy(slice::from_raw_parts(ptr, len)).into_owned()
        }
    }

    fn texture(
        &self,
        im: &ImageInfo,
        size: usize,
        previous: Option<CachedTexture>,
    ) -> Option<CachedTexture> {
        if let Some(ref image) = previous
            && image.generation == im.generation
        {
            return previous;
        }
        let mut pixels = Vec::<u8>::with_capacity(size);
        let mut opaque = false;
        // SAFETY: im came from this terminal's current iterator. The bridge
        // validates all dimensions, crop bounds and the exact destination
        // length, then fills all size bytes on success without retaining dst.
        unsafe {
            if !paw_vt_copy_bgra(
                self.native.as_ptr(),
                im,
                pixels.as_mut_ptr(),
                size,
                &mut opaque,
            ) {
                return None;
            }
            pixels.set_len(size);
        }
        let buffer = image::RgbaImage::from_raw(im.sw, im.sh, pixels)?;
        Some(CachedTexture {
            generation: im.generation,
            texture: gpui::RenderImage::updated_frame(
                previous.as_ref().map(|old| &old.texture),
                image::Frame::new(buffer),
            ),
            opaque,
        })
    }

    fn placements(&mut self, generation: u64) -> Arc<[Placement]> {
        // The render-state generation covers both layout and pixel changes.
        if self.image_generation == Some(generation) {
            return self.images.clone();
        }
        // SAFETY: A render update succeeded immediately before this call. The
        // iterator borrows that render state until the next update.
        if !unsafe { paw_vt_images(self.native.as_ptr()) } {
            self.image_cache.clear();
            self.images = Arc::default();
            self.image_generation = None;
            return self.images.clone();
        }
        let mut images = Vec::with_capacity(self.images.len());
        let mut visible = ImageCache::with_capacity(self.image_cache.len());
        // SAFETY: returns the VT's constant decoded pixel budget in bytes.
        let mut remaining = unsafe { paw_vt_image_budget() };
        let mut im = ImageInfo::default();
        // SAFETY: The iterator and image store belong to this live terminal.
        while unsafe { paw_vt_next_image(self.native.as_ptr(), &mut im) } {
            let key = (im.id, im.sx, im.sy, im.sw, im.sh);
            let image = match visible.entry(key) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    // The bridge bounds both crop dimensions to 8192.
                    let size = im.sw as usize * im.sh as usize * 4;
                    if size > remaining {
                        continue;
                    }
                    remaining -= size;
                    let previous = self.image_cache.remove(&key);
                    let Some(image) = self.texture(&im, size, previous) else {
                        continue;
                    };
                    entry.insert(image)
                }
            };
            images.push(Placement {
                id: im.id,
                number: image.texture.id.0 as u64,
                x: im.x,
                y: im.y,
                width: im.width,
                height: im.height,
                image_width: im.sw,
                image_height: im.sh,
                texture: image.texture.clone(),
                opaque: image.opaque,
                z: im.z,
            });
        }
        self.image_cache = visible;
        self.images = images.into();
        self.image_generation = Some(generation);
        self.images.clone()
    }

    // SAFETY: raw must be the current grid returned by paw_vt_frame, with
    // its overflow storage still live for the duration of this call.
    unsafe fn update_cells(&mut self, raw: &[RenderCell], info: &FrameInfo) {
        // A resize can preserve the cell count but change the sample positions.
        let mut background_changed = self.cell_cols != info.cols || self.cells.len() != raw.len();
        if background_changed {
            self.cell_cols = info.cols;
            self.cells = vec![Cell::default(); raw.len()].into();
            self.background_rows.fill(0);
            self.pending_paint = vec![RowDamage::ALL; info.rows as usize];
        } else if info.dirty.iter().all(|bits| *bits == 0) {
            return;
        }
        // The pane normally releases the old frame before asking for a new
        // one. Preserve its contents if another caller retained a snapshot.
        let cells = Arc::make_mut(&mut self.cells);
        let cols = usize::from(info.cols);
        // SAFETY: the native snapshot owns one span per row. Only dirty
        // rows have a span for this frame, in absolute cell coordinates.
        let spans = unsafe { slice::from_raw_parts(info.spans, usize::from(info.rows)) };
        self.scroll_lines = usize::from(info.scroll_lines);
        let mut displaced = [0u64; 16];
        for (y, row) in raw.chunks_exact(cols).enumerate() {
            if info.dirty[y / 64] & (1 << (y % 64)) == 0 {
                continue;
            }
            // A full row swap replaces the source row's strings. Its span
            // was computed against the original strings, so update it all.
            let [first, end] = if displaced[y / 64] & (1 << (y % 64)) != 0 {
                [0, cols]
            } else {
                spans[y].map(usize::from)
            };
            if first == end {
                continue;
            }
            let start = y * cols;
            // Track non-default backgrounds while the cell data is hot.
            // Cursor-only frames should never scan the full text buffer.
            let row_bit = 1 << (y % 64);
            let had_background = self.background_rows[y / 64] & row_bit != 0;
            self.background_rows[y / 64] &= !row_bit;
            // A change to blank backgrounds can reuse the glyphs, but the
            // cells must still be updated from this frame's resolved colors.
            let below = y + self.scroll_lines;
            let bit = 1 << (below % 64);
            let identical = info.from_below[y / 64] & row_bit != 0;
            if (identical || info.ink_only[y / 64] & row_bit != 0)
                && below < usize::from(info.rows)
                && info.dirty[below / 64] & bit != 0
            {
                // A snapshot read between paints can make the glyph cache
                // older than the strings just moved.
                if self.pending_paint[below].is_empty() {
                    self.from_below[y / 64] |= 1 << (y % 64);
                }
                // The source row's paint is consumed by the move.
                self.pending_paint[y] = RowDamage::ALL;
                self.pending_paint[below] = RowDamage::ALL;
                if identical && end - first == cols {
                    let (above, rest) = cells.split_at_mut(below * cols);
                    above[start..start + cols].swap_with_slice(&mut rest[..cols]);
                    displaced[below / 64] |= bit;
                    background_changed = true;
                    if self.background_rows[below / 64] & bit != 0 {
                        self.background_rows[y / 64] |= row_bit;
                    }
                    continue;
                }
            }
            let mut background = false;
            let mut damage = self.pending_paint[y];
            for (i, (dst, src)) in cells[start + first..start + end]
                .iter_mut()
                .zip(&row[first..end])
                .enumerate()
            {
                let x = first + i;
                background |= src.bg != super::PAPER;
                background_changed |= dst.bg != src.bg;
                let [a, b, c, d, _] = src.text;
                let cp = u32::from_ne_bytes([a, b, c, d]);
                let len = usize::from(src.len);
                let bytes = if len <= src.text.len() {
                    &src.text[..len]
                } else {
                    // SAFETY: Native overflow storage contains len initialized
                    // bytes and stays live until the next bridge call.
                    unsafe { slice::from_raw_parts(src.extra, len) }
                };
                let text_changed = if len == 0 {
                    !dst.matches_codepoint(cp)
                } else {
                    dst.text.as_bytes() != bytes
                };
                if !text_changed && dst.fg == src.fg && dst.bg == src.bg && dst.flags == src.flags {
                    continue;
                }
                // A decorated wide lead also paints the second column
                // in that column's ink, even across a run boundary.
                if x > 0 && (src.flags | dst.flags) & 16 != 0 && dst.fg != src.fg {
                    damage.mark(x - 1);
                }
                let had_ink = dst.has_ink();
                dst.fg = src.fg;
                dst.bg = src.bg;
                dst.flags = src.flags;
                if text_changed {
                    if dst.text.capacity() > 64 && dst.text.capacity() > len * 4 {
                        // Do not pin unusually large graphemes after erasure.
                        dst.text = String::new();
                    }
                    dst.text.clear();
                    if len != 0 {
                        dst.text.push_str(&String::from_utf8_lossy(bytes));
                    } else if cp != 0 {
                        dst.text
                            .push(char::from_u32(cp).unwrap_or(char::REPLACEMENT_CHARACTER));
                    }
                }
                if had_ink || dst.has_ink() {
                    damage.mark(x);
                }
            }
            self.pending_paint[y] = damage;
            if background
                || (had_background
                    && (first != 0 || end != cols)
                    && row.iter().any(|cell| cell.bg != super::PAPER))
            {
                self.background_rows[y / 64] |= row_bit;
            }
        }
        if background_changed {
            self.margins = if self.background_rows == [0; 16] {
                MarginColors::solid(super::PAPER)
            } else {
                MarginColors::sample(info.cols, info.rows, |x, y| cells[y * cols + x].bg)
            };
        }
    }

    // Mouse hit testing and the IME can request snapshots between paints.
    // Accumulate dirty bits until the renderer actually consumes them.
    pub(super) fn take_damage(&mut self, row: usize) -> (RowDamage, usize) {
        let bit = 1 << (row % 64);
        let moved = self.from_below[row / 64] & bit != 0;
        self.from_below[row / 64] &= !bit;
        (
            std::mem::take(&mut self.pending_paint[row]),
            if moved { self.scroll_lines } else { 0 },
        )
    }

    pub fn frame(&mut self) -> Frame {
        let mut info = FrameInfo::default();
        // SAFETY: The bridge initializes info even on failure. On success it
        // returns rows * cols initialized cells borrowed until the next mutation.
        let ptr = unsafe { paw_vt_frame(self.native.as_ptr(), &mut info) };
        self.from_below.fill(0);
        let count = usize::from(info.cols) * usize::from(info.rows);
        if ptr.is_null() {
            self.cell_cols = 0;
            self.pending_paint = vec![RowDamage::ALL; info.rows as usize];
            return Frame {
                cols: info.cols,
                rows: info.rows,
                cells: vec![Cell::default(); count].into(),
                background_rows: [0; 16],
                margins: MarginColors::solid(super::PAPER),
                cursor: None,
                ime_position: None,
                pending_wrap: false,
                extras: Arc::default(),
                images: Arc::default(),
            };
        }
        // SAFETY: update_cells finishes reading native data before any further
        // calls to the bridge. A frame contains only Rust-owned data.
        unsafe { self.update_cells(slice::from_raw_parts(ptr, count), &info) };
        Frame {
            cols: info.cols,
            rows: info.rows,
            cells: self.cells.clone(),
            background_rows: self.background_rows,
            margins: self.margins.clone(),
            cursor: (info.x < info.cols && info.y < info.rows)
                .then_some((info.x, info.y, info.shape)),
            ime_position: (info.ime_x < info.cols && info.ime_y < info.rows)
                .then_some((info.ime_x, info.ime_y)),
            pending_wrap: info.pending_wrap,
            extras: if info.extra_count == 0 {
                Arc::default()
            } else {
                // SAFETY: the native snapshot owns this many entries until the
                // next VT call. Copy them before collecting image placements.
                Arc::from(unsafe { slice::from_raw_parts(info.extras, info.extra_count) })
            },
            images: self.placements(info.image_generation),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_respects_the_shells_multiline_prompt_redraw_policy() {
        for redraw in [0, 1] {
            let mut vt = Terminal::new(40, 12);
            vt.write(b"history\r\n");
            vt.write(format!("\x1b]133;A;redraw={redraw}\x07").as_bytes());
            vt.write(b"path............................clock\r\n> \x1b]133;B\x07input");
            assert!(vt.resize(20, 12, 8, 16));
            let text: String = vt.frame().cells.iter().map(|c| c.text.as_str()).collect();
            assert!(text.contains("history"));
            for part in ["path", "clock", "input"] {
                assert_eq!(text.contains(part), redraw == 0, "{text:?}");
            }
        }
    }

    #[test]
    fn cwd_is_per_terminal_and_only_changes_on_complete_osc7() {
        let mut left = Terminal::new(80, 24);
        let right = Terminal::new(80, 24);
        left.write(b"\x1b]7;file://localhost/tmp/a%20");
        assert!(left.reported_pwd().is_none());
        left.write(b"b\x1b\\");
        assert_eq!(left.reported_pwd(), Some("/tmp/a b".into()));
        assert!(right.reported_pwd().is_none());
        left.write(b"\x1b]7;file://ignored/tmp/%E7%9B%AE%E5%BD%95%20%27%24HOME%3B%20%25%23%3F\x07");
        assert_eq!(left.reported_pwd(), Some("/tmp/目录 '$HOME; %#?".into()));
        left.clear_pwd();
        for bad in [
            "relative",
            "ssh://host/tmp",
            "file://host/%00",
            "file://host/a%0Ab",
            "file://host/%ZZ",
        ] {
            left.write(format!("\x1b]7;{bad}\x07").as_bytes());
            assert!(left.reported_pwd().is_none());
        }
        assert!(left.reported_pwd().is_none());
    }

    #[test]
    fn kitty_multi_cursor_queries_are_ordered_even_across_pty_boundaries() {
        let input = b"abc\x1b[> q\x1b[>29;0 q\x1b[>2;2:2:4:3:5:9;2:9:1 q\x1b[>100 q\x1b[c";
        let mut expected =
            b"\x1b[>1;2;3;29;30;40;100;101 q\x1b[>100;29:2:1:4;2:2:2:4;2:2:3:5 q".to_vec();
        expected.extend(Terminal::new(8, 4).write(b"\x1b[c"));
        for cut in 0..=input.len() {
            let mut vt = Terminal::new(8, 4);
            let mut got = vt.write(&input[..cut]);
            got.extend(vt.write(&input[cut..]));
            assert_eq!(got, expected, "split at {cut}");
            assert_eq!(vt.frame().cursor, Some((3, 0, 0)));
            assert_eq!(vt.frame().extras.len(), 2);
        }
    }

    #[test]
    fn kitty_multi_cursor_scan_preserves_sgr_text_and_color_resets() {
        let text = b">>\x1b[31mred\x1b[0m -> [> >>";
        let mut plain = Terminal::new(32, 4);
        plain.write(text);
        let expected = plain.frame();
        let input = [text.as_slice(), b"\x1b[>29;0 q\x1b[>100 q\x1b[6n"].concat();
        for cut in 0..=input.len() {
            let mut vt = Terminal::new(32, 4);
            let mut reply = vt.write(&input[..cut]);
            reply.extend(vt.write(&input[cut..]));
            assert_eq!(reply, b"\x1b[>100;29:2:1:15 q\x1b[1;15R", "cut {cut}");
            assert_eq!(vt.frame().cells, expected.cells, "cut {cut}");
        }
        // A custom color survives clearing the extra cursors, but not a reset.
        for reset in [b"\x1b[!p".as_slice(), b"\x1bc"] {
            let mut vt = Terminal::new(32, 4);
            vt.write(b"\x1b[>30;5:2 q\x1b[>0;4 q");
            assert_eq!(vt.write(b"\x1b[>101 q"), b"\x1b[>101;30:5:2;40:0 q");
            for byte in reset {
                vt.write(&[*byte]);
            }
            assert_eq!(vt.write(b"\x1b[>101 q"), b"\x1b[>101;30:0;40:0 q");
        }
    }

    #[test]
    fn kitty_multi_cursor_shapes_colors_wide_and_hidden_main() {
        let mut vt = Terminal::new(8, 4);
        vt.write("中bcd".as_bytes());
        vt.write(b"\x1b[?25l\x1b[5 q\x1b[>29;2:1:2 q\x1b[>1;2:1:3 q\x1b[>3;2:1:4 q");
        vt.write(b"\x1b[>30;2:11:22:33 q\x1b[>40;5:1 q");
        assert_eq!(
            vt.write(b"\x1b[>101 q"),
            b"\x1b[>101;30:2:11:22:33;40:5:1 q"
        );
        let f = vt.frame();
        assert!(f.cursor.is_none());
        assert_eq!(f.extras.len(), 3);
        assert_eq!(f.extras[0].cell, 0);
        assert_eq!(f.extras[0].kind, 5);
        assert_eq!(f.extras[1].kind, 0);
        assert_eq!(f.extras[2].kind, 2);
        assert_eq!(f.extras[1].fill, 0xd73925);
        assert_eq!(f.extras[1].ink, 0x0b1621);
        vt.write(b"\x1b[>40;1 q\x1b[>30;2:256:0:0 q");
        let reversed = vt.frame();
        assert_eq!(reversed.extras[1].ink, f.cells[2].bg);
        assert_eq!(reversed.extras[1].fill, f.cells[2].fg);
        assert_eq!(f.cells, reversed.cells);
        vt.write(b"\x1b[>40;0 q\x1b[>30;1 q\x1b[4 q");
        assert_eq!(vt.frame().extras[0].kind, 6);
        assert_eq!(vt.frame().extras[1].ink, f.cells[2].bg);
    }

    #[test]
    fn kitty_multi_cursor_clipping_resize_scroll_and_clear() {
        let mut vt = Terminal::new(6, 4);
        vt.write(b"\x1b[?25l\x1b[>1;4:3:5:999:999:3:4 q");
        assert_eq!(vt.frame().extras.len(), 4);
        vt.write(b"\x1b[>0;2:3:5 q\x1b[4;1H\x1bD");
        assert_eq!(vt.frame().extras.len(), 3);
        assert!(vt.resize(5, 4, 8, 16));
        assert_eq!(vt.frame().extras.len(), 1);
        assert_eq!(vt.frame().extras[0].cell, 19);
        for clear in [
            b"\x1b[2J".as_slice(),
            b"\x1b[3J",
            b"\x1b[22J",
            b"\x1b[>0;4 q",
            b"\x1b[?1049h",
            b"\x1b[?1049l",
            b"\x1b[!p",
            b"\x1bc",
        ] {
            vt.write(b"\x1b[>3;4 q");
            assert!(!vt.frame().extras.is_empty());
            vt.write(clear);
            assert_eq!(vt.write(b"\x1b[>100 q"), b"\x1b[>100 q", "{clear:?}");
        }
    }

    #[test]
    fn margin_color_tracks_the_editor_across_theme_changes_and_exit() {
        let mut vt = Terminal::new(80, 24);
        let shell = vt.frame();
        assert_eq!(shell.margins.base, super::super::PAPER);
        vt.write(b"\x1b[?1049h\x1b[48;2;44;46;52m\x1b[2J");
        vt.write(b"\x1b[23;1H\x1b[48;2;33;36;41m\x1b[2KNOR\x1b[24;1H\x1b[0m\x1b[2K");
        let editor = vt.frame();
        assert_eq!(editor.margins.base, 0x2c2e34);
        assert_eq!(editor.cells[22 * 80].bg, 0x212429);
        assert_eq!(editor.cells[23 * 80].bg, shell.margins.base);
        vt.write(b"\x1b[1;1H\x1b[?25l");
        assert_eq!(vt.frame().margins, editor.margins);
        vt.write(b"\x1b[48;2;250;246;235m\x1b[2J");
        assert_eq!(vt.frame().margins, MarginColors::solid(0xfaf6eb));
        vt.write(b"\x1b[0m\x1b[?1049l");
        assert_eq!(vt.frame().margins, shell.margins);
    }

    #[test]
    fn input_band_scrolls_and_clears_on_default_background() {
        let mut vt = Terminal::new(40, 8);
        let paper = super::super::PAPER;
        let input = |first| {
            MarginColors::sample(40, 8, |_, y| {
                if (first..first + 3).contains(&y) {
                    0x3f3f3f
                } else {
                    paper
                }
            })
        };
        vt.write(b"\x1b[48;2;63;63;63m\x1b[5;1H\x1b[2K\r\n\x1b[2K> Ask\r\n\x1b[2K\x1b[0m");
        assert_eq!(vt.frame().margins, input(4));
        vt.write(b"\x1b[8;1H\n");
        assert_eq!(vt.frame().margins, input(3));
        vt.write(b"\x1b[2J");
        assert_eq!(vt.frame().margins, MarginColors::solid(paper));
    }

    #[test]
    fn palette_style_and_true_color() {
        let mut vt = Terminal::new(12, 3);
        let blank = vt.frame();
        assert_eq!(&*blank.cells, vec![Cell::default(); 36]);
        assert_eq!(blank.cursor, Some((0, 0, 0)));
        vt.write(b"\x1b[1;3;4;9;31;44mA\x1b[0;38;2;12;34;56;48;2;99;88;77mB\x1b[7mC\x1b[8mD");
        let frame = vt.frame();
        assert_eq!(
            frame.cells[0],
            Cell {
                text: "A".into(),
                fg: 0xd73925,
                bg: 0x549699,
                flags: 15
            }
        );
        assert_eq!(
            frame.cells[1],
            Cell {
                text: "B".into(),
                fg: 0x0c2238,
                bg: 0x63584d,
                flags: 0
            }
        );
        assert_eq!((frame.cells[2].fg, frame.cells[2].bg), (0x63584d, 0x0c2238));
        assert!(frame.cells[3].text.is_empty());
        assert_eq!(frame.cells[3].fg, frame.cells[3].bg);
        assert_eq!(frame, vt.frame());
        assert_eq!(blank.cells[0], Cell::default());
    }

    #[test]
    fn fragmented_unicode_and_wide_spacers() {
        let mut vt = Terminal::new(14, 3);
        let text = "中a\u{301}\u{302}\u{303}界";
        for byte in text.as_bytes() {
            assert!(vt.write(&[*byte]).is_empty());
        }
        let f = vt.frame();
        assert_eq!(f.cells[0].text, "中");
        assert_eq!(f.cells[1].flags, 16);
        assert!(f.cells[1].text.is_empty());
        assert_eq!(f.cells[2].text, "a\u{301}\u{302}\u{303}");
        assert_eq!(f.cells[3].text, "界");
        assert_eq!(f.cells[4].flags, 16);
        assert_eq!(f.cursor, Some((5, 0, 0)));
        vt.write(b"\r\x1b[2Knew");
        assert_eq!(vt.frame().cells[2].text, "w");
        drop(vt);
        assert_eq!(f.cells[2].text, "a\u{301}\u{302}\u{303}");
    }

    #[test]
    fn wide_cursor_covers_both_cells_and_preserves_the_reported_position() {
        let mut vt = Terminal::new(8, 3);
        vt.write("A中文B\x1b[1;2H".as_bytes());
        let expected = CursorSpan {
            x: 1,
            y: 0,
            cols: 2,
            kind: CursorKind::Block,
        };
        let head = vt.frame();
        assert_eq!(head.cursor_span(true, false), Some(expected));
        vt.write(b"\x1b[1;3H"); // Deliberately place the real cursor on the tail.
        let tail = vt.frame();
        assert_eq!(tail.cursor, Some((1, 0, 0)));
        assert_eq!(tail.ime_cell(), Some((2, 0)));
        let span = tail.cursor_span(true, false).unwrap();
        assert_eq!(span, expected);
        assert!(span.inverts(1, 0) && span.inverts(2, 0));
        assert!(!span.inverts(0, 0) && !span.inverts(3, 0) && !span.inverts(1, 1));
        assert_eq!(vt.write(b"\x1b[6n"), b"\x1b[1;3R");
        for (seq, kind) in [
            (b"\x1b[6 q", CursorKind::Beam),
            (b"\x1b[4 q", CursorKind::Underline),
        ] {
            vt.write(seq);
            let f = vt.frame();
            let c = f.cursor_span(true, false).unwrap();
            assert_eq!(c, CursorSpan { kind, ..expected });
            assert!(!c.inverts(1, 0));
            let outline = f.cursor_span(false, false).unwrap();
            assert_eq!(
                outline,
                CursorSpan {
                    kind: CursorKind::Outline,
                    ..expected
                }
            );
            assert!(!outline.inverts(1, 0) && !outline.inverts(2, 0));
        }
        vt.write(b"\x1b[2 q");
        let composing = vt.frame().cursor_span(true, true).unwrap();
        assert_eq!(composing.kind, CursorKind::Preedit);
        assert!(!composing.inverts(1, 0));
        vt.write(b"\x1b[?25l");
        assert!(vt.frame().cursor_span(false, false).is_none());
    }

    #[test]
    fn wide_cursor_distinguishes_pending_wrap_and_soft_wrap_gap() {
        let mut vt = Terminal::new(4, 3);
        vt.write("ab界".as_bytes());
        let c = vt.frame().cursor_span(true, false).unwrap();
        assert_eq!((c.x, c.y, c.cols), (2, 0, 2));
        vt.write("\x1bcabc界\x1b[1;3H".as_bytes());
        let f = vt.frame();
        assert_eq!(f.cells[3].flags & 16, 16);
        assert_eq!(f.cursor_span(true, false).unwrap().cols, 1);
        vt.write(b"\x1b[1;4H");
        let gap = vt.frame().cursor_span(true, false).unwrap();
        assert_eq!((gap.x, gap.y, gap.cols), (3, 0, 1));
        vt.write(b"\x1b[2;2H");
        let wrapped = vt.frame().cursor_span(true, false).unwrap();
        assert_eq!((wrapped.x, wrapped.y, wrapped.cols), (0, 1, 2));
    }

    #[test]
    fn queries_title_modes_and_resize() {
        let mut vt = Terminal::new(80, 24);
        assert!(vt.title().is_empty());
        assert!(!vt.mode(1) && !vt.mode(2004) && !vt.mode(u16::MAX));
        vt.write("\x1b]2;开发环境".as_bytes());
        vt.write(b"\x1b\\\x1b[?1h\x1b[?2004h\x1b[4;17H\x1b[6 q");
        assert_eq!(vt.title(), "开发环境");
        assert!(vt.mode(1) && vt.mode(2004));
        assert_eq!(vt.frame().cursor, Some((16, 3, 1)));
        assert_eq!(vt.write(b"\x1b[6n"), b"\x1b[4;17R");
        assert!(vt.write(b"").is_empty());
        vt.write(b"\x1b[?25l\x1b[?2004l");
        assert!(!vt.mode(2004));
        assert_eq!(vt.frame().cursor, None);
        vt.write(b"\x1b[?25h\x1b[4 q");
        assert_eq!(vt.frame().cursor, Some((16, 3, 2)));
        vt.resize(92, 32, 9, 18);
        let frame = vt.frame();
        assert_eq!(
            (frame.cols, frame.rows, frame.cells.len()),
            (92, 32, 92 * 32)
        );
        assert_eq!(vt.write(b"\x1b[18t\x1b[16t"), b"\x1b[8;32;92t\x1b[6;18;9t");
    }

    #[test]
    fn scrolling_and_independent_tabs() {
        let mut vt = Terminal::new(10, 3);
        let mut other = Terminal::new(10, 3);
        vt.write(b"1\r\n2\r\n3\r\n4\r\n5");
        let last = vt.frame();
        assert_eq!(last.cells[0].text, "3");
        vt.scroll(2);
        let history = vt.frame();
        assert_eq!(history.cells[0].text, "1");
        assert_eq!(history.cursor, None);
        vt.scroll(-1);
        assert_eq!(vt.frame().cells[0].text, "2");
        assert!(vt.bottom());
        assert!(!vt.bottom());
        assert_eq!(vt.frame(), last);
        vt.write(b"\x1b[?1049hother");
        assert!(vt.mode(1049));
        vt.write(b"\x1b[?1049l");
        assert_eq!(vt.frame(), last);
        assert_eq!(other.frame().cells[0], Cell::default());
    }

    #[test]
    fn repeated_writes_only_invalidate_changed_glyph_blocks() {
        let mut vt = Terminal::new(100, 3);
        let line = b"\x1b[1;1Habc\x1b[1;70Hxyz";
        vt.write(line);
        vt.frame();
        vt.take_damage(0);
        vt.write(line);
        vt.frame();
        assert!(vt.take_damage(0).0.is_empty());
        vt.write(b"\x1b[1;2HZ");
        vt.frame();
        vt.write(b"\x1b[1;70H\x1b[31mx");
        vt.frame();
        let (damage, moved) = vt.take_damage(0);
        assert_eq!(moved, 0);
        assert!(damage.contains(0));
        assert!(!damage.contains(1));
        assert!(damage.contains(2));
        assert!(!damage.contains(3));
    }

    #[test]
    fn colored_blank_only_needs_glyphs_when_decorated() {
        let mut vt = Terminal::new(100, 3);
        vt.frame();
        vt.take_damage(1);
        vt.write(b"\x1b[2;40H\x1b[41m ");
        assert_eq!(vt.frame().background_rows[0], 2);
        assert!(vt.take_damage(1).0.is_empty());
        vt.write(b"\x1b[2;40H\x1b[4m ");
        vt.frame();
        assert!(vt.take_damage(1).0.contains(1));
    }

    #[test]
    fn decoded_scalars_and_graphemes_preserve_utf8() {
        let mut vt = Terminal::new(32, 2);
        let text = "é中𠀀e\u{301}";
        vt.write(text.as_bytes());
        let frame = vt.frame();
        let rendered: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
        assert_eq!(rendered, text);
    }

    #[test]
    fn dirty_rows_accumulate_until_painted() {
        let mut vt = Terminal::new(12, 72);
        vt.frame();
        vt.pending_paint.fill(RowDamage::default());
        vt.write(b"\x1b[3;1Ha");
        vt.frame();
        vt.write(b"\x1b[66;1Hb");
        vt.frame();
        assert!(vt.take_damage(2).0.contains(0));
        assert!(vt.take_damage(65).0.contains(0));
        assert!(vt.take_damage(3).0.is_empty());
        assert!(vt.take_damage(2).0.is_empty());
    }

    #[test]
    fn partial_row_keeps_background_outside_the_edit() {
        let mut vt = Terminal::new(97, 3);
        vt.write(b"\x1b[2;3H\x1b[41m \x1b[2;96H \x1b[m");
        let initial = vt.frame();
        vt.take_damage(1);
        vt.write("\x1b[2;46H中".as_bytes());
        let next = vt.frame();
        assert_eq!(next.background_rows[0], 2);
        assert_eq!(next.margins, initial.margins);
        assert!(vt.take_damage(1).0.contains(1));
        vt.write(b"\x1b[2;3H ");
        assert_eq!(vt.frame().background_rows[0], 2);
        vt.write(b"\x1b[2;96H ");
        assert_eq!(vt.frame().background_rows[0], 0);
        assert!(vt.take_damage(1).0.is_empty());
    }

    #[test]
    fn partial_row_detects_replaced_and_shortened_clusters() {
        let mut vt = Terminal::new(97, 3);
        vt.frame();
        vt.take_damage(0);
        for text in [
            "e\u{301}\u{308}\u{302}",
            "e\u{301}\u{308}\u{303}",
            "e\u{301}",
            "e",
            "界",
            "𠀀",
        ] {
            vt.write(format!("\x1b[1;65H{text}").as_bytes());
            assert_eq!(vt.frame().cells[64].text, text);
            assert!(vt.take_damage(0).0.contains(2));
        }
    }

    #[test]
    fn identical_repaint_keeps_snapshot_but_palette_changes_reach_ink() {
        let mut vt = Terminal::new(80, 4);
        let line = "\x1b[2;1H\x1b[31m中文\x1b[m body\x1b[K".as_bytes();
        vt.write(line);
        let first = vt.frame();
        vt.take_damage(1);
        vt.write(line);
        let repeated = vt.frame();
        assert!(Arc::ptr_eq(&first.cells, &repeated.cells));
        assert!(vt.take_damage(1).0.is_empty());
        vt.write(b"\x1b]4;1;rgb:12/34/56\x07");
        vt.write(line);
        let changed = vt.frame();
        assert_eq!(changed.cells[80].fg, 0x123456);
        assert_ne!(first.cells[80].fg, changed.cells[80].fg);
        assert!(vt.take_damage(1).0.contains(0));
    }

    #[test]
    fn multi_line_scroll_reuses_only_matching_rows_across_bitmap_words() {
        let mut vt = Terminal::new(48, 70);
        let lines = (0..70)
            .map(|y| {
                format!(
                    "\x1b[36m{y:02}\x1b[m {}",
                    char::from(b'A' + y % 26).to_string().repeat(44)
                )
            })
            .collect::<Vec<_>>()
            .join("\r\n");
        vt.write(lines.as_bytes());
        let old = vt.frame();
        vt.pending_paint.fill(RowDamage::default());
        let change = "\r\n70\r\n71\r\n72\r\n73\x1b[64;5H中\x1b[66;5H\x1b[41m!\x1b[m";
        vt.write(change.as_bytes());
        let shifted = vt.frame();
        let mut reference = Terminal::new(48, 70);
        reference.write(lines.as_bytes());
        reference.write(change.as_bytes());
        assert_eq!(shifted, reference.frame());
        assert_eq!(
            &shifted.cells[62 * 48..63 * 48],
            &old.cells[66 * 48..67 * 48]
        );
        for y in 0..70 {
            let distance = if y < 66 && y != 63 && y != 65 { 4 } else { 0 };
            assert_eq!(vt.take_damage(y).1, distance, "row {y}");
        }
    }

    #[test]
    fn full_row_move_before_a_partial_edit_across_dirty_words() {
        let mut vt = Terminal::new(96, 66);
        let a = "a".repeat(96);
        let b = "b".repeat(96);
        vt.write(format!("\x1b[64;1H{a}\x1b[65;1H{b}\x1b[66;1H{b}\x1b[66;41Hx").as_bytes());
        let old = vt.frame();
        vt.pending_paint.fill(RowDamage::default());
        vt.write(format!("\x1b[64;1H{b}\x1b[65;41Hx\x1b[66;41Hy").as_bytes());
        let new = vt.frame();
        assert_eq!(new.cells[63 * 96..65 * 96], old.cells[64 * 96..]);
        assert_eq!(vt.take_damage(63).1, 1);
        assert_eq!(vt.take_damage(64).1, 1);
        assert_eq!(new.cells[65 * 96 + 40].text, "y");
        assert_eq!(new.cells[65 * 96 + 95].text, "b");
    }

    #[test]
    fn reuse_only_unchanged_scrolled_rows_from_last_paint() {
        let mut vt = Terminal::new(10, 5);
        vt.write(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        vt.frame();
        vt.pending_paint.fill(RowDamage::default());
        vt.write(b"\r\nsix\x1b[2;1H\x1b[31mthree");
        vt.frame();
        assert_eq!(vt.take_damage(2).1, 1);
        assert_eq!(vt.take_damage(1).1, 0, "same text but different colors");
        vt.pending_paint.fill(RowDamage::default());
        vt.write(b"\x1b[5;1H\r\nseven");
        vt.frame();
        vt.write(b"\r\neight");
        vt.frame();
        assert_eq!(vt.from_below, [0; 16], "intermediate snapshot");
    }

    #[test]
    fn scrolling_reuses_ink_but_updates_blank_backgrounds() {
        let mut vt = Terminal::new(64, 6);
        vt.write(b"top\r\nold\r\ntext\x1b[64G\x1b[41m \x1b[m\r\nline\r\nlast\r\nend");
        let old = vt.frame();
        vt.pending_paint.fill(RowDamage::default());
        vt.write(b"\r\nnew\x1b[2;64H\x1b[42m \x1b[m\x1b[3;40H\x1b[4m \x1b[m");
        let new = vt.frame();
        assert_eq!(vt.take_damage(1).1, 1, "only the blank background changed");
        assert_eq!(vt.take_damage(2).1, 0, "an underlined space adds ink");
        assert_eq!(new.cells[64].text, "t");
        assert_ne!(new.cells[127].bg, old.cells[191].bg);
        assert_eq!(new.background_rows[0], 1 << 1);
    }

    #[test]
    fn scrolling_matches_full_decode_after_edits_and_palette_changes() {
        let mut vt = Terminal::new(48, 8);
        let mut history = String::new();
        for step in [
            "0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n\x1b[31mred\x1b[m\r\n7",
            "\r\n中英",
            "\r\n9\x1b]4;1;rgb:12/34/56\x07",
            "\x1b[4;2H!\x1b[8;1H",
            "\r\ne\u{301}\u{308}\u{302}",
            "\r\n11\x1b[7;1He\u{301}\u{308}\u{303}\x1b[8;1H",
            "\r\n\x1b[31ma\x1b[32mb\x1b[33mc\x1b[34md\x1b[35me\x1b[36mf\x1b[37mg\x1b[31mh\x1b[32mi\x1b[m",
            "\r\n13\x1b[7;9H\x1b[34mi\x1b[m\x1b[8;1H",
            "\r\n14\x1b[43m\x1b[K\x1b[m",
            "\r\n15\r\n16",
        ] {
            history.push_str(step);
            vt.write(step.as_bytes());
            let mut reference = Terminal::new(48, 8);
            reference.write(history.as_bytes());
            assert_eq!(vt.frame(), reference.frame(), "after {step:?}");
            vt.pending_paint.fill(RowDamage::default());
        }
        // Same cell count, different row stride.
        assert!(vt.resize(32, 12, 8, 16));
        vt.frame();
        vt.write(b"\x1b[12;1H\r\nresized");
        let frame = vt.frame();
        assert_eq!(frame.cells[11 * 32].text, "r");
    }

    #[test]
    fn decoded_cells_do_not_freeze_colors_or_graphemes() {
        let mut vt = Terminal::new(16, 3);
        vt.write("\x1b[31me\u{301}e\u{308}中\x1b[0m".as_bytes());
        let first = vt.frame();
        assert_eq!(first.cells[0].text, "e\u{301}");
        assert_eq!(first.cells[1].text, "e\u{308}");
        assert_eq!(first.cells[2].glyph_width(), 2);
        assert_eq!(first.cells[3].flags & 16, 16);
        vt.write("\x1b]4;1;rgb:12/34/56\x07\r\x1b[31me\u{308}e\u{301}中".as_bytes());
        vt.write(b"\x1b[0;48;2;1;2;3m\x1b[3X\x1b[3C\x1b[48;2;4;5;6m\x1b[2X");
        let second = vt.frame();
        assert_eq!(second.cells[0].text, "e\u{308}");
        assert_eq!(second.cells[1].text, "e\u{301}");
        assert_eq!(second.cells[0].fg, 0x123456);
        assert_eq!(first.cells[0].fg, 0xd73925);
        for cell in &second.cells[4..9] {
            assert!(cell.text.is_empty());
        }
        assert_eq!(second.cells[6].bg, 0x010203);
        assert_eq!(second.cells[7].bg, 0x040506);
        assert_eq!(second.background_rows[0], 1);
    }

    #[test]
    fn scrolling_preserves_unicode_and_long_clusters_across_snapshots() {
        let mut vt = Terminal::new(16, 5);
        vt.write(
            "top\r\n\x1b[34;41m中ab\x1b[0m\r\ne\u{301}\r\ne\u{301}\u{308}\u{302}\r\nend".as_bytes(),
        );
        let old = vt.frame();
        vt.pending_paint.fill(RowDamage::default());
        vt.write(b"\r\nnext");
        let new = vt.frame();
        assert_eq!(new.cells[..64], old.cells[16..]);
        assert_eq!(old.background_rows[0], 2);
        assert_eq!(new.background_rows[0], 1);
        assert_eq!(new.cells[64].text, "n");
        assert_eq!(old.cells[0].text, "t");
        vt.write(b"\r\nmore");
        assert_eq!(vt.frame().cells[..64], new.cells[16..]);
    }

    #[test]
    fn reflow_and_dirty_row_reuse() {
        let mut vt = Terminal::new(10, 4);
        vt.write("a\u{301}\u{302}\u{303}\r\n第二行".as_bytes());
        let first = vt.frame();
        vt.write(b"\x1b[2;1H\x1b[2Kabc");
        let second = vt.frame();
        assert_eq!(first.cells[..10], second.cells[..10]);
        assert_eq!(second.cells[10].text, "a");
        // Different dimensions but the same number of cells.
        vt.resize(8, 5, 9, 18);
        let next = vt.frame();
        assert_eq!((next.cols, next.rows), (8, 5));
        assert_eq!(next.cells[8].text, "a");
        assert_eq!(next.cells[0], first.cells[0]);
        vt.resize(0, 0, 0, 0);
        assert_eq!(vt.frame().cells.len(), 1);
    }

    #[test]
    fn ime_follows_hidden_cursor_without_painting_it() {
        let mut vt = Terminal::new(120, 32);
        // Pi positions the terminal cursor for the IME but draws its own caret.
        vt.write(b"\x1b[?2026h\x1b[29;1Habc\x1b[29;4H\x1b[?25l\x1b[?2026l");
        let frame = vt.frame();
        assert_eq!(frame.ime_cell(), Some((3, 28)));
        assert_eq!(frame.cursor, None);
        assert!(frame.cursor_span(true, true).is_none());
        vt.write(b"\x1b[30;8H");
        assert_eq!(vt.frame().ime_cell(), Some((7, 29)));
        vt.write(b"\x1b[?25h");
        let frame = vt.frame();
        assert_eq!(frame.cursor, Some((7, 29, 0)));
        assert_eq!(frame.ime_cell(), Some((7, 29)));
    }

    #[test]
    fn ime_hidden_cursor_respects_wide_text_wrap_and_viewport() {
        let mut vt = Terminal::new(6, 3);
        vt.write("\x1b[?25l1234中".as_bytes());
        assert_eq!(vt.frame().ime_cell(), Some((0, 1)));
        vt.write("文".as_bytes());
        assert_eq!(vt.frame().ime_cell(), Some((2, 1)));
        vt.write(b"\r\n3\r\n4");
        vt.scroll(1);
        assert_eq!(vt.frame().ime_cell(), None);
        assert!(vt.bottom());
        assert_eq!(vt.frame().ime_cell(), Some((1, 2)));
    }

    #[test]
    fn ime_anchor_tracks_real_and_pending_wrap() {
        let mut vt = Terminal::new(6, 3);
        vt.write("1234中".as_bytes());
        assert_eq!(vt.frame().ime_cell(), Some((0, 1)));
        vt.write("文".as_bytes());
        assert_eq!(vt.frame().ime_cell(), Some((2, 1)));
        vt.write(b"\r\n");
        assert_eq!(vt.frame().ime_cell(), Some((0, 2)));
        vt.write(b"abcdef");
        assert_eq!(vt.frame().ime_cell(), Some((0, 2)));
    }
    #[test]
    fn kitty_keyboard_follows_foreground_application() {
        let mut vt = Terminal::new(80, 24);
        assert!(!vt.kitty_keyboard());
        vt.write(b"\x1b[>1u");
        assert!(vt.kitty_keyboard());
        vt.write(b"\x1b[<u");
        assert!(!vt.kitty_keyboard());
    }

    #[test]
    fn mode_2048_reports_resize_without_waiting_for_pty_output() {
        let mut vt = Terminal::new(80, 24);
        assert_eq!(vt.write(b"\x1b[?2048h"), b"\x1b[48;24;80;384;640t");
        assert!(vt.resize(90, 28, 9, 18));
        assert_eq!(vt.drain_replies(), b"\x1b[48;28;90;504;810t");
        assert!(vt.drain_replies().is_empty());
        assert!(vt.resize(90, 28, 9, 18));
        assert!(vt.drain_replies().is_empty());
        assert!(vt.resize(90, 28, 11, 20));
        assert_eq!(vt.drain_replies(), b"\x1b[48;28;90;560;990t");
        vt.write(b"\x1b[?2048l");
        assert!(vt.resize(80, 24, 8, 16));
        assert!(vt.drain_replies().is_empty());
    }

    #[test]
    fn split_queries_and_reply_limit() {
        let mut vt = Terminal::new(50, 8);
        assert!(vt.write(b"\x1b[2;3H\x1b[6").is_empty());
        assert_eq!(vt.write(b"n\x1b[5n"), b"\x1b[2;3R\x1b[0n");
        let response = vt.write(&b"\x1b[6n".repeat(180_000));
        assert!(response.len() <= 1024 * 1024);
        assert!(response.ends_with(b"\x1b[2;3R"));
        assert_eq!(vt.write(b"\x1b[6n"), b"\x1b[2;3R");
    }

    fn kitty_path(options: &str, path: &std::path::Path) -> Vec<u8> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let encoded = STANDARD.encode(path.as_os_str().as_encoded_bytes());
        format!("\x1b_G{options};{encoded}\x1b\\").into_bytes()
    }

    #[test]
    fn kitty_file_query_and_fragmented_placement() {
        use std::io::Write;
        let mut vt = Terminal::new(20, 5);
        vt.write(b"\x1b[?1049h");
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&[4, 8, 15, 255, 2, 3, 5, 255]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("any name");
        std::os::unix::fs::symlink(file.path(), &alias).unwrap();
        let query = kitty_path("a=q,t=f,f=32,s=1,v=1,i=12,S=4", &alias);
        assert_eq!(vt.write(&query), b"\x1b_Gi=12;OK\x1b\\");
        assert!(vt.frame().images.is_empty());

        let cmd = kitty_path(
            "i=37,p=5,a=T,v=1,s=1,t=f,f=32,S=4,O=4,z=-2,q=2",
            file.path(),
        );
        for byte in cmd.chunks(1) {
            assert!(vt.write(byte).is_empty());
        }
        let frame = vt.frame();
        assert_eq!(frame.images.len(), 1);
        let im = &frame.images[0];
        assert_eq!((im.id, im.z), (37, -2));
        assert_eq!(im.texture.as_bytes(0).unwrap(), [5, 3, 2, 255]);
        assert!(file.path().exists());
    }

    #[test]
    fn kitty_temporary_file_only_removes_marked_files() {
        use std::io::Write;
        let mut vt = Terminal::new(20, 5);
        let cmd = "a=T,t=t,i=5,f=32,s=1,v=1";
        let mut plain = tempfile::NamedTempFile::new().unwrap();
        plain.write_all(&[4, 8, 15, 255]).unwrap();
        assert_eq!(
            vt.write(&kitty_path(cmd, plain.path())),
            b"\x1b_Gi=5;OK\x1b\\"
        );
        assert!(plain.path().exists());
        assert_eq!(vt.frame().images.len(), 1);

        let mut tmp = tempfile::Builder::new()
            .prefix("tty-graphics-protocol-")
            .tempfile()
            .unwrap();
        tmp.write_all(&[4, 8, 16, 255]).unwrap();
        assert_eq!(
            vt.write(&kitty_path(cmd, tmp.path())),
            b"\x1b_Gi=5;OK\x1b\\"
        );
        assert!(!tmp.path().exists());
        assert_eq!(
            vt.frame().images[0].texture.as_bytes(0).unwrap(),
            [16, 8, 4, 255]
        );
    }

    #[test]
    fn kitty_file_errors_are_uniform_and_special_files_are_not_read() {
        use std::{ffi::CString, os::unix::fs::symlink};
        let mut vt = Terminal::new(20, 5);
        let dir = tempfile::tempdir().unwrap();
        let short = dir.path().join("short");
        std::fs::write(&short, [1, 2, 3]).unwrap();
        let pipe = dir.path().join("tty-graphics-protocol-pipe");
        let name = CString::new(pipe.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: name is a terminated string in our private temporary directory.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let device = dir.path().join("device");
        symlink("/dev/null", &device).unwrap();
        let query = "a=q,t=f,i=11,f=32,s=1,v=1";
        let error = b"\x1b_Gi=11;EBADF:Failed to read image file\x1b\\";
        for path in [
            dir.path(),
            &dir.path().join("missing"),
            &short,
            &device,
            &pipe,
        ] {
            assert_eq!(vt.write(&kitty_path(query, path)), error);
        }
        assert!(
            vt.write(&kitty_path("a=T,t=t,i=11,f=32,s=1,v=1,q=2", &pipe))
                .is_empty()
        );
        assert!(pipe.exists());
        assert!(vt.frame().images.is_empty());
        assert_eq!(vt.write(b"\x1b[5n"), b"\x1b[0n");
    }

    #[test]
    fn kitty_shared_memory_reads_the_requested_range_and_unlinks() {
        use std::{ffi::CString, fs::File, os::fd::FromRawFd, path::Path};
        let name = format!("/pico-image-{}", std::process::id());
        let cname = CString::new(name.as_str()).unwrap();
        // SAFETY: create an exclusive object and map its own initialized page.
        unsafe {
            let fd = libc::shm_open(
                cname.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
                0o600,
            );
            assert!(fd >= 0, "{}", std::io::Error::last_os_error());
            let file = File::from_raw_fd(fd);
            let len = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            file.set_len(len as u64).unwrap();
            let page = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            );
            assert_ne!(page, libc::MAP_FAILED);
            std::slice::from_raw_parts_mut(page.cast::<u8>(), len)[4..8]
                .copy_from_slice(&[2, 3, 5, 255]);
            assert_eq!(libc::munmap(page, len), 0);
        }
        let mut vt = Terminal::new(20, 5);
        let cmd = kitty_path("a=T,t=s,i=9,f=32,s=1,v=1,O=4,S=4", Path::new(&name));
        let reply = vt.write(&cmd);
        // SAFETY: this also cleans up the name if the import failed to unlink it.
        assert_eq!(unsafe { libc::shm_unlink(cname.as_ptr()) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ENOENT)
        );
        assert_eq!(reply, b"\x1b_Gi=9;OK\x1b\\");
        assert_eq!(
            vt.frame().images[0].texture.as_bytes(0).unwrap(),
            [5, 3, 2, 255]
        );
    }

    #[test]
    fn kitty_consecutive_large_file_frames_keep_the_replacement_visible() {
        use std::os::unix::fs::FileExt;
        let mut vt = Terminal::new(32, 8);
        vt.resize(32, 8, 12, 24);
        // A sparse fixture still exercises libghostty's full import and
        // replacement allocations. Keep the same image id across frames.
        let file = tempfile::NamedTempFile::new().unwrap();
        let (width, height) = (5120u32, 2880u32);
        file.as_file()
            .set_len(u64::from(width * height * 4))
            .unwrap();
        for red in [85, 170] {
            file.as_file().write_all_at(&[red, 0, 0, 255], 0).unwrap();
            let cmd = kitty_path(
                &format!("a=T,f=32,s={width},v={height},t=f,i=42,C=1"),
                file.path(),
            );
            assert_eq!(vt.write(&cmd), b"\x1b_Gi=42;OK\x1b\\");
            let frame = vt.frame();
            assert_eq!(frame.images.len(), 1);
            let pixels = frame.images[0].texture.as_bytes(0).unwrap();
            assert_eq!(&pixels[..4], &[0, 0, red, 255]);
        }
    }

    fn kitty_direct(options: &str, encoded: &[u8], chunk: usize) -> Vec<u8> {
        let mut wire = format!("\x1b_Ga=T,{options},").into_bytes();
        let mut chunks = encoded.chunks(chunk).peekable();
        while let Some(data) = chunks.next() {
            let more = chunks.peek().is_some();
            wire.extend_from_slice(if more { b"m=1;" } else { b"m=0;" });
            wire.extend_from_slice(data);
            wire.extend_from_slice(b"\x1b\\");
            if more {
                wire.extend_from_slice(b"\x1b_G");
            }
        }
        wire
    }

    #[test]
    fn kitty_upload_skips_only_unchanged_fragments() {
        let mut vt = Terminal::new(20, 5);
        let before = vt.frame();
        vt.write(b"\x1b_Ga=T,f=24,s=2,v=1,i=7,C=1,m=1;QU");
        assert!(vt.unchanged_upload(&before));
        vt.write(b"JD\x1b\\");
        assert!(vt.unchanged_upload(&before));
        vt.write(b"\x1b_Gm=0;REVG\x1b\\");
        assert!(!vt.unchanged_upload(&before));
        let first = vt.frame();
        assert_eq!(first.images.len(), 1);

        // Repeat the placement, then begin a third upload in the same read.
        vt.write(b"\x1b_Ga=T,f=24,s=2,v=1,i=7,C=1,m=1;REVG\x1b\\");
        assert!(vt.unchanged_upload(&first));
        vt.write(b"\x1b_Gm=0;QUJD\x1b\\\x1b_Ga=T,f=24,s=2,v=1,i=7,C=1,m=1;QU");
        assert!(!vt.unchanged_upload(&first));
        let second = vt.frame();
        assert_ne!(first.images, second.images);
        assert!(vt.unchanged_upload(&second));
    }

    #[test]
    fn kitty_stalled_upload_does_not_hide_other_output() {
        let mut vt = Terminal::new(20, 5);
        let before = vt.frame();
        vt.write(b"\x1b_Ga=T,f=24,s=2,v=1,i=7,C=1,m=1;QUJD\x1b\\");
        assert!(vt.unchanged_upload(&before));
        vt.write(b"X\r");
        assert!(!vt.unchanged_upload(&before));
        let text = vt.frame();
        assert_eq!(text.cells[0].text, "X");
        assert!(vt.unchanged_upload(&text));
        vt.write(b"\x1b[3;4H");
        assert!(!vt.unchanged_upload(&text));
        let moved = vt.frame();
        assert_eq!(moved.ime_position, Some((3, 2)));
        vt.write(b"\x1b_Gm=0;REVG\x1b\\");
        assert!(!vt.unchanged_upload(&moved));
        assert_eq!(vt.frame().images.len(), 1);
    }

    #[test]
    fn kitty_direct_chunks_survive_fragmentation_and_replacement() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut vt = Terminal::new(40, 12);
        // Cover short, exact and oversized APC payloads, including both
        // kinds of padding. PTY reads need not align with the APCs.
        for (width, height, chunk, read) in [
            (12, 1, 4096, 1),
            (32, 24, 4096, 4095),
            (41, 25, 4096, 17),
            (47, 22, 8192, 4096),
            (128, 127, 4096, 32768),
            (480, 264, 1_000_000, 4095),
        ] {
            let rgba: Vec<u8> = (0..width * height * 4)
                .map(|i| (i * 73 + i / 11) as u8)
                .collect();
            let encoded = STANDARD.encode(&rgba);
            let options = format!("f=32,s={width},v={height},i=21,p=1,c=4,r=2,C=1");
            let wire = kitty_direct(&options, encoded.as_bytes(), chunk);
            let replies: Vec<_> = wire.chunks(read).flat_map(|part| vt.write(part)).collect();
            assert_eq!(replies, b"\x1b_Gi=21,p=1;OK\x1b\\");
            let frame = vt.frame();
            assert_eq!(frame.images.len(), 1);
            let pixels = frame.images[0].texture.as_bytes(0).unwrap();
            let mut expected = rgba;
            for p in expected.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            assert_eq!(pixels.len(), expected.len());
            assert!(
                pixels == expected,
                "{width}x{height}, chunk={chunk}, read={read}"
            );
        }
    }

    #[test]
    fn kitty_direct_invalid_base64_does_not_publish_pixels() {
        let mut vt = Terminal::new(20, 5);
        for index in [0, 15, 31, 32, 63, 64, 4095] {
            let mut payload = vec![b'A'; 4096];
            payload[index] = b'!';
            vt.write(b"\x1b_Ga=T,f=32,s=32,v=24,i=9;");
            vt.write(&payload);
            vt.write(b"\x1b\\");
            assert!(vt.frame().images.is_empty(), "invalid byte at {index}");
        }
        let mut valid = b"\x1b_Ga=T,f=32,s=16,v=1,i=9;".to_vec();
        valid.extend([b'A'; 86]); // 64 bytes without trailing "==".
        valid.extend_from_slice(b"\x1b\\");
        assert_eq!(vt.write(&valid), b"\x1b_Gi=9;OK\x1b\\");
        assert_eq!(vt.frame().images.len(), 1);
    }

    #[test]
    fn kitty_direct_rgb_and_live_cache() {
        let mut vt = Terminal::new(20, 5);
        vt.resize(20, 5, 10, 18);
        vt.write(b"\x1b[2;3H\x1b_Ga=T,f=24,s=2,v=1,i=17,c=2,r=1,X=2,Y=1,z=-3;AQIDBAUG\x1b\\");
        let first = vt.frame();
        assert_eq!(first.images.len(), 1);
        let im = &first.images[0];
        assert_eq!((im.id, im.x, im.y, im.z), (17, 22, 19, -3));
        assert_eq!((im.image_width, im.image_height), (2, 1));
        assert_eq!(
            im.texture.as_bytes(0).unwrap(),
            &[3, 2, 1, 255, 6, 5, 4, 255]
        );
        let same = vt.frame();
        assert!(Arc::ptr_eq(&im.texture, &same.images[0].texture));
        assert_eq!(same.images[0].number, im.number);
        vt.write(b"\x1b_Ga=T,f=24,s=2,v=1,i=17;BwgJCgsM\x1b\\");
        let replaced = vt.frame();
        assert_ne!(replaced.images[0].number, im.number);
        assert_eq!(
            replaced.images[0].texture.as_bytes(0).unwrap(),
            &[9, 8, 7, 255, 12, 11, 10, 255]
        );
        vt.write(b"\x1b_Ga=d,d=A\x1b\\");
        assert!(vt.frame().images.is_empty());
        drop(vt);
        assert_eq!(
            im.texture.as_bytes(0).unwrap(),
            &[3, 2, 1, 255, 6, 5, 4, 255]
        );
    }

    #[test]
    fn kitty_rgba_crops_and_compression() {
        let mut vt = Terminal::new(12, 8);
        vt.write(b"\x1b_Ga=T,f=32,i=5,s=2,v=1,x=1,y=0,w=1,h=1,c=2,r=2;FB4ogDI8RgA=\x1b\\");
        let f = vt.frame();
        assert_eq!(f.images.len(), 1);
        let im = &f.images[0];
        assert_eq!(
            (im.image_width, im.image_height, im.width, im.height),
            (1, 1, 16, 32)
        );
        assert_eq!(im.texture.as_bytes(0).unwrap(), &[70, 60, 50, 0]);
        vt.write(b"\x1b_Ga=p,i=5,x=0,y=0,w=1,h=1;\x1b\\");
        let f = vt.frame();
        assert!(
            f.images
                .iter()
                .any(|p| p.number != im.number
                    && p.texture.as_bytes(0).unwrap() == [40, 30, 20, 128])
        );
        vt.write(b"\x1b_Ga=T,f=24,o=z,i=6,s=2,v=1;eJxjZGJmYWUDAAA+ABY=\x1b\\");
        assert!(
            vt.frame().images.iter().any(
                |p| p.id == 6 && p.texture.as_bytes(0).unwrap() == [3, 2, 1, 255, 6, 5, 4, 255]
            )
        );
    }

    #[test]
    fn kitty_invalid_media_names() {
        let mut vt = Terminal::new(12, 8);
        for medium in ["f", "t", "s"] {
            let command = format!("\x1b_Ga=T,t={medium},f=24,i=9,s=2,v=1;AA==\x1b\\");
            let response = vt.write(command.as_bytes());
            assert_eq!(response, b"\x1b_Gi=9;EBADF:Failed to read image file\x1b\\");
            assert!(vt.frame().images.is_empty());
        }
    }

    #[test]
    fn kitty_direct_and_file_png_have_identical_pixels() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut vt = Terminal::new(12, 8);
        vt.write(b"\x1b_Ga=T,f=100,i=7;iVBORw0KGgoAAAANSUhEUgAAIAEAAAABCAYAAACZiUteAAAAEUlEQVR4nGMQkdNoMLJxYwAABvMBj/HnFrMAAAAASUVORK5CYII=\x1b\\");
        assert!(vt.frame().images.is_empty());
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEUlEQVR4nGMQkdNoMLJxYwAABvMBj/HnFrMAAAAASUVORK5CYII=";
        let command = format!("\x1b_Ga=T,f=100,i=7;{png}\x1b\\");
        for chunk in command.as_bytes().chunks(7) {
            vt.write(chunk);
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), STANDARD.decode(png).unwrap()).unwrap();
        assert_eq!(
            vt.write(&kitty_path("a=T,t=f,f=100,i=8", file.path())),
            b"\x1b_Gi=8;OK\x1b\\"
        );
        let f = vt.frame();
        assert_eq!(f.images.len(), 2);
        for image in f.images.iter() {
            assert_eq!(
                image.texture.as_bytes(0).unwrap(),
                &[40, 30, 20, 128, 70, 60, 50, 0]
            );
        }
    }

    #[test]
    fn synchronized_output_mode_tracks_fragmented_sequences() {
        let mut vt = Terminal::new(80, 24);
        assert!(!vt.mode(2026));
        vt.write(b"\x1b[?202");
        assert!(!vt.mode(2026));
        vt.write(b"6hfoo");
        assert!(vt.mode(2026));
        let epoch = vt.sync_epoch();
        vt.write(b"bar\x1b[?2026l\x1b[?2026h");
        assert!(vt.mode(2026));
        assert_eq!(vt.sync_epoch(), epoch + 1);
        vt.write(b"\x1b[?2026l");
        assert!(!vt.mode(2026));
        assert_eq!(vt.sync_epoch(), epoch + 2);
    }

    #[test]
    fn retained_snapshots_and_dirty_rows_across_bitmap_words() {
        let mut vt = Terminal::new(8, 130);
        vt.write(b"abc\x1b[65;1HX\x1b[130;1HY");
        let retained = vt.frame();
        vt.write("\x1b[65;1H宽\x1b[130;1Hc\u{301}\u{302}\u{303}".as_bytes());
        let next = vt.frame();
        assert_eq!(retained.cells[8 * 64].text, "X");
        assert_eq!(next.cells[8 * 64].text, "宽");
        assert_eq!(next.cells[8 * 129].text, "c\u{301}\u{302}\u{303}");
        let grid = next.cells.as_ptr();
        let text = next.cells[0].text.as_ptr();
        drop(next);
        vt.write(b"\x1b[1;1Hz");
        let last = vt.frame();
        assert_eq!(last.cells.as_ptr(), grid);
        assert_eq!(last.cells[0].text.as_ptr(), text);
        assert_eq!(last.cells[0].text, "z");
        assert_eq!(retained.cells[0].text, "a");
    }

    #[test]
    fn kitty_cache_survives_text_edits_and_identical_retransmission() {
        let mut vt = Terminal::new(20, 5);
        let cmd = b"\x1b_Ga=T,f=32,i=1,s=2,v=1,c=2,r=1,C=1;AQID/wQFBv8=\x1b\\";
        vt.write(cmd);
        let first = vt.frame();
        assert!(first.images[0].opaque);
        vt.write(b"\x1b[4;3HA");
        let same = vt.frame();
        assert!(Arc::ptr_eq(&first.images, &same.images));
        vt.write(b"\x1b[H");
        vt.write(cmd);
        let retransmitted = vt.frame();
        assert!(Arc::ptr_eq(
            &first.images[0].texture,
            &retransmitted.images[0].texture
        ));
        assert!(vt.resize(20, 5, 12, 18));
        let resized = vt.frame();
        assert_eq!(
            (resized.images[0].width, resized.images[0].height),
            (24, 18)
        );
        assert!(Arc::ptr_eq(
            &first.images[0].texture,
            &resized.images[0].texture
        ));
        vt.write(b"\x1b_Ga=T,f=32,i=1,s=2,v=1,c=2,r=1,C=1;AQID/wQFBgA=\x1b\\");
        let alpha = vt.frame();
        assert!(!alpha.images[0].opaque);
        assert!(!Arc::ptr_eq(
            &first.images[0].texture,
            &alpha.images[0].texture
        ));
    }

    #[test]
    fn fixed_pixel_image_moves_when_only_cell_dimensions_change() {
        let mut vt = Terminal::new(20, 5);
        vt.write(b"\x1b[2;3H\x1b_Ga=T,f=24,i=1,s=2,v=1,C=1;AQIDBAUG\x1b\\");
        let before = vt.frame();
        assert_eq!((before.images[0].x, before.images[0].y), (16, 16));
        assert!(vt.resize(20, 5, 11, 21));
        let after = vt.frame();
        assert_eq!((after.images[0].x, after.images[0].y), (22, 21));
        assert!(Arc::ptr_eq(
            &before.images[0].texture,
            &after.images[0].texture
        ));
    }

    #[test]
    fn kitty_same_id_on_alternate_screen() {
        let mut vt = Terminal::new(20, 5);
        vt.write(b"\x1b_Ga=T,f=24,i=1,s=1,v=1,C=1;AQID\x1b\\");
        let main = vt.frame();
        vt.write(b"\x1b[?1049h\x1b_Ga=T,f=24,i=1,s=1,v=1,C=1;BAUG\x1b\\");
        let alternate = vt.frame();
        assert_eq!(
            alternate.images[0].texture.as_bytes(0).unwrap(),
            &[6, 5, 4, 255]
        );
        vt.write(b"\x1b[?1049l");
        assert_eq!(
            vt.frame().images[0].texture.as_bytes(0).unwrap(),
            main.images[0].texture.as_bytes(0).unwrap()
        );
        vt.write(b"\x1bc");
        assert!(vt.frame().images.is_empty());
    }

    #[test]
    fn kitty_multirow_crop_uses_source_stride_and_visible_alpha_only() {
        let mut vt = Terminal::new(20, 5);
        // 2x2 RGBA, only the second column is opaque.
        vt.write(b"\x1b_Ga=T,f=32,i=1,s=2,v=2,x=1,w=1,h=2;AQIDAAQFBv8HCAkACgsM/w==\x1b\\");
        let f = vt.frame();
        let crop = &f.images[0];
        assert!(crop.opaque);
        assert_eq!(
            crop.texture.as_bytes(0).unwrap(),
            &[6, 5, 4, 255, 12, 11, 10, 255]
        );
    }

    #[test]
    #[ignore = "Manual VT snapshot benchmark, run with --ignored --nocapture"]
    fn bench_snapshots() {
        use std::{
            hint::black_box,
            time::{Duration, Instant},
        };
        fn measure(vt: &mut Terminal, label: &str, writes: [&[u8]; 2], expected: usize) {
            let mut input = Duration::ZERO;
            let mut time = Duration::ZERO;
            let n = 200;
            for i in 0..n + 10 {
                let feed = Instant::now();
                vt.write(writes[i % 2]);
                let start = Instant::now();
                let frame = black_box(vt.frame());
                assert_eq!(frame.images.len(), expected);
                drop(frame);
                if i >= 10 {
                    input += start - feed;
                    time += start.elapsed();
                }
            }
            eprintln!(
                "{label} {:?} VT input, {:?} snapshot per frame ({n} frames)",
                input / n as u32,
                time / n as u32
            );
        }
        let mut vt = Terminal::new(160, 48);
        let full = |c: &str| {
            (1..=48)
                .map(|row| format!("\x1b[{row};1H{}", c.repeat(160)))
                .collect::<String>()
        };
        let text_a = full("a");
        let text_b = full("b");
        vt.write(text_a.as_bytes());
        let edit: [&[u8]; 2] = [b"\x1b[2;5HA", b"\x1b[2;5HB"];
        measure(&mut vt, "unchanged", [b"", b""], 0);
        measure(&mut vt, "one cell", edit, 0);
        measure(
            &mut vt,
            "full grid",
            [text_a.as_bytes(), text_b.as_bytes()],
            0,
        );
        let repaint = edit.map(|change| [text_a.as_bytes(), change].concat());
        measure(
            &mut vt,
            "repaint grid with one edit",
            repaint.each_ref().map(Vec::as_slice),
            0,
        );
        let log: [&[u8]; 2] = [
            b"\r\n\x1b[36m000001\x1b[m test log stream shell build 0123456789 abcdef",
            b"\r\n\x1b[36m000002\x1b[m test log stream shell build 0123456789 abcdef",
        ];
        let mut scrolling = Terminal::new(111, 38);
        for i in 0..38 {
            scrolling.write(log[i % 2]);
        }
        measure(&mut scrolling, "scroll one line", log, 0);
        for count in [4, 10] {
            let batch = log.map(|line| line.repeat(count));
            measure(
                &mut scrolling,
                &format!("scroll {count} lines"),
                batch.each_ref().map(Vec::as_slice),
                0,
            );
        }
        vt.write(b"\x1b[H");
        for id in 1..=256 {
            vt.write(
                format!("\x1b_Ga=T,f=24,s=2,v=1,i={id},c=1,r=1,C=1;AQIDBAUG\x1b\\").as_bytes(),
            );
        }
        measure(&mut vt, "one cell + 256 placements", edit, 256);
        // Alternate complete images with different bytes in every frame.
        // Count CPU conversion into RenderImage. No GPU or window is involved.
        let mut vt = Terminal::new(160, 48);
        for bits in [24, 32] {
            let options = format!("f={bits},i=1,s=512,v=288,c=160,r=48,C=1");
            let len = 512 * 288 * bits / 6;
            for chunk in [len, 4096] {
                let a = kitty_direct(&options, &vec![b'/'; len], chunk);
                let b = kitty_direct(&options, &vec![b'A'; len], chunk);
                let label = format!("512x288 f={bits} chunk={chunk}");
                measure(&mut vt, &label, [&a, &b], 1);
            }
        }
    }
}
