//! `GET /automate` (ADR 0020, `phase-7.md` G9), against a headless engine.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use vma_api::{Api, ApiConfig, ServerStatus};
use vma_core::{FrameRate, Resolution, Rgb8};
use vma_engine::{Command, Format, InputSpec, Source, State, StateReader, headless};

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The API on a free port, with two colour inputs (1 on air, 2 in Preview).
fn api() -> (Api, SocketAddr, vma_engine::CommandSender, StateReader) {
    let (commands, state) = headless(State::new(Format {
        rate: FrameRate::FPS_50,
        resolution: Resolution::HD_1080,
    }))
    .unwrap();
    for v in [10, 20] {
        commands
            .send(
                Source::Ui,
                Command::AddInput {
                    spec: InputSpec::Color {
                        color: Rgb8::new(v, v, v),
                    },
                    name: None,
                },
            )
            .unwrap();
    }
    let config = ApiConfig {
        native: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        compat_http: None,
        compat_tcp: None,
    };
    let api = Api::start(&config, commands.clone(), state.clone()).unwrap();
    let ServerStatus::Listening(address) = api.status().native.clone() else {
        panic!("{:?}", api.status());
    };
    wait(&state, |s| s.inputs.len() == 2);
    (api, address, commands, state)
}

fn wait(state: &StateReader, what: impl Fn(&State) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !what(&state.load()) {
        assert!(Instant::now() < deadline, "{:?}", state.load().automation);
        std::thread::sleep(Duration::from_millis(5));
    }
}

async fn connect(address: SocketAddr) -> Socket {
    tokio_tungstenite::connect_async(format!("ws://{address}/automate"))
        .await
        .unwrap()
        .0
}

async fn say(socket: &mut Socket, value: Value) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

/// The next message of `kind`, skipping the others (state and tally come at any time).
async fn next_of(socket: &mut Socket, kind: &str) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if value["type"] == kind {
            return value;
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn an_automate_says_hello_switches_once_allowed_and_leaves() {
    let (_api, address, commands, state) = api();
    runtime().block_on(async {
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "Réalisateur au son" })).await;
        let welcome = next_of(&mut bot, "welcome").await;
        let id = welcome["id"].as_u64().unwrap();
        let first = next_of(&mut bot, "state").await;
        assert_eq!(
            first["state"]["automation"]["automates"][0]["name"],
            "Réalisateur au son"
        );
        assert_eq!(first["state"]["automation"]["automates"][0]["id"], id);

        // « Automate » is off at start.
        say(&mut bot, json!({ "type": "command", "id": 1, "command": "Cut" })).await;
        let refused = next_of(&mut bot, "result").await;
        assert_eq!(refused["id"], 1);
        assert_eq!(refused["result"], "rejected");
        assert_eq!(refused["error"], "the automates are off (« Automate »)");

        // It cannot switch itself on.
        say(
            &mut bot,
            json!({ "type": "command", "id": "on", "command": { "SetAutomation": { "enabled": true } } }),
        )
        .await;
        let refused = next_of(&mut bot, "result").await;
        assert_eq!(
            (refused["id"].as_str(), refused["error"].as_str()),
            (Some("on"), Some("only the operator may do this"))
        );

        commands
            .send(Source::Ui, Command::SetAutomation { enabled: true })
            .unwrap();
        loop {
            let s = next_of(&mut bot, "state").await;
            if s["state"]["automation"]["enabled"] == true {
                break;
            }
        }
        say(&mut bot, json!({ "type": "command", "id": 2, "command": "Cut" })).await;
        assert_eq!(next_of(&mut bot, "result").await["result"], "ok");
        let program = state.load().program;
        assert_eq!(program, Some(state.load().inputs[1].id));

        // A message it cannot read is answered, the connection stays.
        say(&mut bot, json!({ "type": "dance" })).await;
        assert!(
            next_of(&mut bot, "error").await["error"]
                .as_str()
                .unwrap()
                .starts_with("not a message")
        );
        say(&mut bot, json!({ "type": "command", "id": 3, "command": "Cut" })).await;
        assert_eq!(next_of(&mut bot, "result").await["result"], "ok");

        bot.close(None).await.unwrap();
    });
    wait(&state, |s| s.automation.automates.is_empty());
}

