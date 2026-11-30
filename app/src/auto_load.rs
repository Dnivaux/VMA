//! `--auto-load` (Phase 7C, G11): during a soak, the sound director (`vma-auto`, in this
//! process but through the native API only) at work, and an automate following the pictures.
//!
//! Three « cameras » and a wide shot (colours), three « microphones » (sync sources: a beep
//! every second), « Automate » on. Every cycle, the microphones speak in turns by their mutes:
//! one, the next, the third, two at once (a debate: the wide shot), silence. Checked: every
//! turn gets its shot before it ends, no shot is shorter than the minimum, the second
//! automate finds the pictures in the shared file at the pace asked. The share of the spoken
//! time with the right shot is reported for information only: a sync source beeps once a
//! second, so a turn waits up to a second for its first beep (the director's quality is
//! measured by G10, on speech-like voices).

use std::io::Read as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use vma_core::{FrameRate, InputId, Rgb8};
use vma_engine::{Command, CommandSender, InputSpec, InputStatus, Source, StateReader};

/// One cycle of turns: (from, to, microphones heard), seconds.
const TURNS: [(u64, u64, &[usize]); 5] = [
    (0, 8, &[0]),
    (8, 16, &[1]),
    (16, 22, &[2]),
    (22, 29, &[0, 1]),
    (29, 32, &[]),
];
const CYCLE_S: u64 = 32;
/// Pictures a second asked by the second automate.
const PICTURES_FPS: u32 = 10;
/// A shot this much shorter than the director's minimum (3 s) is too short (the state is
/// looked at every 20 ms).
const SHOT_TOLERANCE: Duration = Duration::from_millis(100);
const STEP: Duration = Duration::from_millis(20);

#[derive(Debug, Default)]
pub struct AutoLoadReport {
    pub cycles: u64,
    pub spoken: Duration,
    pub right: Duration,
    /// Turns with a voice that ended, and those whose shot came on air before their end.
    pub turns: u64,
    pub turns_reached: u64,
    pub missed_turns: Vec<String>,
    /// Program changes while the load ran, and those shorter than the minimum.
    pub cuts: u64,
    pub short_shots: Vec<String>,
    /// Readings published in the shared file, over how long, and the checks of their cells.
    pub readings: u64,
    pub readings_over: Duration,
    pub cells_checked: u64,
    pub cells_wrong: Vec<String>,
    pub refused: Vec<String>,
    pub refused_count: u64,
    pub failure: Option<String>,
    pub elapsed: Duration,
}

impl AutoLoadReport {
    fn share(&self) -> f64 {
        if self.spoken.is_zero() {
            0.0
        } else {
            self.right.as_secs_f64() / self.spoken.as_secs_f64()
        }
    }

    fn pictures_rate(&self) -> f64 {
        if self.readings_over.is_zero() {
            0.0
        } else {
            self.readings as f64 / self.readings_over.as_secs_f64()
        }
    }

    pub fn passed(&self) -> bool {
        self.failure.is_none()
            && self.cycles > 0
            && self.turns > 0
            && self.turns_reached == self.turns
            && self.short_shots.is_empty()
            && self.pictures_rate() >= f64::from(PICTURES_FPS) * 0.9
            && self.cells_checked > 0
            && self.cells_wrong.is_empty()
            && self.refused_count == 0
    }
}

pub struct AutoLoad {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<AutoLoadReport>,
}

impl AutoLoad {
    pub fn start(
        commands: CommandSender,
        state: StateReader,
        rate: FrameRate,
        native: Option<SocketAddr>,
    ) -> anyhow::Result<Self> {
        let native = native.context("--auto-load needs the native API (not with --no-api)")?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("vma-auto-load".into())
            .spawn(move || {
                let started = Instant::now();
                let mut report = AutoLoadReport::default();
                let mut load = Load {
                    commands: &commands,
                    state: &state,
                    report: &mut report,
                };
                if let Err(e) = load.run(rate, native, &thread_stop) {
                    load.report.failure = Some(format!("{e:#}"));
                }
                report.elapsed = started.elapsed();
                report
            })
            .context("automates' load thread")?;
        Ok(Self { stop, thread })
    }

    pub fn finish(self) -> AutoLoadReport {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap_or_else(|_| AutoLoadReport {
            failure: Some("the automates' load thread panicked".into()),
            ..AutoLoadReport::default()
        })
    }
}

struct Load<'a> {
    commands: &'a CommandSender,
    state: &'a StateReader,
    report: &'a mut AutoLoadReport,
}

/// The cameras' and microphones' names, as the director's settings name them.
fn camera(n: usize) -> String {
    format!("Caméra {}", n + 1)
}

fn microphone(n: usize) -> String {
    format!("Micro {}", n + 1)
}

