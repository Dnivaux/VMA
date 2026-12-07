//! Teams and match (Phase 8B, `phase-8.md` § 1): the two teams and their rosters, one match
//! state (score, period, match clock, time-outs, suspensions) that every sport template reads.
//! Clocks are dated on the stream clock by `vma-control`, as the titles' clocks: the journal
//! replays them. What a template names (`{home.score}`, `{player.name}`…) is
//! [`SportState::datum`].

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::title::{ClockAction, ClockError, ClockState};

/// Players of a team, at most.
pub const MAX_PLAYERS: usize = 60;
/// Longest text of a team or player (a name, a position), in characters.
pub const MAX_TEXT: usize = 128;
/// Suspensions of one team under way, at most (a template shows 6).
pub const MAX_SUSPENSIONS: usize = 6;
/// Highest score.
pub const MAX_SCORE: u16 = 999;
/// Periods of a match, extra time included, at most.
pub const MAX_PERIODS: u8 = 20;
/// Players a roster template lists (`{team.player1.name}` to `{team.player30.name}`).
pub const LISTED_PLAYERS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamSide {
    Home,
    Away,
}

impl TeamSide {
    pub const ALL: [TeamSide; 2] = [TeamSide::Home, TeamSide::Away];

    pub fn index(self) -> usize {
        match self {
            TeamSide::Home => 0,
            TeamSide::Away => 1,
        }
    }

    /// Its part of a pair (home, away).
    pub fn of<T>(self, pair: &[T; 2]) -> &T {
        let [home, away] = pair;
        match self {
            TeamSide::Home => home,
            TeamSide::Away => away,
        }
    }

    pub fn of_mut<T>(self, pair: &mut [T; 2]) -> &mut T {
        let [home, away] = pair;
        match self {
            TeamSide::Home => home,
            TeamSide::Away => away,
        }
    }

    /// As templates name it.
    pub fn prefix(self) -> &'static str {
        match self {
            TeamSide::Home => "home",
            TeamSide::Away => "away",
        }
    }

    /// As the operator reads it.
    pub fn label(self) -> &'static str {
        match self {
            TeamSide::Home => "Domicile",
            TeamSide::Away => "Visiteur",
        }
    }

    /// `Home`, `Away` (any case), `1`, `2`, `domicile`, `visiteur`: as the compat API and the
    /// shortcuts name a team.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "home" | "1" | "domicile" | "dom" | "h" => Some(TeamSide::Home),
            "away" | "2" | "visiteur" | "vis" | "visitor" | "a" => Some(TeamSide::Away),
            _ => None,
        }
    }
}

/// A player of a roster.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Player {
    pub number: u16,
    #[serde(default)]
    pub first: String,
    #[serde(default)]
    pub last: String,
    /// « Gardien », « Ailier »… (optional).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub position: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<PathBuf>,
}

impl Player {
    /// « Prénom Nom ».
    pub fn name(&self) -> String {
        format!("{} {}", self.first.trim(), self.last.trim())
            .trim()
            .to_owned()
    }

    fn is_valid(&self) -> bool {
        [&self.first, &self.last, &self.position]
            .iter()
            .all(|t| t.chars().count() <= MAX_TEXT)
    }
}

/// A team: names, colours, logo, coach, roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Team {
    pub name: String,
    /// Three letters, shown on the score.
    #[serde(default)]
    pub short: String,
    /// `#RRGGBB`.
    pub colour: String,
    /// The second colour (text on the first).
    pub colour2: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub coach: String,
    #[serde(default)]
    pub players: Vec<Player>,
}

impl Team {
    /// The team of `side` before the operator names it.
    pub fn of(side: TeamSide) -> Self {
        let (name, short, colour) = match side {
            TeamSide::Home => ("Domicile", "DOM", "#1E5AA8"),
            TeamSide::Away => ("Visiteur", "VIS", "#C8102E"),
        };
        Self {
            name: name.into(),
            short: short.into(),
            colour: colour.into(),
            colour2: "#FFFFFF".into(),
            logo: None,
            coach: String::new(),
            players: Vec::new(),
        }
    }

