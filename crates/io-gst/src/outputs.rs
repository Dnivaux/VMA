//! Outputs on `vma-io` (Phase 2 steps 5–6): starts, watches and stops one pipeline per output
//! on the requests of `vma-control`, reports each run back to it, and publishes what the
//! outputs are doing (bytes written or sent, bit rate, reconnections) for the statistics.
//!
//! - Stopping never blocks the thread: the feed is detached from the engine's hub (its end of
//!   stream follows), then the pipeline is polled until the file is finalised.
//! - A stream is running once media bytes go out. A lost connection (error, nothing sent for
//!   [`STALL_TIMEOUT`], no connection within [`CONNECT_TIMEOUT`]) destroys its pipeline and
//!   builds a new one after 1, 2, 5, then every 10 s, without end (ADR 0006 § 4, same policy as
//!   the inputs); the recordings are not touched. A recording that fails stays failed.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use gstreamer::glib;
use vma_core::{AudioBus, OutputId};
use vma_engine::{IoEvent, OutputHub, OutputSpec, RecordSpec, RtmpSpec, SrtMode, SrtSpec};

use crate::output::{
    GstOutput, OutputFeed, OutputFormat, RecordSettings, SrtSettings, StreamSettings,
};
use crate::supervisor::retry_delay;

/// How long a stopping output may take to finalise its file before it is abandoned.
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// Window of the bit-rate measurement.
const RATE_WINDOW: Duration = Duration::from_secs(1);
/// Most attempts at a free file name (`VMA … (2).mkv`, …).
const NAME_ATTEMPTS: u32 = 100;
/// Bytes sent before a stream counts as connected (past the RTMP commands: media flows).
const CONNECTED_BYTES: u64 = 16 * 1024;
/// A stream not connected after this long is lost.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A connected stream that sends nothing for this long is lost.
pub(crate) const STALL_TIMEOUT: Duration = Duration::from_secs(5);

/// What a running output is doing, published 4 times a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputActivity {
    /// When its pipeline started.
    pub since: Instant,
    /// Bytes written (file) or sent (stream, current connection).
    pub bytes: Option<u64>,
    /// Over the last second, kbit/s.
    pub kbps: Option<u32>,
    /// Streams: connections lost since the start.
    pub reconnections: u32,
}

/// Activity of every running output.
pub(crate) type Activities = Arc<ArcSwap<Vec<(OutputId, OutputActivity)>>>;

/// The folder recordings go to by default: the user's Videos folder (Linux: XDG
/// `VIDEOS`; Windows: the Videos known folder), else the home folder.
pub fn default_record_folder() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Videos).unwrap_or_else(glib::home_dir)
}

/// Where the operator's title templates are (ADR 0021, question B): `VMA/Titres` in the
/// user's Documents folder (else the home folder).
pub fn default_titles_folder() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Documents)
        .unwrap_or_else(glib::home_dir)
        .join("VMA")
        .join("Titres")
}

/// VMA's own folder in the user's configuration (Linux: `$XDG_CONFIG_HOME/vma`, usually
/// `~/.config/vma`; Windows: `%LOCALAPPDATA%\\vma`): autosaves, stream keys, recent projects.
pub fn config_folder() -> PathBuf {
    glib::user_config_dir().join("vma")
}

/// A free file name in `folder`: `VMA AAAA-MM-JJ HH-MM-SS.ext` (local time), with ` (2)`… if
/// it is taken.
pub(crate) fn record_path(folder: &Path, stamp: &str, extension: &str) -> Option<PathBuf> {
    (1..=NAME_ATTEMPTS)
        .map(|n| match n {
            1 => folder.join(format!("VMA {stamp}.{extension}")),
            n => folder.join(format!("VMA {stamp} ({n}).{extension}")),
        })
        .find(|path| !path.exists())
}

/// Local date and time as file names carry it.
pub(crate) fn local_stamp() -> String {
    glib::DateTime::now_local()
        .and_then(|now| now.format("%Y-%m-%d %H-%M-%S"))
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "sans date".to_owned())
}

/// What an output's slot is doing.
#[derive(Debug)]
enum Phase {
    /// Pipeline running since `started`; a stream is `connected` once media goes out.
    Running {
        pipeline: GstOutput,
        started: Instant,
        connected: bool,
    },
    /// A stream between two connections: next attempt at `at`.
    Waiting { at: Instant },
    /// Finalising since `since`.
    Stopping { pipeline: GstOutput, since: Instant },
}

/// How to build the pipeline of an output again.
#[derive(Debug, Clone)]
enum Recipe {
    Record,
    Stream(Target),
}

/// Where a stream goes.
#[derive(Debug, Clone)]
enum Target {
    Rtmp(StreamSettings),
    Srt(SrtSettings),
    /// The NDI® output, by the name it announces.
    Ndi(String),
}

impl Target {
    fn start(&self, format: OutputFormat) -> Result<(GstOutput, OutputFeed), crate::IoError> {
        match self {
            Self::Rtmp(settings) => GstOutput::stream(format, settings),
            Self::Srt(settings) => GstOutput::srt(format, settings),
            Self::Ndi(name) => GstOutput::ndi(format, name),
        }
    }

    /// Where it goes, as shown (no secret).
    fn shown(&self) -> String {
        match self {
            Self::Rtmp(settings) => settings.url.clone(),
            Self::Srt(settings) => match settings.mode {
                SrtMode::Caller => settings.uri(),
                SrtMode::Listener => format!("{} (listening)", settings.uri()),
            },
            Self::Ndi(name) => format!("NDI® {name}"),
        }
    }

    /// An SRT listener or the NDI® output waits for its receivers: on air as soon as it
    /// listens, never « lost » for want of one.
    fn listens(&self) -> bool {
        matches!(self, Self::Srt(s) if s.mode == SrtMode::Listener) || matches!(self, Self::Ndi(_))
    }

    fn kbps(&self) -> u32 {
        match self {
            Self::Rtmp(settings) => settings.video_kbps,
            Self::Srt(settings) => settings.video_kbps,
            Self::Ndi(_) => 0,
        }
    }
}

/// One output of `vma-io`.
#[derive(Debug)]
struct Slot {
    id: OutputId,
    run: u64,
    recipe: Recipe,
    /// The bus whose sound it carries, kept across reconnections.
    bus: AudioBus,
    phase: Phase,
    /// Start of the run.
    since: Instant,
    /// Consecutive lost connections (reset once connected again).
    attempt: u32,
    reconnections: u32,
    encoder: String,
    target: Option<String>,
    /// Start of the bit-rate window and the bytes then.
    window: (Instant, u64),
    kbps: Option<u32>,
    /// Last time the bytes sent changed, and their count (stall watchdog).
    moved: (Instant, u64),
}

impl Slot {
    fn pipeline(&self) -> Option<&GstOutput> {
        match &self.phase {
            Phase::Running { pipeline, .. } | Phase::Stopping { pipeline, .. } => Some(pipeline),
            Phase::Waiting { .. } => None,
        }
    }
}

/// Every output pipeline of `vma-io`.
#[derive(Debug)]
pub(crate) struct Outputs {
    hub: OutputHub,
    format: OutputFormat,
    /// GStreamer could not be initialised: every start fails with this reason.
    unavailable: Option<String>,
    slots: Vec<Slot>,
    activities: Activities,
}

impl Outputs {
    pub(crate) fn new(
        hub: OutputHub,
        format: OutputFormat,
        unavailable: Option<String>,
        activities: Activities,
    ) -> Self {
        Self {
            hub,
            format,
            unavailable,
            slots: Vec::new(),
            activities,
        }
    }

    /// Builds and starts run `run` of `output`. A recording reports `OutputRunning` at once, a
    /// stream once it sends media; `OutputFailed` if the pipeline cannot be built.
    pub(crate) fn start(
        &mut self,
        output: OutputId,
        run: u64,
        spec: &OutputSpec,
        bus: AudioBus,
        emit: &mut impl FnMut(IoEvent),
    ) {
        if self.slots.iter().any(|s| s.id == output) {
            // Never asked by `vma-control` (it stops first): the old run is finalised.
            tracing::warn!(%output, "output started twice: the previous run is stopped");
            self.stop(output, &mut |_| {});
        }
        let recipe = match spec {
            _ if self.unavailable.is_some() => Err(format!(
                "GStreamer is not available: {}",
                self.unavailable.as_deref().unwrap_or_default()
            )),
            OutputSpec::Record(record) => self.record_settings(record).map(|_| Recipe::Record),
            OutputSpec::Rtmp(rtmp) => self
                .stream_settings(rtmp)
                .map(|s| Recipe::Stream(Target::Rtmp(s))),
            OutputSpec::Srt(srt) => self
                .srt_settings(srt)
                .map(|s| Recipe::Stream(Target::Srt(s))),
            OutputSpec::Ndi(ndi) => match vma_io_ndi::status() {
                vma_io_ndi::NdiStatus::Available => {
                    Ok(Recipe::Stream(Target::Ndi(ndi.name.trim().to_owned())))
                }
                vma_io_ndi::NdiStatus::Unavailable { reason } => Err(reason),
            },
            // Shown by the UI: `vma-control` never asks for it.
            OutputSpec::Fullscreen(_) => Err("the full screen has no pipeline".to_owned()),
        };
        let started = recipe.and_then(|recipe| {
            let (pipeline, target) = match (&recipe, spec) {
                (Recipe::Record, OutputSpec::Record(record)) => {
                    let settings = self.record_settings(record)?;
                    let target = settings.path.display().to_string();
                    (self.attach_record(output, &settings, bus)?, target)
                }
                (Recipe::Stream(target), _) => {
                    tracing::info!(%output, to = %target.shown(), kbps = target.kbps(), "starting a stream");
                    (self.attach_stream(output, target, bus)?, target.shown())
                }
                _ => return Err("inconsistent output settings".to_owned()),
            };
            Ok((recipe, pipeline, target))
        });
        match started {
            Ok((recipe, pipeline, target)) => {
                let now = Instant::now();
                let encoder = describe(&pipeline);
                // On air at once: a recording, an SRT listener. A stream that calls waits for
                // its media to go out.
                let record = match &recipe {
                    Recipe::Record => true,
                    Recipe::Stream(target) => target.listens(),
                };
                self.slots.push(Slot {
                    id: output,
                    run,
                    recipe,
                    bus,
                    phase: Phase::Running {
                        pipeline,
                        started: now,
                        connected: record,
                    },
                    since: now,
                    attempt: 0,
                    reconnections: 0,
                    encoder: encoder.clone(),
                    target: Some(target.clone()),
                    window: (now, 0),
                    kbps: None,
                    moved: (now, 0),
                });
                if record {
                    emit(IoEvent::OutputRunning {
                        output,
                        run,
                        encoder,
                        target: Some(target),
                    });
                }
            }
            Err(reason) => {
                tracing::error!(%output, %reason, "output not started");
                emit(IoEvent::OutputFailed {
                    output,
                    run,
                    reason,
                });
            }
        }
        self.publish();
    }

    /// Settings of a recording, with a fresh file name.
    fn record_settings(&self, spec: &RecordSpec) -> Result<RecordSettings, String> {
        let folder = match &spec.folder {
            Some(folder) if !folder.is_dir() => {
                return Err(format!("folder {} does not exist", folder.display()));
            }
            Some(folder) => folder.clone(),
            None => {
                let folder = default_record_folder();
                std::fs::create_dir_all(&folder)
                    .map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
                folder
            }
        };
        let path = record_path(&folder, &local_stamp(), spec.container.extension())
            .ok_or_else(|| format!("no free file name in {}", folder.display()))?;
        let mut settings = RecordSettings::new(path, self.format);
        settings.codec = spec.codec;
        settings.container = spec.container;
        if let Some(kbps) = spec.video_kbps {
            settings.video_kbps = kbps;
        }
        Ok(settings)
    }

    fn stream_settings(&self, spec: &RtmpSpec) -> Result<StreamSettings, String> {
        let key = spec
            .key
            .expose()
            .ok_or("the stream key is missing")?
            .to_owned();
        let mut settings = StreamSettings::new(spec.url.trim().to_owned(), key, self.format);
        if let Some(kbps) = spec.video_kbps {
            settings.video_kbps = kbps;
        }
        Ok(settings)
    }

    fn srt_settings(&self, spec: &SrtSpec) -> Result<SrtSettings, String> {
        let passphrase = spec
            .passphrase
            .expose()
            .ok_or("the SRT passphrase is missing")?
            .to_owned();
        let mut settings = SrtSettings::new(
            spec.mode,
            spec.host.trim().to_owned(),
            spec.port,
            spec.latency_ms,
            passphrase,
            self.format,
        );
        if let Some(kbps) = spec.video_kbps {
            settings.video_kbps = kbps;
        }
        Ok(settings)
    }

    fn attach_record(
        &self,
        output: OutputId,
        settings: &RecordSettings,
        bus: AudioBus,
    ) -> Result<GstOutput, String> {
        tracing::info!(%output, path = %settings.path.display(), ?settings.codec, ?settings.container, kbps = settings.video_kbps, "starting a recording");
        let (pipeline, feed) =
            GstOutput::record(self.format, settings).map_err(|e| e.to_string())?;
        self.hub
            .attach(output, Box::new(feed.with_bus(bus)))
            .map_err(|e| e.to_string())?;
        Ok(pipeline)
    }

