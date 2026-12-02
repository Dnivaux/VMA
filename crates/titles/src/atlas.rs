//! The glyph atlas (ADR 0021 § 3): one `R8Unorm` texture shared by every title, packed in
//! shelves, one entry per (font, size, glyph). The renderer copies what changed
//! ([`Atlas::take_dirty`]); a full atlas is cleared and filled again with the glyphs in use.

use std::collections::HashMap;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::DrawSettings;
use skrifa::{GlyphId, MetadataProvider as _};

use crate::fonts::{FontId, Fonts};

/// Side of the atlas, in pixels.
pub const ATLAS_SIZE: u32 = 2048;

/// Empty pixels around each glyph (no bleeding with linear filtering).
const PADDING: u32 = 1;

/// A glyph at a size: sizes are kept to the half pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font: FontId,
    /// Size in half pixels.
    pub half_px: u16,
    pub glyph: u32,
}

impl GlyphKey {
    pub fn new(font: FontId, px: f32, glyph: u32) -> Self {
        Self {
            font,
            half_px: quantise(px),
            glyph,
        }
    }

    pub fn px(self) -> f32 {
        f32::from(self.half_px) / 2.0
    }
}

/// `px` to the half pixel, as glyphs are kept.
pub fn quantise(px: f32) -> u16 {
    (px * 2.0).round().clamp(1.0, f32::from(u16::MAX)) as u16
}

/// Where a glyph is in the atlas, and how it sits on the pen position: `left` pixels right of
/// it, `top` pixels above the baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub left: i16,
    pub top: i16,
}

/// The atlas has no room left: clear it ([`Atlas::clear`]) and lay the titles out again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the glyph atlas is full")]
pub struct AtlasFull;

/// A rectangle of the atlas, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dirty {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy)]
struct Shelf {
    y: u32,
    height: u32,
    /// Next free column.
    x: u32,
}

/// Coverage of the glyphs, row by row, `ATLAS_SIZE` × `ATLAS_SIZE`.
pub struct Atlas {
    pixels: Vec<u8>,
    shelves: Vec<Shelf>,
    /// `None`: a glyph with nothing to draw (a space).
    entries: HashMap<GlyphKey, Option<Region>>,
    dirty: Option<Dirty>,
    /// Bumped by each [`Atlas::clear`]: regions of an older generation are void.
    generation: u64,
}

impl std::fmt::Debug for Atlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Atlas")
            .field("glyphs", &self.entries.len())
            .field("shelves", &self.shelves.len())
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Default for Atlas {
    fn default() -> Self {
        Self::new()
    }
}

impl Atlas {
    pub fn new() -> Self {
        let side = ATLAS_SIZE as usize;
        Self {
            pixels: vec![0; side * side],
            shelves: Vec::new(),
            entries: HashMap::new(),
            dirty: None,
            generation: 0,
        }
    }

    /// Where glyph `key` is, rasterised on its first use.
    pub fn glyph(&mut self, fonts: &Fonts, key: GlyphKey) -> Result<Option<Region>, AtlasFull> {
        if let Some(entry) = self.entries.get(&key) {
            return Ok(*entry);
        }
        let Some(bitmap) = rasterise(fonts, key) else {
            self.entries.insert(key, None);
            return Ok(None);
        };
        let (x, y) = self.place(bitmap.w, bitmap.h)?;
        let side = ATLAS_SIZE as usize;
        for row in 0..bitmap.h as usize {
            let from = row * bitmap.w as usize;
            let to = (y as usize + row) * side + x as usize;
            if let (Some(src), Some(dst)) = (
                bitmap.coverage.get(from..from + bitmap.w as usize),
                self.pixels.get_mut(to..to + bitmap.w as usize),
            ) {
                dst.copy_from_slice(src);
            }
        }
        self.mark(Dirty {
            x,
            y,
            w: bitmap.w,
            h: bitmap.h,
        });
        let region = Region {
            x: u16::try_from(x).unwrap_or(0),
            y: u16::try_from(y).unwrap_or(0),
            w: u16::try_from(bitmap.w).unwrap_or(0),
            h: u16::try_from(bitmap.h).unwrap_or(0),
            left: i16::try_from(bitmap.left).unwrap_or(0),
            top: i16::try_from(bitmap.top).unwrap_or(0),
        };
        self.entries.insert(key, Some(region));
        Ok(Some(region))
    }