const WIDE: &str = "Caméra large";

impl Load<'_> {
    /// Sends `command` (source `Script`, not the operator: no hold) and waits for its
    /// outcome; a refusal is counted.
    fn apply(&mut self, command: Command) -> bool {
        let what = format!("{command:?}");
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let sent = self
            .commands
            .send_then(Source::Script, command, move |_, outcome| {
                let _ = tx.send(match outcome {
                    vma_engine::Outcome::Ok => None,
                    vma_engine::Outcome::Rejected(reason) => Some(reason.clone()),
                });
            });
        let refusal = match sent {
            Err(e) => Some(e.to_string()),
            Ok(_) => match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(refusal) => refusal,
                Err(_) => Some("no answer in 2 s".into()),
            },
        };
        match refusal {
            None => true,
            Some(reason) => {
                self.report.refused_count += 1;
                if self.report.refused.len() < 10 {
                    self.report.refused.push(format!("{what} : {reason}"));
                }
                false
            }
        }
    }

    fn input(&self, name: &str) -> Option<InputId> {
        self.state
            .load()
            .inputs
            .iter()
            .find(|i| i.name == name)
            .map(|i| i.id)
    }

    fn add(&mut self, spec: InputSpec, name: &str) -> anyhow::Result<InputId> {
        self.apply(Command::AddInput {
            spec,
            name: Some(name.into()),
        });
        self.input(name)
            .with_context(|| format!("{name} not added"))
    }

    fn run(
        &mut self,
        rate: FrameRate,
        native: SocketAddr,
        stop: &AtomicBool,
    ) -> anyhow::Result<()> {
        let colors = [
            Rgb8::new(180, 40, 40),
            Rgb8::new(40, 160, 60),
            Rgb8::new(50, 70, 190),
        ];
        let mut cameras = Vec::new();
        for (n, color) in colors.into_iter().enumerate() {
            cameras.push(self.add(InputSpec::Color { color }, &camera(n))?);
        }
        let wide = self.add(
            InputSpec::Color {
                color: Rgb8::new(120, 120, 120),
            },
            WIDE,
        )?;
        let mut microphones = Vec::new();
        for n in 0..3 {
            let spec = InputSpec::SyncSource {
                rate,
                sample_rate: 48_000,
                drift_ppm: 0,
                audio_lead_ms: 0,
                resolution: None,
            };
            microphones.push(self.add(spec, &microphone(n))?);
        }
        // The microphones' sound must flow before the turns start.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !microphones.iter().all(|m| {
            self.state
                .load()
                .input(*m)
                .is_some_and(|i| matches!(i.status, InputStatus::Live { .. }))
        }) {
            anyhow::ensure!(Instant::now() < deadline, "microphones not live after 20 s");
            anyhow::ensure!(!stop.load(Ordering::Acquire), "stopped while starting");
            std::thread::sleep(Duration::from_millis(100));
        }
        for m in &microphones {
            self.apply(Command::SetInputMute {
                input: *m,
                mute: true,
            });
        }
        self.apply(Command::CutDirect { input: wide });
        self.apply(Command::SetAutomation { enabled: true });

        let director_stop = Arc::new(AtomicBool::new(false));
        let config = vma_auto::config::Config {
            url: format!("ws://{native}/automate"),
            voices: (0..3)
                .map(|n| vma_auto::config::VoiceConfig {
                    microphone: microphone(n),
                    camera: camera(n),
                })
                .collect(),
            wide: Some(WIDE.into()),
            ..vma_auto::config::Config::example()
        };
        let min_shot = Duration::from_millis(config.settings.min_shot_ms);
        let director = {
            let stop = Arc::clone(&director_stop);
            std::thread::Builder::new()
                .name("vma-auto-director".into())
                .spawn(move || vma_auto::client::run(&config, &stop))
                .context("director thread")?
        };
        let observer = Observer::start(native, Arc::clone(&director_stop))?;

        let result = self.turns(&microphones, &cameras, wide, min_shot, &observer, stop);
        director_stop.store(true, Ordering::Release);
        let _ = director.join();
        let (readings, over, checked, wrong) = observer.finish();
        self.report.readings = readings;
        self.report.readings_over = over;
        self.report.cells_checked = checked;
        self.report.cells_wrong = wrong;
        self.apply(Command::SetAutomation { enabled: false });
        result
    }

    /// The turns, until `stop`; the shots measured.
    fn turns(
        &mut self,
        microphones: &[InputId],
        cameras: &[InputId],
        wide: InputId,
        min_shot: Duration,
        observer: &Observer,
        stop: &AtomicBool,
    ) -> anyhow::Result<()> {
        let start = Instant::now();
        let mut heard: &[usize] = &[];
        let mut turn_started = Duration::ZERO;
        let mut reached = false;
        let mut program = self.state.load().program;
        let mut shot_since = Instant::now();
        let mut first_cut = true;
        while !stop.load(Ordering::Acquire) {
            let t = start.elapsed();
            let in_cycle = t.as_secs() % CYCLE_S;
            self.report.cycles = t.as_secs() / CYCLE_S;
            let now = TURNS
                .iter()
                .find(|(from, to, _)| (*from..*to).contains(&in_cycle))
                .map_or(&[][..], |(_, _, on)| *on);
            if now != heard {
                if !heard.is_empty() {
                    self.report.turns += 1;
                    if reached {
                        self.report.turns_reached += 1;
                    } else if self.report.missed_turns.len() < 10 {
                        self.report.missed_turns.push(format!(
                            "micros {heard:?} de {:.0} s à {:.0} s : plan jamais à l'antenne",
                            turn_started.as_secs_f64(),
                            t.as_secs_f64()
                        ));
                    }
                }
                turn_started = t;
                reached = false;
                for (n, m) in microphones.iter().enumerate() {
                    self.apply(Command::SetInputMute {
                        input: *m,
                        mute: !now.contains(&n),
                    });
                }
                heard = now;
            }
            let expected = match heard {
                [] => None,
                [n] => cameras.get(*n).copied(),
                _ => Some(wide),
            };
            let on_air = self.state.load().program;
            if on_air != program {
                let lasted = shot_since.elapsed();
                // The first cut ends the shot the load started on.
                if !first_cut && lasted + SHOT_TOLERANCE < min_shot {
                    self.report.short_shots.push(format!(
                        "{:.1} s at {:.1} s",
                        lasted.as_secs_f64(),
                        t.as_secs_f64()
                    ));
                }
                first_cut = false;
                self.report.cuts += 1;
                program = on_air;
                shot_since = Instant::now();
            }
            if expected.is_some() {
                self.report.spoken += STEP;
                if on_air == expected {
                    self.report.right += STEP;
                    reached = true;
                }
            }
            observer.check(self.state);
            std::thread::sleep(STEP);
        }
        Ok(())
    }
}