    pub fn is_valid(&self) -> bool {
        let colour = |c: &str| {
            let hex = c.trim().strip_prefix('#').unwrap_or("");
            hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit())
        };
        [&self.name, &self.short, &self.coach]
            .iter()
            .all(|t| t.chars().count() <= MAX_TEXT)
            && colour(&self.colour)
            && colour(&self.colour2)
            && self.players.len() <= MAX_PLAYERS
            && self.players.iter().all(Player::is_valid)
    }

    /// The player wearing `number`.
    pub fn player(&self, number: u16) -> Option<&Player> {
        self.players.iter().find(|p| p.number == number)
    }

    /// Its short name: as set, else the first three letters of its name.
    pub fn short_name(&self) -> String {
        let short = self.short.trim();
        if short.is_empty() {
            self.name
                .trim()
                .chars()
                .take(3)
                .collect::<String>()
                .to_uppercase()
        } else {
            short.to_owned()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sport {
    #[default]
    Handball,
    Football,
    Basketball,
    Volleyball,
    Rugby,
    Other,
}

impl Sport {
    pub const ALL: [Sport; 6] = [
        Sport::Handball,
        Sport::Football,
        Sport::Basketball,
        Sport::Volleyball,
        Sport::Rugby,
        Sport::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Sport::Handball => "Handball",
            Sport::Football => "Football",
            Sport::Basketball => "Basket",
            Sport::Volleyball => "Volley",
            Sport::Rugby => "Rugby",
            Sport::Other => "Autre",
        }
    }
}

/// How a match is played: periods, clock, suspensions, time-outs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchRules {
    pub sport: Sport,
    /// Periods of normal time.
    pub periods: u8,
    /// Length of a period, seconds (0: no match clock, as in volleyball).
    pub period_secs: u32,
    /// Length of a period of extra time, seconds.
    pub extra_secs: u32,
    /// The match clock counts up (else down).
    pub clock_up: bool,
    /// Length of a suspension, seconds (0: no suspensions).
    pub suspension_secs: u32,
    /// Length of a time-out, seconds.
    pub timeout_secs: u32,
    /// Time-outs of a team in a match (0: no time-outs).
    pub timeouts: u8,
}

impl MatchRules {
    /// The usual rules of `sport` (the operator may change each).
    pub fn of(sport: Sport) -> Self {
        let rules = |periods, period_min: u32, extra_min: u32, up, susp, timeout, timeouts| Self {
            sport,
            periods,
            period_secs: period_min * 60,
            extra_secs: extra_min * 60,
            clock_up: up,
            suspension_secs: susp,
            timeout_secs: timeout,
            timeouts,
        };
        match sport {
            Sport::Handball => rules(2, 30, 5, true, 120, 60, 3),
            Sport::Football => rules(2, 45, 15, true, 0, 0, 0),
            Sport::Basketball => rules(4, 10, 5, false, 0, 60, 5),
            Sport::Volleyball => rules(5, 0, 0, true, 0, 30, 2),
            Sport::Rugby => rules(2, 40, 10, true, 600, 0, 0),
            Sport::Other => rules(2, 45, 15, true, 0, 60, 0),
        }
    }

    pub fn is_valid(&self) -> bool {
        (1..=MAX_PERIODS).contains(&self.periods)
            && self.period_secs <= 6 * 3600
            && self.extra_secs <= 6 * 3600
            && self.suspension_secs <= 3600
            && self.timeout_secs <= 3600
            && self.timeouts <= 20
    }

    /// Length of `period` (from 1), milliseconds.
    pub fn period_ms(&self, period: u8) -> u32 {
        let secs = if period > self.periods {
            self.extra_secs
        } else {
            self.period_secs
        };
        secs.saturating_mul(1000)
    }

    /// « 1re mi-temps », « 3e quart-temps », « Set 2 », « Prolongation 1 »…
    pub fn period_label(&self, period: u8) -> String {
        let n = period.max(1);
        if self.sport == Sport::Volleyball {
            return format!("Set {n}");
        }
        if n > self.periods {
            return format!("Prolongation {}", n - self.periods);
        }
        let nth = if n == 1 {
            "1re".to_owned()
        } else {
            format!("{n}e")
        };
        match self.periods {
            1 => "Match".to_owned(),
            2 => format!("{nth} mi-temps"),
            3 => format!("{nth} tiers-temps"),
            4 => format!("{nth} quart-temps"),
            _ => format!("{nth} période"),
        }
    }

    /// « MT1 », « QT3 », « S2 », « P1 »…
    pub fn period_short(&self, period: u8) -> String {
        let n = period.max(1);
        if self.sport == Sport::Volleyball {
            return format!("S{n}");
        }
        if n > self.periods {
            return format!("P{}", n - self.periods);
        }
        match self.periods {
            2 => format!("MT{n}"),
            4 => format!("QT{n}"),
            _ => format!("{n}"),
        }
    }
}

impl Default for MatchRules {
    fn default() -> Self {
        Self::of(Sport::Handball)
    }
}

/// What the presentation of a match says.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MatchInfo {
    pub competition: String,
    pub venue: String,
    pub date: String,
    pub time: String,
    /// The referees and officials, one per line.
    pub officials: String,
}

impl MatchInfo {
    pub fn is_valid(&self) -> bool {
        [&self.competition, &self.venue, &self.date, &self.time]
            .iter()
            .all(|t| t.chars().count() <= MAX_TEXT)
            && self.officials.chars().count() <= 4 * MAX_TEXT
    }
}

