//! The Android UI feeds the visible grid to the same GPUI scene and batcher
//! as the desktop terminal. Nothing here owns a Java reference or EGL surface.
mod font;
use gpui::android::EmbeddedScene;
use jni_sys::{JNIEnv, jclass, jobject};
use std::cell::RefCell;

thread_local! {
    static GRID: RefCell<EmbeddedScene> = RefCell::new(EmbeddedScene::default());
}

const EMPTY: u32 = u32::MAX;
// Atlas offsets are below 4096. GpuiGrid uses bit 15 of tile x for A8 masks.
const TERMINAL_MASK: u32 = 1 << 15;

/// The GL thread owns a direct ByteBuffer. Input is one (background, ink,
/// atlas tile, ink rectangle) tuple per cell. GPUI replaces it with packed GPU instances.
/// The high return word splits the background from the cursor and text so
/// negative-z Kitty placements can be inserted between them.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_pico_android_GpuiGrid_prepare(
    env: *mut JNIEnv,
    _: jclass,
    buffer: jobject,
    cols: i32,
    rows: i32,
    left: f32,
    top: f32,
    cw: f32,
    ch: f32,
    tile_w: i32,
    tile_h: i32,
    pad: i32,
    cx: i32,
    cy: i32,
    cursor_cols: i32,
    shape: i32,
    thickness: i32,
    beam: i32,
    paper: i32,
    extra_count: i32,
) -> i64 {
    if !(1..=512).contains(&cols)
        || !(1..=256).contains(&rows)
        || buffer.is_null()
        || !(cw > 0. && ch > 0.)
    {
        return -1;
    }
    let (cols, rows) = (cols as usize, rows as usize);
    let extra_count = extra_count as usize;
    if extra_count > rows * cols {
        return -1;
    }
    let words = (2 * rows * cols + 1 + extra_count) * EmbeddedScene::INSTANCE_WORDS;
    // SAFETY: private JNI method, invoked with an exclusive, direct ByteBuffer.
    let jni = unsafe { &(**env).v1_4 };
    let len = unsafe { (jni.GetDirectBufferCapacity)(env, buffer) };
    let ptr = unsafe { (jni.GetDirectBufferAddress)(env, buffer) }.cast::<u32>();
    if len < (words * 4) as i64 || ptr.is_null() || !ptr.is_aligned() {
        return -1;
    }
    let grid = unsafe { std::slice::from_raw_parts_mut(ptr, words) };
    GRID.with_borrow_mut(|scene| {
        let w = cw * cols as f32;
        let h = ch * rows as f32;
        scene.begin([left.round(), top.round(), w.ceil(), h.ceil()]);
        let x = |i: usize| (left + i as f32 * cw).round();
        let y = |i: usize| (top + i as f32 * ch).round();
        let mut backgrounds = 0_i64;
        for row in 0..rows {
            let height = y(row + 1) - y(row);
            if height <= 0. {
                continue;
            }
            let bg = |col| grid[(row * cols + col) * 4];
            let mut col = 0;
            while col < cols {
                let first = col;
                let color = bg(col);
                col += 1;
                while col < cols && bg(col) == color {
                    col += 1;
                }
                let width = x(col) - x(first);
                if color != 0 && color != paper as u32 && width > 0. {
                    scene.fill([x(first), y(row), width, height], color);
                    backgrounds += 1;
                }
            }
        }
        scene.next_layer();
        let mut cursor = |cx: usize, cy: usize, span: usize, kind: i32, color: u32| {
            let width = (x((cx + span).min(cols)) - x(cx)).max(1.);
            let height = (y(cy + 1) - y(cy)).max(1.);
            let dy = if kind == 2 {
                (height - thickness.max(1) as f32).max(0.)
            } else {
                0.
            };
            let dx = if kind == 1 {
                width.min(beam.max(1) as f32)
            } else {
                width
            };
            scene.fill([x(cx), y(cy) + dy, dx, height - dy], color);
        };
        for i in 0..extra_count {
            let offset = (rows * cols + i) * 4;
            let cell = grid[offset] as usize;
            if cell >= rows * cols {
                return -1;
            }
            let flags = grid[offset + 1];
            let kind = (flags & 3) as i32;
            if kind == 0 {
                grid[4 * cell + 1] = grid[offset + 2];
                // Background runs were already emitted. Preserve the visible
                // block color for the subsequent glyph compositing pass.
                grid[4 * cell] = grid[offset + 3];
            }
            cursor(
                cell % cols,
                cell / cols,
                1 + ((flags >> 2) & 1) as usize,
                kind,
                grid[offset + 3],
            );
        }
        if (cx as usize) < cols && (cy as usize) < rows {
            if shape == 0 {
                grid[4 * (cy as usize * cols + cx as usize)] = 0xecdbb2;
            }
            cursor(
                cx as usize,
                cy as usize,
                cursor_cols.clamp(1, 2) as usize,
                shape,
                0xecdbb2,
            );
        }
        scene.next_layer();
        for row in 0..rows {
            for col in 0..cols {
                let i = (row * cols + col) * 4;
                let tile = grid[i + 2];
                if tile != EMPTY {
                    let crop = grid[i + 3];
                    let [dx, dy, w, h] = crop.to_le_bytes();
                    let (w, h) = if crop == 0 {
                        (tile_w, tile_h)
                    } else {
                        (i32::from(w), i32::from(h))
                    };
                    let text_background = if tile & TERMINAL_MASK == 0 {
                        0
                    } else {
                        let bg = if grid[i] == 0 { paper as u32 } else { grid[i] };
                        bg | 0xff000000
                    };
                    let address =
                        (tile & !TERMINAL_MASK).wrapping_add(u32::from(dx) | (u32::from(dy) << 16));
                    scene.glyph(
                        [
                            x(col) - pad as f32 + dx as f32,
                            y(row) - pad as f32 + dy as f32,
                            w as f32,
                            h as f32,
                        ],
                        address,
                        grid[i + 1],
                        text_background,
                    );
                }
            }
        }
        let count = scene.finish(grid);
        (backgrounds << 32) | count as i64
    })
}
