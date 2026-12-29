//! Embedded GPUI scenes for Android. The Activity owns the window and EGL
//! context. GPUI clips and orders primitives, then streams instanced quads
//! to the host's OpenGL ES renderer in physical pixels.
use crate::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ContentMask, DevicePixels, Hsla,
    MonochromeSprite, PrimitiveBatch, Quad, Rgba, ScaledPixels, Scene, TileId, point, rgb, size,
    solid_background,
};

/// One reusable scene per EGL render thread. The texture belongs to that context.
#[derive(Default)]
pub struct EmbeddedScene {
    scene: Scene,
    clip: ContentMask<ScaledPixels>,
}

fn rect([x, y, w, h]: [f32; 4]) -> Bounds<ScaledPixels> {
    Bounds::new(
        point(ScaledPixels(x), ScaledPixels(y)),
        size(ScaledPixels(w), ScaledPixels(h)),
    )
}

fn argb(color: Hsla) -> u32 {
    let c = Rgba::from(color);
    let byte = |n: f32| (n * 255.).round() as u8;
    u32::from_be_bytes([byte(c.a), byte(c.r), byte(c.g), byte(c.b)])
}

impl EmbeddedScene {
    /// xywh, atlas address, foreground and terminal paper (0 for native tiles).
    pub const INSTANCE_WORDS: usize = 7;

    /// Start a new frame, with bounds expressed as x, y, width, height.
    pub fn begin(&mut self, bounds: [f32; 4]) {
        self.scene.clear();
        self.clip.bounds = rect(bounds);
        self.scene.push_layer(self.clip.bounds);
    }

    /// Finish a non-overlapping group before painting over it.
    pub fn next_layer(&mut self) {
        self.scene.pop_layer();
        self.scene.push_layer(self.clip.bounds);
    }

    /// Paint an opaque rectangle with the supplied RGB.
    pub fn fill(&mut self, bounds: [f32; 4], color: u32) {
        self.scene.insert_primitive(Quad {
            bounds: rect(bounds),
            background: solid_background(rgb(color)),
            content_mask: self.clip.clone(),
            ..Default::default()
        });
    }

    /// Place a rasterized glyph. The low and high halves of tile are the
    /// physical x and y offsets in the host's glyph atlas.
    pub fn glyph(&mut self, bounds: [f32; 4], tile: u32, color: u32, text_background: u32) {
        self.scene.insert_glyph(MonochromeSprite {
            order: 0,
            text_background,
            bounds: rect(bounds),
            content_mask: self.clip.clone(),
            color: rgb(color).into(),
            transformation: Default::default(),
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Monochrome,
                },
                tile_id: TileId(tile),
                padding: 0,
                bounds: Bounds::new(
                    point(
                        DevicePixels((tile & 65535) as i32),
                        DevicePixels((tile >> 16) as i32),
                    ),
                    size(
                        DevicePixels(bounds[2] as i32),
                        DevicePixels(bounds[3] as i32),
                    ),
                ),
            },
        });
    }

    /// Stream the ordered batches as seven words per instance. A solid quad
    /// uses the reserved atlas address u32::MAX.
    pub fn finish(&mut self, output: &mut [u32]) -> usize {
        self.scene.pop_layer();
        self.scene.finish();
        let mut count = 0;
        let mut emit = |b: Bounds<ScaledPixels>, tile: u32, color: Hsla, paper: u32| {
            let i = count * Self::INSTANCE_WORDS;
            output[i..i + Self::INSTANCE_WORDS].copy_from_slice(&[
                b.origin.x.0.to_bits(),
                b.origin.y.0.to_bits(),
                b.size.width.0.to_bits(),
                b.size.height.0.to_bits(),
                tile,
                argb(color),
                paper,
            ]);
            count += 1;
        };
        for batch in self.scene.batches() {
            match batch {
                PrimitiveBatch::Quads(quads) => {
                    for q in quads {
                        emit(q.bounds, u32::MAX, q.background.solid, 0);
                    }
                }
                PrimitiveBatch::MonochromeSprites { sprites, .. } => {
                    for s in sprites {
                        emit(s.bounds, s.tile.tile_id.0, s.color, s.text_background);
                    }
                }
                _ => unreachable!("unsupported embedded primitive"),
            }
        }
        count
    }
}