/// A team's side of the match.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TeamScore {
    pub score: u16,
    /// Time-outs taken.
    pub timeouts: u8,
    /// The scorers of its goals, in order (`None`: not said).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub goals: Vec<Option<u16>>,
}

/// A player sent off for a while; the clock runs with the match clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suspension {
    pub side: TeamSide,
    pub number: u16,
    pub clock: ClockState,
}

/// A team's time-out under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timeout {
    pub side: TeamSide,
    pub clock: ClockState,
}

/// The match under way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchState {
    /// Home, away (by [`TeamSide::index`]).
    pub scores: [TeamScore; 2],
    /// From 1; past the rules' periods: extra time.
    pub period: u8,
    pub clock: ClockState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Timeout>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suspensions: Vec<Suspension>,
}

impl MatchState {
    fn new(rules: &MatchRules) -> Self {
        Self {
            scores: Default::default(),
            period: 1,
            clock: period_clock(rules, 1),
            timeout: None,
            suspensions: Vec::new(),
        }
    }

    pub fn score(&self, side: TeamSide) -> &TeamScore {
        side.of(&self.scores)
    }

    /// The suspensions of `side`, the first to end first.
    pub fn suspensions_of(&self, side: TeamSide) -> impl Iterator<Item = &Suspension> {
        self.suspensions.iter().filter(move |s| s.side == side)
    }
}

/// The clock of `period`, stopped at its start.
fn period_clock(rules: &MatchRules, period: u8) -> ClockState {
    let ms = rules.period_ms(period);
    if rules.clock_up {
        ClockState {
            duration_ms: 0,
            base_ms: 0,
            up: true,
            running_since_ns: None,
            limit_ms: (ms > 0).then_some(ms),
        }
    } else {
        ClockState {
            duration_ms: ms,
            base_ms: ms,
            up: false,
            running_since_ns: None,
            limit_ms: None,
        }
    }
}

/// Teams, rules, presentation and the match: one state that every sport template reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SportState {
    /// Home, away (by [`TeamSide::index`]).
    pub teams: [Team; 2],
    pub rules: MatchRules,
    #[serde(default)]
    pub info: MatchInfo,
    #[serde(rename = "match")]
    pub game: MatchState,
}

impl Default for SportState {
    fn default() -> Self {
        let rules = MatchRules::default();
        Self {
            teams: [Team::of(TeamSide::Home), Team::of(TeamSide::Away)],
            game: MatchState::new(&rules),
            rules,
            info: MatchInfo::default(),
        }
    }
}

