//! GPU compositor (wgpu / WGSL).
//!
//! - [`InputFrame`]: a CPU picture (NV12, I420, YUY2, UYVY, RGBA, BGRA) uploaded to the GPU,
//!   converted to R'G'B' and scaled (fit, in linear light) into a layer or a thumbnail.
//! - [`Mixer`]: Program composition — sources (solid colour, test pattern, frame) rendered into
//!   [`INTERNAL_FORMAT`] layers, Cut / Fade in the gamma or linear domain, stinger and overlay
//!   channels keyed over it ([`Keys`], premultiplied alpha), output pass to
//!   [`PROGRAM_FORMAT`].
//! - [`OutputStage`]: what every output receives — FTB and sync flash on the Program, then
//!   Y'CbCr BT.709 limited range 4:2:0 (NV12 planes) for the encoders.
//! - [`thumbnails`]: every input drawn into its cell of a thumbnail atlas.
//! - [`multiview`]: Preview, Program and the inputs in one picture (ADR 0014).
//! - [`title`]: native titles (ADR 0021), drawn into a layer by one instanced pass.
//! - [`TestPattern`], plus helpers to create a headless device and read a texture back
//!   (tests only).
//!
//! # Colour convention (ADR 0005)
//! Every texture holds **Rec.709 gamma-encoded R'G'B'** values, full range: `Rgba16Float`
//! inside the compositor, `Rgba8Unorm` (rounded to nearest) for the UI. The test pattern is
//! defined directly in that encoded domain (75 % bars = code value 191). Linear light is only
//! used for the optional linear mix and for scaling. The outputs are converted to Y'CbCr
//! BT.709 limited range by the [`OutputStage`].
//!
//! # Alpha (ADR 0010)
//! Layers are premultiplied; an [`InputFrame`] says how its alpha is read
//! ([`vma_core::AlphaMode`]). The Program mix is opaque (a source with alpha is over black);
//! keys are composed over it on the encoded values.

mod error;
mod frame;
pub mod headless;
mod mixer;
pub mod multiview;
mod output;
pub mod readback;
mod shrink;
mod target;
mod test_pattern;
pub mod thumbnails;
pub mod title;

pub use error::CompositorError;
pub use frame::{FrameError, FramePipelines, InputFrame, Plane, fit_rect};
pub use mixer::{INTERNAL_FORMAT, Key, Keys, Mix, MixSpace, Mixer, Source};
pub use output::{CHROMA_FORMAT, LUMA_FORMAT, OutputLook, OutputStage};
pub use shrink::Shrink;
pub use target::RenderTarget;
pub use test_pattern::{TEST_PATTERN_PERIOD_FRAMES, TestPattern};
pub use title::{TitleFrame, TitleInstance, TitleLayer, TitleRenderer};

/// Texture format of every Program / Preview texture.
///
/// `Rgba8Unorm` (not `*Srgb`) because the values are already gamma-encoded, and because
/// egui-wgpu requires this format for natively registered textures.
pub const PROGRAM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
