//! Keyboard shortcuts (Phase 5, `docs/specs/raccourcis.md`): what a pressed key runs, and the
//! « Raccourcis clavier » window that edits them. A shortcut is a call of the compat API
//! (`vma_api::compat::catalogue`): the same functions as the API, run by the same code.
//! Global shortcuts are the window's (kept in `settings.json` by the caller); the project's
//! own (« local ») are the engine's (`Command::SetShortcuts`) and win on the same keys.

use std::path::Path;

use egui::{Key, RichText};
use serde::{Deserialize, Serialize};
use vma_api::compat::CompatError;
use vma_api::compat::catalogue::{self, Arg, Category, FunctionInfo};
use vma_engine::{Command, CommandSender, Shortcut, ShortcutInput, State};

use super::{Switcher, View, WARNING};

/// Which list the window edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Scope {
    #[default]
    Global,
    Project,
}

/// The file the window asked for (« Exporter… », « Importer… »).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutsFile {
    Export,
    Import,
}

/// The shortcut being added or changed.
#[derive(Debug, Clone)]
struct Draft {
    /// Its place in the list; `None`: a new one.
    index: Option<usize>,
    shortcut: Shortcut,
}

#[derive(Debug, Default)]
pub(super) struct ShortcutsUi {
    pub(super) open: bool,
    scope: Scope,
    draft: Option<Draft>,
    /// « Trouver… » waits for a key.
    capturing: bool,
    file_request: Option<ShortcutsFile>,
}

/// A file of exported shortcuts.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShortcutsFileContent {
    format: String,
    version: u32,
    shortcuts: Vec<Shortcut>,
}

const FILE_FORMAT: &str = "vma-raccourcis";
const FILE_VERSION: u32 = 1;

/// What the list's buttons asked for.
enum RowAction {
    Edit(usize),
    Up(usize),
    Down(usize),
    Delete(usize),
}

impl Switcher {
    /// The global shortcuts, as `settings.json` keeps them (a first start: VMA's own).
    pub fn set_global_shortcuts(&mut self, shortcuts: Vec<Shortcut>) {
        self.global_shortcuts = shortcuts;
        self.global_shortcuts_changed = false;
    }

    /// The global shortcuts once the operator changed them, for `settings.json`.
    pub fn take_global_shortcuts(&mut self) -> Option<Vec<Shortcut>> {
        std::mem::take(&mut self.global_shortcuts_changed).then(|| self.global_shortcuts.clone())
    }

    /// The file asked for by « Exporter… » or « Importer… », once.
    pub fn take_shortcuts_file_request(&mut self) -> Option<ShortcutsFile> {
        self.shortcuts_ui.file_request.take()
    }

    /// The file chosen: the list shown is written to it, or the shortcuts it holds are added
    /// to that list, replacing those on the same keys (as a template is applied).
    pub fn set_shortcuts_file(
        &mut self,
        which: ShortcutsFile,
        path: &Path,
        state: &State,
        commands: &CommandSender,
    ) {
        let text = match which {
            ShortcutsFile::Export => {
                let content = ShortcutsFileContent {
                    format: FILE_FORMAT.to_owned(),
                    version: FILE_VERSION,
                    shortcuts: self.shortcut_list(state),
                };
                let written = serde_json::to_vec_pretty(&content)
                    .map_err(std::io::Error::other)
                    .and_then(|bytes| std::fs::write(path, bytes));
                match written {
                    Ok(()) => format!("Raccourcis exportés : {}", path.display()),
                    Err(e) => format!("Raccourcis non exportés : {e}"),
                }
            }
            ShortcutsFile::Import => match read_shortcuts_file(path) {
                Ok(imported) => {
                    let count = imported.len();
                    let mut list = self.shortcut_list(state);
                    list.retain(|s| !imported.iter().any(|i| i.same_keys(s)));
                    list.extend(imported);
                    self.commit_shortcuts(list, commands);
                    format!("{count} raccourci(s) importé(s)")
                }
                Err(e) => format!("Raccourcis non importés : {e}"),
            },
        };
        self.message = Some((text, self.last_time));
    }

