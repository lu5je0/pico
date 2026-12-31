//! Font bytes belong to the APK once per process. FreeType faces and glyph
//! caches belong to their GL thread and are destroyed with that thread.
use jni_sys::{JNIEnv, jbyteArray, jclass, jintArray, jobject};
use pico_raster::{
    Rasterizer, STYLES,
    grid::{decorations, glyph_width},
};
use std::{cell::RefCell, sync::OnceLock};

static FONTS: [OnceLock<Box<[u8]>>; STYLES] = [const { OnceLock::new() }; STYLES];
thread_local! {
    static RASTER: RefCell<Rasterizer> = RefCell::default();
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_pico_android_GpuiGrid_gridSymbolRanges(
    env: *mut JNIEnv,
    _: jclass,
) -> jintArray {
    let ranges: Vec<_> = pico_raster::GRID_SYMBOL_RANGES
        .iter()
        .flat_map(|r| [*r.start() as i32, *r.end() as i32 + 1])
        .collect();
    let len = ranges.len() as i32;
    // SAFETY: the new int[] has exactly enough space for the range pairs.
    unsafe {
        let jni = &(**env).v1_4;
        let result = (jni.NewIntArray)(env, len);
        if !result.is_null() {
            (jni.SetIntArrayRegion)(env, result, 0, len, ranges.as_ptr());
        }
        result
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_pico_android_GpuiGrid_registerFont(
    env: *mut JNIEnv,
    _: jclass,
    style: i32,
    bytes: jbyteArray,
) -> i32 {
    let Some(slot) = FONTS.get(style as usize) else {
        return -1;
    };
    if bytes.is_null() {
        return -1;
    }
    // SAFETY: private JNI call with a live byte[]; no Java references escape.
    unsafe {
        let jni = &(**env).v1_4;
        let len = (jni.GetArrayLength)(env, bytes);
        if !(1..=16 * 1024 * 1024).contains(&len) {
            return -1;
        }
        let mut font = vec![0; len as usize].into_boxed_slice();
        (jni.GetByteArrayRegion)(env, bytes, 0, len, font.as_mut_ptr().cast());
        if (jni.ExceptionCheck)(env) {
            return -1;
        }
        slot.get_or_init(|| font);
    }
    0
}

// Nonnegative values encode the crop rectangle used by EmbeddedScene.
// -1 denotes a character outside JetBrains Mono. -2 is a hard error.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_io_pico_android_GpuiGrid_renderMask(
    env: *mut JNIEnv,
    _: jclass,
    buffer: jobject,
    width: i32,
    height: i32,
    pad: i32,
    px: f32,
    cw: f32,
    line: f32,
    code: i32,
    flags: i32,
    box_width: i32,
    box_height: i32,
) -> i64 {
    let Some(ch) = char::from_u32(code as u32) else {
        return -2;
    };
    let style = (flags & 3) as usize;
    if FONTS[style].get().is_none()
        || buffer.is_null()
        || !(1..=4096).contains(&width)
        || !(1..=4096).contains(&height)
        || !(0..width.min(height)).contains(&pad)
        || !(0.0..2048.).contains(&cw)
    {
        return -2;
    }
    // SAFETY: GL thread owns a dedicated direct buffer for the entire call.
    let pixels = unsafe {
        let jni = &(**env).v1_4;
        let ptr = (jni.GetDirectBufferAddress)(env, buffer).cast::<u32>();
        let len = (width * height) as usize;
        if ptr.is_null()
            || !ptr.is_aligned()
            || (jni.GetDirectBufferCapacity)(env, buffer) < (len * 4) as i64
        {
            return -2;
        }
        std::slice::from_raw_parts_mut(ptr, len)
    };
    RASTER.with_borrow_mut(|r| {
        r.resize(px, line);
        let m = match r.cell_glyph(
            |i| FONTS[i].get().unwrap(),
            ch,
            style,
            || {
                // Phone grids scale with the font, including shared previews.
                (
                    box_width as f32,
                    box_height as f32,
                    (px / 14.).round().max(1.),
                )
            },
        ) {
            Ok(Some(m)) => m,
            Ok(None) => return -1,
            Err(_) => return -2,
        };
        pixels.fill(0);
        let inset = if flags & 32 != 0 {
            (cw - m.advance * 0.5).max(0.).round() as i32
        } else {
            0
        };
        let x = pad + inset + m.left;
        let y = pad + m.top;
        let left = x.clamp(0, width);
        let right = (x + m.width as i32).clamp(0, width);
        let top = y.clamp(0, height);
        let bottom = (y + m.height() as i32).clamp(0, height);
        for row in top..bottom {
            for col in left..right {
                let a = m.alpha[(row - y) as usize * m.width + (col - x) as usize];
                pixels[(row * width + col) as usize] = u32::from(a) * 0x01010101;
            }
        }
        // Decorations cover the cell, including spaces, independently of ink.
        if flags & 12 != 0 {
            let end = (pad + (cw * glyph_width(flags as u8) as f32).round() as i32).min(width);
            let stroke = (px / 16.).round().max(1.) as i32;
            for dy in decorations(flags as u8, line, stroke as f32) {
                let start = pad + dy.round() as i32;
                for row in start..(start + stroke).min(height) {
                    pixels[(row * width + pad) as usize..(row * width + end) as usize]
                        .fill(u32::MAX);
                }
            }
            return 0;
        }
        if width > 255 || height > 255 || left >= right || top >= bottom {
            return 0;
        }
        u32::from_le_bytes([
            left as u8,
            top as u8,
            (right - left) as u8,
            (bottom - top) as u8,
        ]) as i64
    })
}
