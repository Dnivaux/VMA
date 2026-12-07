use crate::audio::{
    self, AudioMeters, AudioStats, AudioThread, AudioTick, Level, OnAir, TickSender,
};
use crate::audio_plan::audio_plan_channel;
use crate::command::MixDomain;
use crate::control::{
    self, CommandSender, ControlInputs, ControlStats, Controller, InputStatsReader, IoEventSender,
    IoRequests, StateReader, command_channel, io_channels,
};
use crate::feed::{ATTACH_CAPACITY, FeedRegistry};
use crate::gpu_time::GpuTimer;
use crate::journal::{self, Journal, JournalStats};
use crate::multiview::{MultiviewShared, MultiviewWriter};
use crate::output_spec::{MAX_FULLSCREENS, ViewSource};
use crate::outputs::{self, ActiveOutputs, Delivery, OutputHub, OutputSettings, SyncTest};
use crate::plan::plan_channel;
use crate::readback::{RING, Ring, RingWriter};
use crate::sequence::{STINGER_CAPACITY, StingerTable};
use crate::sequencer::{Composition, OverlayShown, RenderFeedback, Sequencer};
use crate::sources::{RenderSource, SOURCE_CAPACITY, SourceTable};
use crate::state::{Format, State};
use crate::stats::{RenderStats, TickTimes};
use crate::timeline::Timelines;
use crate::triple::{Consumer, Producer, TripleIndices, triple};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use vma_clock::priority::{self, ThreadRole};
use vma_clock::{ClockStats, FrameClock, StreamClock, SystemTime, TickGrid};
use vma_compositor::multiview::{
    CellPicture, CellTally, MAX_CELLS, MultiviewCell, MultiviewPainter, MultiviewScene,
};
use vma_compositor::thumbnails::{self, ATLAS_CELLS, ThumbnailPainter};
use vma_compositor::{
    FramePipelines, Key, Keys, Mix, MixSpace, Mixer, OutputLook, OutputStage, RenderTarget, Source,
};
use vma_core::{FrameRate, InputId, Resolution};

/// Maximum number of Program frames queued on the GPU. Beyond that the tick is skipped
/// (previous frame repeated, `gpu_dropped` incremented) instead of blocking the clock.
const MAX_GPU_IN_FLIGHT: u64 = 2;

/// Errors of the engine crate.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("could not spawn an engine thread: {0}")]
    Spawn(#[from] std::io::Error),
}

/// Engine settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineConfig {
    pub rate: FrameRate,
    pub resolution: Resolution,
    /// Busy-wait margin of the master clock before each deadline (see `vma_clock::SystemTime`).
    pub spin_margin: Duration,
    /// Sync test on the outputs (`--sync-test`, ADR 0006 § 5): a white frame and a beep every
    /// second.
    pub sync_test: bool,
    /// After a GPU loss, how long the outputs get black before they are finalised (ADR 0006
    /// § 7; `--gpu-loss-grace`).
    pub device_lost_grace: Duration,
    /// Converts the ticks into the stream time of the pictures and sound of the inputs
    /// (ADR 0007 § 1): from `vma_io_gst::stream_clock()` in the application. `None`: stream
    /// time counted from the start of the engine (tests without GStreamer).
    pub stream_clock: Option<StreamClock>,
}

impl EngineConfig {
    pub const DEFAULT_DEVICE_LOST_GRACE: Duration = Duration::from_secs(10);
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            rate: FrameRate::DEFAULT,
            resolution: Resolution::HD_1080,
            spin_margin: SystemTime::DEFAULT_SPIN_MARGIN,
            sync_test: false,
            device_lost_grace: Self::DEFAULT_DEVICE_LOST_GRACE,
            stream_clock: None,
        }
    }
}

/// Frames of one output (Program, Preview, thumbnail atlas) shared between the render
/// thread (producer) and one reader.
#[derive(Debug)]
struct OutputFrames {
    targets: [RenderTarget; 3],
    /// Frame index rendered in each slot.
    frame_index: [AtomicU64; 3],
    /// Thumbnail atlas only: input shown in each cell of each slot (`id + 1`, 0 = none).
    cells: [[AtomicU32; ATLAS_CELLS]; 3],
    indices: TripleIndices,
}

impl OutputFrames {
    fn new(targets: [RenderTarget; 3], indices: TripleIndices) -> Self {
        Self {
            targets,
            frame_index: Default::default(),
            cells: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
            indices,
        }
    }
}

/// Producer side of an output.
struct Output {
    frames: Arc<OutputFrames>,
    producer: Producer,
}

fn output(targets: [RenderTarget; 3]) -> (Output, FrameReader) {
    let (indices, producer, consumer) = triple();
    let frames = Arc::new(OutputFrames::new(targets, indices));
    (
        Output {
            frames: Arc::clone(&frames),
            producer,
        },
        FrameReader { frames, consumer },
    )
}

/// The engine's outputs for the UI. Each reader is the single consumer of its frames.
#[derive(Debug)]
pub struct Readers {
    pub program: FrameReader,
    pub preview: FrameReader,
    /// Thumbnail atlas, refreshed every other tick (see `vma_compositor::thumbnails`).
    pub thumbnails: FrameReader,
    /// What each full-screen output shows (Program after FTB, Preview or MultiView), in the
    /// order of the full-screen outputs: published only while it is on.
    pub fullscreens: [FrameReader; MAX_FULLSCREENS],
}

