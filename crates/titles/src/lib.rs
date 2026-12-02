//! Native titles (Phase 8A, ADR 0021): fonts, text shaping and layout, the glyph atlas. No GPU
//! and no network here: the compositor draws what this crate prepares, on its own thread
//! (`vma-titles`), never on the render thread.

pub mod anim;
pub mod atlas;
pub mod build;
pub mod builtin;
pub mod fonts;
pub mod images;
pub mod layout;
pub mod quad;
pub mod template;

pub use anim::{AnimationPlan, GroupState, Phase, entry_ms, exit_ms, group_states};
pub use atlas::{ATLAS_SIZE, Atlas, AtlasFull, Dirty, GlyphKey, Region};
pub use build::{Atlases, Built, DigitSet, Ticker, build};
pub use builtin::{BUILTIN_TEMPLATES, builtin};
pub use fonts::{BUILTIN, DEFAULT_FONT, FontError, FontId, Fonts, LineMetrics};
pub use images::{ImageAtlas, ImageError};
pub use layout::{
    Align, BoxPx, Fit, GlyphQuad, TextLayout, TextStyle, VAlign, advance, layout, paint,
};
pub use template::{Data, NoData, Template, TemplateError, Values};
