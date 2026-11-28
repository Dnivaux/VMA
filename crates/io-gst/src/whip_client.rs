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
