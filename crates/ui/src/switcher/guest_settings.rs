//! Réglages → Invités à distance (ADR 0019, question A): VMA's self-signed certificate, or
//! the operator's (its chain, its key, the name the links give); what became of the guests'
//! server. « Appliquer » starts it again ([`Switcher::take_guest_request`]).

use std::path::PathBuf;

use egui::RichText;
use vma_api::ServerStatus;
use vma_api::guests::GuestSettings;

use super::icons::{self, Icon};
use super::{Switcher, View, WARNING};

/// A file of the provided certificate, chosen in the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestFile {
    /// The certificate chain (PEM).
    Certificate,
    /// Its private key (PEM).
    Key,
}

impl Switcher {
    /// New settings for the guests' server, once.
    pub fn take_guest_request(&mut self) -> Option<GuestSettings> {
        self.guest_server.request.take()
    }

    /// A file of the certificate to choose in the dialog, once.
    pub fn take_guest_file_request(&mut self) -> Option<GuestFile> {
        self.guest_server.file_request.take()
    }

    /// Puts a file chosen in the dialog into the settings being edited.
    pub fn set_guest_file(&mut self, which: GuestFile, path: PathBuf) {
        if let Some(draft) = &mut self.guest_server.draft {
            match which {
                GuestFile::Certificate => draft.cert = path,
                GuestFile::Key => draft.key = path,
            }
        }
    }

    /// The section of the settings window.
    pub(super) fn guest_server_section(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        ui.label(RichText::new("Invités à distance").strong());
        let (text, warn) = match view.api.guests {
            ServerStatus::Listening(at) => {
                (format!("Serveur des invités : à l'écoute sur {at}"), false)
            }
            ServerStatus::Failed(why) => (format!("Serveur des invités non démarré : {why}"), true),
            ServerStatus::Off => (
                "Serveur des invités : fermé tant qu'aucun invité n'a de lien".to_owned(),
                false,
            ),
        };
        let text = RichText::new(text).small();
        ui.label(if warn {
            text.color(WARNING)
        } else {
            text.weak()
        });
        let draft = self
            .guest_server
            .draft
            .get_or_insert_with(|| view.api.guest_settings.clone());
        ui.radio_value(
            &mut draft.provided,
            false,
            "Certificat auto-signé de VMA (l'invité accepte un avertissement une fois)",
        );
        ui.radio_value(&mut draft.provided, true, "Certificat fourni");
        if draft.provided {
            let mut asked = None;
            for (label, path, which) in [
                ("Certificat (PEM)", &draft.cert, GuestFile::Certificate),
                ("Clé privée (PEM)", &draft.key, GuestFile::Key),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    if ui
                        .add(icons::button(Icon::FolderOpen, "Choisir…"))
                        .on_hover_text(label)
                        .clicked()
                    {
                        asked = Some(which);
                    }
                });
                if path.as_os_str().is_empty() {
                    ui.label(RichText::new("aucun").color(WARNING));
                } else {
                    let shown = path.display().to_string();
                    ui.add(egui::Label::new(RichText::new(&shown).monospace()).truncate())
                        .on_hover_text(shown);
                }
            }
            ui.horizontal(|ui| {
                let name = ui.label("Nom dans les liens");
                ui.add(
                    egui::TextEdit::singleline(&mut draft.host)
                        .hint_text(view.api.guest_host)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(name.id);
            });
            if asked.is_some() {
                self.guest_server.file_request = asked;
            }
            ui.label(
                RichText::new(
                    "Le certificat : la chaîne complète, celui du serveur en premier. Le nom : \
                     celui pour lequel le certificat a été fait, qui mène à cette machine sur \
                     le réseau des invités ; vide, les liens donnent l'adresse de cette machine.",
                )
                .small()
                .weak(),
            );
        }
        let Some(draft) = &self.guest_server.draft else {
            return;
        };
        let changed = draft != view.api.guest_settings;
        let complete = draft.is_complete();
        if ui
            .add_enabled(
                changed && complete,
                egui::Button::new("Appliquer au serveur des invités"),
            )
            .on_hover_text(
                "Ferme le serveur des invités (et les API de contrôle, qui partagent son \
                 moteur) puis les rouvre avec ces réglages ; un invité en direct le reste",
            )
            .on_disabled_hover_text(if complete {
                "Rien n'a changé"
            } else {
                "Choisir le certificat et sa clé"
            })
            .clicked()
        {
            self.guest_server.request = self.guest_server.draft.take();
        }
    }
}

/// The section's own state.
#[derive(Debug, Default)]
pub(super) struct GuestServerUi {
    /// What is being set, from the settings in use.
    draft: Option<GuestSettings>,
    request: Option<GuestSettings>,
    file_request: Option<GuestFile>,
}
