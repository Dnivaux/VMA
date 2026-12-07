//! `vma-control`: the single writer of the mixer [`State`] (ADR 0003).
//!
//! Producers (UI, API) send [`Command`]s through a bounded channel and never wait. The
//! control thread applies them in order, publishes a snapshot for readers and a
//! [`RenderPlan`](crate::RenderPlan) for the render thread, journals every command, and turns
//! the render thread's feedback (transition started / done, GPU lost) into state events.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use arc_swap::{ArcSwap, ArcSwapOption};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};

use crate::audio_plan::AudioPlanWriter;
use crate::command::{Command, CommandId, Source, StingerSlot};
use crate::feed::{Attach, FeedStats};
use crate::journal::{JournalLine, JournalSender, Origin, Outcome, utc_rfc3339};
use crate::multiview::MultiviewWriter;
use crate::plan::PlanWriter;
use crate::sequencer::RenderFeedback;
use crate::sources::{SourceSync, SourceUpdate};
use crate::state::{Event, IoRequest, Rejection, State};
use crate::title::TitleMotion;
use vma_core::{InputId, OutputId, OverlayChannel};

/// Commands waiting to be applied before `send` reports the channel full.
const COMMAND_CAPACITY: usize = 1024;

/// How often `vma-control` looks at the render feedback when no command arrives.
const FEEDBACK_POLL: Duration = Duration::from_millis(5);

/// Why a command could not be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("the command queue is full")]
    Full,
    #[error("the engine is stopped")]
    Stopped,
}

pub(crate) struct Envelope {
    id: CommandId,
    source: Source,
    command: Command,
    /// Told the outcome once the command is applied (the API answers its client with it).
    reply: Option<Reply>,
}

/// What [`CommandSender::send_then`] calls with the outcome of its command.
pub type Reply = Box<dyn FnOnce(CommandId, &Outcome) + Send>;

impl std::fmt::Debug for Envelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Envelope")
            .field("id", &self.id)
            .field("source", &self.source)
            .field("command", &self.command)
            .field("reply", &self.reply.is_some())
            .finish()
    }
}

/// Sends commands to `vma-control`. Clonable; never blocks.
#[derive(Debug, Clone)]
pub struct CommandSender {
    tx: Sender<Envelope>,
    next_id: Arc<AtomicU64>,
}

/// Receiving end of [`CommandSender::probe`]: what a component sent, for its tests.
#[derive(Debug)]
pub struct CommandProbe {
    rx: Receiver<Envelope>,
}

impl CommandProbe {
    /// Commands sent since the last call, in order.
    pub fn take(&self) -> Vec<(Source, Command)> {
        self.rx.try_iter().map(|e| (e.source, e.command)).collect()
    }
}

impl CommandSender {
    /// A sender connected to a [`CommandProbe`] instead of an engine (UI tests).
    pub fn probe() -> (Self, CommandProbe) {
        let (sender, rx) = command_channel();
        (sender, CommandProbe { rx })
    }

    pub fn send(&self, source: Source, command: Command) -> Result<CommandId, SendError> {
        self.post(source, command, None)
    }

    /// As [`Self::send`]; `reply` is called on `vma-control` with the outcome, once the
    /// command is applied (keep it short: it runs on the thread that applies commands).
    pub fn send_then(
        &self,
        source: Source,
        command: Command,
        reply: impl FnOnce(CommandId, &Outcome) + Send + 'static,
    ) -> Result<CommandId, SendError> {
        self.post(source, command, Some(Box::new(reply)))
    }

    fn post(
        &self,
        source: Source,
        command: Command,
        reply: Option<Reply>,
    ) -> Result<CommandId, SendError> {
        let id = CommandId(self.next_id.fetch_add(1, Ordering::Relaxed));
        match self.tx.try_send(Envelope {
            id,
            source,
            command,
            reply,
        }) {
            Ok(()) => Ok(id),
            Err(TrySendError::Full(_)) => Err(SendError::Full),
            Err(TrySendError::Disconnected(_)) => Err(SendError::Stopped),
        }
    }
}

/// Latest state snapshot. Cheap to load (one atomic `Arc` clone).
#[derive(Debug, Clone)]
pub struct StateReader {
    state: Arc<ArcSwap<State>>,
}

impl StateReader {
    pub fn load(&self) -> Arc<State> {
        self.state.load_full()
    }

    /// A reader fed by hand, without engine (tests of the API and the autosave, tools).
    pub fn standalone(state: State) -> (Self, StatePublisher) {
        let state = Arc::new(ArcSwap::from_pointee(state));
        (
            Self {
                state: Arc::clone(&state),
            },
            StatePublisher { state },
        )
    }
}

/// An engine without render nor I/O: a thread that applies commands to `state`, publishes
/// it and answers [`CommandSender::send_then`]. For the API's tests and tools; stops when
/// every [`CommandSender`] is dropped.
pub fn headless(state: State) -> std::io::Result<(CommandSender, StateReader)> {
    let (sender, rx) = command_channel();
    let (reader, publisher) = StateReader::standalone(state.clone());
    std::thread::Builder::new()
        .name("vma-headless".into())
        .spawn(move || {
            let mut state = state;
            let clock = vma_clock::StreamClock::new(Instant::now(), 0);
            for mut envelope in rx {
                stamp_mark(&mut envelope.command, &clock);
                let before = state.version;
                let result = state
                    .apply_from(envelope.source, &envelope.command)
                    .map(|_| ());
                if state.version != before {
                    publisher.publish(state.clone());
                }
                if let Some(reply) = envelope.reply {
                    reply(envelope.id, &Outcome::from(&result));
                }
            }
        })?;
    Ok((sender, reader))
}

/// The titles in an overlay, and the titles on the Program or the Preview.
struct OnAirTitles {
    overlays: [Option<InputId>; OverlayChannel::COUNT],
    shown: [Option<InputId>; 2],
}

impl OnAirTitles {
    fn of(state: &State) -> Self {
        let title = |input: Option<InputId>| {
            input.filter(|i| {
                state
                    .input(*i)
                    .is_some_and(|i| matches!(i.spec, crate::command::InputSpec::Title { .. }))
            })
        };
        Self {
            overlays: OverlayChannel::ALL.map(|c| {
                let o = state.overlay(c);
                title(o.input.filter(|i| o.shows(*i)))
            }),
            shown: [title(state.program), title(state.preview)],
        }
    }
}

/// A mark is the instant it arrives, written in the command: the journal replays it.
fn stamp_mark(command: &mut Command, clock: &vma_clock::StreamClock) {
    match command {
        Command::ReplayMark {
            at_ns: at @ None, ..
        }
        // Titles' clocks and animations likewise (ADR 0021 § 1).
        | Command::TitleClock {
            at_ns: at @ None, ..
        }
        | Command::TitleAnimate {
            at_ns: at @ None, ..
        }
        | Command::Match {
            at_ns: at @ None, ..
        } => *at = Some(clock.now()),
        _ => {}
    }
}

/// Feeds a [`StateReader::standalone`].
#[derive(Debug, Clone)]
pub struct StatePublisher {
    state: Arc<ArcSwap<State>>,
}

impl StatePublisher {
    pub fn publish(&self, state: State) {
        self.state.store(Arc::new(state));
    }
}

/// The last refused command, for the UI to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectionNotice {
    pub id: CommandId,
    pub reason: String,
}

/// Every input that has a picture feed, with its statistics, in order of attachment.
pub type InputFeedStats = Vec<(InputId, Arc<FeedStats>)>;

/// Reads [`InputFeedStats`]. Cheap to load; the counters inside are live atomics.
#[derive(Debug, Clone, Default)]
pub struct InputStatsReader {
    feeds: Arc<ArcSwap<InputFeedStats>>,
}

impl InputStatsReader {
    pub fn load(&self) -> Arc<InputFeedStats> {
        self.feeds.load_full()
    }

    /// Statistics of `input`'s current feed, if it has one.
    pub fn get(&self, input: InputId) -> Option<Arc<FeedStats>> {
        self.feeds
            .load()
            .iter()
            .find(|(id, _)| *id == input)
            .map(|(_, s)| Arc::clone(s))
    }
}

/// Capacity of the channels between `vma-control` and `vma-io`.
pub(crate) const IO_CAPACITY: usize = 256;

/// What `vma-io` reports to `vma-control` (besides feeds, see `FeedRegistry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IoEvent {
    /// The input produces no pictures any more; `attempts` = reconnection attempts so far.
    SignalLost {
        input: InputId,
        attempts: u32,
        reason: String,
    },
    /// The sound of a sound-only input flows.
    AudioLive { input: InputId },
    /// `vma-data` read the source of a title (or could not).
    DataSource {
        input: InputId,
        status: crate::title::DataStatus,
    },
    /// Stinger `slot` holds `file`, preloaded: `frames` pictures at `rate`.
    StingerReady {
        slot: StingerSlot,
        file: std::path::PathBuf,
        frames: u64,
        rate: vma_core::FrameRate,
        resolution: vma_core::Resolution,
        alpha: vma_core::AlphaMode,
    },
    /// `file` could not be preloaded in stinger `slot`.
    StingerFailed {
        slot: StingerSlot,
        file: std::path::PathBuf,
        reason: String,
    },
    /// Run `run` of an output started (`IoRequest::StartOutput`).
    OutputRunning {
        output: OutputId,
        run: u64,
        /// The encoders retained, and why a fallback.
        encoder: String,
        /// The file of a recording.
        target: Option<String>,
    },
    /// Run `run` of a stream lost its connection; attempt `attempt` follows.
    OutputReconnecting {
        output: OutputId,
        run: u64,
        attempt: u32,
        reason: String,
    },
    /// Run `run` of an output is finalised and stopped.
    OutputStopped { output: OutputId, run: u64 },
    /// Run `run` of an output could not start, or stopped on an error.
    OutputFailed {
        output: OutputId,
        run: u64,
        reason: String,
    },
    /// The recorder of `input` stopped on an error (a full disk): the show goes on.
    RecordFailed { input: InputId, reason: String },
    /// The player of replay input `input` reached the end of the event of cue `cue`.
    ReplayEnded { input: InputId, cue: u64 },
    /// A report of the client of PTZ camera `input` (ADR 0018 § 4).
    Ptz {
        input: InputId,
        event: crate::ptz::LinkEvent,
    },
}

/// Requests from `vma-control` to `vma-io`, in order.
#[derive(Debug)]
pub struct IoRequests {
    rx: Receiver<IoRequest>,
}

impl IoRequests {
    /// Next request, waiting at most `timeout`. `Err` once the engine is stopped.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<IoRequest>, SendError> {
        match self.rx.recv_timeout(timeout) {
            Ok(request) => Ok(Some(request)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(SendError::Stopped),
        }
    }
}

/// Sends [`IoEvent`]s to `vma-control`. Clonable; never blocks.
#[derive(Debug, Clone)]
pub struct IoEventSender {
    tx: Sender<IoEvent>,
}

impl IoEventSender {
    pub fn send(&self, event: IoEvent) -> Result<(), SendError> {
        self.tx.try_send(event).map_err(|e| match e {
            TrySendError::Full(_) => SendError::Full,
            TrySendError::Disconnected(_) => SendError::Stopped,
        })
    }
}