/// Handle on the running engine: the `vma-render` and `vma-control` threads (and
/// `vma-journal` if enabled). Dropping it stops and joins them.
#[derive(Debug)]
pub struct RenderEngine {
    config: EngineConfig,
    stop: Arc<AtomicBool>,
    /// Render first, then audio and output (they end when render drops their senders), then
    /// control, then journal (it ends when control drops its sender).
    threads: Vec<JoinHandle<()>>,
    clock_stats: Arc<ClockStats>,
    render_stats: Arc<RenderStats>,
    control_stats: Arc<ControlStats>,
    journal_stats: Arc<JournalStats>,
    feedback: Arc<RenderFeedback>,
    commands: CommandSender,
    state: StateReader,
    feeds: FeedRegistry,
    audio_meters: AudioMeters,
    audio_stats: Arc<AudioStats>,
    input_stats: InputStatsReader,
    title_reports: crate::titles::TitleReports,
    timelines: Timelines,
    outputs: OutputHub,
    ticks: TickGrid,
    guests: crate::GuestDoors,
    io_port: Option<IoPort>,
    /// The automates' pictures (ADR 0020 § 5).
    plugin_frames: crate::plugin_frames::PluginFrames,
}

/// An encoding this long is logged with its phases (a quarter of a 50p tick).
const SLOW_ENCODE: Duration = Duration::from_millis(5);

/// Capacity of [`IoPort::html_ticks`].
const HTML_TICKS: usize = 4;

/// What `vma-io` needs from the engine: the requests of `vma-control` (open, close, play…),
/// a way to report events, and the feed registry. Taken once ([`RenderEngine::take_io_port`]).
#[derive(Debug)]
pub struct IoPort {
    pub requests: IoRequests,
    pub events: IoEventSender,
    pub feeds: FeedRegistry,
    /// Where `vma-io` publishes the position of the video files.
    pub timelines: Timelines,
    /// Master format: capture devices are opened in the mode closest to it.
    pub format: Format,
    /// Where `vma-io` attaches the outputs it starts.
    pub outputs: OutputHub,
    /// What the headphones hear (taken by the player of `vma-io`).
    pub headphones: Option<vma_audio::RingReader>,
    /// The Master dated by the moment of the pictures on air (taken by `vma-io`, which writes
    /// it into the replay session: « Master de l'instant », ADR 0016).
    pub moment: Option<vma_audio::RingReader>,
    /// The master ticks in stream time: a network input releases each picture just before
    /// the tick it is due on.
    pub ticks: TickGrid,
    /// Index of every master tick, as it starts (Phase 4 step 6): the HTML inputs paint one
    /// picture per tick (ADR 0009 § 4). Bounded; a tick that finds it full is dropped and
    /// counted ([`RenderStatsSnapshot::html_ticks_dropped`](crate::RenderStatsSnapshot)).
    pub html_ticks: crossbeam_channel::Receiver<u64>,
    /// The doors of the guest inputs (ADR 0019): `vma-io` takes the offers the signalling
    /// leaves there ([`RenderEngine::guest_doors`]).
    pub guests: crate::GuestDoors,
}

/// The single consumer of one output's frames (typically the UI).
#[derive(Debug)]
pub struct FrameReader {
    frames: Arc<OutputFrames>,
    consumer: Consumer,
}

