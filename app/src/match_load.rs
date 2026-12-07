//! `--match-load` (Phase 8B, H15): during a soak, a handball match played fast. Two teams of
//! 16; periods of 4 minutes (the clock stops by itself at their end, the next one starts 5 s
//! later); a goal every 2 s (a scorer from the roster), a suspension every 15 s (ending by
//! itself after 2 minutes of play), a time-out every 70 s (play resumes 8 s later). Four sport
//! titles in the overlays: the score stays in overlay 1; the player, the suspension and the
//! goal come and go in overlays 2–4 (one out and back every 6 s). Then what came of it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use vma_core::{InputId, OverlayChannel};
use vma_engine::{
    ClockAction, Command, CommandSender, InputSpec, MatchAction, MatchRules, Player, Source, Sport,
    StateReader, Team, TeamSide, TitleMotion, TitleSubject, TitleTemplate,
};

const PERIOD_SECS: u32 = 240;
const GOAL_EVERY: Duration = Duration::from_secs(2);
const SUSPENSION_EVERY: Duration = Duration::from_secs(15);
const TIMEOUT_EVERY: Duration = Duration::from_secs(70);
const RESUME_AFTER: Duration = Duration::from_secs(8);
const NEXT_PERIOD_AFTER: Duration = Duration::from_secs(5);
/// One overlay out and back every this long; back this long after.
const CYCLE: Duration = Duration::from_secs(6);
const BACK_AT: Duration = Duration::from_secs(2);
/// Suspensions of a team under way, at most, before another is given.
const SUSPENDED_AT_MOST: usize = 3;

const TITLES: [(&str, &str); 4] = [
    ("score", "Score (match)"),
    ("joueur", "Joueur (match)"),
    ("exclusion", "Exclusion (match)"),
    ("but", "But (match)"),
];

#[derive(Debug, Default)]
pub struct MatchLoadReport {
    /// Goals given, and the sum of the two scores at the end.
    pub goals: u64,
    pub score_total: u64,
    /// Suspensions given, ended by themselves (seen gone without being ended), and how many
    /// were due to end (2 minutes of play behind them).
    pub suspensions: u64,
    pub suspensions_ended: u64,
    pub suspensions_due: u64,
    pub timeouts: u64,
    /// Periods whose clock stopped by itself at its end.
    pub periods_ended: u64,
    /// Overlays 2–4 out and back.
    pub cycles: u64,
    pub entries: u64,
    pub refused: Vec<String>,
    pub refused_count: u64,
    pub failure: Option<String>,
    pub elapsed: Duration,
}

impl MatchLoadReport {
    pub fn passed(&self) -> bool {
        self.failure.is_none()
            && self.refused_count == 0
            && self.goals > 0
            && self.score_total == self.goals
            && self.suspensions_ended + 1 >= self.suspensions_due
            && self.entries + 1 >= self.cycles
            && (self.elapsed.as_secs() < u64::from(PERIOD_SECS) + 30 || self.periods_ended > 0)
    }
}

pub struct MatchLoad {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<MatchLoadReport>,
}

impl MatchLoad {
    pub fn start(commands: CommandSender, state: StateReader) -> anyhow::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("vma-match-load".into())
            .spawn(move || {
                let mut report = MatchLoadReport::default();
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
            .context("match load thread")?;
        Ok(Self { stop, thread })
    }

    pub fn finish(self) -> MatchLoadReport {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap_or_else(|_| MatchLoadReport {
            failure: Some("the match load thread panicked".into()),
            ..MatchLoadReport::default()
        })
    }
}

struct Load<'a> {
    commands: &'a CommandSender,
    state: &'a StateReader,
    report: &'a mut MatchLoadReport,
}