    /// Runs the shortcuts of the keys pressed in this frame: the project's on a key, else the
    /// global ones; several in their order. Not while a text is typed or a key is captured;
    /// a key held down runs once.
    pub(super) fn shortcuts(&mut self, ui: &egui::Ui, view: &View<'_>) {
        if ui.ctx().egui_wants_keyboard_input() || self.shortcuts_ui.capturing {
            return;
        }
        let pressed: Vec<(Key, egui::Modifiers)> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        for (key, modifiers) in pressed {
            let pressed = keys_of(key, modifiers);
            let local: Vec<&Shortcut> = view
                .state
                .shortcuts
                .iter()
                .filter(|s| s.same_keys(&pressed))
                .collect();
            let run: Vec<Shortcut> = if local.is_empty() {
                self.global_shortcuts
                    .iter()
                    .filter(|s| s.same_keys(&pressed))
                    .cloned()
                    .collect()
            } else {
                local.into_iter().cloned().collect()
            };
            for shortcut in run {
                self.run_shortcut(ui, view, &shortcut);
            }
        }
    }

    fn run_shortcut(&mut self, ui: &egui::Ui, view: &View<'_>, shortcut: &Shortcut) {
        match catalogue::resolve_shortcut(shortcut, view.state) {
            Ok(commands) => {
                for command in commands {
                    if let Command::Transition { button } = command {
                        self.active_button = Some(button);
                    }
                    self.send(ui, view, command);
                }
            }
            // Nothing at that number: nothing to do (as the keys 1–9 always did).
            Err(CompatError::NoInput(_))
                if matches!(shortcut.input, Some(ShortcutInput::Number(_))) => {}
            Err(e) => {
                self.message = Some((
                    format!("Raccourci {} : {e}", shortcut.keys_label()),
                    ui.input(|i| i.time),
                ));
            }
        }
    }

    /// The list shown in the window.
    fn shortcut_list(&self, state: &State) -> Vec<Shortcut> {
        match self.shortcuts_ui.scope {
            Scope::Global => self.global_shortcuts.clone(),
            Scope::Project => state.shortcuts.clone(),
        }
    }

    /// The list shown, changed.
    fn commit_shortcuts(&mut self, list: Vec<Shortcut>, commands: &CommandSender) {
        match self.shortcuts_ui.scope {
            Scope::Global => {
                self.global_shortcuts = list;
                self.global_shortcuts_changed = true;
            }
            Scope::Project => {
                if let Err(e) = commands.send(
                    vma_engine::Source::Ui,
                    Command::SetShortcuts { shortcuts: list },
                ) {
                    self.message = Some((format!("Raccourcis non changés : {e}"), self.last_time));
                }
            }
        }
    }

    pub(super) fn shortcuts_window(&mut self, ui: &egui::Ui, view: &View<'_>) {
        if !self.shortcuts_ui.open {
            return;
        }
        let mut open = true;
        egui::Window::new("Raccourcis clavier")
            .open(&mut open)
            .collapsible(false)
            .default_width(820.0)
            .show(ui.ctx(), |ui| {
                let tallest = (ui.ctx().content_rect().height() - 120.0).max(200.0);
                egui::ScrollArea::vertical()
                    .max_height(tallest)
                    .show(ui, |ui| self.shortcuts_content(ui, view));
            });
        if !open {
            self.shortcuts_ui = ShortcutsUi::default();
        }
    }