/// A gesture on the match (the « Match » window, a shortcut, the compat API, the web page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchAction {
    /// The score of `side` plus `delta` (−1: the last goal taken back); `scorer`: who scored.
    Score {
        side: TeamSide,
        delta: i32,
        #[serde(default)]
        scorer: Option<u16>,
    },
    ScoreSet {
        side: TeamSide,
        value: u16,
    },
    /// The match clock (its suspensions start and stop with it; starting ends a time-out).
    Clock(ClockAction),
    /// The next period (`forward`) or the previous one: its clock at its start, stopped.
    Period {
        forward: bool,
    },
    /// A time-out of `side`: the match clock stops, the time-out's clock runs.
    Timeout {
        side: TeamSide,
    },
    TimeoutEnd,
    /// Player `number` of `side` suspended (2 minutes in handball).
    Suspension {
        side: TeamSide,
        number: u16,
    },
    SuspensionEnd {
        side: TeamSide,
        number: u16,
    },
    /// A new match: scores, period, clock, time-outs and suspensions back to the start (teams
    /// and rules kept).
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SportError {
    #[error("{0}")]
    Clock(#[from] ClockError),
    #[error("invalid team (names, colours #RRGGBB, at most {MAX_PLAYERS} players)")]
    InvalidTeam,
    #[error("invalid match rules")]
    InvalidRules,
    #[error("invalid match presentation")]
    InvalidInfo,
    #[error("no suspensions in this sport")]
    NoSuspensions,
    #[error("{0} suspensions of a team at most")]
    TooManySuspensions(usize),
    #[error("no such suspension")]
    NoSuchSuspension,
    #[error("no time-out under way")]
    NoTimeout,
    #[error("no time-outs in this sport")]
    NoTimeouts,
}

impl SportState {
    /// As a project keeps it: clocks stopped (at their value now unknown here: their value
    /// when they last started or stopped), no time-out, no suspension.
    pub fn for_project(&self) -> SportState {
        let mut out = self.clone();
        let g = &mut out.game;
        g.clock.running_since_ns = None;
        g.timeout = None;
        g.suspensions.clear();
        out
    }

    /// Each file it names (logos, photos), with a name: `home.logo`, `away.7.photo`.
    pub fn each_path(&mut self, mut f: impl FnMut(String, &mut PathBuf)) {
        for (side, team) in TeamSide::ALL.into_iter().zip(self.teams.iter_mut()) {
            let prefix = side.prefix();
            if let Some(logo) = team.logo.as_mut() {
                f(format!("{prefix}.logo"), logo);
            }
            for p in &mut team.players {
                if let Some(photo) = p.photo.as_mut() {
                    f(format!("{prefix}.{}.photo", p.number), photo);
                }
            }
        }
    }

    /// Whether every part is valid (a project read from a file).
    pub fn is_valid(&self) -> bool {
        self.teams.iter().all(Team::is_valid)
            && self.rules.is_valid()
            && self.info.is_valid()
            && (1..=MAX_PERIODS).contains(&self.game.period)
            && self.game.scores.iter().all(|s| s.score <= MAX_SCORE)
    }

    pub fn team(&self, side: TeamSide) -> &Team {
        side.of(&self.teams)
    }

    pub fn set_team(&mut self, side: TeamSide, team: &Team) -> Result<bool, SportError> {
        if !team.is_valid() {
            return Err(SportError::InvalidTeam);
        }
        let slot = side.of_mut(&mut self.teams);
        let changed = slot != team;
        slot.clone_from(team);
        Ok(changed)
    }

    /// New rules; a match clock that has not started yet takes them at once.
    pub fn set_rules(&mut self, rules: MatchRules) -> Result<bool, SportError> {
        if !rules.is_valid() {
            return Err(SportError::InvalidRules);
        }
        let changed = self.rules != rules;
        self.rules = rules;
        let fresh = period_clock(&rules, self.game.period);
        let c = &self.game.clock;
        let untouched = !c.running() && (c.base_ms == c.duration_ms);
        if changed && untouched {
            self.game.clock = fresh;
        }
        Ok(changed)
    }

    pub fn set_info(&mut self, info: &MatchInfo) -> Result<bool, SportError> {
        if !info.is_valid() {
            return Err(SportError::InvalidInfo);
        }
        let changed = self.info != *info;
        self.info.clone_from(info);
        Ok(changed)
    }

    /// Applies a gesture at `at_ns` (stream clock; `None`: not dated, refused when it needs a
    /// time and a clock runs).
    pub fn apply(&mut self, action: MatchAction, at_ns: Option<u64>) -> Result<bool, SportError> {
        let before = self.game.clone();
        // Suspensions and time-outs over by now go first.
        if let Some(now) = at_ns {
            self.expire(now);
        }
        match self.apply_now(action, at_ns) {
            Ok(()) => Ok(self.game != before),
            Err(e) => {
                // Refused: the state is put back.
                self.game = before;
                Err(e)
            }
        }
    }

    fn apply_now(&mut self, action: MatchAction, at_ns: Option<u64>) -> Result<(), SportError> {
        let now = || at_ns.ok_or(SportError::Clock(ClockError::NotDated));
        let rules = self.rules;
        let g = &mut self.game;
        match action {
            MatchAction::Score {
                side,
                delta,
                scorer,
            } => {
                let s = side.of_mut(&mut g.scores);
                let value = (i32::from(s.score) + delta).clamp(0, i32::from(MAX_SCORE));
                let value = u16::try_from(value).unwrap_or(0);
                if delta > 0 {
                    for _ in 0..(value - s.score) {
                        s.goals.push(scorer);
                    }
                } else {
                    s.goals.truncate(usize::from(value).min(s.goals.len()));
                }
                s.score = value;
            }
            MatchAction::ScoreSet { side, value } => {
                let s = side.of_mut(&mut g.scores);
                s.score = value.min(MAX_SCORE);
                s.goals.truncate(usize::from(s.score));
            }
            MatchAction::Clock(clock) => {
                let was = g.clock.running();
                g.clock.apply(clock, at_ns)?;
                let runs = g.clock.running();
                if runs != was {
                    let at = if runs {
                        ClockAction::Start
                    } else {
                        ClockAction::Stop
                    };
                    for s in &mut g.suspensions {
                        s.clock.apply(at, at_ns)?;
                    }
                    if runs {
                        g.timeout = None;
                    }
                }
            }
            MatchAction::Period { forward } => {
                let period = if forward {
                    g.period.saturating_add(1).min(MAX_PERIODS)
                } else {
                    g.period.saturating_sub(1).max(1)
                };
                g.period = period;
                g.clock = period_clock(&rules, period);
                g.timeout = None;
                for s in &mut g.suspensions {
                    s.clock.apply(ClockAction::Stop, at_ns)?;
                }
            }
            MatchAction::Timeout { side } => {
                if rules.timeout_secs == 0 {
                    return Err(SportError::NoTimeouts);
                }
                let now = now()?;
                if g.clock.running() {
                    g.clock.apply(ClockAction::Stop, Some(now))?;
                    for s in &mut g.suspensions {
                        s.clock.apply(ClockAction::Stop, Some(now))?;
                    }
                }
                let ms = rules.timeout_secs.saturating_mul(1000);
                g.timeout = Some(Timeout {
                    side,
                    clock: ClockState {
                        duration_ms: ms,
                        base_ms: ms,
                        up: false,
                        running_since_ns: Some(now),
                        limit_ms: None,
                    },
                });
                let s = side.of_mut(&mut g.scores);
                s.timeouts = s.timeouts.saturating_add(1);
            }
            MatchAction::TimeoutEnd => {
                if g.timeout.take().is_none() {
                    return Err(SportError::NoTimeout);
                }
            }
            MatchAction::Suspension { side, number } => {
                if rules.suspension_secs == 0 {
                    return Err(SportError::NoSuspensions);
                }
                if g.suspensions_of(side).count() >= MAX_SUSPENSIONS {
                    return Err(SportError::TooManySuspensions(MAX_SUSPENSIONS));
                }
                let ms = rules.suspension_secs.saturating_mul(1000);
                let running_since_ns = if g.clock.running() {
                    Some(now()?)
                } else {
                    None
                };
                g.suspensions.push(Suspension {
                    side,
                    number,
                    clock: ClockState {
                        duration_ms: ms,
                        base_ms: ms,
                        up: false,
                        running_since_ns,
                        limit_ms: None,
                    },
                });
            }
            MatchAction::SuspensionEnd { side, number } => {
                let at = g
                    .suspensions
                    .iter()
                    .position(|s| s.side == side && s.number == number)
                    .ok_or(SportError::NoSuchSuspension)?;
                g.suspensions.remove(at);
            }
            MatchAction::Reset => {
                *g = MatchState::new(&rules);
            }
        }
        Ok(())
    }

    /// Whether something ends by `at_ns`: a suspension or a time-out over, a period's clock
    /// at its end ([`Self::expire`] would change the state).
    pub fn expires_by(&self, at_ns: u64) -> bool {
        let g = &self.game;
        g.suspensions
            .iter()
            .any(|s| s.clock.running() && s.clock.value_ms(at_ns) == 0)
            || g.timeout.is_some_and(|t| t.clock.value_ms(at_ns) == 0)
            || (g.clock.running() && clock_at_end(&g.clock, at_ns))
    }

    /// Removes the suspensions and the time-out over by `at_ns`, stops a period's clock at
    /// its end.
    pub fn expire(&mut self, at_ns: u64) -> bool {
        let g = &mut self.game;
        let before = g.suspensions.len();
        g.suspensions
            .retain(|s| !(s.clock.running() && s.clock.value_ms(at_ns) == 0));
        let mut changed = g.suspensions.len() != before;
        if g.timeout.is_some_and(|t| t.clock.value_ms(at_ns) == 0) {
            g.timeout = None;
            changed = true;
        }
        if g.clock.running() && clock_at_end(&g.clock, at_ns) {
            g.clock.base_ms = g.clock.value_ms(at_ns);
            g.clock.running_since_ns = None;
            for s in &mut g.suspensions {
                if s.clock.running() {
                    s.clock.base_ms = s.clock.value_ms(at_ns);
                    s.clock.running_since_ns = None;
                }
            }
            changed = true;
        }
        changed
    }

    /// What a template names: `home.score`, `team.player3.name`, `player.photo`,
    /// `match.period`… `subject`: the team and players the title is about.
    pub fn datum(&self, subject: Option<&TitleSubject>, name: &str) -> Option<String> {
        let (prefix, rest) = name.split_once('.')?;
        match prefix {
            "home" => self.team_datum(TeamSide::Home, rest),
            "away" => self.team_datum(TeamSide::Away, rest),
            // A title about no one yet speaks of the home team.
            "team" => self.team_datum(subject.map_or(TeamSide::Home, |s| s.team), rest),
            "player" => {
                let s = subject?;
                self.player_datum(s.team, s.player?, rest)
            }
            "player2" => {
                let s = subject?;
                self.player_datum(s.team, s.player2?, rest)
            }
            "match" => self.match_datum(rest),
            _ => None,
        }
    }

    fn team_datum(&self, side: TeamSide, name: &str) -> Option<String> {
        let team = self.team(side);
        let score = self.game.score(side);
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
        Some(match name {
            "name" => team.name.clone(),
            "short" => team.short_name(),
            "colour" => team.colour.clone(),
            "colour2" => team.colour2.clone(),
            "logo" => path(&team.logo).unwrap_or_default(),
            "coach" => team.coach.clone(),
            "score" => score.score.to_string(),
            "timeouts" => score.timeouts.to_string(),
            "timeouts_left" => self
                .rules
                .timeouts
                .saturating_sub(score.timeouts)
                .to_string(),
            "scorers" => self.scorers(side),
            "suspensions" => self.game.suspensions_of(side).count().to_string(),
            _ => {
                if let Some(rest) = name.strip_prefix("suspension") {
                    let (n, field) = rest.split_once('.')?;
                    let n: usize = n.parse().ok()?;
                    let s = self.game.suspensions_of(side).nth(n.checked_sub(1)?);
                    let Some(s) = s else {
                        return Some(String::new());
                    };
                    return self.player_or_number(side, s.number, field);
                }
                let rest = name.strip_prefix("player")?;
                let (n, field) = rest.split_once('.')?;
                let n: usize = n.parse().ok()?;
                if n == 0 || n > LISTED_PLAYERS {
                    return None;
                }
                let Some(p) = team.players.get(n - 1) else {
                    return Some(String::new());
                };
                return player_field(p, field);
            }
        })
    }

    /// A field of player `number` of `side`; a number not in the roster still has its number.
    fn player_or_number(&self, side: TeamSide, number: u16, field: &str) -> Option<String> {
        match self.team(side).player(number) {
            Some(p) => player_field(p, field),
            None => match field {
                "number" => Some(number.to_string()),
                "name" | "first" | "last" | "position" | "photo" => Some(String::new()),
                _ => None,
            },
        }
    }

    fn player_datum(&self, side: TeamSide, number: u16, name: &str) -> Option<String> {
        if let Some(field) = name.strip_prefix("team.") {
            return self.team_datum(side, field);
        }
        if name == "suspended" {
            let on = self.game.suspensions_of(side).any(|s| s.number == number);
            return Some(if on { "1".into() } else { String::new() });
        }
        if name == "goals" {
            let goals = self
                .game
                .score(side)
                .goals
                .iter()
                .filter(|g| **g == Some(number))
                .count();
            return Some(goals.to_string());
        }
        self.player_or_number(side, number, name)
    }

    fn match_datum(&self, name: &str) -> Option<String> {
        let g = &self.game;
        let timeout_team = || g.timeout.map(|t| self.team(t.side).name.clone());
        Some(match name {
            "period" => self.rules.period_label(g.period),
            "period_short" => self.rules.period_short(g.period),
            "period_number" => g.period.to_string(),
            "sport" => self.rules.sport.label().to_owned(),
            "competition" => self.info.competition.clone(),
            "venue" => self.info.venue.clone(),
            "date" => self.info.date.clone(),
            "time" => self.info.time.clone(),
            "officials" => self.info.officials.clone(),
            "timeout" => {
                if g.timeout.is_some() {
                    "1".into()
                } else {
                    String::new()
                }
            }
            "timeout_team" => timeout_team().unwrap_or_default(),
            "timeout_short" => g
                .timeout
                .map(|t| self.team(t.side).short_name())
                .unwrap_or_default(),
            "timeout_colour" => g.timeout.map_or_else(
                || "#00000000".to_owned(),
                |t| self.team(t.side).colour.clone(),
            ),
            "timeout_logo" => g
                .timeout
                .and_then(|t| self.team(t.side).logo.as_ref())
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            _ => return None,
        })
    }

    /// « Dupont (3) · Martin (2) · n° 9 »: who scored for `side`, most goals first.
    pub fn scorers(&self, side: TeamSide) -> String {
        let mut counts: Vec<(u16, usize)> = Vec::new();
        for number in self.game.score(side).goals.iter().flatten() {
            match counts.iter_mut().find(|(n, _)| n == number) {
                Some((_, c)) => *c += 1,
                None => counts.push((*number, 1)),
            }
        }
        // Stable: equal counts keep the order of their first goal.
        counts.sort_by_key(|c| std::cmp::Reverse(c.1));
        counts
            .iter()
            .map(|(number, goals)| {
                let who = self
                    .team(side)
                    .player(*number)
                    .map(|p| {
                        if p.last.trim().is_empty() {
                            p.name()
                        } else {
                            p.last.trim().to_owned()
                        }
                    })
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("n° {number}"));
                if *goals > 1 {
                    format!("{who} ({goals})")
                } else {
                    who
                }
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// The show's clocks of a title, by their slot after the title's 32: the match clock,
    /// the time-out, the suspensions of each team (the first to end first), the title's
    /// player's suspension (`vma_titles::template` slots).
    pub fn clocks(&self, subject: Option<&TitleSubject>) -> [ClockState; 16] {
        let mut out = [ClockState::default(); 16];
        let g = &self.game;
        out[0] = g.clock;
        if let Some(t) = g.timeout {
            out[1] = t.clock;
        }
        for (side, from) in [(TeamSide::Home, 2), (TeamSide::Away, 8)] {
            for (k, s) in g.suspensions_of(side).take(MAX_SUSPENSIONS).enumerate() {
                if let Some(slot) = out.get_mut(from + k) {
                    *slot = s.clock;
                }
            }
        }
        if let Some(s) = subject
            && let Some(number) = s.player
            && let Some(susp) = g.suspensions_of(s.team).find(|x| x.number == number)
        {
            out[14] = susp.clock;
        }
        out
    }
}

/// Whether a period's clock is at its end at `at_ns`.
fn clock_at_end(clock: &ClockState, at_ns: u64) -> bool {
    let value = clock.value_ms(at_ns);
    if clock.up {
        clock.limit_ms.is_some_and(|limit| value >= limit)
    } else {
        value == 0
    }
}

fn player_field(p: &Player, field: &str) -> Option<String> {
    Some(match field {
        "number" => p.number.to_string(),
        "first" => p.first.trim().to_owned(),
        "last" => p.last.trim().to_owned(),
        "name" => p.name(),
        "position" => p.position.clone(),
        "photo" => p
            .photo
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        _ => return None,
    })
}

/// Whom a title is about: a team, and a player of it (and a second: a substitution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleSubject {
    pub team: TeamSide,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player2: Option<u16>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    const S: u64 = 1_000_000_000;

    fn handball() -> SportState {
        let mut s = SportState::default();
        let mut home = Team::of(TeamSide::Home);
        home.name = "Besançon".into();
        home.players = vec![
            Player {
                number: 7,
                first: "Élodie".into(),
                last: "Faure".into(),
                ..Player::default()
            },
            Player {
                number: 10,
                first: "Zoë".into(),
                last: "Martin".into(),
                position: "Arrière".into(),
                ..Player::default()
            },
        ];
        s.set_team(TeamSide::Home, &home).unwrap();
        s
    }

    #[test]
    fn the_score_goes_up_and_down_and_remembers_scorers() {
        let mut s = handball();
        let goal = |side, scorer| MatchAction::Score {
            side,
            delta: 1,
            scorer,
        };
        s.apply(goal(TeamSide::Home, Some(7)), None).unwrap();
        s.apply(goal(TeamSide::Home, Some(10)), None).unwrap();
        s.apply(goal(TeamSide::Home, Some(7)), None).unwrap();
        s.apply(goal(TeamSide::Away, None), None).unwrap();
        assert_eq!(s.datum(None, "home.score").as_deref(), Some("3"));
        assert_eq!(
            s.datum(None, "home.scorers").as_deref(),
            Some("Faure (2) · Martin")
        );
        s.apply(
            MatchAction::Score {
                side: TeamSide::Home,
                delta: -1,
                scorer: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(
            s.datum(None, "home.scorers").as_deref(),
            Some("Faure · Martin")
        );
        s.apply(
            MatchAction::Score {
                side: TeamSide::Away,
                delta: -5,
                scorer: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(
            s.datum(None, "away.score").as_deref(),
            Some("0"),
            "never below 0"
        );
        s.apply(
            MatchAction::ScoreSet {
                side: TeamSide::Away,
                value: 2000,
            },
            None,
        )
        .unwrap();
        assert_eq!(s.game.score(TeamSide::Away).score, MAX_SCORE);
    }

    #[test]
    fn the_match_clock_drives_suspensions_and_stops_at_the_end_of_a_period() {
        let mut s = handball();
        s.apply(
            MatchAction::Suspension {
                side: TeamSide::Home,
                number: 7,
            },
            Some(0),
        )
        .unwrap();
        assert!(
            !s.game.suspensions[0].clock.running(),
            "the match clock is stopped"
        );
        s.apply(MatchAction::Clock(ClockAction::Start), Some(10 * S))
            .unwrap();
        assert_eq!(s.game.suspensions[0].clock.value_ms(70 * S), 60_000);
        s.apply(MatchAction::Clock(ClockAction::Stop), Some(70 * S))
            .unwrap();
        assert_eq!(
            s.game.suspensions[0].clock.value_ms(500 * S),
            60_000,
            "stopped too"
        );
        s.apply(MatchAction::Clock(ClockAction::Start), Some(500 * S))
            .unwrap();
        assert!(!s.expires_by(559 * S));
        assert!(s.expires_by(560 * S));
        assert_eq!(
            s.datum(None, "home.suspension1.name").as_deref(),
            Some("Élodie Faure")
        );
        assert!(s.expire(560 * S));
        assert!(s.game.suspensions.is_empty());
        assert_eq!(
            s.datum(None, "home.suspension1.number").as_deref(),
            Some("")
        );
        // 30 minutes of play: the clock stops at 30:00.
        let end = 500 * S + (30 * 60 - 60) * S;
        assert!(!s.expires_by(end - S));
        assert!(s.expires_by(end));
        s.expire(end + 3 * S);
        assert_eq!(
            (s.game.clock.value_ms(end + 9 * S), s.game.clock.running()),
            (1_800_000, false)
        );
        s.apply(MatchAction::Period { forward: true }, Some(end + 10 * S))
            .unwrap();
        assert_eq!(
            s.datum(None, "match.period").as_deref(),
            Some("2e mi-temps")
        );
        assert_eq!(s.game.clock.value_ms(end + 20 * S), 0);
    }

    #[test]
    fn a_time_out_stops_the_clock_and_ends_when_play_resumes() {
        let mut s = handball();
        s.apply(MatchAction::Clock(ClockAction::Start), Some(0))
            .unwrap();
        s.apply(
            MatchAction::Timeout {
                side: TeamSide::Away,
            },
            Some(100 * S),
        )
        .unwrap();
        assert_eq!(s.game.clock.value_ms(200 * S), 100_000, "stopped at 1:40");
        assert_eq!(
            s.datum(None, "match.timeout_team").as_deref(),
            Some("Visiteur")
        );
        assert_eq!(s.datum(None, "away.timeouts_left").as_deref(), Some("2"));
        assert_eq!(s.clocks(None)[1].value_ms(130 * S), 30_000);
        s.apply(MatchAction::Clock(ClockAction::Start), Some(140 * S))
            .unwrap();
        assert!(s.game.timeout.is_none(), "play resumed");
        // Or over by itself.
        s.apply(
            MatchAction::Timeout {
                side: TeamSide::Home,
            },
            Some(200 * S),
        )
        .unwrap();
        assert!(s.expires_by(260 * S));
        s.expire(260 * S);
        assert!(s.game.timeout.is_none());
        assert_eq!(
            s.apply(MatchAction::TimeoutEnd, Some(261 * S)),
            Err(SportError::NoTimeout)
        );
    }

    #[test]
    fn a_running_clock_needs_a_date() {
        let mut s = handball();
        s.apply(MatchAction::Clock(ClockAction::Start), Some(0))
            .unwrap();
        assert!(
            s.apply(MatchAction::Clock(ClockAction::Stop), None)
                .is_err()
        );
        assert!(
            s.apply(
                MatchAction::Suspension {
                    side: TeamSide::Away,
                    number: 3
                },
                None
            )
            .is_err()
        );
        assert!(s.game.suspensions.is_empty(), "the state put back");
    }

    #[test]
    fn titles_name_the_team_and_players_they_are_about() {
        let s = handball();
        let subject = TitleSubject {
            team: TeamSide::Home,
            player: Some(10),
            player2: Some(99),
        };
        let d = |n| s.datum(Some(&subject), n);
        assert_eq!(d("player.name").as_deref(), Some("Zoë Martin"));
        assert_eq!(d("player.position").as_deref(), Some("Arrière"));
        assert_eq!(d("player.team.name").as_deref(), Some("Besançon"));
        assert_eq!(
            d("player2.number").as_deref(),
            Some("99"),
            "not in the roster"
        );
        assert_eq!(d("player2.name").as_deref(), Some(""));
        assert_eq!(d("team.player1.number").as_deref(), Some("7"));
        assert_eq!(
            d("team.player3.name").as_deref(),
            Some(""),
            "a short roster"
        );
        assert_eq!(d("team.player31.name"), None, "30 listed");
        assert_eq!(s.datum(None, "player.name"), None, "about no one");
        assert_eq!(
            s.datum(None, "team.name").as_deref(),
            Some("Besançon"),
            "about no team: the home team"
        );
        assert_eq!(d("home.short").as_deref(), Some("DOM"));
        assert_eq!(d("match.period_short").as_deref(), Some("MT1"));
    }

    #[test]
    fn rules_follow_the_sport() {
        let mut s = SportState::default();
        s.set_rules(MatchRules::of(Sport::Basketball)).unwrap();
        assert_eq!(s.game.clock.value_ms(0), 600_000, "counts down from 10:00");
        assert_eq!(s.rules.period_label(3), "3e quart-temps");
        assert_eq!(s.rules.period_label(5), "Prolongation 1");
        assert_eq!(
            s.apply(
                MatchAction::Suspension {
                    side: TeamSide::Home,
                    number: 4
                },
                Some(0)
            ),
            Err(SportError::NoSuspensions)
        );
        assert_eq!(MatchRules::of(Sport::Volleyball).period_label(2), "Set 2");
        let mut bad = MatchRules::of(Sport::Football);
        bad.periods = 0;
        assert_eq!(s.set_rules(bad), Err(SportError::InvalidRules));
        let mut team = Team::of(TeamSide::Away);
        team.colour = "rouge".into();
        assert_eq!(
            s.set_team(TeamSide::Away, &team),
            Err(SportError::InvalidTeam)
        );
    }
}
