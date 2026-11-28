//! A remote guest's input (ADR 0019 § 3–5): `webrtcbin` receiving a WHIP offer left at the
//! guest's door ([`vma_engine::GuestDoor`]), answered without trickle ICE once gathering is
//! done; each stream decoded (`decodebin`) to the input's conversion and sound ring, like any
//! live source.
//!
//! - Codecs: only ours are answered (the trial: without preferences `webrtcbin` accepts all
//!   the browser offers). Video **VP8**, else **H264** in packetization mode 1 (constrained
//!   baseline preferred); sound **Opus**. Payload types, the transport-cc extension (without
//!   it a browser stays at 320×180) and the RTCP feedbacks are those of the offer.
//! - The negotiation runs on `webrtcbin`'s threads (promises), never blocking `vma-io`.
//! - The session ends when the guest leaves (WHIP `DELETE`), when ICE fails, when the
//!   negotiation does not finish in [`NEGOTIATION_TIMEOUT`], or on silence (the common
//!   watchdog); the door then takes the guest's next offer, at once (no retry delay: the
//!   guest calls again, nothing to open).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_sdp as gst_sdp;
use gstreamer_webrtc as gst_webrtc;
use vma_engine::{GuestDoor, GuestOffer, GuestRefusal, GuestReply};

use crate::pipeline::SoundOut;

/// The transport-wide congestion control header extension.
const TWCC: &str = "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01";
/// Jitter buffer of the guest's streams.
const LATENCY_MS: u32 = 200;
/// From the offer taken to the answer sent (gathering takes ≈ 200 ms on a LAN).
pub(crate) const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(10);

/// A codec we answer with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Codec {
    Vp8,
    H264 { profile_level_id: String },
    Opus,
}

/// What is taken from one m-line of the offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pick {
    pub(crate) codec: Codec,
    pub(crate) pt: u32,
    pub(crate) twcc: Option<u32>,
}

impl Pick {
    fn is_video(&self) -> bool {
        !matches!(self.codec, Codec::Opus)
    }

    /// The caps of the receiving transceiver (the codec preferences of the answer).
    pub(crate) fn caps(&self) -> gst::Caps {
        let pt = i32::try_from(self.pt).unwrap_or(96);
        let mut caps = match &self.codec {
            Codec::Vp8 => gst::Structure::builder("application/x-rtp")
                .field("media", "video")
                .field("encoding-name", "VP8")
                .field("clock-rate", 90_000i32),
            Codec::H264 { profile_level_id } => gst::Structure::builder("application/x-rtp")
                .field("media", "video")
                .field("encoding-name", "H264")
                .field("clock-rate", 90_000i32)
                .field("packetization-mode", "1")
                .field("profile-level-id", profile_level_id.as_str())
                .field("level-asymmetry-allowed", "1"),
            Codec::Opus => gst::Structure::builder("application/x-rtp")
                .field("media", "audio")
                .field("encoding-name", "OPUS")
                .field("clock-rate", 48_000i32)
                .field("encoding-params", "2"),
        }
        .field("payload", pt);
        if self.is_video() {
            caps = caps
                .field("rtcp-fb-nack", true)
                .field("rtcp-fb-nack-pli", true)
                .field("rtcp-fb-ccm-fir", true);
        }
        if let Some(id) = self.twcc {
            caps = caps
                .field("rtcp-fb-transport-cc", true)
                .field(format!("extmap-{id}").as_str(), TWCC);
        }
        gst::Caps::builder_full().structure(caps.build()).build()
    }
}

/// Our codec in each audio / video m-line of `offer`; an error if there is no video we take.
/// Which way a session goes: what a guest sends (VP8 first: every browser sends it), or what
/// it receives (H264 first: the return is encoded once, by the hardware when there is one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    FromGuest,
    ToGuest,
}

pub(crate) fn picks(offer: &gst_sdp::SDPMessageRef) -> Result<Vec<Pick>, String> {
    picks_for(offer, Way::FromGuest)
}