#[test]
fn an_automate_that_falls_is_gone_and_vma_goes_on() {
    // G9: no close frame, the TCP connection just drops.
    let (_api, address, _commands, state) = api();
    runtime().block_on(async {
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "fragile" })).await;
        next_of(&mut bot, "welcome").await;
        drop(bot);
    });
    wait(&state, |s| s.automation.automates.is_empty());
    // The next one gets a new number.
    runtime().block_on(async {
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "suivant" })).await;
        assert_eq!(next_of(&mut bot, "welcome").await["id"], 2);
    });
}

#[test]
fn an_automate_must_say_hello_first() {
    let (_api, address, _commands, state) = api();
    runtime().block_on(async {
        let mut bot = connect(address).await;
        say(
            &mut bot,
            json!({ "type": "command", "id": 1, "command": "Cut" }),
        )
        .await;
        assert_eq!(next_of(&mut bot, "error").await["error"], "say hello first");
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "  " })).await;
        assert!(
            next_of(&mut bot, "error").await["error"]
                .as_str()
                .unwrap()
                .contains("name")
        );
    });
    assert!(state.load().automation.automates.is_empty());
    assert_eq!(state.load().program, Some(state.load().inputs[0].id));
}

/// ADR 0020 § 6: an automate follows the mixer's levels at the pace it asks for.
#[test]
fn an_automate_follows_the_levels() {
    let (api, address, _commands, state) = api();
    let first = state.load().inputs[0].id;
    let reading = |peak: f32, rms: f32| vma_engine::MeterReading {
        peak: [peak, peak / 2.0],
        hold: [peak, peak],
        rms: [rms, 0.0],
    };
    // Input 1 has sound (−6 dB peak, −20 dB RMS left, silence right); input 2 none.
    api.set_levels(std::sync::Arc::new(move |level| match level {
        vma_engine::Level::Input(id) if id == first => {
            Some([reading(0.5012, 0.1), reading(0.25, 0.05)])
        }
        vma_engine::Level::Bus(vma_core::AudioBus::Master) => Some([reading(1.0, 0.5); 2]),
        _ => None,
    }));
    runtime().block_on(async {
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "oreille" })).await;
        next_of(&mut bot, "welcome").await;
        say(
            &mut bot,
            json!({ "type": "subscribe", "levels": { "hz": 50 } }),
        )
        .await;
        let subscribed = next_of(&mut bot, "subscribed").await;
        assert_eq!(subscribed["levels"]["hz"], 20, "at most 20 a second");
        let start = Instant::now();
        let mut levels = Vec::new();
        for _ in 0..10 {
            levels.push(next_of(&mut bot, "levels").await);
        }
        let took = start.elapsed();
        assert!(
            took >= Duration::from_millis(400) && took < Duration::from_millis(1500),
            "{took:?}"
        );
        let last = levels.last().unwrap();
        let inputs = last["inputs"].as_array().unwrap();
        assert_eq!(inputs.len(), 1, "{last}");
        assert_eq!(inputs[0]["number"], 1);
        assert_eq!(inputs[0]["before"]["peak"], json!([-6.0, -12.0]));
        assert_eq!(inputs[0]["before"]["rms"], json!([-20.0, null]));
        assert_eq!(inputs[0]["after"]["rms"][0], -26.0);
        assert_eq!(last["buses"]["master"]["after"]["peak"][0], 0.0);
        assert!(last["buses"].get("a").is_none());

        say(
            &mut bot,
            json!({ "type": "subscribe", "levels": { "hz": 0 } }),
        )
        .await;
        next_of(&mut bot, "subscribed").await;
        // No more levels: the next message is the answer to a command.
        say(
            &mut bot,
            json!({ "type": "command", "id": 1, "command": "Cut" }),
        )
        .await;
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), bot.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            assert_ne!(value["type"], "levels", "stopped");
            if value["type"] == "result" {
                break;
            }
        }
    });
}