    fn shortcuts_content(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        let state = view.state;
        ui.horizontal(|ui| {
            let before = self.shortcuts_ui.scope;
            ui.radio_value(
                &mut self.shortcuts_ui.scope,
                Scope::Global,
                "Globaux (gardés sur cette machine)",
            );
            ui.radio_value(
                &mut self.shortcuts_ui.scope,
                Scope::Project,
                "Du projet (enregistrés avec lui)",
            );
            if self.shortcuts_ui.scope != before {
                self.shortcuts_ui.draft = None;
                self.shortcuts_ui.capturing = false;
            }
        });
        ui.label(
            RichText::new(
                "Plusieurs fonctions sur une touche partent dans l'ordre de la liste. Un raccourci \
                 du projet l'emporte sur un raccourci global de la même touche. Rien ne part \
                 pendant la saisie d'un texte.",
            )
            .small()
            .weak(),
        );
        ui.separator();

        let list = self.shortcut_list(state);
        let mut action = None;
        if list.is_empty() {
            ui.label(RichText::new("Aucun raccourci").weak());
        }
        egui::Grid::new("vma.shortcuts")
            .striped(true)
            .num_columns(5)
            .show(ui, |ui| {
                for (i, shortcut) in list.iter().enumerate() {
                    ui.label(RichText::new(shortcut.keys_label()).strong());
                    let function = catalogue::function(&shortcut.function);
                    ui.label(function.map_or_else(
                        || shortcut.function.clone(),
                        |f| format!("{} ({})", f.label, f.name),
                    ));
                    ui.label(describe_target(shortcut, state));
                    let overridden = self.shortcuts_ui.scope == Scope::Global
                        && state.shortcuts.iter().any(|s| s.same_keys(shortcut));
                    ui.horizontal(|ui| {
                        if overridden {
                            ui.label(
                                RichText::new("remplacé par un raccourci du projet").color(WARNING),
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Modifier").clicked() {
                            action = Some(RowAction::Edit(i));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("Monter")).clicked() {
                            action = Some(RowAction::Up(i));
                        }
                        if ui
                            .add_enabled(i + 1 < list.len(), egui::Button::new("Descendre"))
                            .clicked()
                        {
                            action = Some(RowAction::Down(i));
                        }
                        if ui.button("Supprimer").clicked() {
                            action = Some(RowAction::Delete(i));
                        }
                    });
                    ui.end_row();
                }
            });
        if let Some(action) = action {
            let mut list = list.clone();
            match action {
                RowAction::Edit(i) => {
                    if let Some(shortcut) = list.get(i) {
                        self.shortcuts_ui.draft = Some(Draft {
                            index: Some(i),
                            shortcut: shortcut.clone(),
                        });
                    }
                }
                RowAction::Up(i) if i > 0 => {
                    list.swap(i - 1, i);
                    self.commit_shortcuts(list, view.commands);
                }
                RowAction::Down(i) if i + 1 < list.len() => {
                    list.swap(i, i + 1);
                    self.commit_shortcuts(list, view.commands);
                }
                RowAction::Delete(i) if i < list.len() => {
                    list.remove(i);
                    self.shortcuts_ui.draft = None;
                    self.commit_shortcuts(list, view.commands);
                }
                _ => {}
            }
        }

        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Ajouter un raccourci").clicked() {
                self.shortcuts_ui.draft = Some(Draft {
                    index: None,
                    shortcut: Shortcut {
                        key: String::new(),
                        ctrl: false,
                        shift: false,
                        alt: false,
                        function: "Cut".to_owned(),
                        input: None,
                        value: None,
                        duration_ms: None,
                        selected: None,
                        ..Default::default()
                    },
                });
                self.shortcuts_ui.capturing = false;
            }
            if ui.button("Exporter…").clicked() {
                self.shortcuts_ui.file_request = Some(ShortcutsFile::Export);
            }
            if ui
                .button("Importer…")
                .on_hover_text("Remplace les raccourcis des mêmes touches")
                .clicked()
            {
                self.shortcuts_ui.file_request = Some(ShortcutsFile::Import);
            }
            if self.shortcuts_ui.scope == Scope::Global
                && ui
                    .button("Raccourcis de départ")
                    .on_hover_text("1 à 9 : Preview ; Espace : Cut ; Entrée : transition 1")
                    .clicked()
            {
                self.commit_shortcuts(vma_engine::default_shortcuts(), view.commands);
                self.shortcuts_ui.draft = None;
            }
        });

        if self.shortcuts_ui.draft.is_some() {
            ui.separator();
            self.shortcut_editor(ui, view, &list);
        }
    }

    /// The form of the shortcut being added or changed.
    fn shortcut_editor(&mut self, ui: &mut egui::Ui, view: &View<'_>, list: &[Shortcut]) {
        let state = view.state;
        let Some(mut draft) = self.shortcuts_ui.draft.take() else {
            return;
        };
        let new = draft.index.is_none();
        ui.label(
            RichText::new(if new {
                "Nouveau raccourci"
            } else {
                "Modifier le raccourci"
            })
            .strong(),
        );

        // The key.
        if self.shortcuts_ui.capturing {
            let pressed = ui.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            match pressed {
                Some((Key::Escape, _)) => self.shortcuts_ui.capturing = false,
                Some((key, modifiers)) => {
                    let keys = keys_of(key, modifiers);
                    draft.shortcut.key = keys.key;
                    draft.shortcut.ctrl = keys.ctrl;
                    draft.shortcut.shift = keys.shift;
                    draft.shortcut.alt = keys.alt;
                    self.shortcuts_ui.capturing = false;
                }
                None => {}
            }
        }
        ui.horizontal(|ui| {
            ui.label("Touche");
            if self.shortcuts_ui.capturing {
                ui.label(
                    RichText::new(
                        "Appuyez sur la touche (avec Ctrl, Maj, Alt si voulu) ; Échap : annuler",
                    )
                    .color(WARNING),
                );
            } else if draft.shortcut.key.is_empty() {
                ui.label(RichText::new("aucune").weak());
            } else {
                ui.label(RichText::new(draft.shortcut.keys_label()).strong());
            }
            if ui.button("Trouver…").clicked() {
                self.shortcuts_ui.capturing = true;
            }
        });
        let others: Vec<String> = list
            .iter()
            .enumerate()
            .filter(|(i, s)| Some(*i) != draft.index && s.same_keys(&draft.shortcut))
            .map(|(_, s)| s.function.clone())
            .collect();
        if !draft.shortcut.key.is_empty() && !others.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Touche déjà utilisée par : {} (les fonctions partiront dans l'ordre de la liste)",
                    others.join(", ")
                ))
                .small()
                .color(WARNING),
            );
        }

        // The function.
        let current = catalogue::function(&draft.shortcut.function);
        ui.horizontal(|ui| {
            egui::ComboBox::from_label("Fonction")
                .selected_text(current.map_or_else(
                    || draft.shortcut.function.clone(),
                    |f| format!("{} ({})", f.label, f.name),
                ))
                .width(420.0)
                .height(420.0)
                .show_ui(ui, |ui| {
                    for category in Category::ALL {
                        ui.label(RichText::new(category.label()).strong());
                        for f in catalogue::functions()
                            .iter()
                            .filter(|f| f.category == category)
                        {
                            let chosen = f.name == draft.shortcut.function;
                            if ui
                                .selectable_label(chosen, format!("{} ({})", f.label, f.name))
                                .clicked()
                                && !chosen
                            {
                                draft.shortcut.function = f.name.clone();
                                fit_to_function(&mut draft.shortcut, f, state);
                            }
                        }
                    }
                });
        });
        let function = catalogue::function(&draft.shortcut.function);

        // Its parameters.
        if let Some(f) = function {
            if f.input != Arg::No {
                input_choice(ui, &mut draft.shortcut, f, state);
            }
            if f.selected && f.category == catalogue::Category::Match {
                team_choice(ui, &mut draft.shortcut);
            } else if f.selected {
                field_choice(ui, &mut draft.shortcut, state);
            }
            if f.value != Arg::No {
                ui.horizontal(|ui| {
                    let label = ui.label("Valeur");
                    let mut text = draft.shortcut.value.clone().unwrap_or_default();
                    ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text(f.example)
                            .desired_width(160.0),
                    )
                    .labelled_by(label.id);
                    ui.label(RichText::new(f.value_hint).small().weak());
                    draft.shortcut.value = (!text.is_empty()).then_some(text);
                });
            }
            if f.duration {
                ui.horizontal(|ui| {
                    let mut set = draft.shortcut.duration_ms.is_some();
                    ui.checkbox(&mut set, "Durée");
                    let mut ms = draft.shortcut.duration_ms.unwrap_or(1000);
                    ui.add_enabled(
                        set,
                        egui::DragValue::new(&mut ms)
                            .range(0..=vma_engine::MAX_TRANSITION_MS)
                            .speed(10)
                            .suffix(" ms"),
                    );
                    if !set {
                        ui.label(RichText::new("celle du bouton 1").small().weak());
                    }
                    draft.shortcut.duration_ms = set.then_some(ms);
                });
            }
        }
        // A button of the web controller (Phase 8C).
        ui.horizontal(|ui| {
            ui.checkbox(&mut draft.shortcut.web, "Montrer dans le contrôleur web");
            if draft.shortcut.web {
                let label = ui.label("Titre");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.shortcut.title)
                        .hint_text(draft.shortcut.function.clone())
                        .desired_width(140.0),
                )
                .labelled_by(label.id);
                let mut on = !draft.shortcut.colour.is_empty();
                ui.checkbox(&mut on, "Couleur");
                if on {
                    let hex = draft.shortcut.colour.trim_start_matches('#');
                    let byte = |at: usize| {
                        hex.get(at..at + 2)
                            .and_then(|h| u8::from_str_radix(h, 16).ok())
                            .unwrap_or(60)
                    };
                    let mut rgb = [byte(0), byte(2), byte(4)];
                    ui.color_edit_button_srgb(&mut rgb);
                    draft.shortcut.colour = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                } else {
                    draft.shortcut.colour.clear();
                }
                if draft.shortcut.input.is_some() {
                    ui.checkbox(&mut draft.shortcut.thumbnail, "Vignette de l'input");
                }
            }
        });

        let problem = if draft.shortcut.key.is_empty() && !draft.shortcut.web {
            Some("Choisissez une touche (« Trouver… »)".to_owned())
        } else {
            function.and_then(|f| missing_parameter(&draft.shortcut, f))
        };
        if let Some(problem) = &problem {
            ui.label(RichText::new(problem).small().color(WARNING));
        }
        let mut keep = true;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    problem.is_none(),
                    egui::Button::new("Enregistrer le raccourci"),
                )
                .clicked()
            {
                let mut list = list.to_vec();
                match draft.index.filter(|i| *i < list.len()) {
                    Some(i) => {
                        if let Some(slot) = list.get_mut(i) {
                            *slot = draft.shortcut.clone();
                        }
                    }
                    None => list.push(draft.shortcut.clone()),
                }
                self.commit_shortcuts(list, view.commands);
                keep = false;
            }
            if ui.button("Annuler").clicked() {
                keep = false;
            }
        });
        if keep {
            self.shortcuts_ui.draft = Some(draft);
        } else {
            self.shortcuts_ui.capturing = false;
        }
    }
}