/// Both ends of the link between the engine and `vma-io`.
pub(crate) fn io_channels() -> (
    (Sender<IoRequest>, IoRequests),
    (IoEventSender, Receiver<IoEvent>),
) {
    let (req_tx, req_rx) = crossbeam_channel::bounded(IO_CAPACITY);
    let (ev_tx, ev_rx) = crossbeam_channel::bounded(IO_CAPACITY);
    (
        (req_tx, IoRequests { rx: req_rx }),
        (IoEventSender { tx: ev_tx }, ev_rx),
    )
}

/// Counters of `vma-control`.
#[derive(Debug, Default)]
pub struct ControlStats {
    accepted: AtomicU64,
    rejected: AtomicU64,
    last_rejection: ArcSwapOption<RejectionNotice>,
}

impl ControlStats {
    pub fn last_rejection(&self) -> Option<Arc<RejectionNotice>> {
        self.last_rejection.load_full()
    }

    pub fn accepted(&self) -> u64 {
        self.accepted.load(Ordering::Relaxed)
    }

    pub fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Acquire)
    }
}

pub(crate) fn command_channel() -> (CommandSender, Receiver<Envelope>) {
    let (tx, rx) = crossbeam_channel::bounded(COMMAND_CAPACITY);
    (
        CommandSender {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
        },
        rx,
    )
}

/// The control logic, without its thread (driven directly by tests).
#[derive(Debug)]
pub(crate) struct Controller {
    state: State,
    snapshot: Arc<ArcSwap<State>>,
    plan: PlanWriter,
    audio_plan: Option<AudioPlanWriter>,
    /// The MultiView's cells and titles (ADR 0014).
    multiview: Option<MultiviewWriter>,
    feedback: Arc<RenderFeedback>,
    journal: Option<JournalSender>,
    stats: Arc<ControlStats>,
    sources: SourceSync,
    input_stats: InputStatsReader,
    io: Option<Sender<IoRequest>>,
    seen_started: u64,
    seen_done: u64,
    /// GPU loss (ADR 0006 § 7): the outputs are finalised `device_lost_grace` after it was
    /// seen here.
    device_lost_grace: Duration,
    device_lost_since: Option<Instant>,
    grace_over: bool,
    /// The pipelines' time: a replay mark is stamped with it (Phase 6).
    stream_clock: vma_clock::StreamClock,
    /// When the operator's hold on the automates ends (ADR 0020).
    wall: WallClock,
    /// Per overlay channel: a title playing its exit animation, taken out when it ends.
    title_exits: [Option<TitleExit>; OverlayChannel::COUNT],
}

/// A title leaving an overlay: its exit animation plays, then the channel goes off.
#[derive(Debug, Clone, Copy)]
struct TitleExit {
    input: InputId,
    /// When the channel goes off (stream clock).
    at_ns: u64,
    id: CommandId,
    source: Source,
}

/// UTC wall clock in milliseconds since 1970 (the operator's hold; never used for timing
/// pictures or sound).
#[derive(Clone)]
pub(crate) struct WallClock(Arc<dyn Fn() -> u64 + Send + Sync>);

impl WallClock {
    pub(crate) fn system() -> Self {
        Self(Arc::new(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        }))
    }

    #[cfg(test)]
    pub(crate) fn new(f: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub(crate) fn now_ms(&self) -> u64 {
        (self.0)()
    }
}

impl std::fmt::Debug for WallClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WallClock")
    }
}

impl Controller {
    pub(crate) fn new(
        state: State,
        plan: PlanWriter,
        feedback: Arc<RenderFeedback>,
        journal: Option<JournalSender>,
        stats: Arc<ControlStats>,
        sources: crossbeam_channel::Sender<SourceUpdate>,
    ) -> (Self, StateReader) {
        let mut sources = SourceSync::new(sources);
        sources.sync(&state);
        plan.publish(&state.plan());
        let snapshot = Arc::new(ArcSwap::from_pointee(state.clone()));
        let reader = StateReader {
            state: Arc::clone(&snapshot),
        };
        (
            Self {
                state,
                snapshot,
                plan,
                audio_plan: None,
                multiview: None,
                feedback,
                journal,
                stats,
                sources,
                input_stats: InputStatsReader::default(),
                io: None,
                seen_started: 0,
                seen_done: 0,
                device_lost_grace: crate::EngineConfig::DEFAULT_DEVICE_LOST_GRACE,
                device_lost_since: None,
                grace_over: false,
                stream_clock: vma_clock::StreamClock::new(Instant::now(), 0),
                wall: WallClock::system(),
                title_exits: [None; OverlayChannel::COUNT],
            },
            reader,
        )
    }

    pub(crate) fn handle(&mut self, envelope: Envelope) {
        let Some(mut envelope) = self.title_exit(envelope) else {
            return;
        };
        stamp_mark(&mut envelope.command, &self.stream_clock);
        let before = self.state.version;
        let on_air_before = OnAirTitles::of(&self.state);
        let by = match envelope.source {
            Source::Automate(id) => self.state.automation.automate(id).map(|a| a.name.clone()),
            _ => None,
        };
        let result = self.state.apply_from(envelope.source, &envelope.command);
        // A switching gesture of the operator holds the automates off (ADR 0020 § 4).
        let hold = result.is_ok()
            && envelope.source.is_operator()
            && crate::automation::is_switching(&envelope.command)
            && self.state.automation.enabled;
        match &result {
            Ok(io) => {
                self.stats.accepted.fetch_add(1, Ordering::Relaxed);
                self.forward(io);
            }
            Err(rejection) => {
                // The notice before the count: a reader that sees the count go up finds it.
                self.stats
                    .last_rejection
                    .store(Some(Arc::new(RejectionNotice {
                        id: envelope.id,
                        reason: rejection.to_string(),
                    })));
                self.stats.rejected.fetch_add(1, Ordering::Release);
                tracing::info!(id = %envelope.id, command = ?envelope.command, %rejection, "command refused");
            }
        }
        if self.state.version != before {
            self.publish();
        }
        let outcome = Outcome::from(&result.map(|_| ()));
        if let Some(reply) = envelope.reply {
            reply(envelope.id, &outcome);
        }
        self.journal(JournalLine {
            utc: String::new(),
            frame: self.feedback.last_frame(),
            source: envelope.source.into(),
            by,
            id: Some(envelope.id),
            command: Some(envelope.command),
            event: None,
            result: Some(outcome),
            version: self.state.version,
        });
        if hold {
            let hold_ms = u64::from(self.state.automation.hold_secs) * 1000;
            self.event(Event::AutomationHeld {
                until_ms: self.wall.now_ms().saturating_add(hold_ms),
            });
        }
        if self.state.version != before {
            self.titles_enter(&on_air_before, envelope.id, envelope.source);
        }
    }

    /// A title coming into an overlay plays its entry animation (8A step 6); so does a title
    /// coming to the Program or the Preview after it left (it would stay hidden).
    fn titles_enter(&mut self, before: &OnAirTitles, id: CommandId, source: Source) {
        let after = OnAirTitles::of(&self.state);
        let entering: Vec<InputId> = after
            .overlays
            .iter()
            .flatten()
            .filter(|input| !before.overlays.contains(&Some(**input)))
            .chain(after.shown.iter().flatten().filter(|input| {
                !before.shown.contains(&Some(**input))
                    && self
                        .state
                        .input(**input)
                        .and_then(|i| i.title.as_ref())
                        .and_then(|t| t.animation)
                        .is_some_and(|a| a.motion == TitleMotion::Out)
            }))
            .copied()
            .collect();
        for input in entering {
            self.derived(
                id,
                source,
                Command::TitleAnimate {
                    input,
                    motion: TitleMotion::In,
                    at_ns: None,
                },
            );
        }
    }

    /// Applies a command that follows from another one (same id and source), journaled.
    fn derived(&mut self, id: CommandId, source: Source, command: Command) {
        self.handle(Envelope {
            id,
            source,
            command,
            reply: None,
        });
    }

    /// A title leaving an overlay with an exit animation: the animation starts now and the
    /// channel goes off when it ends (`poll_title_exits`); the command is answered at once.
    /// Commands on a channel whose title is leaving end its exit. `None`: the command was
    /// dealt with here.
    fn title_exit(&mut self, envelope: Envelope) -> Option<Envelope> {
        let leaving = |c: &Self, channel: OverlayChannel| {
            c.title_exits
                .get(channel.number().saturating_sub(1) as usize)
                .copied()
                .flatten()
        };
        let (channel, toggled) = match &envelope.command {
            Command::OverlayOut { channel } => (*channel, None),
            Command::OverlayToggle { channel, input } => (*channel, Some(*input)),
            Command::OverlayIn { channel, input } => {
                // Back in before it was off: its entry again.
                if let Some(exit) = leaving(self, *channel) {
                    self.cancel_exit(*channel);
                    if exit.input == *input {
                        self.derived(
                            envelope.id,
                            envelope.source,
                            Command::TitleAnimate {
                                input: *input,
                                motion: TitleMotion::In,
                                at_ns: None,
                            },
                        );
                    }
                }
                return Some(envelope);
            }
            Command::OverlayOff { channel } => {
                self.cancel_exit(*channel);
                return Some(envelope);
            }
            Command::OverlayAllOff => {
                for channel in OverlayChannel::ALL {
                    self.cancel_exit(channel);
                }
                return Some(envelope);
            }
            _ => return Some(envelope),
        };
        if let Some(exit) = leaving(self, channel) {
            if toggled == Some(exit.input) {
                // Toggled back while leaving: in again.
                self.cancel_exit(channel);
                self.derived(
                    envelope.id,
                    envelope.source,
                    Command::TitleAnimate {
                        input: exit.input,
                        motion: TitleMotion::In,
                        at_ns: None,
                    },
                );
                self.answer(envelope, Ok(()));
                return None;
            }
            if toggled.is_none() {
                // Already leaving.
                self.answer(envelope, Ok(()));
                return None;
            }
            // Toggling another input: it comes in instead.
            self.cancel_exit(channel);
            return Some(envelope);
        }
        let o = *self.state.overlay(channel);
        let Some(input) = o.input.filter(|i| o.shows(*i)) else {
            return Some(envelope);
        };
        if toggled.is_some_and(|t| t != input) {
            return Some(envelope);
        }
        let Some(crate::command::InputSpec::Title { template }) =
            self.state.input(input).map(|i| &i.spec)
        else {
            return Some(envelope);
        };
        let exit_ms = self.sources.titles.exit_ms(input, template);
        if exit_ms == 0 {
            return Some(envelope);
        }
        self.derived(
            envelope.id,
            envelope.source,
            Command::TitleAnimate {
                input,
                motion: TitleMotion::Out,
                at_ns: None,
            },
        );
        if let Some(slot) = self
            .title_exits
            .get_mut(channel.number().saturating_sub(1) as usize)
        {
            *slot = Some(TitleExit {
                input,
                at_ns: self
                    .stream_clock
                    .now()
                    .saturating_add(u64::from(exit_ms) * 1_000_000),
                id: envelope.id,
                source: envelope.source,
            });
        }
        self.answer(envelope, Ok(()));
        None
    }

