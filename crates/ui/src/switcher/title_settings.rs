//! Native titles in the switcher (Phase 8A step 6): « Ajouter → Titre » (VMA's templates,
//! those of the operator's folder, any file), and a title's settings: its fields, typed live
//! or sent by « Mettre à jour »; its presets (saved, recalled, imported and exported in CSV);
//! its data source (step 8: a file or an address, a column per field, the row, its
//! advance); its clocks; its entry and exit; its size and position; what could not be drawn.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::RichText;
use vma_core::InputId;
use vma_engine::{
    ClockAction, Command, CommandSender, DataFormat, DataLocation, InputSpec, InputState, Source,
    State, TitleMotion, TitlePosition, TitlePreset, TitleSource, TitleState, TitleTemplate,
    valid_field_name,
};
use vma_titles::template::{FieldKind, parse_colour};

use super::icons::{self, Icon};
use super::{Switcher, View, WARNING};

/// A file to choose in the dialog for a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleFile {
    /// A template file: a new title.
    Template,
    /// The picture of an image field.
    Image { input: InputId, field: String },
    /// Presets to read (CSV) into a title.
    PresetsImport(InputId),
    /// A title's presets to write (CSV).
    PresetsExport(InputId),
    /// The file a title's data source reads.
    DataFile(InputId),
}

/// How often the operator's folder of templates is listed again while the menu is open.
const FOLDER_REFRESH: Duration = Duration::from_secs(2);

/// The column of a preset's name in a CSV file.
const PRESET_COLUMN: &str = "Préréglage";

/// What the title settings keep between frames.
#[derive(Debug, Default)]
pub(super) struct TitleUi {
    /// The title the edits belong to.
    input: Option<InputId>,
    /// Values typed and not sent yet (« Mettre à jour »), or being typed (live).
    edits: BTreeMap<String, String>,
    /// « En direct » unchecked: edits wait for « Mettre à jour ».
    deferred: bool,
    /// The name of the next preset saved.
    preset_name: String,
    /// Durations being typed, per clock (`m:ss`).
    clock_entry: BTreeMap<u8, String>,
    notice: Option<String>,
    file_request: Option<TitleFile>,
    /// The operator's templates, and when they were listed.
    folder: Option<(Instant, Vec<PathBuf>)>,
    /// VMA's templates: key, name, a sport one.
    builtins: Vec<(&'static str, String, bool)>,
    /// The address being typed for a data source.
    source_url: String,
    /// A data source's sheet and XML path being typed (sent when the field is left).
    source_sheet: Option<String>,
    source_path: Option<String>,
}

impl Switcher {
    /// A file to choose in the dialog for a title, once.
    pub fn take_title_file_request(&mut self) -> Option<TitleFile> {
        self.titles_ui.file_request.take()
    }

    /// Uses a file chosen in the dialog: a template becomes a title, a picture goes into its
    /// field, presets are read or written.
    pub fn set_title_file(
        &mut self,
        which: TitleFile,
        path: &Path,
        state: &State,
        commands: &CommandSender,
    ) {
        let send = |command: Command| {
            if let Err(e) = commands.send(Source::Ui, command) {
                tracing::warn!(error = %e, "title command not sent");
            }
        };
        match which {
            TitleFile::Template => send(Command::AddInput {
                spec: InputSpec::Title {
                    template: TitleTemplate::File(path.to_path_buf()),
                },
                name: None,
            }),
            TitleFile::Image { input, field } => send(Command::SetTitleFields {
                input,
                fields: vec![(field, path.display().to_string())],
            }),
            TitleFile::PresetsImport(input) => {
                let read = std::fs::read_to_string(path)
                    .map_err(|e| e.to_string())
                    .and_then(|text| presets_from_csv(&text));
                self.titles_ui.notice = Some(match read {
                    Ok(presets) => {
                        let count = presets.len();
                        send(Command::SetTitlePresets {
                            input,
                            presets,
                            selected: None,
                        });
                        format!("{count} préréglage(s) importé(s)")
                    }
                    Err(e) => format!("Préréglages non importés : {e}"),
                });
            }
            TitleFile::DataFile(input) => {
                let current = state
                    .input(input)
                    .and_then(|i| i.title.as_ref())
                    .and_then(|t| t.source.clone());
                let location = DataLocation::File(path.to_path_buf());
                let source = match current {
                    // Another file: its bindings and advance kept.
                    Some(s) => TitleSource {
                        location,
                        row: 0,
                        ..s
                    },
                    None => TitleSource::new(location),
                };
                send(Command::SetTitleSource {
                    input,
                    source: Some(source),
                });
            }
            TitleFile::PresetsExport(input) => {
                let Some(title) = state.input(input).and_then(|i| i.title.as_ref()) else {
                    return;
                };
                let written = std::fs::write(path, presets_to_csv(&title.presets, &[]));
                self.titles_ui.notice = Some(match written {
                    Ok(()) => format!("Préréglages exportés : {}", path.display()),
                    Err(e) => format!("Préréglages non exportés : {e}"),
                });
            }
        }
    }