    /// Room for `w` × `h` pixels (and their padding): the first shelf of a fitting height,
    /// else a new shelf.
    fn place(&mut self, w: u32, h: u32) -> Result<(u32, u32), AtlasFull> {
        let (pw, ph) = (w + PADDING, h + PADDING);
        if pw > ATLAS_SIZE || ph > ATLAS_SIZE {
            return Err(AtlasFull);
        }
        // A shelf at most a third taller than the glyph: little waste.
        if let Some(shelf) = self
            .shelves
            .iter_mut()
            .find(|s| s.height >= ph && s.height <= ph + ph / 3 + 2 && s.x + pw <= ATLAS_SIZE)
        {
            let at = (shelf.x, shelf.y);
            shelf.x += pw;
            return Ok(at);
        }
        let y = self.shelves.last().map_or(0, |s| s.y + s.height);
        if y + ph > ATLAS_SIZE {
            return Err(AtlasFull);
        }
        self.shelves.push(Shelf {
            y,
            height: ph,
            x: pw,
        });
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

    /// Empties the atlas: every glyph is rasterised again on its next use.
    pub fn clear(&mut self) {
        self.pixels.fill(0);
        self.shelves.clear();
        self.entries.clear();
        self.generation += 1;
        self.dirty = Some(Dirty {
            x: 0,
            y: 0,
            w: ATLAS_SIZE,
            h: ATLAS_SIZE,
        });
    }

    /// The pixels changed since the last call (to copy to the texture), once.
    pub fn take_dirty(&mut self) -> Option<Dirty> {
        self.dirty.take()
    }

    /// Coverage, row by row.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// How many [`Atlas::clear`] so far.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Glyphs in the atlas.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A rasterised glyph.
struct Bitmap {
    w: u32,
    h: u32,
    left: i32,
    top: i32,
    coverage: Vec<u8>,
}

/// The coverage of glyph `key`; `None` if it draws nothing.
fn rasterise(fonts: &Fonts, key: GlyphKey) -> Option<Bitmap> {
    let font = fonts.font_ref(key.font)?;
    let outline = font.outline_glyphs().get(GlyphId::new(key.glyph))?;
    let settings = || DrawSettings::unhinted(Size::new(key.px()), LocationRef::default());
    // Its bounds first (control points included: a little wider at most).
    let mut bounds = Bounds::default();
    outline.draw(settings(), &mut bounds).ok()?;
    if !bounds.any || bounds.x1 <= bounds.x0 || bounds.y1 <= bounds.y0 {
        return None;
    }
    let left = bounds.x0.floor() as i32;
    let top = bounds.y1.ceil() as i32;
    let w = u32::try_from(bounds.x1.ceil() as i32 - left).ok()?.max(1);
    let h = u32::try_from(top - bounds.y0.floor() as i32).ok()?.max(1);
    if w > ATLAS_SIZE || h > ATLAS_SIZE {
        return None;
    }
    let mut raster = ab_glyph_rasterizer::Rasterizer::new(w as usize, h as usize);
    let mut pen = Pen {
        raster: &mut raster,
        dx: -(left as f32),
        top: top as f32,
        start: ab_glyph_rasterizer::point(0.0, 0.0),
        at: ab_glyph_rasterizer::point(0.0, 0.0),
    };
    outline.draw(settings(), &mut pen).ok()?;
    let mut coverage = vec![0u8; (w * h) as usize];
    raster.for_each_pixel_2d(|px, py, c| {
        if let Some(texel) = coverage.get_mut((py * w + px) as usize) {
            *texel = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    });
    Some(Bitmap {
        w,
        h,
        left,
        top,
        coverage,
    })
}

/// The bounds of an outline, in pixels (y up).
#[derive(Default)]
struct Bounds {
    any: bool,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Bounds {
    fn add(&mut self, x: f32, y: f32) {
        if self.any {
            self.x0 = self.x0.min(x);
            self.y0 = self.y0.min(y);
            self.x1 = self.x1.max(x);
            self.y1 = self.y1.max(y);
        } else {
            (self.x0, self.y0, self.x1, self.y1, self.any) = (x, y, x, y, true);
        }
    }
}

impl skrifa::outline::OutlinePen for Bounds {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.add(cx0, cy0);
        self.add(x, y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.add(cx0, cy0);
        self.add(cx1, cy1);
        self.add(x, y);
    }
    fn close(&mut self) {}
}

/// Draws an outline (pixels, y up) into the rasteriser (y down, origin at the glyph's
/// top-left).
struct Pen<'a> {
    raster: &'a mut ab_glyph_rasterizer::Rasterizer,
    dx: f32,
    top: f32,
    start: ab_glyph_rasterizer::Point,
    at: ab_glyph_rasterizer::Point,
}

impl Pen<'_> {
    fn point(&self, x: f32, y: f32) -> ab_glyph_rasterizer::Point {
        ab_glyph_rasterizer::point(x + self.dx, self.top - y)
    }
}

impl skrifa::outline::OutlinePen for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.at = self.point(x, y);
        self.start = self.at;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let to = self.point(x, y);
        self.raster.draw_line(self.at, to);
        self.at = to;
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (c, to) = (self.point(cx0, cy0), self.point(x, y));
        self.raster.draw_quad(self.at, c, to);
        self.at = to;
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (c0, c1, to) = (self.point(cx0, cy0), self.point(cx1, cy1), self.point(x, y));
        self.raster.draw_cubic(self.at, c0, c1, to);
        self.at = to;
    }

    fn close(&mut self) {
        if self.at != self.start {
            self.raster.draw_line(self.at, self.start);
        }
        self.at = self.start;
    }
}