/// The second automate: subscribes to the pictures and follows the shared file.
struct Observer {
    readings: Arc<AtomicU64>,
    started: Arc<std::sync::Mutex<Option<Instant>>>,
    path: Arc<std::sync::Mutex<Option<PathBuf>>>,
    checks: std::sync::Mutex<(u64, Vec<String>, Instant)>,
    thread: JoinHandle<()>,
}

impl Observer {
    fn start(native: SocketAddr, stop: Arc<AtomicBool>) -> anyhow::Result<Self> {
        let readings = Arc::new(AtomicU64::new(0));
        let started = Arc::new(std::sync::Mutex::new(None));
        let path = Arc::new(std::sync::Mutex::new(None));
        let thread = {
            let (readings, started, path) = (
                Arc::clone(&readings),
                Arc::clone(&started),
                Arc::clone(&path),
            );
            std::thread::Builder::new()
                .name("vma-auto-observer".into())
                .spawn(move || observe(native, &stop, &readings, &started, &path))
                .context("observer thread")?
        };
        Ok(Self {
            readings,
            started,
            path,
            checks: std::sync::Mutex::new((0, Vec::new(), Instant::now())),
            thread,
        })
    }

    /// Every 5 s: the latest reading has the Program and every input with pictures.
    fn check(&self, state: &StateReader) {
        let mut checks = self
            .checks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if checks.2.elapsed() < Duration::from_secs(5) {
            return;
        }
        checks.2 = Instant::now();
        let Some(path) = self
            .path
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        else {
            return;
        };
        let Ok(Some((_, cells))) = vma_api::pictures::read_latest(&path) else {
            return;
        };
        checks.0 += 1;
        let inputs = state.load().inputs.len();
        let program_first = cells.first().is_some_and(|c| c.input == u32::MAX);
        if (!program_first || cells.len() != inputs + 1) && checks.1.len() < 10 {
            checks.1.push(format!(
                "{} cellules pour {inputs} inputs, Program en tête : {program_first}",
                cells.len()
            ));
        }
    }

    fn finish(self) -> (u64, Duration, u64, Vec<String>) {
        let _ = self.thread.join();
        let over = self
            .started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map_or(Duration::ZERO, |s| s.elapsed());
        let (checked, wrong, _) = self
            .checks
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (self.readings.load(Ordering::Relaxed), over, checked, wrong)
    }
}

/// The `published` counter of the shared file.
fn published(path: &Path) -> Option<u64> {
    let mut header = [0u8; 40];
    std::fs::File::open(path)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    header.get(32..40)?.try_into().ok().map(u64::from_le_bytes)
}

