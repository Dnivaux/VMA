//! A WHIP client (ADR 0019), for the tests and the soaks: it stands in for a guest's browser
//! or broadcasting software. Pictures and sound from any `gst-launch` source, sent in VP8 and
//! Opus by `webrtcbin` (no trickle: the offer leaves once gathering is done). `post` carries
//! the offer to the server and brings its answer back (HTTP, or the door itself in a test).
//! Not used by the application.

use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_sdp as gst_sdp;
use gstreamer_webrtc as gst_webrtc;

use crate::IoError;

/// A moving test picture, light enough for the CI's machines.
pub const TEST_VIDEO: &str =
    "videotestsrc is-live=true pattern=ball ! video/x-raw,width=640,height=360,framerate=25/1";
/// A 440 Hz tone.
pub const TEST_AUDIO: &str = "audiotestsrc is-live=true wave=sine freq=440 volume=0.3";

const GATHERING: Duration = Duration::from_secs(10);

/// A client sending; dropping it stops it at once, without a WHIP `DELETE` (like a guest whose
/// network drops).
#[derive(Debug)]
pub struct WhipClient {
    /// The sync test's generator, stopped before the pipeline.
    generator: Option<crate::sync_source::Generator>,
    pipeline: gst::Pipeline,
}

fn error(e: impl std::fmt::Display) -> IoError {
    IoError::Pipeline(format!("WHIP client: {e}"))
}

impl WhipClient {
    /// Sends `video` (and `audio`, if any): raw pictures and raw sound in `gst-launch`
    /// syntax, encoded here. `post` gets the offer and returns the server's answer.
    pub fn start(
        video: &str,
        audio: Option<&str>,
        post: impl FnOnce(String) -> Result<String, String>,
    ) -> Result<Self, IoError> {
        Self::start_with(video, audio, post, |_| Ok(None))
    }

    /// Sends the sync test (a white picture and a 1 kHz beep of 100 ms at the same instant,
    /// once per second, like [`InputSpec::SyncSource`](vma_engine::InputSpec)) at `rate`,
    /// 640×360: what the lip sync of a guest is measured with (G6).
    pub fn sync_test(
        rate: vma_core::FrameRate,
        post: impl FnOnce(String) -> Result<String, String>,
    ) -> Result<Self, IoError> {
        let spec = crate::sync_source::SyncSpec {
            rate,
            sample_rate: 48_000,
            drift_ppm: 0,
            audio_lead_ms: 0,
            size: (640, 360),
        };
        let video = format!(
            "appsrc name=vma_video is-live=true format=time \
             caps=video/x-raw,format=NV12,width=640,height=360,framerate={}/{}",
            rate.num(),
            rate.den()
        );
        let audio = "appsrc name=vma_audio is-live=true format=time \
             caps=audio/x-raw,format=F32LE,rate=48000,channels=1,layout=interleaved";
        Self::start_with(&video, Some(audio), post, move |pipeline| {
            let appsrc = |name: &str| {
                pipeline
                    .by_name(name)
                    .and_then(|e| e.downcast::<gstreamer_app::AppSrc>().ok())
                    .ok_or_else(|| error(format!("no {name}")))
            };
            crate::sync_source::start(pipeline, appsrc("vma_video")?, appsrc("vma_audio")?, spec)
                .map(Some)
        })
    }