impl RenderEngine {
    /// Starts the engine on an existing device (shared with the UI, or headless): the
    /// render thread, the control thread that owns the state, and the journal writer.
    ///
    /// Takes ownership of the device's uncaptured-error handler and device-lost callback:
    /// GPU errors are logged and counted (never a panic), and a lost device stops rendering
    /// without stopping the clock (see [`RenderStatsSnapshot::device_lost`]).
    ///
    /// [`RenderStatsSnapshot::device_lost`]: crate::RenderStatsSnapshot::device_lost
    pub fn spawn(
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: EngineConfig,
        journal: Journal,
    ) -> Result<(Self, Readers), EngineError> {
        let targets = |name: &str| {
            [0, 1, 2]
                .map(|i| RenderTarget::new(&device, config.resolution, &format!("{name}[{i}]")))
        };
        let (program, program_reader) = output(targets("program"));
        let (preview, preview_reader) = output(targets("preview"));
        let (thumbs, thumbs_reader) =
            output([0, 1, 2].map(|i| thumbnails::new_atlas(&device, &format!("thumbnails[{i}]"))));
        let [
            (fullscreen0, fullscreen0_reader),
            (fullscreen1, fullscreen1_reader),
        ] = [
            output(targets("fullscreen0")),
            output(targets("fullscreen1")),
        ];
        // Reads the Preview, Program and atlas of every slot (ADR 0014).
        let multiview_painter = MultiviewPainter::new(
            &device,
            config.resolution,
            preview.frames.targets.each_ref(),
            program.frames.targets.each_ref(),
            thumbs.frames.targets.each_ref(),
        );
        let multiview = crate::multiview::shared();
        let mixers = [
            // Program with the overlay channels keyed over it; Preview without (Q5).
            Mixer::with_keys(&device, config.resolution),
            Mixer::new(&device, config.resolution),
        ];
        let painter = ThumbnailPainter::new(&device);
        let plugin_frames = crate::plugin_frames::PluginFrames::new(device.clone());
        let plugin = crate::plugin_frames::PluginFramesWriter::new(
            &plugin_frames,
            &device,
            program.frames.targets.each_ref(),
            config.rate,
        );
        let stage = OutputStage::new(&device, mixers[0].program());
        let ring = Ring::new(&device, config.resolution);
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(RING);
        // First: if it cannot start, nothing else is running yet. It ends by itself when the
        // render thread drops its tick sender, on any later error too.
        let (audio_plan_writer, audio_plan) = audio_plan_channel();
        let AudioThread {
            ticks: audio_ticks,
            rings,
            stinger_sounds,
            buses,
            headphones,
            moment,
            meters: audio_meters,
            stats: audio_stats,
            thread: audio_thread,
        } = audio::spawn(config.rate, audio_plan)?;
        // It ends by itself when `ready_tx` is dropped, on any later error too.
        let (outputs, active_outputs, output_thread) = outputs::spawn(
            OutputSettings {
                rate: config.rate,
                resolution: config.resolution,
                sync: config.sync_test.then(|| SyncTest::for_rate(config.rate)),
            },
            Arc::clone(&ring),
            ready_rx,
            Some(buses),
        )?;
        let stream_clock = config
            .stream_clock
            .unwrap_or_else(|| StreamClock::new(Instant::now(), 0));
        // The clock `vma-control` dates gestures with, for whoever reads the config (the UI
        // shows the match clock with it).
        let mut config = config;
        config.stream_clock = Some(stream_clock);
        // A few ticks of slack: `vma-io` passes them on at once (Phase 4 step 6).
        let guests = crate::GuestDoors::default();
        let (html_ticks_tx, html_ticks_rx) = crossbeam_channel::bounded(HTML_TICKS);
        let render_stats = Arc::new(RenderStats::default());
        install_gpu_handlers(&device, &render_stats);
        let stop = Arc::new(AtomicBool::new(false));
        let feedback = Arc::new(RenderFeedback::default());
        let control_stats = Arc::new(ControlStats::default());
        let journal_stats = Arc::new(JournalStats::default());

        let mut journal_thread = None;
        let journal_sender = match journal {
            Journal::Disabled => None,
            Journal::Directory(dir) => {
                let (sender, thread) = journal::spawn_writer(dir, Arc::clone(&journal_stats))?;
                journal_thread = Some(thread);
                Some(sender)
            }
        };
        let (plan_writer, plan_reader) = plan_channel();
        let (sources_tx, sources_rx) = crossbeam_channel::bounded(SOURCE_CAPACITY);
        let (retired_tx, retired_rx) = crossbeam_channel::bounded(SOURCE_CAPACITY);
        let (attach_tx, attach_rx) = crossbeam_channel::bounded(ATTACH_CAPACITY);
        let (stingers_tx, stingers_rx) = crossbeam_channel::bounded(STINGER_CAPACITY);
        let (retired_stingers_tx, retired_stingers_rx) =
            crossbeam_channel::bounded(STINGER_CAPACITY);
        let feeds = FeedRegistry::new(
            device.clone(),
            queue.clone(),
            FramePipelines::new(&device),
            attach_tx,
            rings,
            stingers_tx,
            stinger_sounds,
        );
        let ((io_tx, io_requests), (io_events, io_events_rx)) = io_channels();
        let (mut controller, state) = Controller::new(
            State::new(Format {
                rate: config.rate,
                resolution: config.resolution,
            }),
            plan_writer,
            Arc::clone(&feedback),
            journal_sender,
            Arc::clone(&control_stats),
            sources_tx,
        );
        controller.set_io(io_tx);
        controller.set_audio_plan(audio_plan_writer);
        controller.set_device_lost_grace(config.device_lost_grace);
        controller.set_stream_clock(stream_clock);
        controller.set_multiview(MultiviewWriter::new(Arc::clone(&multiview))?);
        // Native titles (ADR 0021): their layout thread, their slots made by `vma-control`.
        let (title_factory, title_thread) =
            crate::titles::spawn_layout(&device, queue.clone(), config.resolution)?;
        controller.set_titles(title_factory);
        let input_stats = controller.input_stats();
        let title_reports = controller.title_reports();
        let timelines = Timelines::default();
        let (commands, command_rx) = command_channel();
        // Keys of new inputs differ from one run to the next, and the journal has the seed
        // (ADR 0013).
        let seed = std::hash::BuildHasher::hash_one(
            &std::collections::hash_map::RandomState::new(),
            std::time::SystemTime::now(),
        );
        let seeding = crate::command::Command::SeedInputKeys { seed };
        if let Err(e) = commands.send(crate::command::Source::Script, seeding) {
            tracing::warn!(error = %e, "input keys keep their default seed");
        }
        let control_thread = control::spawn(
            controller,
            ControlInputs {
                commands: command_rx,
                attach: attach_rx,
                retired: retired_rx,
                retired_stingers: retired_stingers_rx,
                io_events: io_events_rx,
            },
            Arc::clone(&stop),
        )?;

        // Last, just before the render thread: slot 0 starts now, and what comes before
        // (pipelines compiled, threads started) took up to 80 ms under Windows, the first
        // slots missed (soaks of 2026-11-11).
        let clock = FrameClock::with_spin_margin(config.rate, config.spin_margin);
        let ticks = TickGrid {
            origin_ns: stream_clock.at(clock.origin_instant()),
            rate: config.rate,
        };
        let clock_stats = clock.stats();
        let gpu_timer = GpuTimer::new(&device, &queue);
        let worker = RenderWorker {
            device,
            queue,
            clock,
            mixers,
            painter,
            program,
            preview,
            thumbs,
            fullscreens: [fullscreen0, fullscreen1],
            multiview_painter,
            multiview: Arc::clone(&multiview),
            labels_seen: 0,
            meters: audio_meters.clone(),
            stage,
            ring: RingWriter::new(ring),
            plugin,
            gpu_timer,
            ready_tx,
            active_outputs,
            sync: config.sync_test.then(|| SyncTest::for_rate(config.rate)),
            audio: audio_ticks,
            html_ticks: html_ticks_tx,
            stream_clock,
            sequencer: Sequencer::new(plan_reader),
            sources: SourceTable::new(sources_rx, retired_tx),
            stingers: StingerTable::new(stingers_rx, retired_stingers_tx),
            feedback: Arc::clone(&feedback),
            stats: Arc::clone(&render_stats),
            stop: Arc::clone(&stop),
        };
        let spawned = std::thread::Builder::new()
            .name("vma-render".into())
            .spawn(move || {
                priority::raise_current_thread(ThreadRole::Render);
                worker.run()
            });
        let render_thread = match spawned {
            Ok(thread) => thread,
            Err(error) => {
                stop.store(true, Ordering::Release);
                for thread in [
                    Some(audio_thread),
                    Some(output_thread),
                    Some(control_thread),
                    // Ends once `vma-control` (which holds its factory) has.
                    Some(title_thread),
                    journal_thread,
                ]
                .into_iter()
                .flatten()
                {
                    let _ = thread.join();
                }
                return Err(error.into());
            }
        };

        tracing::info!(rate = %config.rate, resolution = %config.resolution, "engine started");
        Ok((
            Self {
                config,
                stop,
                threads: [
                    Some(render_thread),
                    Some(audio_thread),
                    Some(output_thread),
                    Some(control_thread),
                    // Ends once `vma-control` (which holds its factory) has.
                    Some(title_thread),
                    journal_thread,
                ]
                .into_iter()
                .flatten()
                .collect(),
                clock_stats,
                render_stats,
                control_stats,
                journal_stats,
                feedback,
                commands,
                state,
                feeds: feeds.clone(),
                audio_meters,
                audio_stats,
                input_stats,
                title_reports,
                timelines: timelines.clone(),
                outputs: outputs.clone(),
                ticks,
                guests: guests.clone(),
                plugin_frames,
                io_port: Some(IoPort {
                    requests: io_requests,
                    events: io_events,
                    feeds,
                    timelines,
                    format: Format {
                        rate: config.rate,
                        resolution: config.resolution,
                    },
                    outputs: outputs.clone(),
                    headphones: Some(headphones),
                    moment: Some(moment),
                    ticks,
                    html_ticks: html_ticks_rx,
                    guests,
                }),
            },
            Readers {
                program: program_reader,
                preview: preview_reader,
                thumbnails: thumbs_reader,
                fullscreens: [fullscreen0_reader, fullscreen1_reader],
            },
        ))
    }

