//! The guests' return (ADR 0019 § 4, question C; step 7B.4): each guest receives, by WHEP,
//! the Program at 1280×720 and its mix-minus (the Master without its own voice, ADR 0007
//! amendment of 2026-11-28).
//!
//! ```text
//! OutputHub ─► ReturnFeed ─┬─► shared H264 encoder (scaled to 1280×720) ─┬─► session 1: pay ─► webrtcbin
//!   (one consumer)         │   (started while a session needs it)       └─► session 2: …
//!                          ├─► shared VP8 encoder (a guest without H264)
//!                          └─► each session's mix-minus ─► Opus ─► its webrtcbin
//! ```
//!
//! - The picture is **encoded once** per codec, whatever the number of guests: H264 by the
//!   encoder ladder (hardware first), at a fixed bit rate, no B-frames, a key frame every 2 s
//!   and whenever a guest asks for one (a new session, a PLI; at most every 500 ms); VP8 in
//!   software for a guest that offers no H264.
//! - Each session is a pipeline of its own (`appsrc` → payloader → `webrtcbin`, and its
//!   mix-minus → Opus): a session that fails touches no other. Its times start at its first
//!   key frame.
//! - The sessions are negotiated like a guest's offer (`guest.rs`), sending.
//!
//! Everything here runs on `vma-io` (sessions, encoders), on the return's output thread (the
//! frames) and on GStreamer's threads (encoded pictures): never on the render thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use vma_core::{FrameRate, InputId, OutputId, Resolution};
use vma_engine::{AUDIO_CHANNELS, AUDIO_RATE, GuestDoors, OutputConsumer, OutputFrame, OutputHub};

use crate::guest::{Codec, Pick, Way};
use crate::output::encoder::{self, VideoTuning};

/// The hub slot of the return: never an operator's output (theirs count from 1).
pub(crate) const RETURN_OUTPUT: OutputId = OutputId(u32::MAX);
/// Size of the return's picture.
const SIZE: (u32, u32) = (1280, 720);
/// Its bit rate, constant.
const KBPS: u32 = 2_500;
/// Seconds between two key frames.
const GOP_SECONDS: u32 = 2;
/// Key frames asked for no more often than this.
const KEY_FRAME_EVERY: Duration = Duration::from_millis(500);
/// Pictures and sound queued in a session before it drops (it never holds the others back).
const SESSION_QUEUE: u64 = 4 * 1024 * 1024;

/// The codec a shared encoder produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Video {
    H264,
    Vp8,
}

impl Video {
    const ALL: [Self; 2] = [Self::H264, Self::Vp8];

    fn index(self) -> usize {
        match self {
            Self::H264 => 0,
            Self::Vp8 => 1,
        }
    }
}

/// What the return's output thread and the encoders' threads share.
#[derive(Default)]
struct Taps {
    /// The picture input of each running encoder ([`Video::index`]).
    encoders: [Option<gst_app::AppSrc>; 2],
    /// Per encoder: the PTS of its first picture in, then how much later its pictures come
    /// out (the encoders' base class moves them by 1000 h, to keep their DTS positive).
    first_in: [Option<u64>; 2],
    shift: [Option<u64>; 2],
    sessions: Vec<Tap>,
}

/// One session's ends.
struct Tap {
    id: u64,
    guest: InputId,
    video: Video,
    pictures: gst_app::AppSrc,
    sound: gst_app::AppSrc,
    /// Its time 0: the PTS of the first key frame it got, as the picture went in (the sound's
    /// time line; `None`: waiting for one).
    origin_ns: Option<u64>,
}

fn lock(taps: &Mutex<Taps>) -> std::sync::MutexGuard<'_, Taps> {
    taps.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The return's end of the hub: every frame of the Program.
struct ReturnFeed {
    taps: Arc<Mutex<Taps>>,
    rate: FrameRate,
}

