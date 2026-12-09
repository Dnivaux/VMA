//! egui user interface (spec `ui.md`).
//!
//! The UI never mutates engine state: every action is a `Command` sent to the engine, and
//! each frame is drawn from the latest state snapshot. [`MainUi`] wires the engine to the
//! [`Switcher`] (the mixer surface) and the statistics panel.

mod api_control;
mod fullscreen;
mod output_stats;
mod project;
mod stats_panel;
mod switcher;
mod tally;

pub use api_control::ApiControl;
pub use fullscreen::{
    FULLSCREEN_APP_ID, FullscreenStats, FullscreenStatsSnapshot, Screen, Screens, default_screen,
    screen_index,
};
pub use output_stats::{OutputStatsRow, output_stats};
pub use project::ProjectFiles;
pub use switcher::{
    ApiView, AudioView, CaptureChoice, FileKind, GuestFile, Images, IoView, ProjectNotice,
    ProjectRequest, ProjectView, ReplayFolder, ShortcutsFile, Switcher, TeamFile, TitleFile,
    TitleLayouts, View,
};
pub use tally::{TALLY_PREVIEW, TALLY_PROGRAM, Tally};

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use egui::{Rect, TextureId};
use vma_compositor::thumbnails::{self, ATLAS_COLUMNS, ATLAS_ROWS};
use vma_core::{InputId, OutputId};
use vma_engine::{Command, FrameReader, InputSpec, Readers, RenderEngine, Source};

use crate::fullscreen::FullscreenWindow;

/// egui textures of every engine output, registered once at startup (one per slot).
#[derive(Debug, Clone, Copy)]
pub struct OutputTextures {
    pub program: [TextureId; 3],
    pub preview: [TextureId; 3],
    pub thumbnails: [TextureId; 3],
    /// One set per full-screen output.
    pub fullscreens: [[TextureId; 3]; vma_engine::MAX_FULLSCREENS],
}

/// What the UI needs from `vma-io` (capture devices, files). Implemented by the application
/// over `vma_io_gst::IoRuntime`, so that the UI does not depend on GStreamer.
pub trait IoStatus: std::fmt::Debug {
    /// Why capture devices and videos are unavailable (GStreamer missing), if they are.
    fn unavailable(&self) -> Option<String>;
    /// Capture devices connected now.
    fn devices(&self) -> Vec<CaptureChoice>;
    /// Mode a capture input runs in (« 1280x720 30p MJPEG »).
    fn capture_mode(&self, input: InputId) -> Option<String>;
    /// Whether `videoconvert` converts the pictures of `input` (`None`: no pipeline).
    fn converting(&self, input: InputId) -> Option<bool>;
    /// What a running output is doing (`None` while it does not run).
    fn output_activity(&self, _output: OutputId) -> Option<OutputActivity> {
        None
    }
    /// Where recordings go when no folder is chosen.
    fn default_record_folder(&self) -> Option<PathBuf> {
        None
    }
    /// Where the operator's title templates are (listed in « Ajouter → Titre »).
    fn titles_folder(&self) -> Option<PathBuf> {
        None
    }
    /// Microphones and line inputs, headphones and speakers connected now.
    fn audio_devices(&self) -> (Vec<CaptureChoice>, Vec<CaptureChoice>) {
        (Vec::new(), Vec::new())
    }
    /// What the headphones are doing (`None`: off in this session).
    fn headphones(&self) -> Option<HeadphonesActivity> {
        None
    }
    /// Why NDI® inputs and outputs are unavailable (runtime missing), if they are.
    fn ndi_unavailable(&self) -> Option<String> {
        Some("NDI® non pris en charge".into())
    }
    /// NDI® sources seen on the network now.
    fn ndi_sources(&self) -> Vec<String> {
        Vec::new()
    }
    /// Why HTML inputs are unavailable (`vma-html` missing), if they are.
    fn html_unavailable(&self) -> Option<String> {
        Some("input HTML non pris en charge".into())
    }
    /// What the player of a replay input did (`None`: not a replay input, or not open).
    fn replay_activity(&self, _input: InputId) -> Option<ReplayActivity> {
        None
    }
}