    /// Sends commands to the engine (clonable).
    pub fn commands(&self) -> CommandSender {
        self.commands.clone()
    }

    /// The doors of the guest inputs (clonable), for the signalling (ADR 0019).
    pub fn guest_doors(&self) -> crate::GuestDoors {
        self.guests.clone()
    }

    /// Reads the latest state snapshot (clonable).
    pub fn state(&self) -> StateReader {
        self.state.clone()
    }

    /// Creates picture feeds for inputs fed from outside the engine (clonable).
    /// The automates' pictures (ADR 0020 § 5): thumbnails of the Program and of the inputs,
    /// read back while someone wants them (clonable).
    pub fn plugin_frames(&self) -> crate::plugin_frames::PluginFrames {
        self.plugin_frames.clone()
    }

    /// Meters of the audio mixer (inputs, buses, headphones), for the UI.
    pub fn audio_meters(&self) -> AudioMeters {
        self.audio_meters.clone()
    }

    /// Counters of `vma-audio` (clonable): [`AudioStats::snapshot`], [`AudioStats::inputs`].
    pub fn audio_stats(&self) -> Arc<AudioStats> {
        Arc::clone(&self.audio_stats)
    }

    pub fn feeds(&self) -> FeedRegistry {
        self.feeds.clone()
    }

    /// The link for `vma-io` (`io-gst`); `None` once taken. Without it, the requests of
    /// `vma-control` are dropped (logged) once the channel is full.
    pub fn take_io_port(&mut self) -> Option<IoPort> {
        self.io_port.take()
    }

    /// Per-input statistics of the picture feeds (clonable).
    pub fn input_stats(&self) -> InputStatsReader {
        self.input_stats.clone()
    }

