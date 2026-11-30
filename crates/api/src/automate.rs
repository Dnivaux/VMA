//! `GET /automate` (ADR 0020 § 2): one WebSocket per automate.
//!
//! The client introduces itself (`{"type":"hello","name":"…"}`), is reported to the engine
//! (`AutomateJoined`), then receives the state and the tally as `/events` sends them, and sends
//! `{"type":"command","id":…,"command":{…}}`, answered by `{"type":"result","id":…,…}`. Its
//! commands carry `Source::Automate`: the engine's guard refuses them while « Automate » is
//! off or the operator holds the controls. When the connection ends, for any reason, the
//! engine is told (`AutomateLeft`).
//!
//! `{"type":"subscribe","levels":{"hz":20}}` makes the connection send the mixer's levels
//! (ADR 0020 § 6), read from the meters' atomics at that pace, never through `vma-control`;
//! `{"type":"subscribe","pictures":{"fps":10}}` has the Program and the inputs written into a
//! shared file, whose path the answer gives (module `pictures`).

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
    Subscribe {
        #[serde(default)]
        levels: Option<LevelsWanted>,
        #[serde(default)]
        pictures: Option<PicturesWanted>,
    },
}

#[derive(Debug, Deserialize)]
struct PicturesWanted {
    /// Pictures per second (1 to 10); 0 stops them.
    fps: u32,
}

#[derive(Debug, Deserialize)]
struct LevelsWanted {
    /// Messages per second (1 to [`MAX_LEVELS_HZ`]); 0 stops them.
    hz: u32,
}

/// Fastest pace of the levels.
const MAX_LEVELS_HZ: u32 = 20;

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
    if let Some(pictures) = shared.pictures.get() {
        pictures.leave(id.0);
    }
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
    let mut levels_every: Option<tokio::time::Interval> = None;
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
                () = next_tick(&mut levels_every) => {
                    let Some(levels) = shared.levels.get() else { continue };
                    if !send(socket, &levels_message(&shared.state.load(), levels)).await {
                        return;
                    }
                }
                received = receive(socket) => {
                    let answer = match received {
                        None => return,
                        Some(Err(e)) => error(format!("not a message: {e}")),
                        Some(Ok(ClientMessage::Hello { .. })) => error("already introduced"),
                        Some(Ok(ClientMessage::Command { id: number, command })) => {
                            result(number, run_as(shared, Source::Automate(id), *command).await)
                        }
                        Some(Ok(ClientMessage::Subscribe { levels, pictures })) => {
                            subscribe(shared, id, levels, pictures, &mut levels_every)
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

/// Waits for the next tick of `every`; never, without one.
async fn next_tick(every: &mut Option<tokio::time::Interval>) {
    match every {
        Some(every) => {
            every.tick().await;
        }
        None => std::future::pending().await,
    }
}

fn subscribe(
    shared: &Shared,
    id: AutomateId,
    levels: Option<LevelsWanted>,
    pictures: Option<PicturesWanted>,
    every: &mut Option<tokio::time::Interval>,
) -> Value {
    if levels.is_none() && pictures.is_none() {
        return error("nothing to subscribe to");
    }
    let mut answer = serde_json::Map::new();
    answer.insert("type".into(), json!("subscribed"));
    if let Some(LevelsWanted { hz }) = levels {
        if hz == 0 {
            *every = None;
            answer.insert("levels".into(), json!({ "hz": 0 }));
        } else if shared.levels.get().is_none() {
            return error("no audio levels (VMA runs without sound)");
        } else {
            let hz = hz.min(MAX_LEVELS_HZ);
            let mut interval = tokio::time::interval(Duration::from_secs(1) / hz);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            *every = Some(interval);
            answer.insert("levels".into(), json!({ "hz": hz }));
        }
    }
    if let Some(PicturesWanted { fps }) = pictures {
        let Some(hub) = shared.pictures.get() else {
            return error("no pictures (VMA runs without its render engine)");
        };
        let fps = fps.min(vma_engine::MAX_PLUGIN_FPS);
        match hub.subscribe(id.0, fps) {
            Ok(path) => {
                answer.insert(
                    "pictures".into(),
                    json!({
                        "fps": fps,
                        "path": path.display().to_string(),
                        "width": crate::pictures::WIDTH,
                        "height": crate::pictures::HEIGHT,
                        "cells": vma_engine::PLUGIN_CELLS,
                        "header_bytes": crate::pictures::HEADER_BYTES,
                        "bank_bytes": crate::pictures::BANK_BYTES,
                        "pixels_offset": crate::pictures::PIXELS_OFFSET,
                        "cell_entry_bytes": crate::pictures::CELL_ENTRY_BYTES,
                    }),
                );
            }
            Err(e) => return error(format!("pictures not shared: {e}")),
        }
    }
    Value::Object(answer)
}

/// Decibels of a linear level, to 0.1 dB; `null` for silence (JSON has no −∞).
fn db(linear: f32) -> Value {
    if linear > 0.0 {
        json!((f64::from(vma_engine::to_db(linear)) * 10.0).round() / 10.0)
    } else {
        Value::Null
    }
}

fn reading(r: &vma_engine::MeterReading) -> Value {
    json!({
        "peak": r.peak.map(db),
        "rms": r.rms.map(db),
    })
}

fn pair(levels: [vma_engine::MeterReading; 2]) -> Value {
    let [before, after] = levels;
    json!({ "before": reading(&before), "after": reading(&after) })
}

/// The levels of every input with sound and of the buses, now.
fn levels_message(state: &vma_engine::State, levels: &crate::Levels) -> Value {
    let inputs: Vec<Value> = state
        .inputs
        .iter()
        .enumerate()
        .filter_map(|(position, input)| {
            let read = levels(vma_engine::Level::Input(input.id))?;
            let mut value = pair(read);
            if let Value::Object(map) = &mut value {
                map.insert("number".into(), json!(position + 1));
                map.insert("key".into(), json!(input.key));
            }
            Some(value)
        })
        .collect();
    let mut buses = serde_json::Map::new();
    for bus in vma_core::AudioBus::ALL {
        if let Some(read) = levels(vma_engine::Level::Bus(bus)) {
            let name = match bus {
                vma_core::AudioBus::Master => "master",
                vma_core::AudioBus::A => "a",
                vma_core::AudioBus::B => "b",
            };
            buses.insert(name.into(), pair(read));
        }
    }
    json!({ "type": "levels", "inputs": inputs, "buses": buses })
}