    fn attach_stream(
        &self,
        output: OutputId,
        target: &Target,
        bus: AudioBus,
    ) -> Result<GstOutput, String> {
        let (pipeline, feed) = target.start(self.format).map_err(|e| e.to_string())?;
        self.hub
            .attach(output, Box::new(feed.with_bus(bus)))
            .map_err(|e| e.to_string())?;
        Ok(pipeline)
    }

    /// Detaches `output` from the engine (its end of stream follows); [`Self::tick`] then
    /// waits for the file to be finalised. A stream waiting to reconnect stops at once.
    pub(crate) fn stop(&mut self, output: OutputId, emit: &mut impl FnMut(IoEvent)) {
        self.hub.detach(output);
        let now = Instant::now();
        let Some(index) = self.slots.iter().position(|s| s.id == output) else {
            tracing::debug!(%output, "stop of an output without pipeline");
            return;
        };
        let slot = self.slots.remove(index);
        let Slot { phase, run, .. } = slot;
        let phase = match phase {
            Phase::Running { pipeline, .. } => Phase::Stopping {
                pipeline,
                since: now,
            },
            Phase::Waiting { .. } => {
                emit(IoEvent::OutputStopped { output, run });
                self.publish();
                return;
            }
            stopping @ Phase::Stopping { .. } => stopping,
        };
        self.slots.insert(index, Slot { phase, ..slot });
        // A stopping output has no activity to show any more.
        self.publish();
    }

    /// Watches the pipelines: failures, connections, finalised files, bit rates.
    pub(crate) fn tick(&mut self, now: Instant, emit: &mut impl FnMut(IoEvent)) {
        let before: Vec<_> = self.slots.iter().map(|s| (s.id, s.run)).collect();
        let slots = std::mem::take(&mut self.slots);
        for slot in slots {
            if let Some(slot) = self.advance(slot, now, emit) {
                self.slots.push(slot);
            }
        }
        for slot in &mut self.slots {
            let bytes = slot.pipeline().and_then(GstOutput::bytes).unwrap_or(0);
            let (start, at_start) = slot.window;
            let elapsed = now.saturating_duration_since(start);
            if elapsed >= RATE_WINDOW {
                // Bits per millisecond = kbit/s.
                let bits = bytes.saturating_sub(at_start).saturating_mul(8);
                let ms = u64::try_from(elapsed.as_millis())
                    .unwrap_or(u64::MAX)
                    .max(1);
                slot.kbps = u32::try_from(bits / ms).ok();
                slot.window = (now, bytes);
            }
        }
        let after: Vec<_> = self.slots.iter().map(|s| (s.id, s.run)).collect();
        if after != before {
            self.publish();
        }
    }

    /// One slot, one step; `None` once it is over (stopped or failed, reported).
    fn advance(
        &self,
        mut slot: Slot,
        now: Instant,
        emit: &mut impl FnMut(IoEvent),
    ) -> Option<Slot> {
        let (id, run) = (slot.id, slot.run);
        let stream = matches!(slot.recipe, Recipe::Stream(_));
        match &mut slot.phase {
            Phase::Stopping { pipeline, since } => {
                match pipeline.poll_stop(now.saturating_duration_since(*since), STOP_TIMEOUT) {
                    None => return Some(slot),
                    Some(Ok(())) => emit(IoEvent::OutputStopped { output: id, run }),
                    // A stream cut while stopping cannot be finalised: it is stopped anyway.
                    Some(Err(e)) if stream => {
                        tracing::warn!(output = %id, error = %e, "stream stopped without its end");
                        emit(IoEvent::OutputStopped { output: id, run });
                    }
                    Some(Err(e)) => emit(IoEvent::OutputFailed {
                        output: id,
                        run,
                        reason: e.to_string(),
                    }),
                }
                None
            }
            Phase::Waiting { at } if now < *at => Some(slot),
            Phase::Waiting { .. } => {
                let Recipe::Stream(target) = &slot.recipe else {
                    return None;
                };
                let listens = target.listens();
                match self.attach_stream(id, target, slot.bus) {
                    Ok(pipeline) => {
                        tracing::info!(output = %id, attempt = slot.attempt, "stream reconnecting");
                        slot.phase = Phase::Running {
                            pipeline,
                            started: now,
                            connected: listens,
                        };
                        if listens {
                            slot.attempt = 0;
                            emit(IoEvent::OutputRunning {
                                output: id,
                                run,
                                encoder: slot.encoder.clone(),
                                target: slot.target.clone(),
                            });
                        }
                        slot.moved = (now, 0);
                        slot.window = (now, 0);
                        Some(slot)
                    }
                    Err(reason) => Some(self.lost(slot, now, reason, emit)),
                }
            }
            Phase::Running {
                pipeline,
                started,
                connected,
            } => {
                let failed = pipeline.poll().map(str::to_owned);
                if let Some(reason) = failed {
                    if !stream {
                        self.hub.detach(id);
                        emit(IoEvent::OutputFailed {
                            output: id,
                            run,
                            reason,
                        });
                        return None;
                    }
                    return Some(self.lost(slot, now, reason, emit));
                }
                let listens = matches!(&slot.recipe, Recipe::Stream(t) if t.listens());
                if !stream || listens {
                    return Some(slot);
                }
                let bytes = pipeline.bytes().unwrap_or(0);
                if bytes != slot.moved.1 {
                    slot.moved = (now, bytes);
                }
                if !*connected {
                    if bytes >= CONNECTED_BYTES {
                        *connected = true;
                        slot.attempt = 0;
                        emit(IoEvent::OutputRunning {
                            output: id,
                            run,
                            encoder: slot.encoder.clone(),
                            target: slot.target.clone(),
                        });
                    } else if now.saturating_duration_since(*started) >= CONNECT_TIMEOUT {
                        let reason =
                            format!("no connection within {} s", CONNECT_TIMEOUT.as_secs());
                        return Some(self.lost(slot, now, reason, emit));
                    }
                } else if now.saturating_duration_since(slot.moved.0) >= STALL_TIMEOUT {
                    let reason = format!("nothing sent for {} s", STALL_TIMEOUT.as_secs());
                    return Some(self.lost(slot, now, reason, emit));
                }
                Some(slot)
            }
        }
    }

    /// A stream lost its connection: its pipeline goes, a new one comes after the backoff.
    fn lost(
        &self,
        mut slot: Slot,
        now: Instant,
        reason: String,
        emit: &mut impl FnMut(IoEvent),
    ) -> Slot {
        self.hub.detach(slot.id);
        slot.attempt = slot.attempt.saturating_add(1);
        slot.reconnections = slot.reconnections.saturating_add(1);
        // Dropping the pipeline stops it (state `NULL`).
        slot.phase = Phase::Waiting {
            at: now + retry_delay(slot.attempt),
        };
        slot.kbps = None;
        tracing::warn!(output = %slot.id, attempt = slot.attempt, %reason, "stream lost");
        emit(IoEvent::OutputReconnecting {
            output: slot.id,
            run: slot.run,
            attempt: slot.attempt,
            reason,
        });
        slot
    }

    /// Publishes the activity of the outputs that run (or wait to reconnect).
    pub(crate) fn publish(&self) {
        let all = self
            .slots
            .iter()
            .filter(|s| !matches!(s.phase, Phase::Stopping { .. }))
            .map(|s| {
                (
                    s.id,
                    OutputActivity {
                        since: s.since,
                        bytes: s.pipeline().and_then(GstOutput::bytes),
                        kbps: s.kbps,
                        reconnections: s.reconnections,
                    },
                )
            })
            .collect();
        self.activities.store(Arc::new(all));
    }

    /// Stops every output and waits (at most [`STOP_TIMEOUT`] in all) for their files: on
    /// `vma-io`'s way out, so that a recording running at exit is finalised.
    pub(crate) fn shutdown(&mut self) {
        let mut log = |event| tracing::info!(?event, "output at exit");
        let ids: Vec<_> = self.slots.iter().map(|s| s.id).collect();
        for id in ids {
            self.stop(id, &mut log);
        }
        let deadline = Instant::now() + STOP_TIMEOUT;
        while !self.slots.is_empty() && Instant::now() < deadline {
            self.tick(Instant::now(), &mut log);
            std::thread::sleep(Duration::from_millis(20));
        }
        if !self.slots.is_empty() {
            tracing::error!(left = self.slots.len(), "outputs not finalised at exit");
        }
        self.slots.clear();
        self.publish();
    }
}