    /// What each title's last layout prepared: its template's fields, its problems.
    pub fn title_reports(&self) -> crate::titles::TitleReports {
        self.title_reports.clone()
    }

    /// Attaches outputs to the frames of the output stage (clonable).
    pub fn outputs(&self) -> OutputHub {
        self.outputs.clone()
    }

    /// Position and duration of the video files (clonable).
    pub fn timelines(&self) -> Timelines {
        self.timelines.clone()
    }

    pub fn control_stats(&self) -> Arc<ControlStats> {
        Arc::clone(&self.control_stats)
    }

    pub fn journal_stats(&self) -> Arc<JournalStats> {
        Arc::clone(&self.journal_stats)
    }

    /// What the render thread did last (tick, plan version, what is on air).
    pub fn feedback(&self) -> Arc<RenderFeedback> {
        Arc::clone(&self.feedback)
    }

    pub fn config(&self) -> EngineConfig {
        self.config
    }

    /// The master ticks in stream time.
    pub fn ticks(&self) -> TickGrid {
        self.ticks
    }

    pub fn clock_stats(&self) -> Arc<ClockStats> {
        Arc::clone(&self.clock_stats)
    }

    pub fn render_stats(&self) -> Arc<RenderStats> {
        Arc::clone(&self.render_stats)
    }

    /// Stops the engine threads and waits for them. Also done on drop.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for thread in self.threads.drain(..) {
            let name = thread.thread().name().unwrap_or("engine").to_owned();
            if thread.join().is_err() {
                tracing::error!(thread = %name, "engine thread panicked");
            }
        }
    }
}

impl Drop for RenderEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

impl FrameReader {
    /// Switches to the most recent published frame, if any.
    ///
    /// **Invariant** (see `triple.rs`): call it once per consumer frame, *before* recording
    /// any GPU work that samples [`Self::current_slot`], and only once all the work of the
    /// previous frame that sampled the previous slot has been submitted to the shared queue.
    /// The engine may start overwriting the previous slot as soon as this returns.
    pub fn update(&mut self) -> bool {
        self.consumer.update(&self.frames.indices)
    }

    /// Slot (0..3) of the frame currently held by the reader.
    pub fn current_slot(&self) -> usize {
        self.consumer.front()
    }

    /// Frame index of the frame currently held by the reader.
    pub fn current_frame_index(&self) -> u64 {
        self.frames
            .frame_index
            .get(self.current_slot())
            .map_or(0, |f| f.load(Ordering::Acquire))
    }

    /// The three targets, to register them once with the UI renderer.
    pub fn targets(&self) -> &[RenderTarget; 3] {
        &self.frames.targets
    }

    /// Thumbnail atlas: the cell showing `input` in the frame currently held, if any.
    pub fn cell_of(&self, input: InputId) -> Option<usize> {
        let wanted = input.0.checked_add(1)?;
        self.frames
            .cells
            .get(self.current_slot())?
            .iter()
            .position(|c| c.load(Ordering::Acquire) == wanted)
    }
}

fn install_gpu_handlers(device: &wgpu::Device, stats: &Arc<RenderStats>) {
    // The default wgpu handler panics: replace it (rule 2.4).
    let on_error = Arc::clone(stats);
    // wgpu calls it on the thread that made the error. The window and its full screens draw
    // on the main thread (winit): their errors (a surface reconfigured during a resize,
    // Windows soak of 2026-11-11) are not the Program's.
    device.on_uncaptured_error(Arc::new(move |error| {
        if std::thread::current().name() == Some("main") {
            on_error.record_window_gpu_error();
            tracing::error!(%error, "uncaptured GPU error in a window");
        } else {
            on_error.record_gpu_error();
            tracing::error!(%error, "uncaptured GPU error");
        }
    }));
    let on_lost = Arc::clone(stats);
    device.set_device_lost_callback(move |reason, message| {
        tracing::error!(?reason, %message, "GPU device lost: rendering stopped");
        on_lost.set_device_lost(format!("{reason:?}: {message}"));
    });
}

fn render_source_to_compositor(source: &RenderSource, frame: u64) -> Source<'_> {
    match source {
        RenderSource::Color(c) => Source::Color(*c),
        RenderSource::TestPattern => Source::TestPattern { frame },
        RenderSource::Feed(reader) => reader.current().map_or(Source::Black, Source::Frame),
        RenderSource::Title(slot) => Source::Title(&slot.layer),
    }
}

/// Publishes the back slot of `out` as frame `frame`.
fn publish(out: &mut Output, frame: u64) {
    if let Some(index) = out.frames.frame_index.get(out.producer.back()) {
        index.store(frame, Ordering::Release);
    }
    out.producer.publish(&out.frames.indices);
}

