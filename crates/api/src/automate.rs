//! `GET /automate` (ADR 0020 § 2): one WebSocket per automate.
//!
//! The client introduces itself (`{"type":"hello","name":"…"}`), is reported to the engine
//! (`AutomateJoined`), then receives the state and the tally as `/events` sends them, and sends
//! `{"type":"command","id":…,"command":{…}}`, answered by `{"type":"result","id":…,…}`. Its
//! commands carry `Source::Automate`: the engine's guard refuses them while « Automate » is
//! off or the operator holds the controls. When the connection ends, for any reason, the
//! engine is told (`AutomateLeft`).

use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::State as Extract;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};
use vma_engine::{AutomateId, Command, Source};

use crate::native::send;
use crate::{RunError, Shared, run_as, tally};

/// An automate that has not said who it is in this time is disconnected.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// What an automate sends.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    Hello {
        name: String,
    },
    Command {
        /// The client's own number for the command, sent back with its result.
        #[serde(default)]
        id: Value,
        command: Box<Command>,
    },
}

pub(crate) async fn automate(
    Extract(shared): Extract<Shared>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| connection(socket, shared))
}

fn error(text: impl std::fmt::Display) -> Value {
    json!({ "type": "error", "error": text.to_string() })
}

/// Reads the next client message; `None` when the connection ended.
async fn receive(socket: &mut WebSocket) -> Option<Result<ClientMessage, String>> {
    loop {
        match socket.recv().await? {
            Ok(Message::Text(text)) => {
                return Some(serde_json::from_str(&text).map_err(|e| e.to_string()));
            }
            Ok(Message::Binary(_)) => return Some(Err("binary messages are not read".into())),
            // Pings are answered by axum.
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Ok(Message::Close(_)) | Err(_) => return None,
        }
    }
}

async fn connection(mut socket: WebSocket, shared: Shared) {
    let name = match tokio::time::timeout(HELLO_TIMEOUT, receive(&mut socket)).await {
        Ok(Some(Ok(ClientMessage::Hello { name }))) => name,
        Ok(None) => return,
        Ok(Some(Ok(_))) => {
            let _ = send(&mut socket, &error("say hello first")).await;
            return;
        }
        Ok(Some(Err(e))) => {
            let _ = send(&mut socket, &error(format!("not a message: {e}"))).await;
            return;
        }
        Err(_) => {
            let _ = send(&mut socket, &error("no hello in time")).await;
            return;
        }
    };
    let id = AutomateId(shared.automate_ids.fetch_add(1, Ordering::Relaxed));
    let since_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let joined = Command::AutomateJoined {
        id,
        name: name.clone(),
        since_ms,
    };
    if let Err(e) = run_as(&shared, Source::Api, joined).await {
        let _ = send(&mut socket, &error(e)).await;
        return;
    }
    tracing::info!(%id, %name, "automate connected");
    follow(&mut socket, &shared, id).await;
    // Whatever ended the connection, the automate is gone.
    if let Err(e) = shared
        .commands
        .send(Source::Api, Command::AutomateLeft { id })
    {
        tracing::warn!(%id, error = %e, "automate's departure not reported");
    }
    tracing::info!(%id, %name, "automate disconnected");
}

/// The connection of automate `id`, until it ends.
async fn follow(socket: &mut WebSocket, shared: &Shared, id: AutomateId) {
    if !send(socket, &json!({ "type": "welcome", "id": id.0 })).await {
        return;
    }
    let mut versions = shared.versions.clone();
    let mut last_version = None;
    let mut last_tally = None;
    loop {
        let state = shared.state.load();
        versions.mark_unchanged();
        if last_version != Some(state.version) {
            last_version = Some(state.version);
            if !send(socket, &json!({ "type": "state", "state": &*state })).await {
                return;
            }
        }
        let lights = tally(&state);
        if last_tally.as_ref() != Some(&lights) {
            if !send(socket, &json!({ "type": "tally", "tally": &lights })).await {
                return;
            }
            last_tally = Some(lights);
        }
        loop {
            tokio::select! {
                changed = versions.changed() => match changed {
                    Ok(()) => break,
                    Err(_) => return,
                },
                received = receive(socket) => {
                    let answer = match received {
                        None => return,
                        Some(Err(e)) => error(format!("not a message: {e}")),
                        Some(Ok(ClientMessage::Hello { .. })) => error("already introduced"),
                        Some(Ok(ClientMessage::Command { id: number, command })) => {
                            result(number, run_as(shared, Source::Automate(id), *command).await)
                        }
                    };
                    if !send(socket, &answer).await {
                        return;
                    }
                }
            }
        }
    }
}

fn result(number: Value, outcome: Result<vma_engine::CommandId, RunError>) -> Value {
    match outcome {
        Ok(_) => json!({ "type": "result", "id": number, "result": "ok" }),
        Err(RunError::Rejected(reason)) => {
            json!({ "type": "result", "id": number, "result": "rejected", "error": reason })
        }
        Err(e) => {
            json!({ "type": "result", "id": number, "result": "failed", "error": e.to_string() })
        }
    }
}