/// The keys of an egui key event, as a shortcut keeps them (Ctrl: Ctrl, or the command key
/// of macOS).
fn keys_of(key: Key, modifiers: egui::Modifiers) -> Shortcut {
    Shortcut {
        key: key.name().to_owned(),
        ctrl: modifiers.ctrl || modifiers.command,
        shift: modifiers.shift,
        alt: modifiers.alt,
        function: String::new(),
        input: None,
        value: None,
        duration_ms: None,
        selected: None,
        ..Default::default()
    }
}

/// The input and value of a shortcut as the list shows them.
fn describe_target(shortcut: &Shortcut, state: &State) -> String {
    let input = match shortcut.input {
        Some(ShortcutInput::Key(key)) => state
            .inputs
            .iter()
            .find(|i| i.key == key)
            .map(|i| format!("{} {}", state.number(i.id).unwrap_or(0), i.name))
            .unwrap_or_else(|| "input absent".to_owned()),
        Some(ShortcutInput::Number(n)) => format!("input n° {n}"),
        None => String::new(),
    };
    let mut parts = vec![input];
    if let Some(field) = &shortcut.selected {
        parts.push(format!("champ {field}"));
    }
    if let Some(value) = &shortcut.value {
        parts.push(format!("valeur {value}"));
    }
    if let Some(ms) = shortcut.duration_ms {
        parts.push(format!("{ms} ms"));
    }
    parts.retain(|p| !p.is_empty());
    parts.join(", ")
}