struct RenderWorker {
    device: wgpu::Device,
    queue: wgpu::Queue,
    clock: FrameClock,
    /// Program, Preview.
    mixers: [Mixer; 2],
    painter: ThumbnailPainter,
    /// FTB, flash and NV12 conversion of the Program for the outputs.
    stage: OutputStage,
    ring: RingWriter,
    /// The automates' pictures (ADR 0020 § 5).
    plugin: crate::plugin_frames::PluginFramesWriter,
    /// GPU time of the ticks (`None`: the device has no timestamps).
    gpu_timer: Option<GpuTimer>,
    /// Mapped readback buffers, to `vma-output`.
    ready_tx: crossbeam_channel::Sender<Delivery>,
    active_outputs: ActiveOutputs,
    sync: Option<SyncTest>,
    program: Output,
    preview: Output,
    thumbs: Output,
    /// What each full-screen output shows.
    fullscreens: [Output; MAX_FULLSCREENS],
    multiview_painter: MultiviewPainter,
    /// Cells and titles, from `vma-control`.
    multiview: MultiviewShared,
    /// Version of the titles written to the GPU.
    labels_seen: u64,
    meters: AudioMeters,
    sequencer: Sequencer,
    sources: SourceTable,
    /// The stinger rings (ADR 0010 § 5).
    stingers: StingerTable,
    feedback: Arc<RenderFeedback>,
    stats: Arc<RenderStats>,
    stop: Arc<AtomicBool>,
    audio: TickSender,
    /// To the HTML inputs (`vma-io`): never blocks.
    html_ticks: crossbeam_channel::Sender<u64>,
    stream_clock: StreamClock,
}

impl RenderWorker {
    fn run(mut self) {
        let fps_window = u64::from(
            self.clock
                .rate()
                .num()
                .div_ceil(self.clock.rate().den())
                .max(1),
        );
        let mut window_start = Instant::now();
        let mut window_ticks = 0u64;

        while !self.stop.load(Ordering::Acquire) {
            let tick = self.clock.wait_next();
            let started = Instant::now();
            // First, so the pages start painting this tick's picture as early as possible:
            // it is shown at the next tick (ADR 0009 § 4). Only `vma-io` disconnected (never
            // started) is silent.
            if let Err(crossbeam_channel::TrySendError::Full(_)) =
                self.html_ticks.try_send(tick.index)
            {
                self.stats.record_html_tick_drop();
            }
            // Resolved on every tick, even one that renders nothing, so transitions keep
            // their timing. Plan first, then the sources it may reference (see `sources.rs`).
            let composition = self.sequencer.tick(tick.index, &self.feedback);
            self.sources.drain();
            // Non-blocking: fires completion callbacks of earlier submissions. Before the
            // feeds advance, so the transfer buffers copied last tick are mapped again by the
            // time their slots go back to the producers (no `upload_busy`). A lost device
            // accepts no more work.
            let lost = self.stats.is_device_lost();
            let polled = Instant::now();
            if !lost && let Err(e) = self.device.poll(wgpu::PollType::Poll) {
                tracing::error!(error = %e, "GPU poll failed");
            }
            let poll = polled.elapsed();
            // Readback buffers mapped by that poll, to `vma-output`, in frame order.
            let ready_tx = &self.ready_tx;
            self.ring
                .collect(|ready| ready_tx.try_send(Delivery::Read(ready)).is_ok());
            self.plugin.collect();
            if let Some(timer) = &self.gpu_timer {
                timer.collect(&self.stats);
            }
            // Every feed takes its latest picture once per tick, rendered or not, so the
            // per-input statistics count master ticks.
            self.sources.advance(started);
            // The stinger's picture for this tick, rendered or not (it keeps to time).
            self.stingers
                .advance(composition.stinger, self.clock.rate());
            // The sound follows the pictures shown, whatever the GPU does (ADR 0007 § 5).
            let ideal = started
                .checked_sub(tick.woke_at.saturating_sub(tick.scheduled))
                .unwrap_or(started);
            let picture_ns = self.stream_clock.at(ideal);
            // The titles' clocks and animations at this picture's time (ADR 0021 § 4).
            if !self.stats.is_device_lost() {
                self.sources.update_titles(&self.queue, picture_ns);
            }
            let mut audio_tick = AudioTick::new(
                tick.index,
                picture_ns,
                OnAir {
                    from: composition.from,
                    to: composition.to,
                    mix: composition.mix,
                },
            );
            self.sources.stream_times(&mut audio_tick.shown);
            audio_tick.stinger = composition.stinger.map(|s| (s.slot, s.tick));
            self.audio.send(audio_tick);

            // Lost device: keep the clock (and the stats) running, render nothing; the outputs
            // get black at the PTS of this tick until `vma-control` finalises them (ADR 0006
            // § 7). Recovery is the application's job (ADR 0001, « Perte du GPU »).
            if lost {
                self.stats.record_device_lost_tick();
                self.feedback.set_device_lost(tick.index);
                if self.active_outputs.any()
                    && self.ready_tx.try_send(Delivery::Black(tick.index)).is_err()
                {
                    self.stats.record_output_drop();
                }
                continue;
            }

            window_ticks += 1 + tick.missed_before;
            if window_ticks >= fps_window {
                let elapsed = window_start.elapsed().as_secs_f64();
                if elapsed > 0.0 {
                    self.stats.set_measured_fps(window_ticks as f64 / elapsed);
                }
                window_start = started;
                window_ticks = 0;
            }

            if self.stats.gpu_in_flight() >= MAX_GPU_IN_FLIGHT {
                self.stats.record_gpu_drop();
                tracing::warn!(index = tick.index, "GPU backpressure: frame repeated");
                continue;
            }

            let (encode, submit, output) = self.render(&composition);
            self.stats.record_frame(TickTimes {
                total: started.elapsed(),
                poll,
                encode,
                submit,
                output,
            });
        }
        tracing::info!("render thread stopped");
    }

