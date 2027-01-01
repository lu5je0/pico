use crate::{DevicePixels, Pixels, Result, SharedString, Size, size};
use smallvec::SmallVec;

use image::{Delay, Frame};
use std::{
    borrow::Cow,
    fmt,
    hash::Hash,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

/// A source of assets for this app to use.
pub trait AssetSource: 'static + Send + Sync {
    /// Load the given asset from the source path.
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>>;

    /// List the assets at the given path.
    fn list(&self, path: &str) -> Result<Vec<SharedString>>;
}

impl AssetSource for () {
    fn load(&self, _path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(None)
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

/// A unique identifier for the image cache
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ImageId(pub usize);

#[derive(PartialEq, Eq, Hash, Clone)]
pub(crate) struct RenderImageParams {
    pub(crate) image_id: ImageId,
    pub(crate) frame_index: usize,
    update: Option<(ImageId, Range<usize>)>,
}

impl RenderImageParams {
    // A frame can be skipped or its tile reused by another image of the same size.
    pub(crate) fn upload_rows(&self, resident: Option<ImageId>) -> Option<Range<usize>> {
        let (base, rows) = self.update.as_ref()?;
        (resident == Some(*base)).then(|| rows.clone())
    }
}

/// A cached and processed image, in BGRA format
pub struct RenderImage {
    /// The ID associated with this image
    pub id: ImageId,
    /// The scale factor of this image on render.
    pub(crate) scale_factor: f32,
    data: SmallVec<[Frame; 1]>,
    // Only a hint for uploading this immutable image over a specific atlas tile.
    update: Option<(ImageId, Range<usize>)>,
}

impl PartialEq for RenderImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for RenderImage {}

impl RenderImage {
    /// Create a new image from the given data.
    pub fn new(data: impl Into<SmallVec<[Frame; 1]>>) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

        Self {
            id: ImageId(NEXT_ID.fetch_add(1, SeqCst)),
            scale_factor: 1.0,
            data: data.into(),
            update: None,
        }
    }

    /// Replace a single-frame image, retaining identical frames and recording
    /// which rows need uploading if the atlas still contains the previous frame.
    pub fn updated_frame(previous: Option<&Arc<Self>>, frame: Frame) -> Arc<Self> {
        let mut image = Self::new([frame]);
        if let Some(old) = previous
            && old.frame_count() == 1
            && old.size(0) == image.size(0)
        {
            let before = old.data[0].buffer().as_raw();
            let after = image.data[0].buffer().as_raw();
            let size = image.size(0);
            let stride = usize::from(size.width) * 4;
            // Scan inwards only as far as the first and last changed rows.
            let mut changed = (0..usize::from(size.height)).filter(|&y| {
                let row = y * stride..(y + 1) * stride;
                before[row.clone()] != after[row]
            });
            let Some(first) = changed.next() else {
                return old.clone();
            };
            let end = changed.next_back().unwrap_or(first) + 1;
            image.update = Some((old.id, first..end));
        }
        Arc::new(image)
    }

    pub(crate) fn params(&self, frame_index: usize) -> RenderImageParams {
        RenderImageParams {
            image_id: self.id,
            frame_index,
            update: self.update.clone(),
        }
    }

    /// Convert this image into a byte slice.
    pub fn as_bytes(&self, frame_index: usize) -> Option<&[u8]> {
        self.data
            .get(frame_index)
            .map(|frame| frame.buffer().as_raw().as_slice())
    }

    /// Get the size of this image, in pixels.
    pub fn size(&self, frame_index: usize) -> Size<DevicePixels> {
        let (width, height) = self.data[frame_index].buffer().dimensions();
        size(width.into(), height.into())
    }

    /// Get the size of this image, in pixels for display, adjusted for the scale factor.
    pub(crate) fn render_size(&self, frame_index: usize) -> Size<Pixels> {
        self.size(frame_index)
            .map(|v| (v.0 as f32 / self.scale_factor).into())
    }

    /// Get the delay of this frame from the previous
    pub fn delay(&self, frame_index: usize) -> Delay {
        self.data[frame_index].delay()
    }

    /// Get the number of frames for this image.
    pub fn frame_count(&self) -> usize {
        self.data.len()
    }
}

impl fmt::Debug for RenderImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageData")
            .field("id", &self.id)
            .field("size", &self.size(0))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_updates_only_apply_to_the_resident_frame() {
        let frame = |rows: &[u8]| {
            let bytes = rows.iter().flat_map(|&a| [1, 2, 3, a]).collect();
            Frame::new(image::RgbaImage::from_raw(1, rows.len() as u32, bytes).unwrap())
        };
        let a = RenderImage::updated_frame(None, frame(&[1, 2, 3, 4]));
        let same = RenderImage::updated_frame(Some(&a), frame(&[1, 2, 3, 4]));
        assert!(Arc::ptr_eq(&a, &same));
        let b = RenderImage::updated_frame(Some(&a), frame(&[1, 2, 0, 4]));
        assert_eq!(b.params(0).upload_rows(Some(a.id)), Some(2..3));
        let c = RenderImage::updated_frame(Some(&b), frame(&[0, 2, 0, 5]));
        assert_eq!(c.params(0).upload_rows(Some(b.id)), Some(0..4));
        assert_eq!(c.params(0).upload_rows(Some(a.id)), None);
        assert_eq!(c.params(0).upload_rows(None), None);
        let resized = RenderImage::updated_frame(Some(&c), frame(&[0, 2]));
        assert_eq!(resized.params(0).upload_rows(Some(c.id)), None);
    }
}