    /// « Titre » in « Ajouter un input »: VMA's templates, the operator's, a file.
    pub(super) fn title_menu_entry(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        ui.menu_button((icons::tinted(ui, Icon::Type), "Titre"), |ui| {
            if self.titles_ui.builtins.is_empty() {
                self.titles_ui.builtins = vma_titles::BUILTIN_TEMPLATES
                    .iter()
                    .filter_map(|(key, json)| {
                        let t = vma_titles::Template::parse(json).ok()?;
                        Some((*key, t.name, t.category == "sport"))
                    })
                    .collect();
            }
            let builtins = self.titles_ui.builtins.clone();
            let add = |this: &mut Self, ui: &mut egui::Ui, key: &str, name: &str| {
                if ui.button(name).clicked() {
                    this.send(
                        ui,
                        view,
                        Command::AddInput {
                            spec: InputSpec::Title {
                                template: TitleTemplate::Builtin(key.to_owned()),
                            },
                            name: None,
                        },
                    );
                    ui.close();
                }
            };
            for (key, name, _) in builtins.iter().filter(|b| !b.2) {
                add(self, ui, key, name);
            }
            // The sport ones (Phase 8B) read the teams and the match.
            ui.menu_button((icons::tinted(ui, Icon::Trophy), "Sport"), |ui| {
                for (key, name, _) in builtins.iter().filter(|b| b.2) {
                    add(self, ui, key, name);
                }
            });
            if let Some(folder) = view.io.titles_folder {
                let files = self.titles_folder(folder);
                if !files.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Mes modèles").weak());
                }
                for file in files {
                    let name = file
                        .file_stem()
                        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
                    if ui
                        .button(&name)
                        .on_hover_text(file.display().to_string())
                        .clicked()
                    {
                        self.send(
                            ui,
                            view,
                            Command::AddInput {
                                spec: InputSpec::Title {
                                    template: TitleTemplate::File(file),
                                },
                                name: None,
                            },
                        );
                        ui.close();
                    }
                }
            }
            ui.separator();
            let hint = view.io.titles_folder.map_or_else(
                || "Un modèle de titre (JSON)".to_owned(),
                |f| {
                    format!(
                        "Un modèle de titre (JSON) ; les vôtres vont dans {}",
                        f.display()
                    )
                },
            );
            if ui
                .button("Fichier de modèle…")
                .on_hover_text(hint)
                .clicked()
            {
                self.titles_ui.file_request = Some(TitleFile::Template);
                ui.close();
            }
        });
    }

