//! Pixel masks for the terminal's four bundled faces. No platform font matching,
//! GL, UI types or OS-specific font metrics enter this layer.
pub mod background;
pub mod grid;
mod lines;
pub mod links;
pub use lines::GRID_SYMBOL_RANGES;
use freetype_sys as ft;
use std::{collections::HashMap, ptr};

pub const STYLES: usize = 4;
pub type FontSource = fn(usize) -> &'static [u8];

#[cfg(any(not(target_os = "android"), test))]
// Keep include_bytes! in one codegen unit, even when GPUI registers
// these same faces for shaping and the renderer uses them directly.
#[inline(never)]
pub fn bundled(style: usize) -> &'static [u8] {
    static FONTS: [&[u8]; STYLES] = [
        include_bytes!("../../assets/JetBrainsMonoNLNerdFontMono-Regular.ttf"),
        include_bytes!("../../assets/JetBrainsMonoNLNerdFontMono-SemiBold.ttf"),
        include_bytes!("../../assets/JetBrainsMonoNLNerdFontMono-Italic.ttf"),
        include_bytes!("../../assets/JetBrainsMonoNLNerdFontMono-SemiBoldItalic.ttf"),
    ];
    FONTS[style]
}

pub struct Mask {
    pub key: u64,
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub alpha: Vec<u8>,
    pub advance: f32,
}

impl Mask {
    pub fn height(&self) -> usize {
        self.alpha.len().checked_div(self.width).unwrap_or(0)
    }
}

// Never share a mutable FreeType face across rendering threads. Memory faces
// refer to immutable program data (APK assets on Android) for their lifetime.
struct Faces {
    library: ft::FT_Library,
    faces: [ft::FT_Face; STYLES],
    sizes: [u32; STYLES],
}

impl Drop for Faces {
    fn drop(&mut self) {
        // SAFETY: all non-null handles are owned, and faces must die first.
        unsafe {
            for face in self.faces {
                if !face.is_null() {
                    ft::FT_Done_Face(face);
                }
            }
            ft::FT_Done_FreeType(self.library);
        }
    }
}

fn check(error: ft::FT_Error) -> Result<(), String> {
    if error == 0 {
        Ok(())
    } else {
        Err(format!("FreeType error {error}"))
    }
}

impl Faces {
    fn new() -> Result<Self, String> {
        let mut library = ptr::null_mut();
        // SAFETY: output points to a writable handle.
        check(unsafe { ft::FT_Init_FreeType(&mut library) })?;
        Ok(Self {
            library,
            faces: [ptr::null_mut(); STYLES],
            sizes: [0; STYLES],
        })
    }

    fn load(
        &mut self,
        source: FontSource,
        style: usize,
        size: u32,
        ch: char,
        line: f32,
    ) -> Result<Option<Mask>, String> {
        // SAFETY: the source has static lifetime. All slot data is consumed
        // under exclusive access, before another load can mutate the slot.
        unsafe {
            if self.faces[style].is_null() {
                let bytes = source(style);
                let mut face = ptr::null_mut();
                check(ft::FT_New_Memory_Face(
                    self.library,
                    bytes.as_ptr(),
                    bytes.len().try_into().map_err(|_| "font too large")?,
                    0,
                    &mut face,
                ))?;
                self.faces[style] = face;
            }
            let face = self.faces[style];
            let index = ft::FT_Get_Char_Index(face, ch as _);
            if index == 0 {
                return Ok(None);
            }
            if self.sizes[style] != size {
                check(ft::FT_Set_Char_Size(face, size as _, 0, 0, 0))?;
                self.sizes[style] = size;
            }
            check(ft::FT_Load_Glyph(
                face,
                index,
                ft::FT_LOAD_RENDER | ft::FT_LOAD_NO_HINTING | ft::FT_LOAD_NO_BITMAP,
            ))?;
            let slot = &*(*face).glyph;
            let bitmap = &slot.bitmap;
            let (w, h) = (bitmap.width as usize, bitmap.rows as usize);
            if w > 4096
                || h > 4096
                || bitmap.pitch < bitmap.width
                || (w * h != 0
                    && (bitmap.buffer.is_null()
                        || bitmap.pixel_mode as u32 != ft::FT_PIXEL_MODE_GRAY))
            {
                return Err("invalid grayscale glyph mask".into());
            }
            let mut alpha = Vec::with_capacity(w * h);
            if w != 0 {
                for y in 0..h {
                    let src = bitmap.buffer.add(y * bitmap.pitch as usize);
                    alpha.extend_from_slice(std::slice::from_raw_parts(src, w));
                }
            }
            let scale = size as f32 / (64. * (*face).units_per_EM as f32);
            // Keep the unhinted outline. Snap its baseline, not individual
            // stems, to the nearest device pixel, including fractional DPI.
            let baseline = ((line + scale * ((*face).ascender as f32 + (*face).descender as f32))
                * 0.5)
                .round();
            Ok(Some(Mask {
                key: (u64::from(size) << 23) | ((style as u64) << 21) | ch as u64,
                left: slot.bitmap_left,
                top: baseline as i32 - slot.bitmap_top,
                width: w,
                alpha,
                advance: slot.linearHoriAdvance as f32 / 65536.,
            }))
        }
    }
}

