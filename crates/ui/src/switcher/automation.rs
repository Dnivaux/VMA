//! The « Automate » button and Réglages → Automates (Phase 7C, ADR 0020): the operator's
//! guard over the programs that switch in her place.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use egui::RichText;
use vma_engine::{Command, MAX_HOLD_SECS, MIN_HOLD_SECS};

use super::icons::{self, Icon};
use super::{Switcher, View, WARNING};

/// UTC wall clock, milliseconds since 1970 (the hold's countdown).
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Switcher {
    /// The button, always in the top bar, and the hold's countdown beside it (right to left).
    pub(super) fn automation_button(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        let automation = &view.state.automation;
        let mut on = automation.enabled;
        let names: Vec<&str> = automation
            .automates
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        let connected = if names.is_empty() {
            "Aucun automate connecté".to_owned()
        } else {
            format!("Connectés : {}", names.join(", "))
        };
        let what = if on {
            "Les automates peuvent commuter. Un geste de commutation vous rend la main"
        } else {
            "Automates coupés : leurs commandes sont refusées"
        };
        if icons::toggle(ui, &mut on, Icon::Bot, "Automate")
            .on_hover_text(format!("{what}.\n{connected}"))
            .changed()
        {
            self.send(ui, view, Command::SetAutomation { enabled: on });
        }
        if automation.enabled
            && let Some(until) = automation.held_until_ms
        {
            let left = until.saturating_sub(now_ms()).div_ceil(1000);
            ui.label(RichText::new(format!("Vous avez la main : {left} s")).color(WARNING))
                .on_hover_text("Les automates reprennent après ce délai sans geste de commutation");
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    /// Réglages → Automates.
    pub(super) fn automation_section(&mut self, ui: &mut egui::Ui, view: &View<'_>) {
        let automation = &view.state.automation;
        ui.label(RichText::new("Automates").strong());
        let mut secs = automation.hold_secs;
        ui.horizontal(|ui| {
            let label = ui.label("Après un geste de commutation, les automates attendent");
            ui.add(
                egui::DragValue::new(&mut secs)
                    .range(MIN_HOLD_SECS..=MAX_HOLD_SECS)
                    .suffix(" s"),
            )
            .labelled_by(label.id);
        });
        if secs != automation.hold_secs {
            self.send(ui, view, Command::SetAutomationHold { secs });
        }
        if automation.automates.is_empty() {
            ui.label("Aucun automate connecté (ils se connectent à l'API native).");
        } else {
            for automate in &automation.automates {
                ui.label(format!("• {}", automate.name));
            }
        }
    }
}
