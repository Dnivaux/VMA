//! `--titles-load` (Phase 8A, H15): during a soak, four titles in the overlays: the lower
//! third bound to a CSV file that advances by itself every 3 s, the clock counting down, the
//! ticker scrolling, the title changed every second. Every 6 s one overlay is taken out (its
//! exit plays, then the channel goes off) and put back 2 s later (its entry plays). Then what
//! came of it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use vma_core::{InputId, OverlayChannel};
use vma_engine::{
    ClockAction, Command, CommandSender, DataLocation, InputSpec, Source, StateReader, TitleMotion,
    TitleSource, TitleTemplate,
};

/// One overlay out and back every this long.
const CYCLE: Duration = Duration::from_secs(6);
/// Its channel must be off this long after it was taken out (exit of 250 ms and a margin).
const OFF_WITHIN: Duration = Duration::from_secs(1);
/// Put back this long after it was taken out.
const BACK_AT: Duration = Duration::from_secs(2);
/// The lower third's next row every this long.
const ROW_EVERY: u32 = 3;
/// The title's text changes every this long.
const TEXT_EVERY: Duration = Duration::from_secs(1);

const TEMPLATES: [(&str, &str); 4] = [
    ("bandeau", "Bandeau (source)"),
    ("chrono", "Chrono"),
    ("defilant", "Défilant"),
    ("titre", "Titre"),
];

#[derive(Debug, Default)]
pub struct TitlesLoadReport {
    pub cycles: u64,
    /// Overlays taken out, and those whose channel was off within 1 s (exit played).
    pub exits: u64,
    pub exits_done: u64,
    /// Overlays put back with their entry.
    pub entries: u64,
    /// Texts sent to the title.
    pub texts: u64,
    /// Rows the lower third went to by itself, and how many were expected.
    pub rows_seen: u64,
    pub rows_expected: u64,
    /// Times the data source was reported unreadable.
    pub data_errors: u64,
    pub refused: Vec<String>,
    pub refused_count: u64,
    pub failure: Option<String>,
    pub elapsed: Duration,
}

impl TitlesLoadReport {
    pub fn passed(&self) -> bool {
        self.failure.is_none()
            && self.cycles > 0
            && self.exits_done == self.exits
            && self.refused_count == 0
            && self.data_errors == 0
            // The first row is shown at once; one advance may straddle the end.
            && self.rows_seen + 1 >= self.rows_expected
    }
}

pub struct TitlesLoad {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<TitlesLoadReport>,
}

impl TitlesLoad {
    pub fn start(commands: CommandSender, state: StateReader) -> anyhow::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("vma-titles-load".into())
            .spawn(move || {
                let mut report = TitlesLoadReport::default();
                let started = Instant::now();
                let mut load = Load {
                    commands: &commands,
                    state: &state,
                    report: &mut report,
                };
                if let Err(e) = load.run(&thread_stop) {
                    load.report.failure = Some(format!("{e:#}"));
                }
                report.elapsed = started.elapsed();
                report
            })
            .context("titles load thread")?;
        Ok(Self { stop, thread })
    }

    pub fn finish(self) -> TitlesLoadReport {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap_or_else(|_| TitlesLoadReport {
            failure: Some("the titles load thread panicked".into()),
            ..TitlesLoadReport::default()
        })
    }
}

struct Load<'a> {
    commands: &'a CommandSender,
    state: &'a StateReader,
    report: &'a mut TitlesLoadReport,
}

