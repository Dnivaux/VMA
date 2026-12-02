//! Inputs from outside the engine (spec `io-gst.md`, ADR 0004): GStreamer pipelines and
//! still images, owned by the `vma-io` thread ([`IoRuntime`]).
//!
//! - [`still`]: still images (PNG, JPEG), decoded once to RGBA — no pipeline.
//! - [`IoRuntime`]: the `vma-io` thread. It executes the requests of `vma-control` (open,
//!   close, play, pause, seek, loop), runs one pipeline per input, reports lost signals and
//!   reconnects, and publishes the position of the video files.
//!
//! - Outputs ([`GstOutput`], Phase 2): one pipeline per output (encoder ladder, MKV / MP4),
//!   fed by the engine's distribution through an [`OutputFeed`]. `vma-io` starts and stops
//!   them on the requests of `vma-control` ([`IoRuntime::output_activity`]).
//! - [`SyncAnalyser`] (`--sync-test`, B1): reads a stream or file back and measures beep −
//!   flash.
//! - Capture devices: listed by a device monitor ([`IoRuntime::devices`]), opened in the mode
//!   closest to the master format ([`CaptureMode`], [`IoRuntime::pipeline_info`]).

mod audio;
mod audio_devices;
mod clock;
mod devices;
mod feeds;
mod guest;
mod guest_return;
mod headphones;
mod html;
mod master_record;
mod mode;
mod ndi;
mod output;
mod outputs;
mod pipeline;
pub mod record;
mod replay_player;
mod runtime;
pub mod still;
mod stinger;
mod supervisor;
mod sync;
mod sync_source;
pub mod whip_client;

pub use audio_devices::AudioDevices;
pub use clock::stream_clock;
pub use devices::CaptureDevice;
pub use feeds::{Feeds, PictureOut, VideoFormat};
pub use headphones::HeadphonesStatus;
pub use master_record::MasterRecordActivity;
pub use mode::{CaptureMode, Encoding};
pub use output::{
    EncoderChoice, GstOutput, OutputFeed, OutputFormat, RecordSettings, Skipped, StreamSettings,
};
pub use outputs::{OutputActivity, config_folder, default_record_folder, default_titles_folder};
pub use record::RecordActivity;
pub use replay_player::ReplayActivity;
pub use runtime::{IoOptions, IoProbe, IoRuntime, PipelineInfo};
pub use sync::{AUDIO_GAP_NS, SyncAnalyser, SyncSnapshot};
pub use sync_source::next_sync_flash_ns;
pub use vma_io_html::HtmlStatus;
pub use vma_io_ndi::NdiStatus;

/// Errors of `io-gst`.
#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("GStreamer is not available: {0}")]
    GstreamerUnavailable(String),
    #[error("pipeline: {0}")]
    Pipeline(String),
    #[error("feed: {0}")]
    Feed(#[from] vma_engine::FeedError),
    #[error("still image: {0}")]
    Still(#[from] still::StillError),
    #[error("no {what} encoder available ({})", output::list_skipped(.tried))]
    NoEncoder {
        what: &'static str,
        tried: Vec<Skipped>,
    },
    #[error("could not spawn the io thread: {0}")]
    Spawn(#[from] std::io::Error),
}
