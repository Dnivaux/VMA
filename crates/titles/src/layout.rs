//! Text in a box (ADR 0021 § 2–3): shaped by `harfrust` (kerning, ligatures), fitted to the
//! box (shrunk, clipped or wrapped, cut with « … »), aligned, and turned into glyph quads of
//! the atlas, on whole pixels.

use crate::atlas::{Atlas, AtlasFull, GlyphKey, Region, quantise};
use crate::fonts::{FontId, Fonts};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VAlign {
    Top,
    #[default]
    Middle,
    Bottom,
}

/// What a text too large for its box does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// Smaller, down to `min_scale` of its size, then cut with « … » (ADR 0021, question C).
    Shrink { min_scale: f32 },
    /// Cut at the box's edge.
    Clip,
    /// On several lines, at most `max_lines`, the last cut with « … ».
    Wrap { max_lines: u8 },
}

impl Default for Fit {
    fn default() -> Self {
        Self::Shrink { min_scale: 0.5 }
    }
}

/// How a text is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub font: FontId,
    /// Size in pixels (of the master resolution).
    pub size_px: f32,
    pub align: Align,
    pub valign: VAlign,
    pub fit: Fit,
    pub uppercase: bool,
    /// Distance between baselines, in sizes.
    pub line_height: f32,
}

impl TextStyle {
    pub fn new(font: FontId, size_px: f32) -> Self {
        Self {
            font,
            size_px,
            align: Align::Left,
            valign: VAlign::Middle,
            fit: Fit::default(),
            uppercase: false,
            line_height: 1.2,
        }
    }
}

/// A box, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxPx {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A glyph to draw: its top-left corner and size on the picture, its pixels in the atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphQuad {
    pub x: f32,
    pub y: f32,
    pub region: Region,
}

/// A text laid out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextLayout {
    pub quads: Vec<GlyphQuad>,
    /// The size used (smaller than asked when shrunk).
    pub size_px: f32,
    pub lines: usize,
    /// Cut with « … », or clipped.
    pub truncated: bool,
}

/// A line shaped: glyphs and their pen positions (pixels, from the line's start), its width.
#[derive(Debug, Clone, Default)]
struct Shaped {
    glyphs: Vec<(u32, f32, f32)>,
    width: f32,
}

/// Longest text laid out, in characters (a title's field is short; more is cut).
pub const MAX_TEXT_CHARS: usize = 4096;

fn shape(fonts: &Fonts, font: FontId, text: &str, px: f32) -> Shaped {
    let (Some(font_ref), Some(data)) = (fonts.font_ref(font), fonts.shaper_data(font)) else {
        return Shaped::default();
    };
    let shaper = data.shaper(&font_ref).build();
    let mut buffer = harfrust::UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    let glyphs = shaper.shape(buffer, harfrust::ShapeOptions::new());
    let scale = px / fonts.units_per_em(font);
    let mut x = 0.0f32;
    let mut out = Vec::with_capacity(glyphs.len());
    for (info, pos) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
        out.push((
            info.glyph_id,
            x + pos.x_offset as f32 * scale,
            pos.y_offset as f32 * scale,
        ));
        x += pos.x_advance as f32 * scale;
    }
    Shaped {
        glyphs: out,
        width: x,
    }
}

/// The width of `text` in `font` at `px` pixels, shaped (its advance).
pub fn advance(fonts: &Fonts, font: FontId, text: &str, px: f32) -> f32 {
    shape(fonts, font, text, px).width
}

/// The longest start of `text` that fits `width` with « … » after it.
fn ellipsised(fonts: &Fonts, font: FontId, text: &str, px: f32, width: f32) -> Shaped {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for keep in (0..chars.len()).rev() {
        let end = chars.get(keep).map_or(text.len(), |(i, _)| *i);
        let head = text.get(..end).unwrap_or("").trim_end();
        let line = shape(fonts, font, &format!("{head}…"), px);
        if line.width <= width {
            return line;
        }
    }
    shape(fonts, font, "…", px)
}

