//! The web controller (Phase 8C, ADR 0022; `phase-8.md` H11, H12), against a headless engine.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest as _};
use vma_api::web::WebSettings;
use vma_api::{Api, ApiConfig, ServerStatus};
use vma_core::{FrameRate, Resolution, Rgb8};
use vma_engine::{Command, Format, InputSpec, Source, State, headless};

fn state() -> State {
    let mut state = State::new(Format {
        rate: FrameRate::FPS_50,
        resolution: Resolution::HD_1080,
    });
    for r in [10, 20] {
        state
            .apply(&Command::AddInput {
                spec: InputSpec::Color {
                    color: Rgb8::new(r, 0, 0),
                },
                name: Some(format!("Couleur {r}")),
            })
            .unwrap();
    }
    state
}

fn no_api() -> ApiConfig {
    ApiConfig {
        native: None,
        compat_http: None,
        compat_tcp: None,
    }
}

fn open(password: &str) -> WebSettings {
    let mut s = WebSettings {
        open: true,
        port: 0,
        ..WebSettings::default()
    };
    s.complete();
    s.set_password(password);
    s
}

/// The web controller on a free port, and where it listens (on this machine's loopback).
fn controller(
    settings: &WebSettings,
    commands: vma_engine::CommandSender,
    state: vma_engine::StateReader,
) -> (Api, SocketAddr) {
    let mut api = Api::start(&no_api(), commands, state).unwrap();
    api.start_web(settings, None);
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if let ServerStatus::Listening(at) = api.web_status() {
            return (api, SocketAddr::from((Ipv4Addr::LOCALHOST, at.port())));
        }
        assert!(Instant::now() < end, "{:?}", api.web_status());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A plain HTTP/1.1 request: status, headers, body.
fn http(
    address: SocketAddr,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: vma\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let status = answer[9..12].parse().unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    (status, head.to_owned(), body.to_owned())
}

fn cookie_of(head: &str) -> Option<String> {
    head.lines()
        .find_map(|l| {
            l.strip_prefix("set-cookie: ")
                .or_else(|| l.strip_prefix("Set-Cookie: "))
        })
        .and_then(|c| c.split(';').next())
        .map(str::to_owned)
}

/// H11: closed by default; without the link nothing (401); the link gives a session; with a
/// password, the link asks for it; a new link or password disconnects every tablet.
#[test]
fn access_needs_the_link_and_the_password() {
    let (commands, reader) = headless(state()).unwrap();
    let mut closed = Api::start(&no_api(), commands.clone(), reader.clone()).unwrap();
    closed.start_web(&WebSettings::default(), None);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(closed.web_status(), ServerStatus::Off, "closed by default");
    drop(closed);

    let settings = open("");
    let (api, at) = controller(&settings, commands.clone(), reader.clone());
    for path in ["/", "/app.js", "/style.css", "/ws", "/?k=0123"] {
        assert_eq!(http(at, "GET", path, "", "").0, 401, "{path}");
    }
    let (status, head, _) = http(at, "GET", &format!("/?k={}", settings.token), "", "");
    assert_eq!(status, 303);
    let cookie = cookie_of(&head).unwrap();
    assert_eq!(cookie, format!("vma_web={}", settings.token));
    assert!(head.to_ascii_lowercase().contains("httponly"));
    let with = format!("Cookie: {cookie}\r\n");
    let (status, _, body) = http(at, "GET", "/", &with, "");
    assert_eq!(status, 200);
    assert!(body.contains("VMA · contrôleur"), "{body}");
    assert_eq!(http(at, "GET", "/app.js", &with, "").0, 200);
    drop(api);

    // A new link: the old cookie is refused.
    let mut fresh = settings.clone();
    fresh.new_link();
    let (api, at) = controller(&fresh, commands.clone(), reader.clone());
    assert_eq!(
        http(at, "GET", "/", &with, "").0,
        401,
        "a new link disconnects"
    );
    drop(api);

    // A password: the link asks for it; a wrong one costs a second.
    let guarded = open("régie");
    let (_api, at) = controller(&guarded, commands, reader);
    let (status, head, body) = http(at, "GET", &format!("/?k={}", guarded.token), "", "");
    assert_eq!(status, 200);
    assert!(cookie_of(&head).is_none(), "no session before the password");
    assert!(body.contains("Mot de passe"), "{body}");
    let form = "Content-Type: application/x-www-form-urlencoded\r\n";
    let started = Instant::now();
    let wrong = format!("k={}&password=autre", guarded.token);
    assert_eq!(http(at, "POST", "/login", form, &wrong).0, 401);
    assert!(started.elapsed() >= Duration::from_millis(900));
    let right = format!("k={}&password=r%C3%A9gie", guarded.token);
    let (status, head, _) = http(at, "POST", "/login", form, &right);
    assert_eq!(status, 303);
    let cookie = cookie_of(&head).unwrap();
    assert_eq!(cookie, format!("vma_web={}", guarded.cookie()));
    assert_eq!(
        http(at, "GET", "/", &format!("Cookie: {cookie}\r\n"), "").0,
        200
    );
    let token_only = format!("Cookie: vma_web={}\r\n", guarded.token);
    assert_eq!(
        http(at, "GET", "/", &token_only, "").0,
        401,
        "the password's secret is needed"
    );
}

async fn socket(
    at: SocketAddr,
    cookie: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut request = format!("ws://{at}/ws").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Cookie", format!("vma_web={cookie}").parse().unwrap());
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// The next JSON message that has `key`, within 5 s.
async fn next_with(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    test: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let read = async {
        while let Some(Ok(message)) = ws.next().await {
            if let tungstenite::Message::Text(text) = message {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                if test(&value) {
                    return value;
                }
            }
        }
        panic!("socket closed");
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .unwrap()
}

/// H12: the page gets the whole state, then what changes; a press is a compat call that
/// reaches the engine.
#[test]
fn a_page_follows_the_state_and_sends_calls() {
    let settings = open("");
    let (commands, reader) = headless(state()).unwrap();
    let (_api, at) = controller(&settings, commands, reader.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut ws = socket(at, &settings.cookie()).await;
        let first = next_with(&mut ws, |v| v.get("state").is_some()).await;
        let parts = &first["state"];
        for part in [
            "inputs",
            "mix",
            "outputs",
            "shortcuts",
            "match",
            "titles",
            "tally",
        ] {
            assert!(parts.get(part).is_some(), "{part} in {parts}");
        }
        assert_eq!(parts["inputs"][1]["name"], "Couleur 20");
        let call = r#"{"id": 3, "call": {"Function": "PreviewInput", "Input": 1}}"#;
        ws.send(tungstenite::Message::Text(call.into()))
            .await
            .unwrap();
        let reply = next_with(&mut ws, |v| v.get("id").is_some()).await;
        assert_eq!(reply["ok"], true, "{reply}");
        let changed = next_with(&mut ws, |v| v["state"].get("mix").is_some()).await;
        assert_eq!(changed["state"]["mix"]["preview"], 1);
        assert!(
            changed["state"].get("inputs").is_none(),
            "only what changed"
        );
        let bad = r#"{"id": 4, "call": {"Function": "Inconnue"}}"#;
        ws.send(tungstenite::Message::Text(bad.into()))
            .await
            .unwrap();
        let reply = next_with(&mut ws, |v| v.get("id").is_some()).await;
        assert!(
            reply["error"].as_str().unwrap().contains("not supported"),
            "{reply}"
        );
    });
    assert_eq!(reader.load().preview, Some(reader.load().inputs[0].id));
}

/// H12: the calls of the page go out with the source `Web` (journaled so, counted by the
/// automates' guard as the operator's).
#[test]
fn calls_are_sent_from_the_web() {
    let settings = open("");
    let (commands, probe) = vma_engine::CommandSender::probe();
    let (reader, _publisher) = vma_engine::StateReader::standalone(state());
    let (_api, at) = controller(&settings, commands, reader);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut ws = socket(at, &settings.cookie()).await;
        next_with(&mut ws, |v| v.get("state").is_some()).await;
        let call = r#"{"id": 1, "call": {"Function": "ScoreAdjust", "SelectedName": "Away"}}"#;
        ws.send(tungstenite::Message::Text(call.into()))
            .await
            .unwrap();
        // The probe does not answer: the page is told so after 2 s.
        next_with(&mut ws, |v| v.get("id").is_some()).await;
    });
    let sent = probe.take();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, Source::Web);
    assert!(
        matches!(sent[0].1, Command::Match { .. }),
        "{:?}",
        sent[0].1
    );
}

