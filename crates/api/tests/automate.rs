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