impl OutputConsumer for ReturnFeed {
    fn consume(&mut self, frame: Arc<OutputFrame>) {
        let mut taps = lock(&self.taps);
        let Taps {
            encoders, first_in, ..
        } = &mut *taps;
        for (encoder, first) in encoders.iter().zip(first_in) {
            let Some(encoder) = encoder else {
                continue;
            };
            match picture(Arc::clone(&frame), self.rate) {
                Ok(buffer) => {
                    if first.is_none() {
                        *first = buffer.pts().map(gst::ClockTime::nseconds);
                    }
                    let _ = encoder.push_buffer(buffer);
                }
                Err(e) => tracing::debug!(error = %e, "return picture not wrapped"),
            }
        }
        for tap in &taps.sessions {
            let Some(origin) = tap.origin_ns else {
                continue;
            };
            let samples = frame
                .minus_for(tap.guest)
                .unwrap_or_else(|| frame.audio(vma_core::AudioBus::Master));
            if let Some(buffer) = sound(&frame, samples, origin) {
                let _ = tap.sound.push_buffer(buffer);
            }
        }
    }
}

struct Nv12(Arc<OutputFrame>);

impl AsRef<[u8]> for Nv12 {
    fn as_ref(&self) -> &[u8] {
        &self.0.nv12
    }
}

/// The Program's picture, its memory shared (no copy).
fn picture(frame: Arc<OutputFrame>, rate: FrameRate) -> Result<gst::Buffer, gst::glib::BoolError> {
    let (width, height) = (frame.resolution.width(), frame.resolution.height());
    let luma = frame.luma_stride();
    let offsets = [0, luma * height as usize];
    let stride = |b: usize| i32::try_from(b).unwrap_or(i32::MAX);
    let strides = [stride(luma), stride(frame.chroma_stride())];
    // From frame 0, as the sound's samples are counted (`OutputFrame::pts_ns` carries the
    // engine's own origin).
    let pts = vma_engine::video_pts_ns(rate, frame.index);
    let duration =
        vma_engine::video_pts_ns(rate, frame.index.saturating_add(1)).saturating_sub(pts);
    let mut buffer = gst::Buffer::from_slice(Nv12(frame));
    let b = buffer.make_mut();
    b.set_pts(gst::ClockTime::from_nseconds(pts));
    b.set_duration(gst::ClockTime::from_nseconds(duration));
    gst_video::VideoMeta::add_full(
        b,
        gst_video::VideoFrameFlags::empty(),
        gst_video::VideoFormat::Nv12,
        width,
        height,
        &offsets,
        &strides,
    )?;
    Ok(buffer)
}

/// Time of output sample `sample`, in ns.
fn sample_ns(sample: u64) -> u64 {
    let ns = u128::from(sample) * 1_000_000_000;
    u64::try_from(ns.div_ceil(u128::from(AUDIO_RATE))).unwrap_or(u64::MAX)
}

/// `samples` (of `frame`), timed from `origin_ns`; `None` before it.
fn sound(frame: &OutputFrame, samples: &[f32], origin_ns: u64) -> Option<gst::Buffer> {
    let count = (samples.len() / AUDIO_CHANNELS) as u64;
    if count == 0 {
        return None;
    }
    let start = sample_ns(frame.audio_first_sample);
    let pts = start.checked_sub(origin_ns)?;
    let end = sample_ns(frame.audio_first_sample + count).saturating_sub(origin_ns);
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut buffer = gst::Buffer::from_mut_slice(bytes);
    let b = buffer.make_mut();
    b.set_pts(gst::ClockTime::from_nseconds(pts));
    b.set_duration(gst::ClockTime::from_nseconds(end.saturating_sub(pts)));
    if frame.discont {
        b.set_flags(gst::BufferFlags::DISCONT);
    }
    Some(buffer)
}