/// A function just chosen: the parameters it does not read are dropped, a required input
/// starts at the Preview's.
fn fit_to_function(shortcut: &mut Shortcut, f: &FunctionInfo, state: &State) {
    if f.input == Arg::No {
        shortcut.input = None;
    } else if f.input == Arg::Required && shortcut.input.is_none() {
        shortcut.input = state
            .preview
            .or_else(|| state.inputs.first().map(|i| i.id))
            .and_then(|id| state.input(id))
            .map(|i| ShortcutInput::Key(i.key));
    }
    if f.value == Arg::No {
        shortcut.value = None;
    }
    if !f.duration {
        shortcut.duration_ms = None;
    }
    if !f.selected {
        shortcut.selected = None;
    }
}

/// The field (or clock) of a title function: chosen among the title's when its input is a
/// laid-out title, else typed; empty: the first field of the right kind.
fn field_choice(ui: &mut egui::Ui, shortcut: &mut Shortcut, state: &State) {
    let fields: Vec<String> = match shortcut.input {
        Some(ShortcutInput::Key(key)) => state
            .inputs
            .iter()
            .find(|i| i.key == key)
            .and_then(|i| i.title.as_ref())
            .map(|t| t.template.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    ui.horizontal(|ui| {
        let label = ui.label("Champ");
        let mut text = shortcut.selected.clone().unwrap_or_default();
        if fields.is_empty() {
            ui.add(
                egui::TextEdit::singleline(&mut text)
                    .hint_text("Nom")
                    .desired_width(160.0),
            )
            .labelled_by(label.id);
        } else {
            let shown = if text.is_empty() {
                "le premier".to_owned()
            } else {
                text.clone()
            };
            egui::ComboBox::from_id_salt("vma.shortcut_field")
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(text.is_empty(), "le premier").clicked() {
                        text.clear();
                    }
                    for name in &fields {
                        if ui.selectable_label(text == *name, name).clicked() {
                            text.clone_from(name);
                        }
                    }
                })
                .response
                .labelled_by(label.id);
        }
        ui.label(
            RichText::new("champ du titre (chronos : Chrono1…) ; vide : le premier")
                .small()
                .weak(),
        );
        shortcut.selected = (!text.trim().is_empty()).then(|| text.trim().to_owned());
    });
}