    fn cancel_exit(&mut self, channel: OverlayChannel) {
        if let Some(slot) = self
            .title_exits
            .get_mut(channel.number().saturating_sub(1) as usize)
        {
            *slot = None;
        }
    }

    /// Answers a command dealt with without applying it.
    fn answer(&self, envelope: Envelope, result: Result<(), Rejection>) {
        if let Some(reply) = envelope.reply {
            reply(envelope.id, &Outcome::from(&result));
        }
    }

    /// Takes off the channels whose title has finished leaving (at once: it is hidden).
    pub(crate) fn poll_title_exits(&mut self) {
        let now = self.stream_clock.now();
        self.poll_title_exits_at(now);
    }

    fn poll_title_exits_at(&mut self, now_ns: u64) {
        for channel in OverlayChannel::ALL {
            let Some(exit) = self
                .title_exits
                .get(channel.number().saturating_sub(1) as usize)
                .copied()
                .flatten()
            else {
                continue;
            };
            if now_ns < exit.at_ns {
                continue;
            }
            self.cancel_exit(channel);
            if self.state.overlay(channel).shows(exit.input) {
                self.derived(exit.id, exit.source, Command::OverlayOff { channel });
            }
        }
    }

    /// Ends the suspensions and time-outs over, stops a period's clock at its end (Phase 8B).
    pub(crate) fn poll_match(&mut self) {
        let now = self.stream_clock.now();
        self.poll_match_at(now);
    }

    fn poll_match_at(&mut self, now: u64) {
        if self.state.sport.expires_by(now) {
            self.event(Event::MatchExpired { at_ns: now });
        }
    }

    /// Ends the operator's hold once its time has come (ADR 0020 § 4).
    pub(crate) fn poll_automation(&mut self) {
        if let Some(until) = self.state.automation.held_until_ms
            && self.wall.now_ms() >= until
        {
            self.event(Event::AutomationReleased);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_wall_clock(&mut self, wall: WallClock) {
        self.wall = wall;
    }

    /// Where accepted commands send their [`IoRequest`]s (none: they are only logged).
    pub(crate) fn set_io(&mut self, io: Sender<IoRequest>) {
        self.io = Some(io);
    }

    /// `vma-audio` reads its settings from `writer` from now on.
    pub(crate) fn set_audio_plan(&mut self, writer: AudioPlanWriter) {
        writer.publish(&self.state.audio_plan());
        self.audio_plan = Some(writer);
    }

    /// The render thread reads the MultiView's plan from `writer`'s from now on.
    pub(crate) fn set_multiview(&mut self, mut writer: MultiviewWriter) {
        writer.publish(&self.state);
        self.multiview = Some(writer);
    }

    /// Gives title inputs their slots from now on (Phase 8A; tests without a GPU have none).
    pub(crate) fn set_titles(&mut self, factory: crate::titles::TitleFactory) {
        self.sources.titles.set_factory(factory);
        self.sources.sync(&self.state);
    }

    pub(crate) fn set_stream_clock(&mut self, clock: vma_clock::StreamClock) {
        self.stream_clock = clock;
    }

    pub(crate) fn set_device_lost_grace(&mut self, grace: Duration) {
        self.device_lost_grace = grace;
    }

    /// Applies an event reported by `vma-io`.
    pub(crate) fn io_event(&mut self, event: IoEvent) {
        match event {
            IoEvent::SignalLost {
                input,
                attempts,
                reason,
            } => {
                tracing::warn!(%input, attempts, %reason, "signal lost");
                self.event(Event::SignalLost {
                    input,
                    frame: self.feedback.last_frame(),
                    attempts,
                });
            }
            IoEvent::StingerReady {
                slot,
                file,
                frames,
                rate,
                resolution,
                alpha,
            } => {
                tracing::info!(%slot, file = %file.display(), frames, %rate, "stinger ready");
                self.event(Event::StingerReady {
                    slot,
                    file,
                    frames,
                    rate,
                    resolution,
                    alpha,
                });
            }
            IoEvent::StingerFailed { slot, file, reason } => {
                tracing::warn!(%slot, file = %file.display(), %reason, "stinger not loaded");
                self.event(Event::StingerFailed { slot, file, reason });
            }
            IoEvent::AudioLive { input } => {
                tracing::info!(%input, "sound input live");
                self.event(Event::AudioLive { input });
            }
            IoEvent::DataSource { input, status } => {
                if let Some(error) = &status.error {
                    tracing::warn!(%input, %error, "data source not read");
                }
                self.event(Event::DataSource { input, status });
            }
            IoEvent::OutputRunning {
                output,
                run,
                encoder,
                target,
            } => {
                tracing::info!(%output, run, %encoder, ?target, "output running");
                self.event(Event::OutputRunning {
                    output,
                    run,
                    encoder,
                    target,
                });
            }
            IoEvent::OutputReconnecting {
                output,
                run,
                attempt,
                reason,
            } => {
                tracing::warn!(%output, run, attempt, %reason, "output reconnecting");
                self.event(Event::OutputReconnecting {
                    output,
                    run,
                    attempt,
                    reason,
                });
            }
            IoEvent::OutputStopped { output, run } => {
                tracing::info!(%output, run, "output stopped");
                self.event(Event::OutputStopped { output, run });
            }
            IoEvent::OutputFailed {
                output,
                run,
                reason,
            } => {
                tracing::warn!(%output, run, %reason, "output failed");
                self.event(Event::OutputFailed {
                    output,
                    run,
                    reason,
                });
            }
            IoEvent::RecordFailed { input, reason } => {
                tracing::warn!(%input, %reason, "recording stopped");
                self.event(Event::RecordFailed { input, reason });
            }
            IoEvent::ReplayEnded { input, cue } => {
                tracing::info!(%input, cue, "replay event played");
                self.event(Event::ReplayEnded { input, cue });
            }
            IoEvent::Ptz { input, event } => {
                match &event {
                    crate::ptz::LinkEvent::Reachable => {
                        tracing::info!(%input, "PTZ camera reachable");
                    }
                    crate::ptz::LinkEvent::Unreachable { reason } => {
                        tracing::warn!(%input, %reason, "PTZ camera unreachable");
                    }
                    crate::ptz::LinkEvent::Refused { command, error } => {
                        tracing::warn!(%input, ?command, %error, "PTZ command refused");
                    }
                    crate::ptz::LinkEvent::Dropped { command } => {
                        tracing::warn!(%input, ?command, "PTZ command dropped: camera unreachable");
                    }
                }
                self.event(Event::Ptz { input, event });
            }
        }
    }

    pub(crate) fn input_stats(&self) -> InputStatsReader {
        self.input_stats.clone()
    }

    pub(crate) fn title_reports(&self) -> crate::titles::TitleReports {
        self.sources.titles.reports()
    }

    /// Attaches a new picture feed to its input (if it still exists and takes pictures from
    /// outside): the input goes live, the render thread gets the feed before the plan.
    pub(crate) fn attach(&mut self, attach: Attach) {
        let Attach {
            input,
            source,
            reader,
            stats,
        } = attach;
        if !self
            .state
            .input(input)
            .is_some_and(|i| !i.spec.is_generated())
        {
            tracing::debug!(%input, "feed for a missing or generated input dropped");
            return;
        }
        self.sources.attach(input, reader);
        let mut feeds: Vec<_> = self
            .input_stats
            .load()
            .iter()
            .filter(|(id, _)| *id != input)
            .cloned()
            .collect();
        feeds.push((input, stats));
        self.input_stats.feeds.store(Arc::new(feeds));
        let before = self.state.version;
        self.event(Event::InputLive { input, source });
        if self.state.version == before {
            // Same format as before (a replaced feed): publish the new feed anyway.
            self.publish();
        }
    }

    /// Retries render source updates a full channel could not take.
    pub(crate) fn flush_sources(&mut self) {
        self.sources.flush();
        if self.sources.titles.stale() {
            self.sources.sync(&self.state);
        }
        for (input, template) in self.sources.titles.new_templates() {
            self.event(Event::TitleTemplate { input, template });
        }
    }

    /// Turns new render feedback into state events. Started is applied before done (a
    /// one-frame transition reports both on the same tick).
    pub(crate) fn poll_feedback(&mut self) {
        if let Some((id, frame)) = self.feedback.started()
            && id != self.seen_started
        {
            self.seen_started = id;
            self.event(Event::TransitionStarted { id, frame });
        }
        if let Some(id) = self.feedback.done()
            && id != self.seen_done
        {
            self.seen_done = id;
            self.event(Event::TransitionDone { id });
        }
        self.poll_device(Instant::now());
    }

    /// GPU loss: reported once, then the outputs are finalised after the grace period (the
    /// render thread sends them black meanwhile).
    pub(crate) fn poll_device(&mut self, now: Instant) {
        if self.device_lost_since.is_none()
            && let Some(frame) = self.feedback.device_lost_at()
        {
            self.device_lost_since = Some(now);
            tracing::error!(frame, grace = ?self.device_lost_grace, "GPU lost: the outputs get black, then are finalised");
            self.event(Event::DeviceLost { frame });
        }
        if let Some(since) = self.device_lost_since
            && !self.grace_over
            && now.saturating_duration_since(since) >= self.device_lost_grace
        {
            self.grace_over = true;
            tracing::warn!("GPU lost: finalising the outputs");
            self.event(Event::DeviceLostGraceOver);
        }
    }

    fn event(&mut self, event: Event) {
        let before = self.state.version;
        let io = self.state.apply_event(&event);
        if self.state.version == before {
            return;
        }
        self.forward(&io);
        self.publish();
        self.journal(JournalLine {
            utc: String::new(),
            frame: self.feedback.last_frame(),
            source: Origin::Render,
            by: None,
            id: None,
            command: None,
            event: Some(event),
            result: None,
            version: self.state.version,
        });
    }

    fn publish(&mut self) {
        // Sources before the plan that may show them; plan before the snapshot, so the
        // render thread never lags behind what the UI shows.
        self.sources.sync(&self.state);
        let feeds = self.input_stats.load();
        if feeds.iter().any(|(id, _)| self.state.input(*id).is_none()) {
            let kept = feeds
                .iter()
                .filter(|(id, _)| self.state.input(*id).is_some())
                .cloned()
                .collect();
            self.input_stats.feeds.store(Arc::new(kept));
        }
        self.plan.publish(&self.state.plan());
        if let Some(audio) = &self.audio_plan {
            audio.publish(&self.state.audio_plan());
        }
        if let Some(multiview) = &mut self.multiview {
            multiview.publish(&self.state);
        }
        self.snapshot.store(Arc::new(self.state.clone()));
    }

    fn forward(&self, io: &[IoRequest]) {
        for request in io {
            match &self.io {
                Some(tx) => {
                    if let Err(e) = tx.try_send(request.clone()) {
                        // Full: `vma-io` is stuck; disconnected: it is gone. Never wait.
                        tracing::error!(?request, error = %e, "io request dropped");
                    }
                }
                None => tracing::debug!(?request, "io request (no io runtime)"),
            }
        }
    }

    fn journal(&self, mut line: JournalLine) {
        if let Some(journal) = &self.journal {
            line.utc = utc_rfc3339(SystemTime::now());
            journal.send(&line);
        }
    }

    #[cfg(test)]
    pub(crate) fn state(&self) -> &State {
        &self.state
    }
}

/// What `vma-control` receives besides commands.
#[derive(Debug)]
pub(crate) struct ControlInputs {
    pub(crate) commands: Receiver<Envelope>,
    /// New picture feeds (`FeedRegistry::create`).
    pub(crate) attach: Receiver<Attach>,
    /// Feeds the render thread no longer uses: dropped (GPU textures freed) here.
    pub(crate) retired: Receiver<crate::sources::Retired>,
    /// Stinger rings replaced or emptied: dropped here too.
    pub(crate) retired_stingers:
        Receiver<crate::sequence::SequenceReader<vma_compositor::InputFrame>>,
    /// Events from `vma-io`.
    pub(crate) io_events: Receiver<IoEvent>,
}

/// Runs the controller on the `vma-control` thread until `stop` is set.
pub(crate) fn spawn(
    mut controller: Controller,
    inputs: ControlInputs,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("vma-control".into())
        .spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match inputs.commands.recv_timeout(FEEDBACK_POLL) {
                    Ok(envelope) => controller.handle(envelope),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                while let Ok(attach) = inputs.attach.try_recv() {
                    controller.attach(attach);
                }
                while let Ok(event) = inputs.io_events.try_recv() {
                    controller.io_event(event);
                }
                // Dropping a retired feed frees its textures on this thread.
                for retired in inputs.retired.try_iter() {
                    drop(retired);
                }
                for retired in inputs.retired_stingers.try_iter() {
                    drop(retired);
                }
                controller.flush_sources();
                controller.poll_feedback();
                controller.poll_automation();
                controller.poll_title_exits();
                controller.poll_match();
            }
            tracing::info!("control thread stopped");
        })
}

