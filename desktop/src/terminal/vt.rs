//! Owned libghostty-vt terminal and snapshots for one desktop tab.
use std::{
    collections::HashMap,
    ffi::c_void,
    io::Cursor,
    ptr::NonNull,
    slice,
    sync::{
        Arc, Once,
        atomic::{AtomicU64, Ordering},
    },
};

const IMAGE_BUDGET: usize = 24 * 1024 * 1024;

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
    /// Straight-alpha RGBA8, tightly packed after applying the source crop.
    pub rgba: Arc<[u8]>,
    pub z: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// A complete UTF-8 grapheme. Empty for unprinted cells and wide spacers.
    pub text: String,
    pub fg: u32,
    pub bg: u32,
    /// Bold, italic, underline, strike, spacer, wide lead (bits 0 through 5).
    pub flags: u8,
}

impl Cell {
    /// A spacer can also be the last cell before a soft wrap. Only the
    /// explicit wide lead flag proves a glyph occupies two columns.
    pub(crate) fn glyph_width(&self) -> usize {
        if self.flags & 32 != 0 { 2 } else { 1 }
    }
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            text: String::new(),
            fg: 0xecdbb2,
            bg: 0x252525,
            flags: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub cols: u16,
    pub rows: u16,
    /// Exactly rows * cols cells, in row-major order.
    pub cells: Vec<Cell>,
    /// Glyph-leading viewport coordinates and shape (block = 0, beam = 1, underline = 2).
    pub cursor: Option<(u16, u16, u8)>,
    pub pending_wrap: bool,
    pub images: Vec<Placement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CursorKind {
    Block,
    Beam,
    Underline,
    Outline,
    Preedit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorSpan {
    pub x: usize,
    pub y: usize,
    pub cols: usize,
    pub kind: CursorKind,
}

impl CursorSpan {
    pub fn inverts(self, x: usize, y: usize) -> bool {
        self.kind == CursorKind::Block && y == self.y && (self.x..self.x + self.cols).contains(&x)
    }
}

impl Frame {
    // The VT cursor can be left on the previous line while the next printable
    // grapheme is already destined for column zero. At the bottom it scrolls.
    pub fn ime_cell(&self) -> Option<(usize, usize)> {
        let (x, y, _) = self.cursor?;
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
        let width = self.cells.get(y * cols + x)?.glyph_width().min(cols - x);
        let kind = match (focused, composing, shape) {
            (false, _, _) => CursorKind::Outline,
            (true, true, _) => CursorKind::Preedit,
            (_, _, 1) => CursorKind::Beam,
            (_, _, 2) => CursorKind::Underline,
            _ => CursorKind::Block,
        };
        Some(CursorSpan {
            x,
            y,
            cols: width,
            kind,
        })
    }
}

// These layouts mirror desktop/native/vt.c. Only the bridge knows the
// libghostty ABI. Its pointers never escape this module.
#[repr(C)]
struct RenderCell {
    fg: u32,
    bg: u32,
    len: u16,
    flags: u8,
    text: [u8; 5],
    extra: *const u8,
}

#[derive(Default)]
#[repr(C)]
struct FrameInfo {
    cols: u16,
    rows: u16,
    x: u16,
    y: u16,
    shape: u8,
    pending_wrap: bool,
}

#[derive(Default)]
#[repr(C)]
struct ImageInfo {
    generation: u64,
    pixels: *const u8,
    id: u32,
    x: i32,
    y: i32,
    z: i32,
    width: u32,
    height: u32,
    image_width: u32,
    image_height: u32,
    sx: u32,
    sy: u32,
    sw: u32,
    sh: u32,
    channels: u32,
}

type ImageKey = (u32, u64, u32, u32, u32, u32);
type ImageCache = HashMap<ImageKey, (u64, Arc<[u8]>)>;

// The C side has checked the PNG signature and IHDR size before allocating
// a bounded destination. Keep decoder scratch space bounded independently.
fn decode_png(bytes: &[u8], rgba: &mut [u8], width: u32, height: u32) -> Option<()> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: IMAGE_BUDGET,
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
    fn paw_vt_setup() -> bool;
    fn paw_vt_new(cols: u16, rows: u16) -> *mut c_void;
    fn paw_vt_free(v: *mut c_void);
    fn paw_vt_write(v: *mut c_void, bytes: *const u8, n: usize, len: *mut usize) -> *const u8;
    fn paw_vt_resize(v: *mut c_void, cols: u16, rows: u16, width: u16, height: u16) -> bool;
    fn paw_vt_scroll(v: *mut c_void, lines: i32, bottom: bool);
    fn paw_vt_mode(v: *const c_void, number: u16) -> bool;
    fn paw_vt_title(v: *const c_void, len: *mut usize) -> *const u8;
    fn paw_vt_frame(v: *mut c_void, info: *mut FrameInfo) -> *const RenderCell;
    fn paw_vt_images(v: *mut c_void) -> bool;
    fn paw_vt_next_image(v: *mut c_void, image: *mut ImageInfo) -> bool;
}

/// A terminal has one owner. Access it serially even if moved to a worker.
pub struct Terminal(NonNull<c_void>, ImageCache);

// SAFETY: All native allocations belong to this instance. Callbacks run
// synchronously on the caller's thread with no thread-affine resources.
// NonNull keeps Terminal !Sync, so a concurrent caller must use a lock.
unsafe impl Send for Terminal {}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: Only new() constructs a Terminal and it is never duplicated.
        unsafe { paw_vt_free(self.0.as_ptr()) }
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
        Self(
            NonNull::new(ptr).expect("unable to allocate libghostty terminal"),
            ImageCache::new(),
        )
    }

    /// Feed remote output and return only protocol replies destined for the PTY.
    pub fn write(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut len = 0;
        // SAFETY: Input is read synchronously. The response is borrowed from
        // this terminal and copied before another operation may invalidate it.
        unsafe {
            let ptr = paw_vt_write(self.0.as_ptr(), bytes.as_ptr(), bytes.len(), &mut len);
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
        // SAFETY: The dimensions are valid and the terminal exclusively held.
        unsafe {
            paw_vt_resize(
                self.0.as_ptr(),
                cols,
                rows,
                cell_w.clamp(1, 4096),
                cell_h.clamp(1, 4096),
            )
        }
    }

    /// Positive values reveal older lines, negative values scroll toward the bottom.
    pub fn scroll(&mut self, lines: i32) {
        // SAFETY: The bridge widens the delta to a 64-bit intptr_t before negation.
        unsafe { paw_vt_scroll(self.0.as_ptr(), lines, false) }
    }

    pub fn bottom(&mut self) {
        // SAFETY: The owned handle is live for the duration of the call.
        unsafe { paw_vt_scroll(self.0.as_ptr(), 0, true) }
    }

    /// Query a DEC private mode, e.g. 1 for cursor keys or 2004 for bracketed paste.
    pub fn mode(&self, n: u16) -> bool {
        // SAFETY: Read-only query on a live terminal.
        unsafe { paw_vt_mode(self.0.as_ptr(), n) }
    }

    pub fn title(&self) -> String {
        let mut len = 0;
        // SAFETY: The title belongs to this terminal until the next mutation.
        unsafe {
            let ptr = paw_vt_title(self.0.as_ptr(), &mut len);
            if len == 0 || ptr.is_null() {
                return String::new();
            }
            String::from_utf8_lossy(slice::from_raw_parts(ptr, len)).into_owned()
        }
    }

    fn placements(&mut self) -> Vec<Placement> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut images = Vec::new();
        let mut visible = ImageCache::new();
        let mut remaining = IMAGE_BUDGET;
        // SAFETY: A render update succeeded immediately before this call. The
        // iterator borrows that render state until the next update.
        if !unsafe { paw_vt_images(self.0.as_ptr()) } {
            self.1.clear();
            return images;
        }
        let mut im = ImageInfo::default();
        // SAFETY: The iterator and image store belong to this live terminal.
        while unsafe { paw_vt_next_image(self.0.as_ptr(), &mut im) } {
            let key = (im.id, im.generation, im.sx, im.sy, im.sw, im.sh);
            let (number, rgba) = if let Some(pixels) = visible.get(&key) {
                pixels.clone()
            } else {
                let size = im.sw as usize * im.sh as usize * 4;
                if size > remaining {
                    continue;
                }
                remaining -= size;
                let pixels = self.1.remove(&key).unwrap_or_else(|| {
                    // SAFETY: The bridge checks dimensions, crop bounds, byte
                    // count and format. This slice is copied before advancing.
                    let channels = im.channels as usize;
                    let stride = im.image_width as usize * channels;
                    let source = unsafe {
                        slice::from_raw_parts(im.pixels, stride * im.image_height as usize)
                    };
                    let data: Arc<[u8]> = if channels == 4 && im.sw == im.image_width {
                        let offset = im.sy as usize * stride;
                        Arc::from(&source[offset..offset + size])
                    } else {
                        let mut dst = vec![0u8; size];
                        for (row, out) in dst.chunks_exact_mut(im.sw as usize * 4).enumerate() {
                            let offset =
                                (im.sy as usize + row) * stride + im.sx as usize * channels;
                            let line = &source[offset..offset + im.sw as usize * channels];
                            if channels == 4 {
                                out.copy_from_slice(line);
                            } else {
                                for (rgb, rgba) in line.chunks_exact(3).zip(out.chunks_exact_mut(4))
                                {
                                    rgba.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                                }
                            }
                        }
                        dst.into()
                    };
                    (NEXT.fetch_add(1, Ordering::Relaxed), data)
                });
                visible.insert(key, pixels.clone());
                pixels
            };
            images.push(Placement {
                id: im.id,
                number,
                x: im.x,
                y: im.y,
                width: im.width,
                height: im.height,
                image_width: im.sw,
                image_height: im.sh,
                rgba,
                z: im.z,
            });
        }
        self.1 = visible;
        images
    }

    pub fn frame(&mut self) -> Frame {
        let mut info = FrameInfo::default();
        // SAFETY: The bridge initializes info even on failure. On success it
        // returns rows * cols initialized cells borrowed until the next mutation.
        let ptr = unsafe { paw_vt_frame(self.0.as_ptr(), &mut info) };
        let count = usize::from(info.cols) * usize::from(info.rows);
        let cells = if ptr.is_null() {
            vec![Cell::default(); count]
        } else {
            // SAFETY: Native storage and overflow graphemes stay alive through
            // the conversion. The returned frame contains only Rust-owned data.
            let raw = unsafe { slice::from_raw_parts(ptr, count) };
            raw.iter()
                .map(|cell| {
                    let len = usize::from(cell.len);
                    let bytes = if len <= cell.text.len() {
                        &cell.text[..len]
                    } else {
                        // SAFETY: The bridge only sets len > 5 after a successful
                        // allocation and complete UTF-8 copy into extra.
                        unsafe { slice::from_raw_parts(cell.extra, len) }
                    };
                    Cell {
                        text: String::from_utf8_lossy(bytes).into_owned(),
                        fg: cell.fg,
                        bg: cell.bg,
                        flags: cell.flags,
                    }
                })
                .collect()
        };
        let cursor = (!ptr.is_null() && info.x < info.cols && info.y < info.rows)
            .then_some((info.x, info.y, info.shape));
        Frame {
            cols: info.cols,
            rows: info.rows,
            cells,
            cursor,
            pending_wrap: info.pending_wrap,
            images: if ptr.is_null() {
                Vec::new()
            } else {
                self.placements()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_style_and_true_color() {
        let mut vt = Terminal::new(12, 3);
        let blank = vt.frame();
        assert_eq!(blank.cells, vec![Cell::default(); 36]);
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
        vt.bottom();
        assert_eq!(vt.frame(), last);
        vt.write(b"\x1b[?1049hother");
        assert!(vt.mode(1049));
        vt.write(b"\x1b[?1049l");
        assert_eq!(vt.frame(), last);
        assert_eq!(other.frame().cells[0], Cell::default());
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
        assert_eq!(&*im.rgba, &[1, 2, 3, 255, 4, 5, 6, 255]);
        let same = vt.frame();
        assert!(Arc::ptr_eq(&im.rgba, &same.images[0].rgba));
        assert_eq!(same.images[0].number, im.number);
        vt.write(b"\x1b_Ga=T,f=24,s=2,v=1,i=17;BwgJCgsM\x1b\\");
        let replaced = vt.frame();
        assert_ne!(replaced.images[0].number, im.number);
        assert_eq!(&*replaced.images[0].rgba, &[7, 8, 9, 255, 10, 11, 12, 255]);
        vt.write(b"\x1b_Ga=d,d=A\x1b\\");
        assert!(vt.frame().images.is_empty());
        drop(vt);
        assert_eq!(&*im.rgba, &[1, 2, 3, 255, 4, 5, 6, 255]);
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
        assert_eq!(&*im.rgba, &[50, 60, 70, 0]);
        vt.write(b"\x1b_Ga=p,i=5,x=0,y=0,w=1,h=1;\x1b\\");
        let f = vt.frame();
        assert!(
            f.images
                .iter()
                .any(|p| p.number != im.number && *p.rgba == [20, 30, 40, 128])
        );
        vt.write(b"\x1b_Ga=T,f=24,o=z,i=6,s=2,v=1;eJxjZGJmYWUDAAA+ABY=\x1b\\");
        assert!(
            vt.frame()
                .images
                .iter()
                .any(|p| p.id == 6 && *p.rgba == [1, 2, 3, 255, 4, 5, 6, 255])
        );
    }

    #[test]
    fn kitty_png_and_unsafe_media() {
        let mut vt = Terminal::new(12, 8);
        for medium in ["f", "t", "s"] {
            let command = format!("\x1b_Ga=T,t={medium},f=24,i=9,s=2,v=1;AQIDBAUG\x1b\\");
            let response = vt.write(command.as_bytes());
            assert!(!response.windows(2).any(|v| v == b"OK"));
            assert!(vt.frame().images.is_empty());
        }
        vt.write(b"\x1b_Ga=T,f=100,i=7;iVBORw0KGgoAAAANSUhEUgAAIAEAAAABCAYAAACZiUteAAAAEUlEQVR4nGMQkdNoMLJxYwAABvMBj/HnFrMAAAAASUVORK5CYII=\x1b\\");
        assert!(vt.frame().images.is_empty());
        let command = b"\x1b_Ga=T,f=100,i=7;iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEUlEQVR4nGMQkdNoMLJxYwAABvMBj/HnFrMAAAAASUVORK5CYII=\x1b\\";
        for chunk in command.chunks(7) {
            vt.write(chunk);
        }
        let f = vt.frame();
        assert_eq!(f.images.len(), 1);
        assert_eq!(&*f.images[0].rgba, &[20, 30, 40, 128, 50, 60, 70, 0]);
    }
}