/// One hot ASCII table and a bounded non-ASCII cache per renderer. Negative
/// entries denote coverage, never a FreeType error.
#[derive(Default)]
pub struct Rasterizer {
    lines: lines::Lines,
    size: u32,
    line: f32,
    faces: Option<Faces>,
    ascii: Vec<Option<Option<Mask>>>,
    other: HashMap<(usize, char), Option<Mask>>,
}

impl Rasterizer {
    pub fn resize(&mut self, px: f32, line: f32) {
        // Match the nearest Retina half-point strike at fractional DPI.
        // Keep PTY cell metrics independent; only quantize the outline size.
        let size = (px.round() * 64.) as u32;
        if (self.size, self.line) != (size, line) {
            self.size = size;
            self.line = line;
            self.ascii.clear();
            self.ascii.resize_with(128 * STYLES, || None);
            self.other.clear();
        }
    }

    /// The grid supplies snapped physical dimensions and pixels per point.
    /// Only grid symbols need the (potentially fractional) grid calculation.
    #[inline]
    pub fn cell_glyph(
        &mut self,
        source: FontSource,
        ch: char,
        style: usize,
        cell: impl FnOnce() -> (f32, f32, f32),
    ) -> Result<Option<&Mask>, String> {
        if lines::is_grid_symbol(ch) {
            return Ok(Some(self.lines.get(ch, cell)));
        }
        self.glyph(source, ch, style)
    }

    fn glyph(
        &mut self,
        source: FontSource,
        ch: char,
        style: usize,
    ) -> Result<Option<&Mask>, String> {
        if self.size == 0
            || self.size > 1024 * 64
            || style >= STYLES
            || !(0.0..4096.).contains(&self.line)
        {
            return Err("invalid terminal font metrics or style".into());
        }
        if self.faces.is_none() {
            self.faces = Some(Faces::new()?);
        }
        let faces = self.faces.as_mut().unwrap();
        let mut load = || faces.load(source, style, self.size, ch, self.line);
        if ch.is_ascii() {
            let slot = &mut self.ascii[style * 128 + ch as usize];
            if slot.is_none() {
                *slot = Some(load()?);
            }
            return Ok(slot.as_ref().unwrap().as_ref());
        }
        if self.other.len() >= 2048 {
            self.other.clear();
        }
        let mask = match self.other.entry((style, ch)) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(load()?),
        };
        Ok(mask.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_weight_search_highlight() {
        let mut r = Rasterizer::default();
        r.resize(27.77778, 37.);
        let mut rows = vec![];
        for style in 0..4 {
            let m = r.glyph(bundled, 'i', style).unwrap().unwrap();
            let y: Vec<_> = m
                .alpha
                .chunks(m.width)
                .enumerate()
                .filter(|(_, row)| row.iter().any(|&a| a >= 96))
                .map(|(j, _)| m.top + j as i32)
                .collect();
            rows.push(y);
        }
        let linux = r.glyph(bundled, 'i', 1).unwrap().unwrap().alpha.clone();
        r.resize(28., 37.);
        assert_eq!(r.glyph(bundled, 'i', 1).unwrap().unwrap().alpha, linux);
        assert_eq!(rows[0], rows[1]);
        assert_eq!(rows[0][..4], [7, 8, 9, 10]);
        assert_eq!(rows[0].last(), Some(&28));
    }

    #[test]
    fn retina_masks_retain_unmodified_grayscale() {
        let mut r = Rasterizer::default();
        r.resize(29., 39.);
        for style in 0..STYLES {
            let m = r.glyph(bundled, 'i', style).unwrap().unwrap();
            assert_eq!(m.top + m.height() as i32, 30);
            assert!(m.alpha.contains(&255));
            assert!(m.alpha.iter().any(|&a| a > 0 && a < 255));
        }
    }

    #[test]
    fn cache_covers_style_size_and_missing_chars() {
        let mut r = Rasterizer::default();
        r.resize(30., 42.);
        let key = r.glyph(bundled, 'i', 0).unwrap().unwrap().key;
        assert_ne!(key, r.glyph(bundled, 'i', 1).unwrap().unwrap().key);
        assert!(r.glyph(bundled, '中', 0).unwrap().is_none());
        assert!(r.glyph(bundled, 'i', 4).is_err());
        r.resize(26., 36.);
        assert_ne!(key, r.glyph(bundled, 'i', 0).unwrap().unwrap().key);
    }
}
