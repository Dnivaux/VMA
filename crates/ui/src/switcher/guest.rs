//! Remote guests (Phase 7B, ADR 0019): « Ajouter → Invité à distance », then, in the settings
//! of the guest's input, its link (to copy and send, or its QR code to scan), a new link or
//! none (revoked), its state and the guests' server's.

use egui::{Color32, RichText};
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
                    let id = egui::Id::unique(("vma.guest_qr", input.id));
                    let mut shown = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
                    if icons::toggle(ui, &mut shown, Icon::QrCode, "QR code")
                        .on_hover_text("À scanner avec l'appareil photo du téléphone de l'invité")
                        .changed()
                    {
                        ui.data_mut(|d| d.insert_temp(id, shown));
                    }
                });
                let id = egui::Id::unique(("vma.guest_qr", input.id));
                if ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) {
                    qr_code(ui, &url);
                }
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

/// Side of the QR code of a link, points (quiet zone included): big enough for a phone held
/// at arm's length from the screen.
const QR_SIDE: f32 = 240.0;

/// Modules of white around the code (the quiet zone of ISO/IEC 18004).
const QUIET_ZONE: usize = 4;

/// The QR code of a guest's link.
fn qr_code(ui: &mut egui::Ui, url: &str) {
    qr_code_named(ui, url, "QR code du lien de l'invité");
}

/// The QR code of a link, dark on white whatever the theme (a phone reads it so); `name`:
/// what screen readers and tests call it.
pub(super) fn qr_code_named(ui: &mut egui::Ui, url: &str, name: &str) {
    let Some((width, dark)) = qr_modules(url) else {
        ui.label(RichText::new("Lien trop long pour un QR code").color(WARNING));
        return;
    };
    let modules = width + 2 * QUIET_ZONE;
    // Whole points per module, so that the modules stay sharp.
    let module = (QR_SIDE / modules as f32).floor().max(2.0);
    let side = module * modules as f32;
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, Color32::WHITE);
    for (i, _) in dark.iter().enumerate().filter(|(_, dark)| **dark) {
        let (row, col) = (i / width + QUIET_ZONE, i % width + QUIET_ZONE);
        let min = rect.min + egui::vec2(col as f32 * module, row as f32 * module);
        painter.rect_filled(
            egui::Rect::from_min_size(min, egui::Vec2::splat(module)),
            0.0,
            Color32::BLACK,
        );
    }
}

/// The modules of the QR code of `text`, row by row (`true` = dark), and its width in modules.
/// Error correction M: the code stays readable on a screen with a reflection.
pub(crate) fn qr_modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    let dark = code
        .to_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Some((code.width(), dark))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The QR code of a link reads back as that link (read by another decoder).
    #[test]
    fn the_qr_code_reads_back_as_the_link() {
        let url = "https://192.168.1.166:8443/invite/0123456789abcdef0123456789abcdef";
        let (width, dark) = qr_modules(url).unwrap();
        assert_eq!(dark.len(), width * width);
        // Drawn as on the screen: 4 pixels per module and the quiet zone.
        let scale = 4;
        let side = (width + 2 * QUIET_ZONE) * scale;
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(side, side, |x, y| {
            let (col, row) = (x / scale, y / scale);
            let inside = QUIET_ZONE..QUIET_ZONE + width;
            if inside.contains(&col) && inside.contains(&row) {
                let i = (row - QUIET_ZONE) * width + col - QUIET_ZONE;
                if dark[i] { 0 } else { 255 }
            } else {
                255
            }
        });
        let grids = image.detect_grids();
        assert_eq!(grids.len(), 1);
        let (_, content) = grids[0].decode().unwrap();
        assert_eq!(content, url);
    }
}
