//! The guest's page with a real browser (ADR 0019, step 7B.5): a headless Chromium (fake
//! camera and microphone, VMA's self-signed certificate accepted as a guest would) opens the
//! link and joins: the guest input goes live and its return is received.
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
    drop(browser);
    drop(api);
    drop(engine);
    drop(io);
    let _ = std::fs::remove_dir_all(dir);
}
