//! A page of the web controller on its WebSocket (Phase 8C, ADR 0022 § 3–4).
//!
//! Out (JSON): `{"state": {part: …}}` with every part at first, then only the parts that
//! changed (`inputs`, `mix`, `outputs`, `shortcuts`, `match`, `titles`, `tally`), at most 20
//! times a second. Out (binary): a thumbnail, `[kind][number u32 LE][JPEG]` (kind 0: the
//! Program, 2: input `number`), at most 5 a second while the page asks for them.
//! In: `{"id": n, "call": {"Function": …}}`, a compat call run with the source `Web`, answered
//! `{"id": n, "ok": true}` or `{"id": n, "error": "…"}`; `{"images": ["program", "inputs"]}`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket};
use serde_json::{Value, json};
use tokio::sync::watch;
use vma_engine::{ClockState, InputSpec, OutputStatus, Source, State, TeamSide, TitleFieldKind};

use crate::compat::Call;
use crate::web::WebShared;

/// Most state messages a second, and pictures.
const STATE_EVERY: Duration = Duration::from_millis(50);
/// Below the 200 ms of 5 readings a second: a reading a little early is not skipped.
const PICTURE_EVERY: Duration = Duration::from_millis(150);
/// Pictures a second asked of the engine while a page wants them.
pub const WEB_FPS: u32 = 5;

/// One set of thumbnails, coded once for every page.
#[derive(Debug, Default)]
pub struct Pictures {
    /// The Program, if read.
    pub program: Option<Vec<u8>>,
    /// Input number (from 1) → JPEG.
    pub inputs: BTreeMap<u32, Vec<u8>>,
}

/// What is told when pictures become wanted, or no longer.
type Demand = Box<dyn Fn(bool) + Send + Sync>;

/// The thumbnails the pages want: how many pages, and the latest set.
pub struct Images {
    wanting: AtomicU32,
    latest: watch::Sender<Arc<Pictures>>,
    /// Told when the number of pages wanting pictures goes from 0 to 1, or back.
    demand: Mutex<Option<Demand>>,
}

impl std::fmt::Debug for Images {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Images")
            .field("wanting", &self.wanting)
            .finish_non_exhaustive()
    }
}

impl Default for Images {
    fn default() -> Self {
        Self {
            wanting: AtomicU32::new(0),
            latest: watch::channel(Arc::new(Pictures::default())).0,
            demand: Mutex::new(None),
        }
    }
}

impl Images {
    /// `demand(true)` when a first page wants pictures, `demand(false)` when none does.
    pub fn on_demand(&self, demand: impl Fn(bool) + Send + Sync + 'static) {
        *self.demand.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(demand));
    }

    fn want(&self, on: bool) {
        let before = if on {
            self.wanting.fetch_add(1, Ordering::AcqRel)
        } else {
            self.wanting.fetch_sub(1, Ordering::AcqRel)
        };
        let edge = if on { before == 0 } else { before == 1 };
        if edge && let Some(demand) = &*self.demand.lock().unwrap_or_else(PoisonError::into_inner) {
            demand(on);
        }
    }

    /// Pages wanting pictures now.
    pub fn wanting(&self) -> u32 {
        self.wanting.load(Ordering::Acquire)
    }

    /// A new set of thumbnails.
    pub fn publish(&self, pictures: Pictures) {
        self.latest.send_replace(Arc::new(pictures));
    }

    fn subscribe(&self) -> watch::Receiver<Arc<Pictures>> {
        self.latest.subscribe()
    }
}

/// A page wanting pictures, counted until it goes.
struct Wanting<'a> {
    images: &'a Images,
    on: bool,
}

impl Wanting<'_> {
    fn set(&mut self, on: bool) {
        if on != self.on {
            self.images.want(on);
            self.on = on;
        }
    }
}

impl Drop for Wanting<'_> {
    fn drop(&mut self) {
        self.set(false);
    }
}

