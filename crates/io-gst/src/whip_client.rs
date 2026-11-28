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
        let client = Self { pipeline };
        let webrtc = client
            .pipeline
            .by_name("w")
            .ok_or_else(|| error("no webrtcbin"))?;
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
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