pub(crate) fn picks_for(offer: &gst_sdp::SDPMessageRef, way: Way) -> Result<Vec<Pick>, String> {
    let mut picks = Vec::new();
    for media in offer.medias() {
        let video = match media.media() {
            Some("video") => true,
            Some("audio") => false,
            _ => continue,
        };
        let mut rtpmaps = Vec::new();
        let mut fmtps = Vec::new();
        let mut twcc = None;
        for attribute in media.attributes() {
            let Some(value) = attribute.value() else {
                continue;
            };
            let split = value.split_once(' ');
            match (attribute.key(), split) {
                ("rtpmap", Some((pt, encoding))) => {
                    if let Ok(pt) = pt.parse::<u32>() {
                        rtpmaps.push((pt, encoding.to_ascii_uppercase()));
                    }
                }
                ("fmtp", Some((pt, params))) => {
                    if let Ok(pt) = pt.parse::<u32>() {
                        fmtps.push((pt, params.to_owned()));
                    }
                }
                ("extmap", Some((id, uri))) if uri.trim() == TWCC => {
                    twcc = id.split('/').next().and_then(|id| id.parse().ok());
                }
                _ => {}
            }
        }
        let fmtp = |pt: u32| {
            fmtps
                .iter()
                .find(|(p, _)| *p == pt)
                .map_or("", |(_, f)| f.as_str())
        };
        let with = |name: &'static str| {
            rtpmaps
                .iter()
                .filter(move |(_, e)| e == name)
                .map(|(pt, _)| *pt)
        };
        let chosen = if video {
            let vp8 = || with("VP8/90000").next().map(|pt| (Codec::Vp8, pt));
            let h264 = || h264(with("H264/90000"), fmtp);
            match way {
                Way::FromGuest => vp8().or_else(h264),
                Way::ToGuest => h264().or_else(vp8),
            }
        } else {
            with("OPUS/48000/2").next().map(|pt| (Codec::Opus, pt))
        };
        if let Some((codec, pt)) = chosen {
            picks.push(Pick { codec, pt, twcc });
        }
    }
    if !picks.iter().any(Pick::is_video) {
        return Err("the offer has no VP8 or H264 (packetization mode 1) video".into());
    }
    Ok(picks)
}

/// H264 in packetization mode 1, constrained baseline (`42e0…`) first.
fn h264<'a>(pts: impl Iterator<Item = u32>, fmtp: impl Fn(u32) -> &'a str) -> Option<(Codec, u32)> {
    let param = |params: &'a str, name: &str| {
        params
            .split(';')
            .filter_map(|p| p.trim().split_once('='))
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.to_ascii_lowercase())
    };
    let usable: Vec<(u32, String)> = pts
        .filter_map(|pt| {
            let params = fmtp(pt);
            (param(params, "packetization-mode").as_deref() == Some("1")).then(|| {
                let profile = param(params, "profile-level-id").unwrap_or_else(|| "42e01f".into());
                (pt, profile)
            })
        })
        .collect();
    usable
        .iter()
        .find(|(_, profile)| profile.starts_with("42e0"))
        .or_else(|| usable.first())
        .map(|(pt, profile)| {
            (
                Codec::H264 {
                    profile_level_id: profile.clone(),
                },
                *pt,
            )
        })
}

pub(crate) fn parse(sdp: &str) -> Result<gst_sdp::SDPMessage, String> {
    gst_sdp::SDPMessage::parse_buffer(sdp.as_bytes()).map_err(|e| format!("not SDP: {e}"))
}

