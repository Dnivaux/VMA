//! The connection to VMA (`/automate`, `docs/specs/api-native.md`).
//!
//! [`Brain`] turns VMA's messages into the messages to send back (no network, testable);
//! [`run`] connects, says hello, follows the levels and the state, and starts again 2 s after
//! VMA went away, until it is told to stop.

use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use crate::config::{Config, find_input};
use crate::director::{Director, OnAir, Shot};

/// Levels asked for, per second.
pub const LEVELS_HZ: u32 = 20;
/// A refused cut is not asked again before this.
const RETRY_AFTER_MS: u64 = 1_000;
/// A cut without an answer in this time is forgotten.
const ANSWER_TIMEOUT_MS: u64 = 3_000;
/// Between two connection attempts.
const RECONNECT: Duration = Duration::from_secs(2);
/// How often [`run`] looks at its stop flag while VMA says nothing.
const READ_TIMEOUT: Duration = Duration::from_millis(200);

/// The inputs of the settings, found in VMA's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Resolved {
    /// Per voice: the microphone's key, the camera's id.
    microphones: Vec<Option<String>>,
    cameras: Vec<Option<u64>>,
    wide: Option<u64>,
}

/// What the automate knows and decides, message by message.
#[derive(Debug)]
pub struct Brain {
    config: Config,
    director: Director,
    resolved: Resolved,
    /// « Automate » on and the operator not holding the controls.
    allowed: bool,
    program: Option<u64>,
    on_air: OnAir,
    /// The cut sent and not yet answered: its number, its shot, when.
    pending: Option<(u64, Shot, u64)>,
    refused_at: Option<u64>,
    next_id: u64,
    /// Names of the settings missing from VMA's state (told once per change).
    missing: Vec<String>,
}

impl Brain {
    pub fn new(config: Config) -> Self {
        let director = Director::new(config.settings, config.voices.len(), config.wide.is_some());
        Self {
            config,
            director,
            resolved: Resolved::default(),
            allowed: false,
            program: None,
            on_air: OnAir {
                shot: None,
                since_ms: 0,
            },
            pending: None,
            refused_at: None,
            next_id: 1,
            missing: Vec::new(),
        }
    }

    /// The first message: who this automate is.
    pub fn hello(&self) -> Value {
        json!({ "type": "hello", "name": self.config.name })
    }

    pub fn director(&self) -> &Director {
        &self.director
    }

