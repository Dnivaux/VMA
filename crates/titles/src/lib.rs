//! Native titles (Phase 8A, ADR 0021): fonts, text shaping and layout, the glyph atlas. No GPU
//! and no network here: the compositor draws what this crate prepares, on its own thread
//! (`vma-titles`), never on the render thread.

pub mod atlas;
pub mod fonts;
pub mod layout;

pub use atlas::{ATLAS_SIZE, Atlas, AtlasFull, Dirty, GlyphKey, Region};
pub use fonts::{BUILTIN, DEFAULT_FONT, FontError, FontId, Fonts, LineMetrics};
pub use layout::{Align, BoxPx, Fit, GlyphQuad, TextLayout, TextStyle, VAlign, layout, paint};