    fn start_with(
        video: &str,
        audio: Option<&str>,
        post: impl FnOnce(String) -> Result<String, String>,
        generate: impl FnOnce(&gst::Pipeline) -> Result<Option<crate::sync_source::Generator>, IoError>,
    ) -> Result<Self, IoError> {
        let mut description = format!(
            "webrtcbin name=w bundle-policy=max-bundle \
             {video} ! videoconvert ! queue ! vp8enc deadline=1 cpu-used=8 \
               target-bitrate=1500000 keyframe-max-dist=50 \
             ! rtpvp8pay pt=96 ! application/x-rtp,media=video,encoding-name=VP8,payload=96 ! w."
        );
        if let Some(audio) = audio {
            description.push_str(&format!(
                " {audio} ! audioconvert ! audioresample ! queue ! opusenc \
                 ! rtpopuspay pt=97 ! application/x-rtp,media=audio,encoding-name=OPUS,payload=97 ! w."
            ));
        }
        let pipeline = gst::parse::launch(&description)
            .map_err(error)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| error("not a pipeline"))?;
        // Dated like VMA's own sources: the generator counts on the shared clock.
        pipeline.use_clock(Some(&crate::clock::master_clock()));
        let mut client = Self {
            generator: None,
            pipeline,
        };
        let webrtc = client
            .pipeline
            .by_name("w")
            .ok_or_else(|| error("no webrtcbin"))?;
        // Its sender reports dated by the RTP time of the last packet sent, not by the moment
        // they leave: with the latter, the receiver never matched audio and video (no
        // `handle-sync`: each stream kept the offset of its first packet, 4 to 37 ms from one
        // session to the next, 2026-11-28). A browser's reports are matched as they are.
        if let Some(rtpbin) = webrtc
            .downcast_ref::<gst::Bin>()
            .and_then(|b| b.by_name("rtpbin"))
        {
            rtpbin.set_property("rtcp-sync-send-time", false);
        }
        for pad in webrtc.sink_pads() {
            let transceiver = pad.property::<gst_webrtc::WebRTCRTPTransceiver>("transceiver");
            transceiver.set_property(
                "direction",
                gst_webrtc::WebRTCRTPTransceiverDirection::Sendonly,
            );
        }
        client
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(error)?;
        client.generator = generate(&client.pipeline)?;

        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &promise]);
        let offer = reply(&promise)?
            .ok_or_else(|| error("no offer"))?
            .get::<gst_webrtc::WebRTCSessionDescription>("offer")
            .map_err(error)?;
        webrtc.emit_by_name::<()>("set-local-description", &[&offer, &None::<gst::Promise>]);
        let started = Instant::now();
        while webrtc.property::<gst_webrtc::WebRTCICEGatheringState>("ice-gathering-state")
            != gst_webrtc::WebRTCICEGatheringState::Complete
        {
            if started.elapsed() > GATHERING {
                return Err(error("ICE gathering did not finish"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let local = webrtc
            .property::<Option<gst_webrtc::WebRTCSessionDescription>>("local-description")
            .ok_or_else(|| error("no local description"))?;
        let answer = post(local.sdp().as_text().map_err(error)?).map_err(error)?;
        let answer = gst_sdp::SDPMessage::parse_buffer(answer.as_bytes()).map_err(error)?;
        let answer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Answer, answer);
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-remote-description", &[&answer, &promise]);
        reply(&promise)?;
        Ok(client)
    }
}

fn reply(promise: &gst::Promise) -> Result<Option<gst::Structure>, IoError> {
    match promise.wait() {
        gst::PromiseResult::Replied => {
            let reply = promise.get_reply().map(ToOwned::to_owned);
            match &reply {
                Some(r) if r.has_field("error") => Err(error(r)),
                _ => Ok(reply),
            }
        }
        other => Err(error(format!("{other:?}"))),
    }
}

impl Drop for WhipClient {
    fn drop(&mut self) {
        // The generator pushes into the pipeline: stopped first.
        self.generator = None;
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// What a [`WhepClient`] received.
#[derive(Debug, Default)]
pub struct Received {
    /// Pictures decoded, and the caps of the last one.
    pub pictures: u64,
    pub caps: Option<String>,
    /// The sound decoded, mono 48 kHz (the left channel), as it came.
    pub sound: Vec<f32>,
}

/// A WHEP client (ADR 0019 § 4), for the tests: it stands in for a guest's player. It offers
/// to receive H264 (constrained baseline, mode 1) and VP8, or VP8 only, and Opus; decodes what
/// comes and keeps it ([`Self::received`]).
#[derive(Debug)]
pub struct WhepClient {
    pipeline: gst::Pipeline,
    received: std::sync::Arc<std::sync::Mutex<Received>>,
}

impl WhepClient {
    pub fn start(
        vp8_only: bool,
        post: impl FnOnce(String) -> Result<String, String>,
    ) -> Result<Self, IoError> {
        use gstreamer_app as gst_app;
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .map_err(error)?;
        pipeline.add(&webrtc).map_err(error)?;
        let vp8 = "application/x-rtp,media=video,encoding-name=VP8,clock-rate=90000,payload=96";
        let h264 = "application/x-rtp,media=video,encoding-name=H264,clock-rate=90000,payload=102,\
                    packetization-mode=(string)1,profile-level-id=(string)42e01f,\
                    level-asymmetry-allowed=(string)1";
        let video: gst::Caps = if vp8_only {
            vp8.parse().map_err(error)?
        } else {
            format!("{h264}; {vp8}").parse().map_err(error)?
        };
        let audio: gst::Caps = "application/x-rtp,media=audio,encoding-name=OPUS,clock-rate=48000,\
                                encoding-params=(string)2,payload=111"
            .parse()
            .map_err(error)?;
        for caps in [video, audio] {
            webrtc.emit_by_name::<gst_webrtc::WebRTCRTPTransceiver>(
                "add-transceiver",
                &[&gst_webrtc::WebRTCRTPTransceiverDirection::Recvonly, &caps],
            );
        }
        let received = std::sync::Arc::new(std::sync::Mutex::new(Received::default()));
        let weak = pipeline.downgrade();
        let shared = std::sync::Arc::clone(&received);
        webrtc.connect_pad_added(move |_, pad| {
            let Some(pipeline) = weak.upgrade() else {
                return;
            };
            // Audio or video is known once decoded: the RTP pad may come before its caps.
            let Ok(decode) = gst::ElementFactory::make("decodebin").build() else {
                return;
            };
            if pipeline.add(&decode).is_err() || decode.sync_state_with_parent().is_err() {
                return;
            }
            let weak = pipeline.downgrade();
            let shared = std::sync::Arc::clone(&shared);
            decode.connect_pad_added(move |_, decoded| {
                let Some(pipeline) = weak.upgrade() else {
                    return;
                };
                let audio_stream = decoded
                    .current_caps()
                    .unwrap_or_else(|| decoded.query_caps(None))
                    .structure(0)
                    .is_some_and(|s| s.name().starts_with("audio/"));
                let tail = if audio_stream {
                    "audioconvert ! audioresample \
                     ! audio/x-raw,format=F32LE,rate=48000,channels=1 ! appsink name=sink sync=false"
                } else {
                    "videoconvert ! appsink name=sink sync=false"
                };
                let Ok(bin) = gst::parse::bin_from_description(tail, true) else {
                    return;
                };
                let sink = bin
                    .by_name("sink")
                    .and_then(|e| e.downcast::<gst_app::AppSink>().ok());
                if pipeline.add(&bin).is_err() || bin.sync_state_with_parent().is_err() {
                    return;
                }
                if let Some(target) = bin.static_pad("sink") {
                    let _ = decoded.link(&target);
                }
                let Some(sink) = sink else {
                    return;
                };
                let shared = std::sync::Arc::clone(&shared);
                sink.set_callbacks(
                    gst_app::AppSinkCallbacks::builder()
                        .new_sample(move |sink| {
                            let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                            let mut r =
                                shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if audio_stream {
                                if let Some(map) =
                                    sample.buffer().and_then(|b| b.map_readable().ok())
                                {
                                    r.sound.extend(
                                        map.as_slice()
                                            .as_chunks::<4>()
                                            .0
                                            .iter()
                                            .map(|c| f32::from_le_bytes(*c)),
                                    );
                                }
                            } else {
                                r.pictures += 1;
                                r.caps = sample.caps().map(|c| c.to_string());
                            }
                            Ok(gst::FlowSuccess::Ok)
                        })
                        .build(),
                );
            });
            if let Some(target) = decode.static_pad("sink") {
                let _ = pad.link(&target);
            }
        });
        pipeline.use_clock(Some(&crate::clock::master_clock()));
        let client = Self { pipeline, received };
        client
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(error)?;
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &promise]);
        let offer = reply(&promise)?
            .ok_or_else(|| error("no offer"))?
            .get::<gst_webrtc::WebRTCSessionDescription>("offer")
            .map_err(error)?;
        webrtc.emit_by_name::<()>("set-local-description", &[&offer, &None::<gst::Promise>]);
        let started = Instant::now();
        while webrtc.property::<gst_webrtc::WebRTCICEGatheringState>("ice-gathering-state")
            != gst_webrtc::WebRTCICEGatheringState::Complete
        {
            if started.elapsed() > GATHERING {
                return Err(error("ICE gathering did not finish"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let local = webrtc
            .property::<Option<gst_webrtc::WebRTCSessionDescription>>("local-description")
            .ok_or_else(|| error("no local description"))?;
        let answer = post(local.sdp().as_text().map_err(error)?).map_err(error)?;
        let answer = gst_sdp::SDPMessage::parse_buffer(answer.as_bytes()).map_err(error)?;
        let answer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Answer, answer);
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-remote-description", &[&answer, &promise]);
        reply(&promise)?;
        Ok(client)
    }

    /// What came so far (the sound is taken: the next call has what came after).
    pub fn received(&self) -> Received {
        let mut r = self
            .received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Received {
            pictures: r.pictures,
            caps: r.caps.clone(),
            sound: std::mem::take(&mut r.sound),
        }
    }
}

impl Drop for WhepClient {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