/// `webrtcbin` set up for `offer` (receiving transceivers with our codecs), each stream it
/// opens decoded to `convert` (video) or `audio`. The negotiation starts with [`negotiate`],
/// once the pipeline plays.
pub(crate) fn pipeline(
    offer: &str,
    audio: Option<SoundOut>,
) -> Result<(crate::pipeline::Parts, gst::Element), String> {
    let error = |e: &dyn std::fmt::Display| e.to_string();
    let picks = picks(&*parse(offer)?)?;
    let webrtc = gst::ElementFactory::make("webrtcbin")
        .name("vma_webrtc")
        .property_from_str("bundle-policy", "max-bundle")
        .property("latency", LATENCY_MS)
        .build()
        .map_err(|e| format!("webrtcbin: {e}"))?;
    // The jitter buffer dates each packet by its RTP time, mapped once (`none`). By default
    // (`slave`) it keeps correcting that mapping from the arrival times: the sound came
    // 35 ms after its picture and slid by 0.6 ms a second (G6, 2026-11-28), like SRT before
    // `ignore-pcr`. A sender's clock that drifts is absorbed by the sound's rate (ADR 0007).
    match webrtc
        .downcast_ref::<gst::Bin>()
        .and_then(|b| b.by_name("rtpbin"))
    {
        Some(rtpbin) => rtpbin.set_property_from_str("buffer-mode", "none"),
        None => tracing::warn!("webrtcbin without rtpbin: the guest's times may slide"),
    }
    for pick in &picks {
        webrtc.emit_by_name::<gst_webrtc::WebRTCRTPTransceiver>(
            "add-transceiver",
            &[
                &gst_webrtc::WebRTCRTPTransceiverDirection::Recvonly,
                &pick.caps(),
            ],
        );
    }
    let convert = gst::ElementFactory::make("videoconvert")
        .name("vma_convert")
        .build()
        .map_err(|e| error(&e))?;
    let sink = gst_app::AppSink::builder().name("vma_sink").build();
    let pipeline = gst::Pipeline::new();
    pipeline
        .add_many([&webrtc, &convert, sink.upcast_ref()])
        .map_err(|e| error(&e))?;
    convert.link(&sink).map_err(|e| error(&e))?;

    let weak_pipeline = pipeline.downgrade();
    let weak_convert = convert.downgrade();
    // Taken by the first sound stream (`pad-added` runs on a streaming thread).
    let audio = Mutex::new(audio);
    webrtc.connect_pad_added(move |_, pad| {
        let (Some(pipeline), Some(convert)) = (weak_pipeline.upgrade(), weak_convert.upgrade())
        else {
            return;
        };
        let audio_stream = pad
            .current_caps()
            .and_then(|c| c.structure(0).and_then(|s| s.get::<String>("media").ok()))
            .is_some_and(|m| m == "audio");
        let decode = match gst::ElementFactory::make("decodebin").build() {
            Ok(decode) => decode,
            Err(e) => {
                tracing::warn!(error = %e, "guest: no decodebin");
                return;
            }
        };
        let sound = if audio_stream {
            audio.lock().unwrap_or_else(PoisonError::into_inner).take()
        } else {
            None
        };
        if pipeline.add(&decode).is_err() || decode.sync_state_with_parent().is_err() {
            tracing::warn!("guest: cannot add a decoder");
            return;
        }
        crate::pipeline::route_decoded(&decode, &pipeline, &convert, sound, false);
        if let Some(target) = decode.static_pad("sink")
            && let Err(e) = pad.link(&target)
        {
            tracing::warn!(error = %e, "guest: cannot link a stream");
        }
    });
    Ok(((pipeline, convert, sink), webrtc))
}

/// A live guest session, watched by [`crate::pipeline::GstInput::poll`].
#[derive(Debug)]
pub(crate) struct Session {
    door: GuestDoor,
    session: u64,
    flags: Arc<Flags>,
    deadline: Instant,
    /// Kept until the answer is sent, so that an input closed first refuses the offer.
    reply: Arc<Mutex<Option<GuestReply>>>,
}

#[derive(Debug, Default)]
struct Flags {
    answered: AtomicBool,
    /// ICE failed or closed, or the negotiation failed.
    failed: Mutex<Option<String>>,
}

impl Flags {
    fn fail(&self, reason: String) {
        let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        failed.get_or_insert(reason);
    }
}

/// Refuses `offer` (its pipeline could not be made): the door takes the next one.
pub(crate) fn refuse(door: &GuestDoor, offer: GuestOffer, reason: String) {
    offer.reply.send(Err(GuestRefusal::Refused(reason)));
    door.ended(offer.session);
}