/// « nvh264enc + avenc_aac », with the reason of a fallback.
fn describe(pipeline: &GstOutput) -> String {
    let name = |choice: Option<&crate::EncoderChoice>| {
        choice.map_or_else(|| "raw".to_owned(), ToString::to_string)
    };
    format!(
        "{} + {}",
        name(pipeline.video_encoder()),
        name(pipeline.audio_encoder())
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IoRuntime;
    use crate::output::tests::{read_back, spawn_engine, spawn_engine_with};
    use vma_core::{Container, FrameRate};
    use vma_engine::{
        Command, EngineConfig, OutputStatus, RenderEngine, RtmpSpec, Secret, Source, SrtMode,
        SrtSpec, State, StateReader, video_pts_ns,
    };

    const REC: OutputId = State::DEFAULT_RECORDING;
    const MS: u64 = 1_000_000;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vma-rec-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn send(engine: &RenderEngine, command: Command) {
        engine.commands().send(Source::Ui, command).unwrap();
    }

    fn record_into(engine: &RenderEngine, folder: Option<PathBuf>, container: Container) {
        send(
            engine,
            Command::UpdateOutput {
                output: REC,
                spec: OutputSpec::Record(RecordSpec {
                    folder,
                    container,
                    ..RecordSpec::default()
                }),
            },
        );
    }

    /// Waits until `output` reaches a status `want` accepts; returns it.
    fn wait_status(
        state: &StateReader,
        output: OutputId,
        want: impl Fn(&OutputStatus) -> bool,
    ) -> OutputStatus {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let status = state.load().output(output).map(|o| o.status.clone());
            match status {
                Some(s) if want(&s) => return s,
                s if Instant::now() > end => panic!("{output} still {s:?}"),
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    #[test]
    fn record_button_writes_a_readable_file_into_the_chosen_folder() {
        // Step 5 milestone: Program → file, through the commands only.
        let mut engine = spawn_engine(FrameRate::FPS_50, false);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let dir = folder("button");
        record_into(&engine, Some(dir.clone()), Container::Mkv);
        send(&engine, Command::StartRecording);
        let status = wait_status(&state, REC, |s| {
            !matches!(s, OutputStatus::Starting | OutputStatus::Idle)
        });
        let OutputStatus::Running { encoder, target } = status else {
            panic!("{status:?}");
        };
        let target = PathBuf::from(target.unwrap());
        eprintln!("{encoder} → {}", target.display());
        assert_eq!(target.parent(), Some(dir.as_path()));
        let name = target.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("VMA 20") && name.ends_with(".mkv"),
            "{name}"
        );
        assert!(encoder.contains(" + "), "{encoder}");

        std::thread::sleep(Duration::from_millis(1500));
        let activity = io
            .output_activity(REC)
            .expect("activity of a running output");
        assert!(activity.bytes.unwrap_or(0) > 0, "{activity:?}");
        assert!(activity.kbps.is_some(), "{activity:?}");
        let counters = engine.outputs().counters(REC).unwrap();
        assert!(counters.delivered >= 50, "{counters:?}");

        send(&engine, Command::StopRecording);
        wait_status(&state, REC, |s| *s == OutputStatus::Idle);
        assert_eq!(io.output_activity(REC), None);
        drop(engine);
        drop(io);
        let (back, error) = read_back(&target);
        assert_eq!(error, None);
        assert!(back.video.len() >= 50, "{} pictures", back.video.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_recording_running_at_exit_is_finalised() {
        // MP4: only readable as a whole once finalised.
        let mut engine = spawn_engine(FrameRate::FPS_25, false);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let dir = folder("exit");
        record_into(&engine, Some(dir.clone()), Container::Mp4);
        send(&engine, Command::StartRecording);
        let status = wait_status(&state, REC, |s| matches!(s, OutputStatus::Running { .. }));
        let OutputStatus::Running { target, .. } = status else {
            unreachable!()
        };
        std::thread::sleep(Duration::from_millis(800));
        // As the application closes: the engine first, then `vma-io`.
        drop(engine);
        drop(io);
        let (back, error) = read_back(Path::new(&target.unwrap()));
        assert_eq!(error, None);
        assert!(back.video.len() >= 15, "{} pictures", back.video.len());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// B14 with a real recording: the GPU is lost mid-run; the file goes on with black
    /// pictures one period apart until the grace period is over, then it is finalised
    /// (stopped, not failed) and readable to the end.
    #[test]
    fn a_recording_through_a_gpu_loss_goes_black_then_is_finalised() {
        let rate = FrameRate::FPS_25;
        let grace = Duration::from_secs(1);
        let (mut engine, device) = spawn_engine_with(EngineConfig {
            rate,
            device_lost_grace: grace,
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let dir = folder("gpu-lost");
        record_into(&engine, Some(dir.clone()), Container::Mkv);
        send(&engine, Command::StartRecording);
        let status = wait_status(&state, REC, |s| matches!(s, OutputStatus::Running { .. }));
        let OutputStatus::Running { target, .. } = status else {
            unreachable!()
        };
        std::thread::sleep(Duration::from_millis(800));

        device.destroy();
        let end = wait_status(&state, REC, |s| {
            !matches!(s, OutputStatus::Running { .. } | OutputStatus::Stopping)
        });
        assert_eq!(end, OutputStatus::Idle);
        assert!(state.load().device_lost.is_some());
        drop(engine);
        drop(io);

        let (back, error) = read_back(Path::new(&target.unwrap()));
        assert_eq!(error, None);
        // Test pattern, then black (first luma byte, after encoding).
        let switch = back
            .video
            .iter()
            .position(|&(_, y)| y <= 24)
            .expect("no black picture");
        let (rendered, black) = back.video.split_at(switch);
        eprintln!(
            "{} pictures, then {} black; luma {:?} → {:?}",
            rendered.len(),
            black.len(),
            rendered.last(),
            black.first()
        );
        assert!(rendered.len() >= 15, "{} pictures", rendered.len());
        assert!(rendered.iter().all(|&(_, y)| y > 40), "{rendered:?}");
        assert!(black.iter().all(|&(_, y)| y <= 24), "{black:?}");
        let expected = grace.as_secs_f64() * rate.as_f64();
        assert!(
            black.len() as f64 >= expected * 0.8,
            "{} black",
            black.len()
        );
        // A whole number of periods apart (PTS of n). Before the loss a frame may not have
        // been read back (often under WARP); at the loss, those in flight on the GPU are lost;
        // the black ones, made on the CPU, follow each other.
        let period = video_pts_ns(rate, 1);
        for (i, pair) in back.video.windows(2).enumerate() {
            let step = pair[1].0 - pair[0].0;
            let periods = (step as f64 / period as f64).round() as u64;
            assert!(step.abs_diff(periods * period) <= MS, "step {step} at {i}");
            assert!(periods >= 1, "step {step} at {i}");
            let black_part = i >= switch;
            let at_loss = i + 1 == switch;
            assert!(
                !black_part || periods == 1,
                "{periods} periods at {i}, black"
            );
            assert!(!at_loss || periods <= 6, "{periods} periods at the loss");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// B1 tooling: a recording made with `--sync-test` (real encoders), read back by the
    /// sync analyser: one flash a second, each with its beep, within one frame.
    #[test]
    fn sync_test_recording_has_its_beeps_on_its_flashes() {
        let rate = FrameRate::FPS_50;
        let mut engine = spawn_engine(rate, true);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let dir = folder("sync");
        record_into(&engine, Some(dir.clone()), Container::Mkv);
        send(&engine, Command::StartRecording);
        let status = wait_status(&state, REC, |s| matches!(s, OutputStatus::Running { .. }));
        let OutputStatus::Running { target, encoder } = status else {
            unreachable!()
        };
        std::thread::sleep(Duration::from_millis(4_500));
        send(&engine, Command::StopRecording);
        wait_status(&state, REC, |s| *s == OutputStatus::Idle);
        drop(engine);
        drop(io);

        let path = PathBuf::from(target.unwrap());
        let uri = format!("file://{}", path.display()).replace('\\', "/");
        let uri = if uri.starts_with("file:///") {
            uri
        } else {
            uri.replacen("file://", "file:///", 1)
        };
        let analyser = crate::SyncAnalyser::start(&uri, rate).unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while !analyser.ended() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let sync = analyser.stop();
        eprintln!("{encoder}: {sync:?}");
        assert!(sync.ended && sync.last_error.is_none(), "{sync:?}");
        assert!(sync.flashes >= 4, "{sync:?}");
        assert_eq!(sync.offsets_ns.len() as u64, sync.flashes, "{sync:?}");
        assert_eq!(sync.unpaired_beeps, 0, "{sync:?}");
        // B1 asks for one frame; the AAC priming is compensated, so only the millisecond of
        // Matroska remains.
        assert!(sync.worst_ns().unwrap() <= 2 * MS as i64, "{sync:?}");
        assert_eq!(sync.video_gaps, 0, "{sync:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The input of `spec`, once its pictures flow.
    fn wait_live(state: &StateReader, spec: &vma_engine::InputSpec) -> vma_core::InputId {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let live = state.load().inputs.iter().find_map(|i| {
                (i.spec == *spec && matches!(i.status, vma_engine::InputStatus::Live { .. }))
                    .then_some(i.id)
            });
            match live {
                Some(id) => return id,
                None if Instant::now() > end => panic!("not live: {:?}", state.load().inputs),
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// F1, F2, F3 through the commands: a live source with its sound recorded for the replay
    /// and as an ISO by the same recorder; a « −1 s » mark falls on the recorded pictures (one
    /// clock); stopped, the ISO is finished and readable with its sound.
    #[test]
    fn an_input_is_recorded_for_the_replay_and_as_iso_through_the_commands() {
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: FrameRate::FPS_50,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let spec = sync_source(FrameRate::FPS_50, 0, 0);
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: Some("Caméra 1".into()),
            },
        );
        let input = wait_live(&state, &spec);
        let key = state.load().input(input).unwrap().key.to_string();
        let dir = folder("replay-iso");
        for command in [
            Command::SetReplaySession {
                folder: Some(dir.join("session")),
                keep_minutes: 10,
                kbps: 8_000,
            },
            Command::SetReplayCameras {
                inputs: vec![input],
            },
            Command::StartReplayRecording,
            Command::SetIso {
                folder: Some(dir.join("iso")),
                inputs: vec![input],
                split_minutes: None,
            },
            Command::StartIso,
        ] {
            send(&engine, command);
        }
        std::thread::sleep(Duration::from_secs(3));
        send(
            &engine,
            Command::ReplayMark {
                mark: vma_engine::Mark::Last { seconds: 1 },
                at_ns: None,
            },
        );
        std::thread::sleep(Duration::from_millis(300));
        send(&engine, Command::StopIso);
        send(&engine, Command::StopReplayRecording);
        std::thread::sleep(Duration::from_millis(300));
        let replay = state.load().replay.clone();
        drop(engine);
        drop(io);
        assert_eq!(replay.failures, [], "{replay:?}");
        let event = &replay.events[0];

        let reader = vma_replay::SegmentReader::open(&dir.join("session").join(&key));
        let entries = reader.entries();
        assert!(entries.len() >= 100, "{} pictures", entries.len());
        let (first, last) = (entries[0].at_ns, entries[entries.len() - 1].at_ns);
        assert!(
            first < event.in_ns && event.out_ns < last,
            "the mark falls on recorded pictures: {first}..{last}, event {event:?}"
        );
        let inside = entries
            .iter()
            .filter(|e| (event.in_ns..=event.out_ns).contains(&e.at_ns))
            .count();
        assert!(inside.abs_diff(50) <= 2, "one second: {inside} pictures");

        // The camera's sound beside its pictures, for the replay (ADR 0016 § 6): over the
        // same time, each run where the one before ends.
        let sound = vma_replay::SegmentReader::open_sound(&dir.join("session").join(&key));
        let runs = sound.entries();
        assert!(!runs.is_empty(), "the session has the sound");
        let frames: u64 = runs.iter().map(|r| u64::from(r.len) / 8).sum();
        let span_ns = last - first;
        let expected = span_ns * 48 / 1_000_000;
        assert!(
            frames.abs_diff(expected) <= 48_000 / 4,
            "{frames} frames of sound for {} ms of pictures",
            span_ns / 1_000_000
        );
        let holes = runs
            .windows(2)
            .filter(|w| {
                let end = w[0].at_ns + u64::from(w[0].len) / 8 * 1_000_000_000 / 48_000;
                end.abs_diff(w[1].at_ns) > 1_000_000
            })
            .count();
        assert_eq!(holes, 0, "runs end to end");

        let isos: Vec<PathBuf> = std::fs::read_dir(dir.join("iso"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(isos.len(), 1, "{isos:?}");
        let name = isos[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("Caméra 1 20") && name.ends_with(" 000.mkv"),
            "{name}"
        );
        let (back, error) = read_back(&isos[0]);
        assert_eq!(error, None);
        assert!(back.video.len() >= 150, "{} pictures", back.video.len());
        assert!(
            back.audio_samples >= 48_000 * 3,
            "{} samples",
            back.audio_samples
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F4 through the engine: a camera recorded for the replay, « −2 s » marked, the event
    /// played at 50 % in « Replay A »: its feed gets a new picture every other tick, the
    /// last pictures of the event (recorded a moment before) included.
    #[test]
    fn an_event_plays_in_replay_a() {
        let (mut engine, device) = spawn_engine_with(EngineConfig {
            rate: FrameRate::FPS_50,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let spec = sync_source(FrameRate::FPS_50, 0, 0);
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: None,
            },
        );
        let camera = wait_live(&state, &spec);
        let dir = folder("replay-a");
        for command in [
            Command::SetReplaySession {
                folder: Some(dir.clone()),
                keep_minutes: 10,
                kbps: 8_000,
            },
            Command::SetReplayCameras {
                inputs: vec![camera],
            },
            Command::StartReplayRecording,
        ] {
            send(&engine, command);
        }
        std::thread::sleep(Duration::from_secs(3));
        let replay = vma_engine::InputSpec::Replay {
            channel: vma_engine::ReplayChannel::A,
        };
        for command in [
            Command::AddInput {
                spec: replay.clone(),
                name: None,
            },
            Command::ReplayMark {
                mark: vma_engine::Mark::Last { seconds: 2 },
                at_ns: None,
            },
            Command::ReplaySpeed { percent: 50 },
            Command::ReplayPlayEvent { id: None },
        ] {
            send(&engine, command);
        }
        let input = wait_live(&state, &replay);
        let received = || {
            engine
                .input_stats()
                .load()
                .iter()
                .find(|(id, _)| *id == input)
                .map(|(_, f)| f.snapshot())
                .unwrap()
        };
        // What the player handed over: taken by the feed, or lost there because its transfer
        // buffer was still in use by the GPU. A software GPU (WARP, CI Windows) lags so.
        let handed = |s: &vma_engine::FeedStatsSnapshot| s.received + s.upload_busy;
        let software = device.adapter_info().device_type == wgpu::DeviceType::Cpu;
        let start = received();
        std::thread::sleep(Duration::from_secs(2));
        let mid = received();
        // 2 s at 50 %: 100 ticks, 50 pictures.
        let pictures = handed(&mid) - handed(&start);
        assert!(
            pictures.abs_diff(50) <= 3,
            "{pictures} pictures in 2 s: {mid:?}"
        );
        if !software {
            assert_eq!(mid.upload_busy, 0, "{mid:?}");
        }
        // The event's 100 pictures in 4 s: then it holds its last one.
        std::thread::sleep(Duration::from_millis(2_400));
        let end = received();
        let total = handed(&end);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(handed(&received()), total, "held on the last picture");
        assert!(
            total.abs_diff(100) <= 2,
            "the whole event: {total} pictures"
        );
        drop(engine);
        drop(io);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// ADR 0016 § 6 through the engine: an event played at 100 % in « Replay A », on Program,
    /// has the sound of its camera on its pictures (the beep of each flash within a frame);
    /// played at 50 %, it is silent.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn a_replay_at_full_speed_has_the_sound_of_its_angle() {
        let master = FrameRate::FPS_50;
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: master,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let spec = sync_source(master, 0, 0);
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: None,
            },
        );
        let camera = wait_live(&state, &spec);
        let session = folder("replay-sound");
        let replay = vma_engine::InputSpec::Replay {
            channel: vma_engine::ReplayChannel::A,
        };
        for command in [
            Command::SetReplaySession {
                folder: Some(session.clone()),
                keep_minutes: 10,
                kbps: 8_000,
            },
            Command::SetReplayCameras {
                inputs: vec![camera],
            },
            Command::StartReplayRecording,
            Command::AddInput {
                spec: replay.clone(),
                name: None,
            },
        ] {
            send(&engine, command);
        }
        let input = wait_live(&state, &replay);
        assert!(
            state.load().input(input).unwrap().audio.is_some(),
            "Replay A has a strip"
        );
        send(&engine, Command::CutDirect { input });
        std::thread::sleep(Duration::from_secs(6));
        let files = folder("replay-sound-rec");
        record_into(&engine, Some(files.clone()), Container::Mkv);
        // The last 4 s played at `percent` for 4.5 s, the Program recorded meanwhile.
        let play = |percent: u8| {
            send(&engine, Command::ReplaySpeed { percent });
            send(&engine, Command::StartRecording);
            let status = wait_status(&state, REC, |s| matches!(s, OutputStatus::Running { .. }));
            let OutputStatus::Running { target, .. } = status else {
                unreachable!()
            };
            for command in [
                Command::ReplayMark {
                    mark: vma_engine::Mark::Last { seconds: 4 },
                    at_ns: None,
                },
                Command::ReplayPlayEvent { id: None },
            ] {
                send(&engine, command);
            }
            std::thread::sleep(Duration::from_millis(4_500));
            send(&engine, Command::StopRecording);
            wait_status(&state, REC, |s| *s == OutputStatus::Idle);
            read_sync(&target.unwrap(), master, 5)
        };
        let full = play(100);
        let slow = play(50);
        let render = engine.render_stats().snapshot();
        let heard = engine
            .audio_stats()
            .inputs()
            .into_iter()
            .find(|i| i.input == input);
        drop(engine);
        drop(io);
        eprintln!("100 %: {full:?}\n50 %: {slow:?}\n{heard:?}");
        assert_eq!(render.gpu_dropped, 0, "{render:?}");
        // Four flashes in 4 s, the first or the last maybe cut by the ends of the event.
        assert!(full.offsets_ns.len() >= 3, "{full:?}");
        assert!(
            full.unpaired_beeps <= 1 && full.unpaired_flashes <= 1,
            "{full:?}"
        );
        for &offset in &full.offsets_ns {
            assert!(offset.abs() < video_pts_ns(master, 1) as i64, "{full:?}");
        }
        // Slowed down: its pictures (a flash shown twice as long), no sound.
        assert!(slow.flashes >= 1, "{slow:?}");
        assert_eq!(slow.beeps, 0, "{slow:?}");
        let _ = std::fs::remove_dir_all(session);
        let _ = std::fs::remove_dir_all(files);
    }

    /// « Master de l'instant » (`phase-6.md` Q12) through the engine: the camera on air while
    /// the replay records, its sound in the Master; the event played back at 100 % with the
    /// Master of its moment, Replay A on Program: the Master recorded then (here the camera's
    /// beeps) falls on the replayed pictures, each beep on its flash within a frame.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn a_replay_at_full_speed_has_the_master_of_its_moment() {
        let master = FrameRate::FPS_50;
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: master,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let probe = io.probe();
        let state = engine.state();
        let spec = sync_source(master, 0, 0);
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: None,
            },
        );
        let camera = wait_live(&state, &spec);
        let session = folder("replay-master");
        let replay = vma_engine::InputSpec::Replay {
            channel: vma_engine::ReplayChannel::A,
        };
        for command in [
            Command::CutDirect { input: camera },
            Command::SetReplaySession {
                folder: Some(session.clone()),
                keep_minutes: 10,
                kbps: 8_000,
            },
            Command::SetReplayCameras {
                inputs: vec![camera],
            },
            Command::SetReplaySound {
                sound: vma_engine::ReplaySound::Master,
            },
            Command::StartReplayRecording,
            Command::AddInput {
                spec: replay.clone(),
                name: None,
            },
        ] {
            send(&engine, command);
        }
        let input = wait_live(&state, &replay);
        std::thread::sleep(Duration::from_secs(6));
        let recorded = probe.master_recording().unwrap();
        assert!(recorded.frames > 5 * 48_000, "{recorded:?}");
        // The last 4 s, the camera on air all along, played on Program.
        send(
            &engine,
            Command::ReplayMark {
                mark: vma_engine::Mark::Last { seconds: 4 },
                at_ns: None,
            },
        );
        send(&engine, Command::CutDirect { input });
        let files = folder("replay-master-rec");
        record_into(&engine, Some(files.clone()), Container::Mkv);
        send(&engine, Command::StartRecording);
        let status = wait_status(&state, REC, |s| matches!(s, OutputStatus::Running { .. }));
        let OutputStatus::Running { target, .. } = status else {
            unreachable!()
        };
        send(&engine, Command::ReplayPlayEvent { id: None });
        std::thread::sleep(Duration::from_millis(4_500));
        send(&engine, Command::StopRecording);
        wait_status(&state, REC, |s| *s == OutputStatus::Idle);
        let full = read_sync(&target.unwrap(), master, 5);
        let recorded = probe.master_recording().unwrap();
        let render = engine.render_stats().snapshot();
        send(&engine, Command::StopReplayRecording);
        let end = Instant::now() + Duration::from_secs(5);
        while probe.master_recording().is_some() {
            assert!(Instant::now() < end, "the Master's recording never stopped");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(engine);
        drop(io);
        eprintln!("100 % with the Master: {full:?}\n{recorded:?}");
        assert_eq!(render.gpu_dropped, 0, "{render:?}");
        assert_eq!((recorded.lost, recorded.failed), (0, false), "{recorded:?}");
        assert!(
            session
                .join(vma_engine::MASTER_FOLDER)
                .join("sound")
                .is_dir(),
            "in the session"
        );
        assert!(full.offsets_ns.len() >= 3, "{full:?}");
        assert!(
            full.unpaired_beeps <= 1 && full.unpaired_flashes <= 1,
            "{full:?}"
        );
        // Within 5 ms, not a frame: dated by the tick that showed them, the beeps would come
        // about a frame late (17.6 ms here), still within a frame.
        for &offset in &full.offsets_ns {
            assert!(offset.abs() < 5_000_000, "{full:?}");
        }
        let _ = std::fs::remove_dir_all(session);
        let _ = std::fs::remove_dir_all(files);
    }

    /// F6, the BRIEF's acceptance in two actions: « −2 s » then « Rejouer »: the transition of
    /// button 1 to Replay A, the event at 50 % (4 s), the transition back to the camera that
    /// was on air.
    #[test]
    fn mark_then_rejouer_goes_to_the_replay_and_back() {
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: FrameRate::FPS_50,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let spec = sync_source(FrameRate::FPS_50, 0, 0);
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: None,
            },
        );
        let camera = wait_live(&state, &spec);
        let replay = vma_engine::InputSpec::Replay {
            channel: vma_engine::ReplayChannel::A,
        };
        let dir = folder("rejouer");
        for command in [
            Command::CutDirect { input: camera },
            Command::AddInput {
                spec: replay.clone(),
                name: None,
            },
            Command::SetReplaySession {
                folder: Some(dir.clone()),
                keep_minutes: 10,
                kbps: 8_000,
            },
            Command::SetReplayCameras {
                inputs: vec![camera],
            },
            Command::StartReplayRecording,
        ] {
            send(&engine, command);
        }
        std::thread::sleep(Duration::from_secs(3));
        // Live from its first picture, once it plays.
        let replay_input = state
            .load()
            .replay_input(vma_engine::ReplayChannel::A)
            .unwrap();
        // The two actions.
        send(
            &engine,
            Command::ReplayMark {
                mark: vma_engine::Mark::Last { seconds: 2 },
                at_ns: None,
            },
        );
        send(&engine, Command::ReplayAuto { id: None });
        let t0 = Instant::now();
        let fade = state.load().buttons[0].duration_ms;
        let wait_program = |want: vma_core::InputId, within: Duration| {
            let end = Instant::now() + within;
            while state.load().program != Some(want) || state.load().transition.is_some() {
                assert!(
                    Instant::now() < end,
                    "{want} not on air: {:?}",
                    state.load().program
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            t0.elapsed()
        };
        let there = wait_program(replay_input, Duration::from_millis(u64::from(fade) + 1_000));
        let back = wait_program(camera, Duration::from_secs(8));
        eprintln!("fade {fade} ms; on the replay after {there:?}, back after {back:?}");
        // The event: 100 pictures at 50 %, 4 s from the « Rejouer », then the way back.
        let expected = Duration::from_millis(4_000 + u64::from(fade));
        assert!(
            back >= expected - Duration::from_millis(200)
                && back <= expected + Duration::from_millis(600),
            "back after {back:?}, expected about {expected:?}"
        );
        assert_eq!(state.load().replay.auto, None);
        drop(engine);
        drop(io);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// F2: a recorder that cannot write (here its folder is under a file, as a full disk would
    /// stop it) is reported in the state; the input stays live, the show goes on.
    #[test]
    fn a_recorder_that_cannot_write_is_reported_and_the_input_stays_live() {
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: FrameRate::FPS_50,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let spec = sync_source(FrameRate::FPS_50, 0, 0);
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: None,
            },
        );
        let input = wait_live(&state, &spec);
        let dir = folder("record-fails");
        let blocker = dir.join("a file");
        std::fs::write(&blocker, b"").unwrap();
        for command in [
            Command::SetReplaySession {
                folder: Some(blocker.join("session")),
                keep_minutes: 10,
                kbps: 8_000,
            },
            Command::SetReplayCameras {
                inputs: vec![input],
            },
            Command::StartReplayRecording,
        ] {
            send(&engine, command);
        }
        let end = Instant::now() + Duration::from_secs(10);
        while state.load().replay.failures.is_empty() {
            assert!(Instant::now() < end, "no failure reported");
            std::thread::sleep(Duration::from_millis(20));
        }
        let failure = state.load().replay.failures[0].clone();
        assert_eq!(failure.input, input);
        eprintln!("{}", failure.reason);
        std::thread::sleep(Duration::from_millis(500));
        let live = state.load().input(input).map(|i| i.status);
        assert!(
            matches!(live, Some(vma_engine::InputStatus::Live { .. })),
            "{live:?}"
        );
        drop(engine);
        drop(io);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Puts a sync source on the Program of an engine at `master`, records `seconds` once its
    /// sound has settled, and reads the file back with the sync analyser.
    fn sync_source_recording(
        name: &str,
        master: FrameRate,
        spec: vma_engine::InputSpec,
        seconds: u64,
    ) -> crate::SyncSnapshot {
        sync_source_recording_with(name, master, spec, seconds, &|_| Vec::new(), &|_| {
            Vec::new()
        })
    }

    /// [`sync_source_recording`], with the commands of `setup` (given the input) sent once
    /// the source is live, and those of `midway` half-way through the recording.
    fn sync_source_recording_with(
        name: &str,
        master: FrameRate,
        spec: vma_engine::InputSpec,
        seconds: u64,
        setup: &dyn Fn(vma_core::InputId) -> Vec<Command>,
        midway: &dyn Fn(vma_core::InputId) -> Vec<Command>,
    ) -> crate::SyncSnapshot {
        let (sync, dir, _) = program_recording(name, master, spec, seconds, setup, midway);
        let _ = std::fs::remove_dir_all(dir);
        sync
    }

    /// [`sync_source_recording_with`], keeping the recording: its folder and its file.
    fn program_recording(
        name: &str,
        master: FrameRate,
        spec: vma_engine::InputSpec,
        seconds: u64,
        setup: &dyn Fn(vma_core::InputId) -> Vec<Command>,
        midway: &dyn Fn(vma_core::InputId) -> Vec<Command>,
    ) -> (crate::SyncSnapshot, PathBuf, PathBuf) {
        program_recording_connected(name, master, spec, seconds, setup, midway, &|_, _| {
            Box::new(())
        })
    }

    /// [`program_recording`]; `connect` is called once the input is added (a guest calls
    /// then), what it returns kept until the recording is read.
    fn program_recording_connected(
        name: &str,
        master: FrameRate,
        spec: vma_engine::InputSpec,
        seconds: u64,
        setup: &dyn Fn(vma_core::InputId) -> Vec<Command>,
        midway: &dyn Fn(vma_core::InputId) -> Vec<Command>,
        connect: &dyn Fn(&RenderEngine, vma_core::InputId) -> Box<dyn std::any::Any>,
    ) -> (crate::SyncSnapshot, PathBuf, PathBuf) {
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: master,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: None,
            },
        );
        // `send` does not wait for the command to be applied.
        let added = (0..500)
            .find_map(|_| {
                let found = state
                    .load()
                    .inputs
                    .iter()
                    .rev()
                    .find(|i| i.spec == spec)
                    .map(|i| i.id);
                if found.is_none() {
                    std::thread::sleep(Duration::from_millis(2));
                }
                found
            })
            .unwrap();
        let _connected = connect(&engine, added);
        let end = Instant::now() + Duration::from_secs(10);
        let input = loop {
            let live = state.load().inputs.iter().find_map(|i| {
                (i.spec == spec && matches!(i.status, vma_engine::InputStatus::Live { .. }))
                    .then_some(i.id)
            });
            match live {
                Some(id) => break id,
                None if Instant::now() > end => {
                    panic!("source not live: {:?}", state.load().inputs)
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        for command in setup(input) {
            send(&engine, command);
        }
        send(&engine, Command::CutDirect { input });
        // The latency of its pictures is smoothed over ≈ 1 s.
        std::thread::sleep(Duration::from_secs(3));
        let dir = folder(name);
        record_into(&engine, Some(dir.clone()), Container::Mkv);
        send(&engine, Command::StartRecording);
        let status = wait_status(&state, REC, |s| matches!(s, OutputStatus::Running { .. }));
        let OutputStatus::Running { target, .. } = status else {
            unreachable!()
        };
        std::thread::sleep(Duration::from_millis(seconds * 500));
        for command in midway(input) {
            send(&engine, command);
        }
        std::thread::sleep(Duration::from_millis(seconds * 500));
        let counters = engine.outputs().counters(REC);
        let render = engine.render_stats().snapshot();
        send(&engine, Command::StopRecording);
        wait_status(&state, REC, |s| *s == OutputStatus::Idle);
        let distribution = engine.outputs().distribution();
        let audio = engine.audio_stats().snapshot();
        for (id, f) in engine.input_stats().load().iter() {
            eprintln!("{id}: {:?}", f.snapshot());
        }
        drop(engine);
        drop(io);
        eprintln!("{audio:?}\n{distribution:?}\n{counters:?}\n{render:?}");
        assert_eq!(distribution.audio_late, 0, "{distribution:?}");
        // A repeated tick leaves a gap in the recording: the measure would be meaningless.
        assert_eq!(render.gpu_dropped, 0, "{render:?}");

        let target = target.unwrap();
        let sync = read_sync(&target, master, seconds);
        assert_eq!(sync.unpaired_beeps, 0, "{sync:?}");
        // Early sound: the analyser counts no beep before its cut (AAC priming + half a frame,
        // 50 ms at 50p, `sync.rs`), so a flash within |offset| of that cut has lost its beep
        // (seen: flashes at 0.06 and 0.12 s, sound 80 ms early). Only that first one may go
        // unpaired.
        let earliest = sync.offsets_ns.iter().map(|o| -o).max().unwrap_or(0);
        let cut_at_start = sync.flash_pts_ns.first().is_some_and(|&first| {
            let before = first as i64 - 1_000_000_000;
            (0..earliest + 100_000_000).contains(&before)
        });
        assert_eq!(
            sync.offsets_ns.len() as u64,
            sync.flashes - u64::from(cut_at_start && sync.unpaired_flashes == 1),
            "{sync:?}"
        );
        (sync, dir, PathBuf::from(target))
    }

    /// Reads the recording `target` (of about `seconds`) back with the sync analyser.
    fn read_sync(target: &str, master: FrameRate, seconds: u64) -> crate::SyncSnapshot {
        let path = PathBuf::from(target);
        let uri = format!("file://{}", path.display()).replace('\\', "/");
        let uri = if uri.starts_with("file:///") {
            uri
        } else {
            uri.replacen("file://", "file:///", 1)
        };
        let analyser = crate::SyncAnalyser::start(&uri, master).unwrap();
        let end = Instant::now() + Duration::from_secs(30 + seconds);
        while !analyser.ended() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let sync = analyser.stop();
        assert!(sync.ended && sync.last_error.is_none(), "{sync:?}");
        sync
    }

    fn sync_source(rate: FrameRate, drift_ppm: i32, audio_lead_ms: i32) -> vma_engine::InputSpec {
        vma_engine::InputSpec::SyncSource {
            rate,
            sample_rate: 44_100,
            drift_ppm,
            audio_lead_ms,
            resolution: None,
        }
    }

    /// C1 (BRIEF, Phase 3): lip sync below one frame, sync source → Program → recording read
    /// back, the source at another rate than the master.
    fn lip_sync(name: &str, master: FrameRate, source: FrameRate) {
        let sync = sync_source_recording(name, master, sync_source(source, 0, 0), 5);
        let frame = video_pts_ns(master, 1) as i64;
        eprintln!("{master} ← {source}: {sync:?}");
        assert!(sync.flashes >= 4, "{sync:?}");
        assert!(
            sync.worst_ns().unwrap() < frame,
            "{master} ← {source}: {sync:?}"
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn lip_sync_25_from_50() {
        lip_sync("c1-25", FrameRate::FPS_25, FrameRate::FPS_50);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn lip_sync_29_97_from_59_94() {
        lip_sync("c1-2997", FrameRate::FPS_29_97, FrameRate::FPS_59_94);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn lip_sync_30_from_60() {
        lip_sync("c1-30", FrameRate::FPS_30, FrameRate::FPS_60);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn lip_sync_50_from_25() {
        lip_sync("c1-50", FrameRate::FPS_50, FrameRate::FPS_25);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn lip_sync_59_94_from_29_97() {
        lip_sync("c1-5994", FrameRate::FPS_59_94, FrameRate::FPS_29_97);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn lip_sync_60_from_30() {
        lip_sync("c1-60", FrameRate::FPS_60, FrameRate::FPS_30);
    }

    /// C2 (first half; the delay setting comes with the commands of step 4): a source whose
    /// sound is 80 ms early is measured 80 ms early, to a frame.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn early_sound_is_measured_early() {
        let master = FrameRate::FPS_50;
        let sync = sync_source_recording("c2", master, sync_source(FrameRate::FPS_50, 0, 80), 5);
        eprintln!("{sync:?}");
        assert!(sync.flashes >= 4, "{sync:?}");
        for &offset in &sync.offsets_ns {
            assert!(
                (offset + 80 * MS as i64).abs() < video_pts_ns(master, 1) as i64,
                "{sync:?}"
            );
        }
    }

    /// C2 (second half): a source whose sound is 80 ms early, its input delayed by 80 ms
    /// half-way through one recording: in sync to a frame from then on, and the delay moves
    /// the sound by 80 ms ± 1 ms. Both halves of one recording share the measuring chain
    /// (two recordings differ by up to 2 ms on CI). A 25p source in a 50p master: its
    /// pictures are never skipped.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn a_delayed_input_is_back_in_sync() {
        let master = FrameRate::FPS_50;
        let sync = sync_source_recording_with(
            "c2-delay",
            master,
            sync_source(FrameRate::FPS_25, 0, 80),
            12,
            &|_| Vec::new(),
            &|input| vec![Command::SetInputDelay { input, ms: 80 }],
        );
        eprintln!("{sync:?}");
        // Pairs once a second; the delay changes at 6 s: the first 4 and the last 4 pairs
        // are clear of it.
        let pairs = &sync.offsets_ns;
        assert!(pairs.len() >= 10, "{sync:?}");
        let mean = |p: &[i64]| p.iter().sum::<i64>() as f64 / p.len() as f64 / 1e6;
        let (early, delayed) = (mean(&pairs[..4]), mean(&pairs[pairs.len() - 4..]));
        let shift = delayed - early;
        eprintln!("early {early:.2} ms, delayed {delayed:.2} ms, shift {shift:.2} ms");
        assert!((early + 80.0).abs() < video_pts_ns(master, 1) as f64 / 1e6);
        for &offset in &pairs[pairs.len() - 4..] {
            assert!(offset.abs() < video_pts_ns(master, 1) as i64, "{sync:?}");
        }
        assert!((shift - 80.0).abs() <= 1.0, "shift {shift:.2} ms");
    }

    /// A video file is paced on the ticks like a live source (`io-gst.md`, « Fichiers calés
    /// sur les ticks »): its sound stays with its pictures. A sync source recorded (first
    /// pass), then that file played on the Program of another engine and recorded again: each
    /// beep on its flash to a frame, and where it was in the file, to 5 ms (two recordings
    /// differ by up to 2 ms on CI).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn a_played_file_keeps_its_sound_with_its_pictures() {
        let master = FrameRate::FPS_50;
        let (first, first_dir, file) = program_recording(
            "file-sync-source",
            master,
            sync_source(FrameRate::FPS_50, 0, 0),
            8,
            &|_| Vec::new(),
            &|_| Vec::new(),
        );
        let (second, second_dir, _) = program_recording(
            "file-sync-played",
            master,
            vma_engine::InputSpec::File { path: file },
            5,
            &|input| vec![Command::Play { input }],
            &|_| Vec::new(),
        );
        let _ = std::fs::remove_dir_all(first_dir);
        let _ = std::fs::remove_dir_all(second_dir);
        eprintln!("source: {first:?}\nplayed: {second:?}");
        let frame = video_pts_ns(master, 1) as i64;
        assert!(second.flashes >= 4, "{second:?}");
        assert!(second.worst_ns().unwrap() < frame, "{second:?}");
        let mean = |p: &[i64]| p.iter().sum::<i64>() as f64 / p.len() as f64 / 1e6;
        let (source, played) = (mean(&first.offsets_ns), mean(&second.offsets_ns));
        eprintln!("source {source:.2} ms, played {played:.2} ms");
        assert!(
            (played - source).abs() < 5.0,
            "source {source:.2} ms, played {played:.2} ms"
        );
    }

    /// An output carries the bus it was given: an input sent to bus A only is heard, in
    /// sync, in a recording of bus A.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn a_recording_carries_its_bus() {
        use vma_core::AudioBus;

        let master = FrameRate::FPS_50;
        let sync = sync_source_recording_with(
            "bus-a",
            master,
            sync_source(FrameRate::FPS_25, 0, 0),
            5,
            &|input| {
                vec![
                    Command::SetInputBus {
                        input,
                        bus: AudioBus::Master,
                        on: false,
                    },
                    Command::SetInputBus {
                        input,
                        bus: AudioBus::A,
                        on: true,
                    },
                    Command::SetOutputBus {
                        output: REC,
                        bus: AudioBus::A,
                    },
                ]
            },
            &|_| Vec::new(),
        );
        eprintln!("{sync:?}");
        assert!(sync.flashes >= 4 && sync.beeps >= 4, "{sync:?}");
        assert!(
            sync.worst_ns().unwrap() < video_pts_ns(master, 1) as i64,
            "{sync:?}"
        );
    }

    /// An engine whose outputs carry the sync test (a flash and a beep per second), with an
    /// SRT output `mode` on `port` started.
    fn srt_sender(master: FrameRate, mode: SrtMode, port: u16, passphrase: &str) -> SrtSender {
        let sender = srt_sender_started(master, mode, port, passphrase);
        sender.wait_on();
        sender
    }

    /// [`srt_sender`], without waiting for it to send.
    fn srt_sender_started(
        master: FrameRate,
        mode: SrtMode,
        port: u16,
        passphrase: &str,
    ) -> SrtSender {
        let (mut engine, device) = spawn_engine_with(EngineConfig {
            rate: master,
            sync_test: true,
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        send(&engine, srt(mode, port, passphrase));
        // The command is applied by `vma-control`: wait for the output (never start the
        // recording that is there from the start).
        let state = engine.state();
        let end = Instant::now() + Duration::from_secs(5);
        let output = loop {
            let srt = state
                .load()
                .outputs
                .iter()
                .find(|o| matches!(o.spec, OutputSpec::Srt(_)))
                .map(|o| o.id);
            match srt {
                Some(id) => break id,
                None if Instant::now() > end => panic!("SRT output not added"),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        send(&engine, Command::StartOutput { output });
        SrtSender {
            _io: io,
            engine,
            _device: device,
            output,
        }
    }

    struct SrtSender {
        // Kept running, dropped before the engine.
        _io: IoRuntime,
        engine: RenderEngine,
        _device: wgpu::Device,
        output: OutputId,
    }

    impl SrtSender {
        /// Waits until it sends. A caller may wait for its listener to come back: both
        /// retry after 1, 2, 5 then 10 s.
        fn wait_on(&self) {
            let state = self.engine.state();
            let end = Instant::now() + Duration::from_secs(40);
            loop {
                let status = state.load().output(self.output).map(|o| o.status.clone());
                match status {
                    Some(OutputStatus::Running { .. }) => return,
                    s if Instant::now() > end => panic!("{} still {s:?}", self.output),
                    _ => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        }

        fn stop(&self) {
            send(
                &self.engine,
                Command::StopOutput {
                    output: self.output,
                },
            );
            wait_status(&self.engine.state(), self.output, |s| {
                *s == OutputStatus::Idle
            });
        }

        fn start(&self) {
            send(
                &self.engine,
                Command::StartOutput {
                    output: self.output,
                },
            );
            self.wait_on();
        }
    }

    fn srt_input(mode: SrtMode, port: u16, passphrase: &str) -> vma_engine::InputSpec {
        vma_engine::InputSpec::Srt(vma_engine::SrtSource {
            mode,
            host: "127.0.0.1".into(),
            port,
            latency_ms: 120,
            passphrase: Secret::new(passphrase),
        })
    }

    /// C9: an SRT input (caller, with a passphrase) receives the SRT output of another engine
    /// (listener, sync test): its pictures and sound reach a recording of the receiving
    /// engine in sync, to a frame. The sender runs at 25p: its one-frame flash lasts two
    /// frames of the receiver. Every picture is shown, on the tick its stream time gives
    /// (jitter buffer on the tick grid).
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn srt_input_receives_our_srt_output_in_sync() {
        if srt_available().is_none() {
            return;
        }
        let master = FrameRate::FPS_50;
        let port = free_udp_port();
        let sender = srt_sender(FrameRate::FPS_25, SrtMode::Listener, port, PASSPHRASE);
        let sync = sync_source_recording(
            "c9",
            master,
            srt_input(SrtMode::Caller, port, PASSPHRASE),
            20,
        );
        eprintln!("{sync:?}");
        drop(sender);
        assert!(sync.flashes >= 4, "{sync:?}");
        assert!(
            sync.worst_ns().unwrap() < video_pts_ns(master, 1) as i64,
            "{sync:?}"
        );
    }

    /// G6 (ADR 0019): a guest sending the sync test by WHIP (VP8 + Opus, 25p, through its
    /// door): its pictures and sound reach a recording of the Program in sync, to a frame.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn a_guest_is_in_sync_to_a_frame() {
        let master = FrameRate::FPS_50;
        let token = vma_engine::new_guest_token().unwrap();
        let sync = sync_snapshot_of(program_recording_connected(
            "g6",
            master,
            vma_engine::InputSpec::Guest { token },
            10,
            &|_| Vec::new(),
            &|_| Vec::new(),
            &|engine, input| {
                let door = engine.guest_doors().door(input);
                let client =
                    crate::whip_client::WhipClient::sync_test(FrameRate::FPS_25, |offer| {
                        door.offer(offer, Duration::from_secs(15))
                            .map(|(_, answer)| answer)
                            .map_err(|e| e.to_string())
                    })
                    .unwrap();
                Box::new(client)
            },
        ));
        eprintln!("{sync:?}");
        assert!(sync.flashes >= 8, "{sync:?}");
        assert!(
            sync.worst_ns().unwrap() < video_pts_ns(master, 1) as i64,
            "{sync:?}"
        );
    }

    /// Power of `samples` (48 kHz) at `hz`, normalised.
    fn tone_power(samples: &[f32], hz: f64) -> f64 {
        let w = std::f64::consts::TAU * hz / 48_000.0;
        let (re, im) = samples
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(re, im), (n, &x)| {
                let a = w * n as f64;
                (re + f64::from(x) * a.cos(), im - f64::from(x) * a.sin())
            });
        (re * re + im * im) / (samples.len() as f64).powi(2)
    }

    /// An engine with a sync source (1 kHz beeps) and a guest sending a 440 Hz tone, both
    /// heard whatever is on air; a WHEP client receives the guest's return for 4 s.
    fn guest_return(vp8_only: bool) -> (crate::whip_client::Received, f32) {
        use crate::whip_client::{TEST_VIDEO, WhepClient, WhipClient};
        let master = FrameRate::FPS_50;
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: master,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let spec = vma_engine::InputSpec::Guest {
            token: vma_engine::new_guest_token().unwrap(),
        };
        let beeping = sync_source(FrameRate::FPS_25, 0, 0);
        for spec in [beeping.clone(), spec.clone()] {
            send(&engine, Command::AddInput { spec, name: None });
        }
        let end = Instant::now() + Duration::from_secs(5);
        let (beeps, guest) = loop {
            let s = state.load();
            let find = |spec: &vma_engine::InputSpec| {
                s.inputs.iter().find(|i| i.spec == *spec).map(|i| i.id)
            };
            if let (Some(b), Some(g)) = (find(&beeping), find(&spec)) {
                break (b, g);
            }
            assert!(Instant::now() < end, "inputs not added");
            std::thread::sleep(Duration::from_millis(5));
        };
        for input in [beeps, guest] {
            send(&engine, Command::SetAudioFollowVideo { input, on: false });
        }
        let door = engine.guest_doors().door(guest);
        let _whip = WhipClient::start(
            TEST_VIDEO,
            Some("audiotestsrc is-live=true wave=sine freq=440 volume=0.3"),
            |offer| {
                door.offer(offer, Duration::from_secs(15))
                    .map(|(_, answer)| answer)
                    .map_err(|e| e.to_string())
            },
        )
        .unwrap();
        let back = engine.guest_doors().return_door(guest);
        let whep = WhepClient::start(vp8_only, |offer| {
            back.offer(offer, Duration::from_secs(15))
                .map(|(_, answer)| answer)
                .map_err(|e| e.to_string())
        })
        .unwrap();
        std::thread::sleep(Duration::from_secs(4));
        let received = whep.received();
        // The guest's sound is in the mix (after its fader, sent to the Master by default).
        let heard = engine
            .audio_meters()
            .read(vma_engine::Level::Input(guest))
            .map_or(0.0, |[_, post]| post.rms[0]);
        drop(whep);
        drop(engine);
        drop(io);
        (received, heard)
    }

    /// G7 (ADR 0019 § 4, question C): a guest receives by WHEP the Program at 1280×720, in
    /// H264, and its mix-minus: the 1 kHz beeps of the other input, not its own 440 Hz.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores): two encoders and four WebRTC pipelines in real time"
    )]
    fn a_guest_receives_the_program_and_its_mix_minus() {
        let (received, heard) = guest_return(false);
        let caps = received.caps.clone().unwrap_or_default();
        eprintln!(
            "{} pictures, {caps}, {} samples",
            received.pictures,
            received.sound.len()
        );
        assert!(heard > 0.05, "the guest's tone is in the mix: rms {heard}");
        assert!(received.pictures >= 100, "{} pictures", received.pictures);
        assert!(
            caps.contains("width=(int)1280") && caps.contains("height=(int)720"),
            "{caps}"
        );
        let last = received.sound.len().saturating_sub(96_000);
        let sound = &received.sound[last..];
        assert!(sound.len() >= 48_000, "{} samples", sound.len());
        let (own, show) = (tone_power(sound, 440.0), tone_power(sound, 1_000.0));
        eprintln!("440 Hz {own:.3e}, 1 kHz {show:.3e}");
        assert!(show > 1e-5, "the show's beeps are heard: {show:.3e}");
        assert!(
            own * 100.0 < show,
            "its own voice is not: 440 Hz {own:.3e}, 1 kHz {show:.3e}"
        );
    }

    /// A guest's player without H264 gets the return in VP8.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores): two encoders and four WebRTC pipelines in real time"
    )]
    fn a_guest_without_h264_receives_vp8() {
        let (received, _) = guest_return(true);
        let caps = received.caps.clone().unwrap_or_default();
        assert!(
            received.pictures >= 100,
            "{} pictures, {caps}",
            received.pictures
        );
        assert!(caps.contains("width=(int)1280"), "{caps}");
    }

    fn sync_snapshot_of(
        (sync, dir, _): (crate::SyncSnapshot, PathBuf, PathBuf),
    ) -> crate::SyncSnapshot {
        let _ = std::fs::remove_dir_all(dir);
        sync
    }

    /// C9: an SRT input listening waits for its caller as long as it takes; a wrong passphrase
    /// never gets through; the right one does; the caller stops → signal lost; it calls again
    /// → live again.
    #[test]
    fn srt_input_listens_and_reconnects() {
        if srt_available().is_none() {
            return;
        }
        let master = FrameRate::FPS_50;
        let port = free_udp_port();
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: master,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        send(
            &engine,
            Command::AddInput {
                spec: srt_input(SrtMode::Listener, port, PASSPHRASE),
                name: None,
            },
        );
        // After the test pattern of the engine.
        let status = || state.load().inputs.last().unwrap().status;
        let wait = |what: &str, done: &dyn Fn(vma_engine::InputStatus) -> bool, secs: u64| {
            let end = Instant::now() + Duration::from_secs(secs);
            while !done(status()) {
                assert!(Instant::now() < end, "{what}: {:?}", status());
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let live = |s: vma_engine::InputStatus| matches!(s, vma_engine::InputStatus::Live { .. });
        // Nobody calls for 6 s (more than the start-up limit of the other sources): waiting.
        std::thread::sleep(Duration::from_secs(6));
        assert_eq!(status(), vma_engine::InputStatus::Starting);
        // A caller with the wrong passphrase gets nothing through.
        let intruder =
            srt_sender_started(master, SrtMode::Caller, port, "not the right passphrase");
        std::thread::sleep(Duration::from_secs(3));
        assert!(!live(status()), "{:?}", status());
        drop(intruder);
        // The right one does; it stops: lost; it calls again: live again.
        let sender = srt_sender_started(master, SrtMode::Caller, port, PASSPHRASE);
        wait("live", &live, 40);
        sender.stop();
        wait(
            "lost",
            &|s| matches!(s, vma_engine::InputStatus::SignalLost { .. }),
            10,
        );
        sender.start();
        wait("live again", &live, 40);
        drop(sender);
        drop(io);
    }

    /// An NDI® sender on this machine: a test picture (25p) and a 440 Hz tone, named
    /// `VMA test <pid>`. Stopped (and gone from the network) when dropped.
    struct NdiSender(gstreamer::Element);

    impl NdiSender {
        fn start(name: &str) -> Self {
            Self::with_video(
                name,
                "videotestsrc is-live=true pattern=ball \
                 ! video/x-raw,format=UYVY,width=320,height=180,framerate=25/1",
            )
        }

        /// A sender of the pictures of `video` (gst-launch syntax), with the same tone.
        fn with_video(name: &str, video: &str) -> Self {
            use gstreamer::prelude::*;
            let pipeline = gstreamer::parse::launch(&format!(
                "ndisinkcombiner name=c ! ndisink ndi-name=\"{name}\" \
                 {video} ! c.video \
                 audiotestsrc is-live=true freq=440 volume=0.3 \
                   ! audio/x-raw,rate=48000,channels=2 ! audioconvert ! c.audio"
            ))
            .unwrap();
            pipeline.set_state(gstreamer::State::Playing).unwrap();
            Self(pipeline)
        }
    }

    impl Drop for NdiSender {
        fn drop(&mut self) {
            use gstreamer::prelude::*;
            let _ = self.0.set_state(gstreamer::State::Null);
        }
    }

    /// D3 (needs the NDI® runtime: `VMA_REQUIRE_NDI`): a sender with alpha (BGRA) reaches
    /// the NDI input in BGRA, straight alpha; an opaque sender (UYVY) stays opaque.
    #[test]
    fn an_ndi_source_with_alpha_keeps_it() {
        if !vma_io_ndi::status().is_available() {
            assert!(
                std::env::var_os("VMA_REQUIRE_NDI").is_none(),
                "VMA_REQUIRE_NDI set but {:?}",
                vma_io_ndi::status()
            );
            return;
        }
        let keyed = format!("VMA alpha {}", std::process::id());
        let plain = format!("VMA opaque {}", std::process::id());
        let _keyed = NdiSender::with_video(
            &keyed,
            "videotestsrc is-live=true pattern=red \
             ! video/x-raw,width=320,height=180,framerate=25/1 ! alpha alpha=0.5 \
             ! videoconvert ! video/x-raw,format=BGRA",
        );
        let _plain = NdiSender::start(&plain);
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: FrameRate::FPS_50,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let until = |what: &str, secs: u64, done: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(secs);
            while !done() {
                assert!(Instant::now() < end, "{what}: {:?}", state.load().inputs);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let mut sources = Vec::new();
        for source in [&keyed, &plain] {
            let suffix = format!("({source})");
            until("discovered", 20, &|| {
                io.ndi_sources().iter().any(|n| n.ends_with(&suffix))
            });
            let name = io
                .ndi_sources()
                .into_iter()
                .find(|n| n.ends_with(&suffix))
                .unwrap();
            let spec = vma_engine::InputSpec::Ndi { name };
            send(
                &engine,
                Command::AddInput {
                    spec: spec.clone(),
                    name: None,
                },
            );
            sources.push(spec);
        }
        let format = |spec: &vma_engine::InputSpec| {
            state
                .load()
                .inputs
                .iter()
                .find(|i| i.spec == *spec)
                .and_then(|i| match i.status {
                    vma_engine::InputStatus::Live { source } => source,
                    _ => None,
                })
        };
        until("both live", 20, &|| {
            sources.iter().all(|s| format(s).is_some())
        });
        let keyed = format(&sources[0]).unwrap();
        assert_eq!(keyed.pixel, vma_core::PixelFormat::Bgra, "{keyed:?}");
        assert_eq!(keyed.alpha, vma_core::AlphaMode::Straight, "{keyed:?}");
        let plain = format(&sources[1]).unwrap();
        assert_eq!(plain.alpha, vma_core::AlphaMode::Opaque, "{plain:?}");
        drop(io);
    }

    /// C11 (input side, needs the NDI® runtime: `VMA_REQUIRE_NDI`): a local NDI sender is
    /// discovered; the NDI input made from it is live with pictures and sound; the sender
    /// stops → signal lost; it comes back → live again, by its name.
    #[test]
    fn an_ndi_source_is_found_received_lost_and_found_again() {
        if !vma_io_ndi::status().is_available() {
            assert!(
                std::env::var_os("VMA_REQUIRE_NDI").is_none(),
                "VMA_REQUIRE_NDI set but {:?}",
                vma_io_ndi::status()
            );
            return;
        }
        let source = format!("VMA test {}", std::process::id());
        let sender = NdiSender::start(&source);
        let (mut engine, _device) = spawn_engine_with(EngineConfig {
            rate: FrameRate::FPS_50,
            stream_clock: Some(crate::stream_clock()),
            ..EngineConfig::default()
        });
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let until = |what: &str, secs: u64, done: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(secs);
            while !done() {
                assert!(Instant::now() < end, "{what}: {:?}", state.load().inputs);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let suffix = format!("({source})");
        until("discovered", 20, &|| {
            io.ndi_sources().iter().any(|n| n.ends_with(&suffix))
        });
        let name = io
            .ndi_sources()
            .into_iter()
            .find(|n| n.ends_with(&suffix))
            .unwrap();
        let spec = vma_engine::InputSpec::Ndi { name };
        send(
            &engine,
            Command::AddInput {
                spec: spec.clone(),
                name: None,
            },
        );
        let input = || state.load().inputs.iter().find(|i| i.spec == spec).cloned();
        let live =
            || input().is_some_and(|i| matches!(i.status, vma_engine::InputStatus::Live { .. }));
        until("live", 20, &live);
        let id = input().unwrap().id;
        assert_eq!(input().unwrap().name, source, "named after its source");
        // Pictures at the rate of the sender, and its sound.
        let stats = || {
            engine
                .input_stats()
                .load()
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, s)| s.snapshot())
                .unwrap()
        };
        let before = stats().received;
        std::thread::sleep(Duration::from_secs(2));
        let received = stats().received - before;
        assert!(
            (45..=55).contains(&received),
            "{received} pictures in 2 s at 25p"
        );
        let meters = engine.audio_meters();
        until("sound", 5, &|| {
            meters
                .read(vma_engine::Level::Input(id))
                .is_some_and(|[_, post]| post.peak[0] > 0.1)
        });

        drop(sender);
        until("lost", 20, &|| {
            input().is_some_and(|i| matches!(i.status, vma_engine::InputStatus::SignalLost { .. }))
        });
        let _back = NdiSender::start(&source);
        until("live again", 40, &live);
        drop(io);
    }

    /// An engine in sync-test mode at `rate` whose NDI® output announces `name`, started.
    struct NdiOutputSender {
        // Kept running, dropped before the engine.
        _io: IoRuntime,
        _engine: RenderEngine,
        _device: wgpu::Device,
    }

    impl NdiOutputSender {
        fn start(rate: FrameRate, name: &str) -> Self {
            let (mut engine, device) = spawn_engine_with(EngineConfig {
                rate,
                sync_test: true,
                ..EngineConfig::default()
            });
            let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
            send(
                &engine,
                Command::AddOutput {
                    spec: OutputSpec::Ndi(vma_engine::NdiSpec { name: name.into() }),
                    name: None,
                },
            );
            let state = engine.state();
            let end = Instant::now() + Duration::from_secs(5);
            let output = loop {
                let ndi = state
                    .load()
                    .outputs
                    .iter()
                    .find(|o| o.spec.is_ndi())
                    .map(|o| o.id);
                match ndi {
                    Some(id) => break id,
                    None if Instant::now() > end => panic!("NDI output not added"),
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            send(&engine, Command::StartOutput { output });
            wait_status(&state, output, |s| {
                matches!(s, OutputStatus::Running { .. })
            });
            Self {
                _io: io,
                _engine: engine,
                _device: device,
            }
        }
    }

    /// The full NDI® name (`MACHINE (name)`) of a source seen on the network.
    fn find_ndi_source(name: &str) -> String {
        let list = crate::ndi::NdiSourceList::default();
        let monitor = crate::ndi::NdiMonitor::start(list.clone()).unwrap();
        let suffix = format!("({name})");
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            monitor.refresh();
            if let Some(found) = list.names().into_iter().find(|n| n.ends_with(&suffix)) {
                return found;
            }
            assert!(Instant::now() < end, "{name} not seen: {:?}", list.names());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// C11 (needs the NDI® runtime): the NDI output of an engine (sync test, 25p) reaches the
    /// NDI input of another one (50p): its pictures and sound in sync, to a frame, in the
    /// recording of the receiver.
    #[test]
    fn our_ndi_output_reaches_an_ndi_input_in_sync() {
        if !vma_io_ndi::status().is_available() {
            assert!(std::env::var_os("VMA_REQUIRE_NDI").is_none());
            return;
        }
        let master = FrameRate::FPS_50;
        let name = format!("VMA C11 {}", std::process::id());
        let sender = NdiOutputSender::start(FrameRate::FPS_25, &name);
        let source = find_ndi_source(&name);
        let sync = sync_source_recording(
            "c11",
            master,
            vma_engine::InputSpec::Ndi { name: source },
            20,
        );
        eprintln!("{sync:?}");
        drop(sender);
        assert!(sync.flashes >= 18, "{sync:?}");
        assert_eq!(sync.video_gaps, 0, "{sync:?}");
        assert!(
            sync.worst_ns().unwrap() < video_pts_ns(master, 1) as i64,
            "{sync:?}"
        );
    }

    /// C3 (real time): sources at +100 and −100 ppm for 60 s: the sound stays on its pictures
    /// to a frame, without a gap.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "Windows CI (WARP, 2 cores) repeats every other tick with an input feed: gaps in the recording"
    )]
    fn drifting_sources_stay_in_sync_for_a_minute() {
        let master = FrameRate::FPS_50;
        for (name, ppm) in [("c3-plus", 100), ("c3-minus", -100)] {
            let sync =
                sync_source_recording(name, master, sync_source(FrameRate::FPS_50, ppm, 0), 60);
            let (first, last) = (
                sync.offsets_ns[0],
                sync.offsets_ns[sync.offsets_ns.len() - 1],
            );
            eprintln!(
                "{ppm} ppm: {} pairs, worst {:.2} ms, first {:.2} ms, last {:.2} ms",
                sync.offsets_ns.len(),
                sync.worst_ns().unwrap() as f64 / 1e6,
                first as f64 / 1e6,
                last as f64 / 1e6
            );
            assert!(sync.flashes >= 55, "{sync:?}");
            assert!(
                sync.worst_ns().unwrap() < video_pts_ns(master, 1) as i64,
                "{sync:?}"
            );
            assert_eq!(sync.video_gaps, 0, "{sync:?}");
        }
    }

    #[test]
    fn refused_starts_fail_the_output_only() {
        let mut engine = spawn_engine(FrameRate::FPS_25, false);
        let _io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        record_into(
            &engine,
            Some(std::env::temp_dir().join("vma-no-such-folder/x")),
            Container::Mkv,
        );
        send(&engine, Command::StartRecording);
        let status = wait_status(&state, REC, |s| matches!(s, OutputStatus::Failed { .. }));
        assert!(
            format!("{status:?}").contains("does not exist"),
            "{status:?}"
        );

        // The Program keeps running.
        let before = engine.feedback().last_frame();
        std::thread::sleep(Duration::from_millis(100));
        assert!(engine.feedback().last_frame() > before);
    }

    #[test]
    fn file_names_carry_the_date_and_never_overwrite() {
        let dir = folder("names");
        let first = record_path(&dir, "2026-10-31 18-04-05", "mkv").unwrap();
        assert_eq!(first, dir.join("VMA 2026-10-31 18-04-05.mkv"));
        std::fs::write(&first, b"").unwrap();
        let second = record_path(&dir, "2026-10-31 18-04-05", "mkv").unwrap();
        assert_eq!(second, dir.join("VMA 2026-10-31 18-04-05 (2).mkv"));
        assert!(
            local_stamp().len() == "2026-10-31 18-04-05".len(),
            "{}",
            local_stamp()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    // Streaming (Phase 2 step 6).

    /// A local MediaMTX (RTMP only) on its own port, killed on drop.
    struct Server {
        binary: PathBuf,
        config: PathBuf,
        port: u16,
        child: Option<std::process::Child>,
    }

    impl Server {
        /// `None` (test skipped) without `VMA_MEDIAMTX`; the CI sets it, with
        /// `VMA_REQUIRE_MEDIAMTX` so that a missing server fails instead.
        fn start() -> Option<Self> {
            let Some(binary) = std::env::var_os("VMA_MEDIAMTX").map(PathBuf::from) else {
                assert!(
                    std::env::var_os("VMA_REQUIRE_MEDIAMTX").is_none(),
                    "VMA_MEDIAMTX not set"
                );
                eprintln!("skipped: no MediaMTX (set VMA_MEDIAMTX to its binary)");
                return None;
            };
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .unwrap()
                .port();
            let config = std::env::temp_dir()
                .join(format!("vma-mediamtx-{}-{port}.yml", std::process::id()));
            std::fs::write(
                &config,
                format!(
                    "logLevel: warn\nrtsp: false\nhls: false\nwebrtc: false\nsrt: false\n\
                     moq: false\nrtmp: true\nrtmpAddress: 127.0.0.1:{port}\npaths:\n  all_others:\n"
                ),
            )
            .unwrap();
            let mut server = Self {
                binary,
                config,
                port,
                child: None,
            };
            server.run();
            Some(server)
        }

        fn run(&mut self) {
            let child = std::process::Command::new(&self.binary)
                .arg(&self.config)
                // Whatever it writes (certificates…) goes to the temporary folder.
                .current_dir(std::env::temp_dir())
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("MediaMTX starts");
            self.child = Some(child);
            let end = Instant::now() + Duration::from_secs(10);
            while std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err() {
                assert!(Instant::now() < end, "MediaMTX does not listen");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// The server goes away (connections reset), as a crashed or unreachable one.
        fn kill(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }

        fn url(&self) -> String {
            format!("rtmp://127.0.0.1:{}/live", self.port)
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.kill();
            let _ = std::fs::remove_file(&self.config);
        }
    }

    /// Video buffers received from `location` over `window`, once the server has the stream
    /// (it announces it after probing the tracks, ≈ 2 s).
    fn received(location: &str, window: Duration) -> u64 {
        use gstreamer as gst;
        use gstreamer::prelude::*;
        use std::sync::atomic::{AtomicU64, Ordering};
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let description = format!(
                "rtmp2src location={location} ! flvdemux name=d \
                 d.video ! queue ! appsink name=v sync=false emit-signals=false \
                 d.audio ! queue ! fakesink sync=false"
            );
            let pipeline = gst::parse::launch(&description)
                .unwrap()
                .downcast::<gst::Pipeline>()
                .unwrap();
            let count = Arc::new(AtomicU64::new(0));
            let sink = pipeline
                .by_name("v")
                .unwrap()
                .downcast::<gstreamer_app::AppSink>()
                .unwrap();
            let counter = Arc::clone(&count);
            sink.set_callbacks(
                gstreamer_app::AppSinkCallbacks::builder()
                    .new_sample(move |s| {
                        let _ = s.pull_sample();
                        counter.fetch_add(1, Ordering::Relaxed);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
            pipeline.set_state(gstreamer::State::Playing).unwrap();
            std::thread::sleep(window);
            let _ = pipeline.set_state(gst::State::Null);
            let n = count.load(Ordering::Relaxed);
            if n > 0 || Instant::now() > end {
                return n;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn rtmp(url: &str, key: &str) -> Command {
        Command::AddOutput {
            spec: OutputSpec::Rtmp(RtmpSpec {
                url: url.into(),
                key: Secret::new(key),
                video_kbps: None,
            }),
            name: None,
        }
    }

    #[test]
    fn three_destinations_stream_at_once() {
        // B7: 3 destinations, started together, each received under its key.
        let Some(server) = Server::start() else {
            return;
        };
        crate::pipeline::tests::init();
        let mut engine = spawn_engine(FrameRate::FPS_50, false);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        for key in ["s1", "s2", "s3"] {
            send(&engine, rtmp(&server.url(), key));
        }
        send(&engine, Command::StartStreaming { slot: None });
        let streams = [OutputId(2), OutputId(3), OutputId(4)];
        for id in streams {
            let status = wait_status(&state, id, |s| {
                matches!(
                    s,
                    OutputStatus::Running { .. } | OutputStatus::Failed { .. }
                )
            });
            assert!(matches!(status, OutputStatus::Running { .. }), "{status:?}");
        }
        // A while without readers, then each destination read back.
        std::thread::sleep(Duration::from_secs(2));
        for key in ["s1", "s2", "s3"] {
            let n = received(&format!("{}/{key}", server.url()), Duration::from_secs(2));
            eprintln!("{key}: {n} pictures in 2 s");
            assert!(n >= 25, "{key}: {n} pictures in 2 s");
        }
        for id in streams {
            let activity = io.output_activity(id).unwrap();
            assert!(activity.bytes.unwrap_or(0) > 0, "{activity:?}");
            assert_eq!(engine.outputs().counters(id).unwrap().dropped, 0);
        }
        send(&engine, Command::StopStreaming { slot: None });
        for id in streams {
            wait_status(&state, id, |s| *s == OutputStatus::Idle);
        }
    }

    /// B1 tooling, live: a `--sync-test` stream read back from the server by the sync
    /// analyser, as the 1 h soak does: a flash a second, each with its beep, within the
    /// millisecond of FLV; no interruption.
    #[test]
    fn sync_analyser_reads_a_live_stream_back() {
        let Some(server) = Server::start() else {
            return;
        };
        crate::pipeline::tests::init();
        let rate = FrameRate::FPS_50;
        let mut engine = spawn_engine(rate, true);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        send(&engine, rtmp(&server.url(), "sync"));
        send(&engine, Command::StartStreaming { slot: None });
        wait_status(&state, OutputId(2), |s| {
            matches!(s, OutputStatus::Running { .. })
        });
        let analyser = crate::SyncAnalyser::start(&format!("{}/sync", server.url()), rate).unwrap();
        // The server announces the stream once it has probed it (≈ 2 s), then 5 flashes.
        let end = Instant::now() + Duration::from_secs(20);
        while analyser.snapshot().offsets_ns.len() < 5 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        let sync = analyser.stop();
        drop(engine);
        drop(io);
        eprintln!("{sync:?}");
        assert!(sync.offsets_ns.len() >= 5, "{sync:?}");
        assert!(sync.worst_ns().unwrap() <= 2 * MS as i64, "{sync:?}");
        assert_eq!(sync.unpaired_beeps, 0, "{sync:?}");
        assert!(sync.unpaired_flashes <= 1, "{sync:?}");
        assert_eq!((sync.interruptions, sync.video_gaps), (0, 0), "{sync:?}");
    }

    #[test]
    fn lost_server_reconnects_while_the_recording_runs() {
        // B7: server cut → reconnection after 1 s (then 2, 5, 10 s); the recording beside it
        // goes on without a gap.
        let Some(mut server) = Server::start() else {
            return;
        };
        crate::pipeline::tests::init();
        let rate = FrameRate::FPS_50;
        let mut engine = spawn_engine(rate, false);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        let dir = folder("beside-stream");
        record_into(&engine, Some(dir.clone()), Container::Mkv);
        send(&engine, rtmp(&server.url(), "cut"));
        let stream = OutputId(2);
        send(&engine, Command::StartRecording);
        send(&engine, Command::StartStreaming { slot: None });
        let target = match wait_status(&state, REC, |s| matches!(s, OutputStatus::Running { .. })) {
            OutputStatus::Running { target, .. } => PathBuf::from(target.unwrap()),
            _ => unreachable!(),
        };
        wait_status(&state, stream, |s| {
            matches!(s, OutputStatus::Running { .. })
        });
        std::thread::sleep(Duration::from_millis(500));

        server.kill();
        let lost_at = Instant::now();
        let status = wait_status(&state, stream, |s| {
            matches!(s, OutputStatus::Reconnecting { .. })
        });
        eprintln!("lost after {:?}: {status:?}", lost_at.elapsed());
        assert!(matches!(
            status,
            OutputStatus::Reconnecting { attempt: 1, .. }
        ));
        server.run();
        wait_status(&state, stream, |s| {
            matches!(s, OutputStatus::Running { .. })
        });
        let back = lost_at.elapsed();
        eprintln!("running again after {back:?}");
        assert!(back < Duration::from_secs(9), "{back:?}");
        assert!(io.output_activity(stream).unwrap().reconnections >= 1);
        let n = received(&format!("{}/cut", server.url()), Duration::from_secs(2));
        assert!(n >= 25, "{n} pictures after the reconnection");

        let recording = engine.outputs().counters(REC).unwrap();
        assert_eq!(
            recording.dropped, 0,
            "the recording lost nothing: {recording:?}"
        );
        send(&engine, Command::StopRecording);
        send(&engine, Command::StopStreaming { slot: None });
        wait_status(&state, REC, |s| *s == OutputStatus::Idle);
        drop(engine);
        drop(io);
        let (back, error) = read_back(&target);
        assert_eq!(error, None);
        let period = vma_engine::video_pts_ns(rate, 1);
        let gaps = back
            .video
            .windows(2)
            .filter(|w| w[1].0.saturating_sub(w[0].0) > period + 1_000_000)
            .count();
        assert_eq!(
            gaps,
            0,
            "the recording has no gap ({} pictures)",
            back.video.len()
        );
        assert!(back.video.len() as u64 >= recording.delivered);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[derive(Clone, Default)]
    struct Logs(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Logs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn unreachable_server_is_retried_and_the_key_never_shows() {
        // B13 for streams: GStreamer quotes the location (with the key) in its errors.
        const KEY: &str = "live_5c0ffee9d2a1";
        let logs = Logs::default();
        let writer = logs.clone();
        // Global: `vma-io` logs from its own thread. One process per test with nextest; under
        // `cargo test` another test may have set it first (the logs are then not checked).
        let captured = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(move || writer.clone())
                .finish(),
        )
        .is_ok();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap()
            .port();
        let mut engine = spawn_engine(FrameRate::FPS_25, false);
        let _io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        send(&engine, rtmp(&format!("rtmp://127.0.0.1:{port}/live"), KEY));
        send(&engine, Command::StartStreaming { slot: None });
        let stream = OutputId(2);
        let first = wait_status(&state, stream, |s| {
            matches!(
                s,
                OutputStatus::Reconnecting { .. } | OutputStatus::Failed { .. }
            )
        });
        let OutputStatus::Reconnecting { attempt: 1, reason } = &first else {
            panic!("{first:?}");
        };
        eprintln!("{reason}");
        // Retried after 1 s, still unreachable: attempt 2.
        let second = wait_status(&state, stream, |s| {
            matches!(s, OutputStatus::Reconnecting { attempt: 2, .. })
        });
        let journal = serde_json::to_string(&*state.load()).unwrap();
        send(&engine, Command::StopStreaming { slot: None });
        wait_status(&state, stream, |s| *s == OutputStatus::Idle);
        drop(engine);
        for text in [format!("{first:?} {second:?}"), journal] {
            assert!(!text.contains(KEY), "{text}");
        }
        if captured {
            let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
            assert!(logs.contains("stream lost"), "{logs}");
            assert!(!logs.contains(KEY), "{logs}");
        }
    }

    // SRT (Phase 2 step 7).

    /// `srtsink` and `srtsrc` are there; `None` (test skipped) otherwise, except where
    /// `VMA_REQUIRE_SRT` says they must be (CI).
    fn srt_available() -> Option<()> {
        crate::pipeline::tests::init();
        let present = ["srtsink", "srtsrc", "mpegtsmux", "tsdemux"]
            .iter()
            .all(|e| gstreamer::ElementFactory::find(e).is_some());
        if !present {
            assert!(
                std::env::var_os("VMA_REQUIRE_SRT").is_none(),
                "srtsink / srtsrc missing"
            );
            eprintln!("skipped: no SRT elements (gst-plugins-bad)");
            return None;
        }
        Some(())
    }

    fn free_udp_port() -> u16 {
        std::net::UdpSocket::bind("127.0.0.1:0")
            .and_then(|s| s.local_addr())
            .unwrap()
            .port()
    }

    /// A local SRT receiver counting the H.264 pictures it gets.
    struct Receiver {
        pipeline: gstreamer::Pipeline,
        count: Arc<std::sync::atomic::AtomicU64>,
    }

    impl Receiver {
        fn start(uri: &str, passphrase: &str) -> Self {
            use gstreamer as gst;
            use gstreamer::prelude::*;
            let pipeline = gstreamer::parse::launch(&format!(
                "srtsrc name=src uri={uri} ! tsdemux ! video/x-h264 ! queue ! \
                 appsink name=v sync=false"
            ))
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
            if !passphrase.is_empty() {
                pipeline
                    .by_name("src")
                    .unwrap()
                    .set_property("passphrase", passphrase);
            }
            let count = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let counter = Arc::clone(&count);
            pipeline
                .by_name("v")
                .unwrap()
                .downcast::<gstreamer_app::AppSink>()
                .unwrap()
                .set_callbacks(
                    gstreamer_app::AppSinkCallbacks::builder()
                        .new_sample(move |s| {
                            let _ = s.pull_sample();
                            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            Ok(gst::FlowSuccess::Ok)
                        })
                        .build(),
                );
            let _ = pipeline.set_state(gst::State::Playing);
            Self { pipeline, count }
        }

        fn count(&self) -> u64 {
            self.count.load(std::sync::atomic::Ordering::Relaxed)
        }

        /// Pictures received over the next `window`.
        fn received(&self, window: Duration) -> u64 {
            let before = self.count();
            std::thread::sleep(window);
            self.count() - before
        }
    }

    impl Drop for Receiver {
        fn drop(&mut self) {
            use gstreamer::prelude::*;
            let _ = self.pipeline.set_state(gstreamer::State::Null);
        }
    }

    fn srt(mode: SrtMode, port: u16, passphrase: &str) -> Command {
        Command::AddOutput {
            spec: OutputSpec::Srt(SrtSpec {
                mode,
                host: "127.0.0.1".into(),
                port,
                latency_ms: 120,
                passphrase: Secret::new(passphrase),
                video_kbps: None,
            }),
            name: None,
        }
    }

    const PASSPHRASE: &str = "correct horse battery";

    #[test]
    fn srt_caller_reaches_its_receiver_and_reconnects() {
        // B8: caller with a passphrase, received and parsed by a local `srtsrc`; the receiver
        // goes away → reconnecting; it comes back → running and received again.
        if srt_available().is_none() {
            return;
        }
        let port = free_udp_port();
        let listen = format!("srt://127.0.0.1:{port}?mode=listener&latency=120");
        let receiver = Receiver::start(&listen, PASSPHRASE);
        let mut engine = spawn_engine(FrameRate::FPS_50, false);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        send(&engine, srt(SrtMode::Caller, port, PASSPHRASE));
        let out = OutputId(2);
        send(&engine, Command::StartOutput { output: out });
        let status = wait_status(&state, out, |s| {
            matches!(
                s,
                OutputStatus::Running { .. } | OutputStatus::Failed { .. }
            )
        });
        assert!(matches!(status, OutputStatus::Running { .. }), "{status:?}");
        let n = receiver.received(Duration::from_secs(2));
        eprintln!("caller: {n} pictures in 2 s");
        assert!(n >= 25, "{n} pictures in 2 s");
        assert_eq!(engine.outputs().counters(out).unwrap().dropped, 0);

        drop(receiver);
        let lost = Instant::now();
        let status = wait_status(&state, out, |s| {
            matches!(s, OutputStatus::Reconnecting { .. })
        });
        eprintln!("lost after {:?}: {status:?}", lost.elapsed());
        let receiver = Receiver::start(&listen, PASSPHRASE);
        wait_status(&state, out, |s| matches!(s, OutputStatus::Running { .. }));
        eprintln!("running again after {:?}", lost.elapsed());
        let n = receiver.received(Duration::from_secs(2));
        assert!(n >= 25, "{n} pictures after the reconnection");
        assert!(io.output_activity(out).unwrap().reconnections >= 1);
        send(&engine, Command::StopOutput { output: out });
        wait_status(&state, out, |s| *s == OutputStatus::Idle);
    }

    #[test]
    fn srt_wrong_passphrase_is_refused_and_never_shown() {
        if srt_available().is_none() {
            return;
        }
        const WRONG: &str = "not the right one";
        let port = free_udp_port();
        let receiver = Receiver::start(
            &format!("srt://127.0.0.1:{port}?mode=listener&latency=120"),
            PASSPHRASE,
        );
        let mut engine = spawn_engine(FrameRate::FPS_25, false);
        let _io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        send(&engine, srt(SrtMode::Caller, port, WRONG));
        let out = OutputId(2);
        send(&engine, Command::StartOutput { output: out });
        let status = wait_status(&state, out, |s| {
            matches!(
                s,
                OutputStatus::Reconnecting { .. }
                    | OutputStatus::Failed { .. }
                    | OutputStatus::Running { .. }
            )
        });
        eprintln!("{status:?}");
        assert!(
            matches!(status, OutputStatus::Reconnecting { .. }),
            "{status:?}"
        );
        let text = format!(
            "{status:?} {}",
            serde_json::to_string(&*state.load()).unwrap()
        );
        assert!(
            !text.contains(WRONG) && !text.contains(PASSPHRASE),
            "{text}"
        );
        assert_eq!(receiver.count(), 0, "nothing decrypted");
    }

    #[test]
    fn srt_listener_waits_for_its_receivers() {
        // B8: VMA listens; on air at once, nothing lost while nobody calls; a caller then
        // receives the stream.
        if srt_available().is_none() {
            return;
        }
        let port = free_udp_port();
        let mut engine = spawn_engine(FrameRate::FPS_50, false);
        let io = IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
        let state = engine.state();
        send(&engine, srt(SrtMode::Listener, port, ""));
        let out = OutputId(2);
        send(&engine, Command::StartOutput { output: out });
        let status = wait_status(&state, out, |s| {
            matches!(
                s,
                OutputStatus::Running { .. } | OutputStatus::Failed { .. }
            )
        });
        let OutputStatus::Running { target, .. } = &status else {
            panic!("{status:?}");
        };
        assert_eq!(
            target.as_deref(),
            Some(format!("srt://127.0.0.1:{port} (listening)").as_str())
        );
        std::thread::sleep(Duration::from_secs(1));
        let alone = engine.outputs().counters(out).unwrap();
        assert!(alone.delivered >= 40 && alone.dropped == 0, "{alone:?}");

        let receiver = Receiver::start(
            &format!("srt://127.0.0.1:{port}?mode=caller&latency=120"),
            "",
        );
        let n = receiver.received(Duration::from_secs(3));
        eprintln!("listener: {n} pictures in 3 s");
        assert!(n >= 25, "{n} pictures in 3 s");
        assert!(io.output_activity(out).unwrap().bytes.unwrap_or(0) > 0);
        assert_eq!(engine.outputs().counters(out).unwrap().dropped, 0);
        drop(receiver);
        // Its receiver gone, a listener stays on air.
        std::thread::sleep(Duration::from_millis(500));
        assert!(matches!(
            state.load().output(out).unwrap().status,
            OutputStatus::Running { .. }
        ));
    }
}