/// The team of a match function (Phase 8B): `Home` or `Away`.
fn team_choice(ui: &mut egui::Ui, shortcut: &mut Shortcut) {
    ui.horizontal(|ui| {
        let label = ui.label("Équipe");
        let current = shortcut
            .selected
            .as_deref()
            .and_then(vma_engine::TeamSide::parse)
            .unwrap_or(vma_engine::TeamSide::Home);
        let mut chosen = current;
        egui::ComboBox::from_id_salt("vma.shortcut_team")
            .selected_text(current.label())
            .show_ui(ui, |ui| {
                for side in vma_engine::TeamSide::ALL {
                    ui.selectable_value(&mut chosen, side, side.label());
                }
            })
            .response
            .labelled_by(label.id);
        shortcut.selected = Some(
            match chosen {
                vma_engine::TeamSide::Home => "Home",
                vma_engine::TeamSide::Away => "Away",
            }
            .to_owned(),
        );
    });
}

/// What the function needs and the shortcut does not give.
fn missing_parameter(shortcut: &Shortcut, f: &FunctionInfo) -> Option<String> {
    if f.input == Arg::Required && shortcut.input.is_none() {
        return Some("Cette fonction vise un input : choisissez-le".to_owned());
    }
    if f.value == Arg::Required && shortcut.value.is_none() {
        return Some(format!("Cette fonction lit une valeur ({})", f.value_hint));
    }
    None
}