    /// VMA's message `message` at `t_ms` (a monotonic time); the messages to send back.
    pub fn handle(&mut self, t_ms: u64, message: &Value) -> Vec<Value> {
        match message.get("type").and_then(Value::as_str) {
            Some("welcome") => {
                vec![json!({ "type": "subscribe", "levels": { "hz": LEVELS_HZ } })]
            }
            Some("state") => {
                if let Some(state) = message.get("state") {
                    self.follow_state(t_ms, state);
                }
                Vec::new()
            }
            Some("levels") => self.hear(t_ms, message).into_iter().collect(),
            Some("result") => {
                self.answered(t_ms, message);
                Vec::new()
            }
            Some("error") => {
                tracing::warn!(error = %message["error"], "VMA refused a message");
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn follow_state(&mut self, t_ms: u64, state: &Value) {
        let mut missing = Vec::new();
        let mut find = |name: &str| {
            let found = find_input(state, name);
            if found.is_none() {
                missing.push(name.to_owned());
            }
            found
        };
        let mut resolved = Resolved::default();
        for voice in &self.config.voices {
            resolved
                .microphones
                .push(find(&voice.microphone).map(|(_, key)| key.to_owned()));
            resolved.cameras.push(find(&voice.camera).map(|(id, _)| id));
        }
        resolved.wide = self
            .config
            .wide
            .as_deref()
            .and_then(|w| find(w).map(|(id, _)| id));
        if missing != self.missing {
            if !missing.is_empty() {
                tracing::warn!(?missing, "inputs of the settings not in VMA");
            }
            self.missing = missing;
        }
        self.resolved = resolved;

        let automation = &state["automation"];
        let allowed = automation["enabled"] == true && automation["held_until_ms"].is_null();
        if allowed != self.allowed {
            tracing::info!(allowed, "automate allowed to switch");
            self.allowed = allowed;
        }
        let program = state["program"].as_u64();
        let shot = program.and_then(|p| self.shot_of(p));
        if program != self.program || shot != self.on_air.shot {
            self.program = program;
            self.on_air = OnAir {
                shot,
                since_ms: t_ms,
            };
        }
    }

    /// The shot `input` is, if the director chooses it.
    fn shot_of(&self, input: u64) -> Option<Shot> {
        if self.resolved.wide == Some(input) {
            return Some(Shot::Wide);
        }
        self.resolved
            .cameras
            .iter()
            .position(|c| *c == Some(input))
            .map(Shot::Voice)
    }

    fn input_of(&self, shot: Shot) -> Option<u64> {
        match shot {
            Shot::Wide => self.resolved.wide,
            Shot::Voice(n) => self.resolved.cameras.get(n).copied().flatten(),
        }
    }

    fn hear(&mut self, t_ms: u64, message: &Value) -> Option<Value> {
        let field = self.config.levels.field();
        let inputs = message["inputs"].as_array();
        let levels: Vec<Option<f32>> = self
            .resolved
            .microphones
            .iter()
            .map(|key| {
                let key = key.as_deref()?;
                let input = inputs?.iter().find(|i| i["key"] == key)?;
                input
                    .get(field)
                    .and_then(|f| f.get("rms"))
                    .and_then(Value::as_array)?
                    .iter()
                    .filter_map(Value::as_f64)
                    .map(|db| db as f32)
                    .reduce(f32::max)
            })
            .collect();
        let wanted = self.director.step(t_ms, &levels, self.on_air)?;
        if !self.allowed {
            return None;
        }
        if let Some((_, _, sent)) = self.pending {
            if t_ms.saturating_sub(sent) < ANSWER_TIMEOUT_MS {
                return None;
            }
            self.pending = None;
        }
        if self
            .refused_at
            .is_some_and(|at| t_ms.saturating_sub(at) < RETRY_AFTER_MS)
        {
            return None;
        }
        let input = self.input_of(wanted)?;
        let id = self.next_id;
        self.next_id += 1;
        self.pending = Some((id, wanted, t_ms));
        tracing::info!(?wanted, input, "cut");
        Some(json!({ "type": "command", "id": id, "command": self.config.command(input) }))
    }

    fn answered(&mut self, t_ms: u64, message: &Value) {
        let Some((id, shot, _)) = self.pending else {
            return;
        };
        if message["id"].as_u64() != Some(id) {
            return;
        }
        self.pending = None;
        if message["result"] == "ok" {
            self.refused_at = None;
        } else {
            tracing::info!(?shot, reason = %message["error"], "cut refused");
            self.refused_at = Some(t_ms);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("VMA cannot be reached at {url}: {source}")]
    Connect {
        url: String,
        source: Box<tungstenite::Error>,
    },
    #[error("connection lost: {0}")]
    Lost(#[from] Box<tungstenite::Error>),
    #[error("VMA said: {0}")]
    Refused(String),
}

/// Connects to VMA and follows it until `stop`; after a lost connection, tries again every
/// 2 s.
pub fn run(config: &Config, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        match session(config, stop) {
            Ok(()) => return,
            Err(e) => tracing::warn!(error = %e, "not connected to VMA"),
        }
        let until = Instant::now() + RECONNECT;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn send(
    socket: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    value: &Value,
) -> Result<(), ClientError> {
    socket
        .send(Message::Text(value.to_string().into()))
        .map_err(|e| ClientError::Lost(Box::new(e)))
}

/// One connection, until it ends (`Ok` only when told to stop).
fn session(config: &Config, stop: &AtomicBool) -> Result<(), ClientError> {
    let (mut socket, _) =
        tungstenite::connect(config.url.as_str()).map_err(|source| ClientError::Connect {
            url: config.url.clone(),
            source: Box::new(source),
        })?;
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        // Unchecked: without it, the stop flag is only seen at VMA's next message.
        let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    }
    let mut brain = Brain::new(config.clone());
    send(&mut socket, &brain.hello())?;
    tracing::info!(url = %config.url, name = %config.name, "connected to VMA");
    let start = Instant::now();
    let mut welcomed = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = socket.close(None);
            return Ok(());
        }
        let message = match socket.read() {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(_)) => {
                return Err(ClientError::Refused("connection closed".into()));
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(e) => return Err(ClientError::Lost(Box::new(e))),
        };
        let Ok(value) = serde_json::from_str::<Value>(&message) else {
            continue;
        };
        match value.get("type").and_then(Value::as_str) {
            Some("welcome") => welcomed = true,
            // Before the welcome: the hello itself was refused.
            Some("error") if !welcomed => {
                let reason = value.get("error").map(Value::to_string).unwrap_or_default();
                return Err(ClientError::Refused(reason));
            }
            _ => {}
        }
        let t_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        for answer in brain.handle(t_ms, &value) {
            send(&mut socket, &answer)?;
        }
    }
}