/// Starts the negotiation of `offer` on `webrtc` (its pipeline playing): remote offer, our
/// answer, gathering, then the answer goes back through the door.
pub(crate) fn negotiate(door: GuestDoor, offer: GuestOffer, webrtc: &gst::Element) -> Session {
    let GuestOffer {
        session,
        sdp,
        reply,
    } = offer;
    let flags = Arc::new(Flags::default());
    let reply = Arc::new(Mutex::new(Some(reply)));
    let fail = {
        let flags = Arc::clone(&flags);
        let reply = Arc::clone(&reply);
        move |reason: String| {
            if let Some(reply) = reply.lock().unwrap_or_else(PoisonError::into_inner).take() {
                reply.send(Err(GuestRefusal::Refused(reason.clone())));
            }
            flags.fail(reason);
        }
    };
    let done = Session {
        door,
        session,
        flags: Arc::clone(&flags),
        deadline: Instant::now() + NEGOTIATION_TIMEOUT,
        reply: Arc::clone(&reply),
    };

    {
        let flags = Arc::clone(&flags);
        webrtc.connect_notify(Some("ice-connection-state"), move |webrtc, _| {
            use gst_webrtc::WebRTCICEConnectionState as Ice;
            let state = webrtc.property::<Ice>("ice-connection-state");
            if matches!(state, Ice::Failed | Ice::Closed) {
                flags.fail(format!("ICE {state:?}"));
            }
        });
    }
    // The answer goes back once gathering is complete and our description is set.
    let send_answer = {
        let flags = Arc::clone(&flags);
        let reply = Arc::clone(&reply);
        let fail = fail.clone();
        move |webrtc: &gst::Element| {
            use gst_webrtc::WebRTCICEGatheringState as Gathering;
            if webrtc.property::<Gathering>("ice-gathering-state") != Gathering::Complete {
                return;
            }
            let Some(local) = webrtc
                .property::<Option<gst_webrtc::WebRTCSessionDescription>>("local-description")
            else {
                return;
            };
            match local.sdp().as_text() {
                Ok(answer) => {
                    if let Some(reply) = reply.lock().unwrap_or_else(PoisonError::into_inner).take()
                    {
                        reply.send(Ok(answer));
                        flags.answered.store(true, Ordering::Release);
                    }
                }
                Err(e) => fail(format!("answer: {e}")),
            }
        }
    };
    {
        let send_answer = send_answer.clone();
        webrtc.connect_notify(Some("ice-gathering-state"), move |webrtc, _| {
            send_answer(webrtc)
        });
    }

    let description = match parse(&sdp) {
        Ok(sdp) => gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, sdp),
        Err(e) => {
            fail(e);
            return done;
        }
    };
    let weak = webrtc.downgrade();
    let on_remote = gst::Promise::with_change_func(move |result| {
        if let Err(reason) = promise_ok(result) {
            fail(format!("offer: {reason}"));
            return;
        }
        let Some(webrtc) = weak.upgrade() else {
            return;
        };
        let weak = webrtc.downgrade();
        let fail = fail.clone();
        let send_answer = send_answer.clone();
        let on_answer = gst::Promise::with_change_func(move |result| {
            let answer = promise_ok(result).and_then(|reply| {
                reply
                    .ok_or_else(|| "no answer".to_owned())?
                    .get::<gst_webrtc::WebRTCSessionDescription>("answer")
                    .map_err(|e| e.to_string())
            });
            let Some(webrtc) = weak.upgrade() else {
                return;
            };
            match answer {
                Ok(answer) => {
                    webrtc.emit_by_name::<()>(
                        "set-local-description",
                        &[&answer, &None::<gst::Promise>],
                    );
                    // Gathering may be over already (nothing to wait for).
                    send_answer(&webrtc);
                }
                Err(reason) => fail(format!("answer: {reason}")),
            }
        });
        webrtc.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &on_answer]);
    });
    webrtc.emit_by_name::<()>("set-remote-description", &[&description, &on_remote]);
    done
}

/// The reply of a `webrtcbin` promise, or why there is none.
fn promise_ok(
    result: Result<Option<&gst::StructureRef>, gst::PromiseError>,
) -> Result<Option<gst::Structure>, String> {
    match result {
        Ok(Some(reply)) if reply.has_field("error") => Err(reply
            .get::<gst::glib::Error>("error")
            .map_or_else(|_| reply.to_string(), |e| e.to_string())),
        Ok(reply) => Ok(reply.map(ToOwned::to_owned)),
        Err(e) => Err(format!("{e:?}")),
    }
}

