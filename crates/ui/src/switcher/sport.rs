//! Teams and match (Phase 8B, `phase-8.md` § 1).
//!
//! - « Match », always at hand: big buttons for the score (±1, a goal by a player), the match
//!   clock (start / stop, ±1 s, correction), the period, time-outs, suspensions (a player of
//!   the roster, or a number), « Nouveau match ».
//! - « Équipes »: each team (names, colours, logo, coach, roster typed, pasted from a
//!   spreadsheet, imported from or exported to CSV, saved apart and loaded for the next match)
//!   and the match (sport and its rules, presentation).
//!
//! Text being typed is sent when the field is left (one command, not one per letter).

use std::path::Path;

use egui::{Color32, RichText, Vec2};
use serde::{Deserialize, Serialize};
use vma_engine::{
    ClockAction, Command, CommandSender, MatchAction, MatchInfo, MatchRules, Player, Source, Sport,
    State, Team, TeamSide,
};

use super::icons::{self, Icon};
use super::{Switcher, View, WARNING};

/// The `format` of a team file.
pub const TEAM_FORMAT: &str = "vma-equipe";
const TEAM_VERSION: u32 = 1;

/// A file to choose for the teams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamFile {
    Logo(TeamSide),
    /// The photo of the player wearing this number.
    Photo(TeamSide, u16),
    RosterImport(TeamSide),
    RosterExport(TeamSide),
    /// The team alone (`.vma-equipe`), to load it for the next match.
    Save(TeamSide),
    Load(TeamSide),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TeamsTab {
    #[default]
    Home,
    Away,
    Match,
}

/// What the two windows keep between frames.
#[derive(Debug, Default)]
pub(super) struct SportUi {
    pub(super) match_open: bool,
    pub(super) teams_open: bool,
    tab: TeamsTab,
    /// A team being typed (sent when a field is left), home and away.
    drafts: [Option<Team>; 2],
    /// The presentation being typed.
    info: Option<MatchInfo>,
    /// Lines pasted from a spreadsheet.
    paste: String,
    /// A suspended player's number typed, per team.
    numbers: [String; 2],
    /// A correction of the match clock typed (`m:ss`).
    clock_entry: String,
    notice: Option<String>,
    file_request: Option<TeamFile>,
    /// « Nouveau match » asked: confirm.
    confirm_reset: bool,
}

/// A team file: the team alone.
#[derive(Debug, Serialize, Deserialize)]
struct TeamFileBody {
    format: String,
    version: u32,
    team: Team,
}

impl Switcher {
    /// A file to choose in the dialog for the teams, once.
    pub fn take_team_file_request(&mut self) -> Option<TeamFile> {
        self.sport.file_request.take()
    }

    /// Uses a file chosen for the teams: a logo, a photo, a roster read or written, a team
    /// saved or loaded.
    pub fn set_team_file(
        &mut self,
        which: TeamFile,
        path: &Path,
        state: &State,
        commands: &CommandSender,
    ) {
        let send = |command: Command| {
            if let Err(e) = commands.send(Source::Ui, command) {
                tracing::warn!(error = %e, "team command not sent");
            }
        };
        let team_of = |side: TeamSide| state.sport.team(side).clone();
        self.sport.notice = Some(match which {
            TeamFile::Logo(side) => {
                let mut team = team_of(side);
                team.logo = Some(path.to_path_buf());
                send(Command::SetTeam { side, team });
                return;
            }
            TeamFile::Photo(side, number) => {
                let mut team = team_of(side);
                if let Some(p) = team.players.iter_mut().find(|p| p.number == number) {
                    p.photo = Some(path.to_path_buf());
                }
                send(Command::SetTeam { side, team });
                return;
            }
            TeamFile::RosterImport(side) => {
                match std::fs::read_to_string(path)
                    .map_err(|e| e.to_string())
                    .and_then(|text| roster_from_text(&text))
                {
                    Ok(players) => {
                        let count = players.len();
                        let mut team = team_of(side);
                        team.players = players;
                        send(Command::SetTeam { side, team });
                        format!("{count} joueur(s) importé(s)")
                    }
                    Err(e) => format!("Effectif non importé : {e}"),
                }
            }
            TeamFile::RosterExport(side) => {
                match std::fs::write(path, roster_to_csv(&team_of(side).players)) {
                    Ok(()) => format!("Effectif exporté : {}", path.display()),
                    Err(e) => format!("Effectif non exporté : {e}"),
                }
            }
            TeamFile::Save(side) => {
                let body = TeamFileBody {
                    format: TEAM_FORMAT.into(),
                    version: TEAM_VERSION,
                    team: team_of(side),
                };
                match serde_json::to_string_pretty(&body)
                    .map_err(|e| e.to_string())
                    .and_then(|text| std::fs::write(path, text).map_err(|e| e.to_string()))
                {
                    Ok(()) => format!("Équipe enregistrée : {}", path.display()),
                    Err(e) => format!("Équipe non enregistrée : {e}"),
                }
            }
            TeamFile::Load(side) => match read_team(path) {
                Ok(team) => {
                    let name = team.name.clone();
                    send(Command::SetTeam { side, team });
                    self.sport.drafts = Default::default();
                    format!("Équipe chargée : {name}")
                }
                Err(e) => format!("Équipe non chargée : {e}"),
            },
        });
    }

