//! 7B.1 trial: webrtcbin behind our own WHIP / WHEP signalling (axum), against a GStreamer
//! WHIP client and a real Chromium (fake camera and microphone).
//!
//!   webrtc-trial serve PORT            server only (page at /, WHIP /whip, WHEP /whep)
//!   webrtc-trial client PORT SECS      GStreamer WHIP client
//!   webrtc-trial all PORT SECS         both in one process

use std::io::{Read as _, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use gst::prelude::*;

const PAGE: &str = include_str!("page.html");

static T0: LazyLock<Instant> = LazyLock::new(Instant::now);
static SESSIONS: LazyLock<Mutex<Vec<gst::Pipeline>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static COUNTERS: LazyLock<Mutex<Vec<Arc<Counter>>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn t() -> f64 {
    T0.elapsed().as_secs_f64()
}

struct Counter {
    name: String,
    started: Instant,
    frames: AtomicU64,
    first: Mutex<Option<f64>>,
    last: Mutex<Option<Instant>>,
    max_gap_us: AtomicU64,
}

fn sdp_of(s: &str) -> Result<gst_sdp::SDPMessage> {
    gst_sdp::SDPMessage::parse_buffer(s.as_bytes()).map_err(|e| anyhow!("SDP: {e:?}"))
}

const TWCC: &str = "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01";

/// What we take from one m-line of the offer: our codec, its payload type, the TWCC id.
#[derive(Debug, Clone)]
struct Pick {
    video: bool,
    pt: u32,
    twcc: Option<u32>,
}

fn picks(offer: &gst_sdp::SDPMessage) -> Vec<Pick> {
    let mut out = Vec::new();
    for m in offer.medias() {
        let video = m.media() == Some("video");
        let h264 = std::env::var("TRIAL_VIDEO").is_ok_and(|v| v == "H264");
        let want = if !video { "OPUS/48000/2" } else if h264 { "H264/90000" } else { "VP8/90000" };
        let mut pt = None;
        let mut twcc = None;
        let fmtp_ok = |n: &str| {
            !(video && h264)
                || m.attributes().any(|a| {
                    a.key() == "fmtp"
                        && a.value().is_some_and(|v| {
                            v.starts_with(&format!("{n} ")) && v.contains("packetization-mode=1") && v.contains("profile-level-id=42e01f")
                        })
                })
        };
        for a in m.attributes() {
            let (Some(key), Some(value)) = (Some(a.key()), a.value()) else { continue };
            if key == "rtpmap" && pt.is_none() {
                if let Some((n, enc)) = value.split_once(' ')
                    && enc.eq_ignore_ascii_case(want)
                    && fmtp_ok(n)
                {
                    pt = n.parse().ok();
                }
            }
            if key == "extmap" && value.ends_with(TWCC) {
                twcc = value.split(' ').next().and_then(|n| n.split('/').next()).and_then(|n| n.parse().ok());
            }
        }
        if let Some(pt) = pt {
            out.push(Pick { video, pt, twcc });
        }
    }
    out
}

fn rtp_caps(p: &Pick) -> String {
    let mut c = if p.video && std::env::var("TRIAL_VIDEO").is_ok_and(|v| v == "H264") {
        format!("application/x-rtp,media=video,encoding-name=H264,clock-rate=90000,payload={},packetization-mode=(string)1,profile-level-id=(string)42e01f,level-asymmetry-allowed=(string)1,rtcp-fb-nack-pli=true,rtcp-fb-nack=true,rtcp-fb-ccm-fir=true", p.pt)
    } else if p.video {
        format!("application/x-rtp,media=video,encoding-name=VP8,clock-rate=90000,payload={},rtcp-fb-nack-pli=true,rtcp-fb-nack=true,rtcp-fb-ccm-fir=true", p.pt)
    } else {
        format!("application/x-rtp,media=audio,encoding-name=OPUS,clock-rate=48000,encoding-params=(string)2,payload={}", p.pt)
    };
    if let Some(id) = p.twcc {
        c.push_str(&format!(",rtcp-fb-transport-cc=true,extmap-{id}={TWCC}"));
    }
    c
}

fn reply(p: &gst::Promise) -> Result<Option<gst::Structure>> {
    match p.wait() {
        gst::PromiseResult::Replied => {
            let r = p.get_reply().map(|s| s.to_owned());
            if let Some(r) = &r
                && r.has_field("error")
            {
                bail!("promise error: {r:?}");
            }
            Ok(r)
        }
        other => bail!("promise {other:?}"),
    }
}

fn wait_gathering(webrtc: &gst::Element) -> Result<Duration> {
    let started = Instant::now();
    loop {
        let s = webrtc.property::<gst_webrtc::WebRTCICEGatheringState>("ice-gathering-state");
        if s == gst_webrtc::WebRTCICEGatheringState::Complete {
            return Ok(started.elapsed());
        }
        if started.elapsed() > Duration::from_secs(10) {
            bail!("ICE gathering not complete after 10 s ({s:?})");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn local_sdp(webrtc: &gst::Element) -> Result<String> {
    let local = webrtc.property::<gst_webrtc::WebRTCSessionDescription>("local-description");
    local.sdp().as_text().map_err(|e| anyhow!("{e}"))
}

/// Remote offer → answer, after ICE gathering (no trickle).
fn answer(webrtc: &gst::Element, offer: &str) -> Result<String> {
    let desc = gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, sdp_of(offer)?);
    let p = gst::Promise::new();
    webrtc.emit_by_name::<()>("set-remote-description", &[&desc, &p]);
    reply(&p).context("set-remote-description")?;
    let p = gst::Promise::new();
    webrtc.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &p]);
    let r = reply(&p)?.context("no answer")?;
    let answer = r.get::<gst_webrtc::WebRTCSessionDescription>("answer")?;
    webrtc.emit_by_name::<()>("set-local-description", &[&answer, &None::<gst::Promise>]);
    let g = wait_gathering(webrtc)?;
    println!("[{:.3}] answer ready, ICE gathering {:.1} ms", t(), g.as_secs_f64() * 1e3);
    local_sdp(webrtc)
}

fn watch_bus(pipeline: &gst::Pipeline, name: &'static str) {
    let bus = pipeline.bus().expect("bus");
    std::thread::spawn(move || {
        for msg in bus.iter_timed(gst::ClockTime::NONE) {
            match msg.view() {
                gst::MessageView::Error(e) => {
                    println!("[{:.3}] {name} ERROR {} ({:?})", t(), e.error(), e.debug())
                }
                gst::MessageView::Warning(w) => {
                    println!("[{:.3}] {name} WARNING {} ({:?})", t(), w.error(), w.debug())
                }
                gst::MessageView::Eos(_) => println!("[{:.3}] {name} EOS", t()),
                _ => {}
            }
        }
    });
}

fn counting_sink(name: String, caps: &str) -> Result<gst_app::AppSink> {
    let counter = Arc::new(Counter {
        name,
        started: Instant::now(),
        frames: AtomicU64::new(0),
        first: Mutex::new(None),
        last: Mutex::new(None),
        max_gap_us: AtomicU64::new(0),
    });
    COUNTERS.lock().unwrap().push(Arc::clone(&counter));
    let sink = gst_app::AppSink::builder()
        .caps(&caps.parse::<gst::Caps>()?)
        .sync(false)
        .max_buffers(4)
        .drop(true)
        .build();
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |s| {
                let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let n = counter.frames.fetch_add(1, Ordering::Relaxed);
                let now = Instant::now();
                if n == 0 {
                    *counter.first.lock().unwrap() = Some(counter.started.elapsed().as_secs_f64());
                    println!(
                        "[{:.3}] {} first buffer after {:.0} ms: {:?}",
                        t(),
                        counter.name,
                        counter.started.elapsed().as_secs_f64() * 1e3,
                        sample.caps().map(|c| c.to_string())
                    );
                }
                let mut last = counter.last.lock().unwrap();
                if let Some(l) = *last
                    && n > 50
                {
                    counter
                        .max_gap_us
                        .fetch_max((now - l).as_micros() as u64, Ordering::Relaxed);
                }
                *last = Some(now);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Ok(sink)
}

/// WHIP: a guest's offer → a receiving webrtcbin, decoded to NV12 / F32.
fn ingest(offer: &str, who: &str) -> Result<String> {
    let pipeline = gst::Pipeline::new();
    let webrtc = gst::ElementFactory::make("webrtcbin")
        .property_from_str("bundle-policy", "max-bundle")
        .property("latency", 200u32)
        .build()?;
    pipeline.add(&webrtc)?;
    let picked = picks(&sdp_of(offer)?);
    println!("[{:.3}] ingest picks {picked:?}", t());
    for p in &picked {
        let caps = rtp_caps(p).parse::<gst::Caps>()?;
        webrtc.emit_by_name::<gst_webrtc::WebRTCRTPTransceiver>(
            "add-transceiver",
            &[&gst_webrtc::WebRTCRTPTransceiverDirection::Recvonly, &caps],
        );
    }
    let weak = pipeline.downgrade();
    let who = who.to_owned();
    webrtc.connect_pad_added(move |_, pad| {
        let Some(pipeline) = weak.upgrade() else { return };
        println!("[{:.3}] ingest pad {} {:?}", t(), pad.name(), pad.current_caps().map(|c| c.to_string()));
        let decodebin = gst::ElementFactory::make("decodebin").build().unwrap();
        pipeline.add(&decodebin).unwrap();
        decodebin.sync_state_with_parent().unwrap();
        pad.link(&decodebin.static_pad("sink").unwrap()).unwrap();
        let weak = pipeline.downgrade();
        let who = who.clone();
        decodebin.connect_pad_added(move |_, dpad| {
            let Some(pipeline) = weak.upgrade() else { return };
            let caps = dpad.current_caps().unwrap();
            let media = caps.structure(0).unwrap().name().to_string();
            let (convert, sink) = if media.starts_with("video/") {
                (
                    "videoconvert",
                    counting_sink(format!("{who} video"), "video/x-raw,format=NV12").unwrap(),
                )
            } else {
                (
                    "audioconvert ! audioresample",
                    counting_sink(format!("{who} audio"), "audio/x-raw,format=F32LE,rate=48000,channels=2")
                        .unwrap(),
                )
            };
            let bin = gst::parse::bin_from_description(convert, true).unwrap();
            pipeline.add_many([bin.upcast_ref::<gst::Element>(), sink.upcast_ref()]).unwrap();
            bin.link(&sink).unwrap();
            bin.sync_state_with_parent().unwrap();
            sink.sync_state_with_parent().unwrap();
            dpad.link(&bin.static_pad("sink").unwrap()).unwrap();
        });
    });
    watch_bus(&pipeline, "ingest");
    pipeline.set_state(gst::State::Playing)?;
    let sdp = answer(&webrtc, offer)?;
    SESSIONS.lock().unwrap().push(pipeline);
    Ok(sdp)
}

fn sender(video_pt: u32, audio_pt: u32) -> Result<(gst::Pipeline, gst::Element)> {
    let desc = format!("webrtcbin name=w bundle-policy=max-bundle \
    videotestsrc is-live=true pattern=ball ! video/x-raw,width=1280,height=720,framerate=50/1 \
      ! videoconvert ! vp8enc deadline=1 target-bitrate=3000000 keyframe-max-dist=50 \
      ! rtpvp8pay pt={video_pt} ! application/x-rtp,media=video,encoding-name=VP8,payload={video_pt} ! w. \
    audiotestsrc is-live=true wave=sine freq=440 ! audioconvert ! audioresample ! opusenc \
      ! rtpopuspay pt={audio_pt} ! application/x-rtp,media=audio,encoding-name=OPUS,payload={audio_pt} ! w.");
    let pipeline = gst::parse::launch(&desc)?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("not a pipeline"))?;
    let webrtc = pipeline.by_name("w").context("w")?;
    for pad in webrtc.sink_pads() {
        let tr = pad.property::<gst_webrtc::WebRTCRTPTransceiver>("transceiver");
        tr.set_property("direction", gst_webrtc::WebRTCRTPTransceiverDirection::Sendonly);
    }
    Ok((pipeline, webrtc))
}

/// WHEP: the viewer's (recvonly) offer → a sending webrtcbin (test picture and tone, the
/// stand-in for Program + mix-minus).
fn egress(offer: &str) -> Result<String> {
    let picked = picks(&sdp_of(offer)?);
    println!("[{:.3}] egress picks {picked:?}", t());
    let pt = |video: bool| picked.iter().find(|p| p.video == video).map(|p| p.pt).context("codec not offered");
    let (pipeline, webrtc) = sender(pt(true)?, pt(false)?)?;
    watch_bus(&pipeline, "egress");
    pipeline.set_state(gst::State::Playing)?;
    let sdp = answer(&webrtc, offer)?;
    SESSIONS.lock().unwrap().push(pipeline);
    Ok(sdp)
}

fn sdp_response(r: Result<String>, location: &str) -> axum::response::Response {
    match r {
        Ok(sdp) => (
            StatusCode::CREATED,
            [(header::CONTENT_TYPE, "application/sdp"), (header::LOCATION, location)],
            sdp,
        )
            .into_response(),
        Err(e) => {
            println!("[{:.3}] signalling error: {e:#}", t());
            (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response()
        }
    }
}

async fn serve(port: u16) -> Result<()> {
    let app = Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route(
            "/whip",
            post(|body: String| async move {
                let n = SESSIONS.lock().unwrap().len();
                let r = tokio::task::spawn_blocking(move || ingest(&body, &format!("guest{n}")))
                    .await
                    .unwrap();
                sdp_response(r, "/whip/session")
            }),
        )
        .route(
            "/whep",
            post(|body: String| async move {
                let r = tokio::task::spawn_blocking(move || egress(&body)).await.unwrap();
                sdp_response(r, "/whep/session")
            }),
        )
        .route(
            "/report",
            post(|body: String| async move {
                println!("[{:.3}] browser: {body}", t());
                StatusCode::NO_CONTENT
            }),
        );
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    println!("[{:.3}] listening on {port}", t());
    axum::serve(listener, app).await?;
    Ok(())
}

fn http_post(port: u16, path: &str, body: &str) -> Result<String> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port))?;
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    let (head, body) = out.split_once("\r\n\r\n").context("no body")?;
    if !head.starts_with("HTTP/1.1 201") {
        bail!("{head}\n{body}");
    }
    Ok(body.to_owned())
}