/// What `vma-io` reports about a replay player (no GStreamer type in the UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReplayActivity {
    /// Pictures shown.
    pub shown: u64,
    /// Not decoded ahead: decoded when due.
    pub late: u64,
    /// Ticks passed before the player woke: their picture was not shown.
    pub missed: u64,
    /// Pictures that could not be read or decoded.
    pub failed: u64,
}

/// What `vma-io` reports about a running output (no GStreamer type in the UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OutputActivity {
    /// Since its pipeline started.
    pub running_for: Duration,
    /// Bytes written (recordings).
    pub bytes: Option<u64>,
    /// Over the last second, kbit/s.
    pub kbps: Option<u32>,
    /// Streams: connections lost since the start.
    pub reconnections: u32,
}

/// What `vma-io` reports about the headphones (no GStreamer type in the UI).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HeadphonesActivity {
    /// The device played, as shown (`None`: the system's default).
    pub device: Option<String>,
    pub playing: bool,
    /// Why they are not playing.
    pub error: Option<String>,
}

/// What a native dialog was opened for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pick {
    Input(FileKind),
    /// The folder of a recording output.
    RecordFolder(OutputId),
    /// The replay's session folder, or the ISO's.
    ReplayFolder(ReplayFolder),
    /// A file of the guests' server's certificate.
    GuestFile(GuestFile),
    /// A file of keyboard shortcuts, to write or to read.
    Shortcuts(ShortcutsFile),
    /// A title's template, picture or presets.
    Title(TitleFile),
    /// A team's logo, a photo, a roster, a team file.
    Team(TeamFile),
}

/// File dialog running on its own thread: the UI keeps drawing while it is open.
#[derive(Debug)]
struct Picker {
    pick: Pick,
    result: Receiver<Option<PathBuf>>,
}

/// What the window runs beside the engine: the project files, the control APIs.
#[derive(Debug)]
pub struct Services {
    pub project: ProjectFiles,
    pub api: ApiControl,
    /// Updates of an installed VMA (ADR 0023).
    pub updates: Updates,
}

