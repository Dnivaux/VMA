//! The guest's page with a real browser (ADR 0019, step 7B.5): a headless Chromium (fake
//! camera and microphone, VMA's self-signed certificate accepted as a guest would) opens the
//! link and joins: the guest input goes live, and the page shows its return (pictures
//! decoded by the browser, read through the DevTools protocol).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::{Ipv4Addr, SocketAddr};
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

use vma_api::guests::{GuestServerConfig, GuestTls};
use vma_api::{Api, ApiConfig, ServerStatus};
use vma_core::{FrameRate, Resolution};
use vma_engine::{Command, EngineConfig, InputSpec, InputStatus, Journal, RenderEngine, Source};

struct Browser(Child);

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn folder(name: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("vma-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[ignore = "needs Chromium (VMA_CHROMIUM, or chromium on the PATH): the dev machine"]
fn a_browser_guest_joins_and_receives_the_show() {
    let chromium = std::env::var("VMA_CHROMIUM").unwrap_or_else(|_| "chromium".into());
    let gpu = pollster::block_on(vma_compositor::headless::request_gpu()).unwrap();
    let config = EngineConfig {
        rate: FrameRate::FPS_50,
        resolution: Resolution::new(640, 360).unwrap(),
        stream_clock: Some(vma_io_gst::stream_clock()),
        ..EngineConfig::default()
    };
    let (mut engine, _readers) =
        RenderEngine::spawn(gpu.device.clone(), gpu.queue, config, Journal::Disabled).unwrap();
    let io = vma_io_gst::IoRuntime::start(engine.take_io_port().unwrap()).unwrap();
    let off = ApiConfig {
        native: None,
        compat_http: None,
        compat_tcp: None,
    };
    let dir = folder("guest-page");
    let mut api = Api::start(&off, engine.commands(), engine.state()).unwrap();
    api.start_guests(
        &GuestServerConfig {
            address: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            tls: GuestTls::SelfSigned {
                dir: dir.join("config"),
            },
        },
        engine.guest_doors(),
    )
    .unwrap();
    let token = vma_engine::new_guest_token().unwrap();
    let link = token.expose().unwrap().to_owned();
    engine
        .commands()
        .send(
            Source::Script,
            Command::AddInput {
                spec: InputSpec::Guest { token },
                name: Some("Invitée".into()),
            },
        )
        .unwrap();
    let wait = |what: &str, secs: u64, done: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(secs);
        while !done() {
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait("the guests' server", 5, &|| {
        matches!(api.guest_status(), ServerStatus::Listening(_))
    });
    let ServerStatus::Listening(at) = api.guest_status() else {
        unreachable!()
    };
    let url = format!("https://localhost:{}/invite/{link}#rejoindre", at.port());
    let browser = Browser(
        Process::new(&chromium)
            .args([
                "--headless=new",
                "--use-fake-ui-for-media-stream",
                "--use-fake-device-for-media-stream",
                "--ignore-certificate-errors",
                "--autoplay-policy=no-user-gesture-required",
                "--no-first-run",
                "--remote-debugging-port=0",
                &format!("--user-data-dir={}", dir.join("browser").display()),
                &url,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("{chromium}: {e}")),
    );
    let state = engine.state();
    let guest = || {
        state
            .load()
            .inputs
            .iter()
            .find(|i| matches!(i.spec, InputSpec::Guest { .. }))
            .map(|i| (i.id, i.status))
            .unwrap()
    };
    wait("the guest live", 30, &|| {
        matches!(guest().1, InputStatus::Live { .. })
    });
    let doors = engine.guest_doors();
    let id = guest().0;
    wait("the guest's return", 15, &|| {
        doors.get_return(id).is_some_and(|d| d.is_live())
    });
    // Stays live: no reconnection loop.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        matches!(guest().1, InputStatus::Live { .. }),
        "{:?}",
        guest().1
    );
    assert!(doors.get_return(id).unwrap().is_live());
    // The page shows the return: the browser decodes its pictures (the server's side alone
    // missed a return the browser did not show, 2026-12-02).
    let mut page = DevTools::open(&dir.join("browser"));
    let mut show = || page.evaluate(SHOW);
    let first = show();
    std::thread::sleep(Duration::from_secs(2));
    let then = show();
    eprintln!("show: {first} then {then}");
    assert_eq!(then["hidden"], false, "{then}");
    assert_eq!(
        (then["width"].as_u64(), then["height"].as_u64()),
        (Some(1280), Some(720)),
        "{then}"
    );
    let decoded = then["frames"].as_u64().unwrap() - first["frames"].as_u64().unwrap();
    assert!(
        decoded >= 50,
        "{decoded} pictures decoded in 2 s: {first} then {then}"
    );
    drop(browser);
    drop(api);
    drop(engine);
    drop(io);
    let _ = std::fs::remove_dir_all(dir);
}

/// What the page's « L'émission » player shows.
const SHOW: &str = "(() => { const v = document.getElementById('show'); \
    const q = v.getVideoPlaybackQuality(); \
    return { hidden: document.getElementById('show-box').hidden, width: v.videoWidth, \
    height: v.videoHeight, frames: q.totalVideoFrames, dropped: q.droppedVideoFrames, \
    paused: v.paused }; })()";

/// The page of a Chromium started with `--remote-debugging-port=0`, through the DevTools
/// protocol (its port is in `DevToolsActivePort`, in the profile's folder).
struct DevTools {
    socket: tungstenite::WebSocket<std::net::TcpStream>,
    next: u64,
}

impl DevTools {
    fn open(profile: &std::path::Path) -> Self {
        use std::io::{Read, Write};
        let file = profile.join("DevToolsActivePort");
        let port: u16 = std::fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()))
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let mut http = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        http.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            http,
            "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        // Read up to the announced length: Chromium keeps the connection open.
        let mut reply = Vec::new();
        let mut chunk = [0u8; 4096];
        let body = loop {
            let n = http.read(&mut chunk).unwrap();
            assert!(
                n > 0,
                "DevTools on {port}: {:?}",
                String::from_utf8_lossy(&reply)
            );
            reply.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&reply);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length: usize = head
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().ok())?
                })
                .unwrap_or_else(|| panic!("no length: {head}"));
            if body.len() >= length {
                break body.to_owned();
            }
        };
        let targets: serde_json::Value = serde_json::from_str(&body).unwrap();
        let page = targets
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["type"] == "page" && t["url"].as_str().unwrap().contains("/invite/"))
            .unwrap_or_else(|| panic!("no guest page: {targets}"));
        let url = page["webSocketDebuggerUrl"].as_str().unwrap();
        let stream = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (socket, _) = tungstenite::client(url, stream).unwrap();
        Self { socket, next: 1 }
    }

    /// The value of a JavaScript expression in the page (by value: JSON).
    fn evaluate(&mut self, expression: &str) -> serde_json::Value {
        let id = self.next;
        self.next += 1;
        let call = serde_json::json!({
            "id": id,
            "method": "Runtime.evaluate",
            "params": { "expression": expression, "returnByValue": true },
        });
        self.socket.send(call.to_string().into()).unwrap();
        loop {
            let message = self.socket.read().unwrap();
            let Ok(text) = message.to_text() else {
                continue;
            };
            let reply: serde_json::Value = serde_json::from_str(text).unwrap();
            if reply["id"] == id {
                return reply["result"]["result"]["value"].clone();
            }
        }
    }
}