/// A GStreamer WHIP client (the CI test client to come).
fn client(port: u16) -> Result<gst::Pipeline> {
    let started = Instant::now();
    let (pipeline, webrtc) = sender(96, 97)?;
    watch_bus(&pipeline, "client");
    pipeline.set_state(gst::State::Playing)?;
    let p = gst::Promise::new();
    webrtc.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &p]);
    let offer = reply(&p)?.context("no offer")?.get::<gst_webrtc::WebRTCSessionDescription>("offer")?;
    webrtc.emit_by_name::<()>("set-local-description", &[&offer, &None::<gst::Promise>]);
    wait_gathering(&webrtc)?;
    let answer = http_post(port, "/whip", &local_sdp(&webrtc)?)?;
    let desc = gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Answer, sdp_of(&answer)?);
    let p = gst::Promise::new();
    webrtc.emit_by_name::<()>("set-remote-description", &[&desc, &p]);
    reply(&p)?;
    println!("[{:.3}] client: negotiated in {:.0} ms", t(), started.elapsed().as_secs_f64() * 1e3);
    Ok(pipeline)
}

fn print_counters() {
    for c in COUNTERS.lock().unwrap().iter() {
        let n = c.frames.load(Ordering::Relaxed);
        let first = c.first.lock().unwrap().unwrap_or(0.0);
        let span = c.started.elapsed().as_secs_f64() - first;
        println!(
            "[{:.3}] {}: {n} buffers, {:.2}/s since the first, max gap {:.1} ms",
            t(),
            c.name,
            n as f64 / span.max(0.001),
            c.max_gap_us.load(Ordering::Relaxed) as f64 / 1e3
        );
    }
}

