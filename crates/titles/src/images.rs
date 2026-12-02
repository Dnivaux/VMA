//! The image atlas (ADR 0021 § 4): logos and photos of the titles, decoded from their files
//! (PNG, JPEG), brought to the size they are drawn at, packed in one `Rgba8Unorm` texture of
//! 2048 × 2048 (straight alpha). Decoding happens here, on the titles' thread, never on the
//! render thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::atlas::{ATLAS_SIZE, AtlasFull, Dirty};
use crate::template::ImageFit;

/// Largest image file read.
pub const MAX_IMAGE_BYTES: u64 = 64 << 20;

/// Where an image is in the atlas, and where it is drawn in its box (pixels of the layer).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// x, y, w, h in the atlas.
    pub atlas: [f32; 4],
    /// x, y, w, h on the layer.
    pub rect: [f32; 4],
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ImageKey {
    path: PathBuf,
    w: u32,
    h: u32,
    fit: u8,
}

/// Why an image is not drawn.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("image {0}: {1}")]
    Unreadable(String, String),
    #[error("the image atlas is full")]
    Full,
}

impl From<AtlasFull> for ImageError {
    fn from(_: AtlasFull) -> Self {
        Self::Full
    }
}

/// RGBA pixels of the images, row by row.
pub struct ImageAtlas {
    pixels: Vec<u8>,
    shelves: Vec<(u32, u32, u32)>,
    entries: HashMap<ImageKey, [u32; 4]>,
    dirty: Option<Dirty>,
}

impl std::fmt::Debug for ImageAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageAtlas")
            .field("images", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Default for ImageAtlas {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageAtlas {
    pub fn new() -> Self {
        let side = ATLAS_SIZE as usize;
        Self {
            pixels: vec![0; side * side * 4],
            shelves: Vec::new(),
            entries: HashMap::new(),
            dirty: None,
        }
    }

    /// The image of `path` drawn in `area` (x, y, w, h on the layer) with `fit`.
    pub fn place(
        &mut self,
        path: &Path,
        area: [f32; 4],
        fit: ImageFit,
    ) -> Result<Option<Placed>, ImageError> {
        let [x, y, w, h] = area;
        if w < 1.0 || h < 1.0 {
            return Ok(None);
        }
        let unreadable = |e: String| ImageError::Unreadable(path.display().to_string(), e);
        let size = std::fs::metadata(path)
            .map_err(|e| unreadable(e.to_string()))?
            .len();
        if size > MAX_IMAGE_BYTES {
            return Err(unreadable("file larger than 64 MiB".into()));
        }
        // The size it is drawn at: the box, or the picture fitted inside it.
        let source = image::ImageReader::open(path)
            .map_err(|e| unreadable(e.to_string()))?
            .with_guessed_format()
            .map_err(|e| unreadable(e.to_string()))?;
        let (sw, sh) = source
            .into_dimensions()
            .map_err(|e| unreadable(e.to_string()))?;
        let (dw, dh) = match fit {
            ImageFit::Stretch | ImageFit::Cover => (w, h),
            ImageFit::Contain => {
                let s = (w / sw as f32).min(h / sh as f32);
                ((sw as f32 * s).max(1.0), (sh as f32 * s).max(1.0))
            }
        };
        let (tw, th) = (dw.round() as u32, dh.round() as u32);
        let rect = [x + (w - dw) / 2.0, y + (h - dh) / 2.0, dw, dh];
        let key = ImageKey {
            path: path.to_owned(),
            w: tw,
            h: th,
            fit: fit as u8,
        };
        if let Some(&[ax, ay, aw, ah]) = self.entries.get(&key) {
            return Ok(Some(Placed {
                atlas: [ax as f32, ay as f32, aw as f32, ah as f32],
                rect,
            }));
        }
        let picture = image::ImageReader::open(path)
            .map_err(|e| unreadable(e.to_string()))?
            .with_guessed_format()
            .map_err(|e| unreadable(e.to_string()))?
            .decode()
            .map_err(|e| unreadable(e.to_string()))?
            .to_rgba8();
        let picture = match fit {
            ImageFit::Cover => {
                // Cut to the box's proportions first.
                let s = (tw as f32 / sw as f32).max(th as f32 / sh as f32);
                let (cw, ch) = (
                    ((tw as f32 / s).round() as u32).clamp(1, sw),
                    ((th as f32 / s).round() as u32).clamp(1, sh),
                );
                let cut = image::imageops::crop_imm(&picture, (sw - cw) / 2, (sh - ch) / 2, cw, ch)
                    .to_image();
                image::imageops::resize(&cut, tw, th, image::imageops::FilterType::Triangle)
            }
            _ => image::imageops::resize(&picture, tw, th, image::imageops::FilterType::Triangle),
        };
        let (ax, ay) = self.room(tw, th)?;
        let side = ATLAS_SIZE as usize;
        for row in 0..th as usize {
            let from = row * tw as usize * 4;
            let to = ((ay as usize + row) * side + ax as usize) * 4;
            if let (Some(src), Some(dst)) = (
                picture.as_raw().get(from..from + tw as usize * 4),
                self.pixels.get_mut(to..to + tw as usize * 4),
            ) {
                dst.copy_from_slice(src);
            }
        }
        self.mark(Dirty {
            x: ax,
            y: ay,
            w: tw,
            h: th,
        });
        self.entries.insert(key, [ax, ay, tw, th]);
        Ok(Some(Placed {
            atlas: [ax as f32, ay as f32, tw as f32, th as f32],
            rect,
        }))
    }

    /// Shelves as the glyph atlas packs them, one pixel apart.
    fn room(&mut self, w: u32, h: u32) -> Result<(u32, u32), AtlasFull> {
        let (pw, ph) = (w + 1, h + 1);
        if pw > ATLAS_SIZE || ph > ATLAS_SIZE {
            return Err(AtlasFull);
        }
        if let Some(shelf) = self.shelves.iter_mut().find(|(_, height, x)| {
            *height >= ph && *height <= ph + ph / 3 + 2 && x + pw <= ATLAS_SIZE
        }) {
            let at = (shelf.2, shelf.0);
            shelf.2 += pw;
            return Ok(at);
        }
        let y = self.shelves.last().map_or(0, |(y, height, _)| y + height);
        if y + ph > ATLAS_SIZE {
            return Err(AtlasFull);
        }
        self.shelves.push((y, ph, pw));
        Ok((0, y))
    }

    fn mark(&mut self, rect: Dirty) {
        self.dirty = Some(match self.dirty {
            None => rect,
            Some(d) => {
                let (x0, y0) = (d.x.min(rect.x), d.y.min(rect.y));
                let x1 = (d.x + d.w).max(rect.x + rect.w);
                let y1 = (d.y + d.h).max(rect.y + rect.h);
                Dirty {
                    x: x0,
                    y: y0,
                    w: x1 - x0,
                    h: y1 - y0,
                }
            }
        });
    }

    /// Empties the atlas.
    pub fn clear(&mut self) {
        self.pixels.fill(0);
        self.shelves.clear();
        self.entries.clear();
        self.dirty = Some(Dirty {
            x: 0,
            y: 0,
            w: ATLAS_SIZE,
            h: ATLAS_SIZE,
        });
    }

    /// The pixels changed since the last call, once.
    pub fn take_dirty(&mut self) -> Option<Dirty> {
        self.dirty.take()
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}