    /// The `.json` files of the operator's folder, listed again every few seconds.
    fn titles_folder(&mut self, folder: &Path) -> Vec<PathBuf> {
        let fresh = self
            .titles_ui
            .folder
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < FOLDER_REFRESH);
        if !fresh {
            let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|p| {
                            p.extension()
                                .is_some_and(|x| x.eq_ignore_ascii_case("json"))
                        })
                        .collect()
                })
                .unwrap_or_default();
            files.sort();
            self.titles_ui.folder = Some((Instant::now(), files));
        }
        self.titles_ui
            .folder
            .as_ref()
            .map(|(_, f)| f.clone())
            .unwrap_or_default()
    }

    /// A title's part of its input's settings.
    pub(super) fn title_settings(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        input: &InputState,
    ) {
        let (InputSpec::Title { template }, Some(title)) = (&input.spec, &input.title) else {
            return;
        };
        let id = input.id;
        if self.titles_ui.input != Some(id) {
            self.titles_ui.input = Some(id);
            self.titles_ui.edits.clear();
            self.titles_ui.clock_entry.clear();
            self.titles_ui.notice = None;
            self.titles_ui.source_sheet = None;
            self.titles_ui.source_path = None;
        }
        let layout = view.titles.get(id);
        ui.separator();
        let template_name = match template {
            TitleTemplate::Builtin(key) => layout
                .as_ref()
                .map_or_else(|| key.clone(), |l| l.name.clone()),
            TitleTemplate::File(path) => path.display().to_string(),
        };
        ui.label(format!("Modèle : {template_name}"));
        if let Some(layout) = &layout {
            for problem in &layout.problems {
                ui.label(RichText::new(format!("Non dessiné : {problem}")).color(WARNING));
            }
        }
        let Some(layout) = layout else {
            ui.label(RichText::new("Mise en page en cours…").weak());
            return;
        };
        if layout
            .data
            .iter()
            .any(|n| n.starts_with("team.") || n.starts_with("player"))
        {
            self.title_subject(ui, view, id, title, &layout.data);
            ui.separator();
        }
        self.title_fields(ui, view, id, title, &layout.fields);
        ui.separator();
        self.title_presets(ui, view, id, title);
        ui.separator();
        self.title_source(ui, view, id, title, &layout.fields);
        if !layout.clocks.is_empty() {
            ui.separator();
            self.title_clocks(ui, view, id, title, &layout.clocks);
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Animation");
            if ui.button("Entrée").clicked() {
                self.send(
                    ui,
                    view,
                    Command::TitleAnimate {
                        input: id,
                        motion: TitleMotion::In,
                        at_ns: None,
                    },
                );
            }
            if ui.button("Sortie").clicked() {
                self.send(
                    ui,
                    view,
                    Command::TitleAnimate {
                        input: id,
                        motion: TitleMotion::Out,
                        at_ns: None,
                    },
                );
            }
        })
        .response
        .on_hover_text("Jouées d'elles-mêmes à l'entrée et à la sortie d'un overlay");
        self.title_position(ui, view, id, title.position);
        if let Some(notice) = &self.titles_ui.notice {
            ui.label(RichText::new(notice).weak());
        }
    }

    /// Each field of the template, as its kind is edited.
    fn title_fields(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        id: InputId,
        title: &TitleState,
        fields: &[vma_titles::template::FieldSpec],
    ) {
        let mut live = !self.titles_ui.deferred;
        ui.horizontal(|ui| {
            ui.checkbox(&mut live, "En direct")
                .on_hover_text("Chaque frappe va à l'antenne ; décoché : « Mettre à jour »");
            let pending = !self.titles_ui.edits.is_empty();
            if !live
                && ui
                    .add_enabled(pending, egui::Button::new("Mettre à jour"))
                    .clicked()
            {
                let fields = std::mem::take(&mut self.titles_ui.edits)
                    .into_iter()
                    .collect();
                self.send(ui, view, Command::SetTitleFields { input: id, fields });
            }
            if !live
                && ui
                    .add_enabled(pending, egui::Button::new("Annuler"))
                    .clicked()
            {
                self.titles_ui.edits.clear();
            }
            if ui
                .button("Valeurs par défaut")
                .on_hover_text("Chaque champ revient à la valeur de son modèle")
                .clicked()
            {
                self.titles_ui.edits.clear();
                self.send(ui, view, Command::ResetTitleFields { input: id });
            }
        });
        self.titles_ui.deferred = !live;
        let mut sent: Vec<(String, String)> = Vec::new();
        egui::Grid::new(("vma.title_fields", id))
            .num_columns(2)
            .show(ui, |ui| {
                for field in fields {
                    let current = title
                        .fields
                        .get(&field.name)
                        .cloned()
                        .unwrap_or_else(|| field.default.clone());
                    let shown = self.titles_ui.edits.get(&field.name).cloned();
                    let label = ui.label(&field.name);
                    match field.kind {
                        FieldKind::Text | FieldKind::Number => {
                            let mut text = shown.clone().unwrap_or_else(|| current.clone());
                            let edit = ui
                                .add(
                                    egui::TextEdit::singleline(&mut text)
                                        .desired_width(320.0)
                                        .id(egui::Id::unique(("vma.title_field", id, &field.name))),
                                )
                                .labelled_by(label.id);
                            if edit.changed() {
                                self.titles_ui
                                    .edits
                                    .insert(field.name.clone(), text.clone());
                                if live {
                                    sent.push((field.name.clone(), text));
                                }
                            } else if live && !edit.has_focus() && shown.is_some() {
                                // Typed and sent: the state shows it from now on.
                                self.titles_ui.edits.remove(&field.name);
                            }
                        }
                        FieldKind::Colour => {
                            let value = shown.clone().unwrap_or_else(|| current.clone());
                            let mut rgba = colour_bytes(&value).unwrap_or([255; 4]);
                            ui.horizontal(|ui| {
                                if ui
                                    .color_edit_button_srgba_unmultiplied(&mut rgba)
                                    .labelled_by(label.id)
                                    .changed()
                                {
                                    let text = colour_text(rgba);
                                    if live {
                                        sent.push((field.name.clone(), text));
                                    } else {
                                        self.titles_ui.edits.insert(field.name.clone(), text);
                                    }
                                }
                                ui.label(RichText::new(&value).weak().monospace());
                            });
                        }
                        FieldKind::Image => {
                            let value = shown.clone().unwrap_or_else(|| current.clone());
                            ui.horizontal(|ui| {
                                let name = Path::new(&value).file_name().map_or_else(
                                    || "aucune".to_owned(),
                                    |n| n.to_string_lossy().into_owned(),
                                );
                                ui.label(name).on_hover_text(&value);
                                if ui.button("Choisir…").clicked() {
                                    self.titles_ui.file_request = Some(TitleFile::Image {
                                        input: id,
                                        field: field.name.clone(),
                                    });
                                }
                                if !value.is_empty() && ui.button("Retirer").clicked() {
                                    sent.push((field.name.clone(), String::new()));
                                }
                            });
                        }
                    }
                    ui.end_row();
                }
            });
        if !sent.is_empty() {
            self.send(
                ui,
                view,
                Command::SetTitleFields {
                    input: id,
                    fields: sent,
                },
            );
        }
    }

    /// Presets: chosen, next / previous, saved, replaced, deleted, imported, exported.
    fn title_presets(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        id: InputId,
        title: &TitleState,
    ) {
        let selected = title.preset.and_then(|n| Some((n, title.presets.get(n)?)));
        let label = |n: usize, p: &TitlePreset| {
            if p.name.is_empty() {
                format!("{}", n + 1)
            } else {
                format!("{}. {}", n + 1, p.name)
            }
        };
        let mut command = None;
        ui.horizontal(|ui| {
            let text = ui.label("Préréglage");
            egui::ComboBox::from_id_salt(("vma.title_preset", id))
                .selected_text(selected.map_or_else(|| "aucun".to_owned(), |(n, p)| label(n, p)))
                .show_ui(ui, |ui| {
                    for (n, p) in title.presets.iter().enumerate() {
                        if ui
                            .selectable_label(title.preset == Some(n), label(n, p))
                            .clicked()
                        {
                            command = Some(Command::SelectTitlePreset {
                                input: id,
                                index: n,
                            });
                        }
                    }
                })
                .response
                .labelled_by(text.id);
            let any = !title.presets.is_empty();
            let step = ui.add_enabled(any, icons::only(Icon::ChevronLeft));
            if icons::named(step, "Préréglage précédent", None)
                .on_hover_text("Préréglage précédent")
                .clicked()
            {
                command = Some(Command::StepTitlePreset {
                    input: id,
                    forward: false,
                });
            }
            let step = ui.add_enabled(any, icons::only(Icon::ChevronRight));
            if icons::named(step, "Préréglage suivant", None)
                .on_hover_text("Préréglage suivant")
                .clicked()
            {
                command = Some(Command::StepTitlePreset {
                    input: id,
                    forward: true,
                });
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.titles_ui.preset_name)
                    .hint_text("Nom du préréglage")
                    .desired_width(160.0)
                    .char_limit(vma_engine::MAX_PRESET_NAME),
            );
            if ui
                .button("Nouveau préréglage")
                .on_hover_text("Enregistre les valeurs à l'antenne en nouveau préréglage")
                .clicked()
            {
                command = Some(Command::SaveTitlePreset {
                    input: id,
                    name: std::mem::take(&mut self.titles_ui.preset_name),
                    index: None,
                });
            }
            if let Some((n, p)) = selected {
                if ui
                    .button("Remplacer")
                    .on_hover_text("Le préréglage choisi prend les valeurs à l'antenne")
                    .clicked()
                {
                    command = Some(Command::SaveTitlePreset {
                        input: id,
                        name: p.name.clone(),
                        index: Some(n),
                    });
                }
                if ui.button("Supprimer").clicked() {
                    command = Some(Command::DeleteTitlePreset {
                        input: id,
                        index: n,
                    });
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Importer CSV…").clicked() {
                self.titles_ui.file_request = Some(TitleFile::PresetsImport(id));
            }
            if ui
                .add_enabled(
                    !title.presets.is_empty(),
                    egui::Button::new("Exporter CSV…"),
                )
                .clicked()
            {
                self.titles_ui.file_request = Some(TitleFile::PresetsExport(id));
            }
        });
        if let Some(command) = command {
            self.titles_ui.edits.clear();
            self.send(ui, view, command);
        }
    }

    /// The data source: where (a file, an address), how, the column of each field, the row
    /// shown, its advance; what was read.
    fn title_source(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        id: InputId,
        title: &TitleState,
        fields: &[vma_titles::template::FieldSpec],
    ) {
        ui.label(RichText::new("Source de données").strong());
        let Some(source) = &title.source else {
            ui.horizontal(|ui| {
                if ui
                    .button("Fichier…")
                    .on_hover_text("CSV, tableur (XLSX, ODS), JSON, XML, RSS, texte")
                    .clicked()
                {
                    self.titles_ui.file_request = Some(TitleFile::DataFile(id));
                }
                let label = ui.label("ou l'adresse");
                ui.add(
                    egui::TextEdit::singleline(&mut self.titles_ui.source_url)
                        .hint_text("https://… (ou lien Google Sheets)")
                        .desired_width(260.0),
                )
                .labelled_by(label.id);
                let url = self.titles_ui.source_url.trim().to_owned();
                let ok = url.starts_with("http://") || url.starts_with("https://");
                if ui
                    .add_enabled(ok, egui::Button::new("Lire l'adresse"))
                    .clicked()
                {
                    self.titles_ui.source_url.clear();
                    self.send(
                        ui,
                        view,
                        Command::SetTitleSource {
                            input: id,
                            source: Some(TitleSource::new(DataLocation::Url(url))),
                        },
                    );
                }
            });
            return;
        };
        let mut next = source.clone();
        ui.horizontal(|ui| {
            let (shown, full) = match &source.location {
                DataLocation::File(path) => (
                    path.file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                    path.display().to_string(),
                ),
                DataLocation::Url(url) => (url.clone(), url.clone()),
            };
            ui.label(RichText::new(shown).monospace())
                .on_hover_text(full);
            if ui.button("Changer de fichier…").clicked() {
                self.titles_ui.file_request = Some(TitleFile::DataFile(id));
            }
            if ui.button("Retirer la source").clicked() {
                self.send(
                    ui,
                    view,
                    Command::SetTitleSource {
                        input: id,
                        source: None,
                    },
                );
            }
        });
        let data = title.data.as_ref();
        match data {
            None => {
                ui.label(RichText::new("Lecture en cours…").weak());
            }
            Some(d) => {
                if let Some(error) = &d.error {
                    ui.label(RichText::new(error).color(WARNING));
                }
                ui.label(
                    RichText::new(format!(
                        "{} ligne(s), {} colonne(s)",
                        d.rows,
                        d.columns.len()
                    ))
                    .weak(),
                );
            }
        }
        ui.horizontal(|ui| {
            let label = ui.label("Format");
            let formats = [
                (DataFormat::Auto, "Automatique"),
                (DataFormat::Csv, "CSV"),
                (DataFormat::Spreadsheet, "Tableur"),
                (DataFormat::Json, "JSON"),
                (DataFormat::Xml, "XML / RSS"),
                (DataFormat::Text, "Texte"),
            ];
            let name = |f: DataFormat| formats.iter().find(|(k, _)| *k == f).map_or("", |(_, n)| n);
            egui::ComboBox::from_id_salt(("vma.data_format", id))
                .selected_text(name(next.format))
                .show_ui(ui, |ui| {
                    for (format, label) in formats {
                        ui.selectable_value(&mut next.format, format, label);
                    }
                })
                .response
                .labelled_by(label.id);
            ui.checkbox(&mut next.header, "1re ligne : noms des colonnes");
        });
        if matches!(next.format, DataFormat::Spreadsheet | DataFormat::Auto) {
            let sheet = self
                .titles_ui
                .source_sheet
                .get_or_insert_with(|| source.sheet.clone());
            ui.horizontal(|ui| {
                let label = ui.label("Feuille");
                let edit = ui
                    .add(
                        egui::TextEdit::singleline(sheet)
                            .hint_text("la première")
                            .desired_width(160.0),
                    )
                    .labelled_by(label.id);
                if edit.lost_focus() {
                    next.sheet = sheet.trim().to_owned();
                }
            });
        }
        if next.format == DataFormat::Xml {
            let path = self
                .titles_ui
                .source_path
                .get_or_insert_with(|| source.path.clone());
            ui.horizontal(|ui| {
                let label = ui.label("Éléments");
                let edit = ui
                    .add(
                        egui::TextEdit::singleline(path)
                            .hint_text("rss/channel/item")
                            .desired_width(200.0),
                    )
                    .labelled_by(label.id);
                if edit.lost_focus() {
                    next.path = path.trim().to_owned();
                }
            });
        }
        // The column of each field.
        let columns: Vec<String> = data.map(|d| d.columns.clone()).unwrap_or_default();
        egui::Grid::new(("vma.data_bindings", id))
            .num_columns(2)
            .show(ui, |ui| {
                for field in fields.iter().filter(|f| f.kind != FieldKind::Colour) {
                    let label = ui.label(&field.name);
                    let current = next.bindings.get(&field.name).cloned();
                    let mut chosen = current.clone();
                    egui::ComboBox::from_id_salt(("vma.data_column", id, &field.name))
                        .selected_text(current.clone().unwrap_or_else(|| "—".to_owned()))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut chosen, None, "—");
                            for column in &columns {
                                ui.selectable_value(&mut chosen, Some(column.clone()), column);
                            }
                        })
                        .response
                        .labelled_by(label.id);
                    if chosen != current {
                        match chosen {
                            Some(c) => next.bindings.insert(field.name.clone(), c),
                            None => next.bindings.remove(&field.name),
                        };
                    }
                    ui.end_row();
                }
            });
        // The row, its advance.
        let rows = data.map_or(0, |d| d.rows);
        let mut row_command = None;
        ui.horizontal(|ui| {
            let row_label = ui.label("Ligne");
            let previous = ui.add(icons::only(Icon::ChevronLeft));
            if icons::named(previous, "Ligne précédente", None).clicked() {
                row_command = Some(Command::StepDataRow {
                    input: id,
                    forward: false,
                });
            }
            let mut shown = source.row + 1;
            let max = rows.max(1);
            if ui
                .add(egui::DragValue::new(&mut shown).range(1..=max))
                .labelled_by(row_label.id)
                .changed()
            {
                row_command = Some(Command::SelectDataRow {
                    input: id,
                    row: shown.saturating_sub(1),
                });
            }
            let following = ui.add(icons::only(Icon::ChevronRight));
            if icons::named(following, "Ligne suivante", None).clicked() {
                row_command = Some(Command::StepDataRow {
                    input: id,
                    forward: true,
                });
            }
            ui.label(RichText::new(format!("sur {rows}")).weak());
        });
        ui.horizontal(|ui| {
            let mut auto = next.auto_secs > 0;
            let auto_box = ui.checkbox(&mut auto, "Avance automatique toutes les");
            let mut secs = if next.auto_secs > 0 {
                next.auto_secs
            } else {
                5
            };
            ui.add_enabled(
                auto,
                egui::DragValue::new(&mut secs)
                    .range(1..=TitleSource::MAX_AUTO_SECS)
                    .suffix(" s"),
            )
            .labelled_by(auto_box.id);
            next.auto_secs = if auto { secs } else { 0 };
            ui.checkbox(&mut next.looping, "En boucle");
        });
        if matches!(next.location, DataLocation::Url(_)) {
            ui.horizontal(|ui| {
                let label = ui.label("Relue toutes les");
                ui.add(
                    egui::DragValue::new(&mut next.refresh_secs)
                        .range(TitleSource::REFRESH_SECS)
                        .suffix(" s"),
                )
                .labelled_by(label.id);
            });
        }
        if let Some(command) = row_command {
            self.send(ui, view, command);
        } else if next != *source {
            self.titles_ui.source_sheet = None;
            self.titles_ui.source_path = None;
            self.send(
                ui,
                view,
                Command::SetTitleSource {
                    input: id,
                    source: Some(next),
                },
            );
        }
    }

    /// Whom a sport title is about (Phase 8B): a team, a player of its roster (a second one
    /// when the template names `player2`: a substitution).
    fn title_subject(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        id: InputId,
        title: &TitleState,
        data: &[String],
    ) {
        use vma_engine::{TeamSide, TitleSubject};
        let sport = &view.state.sport;
        let current = title.subject;
        let mut subject = current.unwrap_or(TitleSubject {
            team: TeamSide::Home,
            player: None,
            player2: None,
        });
        let initial = subject;
        let players = data.iter().any(|n| n.starts_with("player."));
        let second = data.iter().any(|n| n.starts_with("player2."));
        ui.horizontal(|ui| {
            let label = ui.label("Équipe");
            egui::ComboBox::from_id_salt(("vma.title_team", id))
                .selected_text(&sport.team(subject.team).name)
                .show_ui(ui, |ui| {
                    for side in TeamSide::ALL {
                        if ui
                            .selectable_label(subject.team == side, &sport.team(side).name)
                            .clicked()
                            && subject.team != side
                        {
                            subject = TitleSubject {
                                team: side,
                                player: None,
                                player2: None,
                            };
                        }
                    }
                })
                .response
                .labelled_by(label.id);
        });
        let roster = &sport.team(subject.team).players;
        let pick = |ui: &mut egui::Ui, label: &str, which: &mut Option<u16>, salt: &str| {
            ui.horizontal(|ui| {
                let name = ui.label(label);
                let shown = which
                    .and_then(|n| roster.iter().find(|p| p.number == n))
                    .map(|p| format!("{} · {}", p.number, p.name()))
                    .or_else(|| which.map(|n| format!("n° {n}")))
                    .unwrap_or_else(|| "personne".to_owned());
                egui::ComboBox::from_id_salt((salt, id))
                    .selected_text(shown)
                    .height(360.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(which.is_none(), "personne").clicked() {
                            *which = None;
                        }
                        for p in roster {
                            let text = format!("{} · {}", p.number, p.name());
                            if ui
                                .selectable_label(*which == Some(p.number), text)
                                .clicked()
                            {
                                *which = Some(p.number);
                            }
                        }
                    })
                    .response
                    .labelled_by(name.id);
            });
        };
        if players {
            pick(ui, "Joueur", &mut subject.player, "vma.title_player");
        }
        if second {
            pick(
                ui,
                "Joueur qui sort",
                &mut subject.player2,
                "vma.title_player2",
            );
        }
        if roster.is_empty() && (players || second) {
            ui.label(
                RichText::new("Effectif vide : remplissez-le dans « Équipes »")
                    .small()
                    .weak(),
            );
        }
        if subject != initial {
            self.send(
                ui,
                view,
                Command::SetTitleSubject {
                    input: id,
                    subject: Some(subject),
                },
            );
        }
    }

    /// Each clock of the template: its duration, start / stop, reset, ±1 s, direction.
    fn title_clocks(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        id: InputId,
        title: &TitleState,
        clocks: &[u8],
    ) {
        let mut commands = Vec::new();
        egui::Grid::new(("vma.title_clocks", id))
            .num_columns(2)
            .show(ui, |ui| {
                for &n in clocks {
                    let state = title.clocks.get(&n).copied().unwrap_or_default();
                    let at = |action| Command::TitleClock {
                        input: id,
                        clock: n,
                        action,
                        at_ns: None,
                    };
                    let label = if clocks.len() == 1 {
                        "Chrono".to_owned()
                    } else {
                        format!("Chrono {}", n + 1)
                    };
                    ui.label(label);
                    ui.horizontal(|ui| {
                        let mut entry = self
                            .titles_ui
                            .clock_entry
                            .get(&n)
                            .cloned()
                            .unwrap_or_else(|| clock_text(state.duration_ms));
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut entry)
                                .desired_width(70.0)
                                .hint_text("m:ss"),
                        );
                        let enter =
                            edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let set = ui
                            .button("Régler")
                            .on_hover_text("Durée (m:ss ou h:mm:ss) ; arrêté à cette valeur")
                            .clicked();
                        if set || enter {
                            match parse_clock(&entry) {
                                Some(ms) => commands.push(at(ClockAction::Set { ms })),
                                None => {
                                    self.titles_ui.notice =
                                        Some(format!("Durée illisible : {entry}"));
                                }
                            }
                        }
                        self.titles_ui.clock_entry.insert(n, entry);
                        let running = state.running();
                        if ui
                            .button(if running { "Arrêter" } else { "Démarrer" })
                            .clicked()
                        {
                            commands.push(at(ClockAction::Toggle));
                        }
                        if ui
                            .button("Remettre")
                            .on_hover_text("À sa durée, arrêté")
                            .clicked()
                        {
                            commands.push(at(ClockAction::Reset));
                        }
                        if ui.button("−1 s").clicked() {
                            commands.push(at(ClockAction::Adjust { delta_ms: -1000 }));
                        }
                        if ui.button("+1 s").clicked() {
                            commands.push(at(ClockAction::Adjust { delta_ms: 1000 }));
                        }
                        let mut up = state.up;
                        if ui
                            .checkbox(&mut up, "Monte")
                            .on_hover_text("Décoché : compte à rebours, arrêté à zéro")
                            .changed()
                        {
                            commands.push(at(ClockAction::Direction { up }));
                        }
                        if !running {
                            ui.label(RichText::new(clock_text(state.base_ms)).monospace());
                        }
                    });
                    ui.end_row();
                }
            });
        for command in commands {
            self.send(ui, view, command);
        }
    }

    /// Offset and size of the title.
    fn title_position(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        id: InputId,
        current: TitlePosition,
    ) {
        let mut p = current;
        ui.horizontal(|ui| {
            ui.label("Position");
            let max = TitlePosition::MAX_OFFSET;
            ui.add(
                egui::DragValue::new(&mut p.x)
                    .range(-max..=max)
                    .prefix("x ")
                    .suffix(" px"),
            );
            ui.add(
                egui::DragValue::new(&mut p.y)
                    .range(-max..=max)
                    .prefix("y ")
                    .suffix(" px"),
            );
            ui.label("Taille");
            ui.add(
                egui::DragValue::new(&mut p.scale_pct)
                    .range(TitlePosition::SCALE_PCT)
                    .suffix(" %"),
            );
            if ui
                .add_enabled(!current.is_default(), egui::Button::new("Remettre"))
                .clicked()
            {
                p = TitlePosition::default();
            }
        })
        .response
        .on_hover_text("En pixels du modèle (1920 × 1080) ; taille autour de son centre");
        if p != current {
            self.send(
                ui,
                view,
                Command::SetTitlePosition {
                    input: id,
                    position: p,
                },
            );
        }
    }
}