fn main() -> Result<()> {
    gst::init()?;
    LazyLock::force(&T0);
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("all");
    let port: u16 = args.get(2).map(|p| p.parse()).transpose()?.unwrap_or(8199);
    let secs: u64 = args.get(3).map(|p| p.parse()).transpose()?.unwrap_or(10);
    let rt = tokio::runtime::Runtime::new()?;
    match mode {
        "serve" => {
            rt.spawn(async move {
                if let Err(e) = serve(port).await {
                    println!("server: {e:#}");
                }
            });
            for _ in 0..secs / 2 {
                std::thread::sleep(Duration::from_secs(2));
                print_counters();
            }
        }
        "client" | "all" => {
            if mode == "all" {
                rt.spawn(async move {
                    if let Err(e) = serve(port).await {
                        println!("server: {e:#}");
                    }
                });
                std::thread::sleep(Duration::from_millis(200));
            }
            let pipeline = client(port)?;
            for _ in 0..secs / 2 {
                std::thread::sleep(Duration::from_secs(2));
                print_counters();
            }
            pipeline.set_state(gst::State::Null)?;
        }
        other => bail!("mode {other}?"),
    }
    for p in SESSIONS.lock().unwrap().drain(..) {
        let _ = p.set_state(gst::State::Null);
    }
    Ok(())
}