/// An update downloaded and waiting for VMA to close (ADR 0023), and the operator's wish to
/// restart now (clonable; filled by the application's updater).
#[derive(Debug, Clone, Default)]
pub struct Updates {
    ready: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// « Redémarrer et mettre à jour »: VMA closes, the update is applied, VMA starts again.
    pub restart: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Updates {
    /// Version `version` is downloaded, applied when VMA closes.
    pub fn set_ready(&self, version: String) {
        *self
            .ready
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(version);
    }

    pub fn ready(&self) -> Option<String> {
        self.ready
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Shortest time between two frames of the main window (60 Hz).
const UI_FRAME: std::time::Duration = std::time::Duration::from_micros(16_667);

/// Root UI state.
#[derive(Debug)]
pub struct MainUi {
    engine: RenderEngine,
    program: FrameReader,
    preview: FrameReader,
    thumbnails: FrameReader,
    textures: OutputTextures,
    /// One window per full-screen output.
    fullscreens: [FullscreenWindow; vma_engine::MAX_FULLSCREENS],
    screens: Screens,
    switcher: Switcher,
    adapter: String,
    /// Dropped after the engine: `vma-control` stops sending requests to `vma-io` first.
    io: Box<dyn IoStatus>,
    picker: Option<Picker>,
    project: ProjectFiles,
    api: ApiControl,
    updates: Updates,
}

impl MainUi {
    pub fn new(
        engine: RenderEngine,
        readers: Readers,
        textures: OutputTextures,
        adapter: String,
        io: Box<dyn IoStatus>,
        screens: Screens,
        services: Services,
    ) -> Self {
        let Services {
            project,
            api,
            updates,
        } = services;
        let Readers {
            program,
            preview,
            thumbnails,
            fullscreens,
        } = readers;
        let resolution = engine.config().resolution;
        Self {
            engine,
            program,
            preview,
            thumbnails,
            fullscreens: {
                let [r0, r1] = fullscreens;
                let [t0, t1] = textures.fullscreens;
                [
                    FullscreenWindow::new(0, r0, t0, resolution),
                    FullscreenWindow::new(1, r1, t1, resolution),
                ]
            },
            screens,
            textures,
            switcher: {
                let mut switcher = Switcher::default();
                switcher.set_global_shortcuts(api.shortcuts());
                switcher
            },
            adapter,
            io,
            picker: None,
            project,
            api,
            updates,
        }
    }

    /// What the full-screen window showed (statistics panel, soak report).
    pub fn fullscreen_stats(&self) -> std::sync::Arc<FullscreenStats> {
        self.fullscreens[0].stats()
    }

    /// Draws one UI frame.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        // Take the newest frames before recording anything that samples them (ADR 0001).
        self.program.update();
        self.preview.update();
        self.thumbnails.update();

        if self.switcher.show_stats {
            egui::Panel::right("stats")
                .resizable(false)
                .default_size(280.0)
                .show(ui, |ui| {
                    stats_panel::show(
                        ui,
                        &self.engine,
                        self.io.as_ref(),
                        &self.program,
                        &self.fullscreens[0].stats(),
                        &self.adapter,
                    );
                });
        }

        let pick = |set: &[TextureId; 3], slot: usize| set.get(slot).copied().unwrap_or_default();
        let thumbs = &self.thumbnails;
        let state = self.engine.state().load();
        let thumbnail_uv = |input| {
            // A PTZ virtual input shows its camera's thumbnail (ADR 0018 § 7).
            let cell = thumbs.cell_of(state.picture_of(input))?;
            let (x, y, w, h) = thumbnails::cell_rect(cell)?;
            let (aw, ah) = ((ATLAS_COLUMNS * w) as f32, (ATLAS_ROWS * h) as f32);
            Some(Rect::from_min_max(
                egui::pos2(x as f32 / aw, y as f32 / ah),
                egui::pos2((x + w) as f32 / aw, (y + h) as f32 / ah),
            ))
        };
        let screens = self.screens.list();
        let stats = self.engine.control_stats();
        let rejection = stats.last_rejection();
        let commands = self.engine.commands();
        let timelines = self.engine.timelines();
        let timeline = |input| timelines.get(input);
        let io = self.io.as_ref();
        let capture_mode = |input| io.capture_mode(input);
        let unavailable = io.unavailable();
        let devices = io.devices();
        let activity = |output| io.output_activity(output);
        let record_folder = io.default_record_folder();
        let titles_folder = io.titles_folder();
        let title_reports = self.engine.title_reports();
        let titles = |input| title_reports.get(input);
        let (audio_sources, audio_sinks) = io.audio_devices();
        let headphones = io.headphones();
        let ndi_unavailable = io.ndi_unavailable();
        let ndi_sources = io.ndi_sources();
        let html_unavailable = io.html_unavailable();
        let meters = self.engine.audio_meters();
        let levels = |level| meters.read(level);
        let update_ready = self.updates.ready();
        let view = View {
            state: &state,
            commands: &commands,
            images: Images {
                program: pick(&self.textures.program, self.program.current_slot()),
                preview: pick(&self.textures.preview, self.preview.current_slot()),
                thumbnails: pick(&self.textures.thumbnails, thumbs.current_slot()),
                thumbnail_uv: &thumbnail_uv,
            },
            io: IoView {
                unavailable: unavailable.as_deref(),
                devices: &devices,
                timeline: &timeline,
                capture_mode: &capture_mode,
                output_activity: &activity,
                record_folder: record_folder.as_deref(),
                titles_folder: titles_folder.as_deref(),
                audio_sources: &audio_sources,
                audio_sinks: &audio_sinks,
                headphones: headphones.as_ref(),
                ndi_unavailable: ndi_unavailable.as_deref(),
                html_unavailable: html_unavailable.as_deref(),
                ndi_sources: &ndi_sources,
            },
            screens: &screens,
            frame: self.engine.feedback().last_frame(),
            fade_to_black: self.engine.feedback().fade_to_black(),
            rejection: rejection.as_deref(),
            audio: AudioView { levels: &levels },
            project: self.project.view(),
            api: self.api.view(),
            titles: TitleLayouts(&titles),
            stream_ns: self.engine.config().stream_clock.map_or(0, |c| c.now()),
            update_ready: update_ready.as_deref(),
        };
        self.switcher.show(ui, &view);
        let request = self.switcher.take_project_request();
        self.project.update(request, &self.engine, ui.ctx());
        if let Some(settings) = self.switcher.take_api_request() {
            self.api.apply(settings);
        }
        if let Some(settings) = self.switcher.take_guest_request() {
            self.api.apply_guests(settings);
        }
        if let Some(settings) = self.switcher.take_web_request() {
            self.api.apply_web(settings);
        }
        if self.switcher.take_update_restart() {
            self.updates
                .restart
                .store(true, std::sync::atomic::Ordering::Release);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(shortcuts) = self.switcher.take_global_shortcuts() {
            self.api.apply_shortcuts(shortcuts);
        }
        for window in &mut self.fullscreens {
            window.show(ui.ctx(), &state, &self.engine.state(), &screens, &commands);
        }
        self.files(ui.ctx());

        // Program and Preview change every tick: keep repainting, at 60 Hz at most. A 144 Hz
        // screen would draw the window 144 times a second for a 50p Program, on the GPU the
        // render thread shares (first Windows soaks, 2026-11-11). The full-screen window
        // keeps every picture (its own repaints).
        ui.ctx().request_repaint_after(UI_FRAME);
    }

    /// Opens the dialog the switcher asked for: a file becomes an input, a folder goes back
    /// to the recording being edited.
    fn files(&mut self, ctx: &egui::Context) {
        let wanted = self
            .switcher
            .take_file_request()
            .map(Pick::Input)
            .or_else(|| self.switcher.take_folder_request().map(Pick::RecordFolder))
            .or_else(|| {
                self.switcher
                    .take_replay_folder_request()
                    .map(Pick::ReplayFolder)
            })
            .or_else(|| self.switcher.take_guest_file_request().map(Pick::GuestFile))
            .or_else(|| {
                self.switcher
                    .take_shortcuts_file_request()
                    .map(Pick::Shortcuts)
            })
            .or_else(|| self.switcher.take_title_file_request().map(Pick::Title))
            .or_else(|| self.switcher.take_team_file_request().map(Pick::Team));
        if let Some(pick) = wanted
            && self.picker.is_none()
        {
            self.picker = open_dialog(pick, ctx.clone());
        }
        let Some(picker) = &self.picker else {
            return;
        };
        match picker.result.try_recv() {
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) | Ok(None) => self.picker = None,
            Ok(Some(path)) => {
                let spec = match picker.pick.clone() {
                    Pick::Input(FileKind::Video) => InputSpec::File { path },
                    Pick::Input(FileKind::Image) => InputSpec::Image { path },
                    Pick::Input(FileKind::Stinger(slot)) => {
                        // The cut point set stays.
                        let cut_point_ms = self.engine.state().load().stinger(slot).cut_point_ms;
                        let command = Command::SetStinger {
                            slot,
                            file: Some(path),
                            cut_point_ms,
                        };
                        if let Err(e) = self.engine.commands().send(Source::Ui, command) {
                            tracing::warn!(error = %e, "stinger not set");
                        }
                        self.picker = None;
                        return;
                    }
                    Pick::RecordFolder(output) => {
                        self.switcher.set_record_folder(output, path);
                        self.picker = None;
                        return;
                    }
                    Pick::ReplayFolder(which) => {
                        self.switcher.set_replay_folder(which, path);
                        self.picker = None;
                        return;
                    }
                    Pick::GuestFile(which) => {
                        self.switcher.set_guest_file(which, path);
                        self.picker = None;
                        return;
                    }
                    Pick::Shortcuts(which) => {
                        let state = self.engine.state().load();
                        let commands = self.engine.commands();
                        self.switcher
                            .set_shortcuts_file(which, &path, &state, &commands);
                        self.picker = None;
                        return;
                    }
                    Pick::Title(which) => {
                        let state = self.engine.state().load();
                        let commands = self.engine.commands();
                        self.switcher
                            .set_title_file(which, &path, &state, &commands);
                        self.picker = None;
                        return;
                    }
                    Pick::Team(which) => {
                        let state = self.engine.state().load();
                        let commands = self.engine.commands();
                        self.switcher.set_team_file(which, &path, &state, &commands);
                        self.picker = None;
                        return;
                    }
                };
                let command = Command::AddInput { spec, name: None };
                if let Err(e) = self.engine.commands().send(Source::Ui, command) {
                    tracing::warn!(error = %e, "input not added");
                }
                self.picker = None;
            }
        }
    }
}

/// Runs the native file dialog (`rfd`) on a thread of its own; `None` if it cannot start.
fn open_dialog(pick: Pick, ctx: egui::Context) -> Option<Picker> {
    let (tx, result) = std::sync::mpsc::channel();
    let asked = pick.clone();
    let spawned = std::thread::Builder::new()
        .name("vma-file-dialog".into())
        .spawn(move || {
            let folder_title = match pick {
                Pick::Input(_) => None,
                Pick::RecordFolder(_) => Some("Dossier des enregistrements"),
                Pick::ReplayFolder(ReplayFolder::Session) => {
                    Some("Dossier du replay (un SSD dédié de préférence)")
                }
                Pick::ReplayFolder(ReplayFolder::Iso) => Some("Dossier des fichiers ISO"),
                Pick::GuestFile(_) | Pick::Shortcuts(_) | Pick::Title(_) | Pick::Team(_) => None,
            };
            if let Some(title) = folder_title {
                let folder = rfd::FileDialog::new().set_title(title).pick_folder();
                let _ = tx.send(folder);
                ctx.request_repaint();
                return;
            }
            if let Pick::GuestFile(which) = pick {
                let title = match which {
                    GuestFile::Certificate => "Certificat du serveur des invités (PEM)",
                    GuestFile::Key => "Clé privée du certificat (PEM)",
                };
                let file = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("PEM", &["pem", "crt", "cer", "key"])
                    .add_filter("Tous les fichiers", &["*"])
                    .pick_file();
                let _ = tx.send(file);
                ctx.request_repaint();
                return;
            }
            if let Pick::Shortcuts(which) = pick {
                let dialog = rfd::FileDialog::new()
                    .add_filter("Raccourcis de VMA", &["json"])
                    .add_filter("Tous les fichiers", &["*"]);
                let file = match which {
                    ShortcutsFile::Export => dialog
                        .set_title("Exporter les raccourcis")
                        .set_file_name("raccourcis-vma.json")
                        .save_file(),
                    ShortcutsFile::Import => {
                        dialog.set_title("Importer des raccourcis").pick_file()
                    }
                };
                let _ = tx.send(file);
                ctx.request_repaint();
                return;
            }
            if let Pick::Team(which) = &pick {
                let images = |title: &str| {
                    rfd::FileDialog::new()
                        .set_title(title)
                        .add_filter("Images", &["png", "jpg", "jpeg"])
                        .add_filter("Tous les fichiers", &["*"])
                        .pick_file()
                };
                let file = match which {
                    TeamFile::Logo(_) => images("Logo de l'équipe"),
                    TeamFile::Photo(_, number) => images(&format!("Photo du joueur n° {number}")),
                    TeamFile::RosterImport(_) => rfd::FileDialog::new()
                        .set_title("Importer un effectif (CSV)")
                        .add_filter("CSV", &["csv", "txt", "tsv"])
                        .add_filter("Tous les fichiers", &["*"])
                        .pick_file(),
                    TeamFile::RosterExport(_) => rfd::FileDialog::new()
                        .set_title("Exporter l'effectif (CSV)")
                        .add_filter("CSV", &["csv"])
                        .set_file_name("effectif.csv")
                        .save_file(),
                    TeamFile::Save(_) => rfd::FileDialog::new()
                        .set_title("Enregistrer l'équipe")
                        .add_filter("Équipes VMA", &["vma-equipe"])
                        .set_file_name("equipe.vma-equipe")
                        .save_file(),
                    TeamFile::Load(_) => rfd::FileDialog::new()
                        .set_title("Charger une équipe")
                        .add_filter("Équipes VMA", &["vma-equipe"])
                        .add_filter("Tous les fichiers", &["*"])
                        .pick_file(),
                };
                let _ = tx.send(file);
                ctx.request_repaint();
                return;
            }
            if let Pick::Title(which) = &pick {
                let file = match which {
                    TitleFile::Template => rfd::FileDialog::new()
                        .set_title("Ajouter un titre (modèle JSON)")
                        .add_filter("Modèles de titres", &["json"])
                        .add_filter("Tous les fichiers", &["*"])
                        .pick_file(),
                    TitleFile::Image { field, .. } => rfd::FileDialog::new()
                        .set_title(format!("Image du champ « {field} »"))
                        .add_filter("Images", &["png", "jpg", "jpeg"])
                        .add_filter("Tous les fichiers", &["*"])
                        .pick_file(),
                    TitleFile::PresetsImport(_) => rfd::FileDialog::new()
                        .set_title("Importer des préréglages (CSV)")
                        .add_filter("CSV", &["csv", "txt"])
                        .add_filter("Tous les fichiers", &["*"])
                        .pick_file(),
                    TitleFile::DataFile(_) => rfd::FileDialog::new()
                        .set_title("Source de données d'un titre")
                        .add_filter(
                            "Données",
                            &[
                                "csv", "tsv", "txt", "json", "xml", "rss", "xlsx", "xls", "ods",
                            ],
                        )
                        .add_filter("Tous les fichiers", &["*"])
                        .pick_file(),
                    TitleFile::PresetsExport(_) => rfd::FileDialog::new()
                        .set_title("Exporter les préréglages (CSV)")
                        .add_filter("CSV", &["csv"])
                        .set_file_name("prereglages.csv")
                        .save_file(),
                };
                let _ = tx.send(file);
                ctx.request_repaint();
                return;
            }
            let Pick::Input(kind) = pick else {
                return;
            };
            let dialog = match kind {
                FileKind::Video => rfd::FileDialog::new()
                    .set_title("Ajouter une vidéo")
                    .add_filter(
                        "Vidéos",
                        &[
                            "mp4", "mov", "mkv", "webm", "avi", "m4v", "mxf", "ts", "mts",
                        ],
                    ),
                FileKind::Image => rfd::FileDialog::new()
                    .set_title("Ajouter une image")
                    .add_filter("Images", &["png", "jpg", "jpeg"]),
                FileKind::Stinger(slot) => rfd::FileDialog::new()
                    .set_title(format!("Fichier du stinger {}", slot.number()))
                    .add_filter("Vidéos avec alpha", &["webm", "mov", "mkv", "mp4", "avi"]),
            };
            let _ = tx.send(dialog.add_filter("Tous les fichiers", &["*"]).pick_file());
            ctx.request_repaint();
        });
    match spawned {
        Ok(_) => Some(Picker {
            pick: asked,
            result,
        }),
        Err(e) => {
            tracing::error!(error = %e, "cannot open the file dialog");
            None
        }
    }
}