#[cfg(test)]
mod tests {
    //! Deterministic, simulated-time tests: the test plays the render thread (a
    //! [`Sequencer`] fed with chosen frame indices) and the control thread (explicit calls).

    use super::*;
    use crate::command::{Effect, InputSpec};
    use crate::journal::{JournalEntry, replay};
    use crate::plan::plan_channel;
    use crate::sequencer::Sequencer;
    use crate::state::Format;
    use crate::{JournalStats, TRANSITION_BUTTONS};
    use vma_core::{FrameRate, InputId, Resolution, Rgb8};

    struct Rig {
        controller: Controller,
        sequencer: Sequencer,
        feedback: Arc<RenderFeedback>,
        reader: StateReader,
        journal: Receiver<JournalEntry>,
        _sources: Receiver<SourceUpdate>,
        next_id: u64,
        frame: u64,
    }

    impl Rig {
        fn new(rate: FrameRate) -> Self {
            let (writer, plan_reader) = plan_channel();
            let feedback = Arc::new(RenderFeedback::default());
            let (tx, journal) = crossbeam_channel::unbounded();
            let (sources_tx, sources) = crossbeam_channel::unbounded();
            let (controller, reader) = Controller::new(
                State::new(Format {
                    rate,
                    resolution: Resolution::HD_1080,
                }),
                writer,
                Arc::clone(&feedback),
                Some(JournalSender::new(tx, Arc::new(JournalStats::default()))),
                Arc::new(ControlStats::default()),
                sources_tx,
            );
            Self {
                controller,
                sequencer: Sequencer::new(plan_reader),
                feedback,
                reader,
                journal,
                _sources: sources,
                next_id: 1,
                frame: 0,
            }
        }

        fn send(&mut self, command: Command) {
            let id = CommandId(self.next_id);
            self.next_id += 1;
            self.controller.handle(Envelope {
                id,
                source: Source::Ui,
                command,
                reply: None,
            });
        }

        fn color(&mut self) -> InputId {
            self.send(Command::AddInput {
                spec: InputSpec::Color {
                    color: Rgb8::new(self.next_id as u8, 0, 0),
                },
                name: None,
            });
            self.controller.state().inputs.last().unwrap().id
        }

        /// One render tick, then a control poll (as the two threads would do).
        fn tick(&mut self) -> crate::Composition {
            let c = self.sequencer.tick(self.frame, &self.feedback);
            self.frame += 1;
            self.controller.poll_feedback();
            c
        }

        fn journal_text(&self) -> String {
            self.journal
                .try_iter()
                .map(|e| e.line + "\n")
                .collect::<String>()
        }
    }

    impl Rig {
        fn send_from(&mut self, source: Source, command: Command) -> Result<(), String> {
            let id = CommandId(self.next_id);
            self.next_id += 1;
            let (tx, rx) = crossbeam_channel::bounded(1);
            self.controller.handle(Envelope {
                id,
                source,
                command,
                reply: Some(Box::new(move |_, outcome: &Outcome| {
                    let _ = tx.send(outcome.clone());
                })),
            });
            match rx.try_recv().unwrap() {
                Outcome::Ok => Ok(()),
                Outcome::Rejected(reason) => Err(reason),
            }
        }

        /// A wall clock the test moves (ms since 1970).
        fn wall(&mut self, start_ms: u64) -> Arc<AtomicU64> {
            let now = Arc::new(AtomicU64::new(start_ms));
            let read = Arc::clone(&now);
            self.controller
                .set_wall_clock(WallClock::new(move || read.load(Ordering::Relaxed)));
            now
        }
    }