/// Greedy wrapping of a paragraph at `width`: whole words, a word longer than the box on a
/// line of its own.
fn wrap(fonts: &Fonts, font: FontId, paragraph: &str, px: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in paragraph.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };
        if current.is_empty() || shape(fonts, font, &candidate, px).width <= width {
            current = candidate;
        } else {
            lines.push(std::mem::replace(&mut current, word.to_owned()));
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Lays `text` out in `area` with `style`; its glyphs go to the atlas.
pub fn layout(
    fonts: &Fonts,
    atlas: &mut Atlas,
    text: &str,
    area: BoxPx,
    style: &TextStyle,
) -> Result<TextLayout, AtlasFull> {
    let text: String = text.chars().take(MAX_TEXT_CHARS).collect();
    let text = if style.uppercase {
        text.to_uppercase()
    } else {
        text
    };
    let font = style.font;
    let asked = f32::from(quantise(style.size_px.max(1.0))) / 2.0;
    let paragraphs: Vec<&str> = text.split('\n').collect();
    let mut truncated = false;
    let (px, lines): (f32, Vec<Shaped>) = match style.fit {
        Fit::Shrink { min_scale } => {
            let block = |px: f32| -> (f32, f32) {
                let widest = paragraphs
                    .iter()
                    .map(|p| shape(fonts, font, p, px).width)
                    .fold(0.0, f32::max);
                let n = paragraphs.len() as f32;
                let m = fonts.line_metrics(font, px);
                (
                    widest,
                    (n - 1.0) * px * style.line_height + m.ascent - m.descent,
                )
            };
            let (w, h) = block(asked);
            let scale = (area.w / w.max(f32::EPSILON))
                .min(area.h / h.max(f32::EPSILON))
                .min(1.0)
                .max(min_scale.clamp(0.1, 1.0));
            let px = f32::from(quantise(asked * scale)) / 2.0;
            let lines = paragraphs
                .iter()
                .map(|p| {
                    let line = shape(fonts, font, p, px);
                    if line.width > area.w + 0.5 {
                        truncated = true;
                        ellipsised(fonts, font, p, px, area.w)
                    } else {
                        line
                    }
                })
                .collect();
            (px, lines)
        }
        Fit::Clip => (
            asked,
            paragraphs
                .iter()
                .map(|p| shape(fonts, font, p, asked))
                .collect(),
        ),
        Fit::Wrap { max_lines } => {
            let max = usize::from(max_lines.max(1));
            let mut words: Vec<String> = paragraphs
                .iter()
                .flat_map(|p| wrap(fonts, font, p, asked, area.w))
                .collect();
            if words.len() > max {
                truncated = true;
                let rest = words.split_off(max - 1).join(" ");
                words.push(rest);
            }
            let lines = words
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let line = shape(fonts, font, l, asked);
                    if line.width > area.w + 0.5 || (truncated && i + 1 == words.len()) {
                        truncated = true;
                        ellipsised(fonts, font, l, asked, area.w)
                    } else {
                        line
                    }
                })
                .collect();
            (asked, lines)
        }
    };

    let metrics = fonts.line_metrics(font, px);
    let step = px * style.line_height;
    let height = (lines.len().max(1) as f32 - 1.0) * step + metrics.ascent - metrics.descent;
    let top = match style.valign {
        VAlign::Top => area.y,
        VAlign::Middle => area.y + (area.h - height) / 2.0,
        VAlign::Bottom => area.y + area.h - height,
    };
    let mut quads = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        let baseline = (top + metrics.ascent + n as f32 * step).round();
        let start = match style.align {
            Align::Left => area.x,
            Align::Center => area.x + (area.w - line.width) / 2.0,
            Align::Right => area.x + area.w - line.width,
        }
        .round();
        for &(glyph, x, y) in &line.glyphs {
            let Some(region) = atlas.glyph(fonts, GlyphKey::new(font, px, glyph))? else {
                continue;
            };
            let qx = (start + x).round() + f32::from(region.left);
            let qy = (baseline - y).round() - f32::from(region.top);
            if style.fit == Fit::Clip && qx + f32::from(region.w) > area.x + area.w + 0.5 {
                truncated = true;
                continue;
            }
            quads.push(GlyphQuad {
                x: qx,
                y: qy,
                region,
            });
        }
    }
    Ok(TextLayout {
        quads,
        size_px: px,
        lines: lines.len(),
        truncated,
    })
}

/// Draws laid-out glyphs in `colour` (R'G'B') over an RGBA picture `width` pixels wide, on the
/// CPU: for the tests, the golden pictures and previews (the renderer draws them on the GPU).
pub fn paint(atlas: &Atlas, quads: &[GlyphQuad], image: &mut [u8], width: u32, colour: [u8; 3]) {
    let side = crate::atlas::ATLAS_SIZE as usize;
    let height = image.len() / (width as usize * 4).max(1);
    for q in quads {
        let r = q.region;
        for row in 0..usize::from(r.h) {
            for col in 0..usize::from(r.w) {
                let (px, py) = (q.x as isize + col as isize, q.y as isize + row as isize);
                if px < 0 || py < 0 || px as usize >= width as usize || py as usize >= height {
                    continue;
                }
                let at = (usize::from(r.y) + row) * side + usize::from(r.x) + col;
                let a = f32::from(atlas.pixels().get(at).copied().unwrap_or(0)) / 255.0;
                let to = (py as usize * width as usize + px as usize) * 4;
                if let Some(texel) = image.get_mut(to..to + 4) {
                    for (c, v) in texel.iter_mut().zip(colour) {
                        *c = (f32::from(v) * a + f32::from(*c) * (1.0 - a)).round() as u8;
                    }
                    if let Some(alpha) = texel.get_mut(3) {
                        *alpha = 255;
                    }
                }
            }
        }
    }
}