/// Readings of the Program and of every input, at the pace asked.
struct FakePictures {
    fps: std::sync::atomic::AtomicU32,
    inputs: Vec<vma_core::InputId>,
}

impl vma_api::pictures::PictureSource for FakePictures {
    fn set_fps(&self, fps: u32) {
        self.fps.store(fps, std::sync::atomic::Ordering::Relaxed);
    }

    fn next(
        &self,
        timeout: Duration,
        cell: &mut dyn FnMut(Option<vma_core::InputId>, &[u8]),
    ) -> Option<u64> {
        let fps = self.fps.load(std::sync::atomic::Ordering::Relaxed);
        if fps == 0 {
            std::thread::sleep(timeout);
            return None;
        }
        std::thread::sleep(Duration::from_secs(1) / fps);
        cell(None, &[10; vma_engine::CELL_BYTES]);
        for id in &self.inputs {
            cell(Some(*id), &[(id.0 * 60) as u8; vma_engine::CELL_BYTES]);
        }
        Some(1)
    }
}

/// H13: no reading while no page wants pictures; a page that asks gets the Program and the
/// inputs in JPEG, 5 a second at most; when it goes, the readings stop.
#[test]
fn pictures_go_to_the_pages_that_ask_for_them() {
    let settings = open("");
    let (commands, reader) = headless(state()).unwrap();
    let fake = std::sync::Arc::new(FakePictures {
        fps: std::sync::atomic::AtomicU32::new(0),
        inputs: reader.load().inputs.iter().map(|i| i.id).collect(),
    });
    let mut api = Api::start(&no_api(), commands, reader).unwrap();
    api.set_pictures(fake.clone());
    api.start_web(&settings, None);
    let end = Instant::now() + Duration::from_secs(5);
    let at = loop {
        if let ServerStatus::Listening(at) = api.web_status() {
            break SocketAddr::from((Ipv4Addr::LOCALHOST, at.port()));
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    };
    let fps = || fake.fps.load(std::sync::atomic::Ordering::Relaxed);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut watcher = socket(at, &settings.cookie()).await;
        next_with(&mut watcher, |v| v.get("state").is_some()).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(fps(), 0, "no page wants pictures: no reading");
        let mut viewer = socket(at, &settings.cookie()).await;
        next_with(&mut viewer, |v| v.get("state").is_some()).await;
        let ask = r#"{"images": ["program", "inputs"]}"#;
        viewer
            .send(tungstenite::Message::Text(ask.into()))
            .await
            .unwrap();
        let started = Instant::now();
        let (mut program, mut inputs) = (0u32, std::collections::BTreeSet::new());
        while started.elapsed() < Duration::from_secs(2) {
            let next = tokio::time::timeout(Duration::from_secs(1), viewer.next()).await;
            if let Ok(Some(Ok(tungstenite::Message::Binary(bytes)))) = next {
                assert_eq!(&bytes[5..7], &[0xFF, 0xD8], "a JPEG");
                match bytes[0] {
                    0 => program += 1,
                    2 => {
                        inputs.insert(u32::from_le_bytes(bytes[1..5].try_into().unwrap()));
                    }
                    other => panic!("kind {other}"),
                }
            }
        }
        assert_eq!(fps(), 5);
        assert!(
            (5..=11).contains(&program),
            "{program} Program pictures in 2 s"
        );
        assert_eq!(inputs, [1, 2].into(), "each input by its number");
        drop(viewer);
        let end = Instant::now() + Duration::from_secs(2);
        while fps() != 0 {
            assert!(Instant::now() < end, "the readings stop with the last page");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(watcher);
    });
}