impl Session {
    /// `Some(reason)` once the session is over.
    pub(crate) fn poll(&self, now: Instant) -> Option<String> {
        if self.door.left(self.session) {
            return Some("the guest left".into());
        }
        if let Some(reason) = self
            .flags
            .failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Some(reason);
        }
        (!self.flags.answered.load(Ordering::Acquire) && now > self.deadline)
            .then(|| format!("no answer after {NEGOTIATION_TIMEOUT:?}"))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(reply) = self
            .reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            reply.send(Err(GuestRefusal::Closed));
        }
        self.door.ended(self.session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Recipe;
    use crate::pipeline::tests::{FakeFeeds, init, ticks};
    use crate::runtime::PipelineSlot;
    use crate::whip_client::{TEST_AUDIO, TEST_VIDEO, WhipClient};
    use vma_core::{FrameRate, InputId};
    use vma_engine::IoEvent;

    const LONG: Duration = Duration::from_secs(15);

    /// A guest input on `vma-io`'s side: its slot ticked by the test, its door, what it lost.
    struct Rig {
        slot: PipelineSlot<FakeFeeds>,
        feeds: FakeFeeds,
        door: GuestDoor,
        lost: Vec<String>,
    }

    type Call = std::thread::JoinHandle<Result<(WhipClient, u64), crate::IoError>>;

    impl Rig {
        fn new() -> Self {
            init();
            let door = GuestDoor::default();
            let feeds = FakeFeeds::with_audio();
            let recipe = Recipe::guest(door.clone(), ticks(FrameRate::FPS_50));
            let slot = PipelineSlot::new(InputId(1), recipe, feeds.clone(), Instant::now());
            Self {
                slot,
                feeds,
                door,
                lost: Vec::new(),
            }
        }

        /// A guest calls (in its own thread: the offer waits for `vma-io` to take it).
        fn call(&self) -> Call {
            let door = self.door.clone();
            std::thread::spawn(move || {
                let mut session = 0;
                let client = WhipClient::start(TEST_VIDEO, Some(TEST_AUDIO), |offer| {
                    let (s, answer) = door.offer(offer, LONG).map_err(|e| e.to_string())?;
                    session = s;
                    Ok(answer)
                })?;
                Ok((client, session))
            })
        }

        fn run_until(&mut self, timeout: Duration, mut done: impl FnMut(&Self) -> bool) -> bool {
            let end = Instant::now() + timeout;
            while Instant::now() < end {
                let lost = &mut self.lost;
                self.slot.tick(Instant::now(), &mut |e| {
                    if let IoEvent::SignalLost { reason, .. } = e {
                        lost.push(reason);
                    }
                });
                if done(self) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }

        /// Ticks until `call` is answered.
        fn connect(&mut self, call: Call) -> (WhipClient, u64) {
            assert!(self.run_until(LONG, |_| call.is_finished()), "no answer");
            call.join().unwrap().unwrap()
        }

        fn pictures(&self) -> usize {
            if self.feeds.count() == 0 {
                return 0;
            }
            self.feeds.last().lock().unwrap().frames.len()
        }

        fn sound(&self) -> u64 {
            let rings = self.feeds.rings.as_ref().unwrap().lock().unwrap();
            rings.last().map_or(0, vma_audio::RingReader::written)
        }
    }

    /// G6 (on `vma-io`'s side): a guest's pictures and sound reach its input; a second guest
    /// is refused while the first one is live.
    #[test]
    fn a_guest_sends_its_pictures_and_its_sound() {
        let mut rig = Rig::new();
        let call = rig.call();
        let (_client, _) = rig.connect(call);
        assert!(
            rig.run_until(LONG, |r| r.pictures() >= 50 && r.sound() > 48_000),
            "pictures {}, sound {} frames, lost {:?}",
            rig.pictures(),
            rig.sound(),
            rig.lost
        );
        let format = rig.feeds.last().lock().unwrap().format.unwrap();
        assert_eq!(
            format.resolution,
            vma_core::Resolution::new(640, 360).unwrap()
        );
        assert!(rig.lost.is_empty(), "{:?}", rig.lost);
        assert_eq!(
            rig.door.offer("v=0".into(), Duration::from_secs(1)),
            Err(GuestRefusal::Busy)
        );
    }

    /// G6: a guest whose network drops (no `DELETE`) is lost on silence; when it calls again,
    /// it is taken at once (no retry delay) and its pictures flow again.
    #[test]
    fn a_guest_that_drops_is_lost_then_comes_back() {
        let mut rig = Rig::new();
        let call = rig.call();
        let (client, _) = rig.connect(call);
        assert!(
            rig.run_until(LONG, |r| r.pictures() >= 25),
            "{:?}",
            rig.lost
        );
        drop(client);
        assert!(
            rig.run_until(LONG, |r| !r.lost.is_empty() && !r.door.is_live()),
            "not lost"
        );
        let first = rig.pictures();
        let called = Instant::now();
        let call = rig.call();
        let (_client, _) = rig.connect(call);
        let answered = called.elapsed();
        assert!(
            answered < Duration::from_secs(3),
            "answered after {answered:?}"
        );
        assert!(rig.run_until(LONG, |r| r.feeds.count() == 2 && r.pictures() >= 25));
        eprintln!(
            "first session {first} pictures; second answered in {answered:?}; lost {:?}",
            rig.lost
        );
    }

    /// A guest that leaves (WHIP `DELETE`) is lost at once, with that reason.
    #[test]
    fn a_guest_that_leaves_is_lost_at_once() {
        let mut rig = Rig::new();
        let call = rig.call();
        let (_client, session) = rig.connect(call);
        assert!(rig.run_until(LONG, |r| r.pictures() >= 10));
        assert!(rig.door.leave(session));
        let left = Instant::now();
        assert!(rig.run_until(LONG, |r| !r.lost.is_empty()));
        assert!(
            left.elapsed() < Duration::from_millis(200),
            "{:?}",
            left.elapsed()
        );
        assert_eq!(rig.lost, ["the guest left"]);
        assert!(!rig.door.is_live());
    }

    /// An offer we cannot answer is refused with its reason; the door takes the next one.
    #[test]
    fn an_offer_without_our_codecs_is_refused_through_the_door() {
        let mut rig = Rig::new();
        let door = rig.door.clone();
        let call = std::thread::spawn(move || door.offer("v=0\r\n".into(), LONG));
        assert!(rig.run_until(LONG, |_| call.is_finished()));
        assert!(matches!(
            call.join().unwrap(),
            Err(GuestRefusal::Refused(_))
        ));
        assert_eq!(rig.lost.len(), 1);
        assert!(!rig.door.is_live());
        let call = rig.call();
        let (_client, _) = rig.connect(call);
        assert!(rig.run_until(LONG, |r| r.pictures() >= 10));
    }

    fn offer(name: &str) -> gst_sdp::SDPMessage {
        let path = crate::pipeline::tests::data(name);
        let text = std::fs::read_to_string(path).unwrap();
        parse(&text).unwrap()
    }

    /// A real browser's offer (Chromium 156, anonymised): VP8 and Opus with the browser's
    /// payload types and its transport-cc id.
    #[test]
    fn a_browser_offer_is_answered_with_our_codecs_and_its_numbers() {
        gst::init().unwrap();
        let picks = picks(&offer("chrome-offer.sdp")).unwrap();
        assert_eq!(
            picks,
            [
                Pick {
                    codec: Codec::Opus,
                    pt: 111,
                    twcc: Some(3)
                },
                Pick {
                    codec: Codec::Vp8,
                    pt: 96,
                    twcc: Some(3)
                },
            ]
        );
        let caps = picks[1].caps();
        let s = caps.structure(0).unwrap();
        assert_eq!(s.get::<i32>("payload").unwrap(), 96);
        assert_eq!(s.get::<&str>("extmap-3").unwrap(), TWCC);
    }

    #[test]
    fn h264_in_packetization_mode_1_constrained_baseline_first() {
        let fmtp = |pt: u32| match pt {
            102 => "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f",
            104 => "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640034",
            106 => "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42E01F",
            _ => "",
        };
        assert_eq!(
            h264([102, 104, 106].into_iter(), fmtp),
            Some((
                Codec::H264 {
                    profile_level_id: "42e01f".into()
                },
                106
            ))
        );
        assert_eq!(
            h264([102, 104].into_iter(), fmtp),
            Some((
                Codec::H264 {
                    profile_level_id: "640034".into()
                },
                104
            )),
            "another profile when there is no constrained baseline"
        );
        assert_eq!(h264([102].into_iter(), fmtp), None, "mode 0 only");
    }

    #[test]
    fn an_offer_without_our_video_is_refused() {
        gst::init().unwrap();
        let text = std::fs::read_to_string(crate::pipeline::tests::data("chrome-offer.sdp"))
            .unwrap()
            .replace("VP8/90000", "XYZ/90000")
            .replace("H264/90000", "XYZ/90000");
        assert!(picks(&parse(&text).unwrap()).is_err());
        assert!(parse("not an offer").is_err() || picks(&parse("not an offer").unwrap()).is_err());
    }
}