#[test]
fn without_sound_there_are_no_levels() {
    let (_api, address, _commands, _state) = api();
    runtime().block_on(async {
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "sourd" })).await;
        next_of(&mut bot, "welcome").await;
        say(
            &mut bot,
            json!({ "type": "subscribe", "levels": { "hz": 10 } }),
        )
        .await;
        assert_eq!(
            next_of(&mut bot, "error").await["error"],
            "no audio levels (VMA runs without sound)"
        );
    });
}

/// A source of readings: the Program grey 10, each input grey (its id × 20), at the pace set.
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
            cell(Some(*id), &[(id.0 * 20) as u8; vma_engine::CELL_BYTES]);
        }
        Some(1234)
    }
}

/// ADR 0020 § 5: an automate asks for pictures and reads them in the shared file.
#[test]
fn an_automate_reads_the_pictures_in_the_shared_file() {
    let (api, address, _commands, state) = api();
    let inputs: Vec<_> = state.load().inputs.iter().map(|i| i.id).collect();
    let fake = std::sync::Arc::new(FakePictures {
        fps: std::sync::atomic::AtomicU32::new(0),
        inputs: inputs.clone(),
    });
    api.set_pictures(fake.clone());
    let path = runtime().block_on(async {
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "œil" })).await;
        next_of(&mut bot, "welcome").await;
        say(
            &mut bot,
            json!({ "type": "subscribe", "pictures": { "fps": 30 } }),
        )
        .await;
        let subscribed = next_of(&mut bot, "subscribed").await;
        let pictures = &subscribed["pictures"];
        assert_eq!(pictures["fps"], 10, "10 a second at most");
        assert_eq!(
            (pictures["width"].as_u64(), pictures["height"].as_u64()),
            (Some(320), Some(180))
        );
        assert_eq!(fake.fps.load(std::sync::atomic::Ordering::Relaxed), 10);
        let path = std::path::PathBuf::from(pictures["path"].as_str().unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        let (frame, cells) = loop {
            if let Some(read) = vma_api::pictures::read_latest(&path).unwrap() {
                break read;
            }
            assert!(Instant::now() < deadline, "no reading");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(frame, 1234);
        assert_eq!(cells.len(), 3);
        assert_eq!((cells[0].input, cells[0].number), (u32::MAX, 0));
        assert!(cells[0].pixels.iter().all(|v| *v == 10));
        for (n, cell) in cells[1..].iter().enumerate() {
            let input = &state.load().inputs[n];
            assert_eq!((cell.input, cell.number), (input.id.0, n as u32 + 1));
            assert_eq!(cell.key, input.key.to_string());
            assert!(cell.pixels.iter().all(|v| *v == (input.id.0 * 20) as u8));
        }
        bot.close(None).await.unwrap();
        path
    });
    // The automate gone, nobody wants pictures.
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.fps.load(std::sync::atomic::Ordering::Relaxed) != 0 {
        assert!(Instant::now() < deadline, "still asked");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(api);
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !path.exists() || cfg!(windows),
        "the file goes with the API"
    );
}

#[test]
fn without_a_render_engine_there_are_no_pictures() {
    let (_api, address, _commands, _state) = api();
    runtime().block_on(async {
        let mut bot = connect(address).await;
        say(&mut bot, json!({ "type": "hello", "name": "aveugle" })).await;
        next_of(&mut bot, "welcome").await;
        say(
            &mut bot,
            json!({ "type": "subscribe", "pictures": { "fps": 5 } }),
        )
        .await;
        assert_eq!(
            next_of(&mut bot, "error").await["error"],
            "no pictures (VMA runs without its render engine)"
        );
    });
}