/// A colour field's value as bytes (R'G'B', straight alpha).
fn colour_bytes(text: &str) -> Option<[u8; 4]> {
    parse_colour(text).map(|c| c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8))
}

/// `#RRGGBB`, or `#RRGGBBAA` when not opaque.
fn colour_text([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

/// `m:ss`, or `h:mm:ss` past an hour.
fn clock_text(ms: u32) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A duration typed: `ss`, `m:ss`, `h:mm:ss`, seconds possibly with tenths (`1:05.5`).
pub(crate) fn parse_clock(text: &str) -> Option<u32> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let (last, rest) = parts.split_last()?;
    let seconds: f64 = last.trim().replace(',', ".").parse().ok()?;
    if !(0.0..60.0).contains(&seconds) && !rest.is_empty() || seconds < 0.0 {
        return None;
    }
    let mut total = seconds;
    for (k, part) in rest.iter().rev().enumerate() {
        let v: u32 = part.trim().parse().ok()?;
        total += f64::from(v) * if k == 0 { 60.0 } else { 3600.0 };
    }
    let ms = (total * 1000.0).round();
    (ms <= f64::from(vma_engine::MAX_CLOCK_MS)).then_some(ms as u32)
}

/// Presets as CSV: a column « Préréglage » (their names), then one per field (those of
/// `order` first, then the others by name).
pub(crate) fn presets_to_csv(presets: &[TitlePreset], order: &[String]) -> String {
    let mut columns: Vec<String> = order.to_vec();
    for p in presets {
        for name in p.fields.keys() {
            if !columns.contains(name) {
                columns.push(name.clone());
            }
        }
    }
    let mut out = csv::Writer::from_writer(Vec::new());
    let header = std::iter::once(PRESET_COLUMN.to_owned()).chain(columns.iter().cloned());
    let mut rows = vec![header.collect::<Vec<_>>()];
    for p in presets {
        let row = std::iter::once(p.name.clone()).chain(
            columns
                .iter()
                .map(|c| p.fields.get(c).cloned().unwrap_or_default()),
        );
        rows.push(row.collect());
    }
    for row in rows {
        if out.write_record(&row).is_err() {
            break;
        }
    }
    out.into_inner()
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

/// Presets from CSV (`,` or `;`, as spreadsheets write it): a header of field names, one
/// row per preset; its name in the column « Préréglage » if there is one. An empty cell
/// leaves its field to the template's default.
pub(crate) fn presets_from_csv(text: &str) -> Result<Vec<TitlePreset>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let first = text.lines().next().unwrap_or("");
    let delimiter = if first.matches(';').count() > first.matches(',').count() {
        b';'
    } else {
        b','
    };
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(text.as_bytes());
    let header: Vec<String> = reader
        .headers()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|h| h.trim().to_owned())
        .collect();
    let name_column = header.iter().position(|h| {
        h.eq_ignore_ascii_case(PRESET_COLUMN) || h.eq_ignore_ascii_case("nom du préréglage")
    });
    for (n, h) in header.iter().enumerate() {
        if Some(n) != name_column && !valid_field_name(h) {
            return Err(format!(
                "colonne « {h} » : un nom de champ (lettres, chiffres et _)"
            ));
        }
    }
    let mut presets = Vec::new();
    for (row, record) in reader.records().enumerate() {
        let record = record.map_err(|e| format!("ligne {} : {e}", row + 2))?;
        let mut preset = TitlePreset {
            name: String::new(),
            fields: BTreeMap::new(),
        };
        for (n, cell) in record.iter().enumerate() {
            if Some(n) == name_column {
                preset.name = cell
                    .trim()
                    .chars()
                    .take(vma_engine::MAX_PRESET_NAME)
                    .collect();
            } else if let Some(field) = header.get(n)
                && !cell.is_empty()
            {
                preset.fields.insert(field.clone(), cell.to_owned());
            }
        }
        if !preset.is_valid() {
            return Err(format!("ligne {} : valeur trop longue", row + 2));
        }
        presets.push(preset);
        if presets.len() > vma_engine::MAX_TITLE_PRESETS {
            return Err(format!(
                "plus de {} préréglages",
                vma_engine::MAX_TITLE_PRESETS
            ));
        }
    }
    Ok(presets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_go_to_csv_and_back() {
        let presets = vec![
            TitlePreset {
                name: "Gardienne".into(),
                fields: [
                    ("Nom".to_owned(), "Zoë Martin".to_owned()),
                    ("Fonction".to_owned(), "Gardienne, n° 1".to_owned()),
                ]
                .into(),
            },
            TitlePreset {
                name: "Arbitre".into(),
                fields: [("Nom".to_owned(), "Lina \"la\" Roux".to_owned())].into(),
            },
        ];
        let text = presets_to_csv(&presets, &["Nom".to_owned()]);
        assert!(text.starts_with("Préréglage,Nom,Fonction\n"), "{text}");
        assert_eq!(presets_from_csv(&text).unwrap(), presets);
        // As a French spreadsheet writes it: `;`, a BOM, no name column.
        let sheet = "\u{feff}Nom;Fonction\nKévin Moreau;Entraîneur\n;Arbitre\n";
        let read = presets_from_csv(sheet).unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].fields["Fonction"], "Entraîneur");
        assert!(!read[1].fields.contains_key("Nom"), "empty: the default");
        assert!(presets_from_csv("Nom du joueur,x\na,b\n").is_err());
    }

    #[test]
    fn durations_are_read_as_typed() {
        assert_eq!(parse_clock("45"), Some(45_000));
        assert_eq!(parse_clock("2:30"), Some(150_000));
        assert_eq!(parse_clock("1:05,5"), Some(65_500));
        assert_eq!(parse_clock("1:00:00"), Some(3_600_000));
        assert_eq!(parse_clock("1:75"), None);
        assert_eq!(parse_clock("abc"), None);
        assert_eq!(clock_text(150_000), "2:30");
        assert_eq!(clock_text(3_723_000), "1:02:03");
        assert_eq!(colour_text([200, 30, 45, 255]), "#C81E2D");
        assert_eq!(colour_bytes("#14161CE6"), Some([0x14, 0x16, 0x1C, 0xE6]));
    }
}