/// An `appsrc` that drops its oldest buffers when full (GStreamer ≥ 1.20), `max_buffers` at
/// most if given: a slow consumer never holds the return back.
fn leaky(src: &gst_app::AppSrc, max_buffers: Option<u64>) {
    if src.find_property("leaky-type").is_some() {
        src.set_property_from_str("leaky-type", "downstream");
    }
    if let Some(max) = max_buffers
        && src.find_property("max-buffers").is_some()
    {
        src.set_property("max-buffers", max);
    }
}

/// A shared encoder: Program → 1280×720 → H264 or VP8 → every session of that codec.
struct Encoder {
    pipeline: gst::Pipeline,
    element: gst::Element,
    last_key: Option<Instant>,
}

impl Encoder {
    fn start(
        video: Video,
        source: Resolution,
        rate: FrameRate,
        taps: &Arc<Mutex<Taps>>,
    ) -> Result<(Self, gst_app::AppSrc), String> {
        let error = |e: &dyn std::fmt::Display| format!("return encoder: {e}");
        let gop = (rate.num().div_ceil(rate.den().max(1)) * GOP_SECONDS).max(1);
        let (element, tail) = match video {
            Video::H264 => {
                let (element, candidate, choice) =
                    encoder::select(encoder::H264, encoder::probe_element)
                        .map_err(|skipped| error(&encoder::list(&skipped)))?;
                encoder::tune_video(
                    &element,
                    candidate.family,
                    VideoTuning {
                        kbps: KBPS,
                        cbr: true,
                        gop,
                    },
                );
                // As little delay as each family allows.
                for (name, value) in [
                    ("zerolatency", "true"),
                    ("tune", "ultra-low-latency"),
                    ("rc-lookahead", "0"),
                ] {
                    encoder::set(&element, name, value);
                }
                tracing::info!(encoder = %choice, "guests' return: H264");
                (
                    element,
                    // Constrained baseline: what every browser decodes, and what the
                    // guests offer to receive.
                    "capsfilter caps=video/x-h264,profile=constrained-baseline \
                     ! h264parse config-interval=-1 \
                     ! capsfilter caps=video/x-h264,stream-format=byte-stream,alignment=au",
                )
            }
            Video::Vp8 => {
                let element = gst::ElementFactory::make("vp8enc")
                    .property("deadline", 1i64)
                    .property("cpu-used", 8i32)
                    .property(
                        "target-bitrate",
                        i32::try_from(KBPS * 1000).unwrap_or(i32::MAX),
                    )
                    .property("keyframe-max-dist", i32::try_from(gop).unwrap_or(100))
                    .property("lag-in-frames", 0i32)
                    .build()
                    .map_err(|e| error(&e))?;
                encoder::set(&element, "error-resilient", "partitions");
                tracing::info!("guests' return: VP8");
                (element, "capsfilter caps=video/x-vp8")
            }
        };
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "NV12")
            .field("width", i32::try_from(source.width()).unwrap_or(1920))
            .field("height", i32::try_from(source.height()).unwrap_or(1080))
            .field(
                "framerate",
                gst::Fraction::new(rate.num() as i32, rate.den() as i32),
            )
            .build();
        let input = gst_app::AppSrc::builder()
            .name("vma_return")
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(true)
            .do_timestamp(false)
            .block(false)
            .build();
        leaky(&input, Some(2));
        let scale = gst::parse::bin_from_description(
            &format!(
                "videoscale ! video/x-raw,width={},height={} ! videoconvert",
                SIZE.0, SIZE.1
            ),
            true,
        )
        .map_err(|e| error(&e))?;
        let parse = gst::parse::bin_from_description(tail, true).map_err(|e| error(&e))?;
        let sink = gst_app::AppSink::builder().sync(false).build();
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([
                input.upcast_ref::<gst::Element>(),
                scale.upcast_ref(),
                &element,
                parse.upcast_ref(),
                sink.upcast_ref(),
            ])
            .map_err(|e| error(&e))?;
        gst::Element::link_many([
            input.upcast_ref::<gst::Element>(),
            scale.upcast_ref(),
            &element,
            parse.upcast_ref(),
            sink.upcast_ref(),
        ])
        .map_err(|e| error(&e))?;
        let taps_out = Arc::clone(taps);
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(buffer) = sample.buffer_owned() {
                        deliver(&taps_out, video, buffer);
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        pipeline.use_clock(Some(&crate::clock::master_clock()));
        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(error(&e));
        }
        Ok((
            Self {
                pipeline,
                element,
                last_key: None,
            },
            input,
        ))
    }

    /// Asks for a key frame, at most every [`KEY_FRAME_EVERY`].
    fn key_frame(&mut self, now: Instant) {
        if self
            .last_key
            .is_some_and(|at| now.duration_since(at) < KEY_FRAME_EVERY)
        {
            return;
        }
        self.last_key = Some(now);
        let event = gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        if !self.element.send_event(event) {
            tracing::debug!("return encoder ignored a key frame request");
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// An encoded picture to every session of its codec: from its first key frame on, timed from
/// it.
fn deliver(taps: &Mutex<Taps>, video: Video, buffer: gst::Buffer) {
    let mut taps = lock(taps);
    let key = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
    let Some(out) = buffer.pts().map(gst::ClockTime::nseconds) else {
        return;
    };
    let slot = video.index();
    let shift = match taps.shift.get(slot).copied().flatten() {
        Some(shift) => shift,
        None => {
            let Some(first) = taps.first_in.get(slot).copied().flatten() else {
                return;
            };
            let shift = out.saturating_sub(first);
            if let Some(s) = taps.shift.get_mut(slot) {
                *s = Some(shift);
            }
            shift
        }
    };
    // As the picture went in: the sound's time line.
    let pts = out.saturating_sub(shift);
    for tap in taps.sessions.iter_mut().filter(|t| t.video == video) {
        let origin = match tap.origin_ns {
            Some(origin) => origin,
            None if key => *tap.origin_ns.insert(pts),
            None => continue,
        };
        let Some(at) = pts.checked_sub(origin) else {
            continue;
        };
        let mut copy = buffer.copy();
        copy.make_mut().set_pts(gst::ClockTime::from_nseconds(at));
        copy.make_mut().set_dts(gst::ClockTime::NONE);
        if tap.pictures.push_buffer(copy).is_err() {
            tracing::debug!(session = tap.id, "return session no longer takes pictures");
        }
    }
}

/// One guest's return session, on `vma-io`.
struct Session {
    id: u64,
    guest: InputId,
    video: Video,
    pipeline: gst::Pipeline,
    negotiation: crate::guest::Session,
    wants_key: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// The guests' return, run by `vma-io`.
pub(crate) struct Returns {
    hub: OutputHub,
    doors: GuestDoors,
    rate: FrameRate,
    resolution: Resolution,
    taps: Arc<Mutex<Taps>>,
    encoders: [Option<Encoder>; 2],
    sessions: Vec<Session>,
    /// The guest inputs `vma-io` has open.
    guests: Vec<InputId>,
    attached: bool,
    next_id: u64,
}

impl std::fmt::Debug for Returns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Returns")
            .field("sessions", &self.sessions.len())
            .field("guests", &self.guests)
            .finish_non_exhaustive()
    }
}

impl Returns {
    pub(crate) fn new(
        hub: OutputHub,
        doors: GuestDoors,
        rate: FrameRate,
        resolution: Resolution,
    ) -> Self {
        Self {
            hub,
            doors,
            rate,
            resolution,
            taps: Arc::default(),
            encoders: [None, None],
            sessions: Vec::new(),
            guests: Vec::new(),
            attached: false,
            next_id: 1,
        }
    }

    /// A guest input opened: its return door is watched.
    pub(crate) fn open(&mut self, guest: InputId) {
        if !self.guests.contains(&guest) {
            self.guests.push(guest);
        }
    }

    /// A guest input closed: its return ends.
    pub(crate) fn close(&mut self, guest: InputId) {
        self.guests.retain(|g| *g != guest);
        self.sessions.retain(|s| s.guest != guest);
        lock(&self.taps).sessions.retain(|t| t.guest != guest);
        self.settle();
    }

    /// Takes the offers waiting, ends the sessions that are over, starts and stops what they
    /// need.
    pub(crate) fn tick(&mut self, now: Instant) {
        for guest in self.guests.clone() {
            let door = self.doors.return_door(guest);
            if let Some(offer) = door.take_offer() {
                self.session(guest, door, offer);
            }
        }
        let mut ended = Vec::new();
        for session in &self.sessions {
            if let Some(reason) = session.negotiation.poll(now) {
                tracing::info!(guest = %session.guest, session = session.id, %reason, "guest's return ended");
                ended.push(session.id);
            }
        }
        if !ended.is_empty() {
            self.sessions.retain(|s| !ended.contains(&s.id));
            lock(&self.taps).sessions.retain(|t| !ended.contains(&t.id));
        }
        self.settle();
        for session in &self.sessions {
            if session.wants_key.swap(false, Ordering::AcqRel)
                && let Some(Some(encoder)) = self.encoders.get_mut(session.video.index())
            {
                encoder.key_frame(now);
            }
        }
    }

    /// Encoders running for the codecs in use, none for the others; the hub fed while a
    /// session lives.
    fn settle(&mut self) {
        for video in Video::ALL {
            let used = self.sessions.iter().any(|s| s.video == video);
            let slot = video.index();
            let running = self.encoders.get(slot).is_some_and(Option::is_some);
            if used && !running {
                match Encoder::start(video, self.resolution, self.rate, &self.taps) {
                    Ok((encoder, input)) => {
                        if let Some(e) = self.encoders.get_mut(slot) {
                            *e = Some(encoder);
                        }
                        let mut taps = lock(&self.taps);
                        if let Some(e) = taps.encoders.get_mut(slot) {
                            *e = Some(input);
                        }
                        if let Some(first) = taps.first_in.get_mut(slot) {
                            *first = None;
                        }
                        if let Some(shift) = taps.shift.get_mut(slot) {
                            *shift = None;
                        }
                    }
                    Err(reason) => {
                        tracing::warn!(%reason, "guests' return not encoded");
                        self.sessions.retain(|s| s.video != video);
                        lock(&self.taps).sessions.retain(|t| t.video != video);
                    }
                }
            } else if !used && running {
                if let Some(e) = lock(&self.taps).encoders.get_mut(slot) {
                    *e = None;
                }
                if let Some(e) = self.encoders.get_mut(slot) {
                    *e = None;
                }
            }
        }
        let wanted = !self.sessions.is_empty();
        if wanted && !self.attached {
            let feed = ReturnFeed {
                taps: Arc::clone(&self.taps),
                rate: self.rate,
            };
            match self.hub.attach(RETURN_OUTPUT, Box::new(feed)) {
                Ok(()) => self.attached = true,
                Err(e) => tracing::warn!(error = %e, "guests' return not attached"),
            }
        } else if !wanted && self.attached {
            self.hub.detach(RETURN_OUTPUT);
            self.attached = false;
        }
    }

    fn session(
        &mut self,
        guest: InputId,
        door: vma_engine::GuestDoor,
        offer: vma_engine::GuestOffer,
    ) {
        let built = crate::guest::parse(&offer.sdp)
            .and_then(|sdp| crate::guest::picks_for(&sdp, Way::ToGuest))
            .and_then(|picks| session_pipeline(&picks));
        let (pipeline, webrtc, video, pictures, sound, wants_key) = match built {
            Ok(parts) => parts,
            Err(reason) => {
                tracing::info!(%guest, %reason, "guest's return refused");
                crate::guest::refuse(&door, offer, reason);
                return;
            }
        };
        pipeline.use_clock(Some(&crate::clock::master_clock()));
        watch_errors(&pipeline, guest);
        if let Err(e) = pipeline.set_state(gst::State::Playing) {
            let _ = pipeline.set_state(gst::State::Null);
            crate::guest::refuse(&door, offer, format!("cannot start: {e}"));
            return;
        }
        let negotiation = crate::guest::negotiate(door, offer, &webrtc);
        let id = self.next_id;
        self.next_id += 1;
        tracing::info!(%guest, session = id, ?video, "guest's return opened");
        wants_key.store(true, Ordering::Release);
        lock(&self.taps).sessions.push(Tap {
            id,
            guest,
            video,
            pictures,
            sound,
            origin_ns: None,
        });
        self.sessions.push(Session {
            id,
            guest,
            video,
            pipeline,
            negotiation,
            wants_key,
        });
    }
}

/// Logs the errors of a session's pipeline (it is ended by ICE or the guest; an error here
/// would otherwise go unseen).
fn watch_errors(pipeline: &gst::Pipeline, guest: InputId) {
    if let Some(bus) = pipeline.bus() {
        bus.set_sync_handler(move |_, message| {
            if let gst::MessageView::Error(e) = message.view() {
                tracing::warn!(%guest, error = %e.error(), debug = ?e.debug(), "guest's return");
            }
            gst::BusSyncReply::Drop
        });
    }
}

type SessionParts = (
    gst::Pipeline,
    gst::Element,
    Video,
    gst_app::AppSrc,
    gst_app::AppSrc,
    Arc<AtomicBool>,
);

/// `appsrc (encoded) ! payloader ! webrtcbin` and `appsrc (mix-minus) ! Opus ! webrtcbin`,
/// sending with the offer's payload types.
fn session_pipeline(picks: &[Pick]) -> Result<SessionParts, String> {
    let error = |e: &dyn std::fmt::Display| format!("return session: {e}");
    let video = picks
        .iter()
        .find(|p| !matches!(p.codec, Codec::Opus))
        .ok_or_else(|| "the offer receives no VP8 or H264 video".to_owned())?;
    let audio = picks.iter().find(|p| matches!(p.codec, Codec::Opus));
    let (kind, encoded_caps, pay) = match &video.codec {
        Codec::H264 { .. } => (
            Video::H264,
            "video/x-h264,stream-format=byte-stream,alignment=au",
            format!(
                "rtph264pay pt={} config-interval=-1 aggregate-mode=zero-latency",
                video.pt
            ),
        ),
        _ => (
            Video::Vp8,
            "video/x-vp8",
            format!("rtpvp8pay pt={} picture-id-mode=15-bit", video.pt),
        ),
    };
    // Our caps to send: the offer's payload type; the level is the encoder's (the payloader
    // gives it), constrained baseline whatever the level.
    let without_extensions = |pick: &Pick| {
        let mut pick = pick.clone();
        pick.twcc = None;
        let mut caps = pick.caps();
        if let Some(s) = caps.make_mut().structure_mut(0) {
            s.remove_field("profile-level-id");
        }
        caps
    };
    let webrtc = gst::ElementFactory::make("webrtcbin")
        .property_from_str("bundle-policy", "max-bundle")
        .build()
        .map_err(|e| error(&e))?;
    // Its sender reports dated by its last packet (see `whip_client`): the guest's player can
    // match the picture and the sound.
    if let Some(rtpbin) = webrtc
        .downcast_ref::<gst::Bin>()
        .and_then(|b| b.by_name("rtpbin"))
    {
        rtpbin.set_property("rtcp-sync-send-time", false);
    }
    let pictures = gst_app::AppSrc::builder()
        .caps(&encoded_caps.parse::<gst::Caps>().map_err(|e| error(&e))?)
        .format(gst::Format::Time)
        .is_live(true)
        .do_timestamp(false)
        .block(false)
        .max_bytes(SESSION_QUEUE)
        .build();
    leaky(&pictures, None);
    let pay = gst::parse::bin_from_description(&pay, true).map_err(|e| error(&e))?;
    let video_caps = gst::ElementFactory::make("capsfilter")
        .property("caps", without_extensions(video))
        .build()
        .map_err(|e| error(&e))?;
    let pipeline = gst::Pipeline::new();
    pipeline
        .add_many([
            &webrtc,
            pictures.upcast_ref(),
            pay.upcast_ref(),
            &video_caps,
        ])
        .map_err(|e| error(&e))?;
    gst::Element::link_many([
        pictures.upcast_ref::<gst::Element>(),
        pay.upcast_ref(),
        &video_caps,
    ])
    .map_err(|e| error(&e))?;
    video_caps.link(&webrtc).map_err(|e| error(&e))?;

    let sound_caps = gst::Caps::builder("audio/x-raw")
        .field("format", "F32LE")
        .field("rate", i32::try_from(AUDIO_RATE).unwrap_or(48_000))
        .field("channels", i32::try_from(AUDIO_CHANNELS).unwrap_or(2))
        .field("layout", "interleaved")
        .build();
    let sound = gst_app::AppSrc::builder()
        .caps(&sound_caps)
        .format(gst::Format::Time)
        .is_live(true)
        .do_timestamp(false)
        .block(false)
        .max_bytes(SESSION_QUEUE)
        .build();
    leaky(&sound, None);
    match audio {
        Some(audio) => {
            let encode = gst::parse::bin_from_description(
                &format!(
                    "audioconvert ! audioresample ! opusenc frame-size=10 ! rtpopuspay pt={}",
                    audio.pt
                ),
                true,
            )
            .map_err(|e| error(&e))?;
            let audio_caps = gst::ElementFactory::make("capsfilter")
                .property("caps", without_extensions(audio))
                .build()
                .map_err(|e| error(&e))?;
            pipeline
                .add_many([sound.upcast_ref(), encode.upcast_ref(), &audio_caps])
                .map_err(|e| error(&e))?;
            gst::Element::link_many([
                sound.upcast_ref::<gst::Element>(),
                encode.upcast_ref(),
                &audio_caps,
            ])
            .map_err(|e| error(&e))?;
            audio_caps.link(&webrtc).map_err(|e| error(&e))?;
        }
        None => {
            // A guest that receives no sound: its mix-minus goes nowhere.
            let fake = gst::ElementFactory::make("fakesink")
                .property("sync", false)
                .build()
                .map_err(|e| error(&e))?;
            pipeline
                .add_many([sound.upcast_ref(), &fake])
                .map_err(|e| error(&e))?;
            sound.link(&fake).map_err(|e| error(&e))?;
        }
    }
    for pad in webrtc.sink_pads() {
        let transceiver = pad.property::<gstreamer_webrtc::WebRTCRTPTransceiver>("transceiver");
        transceiver.set_property(
            "direction",
            gstreamer_webrtc::WebRTCRTPTransceiverDirection::Sendonly,
        );
    }
    // A guest's PLI (or FIR) comes up as a key frame request: passed to the shared encoder.
    let wants_key = Arc::new(AtomicBool::new(false));
    if let Some(pad) = pictures.static_pad("src") {
        let wants = Arc::clone(&wants_key);
        pad.add_probe(gst::PadProbeType::EVENT_UPSTREAM, move |_, info| {
            if let Some(event) = info.event()
                && gst_video::UpstreamForceKeyUnitEvent::parse(event).is_ok()
            {
                wants.store(true, Ordering::Release);
            }
            gst::PadProbeReturn::Ok
        });
    }
    Ok((pipeline, webrtc, kind, pictures, sound, wants_key))
}