    #[test]
    fn an_automate_is_refused_while_automate_is_off_and_journaled_by_name() {
        // G9: origin journaled; the guard refuses, the journal replays the refusals.
        use crate::automation::AutomateId;
        let mut rig = Rig::new(FrameRate::FPS_50);
        let _ = rig.wall(1_000_000);
        let a = rig.color();
        let b = rig.color();
        let bot = Source::Automate(AutomateId(1));
        assert_eq!(
            rig.send_from(bot, Command::CutDirect { input: b }),
            Err("unknown automate 1".into())
        );
        rig.send_from(
            Source::Api,
            Command::AutomateJoined {
                id: AutomateId(1),
                name: " Réalisateur au son ".into(),
                since_ms: 1_000_000,
            },
        )
        .unwrap();
        assert_eq!(
            rig.reader.load().automation.automates[0].name,
            "Réalisateur au son"
        );
        assert_eq!(
            rig.send_from(bot, Command::CutDirect { input: b }),
            Err("the automates are off (« Automate »)".into()),
            "off at start"
        );
        // An automate never touches the guard.
        assert_eq!(
            rig.send_from(bot, Command::SetAutomation { enabled: true }),
            Err("only the operator may do this".into())
        );
        rig.send(Command::SetAutomation { enabled: true });
        rig.send_from(bot, Command::CutDirect { input: b }).unwrap();
        assert_eq!(rig.reader.load().program, Some(b));
        rig.send_from(bot, Command::CutDirect { input: a }).unwrap();
        rig.send_from(Source::Api, Command::AutomateLeft { id: AutomateId(1) })
            .unwrap();
        assert_eq!(
            rig.send_from(bot, Command::CutDirect { input: b }),
            Err("unknown automate 1".into()),
            "gone with its connection"
        );

        let text = rig.journal_text();
        let by_bot: Vec<_> = text
            .lines()
            .filter(|l| l.contains(r#""source":{"automate":1}"#))
            .collect();
        assert_eq!(by_bot.len(), 6, "{text}");
        assert_eq!(
            by_bot
                .iter()
                .filter(|l| l.contains(r#""by":"Réalisateur au son""#))
                .count(),
            4,
            "named while connected: {text}"
        );
        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        assert_eq!(replay(fresh, &text).unwrap(), *rig.reader.load());
    }

    #[test]
    fn a_switching_gesture_holds_the_automates_for_the_set_time() {
        // G9: the operator keeps the controls; faders do not count (ADR 0020, question A).
        use crate::automation::AutomateId;
        let mut rig = Rig::new(FrameRate::FPS_50);
        let now = rig.wall(5_000_000);
        let a = rig.color();
        let b = rig.color();
        let bot = Source::Automate(AutomateId(7));
        rig.send_from(
            Source::Api,
            Command::AutomateJoined {
                id: AutomateId(7),
                name: "bot".into(),
                since_ms: 0,
            },
        )
        .unwrap();
        // A gesture while « Automate » is off holds nothing.
        rig.send(Command::Cut);
        assert_eq!(rig.reader.load().automation.held_until_ms, None);
        rig.send(Command::SetAutomation { enabled: true });
        rig.send(Command::SetAutomationHold { secs: 10 });
        assert!(
            rig.send_from(Source::Ui, Command::SetAutomationHold { secs: 0 })
                .is_err()
        );

        // Faders and settings: no hold.
        rig.send(Command::SetBusMute {
            bus: vma_core::AudioBus::Master,
            mute: true,
        });
        rig.send(Command::SetFadeToBlackDuration { ms: 500 });
        rig.send_from(bot, Command::CutDirect { input: a }).unwrap();

        // The Companion module's Preview (compat API) holds for 10 s.
        rig.send_from(Source::Api, Command::SetPreview { input: b })
            .unwrap();
        assert_eq!(rig.reader.load().automation.held_until_ms, Some(5_010_000));
        assert_eq!(rig.reader.load().automation.hold_left_secs(5_000_001), 10);
        assert_eq!(
            rig.send_from(bot, Command::CutDirect { input: b }),
            Err("the operator holds the controls".into())
        );
        now.store(5_009_999, Ordering::Relaxed);
        rig.controller.poll_automation();
        assert!(rig.send_from(bot, Command::Cut).is_err(), "not yet");
        // A new gesture starts the hold again.
        rig.send(Command::Cut);
        assert_eq!(rig.reader.load().automation.held_until_ms, Some(5_019_999));
        now.store(5_019_999, Ordering::Relaxed);
        rig.controller.poll_automation();
        assert_eq!(rig.reader.load().automation.held_until_ms, None);
        rig.send_from(bot, Command::CutDirect { input: b }).unwrap();

        // Switching « Automate » off ends a hold.
        rig.send(Command::Cut);
        assert!(rig.reader.load().automation.held_until_ms.is_some());
        rig.send(Command::SetAutomation { enabled: false });
        assert_eq!(rig.reader.load().automation.held_until_ms, None);

        let text = rig.journal_text();
        assert_eq!(text.matches("AutomationHeld").count(), 3, "{text}");
        assert_eq!(text.matches("AutomationReleased").count(), 1, "{text}");
        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        assert_eq!(replay(fresh, &text).unwrap(), *rig.reader.load());
    }

    #[test]
    fn the_hold_is_kept_in_the_project_not_the_button() {
        let mut state = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        state
            .apply(&Command::SetAutomation { enabled: true })
            .unwrap();
        state
            .apply(&Command::SetAutomationHold { secs: 45 })
            .unwrap();
        let project = state.project();
        assert_eq!(project.automation_hold_secs, 45);
        let mut other = State::new(state.format);
        other
            .apply(&Command::LoadProject {
                project: Box::new(project),
            })
            .unwrap();
        assert_eq!(other.automation.hold_secs, 45);
        assert!(!other.automation.enabled);
        // An older project has none: the default.
        let json = serde_json::to_string(&state.project()).unwrap();
        let old = json.replace(r#","automation_hold_secs":45"#, "");
        assert_ne!(old, json);
        let back: crate::project::ProjectSnapshot = serde_json::from_str(&old).unwrap();
        assert_eq!(
            back.automation_hold_secs,
            crate::automation::DEFAULT_HOLD_SECS
        );
    }

    /// E14e: the project's own shortcuts (inputs by their keys) are kept by the project; an
    /// older project has none; ill-formed ones are refused, and an automate cannot set them.
    #[test]
    fn the_shortcuts_are_kept_in_the_project() {
        use crate::shortcuts::{Shortcut, ShortcutInput};
        let mut state = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        state
            .apply(&Command::AddInput {
                spec: InputSpec::Color {
                    color: vma_core::Rgb8::new(1, 2, 3),
                },
                name: None,
            })
            .unwrap();
        let key = state.inputs[0].key;
        let shortcut = Shortcut {
            key: "F1".into(),
            ctrl: true,
            shift: false,
            alt: false,
            function: "OverlayInput1In".into(),
            input: Some(ShortcutInput::Key(key)),
            value: None,
            duration_ms: None,
            selected: None,
            ..Default::default()
        };
        let shortcuts = vec![
            shortcut.clone(),
            crate::shortcuts::default_shortcuts()[9].clone(),
        ];
        state
            .apply(&Command::SetShortcuts {
                shortcuts: shortcuts.clone(),
            })
            .unwrap();
        let project = state.project();
        assert_eq!(project.shortcuts, shortcuts);
        let mut other = State::new(state.format);
        other
            .apply(&Command::LoadProject {
                project: Box::new(project),
            })
            .unwrap();
        assert_eq!(other.shortcuts, shortcuts);
        assert_eq!(
            other.inputs[0].key, key,
            "the input keeps the key it is named by"
        );
        // An older project has none.
        let mut bare = state.clone();
        bare.apply(&Command::SetShortcuts { shortcuts: vec![] })
            .unwrap();
        let json = serde_json::to_string(&bare.project()).unwrap();
        assert!(!json.contains("shortcuts"), "{json}");
        let back: crate::project::ProjectSnapshot = serde_json::from_str(&json).unwrap();
        assert!(back.shortcuts.is_empty());
        // Ill-formed, or too many: refused, nothing changed.
        let bad = Shortcut {
            function: "Cut&Input=1".into(),
            ..shortcut.clone()
        };
        assert_eq!(
            state.apply(&Command::SetShortcuts {
                shortcuts: vec![bad]
            }),
            Err(crate::Rejection::InvalidShortcuts)
        );
        let many = vec![shortcut; crate::shortcuts::MAX_SHORTCUTS + 1];
        assert_eq!(
            state.apply(&Command::SetShortcuts { shortcuts: many }),
            Err(crate::Rejection::InvalidShortcuts)
        );
        assert_eq!(state.shortcuts, shortcuts);
        assert!(crate::automation::is_operator_only(
            &Command::SetShortcuts { shortcuts: vec![] }
        ));
    }

    #[test]
    fn a_lost_gpu_is_journaled_and_finalises_the_outputs_after_the_grace() {
        // B14 (ADR 0006 § 7), control side, in simulated time.
        use crate::state::OutputStatus;
        let rec = State::DEFAULT_RECORDING;
        let mut rig = Rig::new(FrameRate::FPS_50);
        rig.controller
            .set_device_lost_grace(Duration::from_millis(500));
        rig.send(Command::StartRecording);
        let status = |rig: &Rig| rig.reader.load().output(rec).unwrap().status.clone();
        let t0 = Instant::now();
        rig.controller.poll_device(t0);
        assert_eq!(rig.reader.load().device_lost, None);

        rig.feedback.set_device_lost(77);
        rig.feedback.set_device_lost(78);
        rig.controller.poll_device(t0);
        assert_eq!(rig.reader.load().device_lost, Some(77));
        rig.controller.poll_device(t0 + Duration::from_millis(499));
        assert_eq!(status(&rig), OutputStatus::Starting, "black, not stopped");
        rig.controller.poll_device(t0 + Duration::from_millis(500));
        assert_eq!(status(&rig), OutputStatus::Stopping);
        let version = rig.reader.load().version;
        rig.controller.poll_device(t0 + Duration::from_secs(5));
        assert_eq!(rig.reader.load().version, version, "finalised once");

        let journal = rig.journal_text();
        let events: Vec<_> = journal
            .lines()
            .filter(|l| l.contains("DeviceLost"))
            .collect();
        assert_eq!(events.len(), 2, "{journal}");
        assert!(
            events[0].contains(r#""DeviceLost":{"frame":77}"#),
            "{journal}"
        );
        assert!(events[1].contains("DeviceLostGraceOver"), "{journal}");
    }

    #[test]
    fn cut_takes_effect_on_the_next_tick() {
        // A3: a command between ticks n and n+1 changes Program at tick n+1.
        let mut rig = Rig::new(FrameRate::FPS_50);
        let a = rig.color();
        let b = rig.color();
        for _ in 0..10 {
            assert_eq!(rig.tick().single(), Some(Some(a)));
        }
        rig.send(Command::Cut);
        assert_eq!(rig.tick().single(), Some(Some(b)));
        assert_eq!(rig.reader.load().program, Some(b));
    }

    #[test]
    fn cut_direct_on_next_tick_preview_unchanged() {
        // A16.
        let mut rig = Rig::new(FrameRate::FPS_50);
        rig.color();
        let b = rig.color();
        let c = rig.color();
        rig.tick();
        rig.send(Command::CutDirect { input: c });
        let shown = rig.tick();
        assert_eq!((shown.single(), shown.preview), (Some(Some(c)), Some(b)));
    }

    /// Runs `command` from idle and returns every composition until the state is idle again.
    fn run_transition(rig: &mut Rig, command: Command) -> Vec<crate::Composition> {
        rig.send(command);
        let mut shown = Vec::new();
        while rig.controller.state().transition.is_some() {
            shown.push(rig.tick());
            assert!(shown.len() < 10_000, "transition never ended");
        }
        shown.push(rig.tick());
        shown
    }

    #[test]
    fn fade_frame_count_progress_and_swap_at_every_master_rate() {
        // A4 (engine side): round(d × rate) frames, linear, no extra frame at the swap.
        for rate in FrameRate::MASTER_RATES {
            for ms in [1, 40, 500, 1000] {
                let mut rig = Rig::new(rate);
                let a = rig.color();
                let b = rig.color();
                rig.send(Command::SetTransition {
                    button: 1,
                    effect: Effect::Fade,
                    duration_ms: ms,
                });
                let frames = crate::TransitionSetting::fade(ms).frames(rate).unwrap();
                let shown = run_transition(&mut rig, Command::Transition { button: 1 });
                let mixing: Vec<_> = shown.iter().filter(|c| c.to.is_some()).collect();
                assert_eq!(mixing.len(), frames as usize, "{rate} {ms} ms");
                for (k, c) in mixing.iter().enumerate() {
                    let want = (k + 1) as f32 / frames as f32;
                    assert!((c.mix - want).abs() < 1e-6, "{rate} {ms} ms frame {k}");
                    assert_eq!((c.from, c.to), (Some(a), Some(b)));
                }
                // After the swap: b alone, a in Preview, no frame of a in between.
                let last = shown.last().unwrap();
                assert_eq!((last.single(), last.preview), (Some(Some(b)), Some(a)));
                let state = rig.reader.load();
                assert_eq!((state.program, state.preview), (Some(b), Some(a)));
            }
        }
    }

    #[test]
    fn quick_play_uses_its_own_duration() {
        // A15: global (swap) and per input (Preview kept).
        let mut rig = Rig::new(FrameRate::FPS_50);
        let a = rig.color();
        let b = rig.color();
        let c = rig.color();
        let shown = run_transition(&mut rig, Command::QuickPlay { input: None });
        assert_eq!(shown.iter().filter(|c| c.to.is_some()).count(), 25);
        let state = rig.reader.load();
        assert_eq!((state.program, state.preview), (Some(b), Some(a)));

        rig.send(Command::SetQuickPlay {
            effect: Effect::Fade,
            duration_ms: 200,
        });
        let shown = run_transition(&mut rig, Command::QuickPlay { input: Some(c) });
        assert_eq!(shown.iter().filter(|c| c.to.is_some()).count(), 10);
        let state = rig.reader.load();
        assert_eq!((state.program, state.preview), (Some(c), Some(a)));
    }

    /// Phase 5 (compat `Fade`, `Cut` with a duration): a transition of its own effect and
    /// duration, from the Preview (swapped) or from an input directly (Preview kept).
    #[test]
    fn a_mix_has_its_own_effect_and_duration() {
        let mut rig = Rig::new(FrameRate::FPS_50);
        let a = rig.color();
        let b = rig.color();
        let c = rig.color();
        let fade = |ms, input| Command::Mix {
            effect: Effect::Fade,
            duration_ms: ms,
            input,
        };
        let shown = run_transition(&mut rig, fade(800, None));
        assert_eq!(shown.iter().filter(|c| c.to.is_some()).count(), 40);
        let state = rig.reader.load();
        assert_eq!((state.program, state.preview), (Some(b), Some(a)));

        let shown = run_transition(&mut rig, fade(100, Some(c)));
        assert_eq!(shown.iter().filter(|c| c.to.is_some()).count(), 5);
        let state = rig.reader.load();
        assert_eq!((state.program, state.preview), (Some(c), Some(a)));

        let refused = rig.controller.state().clone();
        rig.send(fade(20_000, None));
        rig.send(fade(500, Some(c)));
        assert_eq!(*rig.controller.state(), refused, "too long; already on air");
        rig.send(Command::Mix {
            effect: Effect::Cut,
            duration_ms: 0,
            input: None,
        });
        rig.tick();
        assert_eq!(rig.reader.load().program, Some(a));
    }

    #[test]
    fn four_buttons_have_their_own_effect_and_duration() {
        // A17 (engine side).
        let mut rig = Rig::new(FrameRate::FPS_50);
        rig.color();
        rig.color();
        let want = [25, 50, 75, 0];
        for button in 1..=TRANSITION_BUTTONS as u8 {
            let shown = run_transition(&mut rig, Command::Transition { button });
            let mixing = shown.iter().filter(|c| c.to.is_some()).count();
            assert_eq!(mixing, want[usize::from(button) - 1], "button {button}");
        }
    }

    #[test]
    fn t_bar_progress_and_completion() {
        // A18.
        let mut rig = Rig::new(FrameRate::FPS_50);
        let a = rig.color();
        let b = rig.color();
        rig.send(Command::SetFader { value: 128 });
        let c = rig.tick();
        assert_eq!((c.from, c.to), (Some(a), Some(b)));
        assert!((c.mix - 128.0 / 255.0).abs() < 1e-6);
        rig.send(Command::SetFader { value: 255 });
        assert_eq!(rig.tick().single(), Some(Some(b)));
        assert_eq!(rig.reader.load().fader(), 0);
        // Back to 0 afterwards: nothing visible happens.
        let v = rig.reader.load().version;
        rig.send(Command::SetFader { value: 0 });
        assert_eq!(rig.tick().single(), Some(Some(b)));
        assert_eq!(rig.reader.load().version, v);
    }

    #[test]
    fn cut_during_a_fade_is_ignored_and_the_fade_runs_on() {
        // Observed on the reference (checklist, 2026-10-26).
        let mut rig = Rig::new(FrameRate::FPS_50);
        let a = rig.color();
        let b = rig.color();
        rig.send(Command::Transition { button: 3 });
        let mut mixing = 0;
        for _ in 0..5 {
            mixing += usize::from(rig.tick().to.is_some());
        }
        rig.send(Command::Cut);
        while rig.controller.state().transition.is_some() {
            mixing += usize::from(rig.tick().to.is_some());
        }
        assert_eq!(mixing, 75, "the 1500 ms Fade ran to its end");
        let c = rig.tick();
        assert_eq!((c.single(), c.preview), (Some(Some(b)), Some(a)));
    }

    #[test]
    fn journal_replays_to_the_same_state() {
        let mut rig = Rig::new(FrameRate::FPS_59_94);
        let a = rig.color();
        let b = rig.color();
        rig.send(Command::Cut);
        rig.send(Command::Transition { button: 2 });
        for _ in 0..30 {
            rig.tick();
        }
        rig.send(Command::Cut); // refused: the Fade runs on
        for _ in 0..40 {
            rig.tick();
        }
        rig.send(Command::SetPreview { input: InputId(99) }); // refused
        run_transition(&mut rig, Command::QuickPlay { input: None });
        rig.send(Command::SetFader { value: 90 });
        rig.send(Command::SetFader { value: 255 });
        rig.send(Command::RemoveInput { input: a });
        rig.send(Command::RenameInput {
            input: b,
            name: "Plateau".into(),
        });
        let text = rig.journal_text();
        assert!(text.lines().count() >= 12, "{text}");
        assert!(
            text.contains(r#""source":"render""#),
            "events are journaled"
        );
        assert!(text.contains(r#""Rejected""#));

        let fresh = State::new(Format {
            rate: FrameRate::FPS_59_94,
            resolution: Resolution::HD_1080,
        });
        let replayed = replay(fresh, &text).unwrap();
        assert_eq!(replayed, *rig.reader.load());
    }

    /// 8A.4 (H4 in the state): a title's clocks and animations are dated by `vma-control` on
    /// the pipelines' clock when they arrive; the journal keeps the date, a replay gives the
    /// same state; fields are merged, checked, reset.
    #[test]
    fn title_commands_are_dated_checked_and_replayed() {
        use crate::title::{ClockAction, TitleMotion, TitleTemplate};
        let mut rig = Rig::new(FrameRate::FPS_50);
        let epoch = Instant::now();
        rig.controller
            .set_stream_clock(vma_clock::StreamClock::new(epoch, 5_000_000_000));
        rig.color();
        let colour = rig.controller.state().inputs[0].id;
        rig.send(Command::AddInput {
            spec: InputSpec::Title {
                template: TitleTemplate::Builtin("bandeau".into()),
            },
            name: None,
        });
        let state = rig.controller.state();
        let title = state.inputs.last().unwrap();
        let id = title.id;
        assert_eq!(title.name, "Bandeau");
        assert!(
            matches!(title.status, crate::InputStatus::Live { .. }),
            "drawn by VMA"
        );
        assert!(title.title.is_some() && title.audio.is_none());
        rig.send(Command::SetTitleFields {
            input: id,
            fields: vec![
                ("Nom".into(), "Élodie".into()),
                ("Role".into(), "Gardienne".into()),
            ],
        });
        rig.send(Command::SetTitleFields {
            input: id,
            fields: vec![("Nom".into(), "Zoë".into())],
        });
        let fields = rig
            .controller
            .state()
            .inputs
            .last()
            .unwrap()
            .title
            .clone()
            .unwrap()
            .fields;
        assert_eq!(fields.get("Nom").map(String::as_str), Some("Zoë"));
        assert_eq!(
            fields.get("Role").map(String::as_str),
            Some("Gardienne"),
            "kept"
        );
        for refused in [
            Command::SetTitleFields {
                input: id,
                fields: vec![("Nom propre".into(), "x".into())],
            },
            Command::TitleClock {
                input: id,
                clock: 40,
                action: ClockAction::Start,
                at_ns: None,
            },
            Command::SetTitleFields {
                input: colour,
                fields: vec![],
            },
        ] {
            assert!(
                rig.send_from(Source::Ui, refused.clone()).is_err(),
                "{refused:?}"
            );
        }
        rig.send(Command::TitleClock {
            input: id,
            clock: 0,
            action: ClockAction::Set { ms: 120_000 },
            at_ns: None,
        });
        rig.send(Command::TitleClock {
            input: id,
            clock: 0,
            action: ClockAction::Start,
            at_ns: None,
        });
        rig.send(Command::TitleAnimate {
            input: id,
            motion: TitleMotion::In,
            at_ns: None,
        });
        let after = Instant::now();
        let title = rig
            .controller
            .state()
            .inputs
            .last()
            .unwrap()
            .title
            .clone()
            .unwrap();
        let since = title.clocks[&0].running_since_ns.unwrap();
        let span = |i: Instant| 5_000_000_000 + i.duration_since(epoch).as_nanos() as u64;
        assert!((5_000_000_000..=span(after)).contains(&since), "{since}");
        assert!(title.animation.unwrap().since_ns >= since);
        // The entry starts its tickers.
        assert_eq!(
            title.ticker_since_ns,
            Some(title.animation.unwrap().since_ns)
        );
        assert_eq!(title.clocks[&0].value_ms(since + 30_000_000_000), 90_000);
        // The journal is drained as read: its first part kept for the replay.
        let mut text = rig.journal_text();
        assert!(text.contains(&format!(r#""at_ns":{since}"#)), "{text}");
        rig.send(Command::ResetTitleFields { input: id });
        assert!(
            rig.controller
                .state()
                .inputs
                .last()
                .unwrap()
                .title
                .as_ref()
                .unwrap()
                .fields
                .is_empty()
        );
        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        text.push_str(&rig.journal_text());
        assert_eq!(replay(fresh, &text).unwrap(), *rig.reader.load());
    }

    /// 8B.1 (H4, H9 in the state): match gestures are dated when they arrive, suspensions end
    /// by themselves (an event at their end), the journal replays it all, the project keeps
    /// the teams and the score.
    #[test]
    fn the_match_is_dated_expires_replays_and_is_kept() {
        use crate::sport::{MatchAction, Player, Team, TeamSide, TitleSubject};
        use crate::title::{ClockAction, TitleTemplate};
        const S: u64 = 1_000_000_000;
        let mut rig = Rig::new(FrameRate::FPS_59_94);
        let epoch = Instant::now();
        rig.controller
            .set_stream_clock(vma_clock::StreamClock::new(epoch, 0));
        let mut home = Team::of(TeamSide::Home);
        home.name = "Besançon".into();
        home.players.push(Player {
            number: 7,
            first: "Élodie".into(),
            last: "Faure".into(),
            ..Player::default()
        });
        rig.send(Command::SetTeam {
            side: TeamSide::Home,
            team: home,
        });
        rig.send(Command::AddInput {
            spec: InputSpec::Title {
                template: TitleTemplate::Builtin("bandeau".into()),
            },
            name: None,
        });
        let title = rig.controller.state().inputs[0].id;
        rig.send(Command::SetTitleSubject {
            input: title,
            subject: Some(TitleSubject {
                team: TeamSide::Home,
                player: Some(7),
                player2: None,
            }),
        });
        let gesture = |action| Command::Match {
            action,
            at_ns: None,
        };
        rig.send(gesture(MatchAction::Clock(ClockAction::Start)));
        rig.send(gesture(MatchAction::Score {
            side: TeamSide::Home,
            delta: 1,
            scorer: Some(7),
        }));
        rig.send(gesture(MatchAction::Suspension {
            side: TeamSide::Home,
            number: 7,
        }));
        let state = rig.controller.state().clone();
        let started = state.sport.game.clock.running_since_ns.unwrap();
        let suspended = state.sport.game.suspensions[0]
            .clock
            .running_since_ns
            .unwrap();
        assert!(suspended >= started, "dated on arrival");
        // 10 minutes of play at 59.94 p: the clock at frame n is n / rate, to the tenth.
        let rate = FrameRate::FPS_59_94;
        let frames = 10 * 60 * 60_000 / 1001;
        let at = started + u64::try_from(rate.frame_offset_nanos(frames)).unwrap();
        let shown = state.sport.game.clock.value_ms(at);
        let expected = frames * 1001 / 60;
        assert!(shown.abs_diff(expected as u32) < 100, "{shown} {expected}");
        // The suspension ends by itself, two minutes of play later.
        rig.controller.poll_match_at(suspended + 119 * S);
        assert_eq!(rig.controller.state().sport.game.suspensions.len(), 1);
        rig.controller.poll_match_at(suspended + 120 * S);
        assert!(rig.controller.state().sport.game.suspensions.is_empty());
        let text = rig.journal_text();
        assert!(text.contains("MatchExpired"), "{text}");
        let fresh = State::new(Format {
            rate,
            resolution: Resolution::HD_1080,
        });
        let replayed = replay(fresh, &text).unwrap();
        assert_eq!(replayed, *rig.reader.load());
        // The project keeps the teams, the score and whom the title is about.
        let project = rig.controller.state().project();
        let mut other = State::new(rig.controller.state().format);
        other.apply(&project.load()).unwrap();
        assert_eq!(other.sport.team(TeamSide::Home).name, "Besançon");
        assert_eq!(other.sport.game.score(TeamSide::Home).score, 1);
        assert!(
            !other.sport.game.clock.running(),
            "a project keeps no running clock"
        );
        assert_eq!(
            other.inputs[0]
                .title
                .as_ref()
                .unwrap()
                .subject
                .unwrap()
                .player,
            Some(7)
        );
    }

    /// 8A.4 (H7 in part): a title's values and clocks are kept by the project, the clocks
    /// stopped at their value; an older project has no title.
    #[test]
    fn titles_are_kept_in_the_project() {
        use crate::title::{ClockAction, TitleTemplate};
        let mut state = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        state
            .apply(&Command::AddInput {
                spec: InputSpec::Title {
                    template: TitleTemplate::File("/titres/score.json".into()),
                },
                name: Some("Score".into()),
            })
            .unwrap();
        let id = state.inputs[0].id;
        for command in [
            Command::SetTitleFields {
                input: id,
                fields: vec![("Domicile".into(), "Besançon".into())],
            },
            Command::TitleClock {
                input: id,
                clock: 1,
                action: ClockAction::Set { ms: 1_800_000 },
                at_ns: None,
            },
            Command::TitleClock {
                input: id,
                clock: 1,
                action: ClockAction::Start,
                at_ns: Some(0),
            },
            Command::TitleClock {
                input: id,
                clock: 1,
                action: ClockAction::Stop,
                at_ns: Some(600_000_000_000),
            },
        ] {
            state.apply(&command).unwrap();
        }
        let project = state.project();
        let mut other = State::new(state.format);
        other
            .apply(&Command::LoadProject {
                project: Box::new(project),
            })
            .unwrap();
        assert!(other.load_problems.is_empty(), "{:?}", other.load_problems);
        let title = other.inputs[0].title.as_ref().unwrap();
        assert_eq!(
            title.fields.get("Domicile").map(String::as_str),
            Some("Besançon")
        );
        let clock = title.clocks[&1];
        assert_eq!(
            (clock.duration_ms, clock.base_ms, clock.running()),
            (1_800_000, 1_200_000, false)
        );
        let json = serde_json::to_string(&state.project()).unwrap();
        let old = json.replace(r#","title":{"fields":{"Domicile":"Besançon"},"clocks":{"1":{"duration_ms":1800000,"base_ms":1200000,"up":false,"running_since_ns":null}}}"#, "");
        assert_ne!(old, json, "{json}");
        let back: crate::project::ProjectSnapshot = serde_json::from_str(&old).unwrap();
        assert!(back.inputs[0].title.is_none());
    }

    /// H7: presets saved, recalled, stepped round, deleted, imported, kept in the project;
    /// a title's position likewise.
    #[test]
    fn title_presets_and_position() {
        use crate::title::{TitlePosition, TitlePreset, TitleTemplate};
        let mut state = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        state
            .apply(&Command::AddInput {
                spec: InputSpec::Title {
                    template: TitleTemplate::Builtin("bandeau".into()),
                },
                name: None,
            })
            .unwrap();
        let id = state.inputs[0].id;
        let set = |state: &mut State, name: &str| {
            state
                .apply(&Command::SetTitleFields {
                    input: id,
                    fields: vec![("Nom".into(), name.into())],
                })
                .unwrap();
        };
        let save = |state: &mut State, name: &str, index| {
            state
                .apply(&Command::SaveTitlePreset {
                    input: id,
                    name: name.into(),
                    index,
                })
                .unwrap();
        };
        let title = |state: &State| state.inputs[0].title.clone().unwrap();
        let nom = |state: &State| title(state).fields.get("Nom").cloned();
        set(&mut state, "Zoë Martin");
        save(&mut state, "Gardienne", None);
        set(&mut state, "Kévin Moreau");
        save(&mut state, "Entraîneur", None);
        set(&mut state, "Lina Roux");
        save(&mut state, "Arbitre", None);
        assert_eq!(title(&state).presets.len(), 3);
        assert_eq!(title(&state).preset, Some(2));
        state
            .apply(&Command::SelectTitlePreset {
                input: id,
                index: 0,
            })
            .unwrap();
        assert_eq!(nom(&state).as_deref(), Some("Zoë Martin"));
        // Round: previous of the first is the last.
        state
            .apply(&Command::StepTitlePreset {
                input: id,
                forward: false,
            })
            .unwrap();
        assert_eq!(nom(&state).as_deref(), Some("Lina Roux"));
        state
            .apply(&Command::StepTitlePreset {
                input: id,
                forward: true,
            })
            .unwrap();
        assert_eq!(
            (nom(&state).as_deref(), title(&state).preset),
            (Some("Zoë Martin"), Some(0))
        );
        // Saved over: the second one replaced.
        set(&mut state, "Kévin Moreau-Petit");
        save(&mut state, "Entraîneur", Some(1));
        assert_eq!(
            title(&state).presets[1]
                .fields
                .get("Nom")
                .map(String::as_str),
            Some("Kévin Moreau-Petit")
        );
        state
            .apply(&Command::DeleteTitlePreset {
                input: id,
                index: 0,
            })
            .unwrap();
        assert_eq!(title(&state).preset, Some(0), "the selected one moved up");
        assert_eq!(
            state.apply(&Command::SelectTitlePreset {
                input: id,
                index: 5
            }),
            Err(Rejection::NoSuchPreset(5))
        );
        assert_eq!(
            state.apply(&Command::SetTitlePresets {
                input: id,
                presets: vec![TitlePreset {
                    name: "x".into(),
                    fields: [("Pas un nom".to_owned(), String::new())].into(),
                }],
                selected: None,
            }),
            Err(Rejection::InvalidTitlePresets)
        );
        // Hidden fields, kept in the project too.
        state
            .apply(&Command::SetTitleFieldVisible {
                input: id,
                field: "Fonction".into(),
                visible: false,
            })
            .unwrap();
        assert!(title(&state).hidden.contains("Fonction"));
        let position = TitlePosition {
            x: -40,
            y: 25,
            scale_pct: 80,
        };
        state
            .apply(&Command::SetTitlePosition {
                input: id,
                position,
            })
            .unwrap();
        assert_eq!(
            state.apply(&Command::SetTitlePosition {
                input: id,
                position: TitlePosition {
                    scale_pct: 5,
                    ..position
                },
            }),
            Err(Rejection::InvalidTitlePosition)
        );
        let mut other = State::new(state.format);
        other
            .apply(&Command::LoadProject {
                project: Box::new(state.project()),
            })
            .unwrap();
        assert!(other.load_problems.is_empty(), "{:?}", other.load_problems);
        let (a, b) = (title(&state), title(&other));
        assert_eq!(
            (&a.presets, a.preset, a.position, &a.fields, &a.hidden),
            (&b.presets, b.preset, b.position, &b.fields, &b.hidden)
        );
    }

    /// H3: a title coming into an overlay plays its entry; taken out, it plays its exit while
    /// the channel stays on, and the channel goes off when the exit has ended. Toggled back
    /// meanwhile, it enters again; `OverlayOff` takes it off at once.
    #[test]
    fn titles_animate_in_and_out_of_overlays() {
        use crate::title::{TitleMotion, TitleTemplate};
        let mut rig = Rig::new(FrameRate::FPS_50);
        let epoch = Instant::now();
        rig.controller
            .set_stream_clock(vma_clock::StreamClock::new(epoch, 0));
        rig.color();
        let colour = rig.controller.state().inputs[0].id;
        rig.send(Command::AddInput {
            spec: InputSpec::Title {
                template: TitleTemplate::Builtin("bandeau".into()),
            },
            name: None,
        });
        let id = rig.controller.state().inputs[1].id;
        let channel = OverlayChannel::ALL[0];
        let motion = |rig: &Rig| {
            rig.controller.state().inputs[1]
                .title
                .as_ref()
                .unwrap()
                .animation
                .map(|a| a.motion)
        };
        let on = |rig: &Rig| rig.controller.state().overlay(channel).shows(id);
        rig.send(Command::OverlayIn { channel, input: id });
        assert_eq!(motion(&rig), Some(TitleMotion::In));
        assert!(on(&rig));
        // Out: the exit (250 ms for « bandeau ») plays, the channel stays on meanwhile.
        rig.send(Command::OverlayOut { channel });
        assert_eq!(motion(&rig), Some(TitleMotion::Out));
        assert!(on(&rig), "still on while it leaves");
        rig.controller.poll_title_exits_at(1_000_000);
        assert!(on(&rig));
        // Toggled back before the end: in again, nothing left to take off.
        rig.send(Command::OverlayToggle { channel, input: id });
        assert_eq!(motion(&rig), Some(TitleMotion::In));
        rig.controller.poll_title_exits_at(u64::MAX);
        assert!(on(&rig));
        // Out again, and the exit's end passes: off.
        rig.send(Command::OverlayToggle { channel, input: id });
        assert!(on(&rig));
        rig.controller.poll_title_exits_at(u64::MAX);
        assert!(!on(&rig));
        assert!(rig.controller.state().overlay(channel).immediate);
        // In and off at once: no exit.
        rig.send(Command::OverlayIn { channel, input: id });
        rig.send(Command::OverlayOff { channel });
        assert!(!on(&rig));
        assert_eq!(motion(&rig), Some(TitleMotion::In));
        // Its exit played, then cut to the Program: it enters there instead of staying hidden.
        rig.send(Command::OverlayIn { channel, input: id });
        rig.send(Command::OverlayOut { channel });
        rig.controller.poll_title_exits_at(u64::MAX);
        assert_eq!(motion(&rig), Some(TitleMotion::Out));
        rig.send(Command::SetPreview { input: colour });
        assert_eq!(motion(&rig), Some(TitleMotion::Out));
        rig.send(Command::SetPreview { input: id });
        assert_eq!(motion(&rig), Some(TitleMotion::In));
        // Every step is in the journal (the derived ones under the command's id).
        let text = rig.journal_text();
        assert!(text.contains("TitleAnimate"), "{text}");
        assert!(text.contains("OverlayOff"), "{text}");
    }

    /// F3: a mark is stamped with the instant it arrives, on the pipelines' clock; the
    /// journal keeps that instant, so a replay gives the same events.
    #[test]
    fn replay_marks_are_stamped_and_replayed() {
        let mut rig = Rig::new(FrameRate::FPS_50);
        let epoch = Instant::now();
        rig.controller
            .set_stream_clock(vma_clock::StreamClock::new(epoch, 1_000_000_000_000));
        rig.send(Command::ReplayMark {
            mark: crate::replay::Mark::Last { seconds: 5 },
            at_ns: None,
        });
        let after = Instant::now();
        let events = rig.reader.load().replay.events.clone();
        assert_eq!(events.len(), 1);
        let out = events[0].out_ns;
        let span = |i: Instant| 1_000_000_000_000 + i.duration_since(epoch).as_nanos() as u64;
        assert!((1_000_000_000_000..=span(after)).contains(&out), "{out}");
        assert_eq!(events[0].in_ns, out - 5_000_000_000);
        let text = rig.journal_text();
        assert!(text.contains(&format!(r#""at_ns":{out}"#)), "{text}");
        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        assert_eq!(replay(fresh, &text).unwrap(), *rig.reader.load());
    }

    /// Phase 5: a command sent with a reply learns its outcome once applied (the API answers
    /// its client with it); the headless engine publishes what it applies.
    #[test]
    fn a_command_learns_its_outcome() {
        let (commands, state) = headless(State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        }))
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let answer = |tx: std::sync::mpsc::Sender<(CommandId, Outcome)>| {
            move |id, outcome: &Outcome| {
                let _ = tx.send((id, outcome.clone()));
            }
        };
        let add = Command::AddInput {
            spec: InputSpec::Color {
                color: Rgb8::new(1, 2, 3),
            },
            name: None,
        };
        let id = commands
            .send_then(Source::Api, add, answer(tx.clone()))
            .unwrap();
        let (got, outcome) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!((got, outcome), (id, Outcome::Ok));
        assert_eq!(state.load().inputs.len(), 1);
        commands
            .send_then(Source::Api, Command::Transition { button: 9 }, answer(tx))
            .unwrap();
        let (_, outcome) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(outcome, Outcome::Rejected(r) if r.contains("button 9")));
    }

    /// ADR 0013: the seed of the keys is journaled, so a replay gives the inputs their keys.
    #[test]
    fn a_replay_gives_the_inputs_their_keys() {
        let mut rig = Rig::new(FrameRate::FPS_50);
        rig.send(Command::SeedInputKeys { seed: 0x5EED_1234 });
        rig.color();
        rig.color();
        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        let replayed = replay(fresh, &rig.journal_text()).unwrap();
        let live = rig.reader.load();
        assert_eq!(replayed, *live);
        assert_ne!(live.inputs[0].key, live.inputs[1].key);
    }

    /// D9 (HTML): page commands are journaled in full (credentials of an address excepted)
    /// and a replay gives the same state.
    #[test]
    fn html_commands_are_journaled_and_replayed() {
        use crate::command::HtmlUrl;
        let mut rig = Rig::new(FrameRate::FPS_50);
        rig.send(Command::AddInput {
            spec: InputSpec::Html {
                url: HtmlUrl::new("file:///scores/board.html"),
                size: None,
                css: None,
            },
            name: None,
        });
        let page = rig.controller.state().inputs.last().unwrap().id;
        rig.send(Command::HtmlData {
            input: page,
            json: r#"{"home":3}"#.into(),
        });
        rig.send(Command::HtmlScript {
            input: page,
            script: "tick()".into(),
        });
        rig.send(Command::SetHtmlUrl {
            input: page,
            url: HtmlUrl::new("https://op:s3cret@scores.example/live.html"),
        });
        rig.send(Command::HtmlReload { input: page });
        let text = rig.journal_text();
        assert!(text.contains(r#""json":"{\"home\":3}""#), "{text}");
        assert!(text.contains("tick()"));
        assert!(text.contains("https://***@scores.example/live.html"));
        assert!(!text.contains("s3cret"), "{text}");
        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        let replayed = replay(fresh, &text).unwrap();
        // The same state, but for the credentials, never written.
        let mut expected = (*rig.reader.load()).clone();
        if let InputSpec::Html { url, .. } = &mut expected.inputs[0].spec {
            *url = HtmlUrl::new("https://***@scores.example/live.html");
        }
        assert_eq!(replayed, expected);
    }

    /// C13: every audio setting goes through a command, is journaled (−∞ included), comes
    /// back by replay, and reaches `vma-audio` through the audio plan.
    #[test]
    fn audio_settings_are_journaled_replayed_and_published() {
        use crate::audio_plan::audio_plan_channel;
        use crate::command::Db;
        use vma_audio::SoloMode;
        use vma_core::{AudioBus, OutputId};

        let mut rig = Rig::new(FrameRate::FPS_50);
        let (writer, audio_plan) = audio_plan_channel();
        rig.controller.set_audio_plan(writer);
        rig.send(Command::AddInput {
            spec: InputSpec::File {
                path: "clip.mkv".into(),
            },
            name: None,
        });
        let file = rig.controller.state().inputs.last().unwrap().id;
        let color = rig.color();
        let commands = [
            Command::SetInputGain {
                input: file,
                db: Db::new(-12.5).unwrap(),
            },
            Command::SetInputGain {
                input: file,
                db: Db::SILENT,
            },
            Command::SetInputMute {
                input: file,
                mute: true,
            },
            Command::SetInputSolo {
                input: file,
                solo: true,
            },
            Command::SetInputDelay {
                input: file,
                ms: 80,
            },
            Command::SetInputBus {
                input: file,
                bus: AudioBus::B,
                on: true,
            },
            Command::SetAudioFollowVideo {
                input: file,
                on: false,
            },
            Command::SetBusGain {
                bus: AudioBus::A,
                db: Db::new(3.0).unwrap(),
            },
            Command::SetBusMute {
                bus: AudioBus::Master,
                mute: true,
            },
            Command::SetOutputBus {
                output: OutputId(1),
                bus: AudioBus::A,
            },
            Command::SetMonitor {
                device: Some(crate::DeviceId("casque".into())),
                solo_mode: SoloMode::Pfl,
            },
            // Refused: a colour has no sound; out of range.
            Command::SetInputMute {
                input: color,
                mute: true,
            },
            Command::SetInputDelay {
                input: file,
                ms: 1_001,
            },
        ];
        for command in commands {
            rig.send(command);
        }
        let text = rig.journal_text();
        assert!(text.contains(r#""db":"-inf""#), "{text}");
        assert!(text.contains(r#""SetMonitor""#), "{text}");
        assert_eq!(text.matches(r#""Rejected""#).count(), 2, "{text}");

        let state = rig.reader.load();
        let audio = state.input(file).unwrap().audio.unwrap();
        assert_eq!(audio.gain, Db::SILENT);
        assert!(audio.mute && audio.solo && !audio.follow_video);
        assert_eq!((audio.delay_ms, audio.sends), (80, [true, false, true]));
        assert_eq!(state.output(OutputId(1)).unwrap().bus, AudioBus::A);
        assert_eq!(state.audio_plan(), audio_plan.read().unwrap());

        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        assert_eq!(replay(fresh, &text).unwrap(), *state);
    }

    #[test]
    fn snapshot_and_plan_follow_every_change() {
        let mut rig = Rig::new(FrameRate::FPS_50);
        assert_eq!(rig.reader.load().version, 0);
        rig.color();
        rig.color();
        rig.send(Command::Cut);
        let state = rig.reader.load();
        assert_eq!(state.version, 3);
        assert_eq!(rig.tick().version, 3);
        assert_eq!(rig.feedback.plan_version(), 3);
        rig.send(Command::Transition { button: 9 });
        assert_eq!(rig.reader.load().version, 3, "refused: no new version");
    }

    #[test]
    fn fade_to_black_of_the_outputs_takes_the_set_duration_at_every_rate() {
        // B11 (engine side): the k-th tick shows (k + 1) / frames, black after `frames`
        // ticks, back to Program on the second command; the Program itself never changes.
        for rate in FrameRate::MASTER_RATES {
            for ms in [0, 40, 500, 1000] {
                let mut rig = Rig::new(rate);
                let a = rig.color();
                rig.send(Command::SetFadeToBlackDuration { ms });
                let frames = crate::TransitionSetting::fade(ms)
                    .frames(rate)
                    .map_or(1, |f| f as usize);
                for _ in 0..3 {
                    assert_eq!(rig.tick().fade_to_black, 0.0);
                }
                for back in [false, true] {
                    rig.send(Command::FadeToBlack);
                    for k in 0..frames + 2 {
                        let c = rig.tick();
                        let along = ((k + 1).min(frames) as f32) / frames as f32;
                        let want = if back { 1.0 - along } else { along };
                        assert!(
                            (c.fade_to_black - want).abs() < 1e-6,
                            "{rate} {ms} ms tick {k}: {} instead of {want}",
                            c.fade_to_black
                        );
                        assert_eq!(c.single(), Some(Some(a)), "Program unchanged");
                        assert_eq!(rig.feedback.fade_to_black(), c.fade_to_black);
                    }
                }
            }
        }
    }

    #[test]
    fn fade_to_black_turned_back_half_way_returns_at_the_same_pace() {
        let mut rig = Rig::new(FrameRate::FPS_50);
        rig.color();
        rig.send(Command::FadeToBlack); // 1000 ms: 50 ticks
        for _ in 0..10 {
            rig.tick();
        }
        assert!((rig.feedback.fade_to_black() - 0.2).abs() < 1e-6);
        rig.send(Command::FadeToBlack);
        let back: Vec<f32> = (0..11).map(|_| rig.tick().fade_to_black).collect();
        assert!(back[8] > 0.0 && back[9] == 0.0, "10 ticks back: {back:?}");
        // Skipped ticks count: the fade follows the frame index.
        rig.send(Command::FadeToBlack);
        rig.frame += 24;
        assert!((rig.tick().fade_to_black - 25.0 / 50.0).abs() < 1e-6);
    }

    /// Writes the logs of a test into a buffer.
    #[derive(Debug, Clone, Default)]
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
    fn secrets_never_reach_the_journal_the_logs_nor_the_published_state() {
        // B13 (engine side).
        use crate::output_spec::{OutputSpec, RtmpSpec, Secret, SrtSpec};
        const KEY: &str = "live_7d1f0c9a5e";
        const PASSPHRASE: &str = "correct horse battery";
        let logs = Logs::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let mut rig = Rig::new(FrameRate::FPS_50);
        tracing::subscriber::with_default(subscriber, || {
            // With a single scoped subscriber, tracing caches the interest of a log line for
            // the thread that registers it: another test thread (no subscriber) hitting the
            // refusal line first would make it « never ». Register it from here (a rig of
            // its own), then recompute: once registered, nobody else can.
            Rig::new(FrameRate::FPS_50).send(Command::RemoveOutput {
                output: vma_core::OutputId(99),
            });
            tracing::callsite::rebuild_interest_cache();
            let rtmp = OutputSpec::Rtmp(RtmpSpec {
                url: "rtmps://live.example.net/app".into(),
                key: Secret::new(KEY),
                video_kbps: None,
            });
            rig.send(Command::AddOutput {
                spec: rtmp.clone(),
                name: None,
            });
            rig.send(Command::AddOutput {
                spec: OutputSpec::Srt(SrtSpec {
                    host: "10.0.0.2".into(),
                    passphrase: Secret::new(PASSPHRASE),
                    ..SrtSpec::default()
                }),
                name: None,
            });
            // C13: an SRT input, accepted, then refused (latency) and logged with its command.
            let input = crate::command::SrtSource {
                host: "10.0.0.3".into(),
                passphrase: Secret::new(PASSPHRASE),
                ..crate::command::SrtSource::default()
            };
            rig.send(Command::AddInput {
                spec: InputSpec::Srt(input.clone()),
                name: None,
            });
            rig.send(Command::AddInput {
                spec: InputSpec::Srt(crate::command::SrtSource {
                    latency_ms: 5,
                    ..input
                }),
                name: None,
            });
            rig.send(Command::StartStreaming { slot: None });
            // Refused (running), logged with the command.
            rig.send(Command::UpdateOutput {
                output: vma_core::OutputId(2),
                spec: rtmp,
            });
            rig.controller.io_event(IoEvent::OutputFailed {
                output: vma_core::OutputId(2),
                run: 1,
                reason: "connection refused".into(),
            });
            rig.send(Command::StopStreaming { slot: None });
        });
        let journal = rig.journal_text();
        let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        let state = serde_json::to_string(&*rig.reader.load()).unwrap();
        assert!(
            journal.contains("AddOutput") && journal.contains("***"),
            "{journal}"
        );
        assert!(journal.contains(r#""Srt":{"mode":"caller""#), "{journal}");
        assert!(logs.contains("SRT latency 5 ms"), "{logs}");
        assert!(logs.contains("command refused"), "{logs}");
        for (what, text) in [("journal", &journal), ("logs", &logs), ("state", &state)] {
            for secret in [KEY, PASSPHRASE] {
                assert!(!text.contains(secret), "{secret} in the {what}:\n{text}");
            }
        }
        // The journal replays up to the start, which needs the secrets again.
        let fresh = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        let error = replay(fresh, &journal).unwrap_err().to_string();
        assert!(
            error.contains("secret") && error.contains("missing"),
            "{error}"
        );
    }
}
