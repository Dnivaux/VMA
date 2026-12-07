//! Réglages → Contrôleur web (Phase 8C, ADR 0022): open or closed, port, HTTPS, password,
//! the link and its QR code, « Nouveau lien ». « Appliquer » starts the servers again
//! ([`Switcher::take_web_request`]).

use egui::RichText;
use vma_api::ServerStatus;
use vma_api::web::WebSettings;

use super::{Switcher, View, WARNING};

/// The section's own state.
#[derive(Debug, Default)]
pub(super) struct WebUi {
    /// What is being changed, from the settings in use.
    draft: Option<WebSettings>,
    /// A password being typed.
    password: String,
    request: Option<WebSettings>,
}

impl Switcher {
    /// New settings for the web controller, once.
    pub fn take_web_request(&mut self) -> Option<WebSettings> {
        self.web_ui.request.take()
    }

    /// The section of the settings window.
    pub(super) fn web_section(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        ui.label(RichText::new("Contrôleur web").strong());
        let current = view.api.web_settings;
        let draft = self.web_ui.draft.get_or_insert_with(|| current.clone());
        ui.checkbox(
            &mut draft.open,
            "Ouvert aux tablettes et téléphones du réseau local",
        );
        if draft.open {
            ui.label(
                RichText::new(
                    "Qui a le lien pilote l'émission : « Nouveau lien » déconnecte toutes les \
                     tablettes.",
                )
                .small()
                .color(WARNING),
            );
        }
        ui.horizontal(|ui| {
            let label = ui.label("Port");
            ui.add(egui::DragValue::new(&mut draft.port).range(1024..=65535))
                .labelled_by(label.id);
            ui.checkbox(&mut draft.https, "HTTPS (certificat des invités)");
        });
        ui.horizontal(|ui| {
            let label = ui.label("Mot de passe");
            ui.add(
                egui::TextEdit::singleline(&mut self.web_ui.password)
                    .password(true)
                    .hint_text(if draft.password.is_empty() {
                        "aucun"
                    } else {
                        "posé"
                    })
                    .desired_width(140.0),
            )
            .labelled_by(label.id);
            if ui
                .add_enabled(!self.web_ui.password.is_empty(), egui::Button::new("Poser"))
                .clicked()
            {
                draft.set_password(&self.web_ui.password);
                self.web_ui.password.clear();
            }
            if !draft.password.is_empty() && ui.button("Retirer").clicked() {
                draft.set_password("");
            }
        });
        let (text, warn) = match view.api.web {
            ServerStatus::Listening(at) => (format!("Contrôleur web : à l'écoute sur {at}"), false),
            ServerStatus::Failed(why) => (format!("Contrôleur web fermé : {why}"), true),
            ServerStatus::Off => ("Contrôleur web : fermé".to_owned(), false),
        };
        let text = RichText::new(text).small();
        ui.label(if warn {
            text.color(WARNING)
        } else {
            text.weak()
        });
        let changed = *draft != *current;
        let draft = draft.clone();
        if current.serves() && matches!(view.api.web, ServerStatus::Listening(_)) {
            let link = current.link(view.api.web_host);
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&link).monospace()).selectable(true));
                if ui.button("Copier").clicked() {
                    ui.ctx().copy_text(link.clone());
                }
            });
            super::guest::qr_code_named(ui, &link, "QR code du contrôleur web");
            if ui
                .button("Nouveau lien")
                .on_hover_text("Un autre lien : toutes les tablettes sont déconnectées")
                .clicked()
            {
                let mut fresh = current.clone();
                fresh.new_link();
                self.web_ui.request = Some(fresh);
                self.web_ui.draft = None;
            }
        }
        if ui
            .add_enabled(changed, egui::Button::new("Appliquer au contrôleur web"))
            .on_hover_text("Ferme le contrôleur web puis le rouvre avec ces réglages")
            .clicked()
        {
            self.web_ui.request = Some(draft);
            self.web_ui.draft = None;
        }
    }
}