    fn source(&self, input: Option<InputId>, frame: u64) -> Source<'_> {
        match input.and_then(|id| self.sources.get(id)) {
            Some(source) => render_source_to_compositor(source, frame),
            // No input, or one without pictures yet: black.
            None => Source::Black,
        }
    }

    /// What an overlay channel draws: nothing while its input has no picture (not black,
    /// which would hide the Program).
    fn key(&self, shown: Option<OverlayShown>, frame: u64) -> Option<Key<'_>> {
        let shown = shown?;
        let source = match self.sources.get(shown.input)? {
            RenderSource::Feed(reader) => Source::Frame(reader.current()?),
            other => render_source_to_compositor(other, frame),
        };
        Some(Key {
            source,
            opacity: shown.opacity,
        })
    }

    /// The MultiView of this tick into every full screen showing it (ADR 0014): the views and
    /// the atlas just rendered, tally from the composition, meters as they are now.
    fn encode_multiview(&mut self, encoder: &mut wgpu::CommandEncoder, composition: &Composition) {
        let plan = self.multiview.plan.load();
        let titles = self.multiview.titles.load();
        if titles.version != self.labels_seen {
            // Rare (a title changed): one copy of the title texture.
            self.multiview_painter
                .write_labels(&self.queue, &titles.image);
            self.labels_seen = titles.version;
        }
        let on_air = |id: InputId| {
            composition.to == Some(id)
                || (composition.from == Some(id) && composition.mix < 1.0)
                || composition
                    .overlays
                    .iter()
                    .flatten()
                    .any(|o| o.input == id && o.opacity > 0.0)
        };
        let tally = |id: InputId| {
            if on_air(id) {
                CellTally::Program
            } else if composition.preview == Some(id) {
                CellTally::Preview
            } else {
                CellTally::None
            }
        };
        let peak = |level| self.meters.read(level).map(|[_, post]| post.peak);
        let title = |line: usize| titles.image.widths.get(line).map(|w| (line, *w));
        let mut cells = [MultiviewCell::default(); MAX_CELLS];
        {
            let [preview, program, inputs @ ..] = &mut cells;
            *preview = MultiviewCell {
                picture: CellPicture::Preview,
                tally: CellTally::Preview,
                title: title(0),
                meter: composition.preview.and_then(|id| peak(Level::Input(id))),
            };
            *program = MultiviewCell {
                picture: CellPicture::Program,
                tally: CellTally::Program,
                title: title(1),
                meter: peak(Level::Bus(vma_core::AudioBus::Master)),
            };
            for (n, (cell, id)) in inputs.iter_mut().zip(plan.inputs).enumerate() {
                let Some(id) = id else {
                    continue;
                };
                let atlas = self
                    .sources
                    .iter()
                    .find(|(_, source, _)| *source == id)
                    .map(|(slot, _, _)| slot);
                *cell = MultiviewCell {
                    picture: atlas.map_or(CellPicture::Empty, CellPicture::Thumbnail),
                    tally: tally(id),
                    title: title(n + 2),
                    meter: peak(Level::Input(id)),
                };
            }
        }
        let scene = MultiviewScene {
            layout: plan.layout,
            titles_below: plan.titles_below,
            preview_slot: self.preview.producer.back(),
            program_slot: self.program.producer.back(),
            atlas_slot: self.thumbs.producer.back(),
            cells,
        };
        for (out, source) in self.fullscreens.iter().zip(composition.fullscreens) {
            if source == Some(ViewSource::Multiview)
                && let Some(target) = out.frames.targets.get(out.producer.back())
            {
                self.multiview_painter
                    .encode(&self.queue, encoder, target.view(), &scene);
            }
        }
    }

    /// Renders Program, Preview, (every other tick) the thumbnails and (with an output
    /// attached, or the full screen on) the output stage in one submission, then publishes
    /// them. Returns the CPU time spent encoding, submitting, and on the output stage (part of
    /// encoding).
    fn render(&mut self, composition: &Composition) -> (Duration, Duration, Duration) {
        let encoding = Instant::now();
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("tick"),
            });
        let timed = self
            .gpu_timer
            .as_mut()
            .and_then(|timer| timer.begin(&mut encoder));
        // Pictures taken since the last rendered tick, before the passes that draw them.
        self.sources.encode_uploads(&mut encoder);
        self.stingers.encode_uploads(&mut encoder);
        let uploaded = Instant::now();
        let frame = composition.frame;
        let space = match composition.domain {
            MixDomain::Gamma => MixSpace::Gamma,
            MixDomain::Linear => MixSpace::Linear,
        };
        let program = Mix {
            from: self.source(composition.from, frame),
            to: self.source(composition.to, frame),
            mix: composition.mix,
            space,
        };
        let preview = Mix::single(self.source(composition.preview, frame));
        let program_keys = Keys {
            stinger: self.stingers.current(composition.stinger).map(|frame| Key {
                source: Source::Frame(frame),
                opacity: 1.0,
            }),
            overlays: composition.overlays.map(|o| self.key(o, frame)),
        };
        let shows = |source| composition.fullscreens.contains(&Some(source));
        let multiview = shows(ViewSource::Multiview);
        // The MultiView's input cells show the atlas: painted every tick then; and on the
        // ticks read back for the automates.
        let plugin_due = self.plugin.due(frame);
        let with_thumbnails = frame.is_multiple_of(2) || multiview || plugin_due;

        for ((mixer, out), (mix, keys)) in self
            .mixers
            .iter()
            .zip([&self.program, &self.preview])
            .zip([(program, program_keys), (preview, Keys::default())])
        {
            if let Some(target) = out.frames.targets.get(out.producer.back()) {
                mixer.encode_keyed(&self.queue, &mut encoder, &mix, &keys, target.view());
            }
        }
        let mixed = Instant::now();
        // After the Program mixer, which wrote the Program this stage reads.
        let mut output = Duration::ZERO;
        let attached = self.active_outputs.any();
        if attached || shows(ViewSource::Program) {
            let started = Instant::now();
            let look = OutputLook {
                fade_to_black: composition.fade_to_black,
                space,
                flash: self.sync.is_some_and(|sync| sync.is_flash(frame)),
            };
            self.stage.encode_look(&self.queue, &mut encoder, look);
            if attached {
                self.stage.encode_nv12(&mut encoder);
                if self.ring.encode(&mut encoder, &self.stage, frame) {
                    self.stats.record_output_read();
                } else {
                    self.stats.record_output_drop();
                }
            }
            for (out, source) in self.fullscreens.iter().zip(composition.fullscreens) {
                if source == Some(ViewSource::Program)
                    && let Some(target) = out.frames.targets.get(out.producer.back())
                {
                    self.stage.encode_rgba8(&mut encoder, target.view());
                }
            }
            output = started.elapsed();
        }
        // The Preview as it is, for a full screen showing it (same size and format).
        if let Some(preview) = self
            .preview
            .frames
            .targets
            .get(self.preview.producer.back())
        {
            for (out, source) in self.fullscreens.iter().zip(composition.fullscreens) {
                if source == Some(ViewSource::Preview)
                    && let Some(target) = out.frames.targets.get(out.producer.back())
                {
                    encoder.copy_texture_to_texture(
                        preview.texture().as_image_copy(),
                        target.texture().as_image_copy(),
                        preview.texture().size(),
                    );
                }
            }
        }
        let thumbs_slot = self.thumbs.producer.back();
        if with_thumbnails
            && let (Some(atlas), Some(cells)) = (
                self.thumbs.frames.targets.get(thumbs_slot),
                self.thumbs.frames.cells.get(thumbs_slot),
            )
        {
            let sources = self
                .sources
                .iter()
                .map(|(slot, _, source)| (slot, render_source_to_compositor(source, frame)));
            self.painter
                .encode(&self.queue, &mut encoder, atlas.view(), frame, sources);
            // Visible to the reader through the publish below (Release / Acquire).
            for value in cells {
                value.store(0, Ordering::Relaxed);
            }
            for (slot, id, _) in self.sources.iter() {
                if let Some(value) = cells.get(slot) {
                    value.store(id.0.saturating_add(1), Ordering::Relaxed);
                }
            }
            if plugin_due {
                // After the Program and the atlas it copies.
                let inputs = self.sources.iter().map(|(slot, id, _)| (slot, id));
                self.plugin.encode(
                    &mut encoder,
                    self.program.producer.back(),
                    atlas,
                    frame,
                    inputs,
                );
            }
        }

        // After the atlas and the views it samples.
        if multiview {
            self.encode_multiview(&mut encoder, composition);
        }

        if let (Some(timer), Some(index)) = (&self.gpu_timer, timed) {
            timer.end(&mut encoder, index);
        }
        let painted = Instant::now();
        let commands = encoder.finish();
        let submitting = Instant::now();
        // A slow tick says where its time went (rare: formatting the line allocates).
        if submitting - encoding > SLOW_ENCODE {
            let ms = |d: Duration| d.as_secs_f64() * 1e3;
            tracing::warn!(
                frame,
                total_ms = ms(submitting - encoding),
                uploads_ms = ms(uploaded - encoding),
                mixers_ms = ms(mixed - uploaded),
                output_ms = ms(output),
                thumbnails_ms = ms(painted.saturating_duration_since(mixed) - output),
                finish_ms = ms(submitting - painted),
                stinger = composition.stinger.map(|s| s.tick),
                overlays = composition.overlays.iter().flatten().count(),
                "slow tick encode"
            );
        }
        self.stats.gpu_submitted();
        self.queue.submit([commands]);
        let stats = Arc::clone(&self.stats);
        self.queue
            .on_submitted_work_done(move || stats.gpu_completed());
        let times = (submitting - encoding, submitting.elapsed(), output);

        publish(&mut self.program, frame);
        publish(&mut self.preview, frame);
        if with_thumbnails {
            publish(&mut self.thumbs, frame);
        }
        for (out, source) in self.fullscreens.iter_mut().zip(composition.fullscreens) {
            if source.is_some() {
                publish(out, frame);
            }
        }
        times
    }
}