impl Load<'_> {
    /// Sends `command` and waits for its outcome; a refusal is counted.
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
                    let short: String = what.chars().take(120).collect();
                    self.report.refused.push(format!("{short} : {reason}"));
                }
                false
            }
        }
    }

    /// Waits up to `timeout` for `test` to hold on the state.
    fn wait(&self, timeout: Duration, test: impl Fn(&vma_engine::State) -> bool) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if test(&self.state.load()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        test(&self.state.load())
    }

    fn run(&mut self, stop: &AtomicBool) -> anyhow::Result<()> {
        // The data file: six players, a row every 3 s.
        let folder = std::env::temp_dir().join(format!("vma-titles-load-{}", std::process::id()));
        std::fs::create_dir_all(&folder).context("data folder")?;
        let file = folder.join("joueurs.csv");
        std::fs::write(
            &file,
            "Nom;Poste\nZoë Martin;Gardienne\nKévin Moreau;Ailier gauche\nLina Roux;Pivot\n\
             Élodie Faure;Arrière droite\nThéo Garnier;Demi-centre\nInès Lambert;Ailière droite\n",
        )
        .context("data file")?;
        // The four titles.
        let mut titles = Vec::new();
        for (template, name) in TEMPLATES {
            self.apply(Command::AddInput {
                spec: InputSpec::Title {
                    template: TitleTemplate::Builtin(template.into()),
                },
                name: Some(name.into()),
            });
            if !self.wait(Duration::from_secs(5), |s| {
                s.inputs.iter().any(|i| i.name == name && i.title.is_some())
            }) {
                bail!("title « {name} » not added");
            }
            let state = self.state.load();
            let Some(input) = state.inputs.iter().rev().find(|i| i.name == name) else {
                bail!("title « {name} » not found");
            };
            titles.push(input.id);
        }
        let laid_out = self.wait(Duration::from_secs(10), |s| {
            titles.iter().all(|id| {
                s.input(*id)
                    .and_then(|i| i.title.as_ref())
                    .is_some_and(|t| !t.template.fields.is_empty())
            })
        });
        if !laid_out {
            bail!("titles not laid out within 10 s");
        }
        let [bandeau, chrono, defilant, titre] = <[InputId; 4]>::try_from(titles.as_slice())
            .map_err(|_| anyhow::anyhow!("four titles expected"))?;
        let mut source = TitleSource::new(DataLocation::File(file));
        source.bindings.insert("Nom".into(), "Nom".into());
        source.bindings.insert("Fonction".into(), "Poste".into());
        source.auto_secs = ROW_EVERY;
        self.apply(Command::SetTitleSource {
            input: bandeau,
            source: Some(source),
        });
        for action in [ClockAction::Set { ms: 20 * 60 * 1000 }, ClockAction::Start] {
            self.apply(Command::TitleClock {
                input: chrono,
                clock: 0,
                action,
                at_ns: None,
            });
        }
        self.apply(Command::SetTitleFields {
            input: defilant,
            fields: vec![(
                "Texte".into(),
                "Soak des titres en cours\nQuatre titres en overlay\nUn bandeau lié à un fichier CSV\n\
                 Un chrono qui tourne"
                    .into(),
            )],
        });
        for (channel, input) in OverlayChannel::ALL.into_iter().zip(&titles) {
            self.apply(Command::OverlayIn {
                channel,
                input: *input,
            });
        }
        let started = Instant::now();
        let mut next_text = started;
        let mut next_cycle = started + CYCLE;
        let mut back: Option<(Instant, OverlayChannel, InputId, Instant)> = None;
        let mut last_row = None;
        let mut rows = std::collections::HashSet::new();
        let mut last_error = false;
        while !stop.load(Ordering::Acquire) {
            let now = Instant::now();
            if now >= next_text {
                self.report.texts += 1;
                let n = self.report.texts;
                self.apply(Command::SetTitleFields {
                    input: titre,
                    fields: vec![
                        ("Titre".into(), format!("Seconde {n}")),
                        ("SousTitre".into(), format!("Mise à jour n° {n} · été 2026")),
                    ],
                });
                next_text += TEXT_EVERY;
            }
            if back.is_none() && now >= next_cycle {
                let k = usize::try_from(self.report.cycles % 4).unwrap_or(0);
                let (Some(channel), Some(&input)) =
                    (OverlayChannel::ALL.get(k).copied(), titles.get(k))
                else {
                    bail!("no overlay {k}");
                };
                self.report.cycles += 1;
                self.report.exits += 1;
                self.apply(Command::OverlayOut { channel });
                back = Some((now + OFF_WITHIN, channel, input, now + BACK_AT));
                next_cycle += CYCLE;
            }
            if let Some((check_at, channel, input, back_at)) = back {
                if now >= check_at && check_at != back_at {
                    if !self.state.load().overlay(channel).shows(input) {
                        self.report.exits_done += 1;
                    }
                    back = Some((back_at, channel, input, back_at));
                } else if now >= back_at && check_at == back_at {
                    self.apply(Command::OverlayIn { channel, input });
                    let entered = self.wait(Duration::from_secs(1), |s| {
                        s.input(input)
                            .and_then(|i| i.title.as_ref())
                            .and_then(|t| t.animation)
                            .is_some_and(|a| a.motion == TitleMotion::In)
                    });
                    if entered {
                        self.report.entries += 1;
                    }
                    back = None;
                }
            }
            // The lower third's rows and source.
            let state = self.state.load();
            if let Some(title) = state.input(bandeau).and_then(|i| i.title.as_ref()) {
                let row = title.source.as_ref().map(|s| s.row);
                if row != last_row {
                    if let Some(r) = row {
                        rows.insert(r);
                        self.report.rows_seen += 1;
                    }
                    last_row = row;
                }
                let error = title.data.as_ref().is_some_and(|d| d.error.is_some());
                if error && !last_error {
                    self.report.data_errors += 1;
                }
                last_error = error;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.report.rows_expected = started.elapsed().as_secs() / u64::from(ROW_EVERY) + 1;
        let _ = std::fs::remove_dir_all(&folder);
        Ok(())
    }
}

pub fn write_report(s: &mut String, r: &TitlesLoadReport) {
    use std::fmt::Write as _;
    // `write!` into a String cannot fail.
    let _ = writeln!(
        s,
        "## Titres (8A, H15)\nQuatre titres en overlay 1 à 4 : le bandeau lié à un fichier CSV (avance toute seule toutes les {ROW_EVERY} s), le chrono qui tourne, le défilant, le titre changé toutes les {} s. Toutes les {} s, un overlay sorti (son animation de sortie, puis le canal éteint en moins de {} s) puis rentré {} s après (son entrée).\n",
        TEXT_EVERY.as_secs(),
        CYCLE.as_secs(),
        OFF_WITHIN.as_secs(),
        BACK_AT.as_secs()
    );
    if let Some(failure) = &r.failure {
        let _ = writeln!(s, "**Arrêté : {failure}**\n");
    }
    let _ = writeln!(s, "| Mesure | Valeur |\n|---|---|");
    let _ = writeln!(s, "| Cycles | {} |", r.cycles);
    let _ = writeln!(
        s,
        "| **Sorties jouées, canal éteint à temps** | **{} sur {}** |",
        r.exits_done, r.exits
    );
    let _ = writeln!(s, "| Entrées rejouées | {} |", r.entries);
    let _ = writeln!(s, "| Textes envoyés au titre | {} |", r.texts);
    let _ = writeln!(
        s,
        "| **Lignes du bandeau** (avance toute seule) | **{} (attendu ≈ {})** |",
        r.rows_seen, r.rows_expected
    );
    let _ = writeln!(s, "| Source illisible | {} |", r.data_errors);
    let _ = writeln!(s, "| Commandes refusées | {} |", r.refused_count);
    for refused in &r.refused {
        let _ = writeln!(s, "| ↳ | {refused} |");
    }
    let _ = writeln!(
        s,
        "| Durée | {:.0} s |\n| **Résultat** | **{}** |\n",
        r.elapsed.as_secs_f64(),
        if r.passed() { "réussi" } else { "ÉCHEC" }
    );
}