    /// « Match » and « Équipes » in the top bar.
    pub(super) fn sport_buttons(&mut self, ui: &mut egui::Ui) {
        icons::toggle(ui, &mut self.sport.teams_open, Icon::Users, "Équipes")
            .on_hover_text("Les équipes, leurs effectifs, les règles du match");
        icons::toggle(ui, &mut self.sport.match_open, Icon::Trophy, "Match")
            .on_hover_text("Score, chrono, période, temps morts, exclusions");
    }

    pub(super) fn sport_windows(&mut self, ui: &egui::Ui, view: &View<'_>) {
        self.match_window(ui, view);
        self.teams_window(ui, view);
    }

    fn match_window(&mut self, ui: &egui::Ui, view: &View<'_>) {
        if !self.sport.match_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Match")
            .open(&mut open)
            .collapsible(true)
            .default_width(760.0)
            .show(ui.ctx(), |ui| self.match_content(ui, view));
        if !open {
            self.sport.match_open = false;
            self.sport.confirm_reset = false;
        }
        // The clocks run: drawn again while the window is open.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }

    fn match_content(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        let sport = &view.state.sport;
        let now = view.stream_ns;
        let gesture = |action| Command::Match {
            action,
            at_ns: None,
        };
        let mut commands = Vec::new();
        ui.columns(3, |cols| {
            let [left, middle, right] = cols else {
                return;
            };
            for (ui, side) in [(&mut *left, TeamSide::Home), (&mut *right, TeamSide::Away)] {
                commands.extend(self.team_column(ui, view, side));
            }
            commands.extend(self.clock_column(middle, view));
        });
        // What runs: the time-out, the suspensions.
        if let Some(t) = sport.game.timeout {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Temps mort {} : {}",
                        sport.team(t.side).name,
                        clock_text(t.clock.value_ms(now), false)
                    ))
                    .size(20.0)
                    .color(WARNING),
                );
                if big(ui, "Fin du temps mort", 32.0).clicked() {
                    commands.push(gesture(MatchAction::TimeoutEnd));
                }
            });
        }
        if !sport.game.suspensions.is_empty() {
            ui.separator();
            ui.label(RichText::new("Exclusions en cours").strong());
            ui.horizontal_wrapped(|ui| {
                for s in &sport.game.suspensions {
                    let team = sport.team(s.side);
                    let who = team
                        .player(s.number)
                        .map(|p| format!("{} {}", s.number, p.last.trim()))
                        .unwrap_or_else(|| format!("n° {}", s.number));
                    ui.group(|ui| {
                        ui.label(format!(
                            "{} · {who} · {}",
                            team.short_name(),
                            clock_text(s.clock.value_ms(now), false)
                        ));
                        let end = icons::named(
                            ui.add(icons::only(Icon::X)),
                            &format!("Fin de l'exclusion {} {}", team.short_name(), s.number),
                            None,
                        );
                        if end.clicked() {
                            commands.push(gesture(MatchAction::SuspensionEnd {
                                side: s.side,
                                number: s.number,
                            }));
                        }
                    });
                }
            });
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.add(icons::button(Icon::Users, "Équipes…")).clicked() {
                self.sport.teams_open = true;
            }
            ui.label(
                RichText::new(format!(
                    "{} · {} × {} min",
                    sport.rules.sport.label(),
                    sport.rules.periods,
                    sport.rules.period_secs / 60
                ))
                .weak(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.sport.confirm_reset {
                    if ui.button("Annuler").clicked() {
                        self.sport.confirm_reset = false;
                    }
                    if ui
                        .button(RichText::new("Oui, remettre à zéro").color(WARNING))
                        .clicked()
                    {
                        commands.push(gesture(MatchAction::Reset));
                        self.sport.confirm_reset = false;
                    }
                    ui.label("Scores, chrono, période, temps morts et exclusions à zéro ?");
                } else if ui
                    .add(icons::button(Icon::RotateCcw, "Nouveau match"))
                    .clicked()
                {
                    self.sport.confirm_reset = true;
                }
            });
        });
        for command in commands {
            self.send(ui, view, command);
        }
    }

    /// A team: its name, its score, +1 / −1, a goal by a player, time-out, suspension.
    fn team_column(&mut self, ui: &mut egui::Ui, view: &View<'_>, side: TeamSide) -> Vec<Command> {
        let sport = &view.state.sport;
        let team = sport.team(side);
        let score = sport.game.score(side);
        let mut out = Vec::new();
        let gesture = |action| Command::Match {
            action,
            at_ns: None,
        };
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                swatch(ui, &team.colour);
                ui.label(RichText::new(&team.name).size(20.0).strong());
            });
            ui.label(RichText::new(score.score.to_string()).size(64.0).strong());
            ui.horizontal(|ui| {
                if big(ui, &format!("+1 {}", team.short_name()), 56.0).clicked() {
                    out.push(gesture(MatchAction::Score {
                        side,
                        delta: 1,
                        scorer: None,
                    }));
                }
                if big(ui, &format!("−1 {}", team.short_name()), 56.0).clicked() {
                    out.push(gesture(MatchAction::Score {
                        side,
                        delta: -1,
                        scorer: None,
                    }));
                }
            });
            if !team.players.is_empty() {
                ui.menu_button(format!("But de… ({})", team.short_name()), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            for p in &team.players {
                                if ui.button(player_label(p)).clicked() {
                                    out.push(gesture(MatchAction::Score {
                                        side,
                                        delta: 1,
                                        scorer: Some(p.number),
                                    }));
                                    ui.close();
                                }
                            }
                        });
                });
            }
            ui.add_space(6.0);
            let rules = &sport.rules;
            if rules.timeout_secs > 0 {
                let left = rules.timeouts.saturating_sub(score.timeouts);
                let text = if rules.timeouts > 0 {
                    format!("Temps mort {} ({left} restant)", team.short_name())
                } else {
                    format!("Temps mort {}", team.short_name())
                };
                if big(ui, &text, 40.0).clicked() {
                    out.push(gesture(MatchAction::Timeout { side }));
                }
            }
            if rules.suspension_secs > 0 {
                let minutes = rules.suspension_secs / 60;
                ui.menu_button(
                    RichText::new(format!("Exclusion {minutes} min {}", team.short_name()))
                        .size(16.0),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for p in &team.players {
                                    if ui.button(player_label(p)).clicked() {
                                        out.push(gesture(MatchAction::Suspension {
                                            side,
                                            number: p.number,
                                        }));
                                        ui.close();
                                    }
                                }
                            });
                        ui.horizontal(|ui| {
                            let number = side.of_mut(&mut self.sport.numbers);
                            let label = ui.label("Numéro");
                            ui.add(egui::TextEdit::singleline(number).desired_width(48.0))
                                .labelled_by(label.id);
                            let parsed = number.trim().parse::<u16>().ok();
                            if ui
                                .add_enabled(parsed.is_some(), egui::Button::new("Exclure"))
                                .clicked()
                                && let Some(n) = parsed
                            {
                                out.push(gesture(MatchAction::Suspension { side, number: n }));
                                number.clear();
                                ui.close();
                            }
                        });
                    },
                );
            }
        });
        out
    }

    /// The match clock, the period.
    fn clock_column(&mut self, ui: &mut egui::Ui, view: &View<'_>) -> Vec<Command> {
        let sport = &view.state.sport;
        let g = &sport.game;
        let mut out = Vec::new();
        let gesture = |action| Command::Match {
            action,
            at_ns: None,
        };
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(sport.rules.period_label(g.period)).size(18.0));
            if sport.rules.period_secs > 0 {
                let ms = g.clock.value_ms(view.stream_ns);
                let text = RichText::new(clock_text(ms, !g.clock.up && ms < 60_000))
                    .size(56.0)
                    .monospace();
                ui.label(if g.clock.running() {
                    text
                } else {
                    text.color(Color32::from_gray(150))
                });
                let (icon, label) = if g.clock.running() {
                    (Icon::Pause, "Arrêter le chrono")
                } else {
                    (Icon::Play, "Lancer le chrono")
                };
                if ui
                    .add(
                        icons::button(icon, RichText::new(label).size(18.0))
                            .min_size(Vec2::new(200.0, 56.0)),
                    )
                    .clicked()
                {
                    out.push(gesture(MatchAction::Clock(ClockAction::Toggle)));
                }
                ui.horizontal(|ui| {
                    for (text, delta_ms) in [("−1 s", -1000), ("+1 s", 1000)] {
                        if big(ui, text, 36.0).clicked() {
                            out.push(gesture(MatchAction::Clock(ClockAction::Adjust {
                                delta_ms,
                            })));
                        }
                    }
                    let entry = &mut self.sport.clock_entry;
                    let r = ui.add(
                        egui::TextEdit::singleline(entry)
                            .hint_text("m:ss")
                            .desired_width(56.0),
                    );
                    if r.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && let Some(ms) = parse_clock(entry)
                    {
                        out.push(gesture(MatchAction::Clock(ClockAction::Value { ms })));
                        entry.clear();
                    }
                    r.on_hover_text("Donner la valeur du chrono (Entrée)");
                });
            }
            ui.horizontal(|ui| {
                let period = |icon, text| {
                    icons::button(icon, RichText::new(text).size(16.0))
                        .min_size(Vec2::new(96.0, 36.0))
                };
                if ui
                    .add(period(Icon::ChevronLeft, "Période précédente"))
                    .clicked()
                {
                    out.push(gesture(MatchAction::Period { forward: false }));
                }
                if ui
                    .add(period(Icon::ChevronRight, "Période suivante"))
                    .clicked()
                {
                    out.push(gesture(MatchAction::Period { forward: true }));
                }
            });
        });
        out
    }

    fn teams_window(&mut self, ui: &egui::Ui, view: &View<'_>) {
        if !self.sport.teams_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Équipes")
            .open(&mut open)
            .collapsible(false)
            .default_width(820.0)
            .show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    let s = &view.state.sport;
                    ui.selectable_value(
                        &mut self.sport.tab,
                        TeamsTab::Home,
                        &s.team(TeamSide::Home).name,
                    );
                    ui.selectable_value(
                        &mut self.sport.tab,
                        TeamsTab::Away,
                        &s.team(TeamSide::Away).name,
                    );
                    ui.selectable_value(&mut self.sport.tab, TeamsTab::Match, "Match et règles");
                });
                ui.separator();
                if let Some(notice) = &self.sport.notice {
                    ui.label(RichText::new(notice).color(WARNING));
                }
                let tallest = (ui.ctx().content_rect().height() - 160.0).max(200.0);
                egui::ScrollArea::vertical()
                    .max_height(tallest)
                    .show(ui, |ui| match self.sport.tab {
                        TeamsTab::Home => self.team_editor(ui, view, TeamSide::Home),
                        TeamsTab::Away => self.team_editor(ui, view, TeamSide::Away),
                        TeamsTab::Match => self.rules_editor(ui, view),
                    });
            });
        if !open {
            self.sport.teams_open = false;
            self.sport.drafts = Default::default();
            self.sport.info = None;
            self.sport.notice = None;
        }
    }

    fn team_editor(&mut self, ui: &mut egui::Ui, view: &View<'_>, side: TeamSide) {
        let current = view.state.sport.team(side);
        let mut team = side
            .of(&self.sport.drafts)
            .clone()
            .unwrap_or_else(|| current.clone());
        // Send now (a field left, a button, a colour), else keep typing.
        let mut commit = false;
        egui::Grid::new(("vma.team", side.index()))
            .num_columns(2)
            .show(ui, |ui| {
                let label = ui.label("Nom de l'équipe");
                let r = ui
                    .add(egui::TextEdit::singleline(&mut team.name).desired_width(280.0))
                    .labelled_by(label.id);
                commit |= r.lost_focus();
                ui.end_row();
                let label = ui.label("Nom court");
                let hint = team.short_name();
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut team.short)
                            .hint_text(hint)
                            .char_limit(5)
                            .desired_width(60.0),
                    )
                    .labelled_by(label.id);
                commit |= r.lost_focus();
                ui.end_row();
                ui.label("Couleurs");
                ui.horizontal(|ui| {
                    for colour in [&mut team.colour, &mut team.colour2] {
                        let mut rgb = hex_rgb(colour);
                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                            *colour = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                            commit = true;
                        }
                    }
                    ui.label(RichText::new("principale, texte").small().weak());
                });
                ui.end_row();
                ui.label("Logo");
                ui.horizontal(|ui| {
                    let name = team
                        .logo
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map_or("aucun".to_owned(), |n| n.to_string_lossy().into_owned());
                    ui.label(name);
                    if ui.button("Choisir…").clicked() {
                        self.sport.file_request = Some(TeamFile::Logo(side));
                    }
                    if team.logo.is_some() && ui.button("Retirer").clicked() {
                        team.logo = None;
                        commit = true;
                    }
                });
                ui.end_row();
                let label = ui.label("Entraîneur");
                let r = ui
                    .add(egui::TextEdit::singleline(&mut team.coach).desired_width(280.0))
                    .labelled_by(label.id);
                commit |= r.lost_focus();
                ui.end_row();
            });
        ui.horizontal(|ui| {
            if ui.button("Importer CSV…").clicked() {
                self.sport.file_request = Some(TeamFile::RosterImport(side));
            }
            if ui.button("Exporter CSV…").clicked() {
                self.sport.file_request = Some(TeamFile::RosterExport(side));
            }
            ui.separator();
            if ui.button("Enregistrer l'équipe…").clicked() {
                self.sport.file_request = Some(TeamFile::Save(side));
            }
            if ui.button("Charger une équipe…").clicked() {
                self.sport.file_request = Some(TeamFile::Load(side));
            }
        });
        ui.add_space(6.0);
        ui.collapsing("Coller depuis un tableur", |ui| {
            ui.label(
                RichText::new(
                    "Une ligne par joueur : numéro, prénom, nom, poste (colonnes d'un tableur \
                     copiées, ou séparées par ; ou ,).",
                )
                .small()
                .weak(),
            );
            ui.add(
                egui::TextEdit::multiline(&mut self.sport.paste)
                    .desired_rows(5)
                    .desired_width(f32::INFINITY)
                    .hint_text("7\tÉlodie\tFaure\tGardienne"),
            );
            ui.horizontal(|ui| {
                let parsed = roster_from_text(&self.sport.paste);
                let ready = !self.sport.paste.trim().is_empty();
                if ui
                    .add_enabled(ready, egui::Button::new("Ajouter ces joueurs"))
                    .clicked()
                {
                    self.paste_roster(&mut team, parsed.clone(), false);
                    commit = true;
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Remplacer l'effectif"))
                    .clicked()
                {
                    self.paste_roster(&mut team, parsed, true);
                    commit = true;
                }
            });
        });
        ui.add_space(8.0);
        ui.label(RichText::new(format!("Effectif ({} joueurs)", team.players.len())).strong());
        let mut remove = None;
        egui::Grid::new(("vma.roster", side.index()))
            .striped(true)
            .num_columns(6)
            .show(ui, |ui| {
                for head in ["N°", "Prénom", "Nom", "Poste", "Photo", ""] {
                    ui.label(RichText::new(head).small().strong());
                }
                ui.end_row();
                for (n, p) in team.players.iter_mut().enumerate() {
                    let r = ui.add(egui::DragValue::new(&mut p.number).range(0..=999));
                    commit |= r.lost_focus() || r.drag_stopped();
                    for (text, width) in [
                        (&mut p.first, 140.0),
                        (&mut p.last, 160.0),
                        (&mut p.position, 110.0),
                    ] {
                        let r = ui.add(egui::TextEdit::singleline(text).desired_width(width));
                        commit |= r.lost_focus();
                    }
                    let photo = if p.photo.is_some() {
                        "Changer…"
                    } else {
                        "Choisir…"
                    };
                    if ui.small_button(photo).clicked() {
                        self.sport.file_request = Some(TeamFile::Photo(side, p.number));
                    }
                    let r = icons::named(
                        ui.add(icons::only(Icon::Trash)),
                        &format!("Retirer le joueur {}", n + 1),
                        None,
                    );
                    if r.clicked() {
                        remove = Some(n);
                    }
                    ui.end_row();
                }
            });
        if let Some(n) = remove
            && n < team.players.len()
        {
            team.players.remove(n);
            commit = true;
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    team.players.len() < vma_engine::MAX_PLAYERS,
                    icons::button(Icon::Plus, "Ajouter un joueur"),
                )
                .clicked()
            {
                let number = team
                    .players
                    .iter()
                    .map(|p| p.number)
                    .max()
                    .map_or(1, |n| n + 1);
                team.players.push(Player {
                    number,
                    ..Player::default()
                });
                commit = true;
            }
            if ui.button("Trier par numéro").clicked() {
                team.players.sort_by_key(|p| p.number);
                commit = true;
            }
        });
        if !team.is_valid() {
            ui.label(
                RichText::new("Équipe incomplète : vérifiez les noms et les couleurs")
                    .color(WARNING),
            );
        }
        let slot = side.of_mut(&mut self.sport.drafts);
        if team == *current {
            *slot = None;
        } else if commit && team.is_valid() {
            *slot = None;
            self.send(ui, view, Command::SetTeam { side, team });
        } else {
            *slot = Some(team);
        }
    }

    fn paste_roster(
        &mut self,
        team: &mut Team,
        parsed: Result<Vec<Player>, String>,
        replace: bool,
    ) {
        match parsed {
            Ok(players) => {
                let count = players.len();
                if replace {
                    team.players = players;
                } else {
                    team.players.extend(players);
                }
                team.players.truncate(vma_engine::MAX_PLAYERS);
                self.sport.paste.clear();
                self.sport.notice = Some(format!("{count} joueur(s) collé(s)"));
            }
            Err(e) => self.sport.notice = Some(format!("Collage illisible : {e}")),
        }
    }

    fn rules_editor(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        let sport = &view.state.sport;
        let mut rules = sport.rules;
        ui.label(RichText::new("Règles").strong());
        egui::Grid::new("vma.match_rules")
            .num_columns(2)
            .show(ui, |ui| {
                let label = ui.label("Sport");
                egui::ComboBox::from_id_salt("vma.sport")
                    .selected_text(rules.sport.label())
                    .show_ui(ui, |ui| {
                        for s in Sport::ALL {
                            if ui.selectable_label(rules.sport == s, s.label()).clicked() {
                                rules = MatchRules::of(s);
                            }
                        }
                    })
                    .response
                    .labelled_by(label.id);
                ui.end_row();
                let label = ui.label("Périodes");
                ui.add(egui::DragValue::new(&mut rules.periods).range(1..=9))
                    .labelled_by(label.id);
                ui.end_row();
                let mut minutes = rules.period_secs / 60;
                let label = ui.label("Durée d'une période (min)");
                if ui
                    .add(egui::DragValue::new(&mut minutes).range(0..=120))
                    .labelled_by(label.id)
                    .changed()
                {
                    rules.period_secs = minutes * 60;
                }
                ui.end_row();
                let mut extra = rules.extra_secs / 60;
                let label = ui.label("Prolongation (min)");
                if ui
                    .add(egui::DragValue::new(&mut extra).range(0..=60))
                    .labelled_by(label.id)
                    .changed()
                {
                    rules.extra_secs = extra * 60;
                }
                ui.end_row();
                ui.label("Chrono");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut rules.clock_up, true, "monte");
                    ui.radio_value(&mut rules.clock_up, false, "descend");
                });
                ui.end_row();
                let mut suspension = rules.suspension_secs / 60;
                let label = ui.label("Exclusion (min, 0 : aucune)");
                if ui
                    .add(egui::DragValue::new(&mut suspension).range(0..=20))
                    .labelled_by(label.id)
                    .changed()
                {
                    rules.suspension_secs = suspension * 60;
                }
                ui.end_row();
                let label = ui.label("Temps mort (s, 0 : aucun)");
                ui.add(egui::DragValue::new(&mut rules.timeout_secs).range(0..=600))
                    .labelled_by(label.id);
                ui.end_row();
                let label = ui.label("Temps morts par équipe");
                ui.add(egui::DragValue::new(&mut rules.timeouts).range(0..=10))
                    .labelled_by(label.id);
                ui.end_row();
            });
        if rules != sport.rules {
            self.send(ui, view, Command::SetMatchRules { rules });
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Présentation du match").strong());
        let mut info = self
            .sport
            .info
            .clone()
            .unwrap_or_else(|| sport.info.clone());
        let mut commit = false;
        egui::Grid::new("vma.match_info")
            .num_columns(2)
            .show(ui, |ui| {
                for (label, text, hint) in [
                    (
                        "Compétition",
                        &mut info.competition,
                        "Nationale 1 · 12e journée",
                    ),
                    ("Lieu", &mut info.venue, "Palais des sports, Besançon"),
                    ("Date", &mut info.date, "samedi 12 décembre"),
                    ("Heure", &mut info.time, "20 h 30"),
                ] {
                    let label = ui.label(label);
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(text)
                                .hint_text(hint)
                                .desired_width(320.0),
                        )
                        .labelled_by(label.id);
                    commit |= r.lost_focus();
                    ui.end_row();
                }
                let label = ui.label("Arbitres et officiels");
                let r = ui
                    .add(
                        egui::TextEdit::multiline(&mut info.officials)
                            .hint_text("une personne par ligne")
                            .desired_rows(3)
                            .desired_width(320.0),
                    )
                    .labelled_by(label.id);
                commit |= r.lost_focus();
                ui.end_row();
            });
        if info == sport.info {
            self.sport.info = None;
        } else if commit {
            self.sport.info = None;
            self.send(ui, view, Command::SetMatchInfo { info });
        } else {
            self.sport.info = Some(info);
        }
    }
}