pub(crate) async fn session(mut socket: WebSocket, web: WebShared) {
    let mut versions = web.shared.versions.clone();
    let mut pictures = web.images.subscribe();
    let mut wanting = Wanting {
        images: &web.images,
        on: false,
    };
    let mut wanted = (false, false);
    let mut sent: BTreeMap<&'static str, Value> = BTreeMap::new();
    let mut last_state = Instant::now() - STATE_EVERY;
    let mut last_picture = Instant::now() - PICTURE_EVERY;
    let mut pending = true;
    let mut tick = tokio::time::interval(STATE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if pending && last_state.elapsed() >= STATE_EVERY {
            pending = false;
            last_state = Instant::now();
            let state = web.shared.state.load();
            let now = web.shared.stream_ns();
            let parts = parts(&state, now);
            let mut changed = serde_json::Map::new();
            for (name, value) in parts {
                if sent.get(name) != Some(&value) {
                    sent.insert(name, value.clone());
                    changed.insert(name.to_owned(), value);
                }
            }
            if !changed.is_empty() {
                let text = json!({ "state": changed }).to_string();
                if socket.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
        }
        tokio::select! {
            changed = versions.changed() => {
                if changed.is_err() {
                    return;
                }
                pending = true;
            }
            _ = tick.tick() => {
                // The match's clocks are sent again while they run (the page interpolates).
                let state = web.shared.state.load();
                let game = &state.sport.game;
                if game.clock.running() || game.timeout.is_some() {
                    pending = pending || last_state.elapsed() >= Duration::from_secs(1);
                }
            }
            got = pictures.changed(), if wanting.on => {
                if got.is_err() {
                    return;
                }
                if last_picture.elapsed() < PICTURE_EVERY {
                    continue;
                }
                last_picture = Instant::now();
                let set = Arc::clone(&pictures.borrow_and_update());
                for message in picture_messages(&set, wanted) {
                    if socket.send(Message::Binary(message.into())).await.is_err() {
                        return;
                    }
                }
            }
            message = socket.recv() => {
                let Some(Ok(message)) = message else {
                    return;
                };
                let Message::Text(text) = message else {
                    continue;
                };
                let Ok(request) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(images) = request.get("images").and_then(Value::as_array) {
                    let has = |name: &str| images.iter().any(|v| v.as_str() == Some(name));
                    wanted = (has("program"), has("inputs"));
                    wanting.set(wanted.0 || wanted.1);
                }
                if let Some(call) = request.get("call").and_then(Value::as_object) {
                    let id = request.get("id").cloned().unwrap_or(Value::Null);
                    let reply = match run_call(&web, call).await {
                        Ok(()) => json!({ "id": id, "ok": true }),
                        Err(e) => json!({ "id": id, "error": e }),
                    };
                    if socket.send(Message::Text(reply.to_string().into())).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// Runs a compat call from the page (source `Web`).
async fn run_call(web: &WebShared, call: &serde_json::Map<String, Value>) -> Result<(), String> {
    let mut function = String::new();
    let mut params = Vec::new();
    for (k, v) in call {
        let text = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        if k.eq_ignore_ascii_case("Function") {
            function = text;
        } else {
            params.push((k.clone(), text));
        }
    }
    if function.is_empty() {
        return Err("Function manquante".into());
    }
    let call = Call::with_params(function, params);
    let commands = {
        let state = web.shared.state.load();
        crate::compat::resolve(&call, &state).map_err(|e| e.to_string())?
    };
    for command in commands {
        crate::run_as(&web.shared, Source::Web, command)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn picture_messages(set: &Pictures, (program, inputs): (bool, bool)) -> Vec<Vec<u8>> {
    let message = |kind: u8, number: u32, jpeg: &[u8]| {
        let mut m = Vec::with_capacity(5 + jpeg.len());
        m.push(kind);
        m.extend_from_slice(&number.to_le_bytes());
        m.extend_from_slice(jpeg);
        m
    };
    let mut out = Vec::new();
    if program && let Some(jpeg) = &set.program {
        out.push(message(0, 0, jpeg));
    }
    if inputs {
        for (number, jpeg) in &set.inputs {
            out.push(message(2, *number, jpeg));
        }
    }
    out
}

/// A clock as the page interpolates it: its value now, running, its direction, its limit.
fn clock(c: &ClockState, now: u64) -> Value {
    json!({
        "ms": c.value_ms(now),
        "running": c.running(),
        "up": c.up,
        "limit": c.limit_ms,
    })
}

/// The parts of the state a page shows.
pub(crate) fn parts(state: &State, now: u64) -> BTreeMap<&'static str, Value> {
    let number = |id: Option<vma_core::InputId>| {
        id.and_then(|id| state.inputs.iter().position(|i| i.id == id))
            .map(|n| n + 1)
    };
    let mut out = BTreeMap::new();
    out.insert(
        "inputs",
        Value::Array(
            state
                .inputs
                .iter()
                .enumerate()
                .map(|(n, i)| {
                    json!({
                        "n": n + 1,
                        "key": i.key.to_string(),
                        "name": i.name,
                        "title": i.title.is_some(),
                    })
                })
                .collect(),
        ),
    );
    let buttons: Vec<String> = state
        .buttons
        .iter()
        .map(|b| match b.effect {
            vma_engine::Effect::Cut => "Cut".to_owned(),
            vma_engine::Effect::Fade => format!("Fade {} ms", b.duration_ms),
            vma_engine::Effect::Stinger(slot) => format!("Stinger {}", slot.number()),
        })
        .collect();
    out.insert(
        "mix",
        json!({
            "preview": number(state.preview),
            "program": number(state.program),
            "buttons": buttons,
            "ftb": state.ftb.active,
            "overlays": state
                .overlays
                .iter()
                .map(|o| if o.on { number(o.input) } else { None })
                .collect::<Vec<_>>(),
        }),
    );
    let running = |record: bool| {
        state.outputs.iter().any(|o| {
            matches!(o.spec, vma_engine::OutputSpec::Record(_)) == record
                && matches!(
                    o.status,
                    OutputStatus::Running { .. } | OutputStatus::Starting
                )
        })
    };
    out.insert(
        "outputs",
        json!({ "recording": running(true), "streaming": running(false) }),
    );
    out.insert(
        "shortcuts",
        Value::Array(
            state
                .shortcuts
                .iter()
                .filter(|s| s.web)
                .map(|s| {
                    let call = crate::compat::catalogue::shortcut_call(s);
                    let mut params = serde_json::Map::new();
                    params.insert("Function".into(), Value::String(call.function.clone()));
                    for (k, v) in call.params() {
                        params.insert(k.clone(), Value::String(v.clone()));
                    }
                    let input = match s.input {
                        Some(vma_engine::ShortcutInput::Key(key)) => state
                            .inputs
                            .iter()
                            .position(|i| i.key == key)
                            .map(|n| n + 1),
                        Some(vma_engine::ShortcutInput::Number(n)) => usize::try_from(n).ok(),
                        None => None,
                    };
                    let title = if s.title.trim().is_empty() {
                        s.function.clone()
                    } else {
                        s.title.clone()
                    };
                    json!({
                        "title": title,
                        "colour": s.colour,
                        "input": input.filter(|_| s.thumbnail),
                        "call": params,
                    })
                })
                .collect(),
        ),
    );
    let sport = &state.sport;
    let team = |side: TeamSide| {
        let t = sport.team(side);
        let s = sport.game.score(side);
        json!({
            "name": t.name,
            "short": t.short_name(),
            "colour": t.colour,
            "score": s.score,
            "timeouts_left": sport.rules.timeouts.saturating_sub(s.timeouts),
            "players": t.players.iter().map(|p| json!([p.number, p.name()])).collect::<Vec<_>>(),
        })
    };
    let game = &sport.game;
    out.insert(
        "match",
        json!({
            "home": team(TeamSide::Home),
            "away": team(TeamSide::Away),
            "period": sport.rules.period_label(game.period),
            "clock": clock(&game.clock, now),
            "timeout": game.timeout.map(|t| json!({
                "team": sport.team(t.side).short_name(),
                "clock": clock(&t.clock, now),
            })),
            "suspensions": game.suspensions.iter().map(|s| json!({
                "team": sport.team(s.side).short_name(),
                "number": s.number,
                "clock": clock(&s.clock, now),
            })).collect::<Vec<_>>(),
            "suspensions_on": sport.rules.suspension_secs > 0,
            "timeouts_on": sport.rules.timeout_secs > 0,
        }),
    );
    out.insert(
        "titles",
        Value::Array(
            state
                .inputs
                .iter()
                .enumerate()
                .filter_map(|(n, i)| {
                    let title = i.title.as_ref()?;
                    let InputSpec::Title { .. } = &i.spec else {
                        return None;
                    };
                    let fields: Vec<Value> = title
                        .template
                        .fields
                        .iter()
                        .map(|f| {
                            json!({
                                "name": f.name,
                                "kind": match f.kind {
                                    TitleFieldKind::Text => "text",
                                    TitleFieldKind::Number => "number",
                                    TitleFieldKind::Image => "image",
                                    TitleFieldKind::Colour => "colour",
                                },
                                "value": title.value(&f.name).unwrap_or_default(),
                            })
                        })
                        .collect();
                    let players = title.template.names_player();
                    Some(json!({
                        "n": n + 1,
                        "name": i.name,
                        "fields": fields,
                        "presets": title.presets.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                        "preset": title.preset,
                        "subject": title.subject.map(|s| json!({
                            "team": match s.team { TeamSide::Home => "Home", TeamSide::Away => "Away" },
                            "player": s.player,
                        })),
                        "players": players,
                    }))
                })
                .collect(),
        ),
    );
    let lights = crate::tally::tally(state);
    out.insert(
        "tally",
        json!({
            "program": lights.iter().filter(|l| l.program).map(|l| l.number).collect::<Vec<_>>(),
            "preview": lights.iter().filter(|l| l.preview).map(|l| l.number).collect::<Vec<_>>(),
        }),
    );
    out
}