fn observe(
    native: SocketAddr,
    stop: &AtomicBool,
    readings: &AtomicU64,
    started: &std::sync::Mutex<Option<Instant>>,
    shared_path: &std::sync::Mutex<Option<PathBuf>>,
) {
    use tungstenite::Message;
    let Ok((mut socket, _)) = tungstenite::connect(format!("ws://{native}/automate")) else {
        tracing::warn!("observer: VMA not reached");
        return;
    };
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    }
    let say = |socket: &mut tungstenite::WebSocket<_>, text: String| {
        socket.send(Message::Text(text.into()))
    };
    if say(
        &mut socket,
        r#"{"type":"hello","name":"Observateur d'images"}"#.into(),
    )
    .is_err()
    {
        return;
    }
    let subscribe = format!(r#"{{"type":"subscribe","pictures":{{"fps":{PICTURES_FPS}}}}}"#);
    let mut path: Option<PathBuf> = None;
    let mut first: Option<u64> = None;
    let mut subscribed = false;
    while !stop.load(Ordering::Acquire) {
        // VMA's messages must be read, or it drops a client that does not keep up.
        match socket.read() {
            Ok(Message::Text(text)) => {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                match value.get("type").and_then(|t| t.as_str()) {
                    Some("welcome") if !subscribed => {
                        subscribed = say(&mut socket, subscribe.clone()).is_ok();
                    }
                    Some("subscribed") => {
                        path = value
                            .pointer("/pictures/path")
                            .and_then(|p| p.as_str())
                            .map(PathBuf::from);
                        *shared_path
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = path.clone();
                    }
                    Some("error") => tracing::warn!(%value, "observer refused"),
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                tracing::warn!(error = %e, "observer disconnected");
                return;
            }
        }
        if let Some(count) = path.as_deref().and_then(published) {
            match first {
                None if count > 0 => {
                    first = Some(count);
                    *started
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
                }
                Some(base) => readings.store(count - base, Ordering::Relaxed),
                None => {}
            }
        }
    }
    let _ = socket.close(None);
}

pub fn write_report(s: &mut String, r: &AutoLoadReport) {
    use std::fmt::Write as _;
    // `write!` into a String cannot fail.
    let _ = writeln!(
        s,
        "## Automates (7C, G11)\nLe réalisateur au son (`vma-auto`, par l'API native) avec trois caméras, une vue large et trois micros (sources de synchro, un bip par seconde) ; cycles de {CYCLE_S} s : micro 1, 2, 3, puis 1 et 2 ensemble (vue large attendue), silence. Un second automate suit les images ({PICTURES_FPS} / s) dans le fichier partagé.\n"
    );
    if let Some(failure) = &r.failure {
        let _ = writeln!(s, "**Arrêté : {failure}**\n");
    }
    let _ = writeln!(s, "| Mesure | Valeur |\n|---|---|");
    let _ = writeln!(s, "| Cycles | {} |", r.cycles);
    let _ = writeln!(
        s,
        "| **Tours qui ont eu leur plan** avant leur fin | **{} sur {}** |",
        r.turns_reached, r.turns
    );
    let _ = writeln!(
        s,
        "| Bon plan à l'antenne (temps parlé ; pour information : un bip par seconde) | {:.1} % ({:.0} s sur {:.0} s) |",
        r.share() * 100.0,
        r.right.as_secs_f64(),
        r.spoken.as_secs_f64()
    );
    let _ = writeln!(s, "| Changements de plan | {} |", r.cuts);
    let _ = writeln!(
        s,
        "| **Plans plus courts que le minimum** | **{}** |",
        r.short_shots.len()
    );
    let _ = writeln!(
        s,
        "| **Images publiées** | **{} en {:.0} s ({:.2} / s ; ≥ {:.0} attendues)** |",
        r.readings,
        r.readings_over.as_secs_f64(),
        r.pictures_rate(),
        f64::from(PICTURES_FPS) * 0.9
    );
    let _ = writeln!(
        s,
        "| Lectures vérifiées (Program + chaque input) | {} ({} fausses) |",
        r.cells_checked,
        r.cells_wrong.len()
    );
    let _ = writeln!(s, "| Commandes refusées | {} |", r.refused_count);
    let _ = writeln!(s, "| Durée | {:.0} s |", r.elapsed.as_secs_f64());
    for line in r
        .missed_turns
        .iter()
        .chain(&r.short_shots)
        .chain(&r.cells_wrong)
        .chain(&r.refused)
        .take(20)
    {
        let _ = writeln!(s, "\n- {line}");
    }
    let _ = writeln!(s, "\nRésultat : {}\n", if r.passed() { "✅" } else { "❌" });
}