fn team(side: TeamSide, name: &str, short: &str, colour: &str) -> Team {
    let mut t = Team::of(side);
    t.name = name.into();
    t.short = short.into();
    t.colour = colour.into();
    t.players = (1..=16)
        .map(|n| Player {
            number: n,
            first: format!("Joueuse {n}"),
            last: format!("{short} {n}"),
            ..Player::default()
        })
        .collect();
    t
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

    fn gesture(&mut self, action: MatchAction) -> bool {
        self.apply(Command::Match {
            action,
            at_ns: None,
        })
    }

    fn run(&mut self, stop: &AtomicBool) -> anyhow::Result<()> {
        self.apply(Command::SetTeam {
            side: TeamSide::Home,
            team: team(TeamSide::Home, "Besançon", "BES", "#1E5AA8"),
        });
        self.apply(Command::SetTeam {
            side: TeamSide::Away,
            team: team(TeamSide::Away, "Metz Handball", "MET", "#C8102E"),
        });
        let mut rules = MatchRules::of(Sport::Handball);
        rules.period_secs = PERIOD_SECS;
        rules.timeouts = 20;
        self.apply(Command::SetMatchRules { rules });
        self.gesture(MatchAction::Reset);
        let mut titles = Vec::new();
        for (template, name) in TITLES {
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
        let ids = <[InputId; 4]>::try_from(titles.as_slice())
            .map_err(|_| anyhow::anyhow!("four titles expected"))?;
        for (channel, input) in OverlayChannel::ALL.into_iter().zip(ids) {
            self.apply(Command::OverlayIn { channel, input });
        }
        self.gesture(MatchAction::Clock(ClockAction::Start));
        let started = Instant::now();
        let mut next_goal = started;
        let mut next_suspension = started + Duration::from_secs(3);
        let mut next_timeout = started + TIMEOUT_EVERY;
        let mut resume_at: Option<Instant> = None;
        let mut next_period_at: Option<Instant> = None;
        let mut next_cycle = started + CYCLE;
        let mut back: Option<(Instant, OverlayChannel, InputId)> = None;
        let mut turn = 0u64;
        // The suspensions seen under way (side, number), and those ended here.
        let mut seen: Vec<(TeamSide, u16)> = Vec::new();
        let mut due_at: Vec<Duration> = Vec::new();
        let mut play = Duration::ZERO;
        let mut last_tick = started;
        while !stop.load(Ordering::Acquire) {
            let now = Instant::now();
            let state = self.state.load();
            let game = &state.sport.game;
            if game.clock.running() {
                play += now - last_tick;
            }
            last_tick = now;
            // Suspensions gone by themselves.
            let current: Vec<(TeamSide, u16)> = game
                .suspensions
                .iter()
                .map(|s| (s.side, s.number))
                .collect();
            for s in &seen {
                if !current.contains(s) {
                    self.report.suspensions_ended += 1;
                }
            }
            seen = current;
            let margin = Duration::from_secs(2);
            self.report.suspensions_due =
                due_at.iter().filter(|d| play >= **d + margin).count() as u64;
            // The end of a period: the clock stopped by itself.
            let at_end = !game.clock.running()
                && game.timeout.is_none()
                && resume_at.is_none()
                && game.clock.limit_ms.is_some_and(|l| game.clock.base_ms >= l);
            if at_end && next_period_at.is_none() {
                self.report.periods_ended += 1;
                next_period_at = Some(now + NEXT_PERIOD_AFTER);
            }
            if let Some(at) = next_period_at
                && now >= at
            {
                self.gesture(MatchAction::Period { forward: true });
                self.gesture(MatchAction::Clock(ClockAction::Start));
                next_period_at = None;
            }
            if now >= next_goal {
                turn += 1;
                let side = if turn.is_multiple_of(2) {
                    TeamSide::Away
                } else {
                    TeamSide::Home
                };
                let scorer = u16::try_from(turn % 16 + 1).unwrap_or(1);
                if self.gesture(MatchAction::Score {
                    side,
                    delta: 1,
                    scorer: Some(scorer),
                }) {
                    self.report.goals += 1;
                }
                // The goal and the player are about this scorer.
                for input in [ids[1], ids[3]] {
                    self.apply(Command::SetTitleSubject {
                        input,
                        subject: Some(TitleSubject {
                            team: side,
                            player: Some(scorer),
                            player2: None,
                        }),
                    });
                }
                next_goal += GOAL_EVERY;
            }
            if now >= next_suspension {
                let side = if self.report.suspensions.is_multiple_of(2) {
                    TeamSide::Home
                } else {
                    TeamSide::Away
                };
                if game.suspensions_of(side).count() < SUSPENDED_AT_MOST {
                    let number = u16::try_from(self.report.suspensions % 16 + 1).unwrap_or(1);
                    if self.gesture(MatchAction::Suspension { side, number }) {
                        self.report.suspensions += 1;
                        due_at.push(play + Duration::from_secs(120));
                        self.apply(Command::SetTitleSubject {
                            input: ids[2],
                            subject: Some(TitleSubject {
                                team: side,
                                player: Some(number),
                                player2: None,
                            }),
                        });
                    }
                }
                next_suspension += SUSPENSION_EVERY;
            }
            if now >= next_timeout && game.clock.running() {
                let side = if self.report.timeouts.is_multiple_of(2) {
                    TeamSide::Away
                } else {
                    TeamSide::Home
                };
                if self.gesture(MatchAction::Timeout { side }) {
                    self.report.timeouts += 1;
                }
                resume_at = Some(now + RESUME_AFTER);
                next_timeout += TIMEOUT_EVERY;
            }
            if let Some(at) = resume_at
                && now >= at
            {
                self.gesture(MatchAction::Clock(ClockAction::Start));
                resume_at = None;
            }
            // Overlays 2–4 out and back.
            if back.is_none() && now >= next_cycle {
                let k = usize::try_from(self.report.cycles % 3).unwrap_or(0) + 1;
                if let (Some(channel), Some(&input)) =
                    (OverlayChannel::ALL.get(k).copied(), ids.get(k))
                {
                    self.report.cycles += 1;
                    self.apply(Command::OverlayOut { channel });
                    back = Some((now + BACK_AT, channel, input));
                }
                next_cycle += CYCLE;
            }
            if let Some((at, channel, input)) = back
                && now >= at
            {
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
            std::thread::sleep(Duration::from_millis(50));
        }
        let state = self.state.load();
        self.report.score_total = TeamSide::ALL
            .iter()
            .map(|s| u64::from(state.sport.game.score(*s).score))
            .sum();
        Ok(())
    }
}

pub fn write_report(s: &mut String, r: &MatchLoadReport) {
    use std::fmt::Write as _;
    // `write!` into a String cannot fail.
    let _ = writeln!(
        s,
        "## Match (8B, H15)\nUn match de handball joué vite : deux équipes de 16, périodes de {} min (le chrono s'arrête seul à la fin, la suivante part {} s après), un but toutes les {} s, une exclusion toutes les {} s (finie seule après 2 min de jeu), un temps mort toutes les {} s (reprise {} s après). Quatre titres sport en overlay : le score reste en overlay 1, le joueur, l'exclusion et le but sortent et rentrent (un toutes les {} s).\n",
        PERIOD_SECS / 60,
        NEXT_PERIOD_AFTER.as_secs(),
        GOAL_EVERY.as_secs(),
        SUSPENSION_EVERY.as_secs(),
        TIMEOUT_EVERY.as_secs(),
        RESUME_AFTER.as_secs(),
        CYCLE.as_secs()
    );
    if let Some(failure) = &r.failure {
        let _ = writeln!(s, "**Arrêté : {failure}**\n");
    }
    let _ = writeln!(s, "| Mesure | Valeur |\n|---|---|");
    let _ = writeln!(
        s,
        "| **Buts donnés / somme des scores** | **{} / {}** |",
        r.goals, r.score_total
    );
    let _ = writeln!(
        s,
        "| **Exclusions données / finies seules / à finir** | **{} / {} / {}** |",
        r.suspensions, r.suspensions_ended, r.suspensions_due
    );
    let _ = writeln!(s, "| Temps morts | {} |", r.timeouts);
    let _ = writeln!(
        s,
        "| **Périodes arrêtées seules à leur fin** | **{}** |",
        r.periods_ended
    );
    let _ = writeln!(
        s,
        "| Overlays sortis / rentrés avec leur entrée | {} / {} |",
        r.cycles, r.entries
    );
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