/// The input of a shortcut: one of the show's (by its key), « suivre le numéro », or none
/// when the function may go without.
fn input_choice(ui: &mut egui::Ui, shortcut: &mut Shortcut, f: &FunctionInfo, state: &State) {
    ui.horizontal(|ui| {
        let selected = match shortcut.input {
            Some(ShortcutInput::Key(key)) => state
                .inputs
                .iter()
                .find(|i| i.key == key)
                .map(|i| format!("{} {}", state.number(i.id).unwrap_or(0), i.name))
                .unwrap_or_else(|| "input absent".to_owned()),
            Some(ShortcutInput::Number(n)) => format!("n° {n}"),
            None if f.input == Arg::Optional => {
                "Aucun (la Preview, ou ce que la fonction prend)".to_owned()
            }
            None => "à choisir".to_owned(),
        };
        egui::ComboBox::from_label("Input")
            .selected_text(selected)
            .width(260.0)
            .show_ui(ui, |ui| {
                if f.input == Arg::Optional
                    && ui
                        .selectable_label(shortcut.input.is_none(), "Aucun")
                        .clicked()
                {
                    shortcut.input = None;
                }
                for (n, input) in state.inputs.iter().enumerate() {
                    let target = match shortcut.input {
                        Some(ShortcutInput::Number(_)) => {
                            ShortcutInput::Number(u32::try_from(n + 1).unwrap_or(u32::MAX))
                        }
                        _ => ShortcutInput::Key(input.key),
                    };
                    let chosen = shortcut.input == Some(target);
                    if ui
                        .selectable_label(chosen, format!("{} {}", n + 1, input.name))
                        .clicked()
                    {
                        shortcut.input = Some(target);
                    }
                }
            });
        let mut by_number = matches!(shortcut.input, Some(ShortcutInput::Number(_)));
        if ui
            .checkbox(&mut by_number, "Suivre le numéro")
            .on_hover_text(
                "Coché : vise l'input qui porte ce numéro, quel qu'il soit. Décoché : vise cet \
                 input, même s'il change de place.",
            )
            .changed()
        {
            shortcut.input = match shortcut.input {
                Some(ShortcutInput::Key(key)) if by_number => state
                    .inputs
                    .iter()
                    .position(|i| i.key == key)
                    .and_then(|p| u32::try_from(p + 1).ok())
                    .map(ShortcutInput::Number),
                Some(ShortcutInput::Number(n)) if !by_number => usize::try_from(n)
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|p| state.inputs.get(p))
                    .map(|i| ShortcutInput::Key(i.key)),
                other => other,
            };
        }
    });
}

/// The shortcuts of an exported file.
fn read_shortcuts_file(path: &Path) -> Result<Vec<Shortcut>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let content: ShortcutsFileContent =
        serde_json::from_str(&text).map_err(|e| format!("fichier illisible ({e})"))?;
    if content.format != FILE_FORMAT {
        return Err("ce n'est pas un fichier de raccourcis de VMA".to_owned());
    }
    if content.version > FILE_VERSION {
        return Err(format!(
            "fichier d'une version plus récente de VMA ({})",
            content.version
        ));
    }
    if content.shortcuts.len() > vma_engine::MAX_SHORTCUTS
        || !content.shortcuts.iter().all(Shortcut::is_valid)
    {
        return Err("raccourcis mal formés".to_owned());
    }
    Ok(content.shortcuts)
}
