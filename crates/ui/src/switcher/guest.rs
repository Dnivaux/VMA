//! Remote guests (Phase 7B, ADR 0019): « Ajouter → Invité à distance », then, in the settings
//! of the guest's input, its link (to copy and send), a new link or none (revoked), its state
//! and the guests' server's.

use egui::RichText;
use vma_api::ServerStatus;
use vma_engine::{Command, InputSpec, InputState, InputStatus, MAX_GUESTS, Secret};

use super::icons::{self, Icon};
use super::{Switcher, View, WARNING};

impl Switcher {
    /// « Invité à distance » in the « Ajouter » menu (greyed beyond [`MAX_GUESTS`]).
    pub(super) fn guest_menu_entry(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        let guests = view
            .state
            .inputs
            .iter()
            .filter(|i| matches!(i.spec, InputSpec::Guest { .. }))
            .count();
        let entry = ui
            .add_enabled(
                guests < MAX_GUESTS,
                icons::button(Icon::UserPlus, "Invité à distance"),
            )
            .on_hover_text(
                "Un invité qui envoie sa caméra et son micro depuis son navigateur, \
                 par un lien ; il reçoit l'émission en retour",
            )
            .on_disabled_hover_text(format!("{MAX_GUESTS} invités au plus"));
        if entry.clicked() {
            match vma_engine::new_guest_token() {
                Ok(token) => {
                    let name = format!("Invité {}", guests + 1);
                    self.send(
                        ui,
                        view,
                        Command::AddInput {
                            spec: InputSpec::Guest { token },
                            name: Some(name),
                        },
                    );
                }
                Err(e) => tracing::error!(error = %e, "no random link for a guest"),
            }
            ui.close();
        }
    }

    /// The « Invité » section of the settings of a guest's input.
    pub(super) fn guest_settings(
        &mut self,
        ui: &mut egui::Ui,
        view: &View<'_>,
        input: &InputState,
    ) {
        let InputSpec::Guest { token } = &input.spec else {
            return;
        };
        ui.separator();
        ui.label(RichText::new("Invité").strong());
        let state = match &input.status {
            InputStatus::Live { .. } => RichText::new("Connecté"),
            InputStatus::Starting => RichText::new("En attente de l'invité").weak(),
            InputStatus::SignalLost { .. } => {
                RichText::new("Déconnecté : en attente de son retour").color(WARNING)
            }
        };
        ui.label(state);
        let link = token.expose().filter(|t| !t.is_empty());
        match (link, view.api.guests) {
            (Some(token), ServerStatus::Listening(at)) => {
                let url = format!(
                    "https://{}:{}/invite/{token}",
                    view.api.guest_host,
                    at.port()
                );
                ui.horizontal(|ui| {
                    let mut shown = url.clone();
                    let label = ui.label("Lien");
                    ui.add(
                        egui::TextEdit::singleline(&mut shown)
                            .interactive(false)
                            .desired_width(360.0),
                    )
                    .labelled_by(label.id);
                    if ui
                        .add(icons::button(Icon::Copy, "Copier le lien"))
                        .clicked()
                    {
                        ui.ctx().copy_text(url.clone());
                    }
                });
                ui.label(
                    RichText::new(if view.api.guest_settings.provided {
                        "À envoyer à l'invité seulement."
                    } else {
                        "À envoyer à l'invité seulement. À sa première visite, son navigateur \
                         l'avertit que le certificat de VMA n'est pas reconnu : il l'accepte."
                    })
                    .small()
                    .weak(),
                );
            }
            (Some(_), ServerStatus::Failed(reason)) => {
                ui.label(
                    RichText::new(format!("Serveur des invités non démarré : {reason}"))
                        .color(WARNING),
                );
            }
            (Some(_), _) => {
                ui.label(RichText::new("Serveur des invités : démarrage…").weak());
            }
            (None, _) => {
                let why = if matches!(token, Secret::Redacted) {
                    "Lien perdu (relu depuis un journal)"
                } else {
                    "Aucun lien : révoqué"
                };
                ui.label(RichText::new(why).weak());
            }
        }
        ui.horizontal(|ui| {
            if ui
                .add(icons::button(Icon::RefreshCw, "Nouveau lien"))
                .on_hover_text("L'ancien lien ne marche plus ; la session en cours s'arrête")
                .clicked()
            {
                match vma_engine::new_guest_token() {
                    Ok(token) => self.send(
                        ui,
                        view,
                        Command::SetGuestLink {
                            input: input.id,
                            token,
                        },
                    ),
                    Err(e) => tracing::error!(error = %e, "no random link for a guest"),
                }
            }
            if ui
                .add_enabled(link.is_some(), icons::button(Icon::Ban, "Révoquer"))
                .on_hover_text("Le lien ne marche plus ; la session en cours s'arrête")
                .clicked()
            {
                self.send(
                    ui,
                    view,
                    Command::SetGuestLink {
                        input: input.id,
                        token: Secret::none(),
                    },
                );
            }
        });
    }
}