/// A big button (score, clock, period: tapped in a hurry).
fn big(ui: &mut egui::Ui, text: &str, height: f32) -> egui::Response {
    ui.add(egui::Button::new(RichText::new(text).size(18.0)).min_size(Vec2::new(96.0, height)))
}

fn swatch(ui: &mut egui::Ui, colour: &str) {
    let [r, g, b] = hex_rgb(colour);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 3.0, Color32::from_rgb(r, g, b));
}

fn player_label(p: &Player) -> String {
    let name = p.name();
    if name.is_empty() {
        format!("{}", p.number)
    } else {
        format!("{} · {name}", p.number)
    }
}

fn hex_rgb(text: &str) -> [u8; 3] {
    let hex = text.trim().trim_start_matches('#');
    let byte = |at: usize| {
        hex.get(at..at + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .unwrap_or(0)
    };
    [byte(0), byte(2), byte(4)]
}

/// `mm:ss`, or `m:ss.d` under a minute when `tenths`.
pub(crate) fn clock_text(ms: u32, tenths: bool) -> String {
    let s = ms / 1000;
    if tenths {
        format!("{}:{:02}.{}", s / 60, s % 60, (ms % 1000) / 100)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// `m:ss`, `mm:ss` or seconds.
fn parse_clock(text: &str) -> Option<u32> {
    let text = text.trim();
    let ms = match text.split_once(':') {
        Some((m, s)) => {
            let m: u32 = m.trim().parse().ok()?;
            let s: u32 = s.trim().parse().ok()?;
            (s < 60).then_some((m * 60 + s) * 1000)?
        }
        None => text.parse::<u32>().ok()? * 1000,
    };
    (ms <= vma_engine::MAX_CLOCK_MS).then_some(ms)
}

fn read_team(path: &Path) -> Result<Team, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let body: TeamFileBody = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if body.format != TEAM_FORMAT {
        return Err(format!("pas un fichier d'équipe ({})", body.format));
    }
    if body.version > TEAM_VERSION {
        return Err("fichier d'une version plus récente de VMA".into());
    }
    if !body.team.is_valid() {
        return Err("équipe invalide".into());
    }
    Ok(body.team)
}

/// The roster as CSV (`;`, as French spreadsheets read it).
pub(crate) fn roster_to_csv(players: &[Player]) -> String {
    let mut out = csv::WriterBuilder::new()
        .delimiter(b';')
        .from_writer(Vec::new());
    let _ = out.write_record(["Numéro", "Prénom", "Nom", "Poste", "Photo"]);
    for p in players {
        let photo = p
            .photo
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let _ = out.write_record([
            p.number.to_string().as_str(),
            &p.first,
            &p.last,
            &p.position,
            &photo,
        ]);
    }
    out.into_inner()
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default()
}

/// Players from lines of a spreadsheet or a CSV file: number, first name, last name, position,
/// photo (separated by tabs, `;` or `,`); a first line without a number is a header.
pub(crate) fn roster_from_text(text: &str) -> Result<Vec<Player>, String> {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let delimiter = b"\t;,"
        .iter()
        .copied()
        .max_by_key(|d| first.bytes().filter(|b| b == d).count())
        .unwrap_or(b'\t');
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let mut players = Vec::new();
    for (n, record) in reader.records().enumerate() {
        let record = record.map_err(|e| e.to_string())?;
        let cell = |k: usize| record.get(k).unwrap_or("").to_owned();
        let number = cell(0).trim_start_matches('#').parse::<u16>();
        let Ok(number) = number else {
            if n == 0 || record.iter().all(str::is_empty) {
                continue;
            }
            return Err(format!("ligne {} : numéro {:?}", n + 1, cell(0)));
        };
        let photo = cell(4);
        players.push(Player {
            number,
            first: cell(1),
            last: cell(2),
            position: cell(3),
            photo: (!photo.is_empty()).then(|| photo.into()),
        });
    }
    if players.len() > vma_engine::MAX_PLAYERS {
        return Err(format!("plus de {} joueurs", vma_engine::MAX_PLAYERS));
    }
    Ok(players)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn a_roster_is_pasted_from_a_spreadsheet_and_goes_to_csv_and_back() {
        let sheet = "N°\tPrénom\tNom\tPoste\n7\tÉlodie\tFaure\tGardienne\n10\tZoë\tMartin\n";
        let players = roster_from_text(sheet).unwrap();
        assert_eq!(players.len(), 2, "the header skipped");
        assert_eq!(players[0].name(), "Élodie Faure");
        assert_eq!(players[1].position, "");
        let csv = roster_to_csv(&players);
        assert!(csv.starts_with("Numéro;Prénom;Nom;Poste;Photo"), "{csv}");
        assert_eq!(roster_from_text(&csv).unwrap(), players);
        assert_eq!(roster_from_text("3, Léa, Roux").unwrap()[0].last, "Roux");
        assert!(
            roster_from_text("7;a;b\nx;c;d").is_err(),
            "a number is a number"
        );
    }

    #[test]
    fn clocks_are_written_and_read() {
        assert_eq!(clock_text(1_799_999, false), "29:59");
        assert_eq!(clock_text(9_450, true), "0:09.4");
        assert_eq!(parse_clock("12:05"), Some(725_000));
        assert_eq!(parse_clock("90"), Some(90_000));
        assert_eq!(parse_clock("1:75"), None);
    }

    #[test]
    fn a_team_file_is_written_and_read() {
        let dir = std::env::temp_dir().join(format!("vma-team-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("besancon.vma-equipe");
        let mut team = Team::of(TeamSide::Home);
        team.name = "Besançon".into();
        let body = TeamFileBody {
            format: TEAM_FORMAT.into(),
            version: TEAM_VERSION,
            team: team.clone(),
        };
        std::fs::write(&path, serde_json::to_string(&body).unwrap()).unwrap();
        assert_eq!(read_team(&path).unwrap(), team);
        std::fs::write(&path, r#"{"format":"autre","version":1,"team":{}}"#).unwrap();
        assert!(read_team(&path).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
