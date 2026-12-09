//! Fenêtre des paramètres (rouage de l'en-tête) : réglages généraux et « À propos »
//! (avec la signature du programme et l'export du journal).

use crate::app::{App, AUTHORS, LICENSE, REPOSITORY};
use rusty_ui::{self as ui_kit, tokens as tk, Text};

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.show_settings {
        return;
    }
    let title = app.lang.t("settings.title");
    let info = app.app_info();
    let mut open = true;
    let mut check_updates = app.settings.common.check_updates;
    let lang = app.lang.clone();
    let (checking, mut check_now) = (app.checking_update(), false);
    let signature = app.signature.clone();
    let mut export_log = false;
    // Démarrer avec l'ordinateur : (installé ?, action en cours).
    let startup = app_service_state(app);
    let mut startup_set: Option<bool> = None;
    ui_kit::dialog(
        ctx,
        "settings",
        ui_kit::icons::GEAR,
        &title,
        &mut open,
        |ui| {
            ui.spacing_mut().item_spacing.y = tk::SPACE_3;
            // Démarrer avec l'ordinateur : le serveur tourne en service (Windows : tâche au
            // démarrage ; Linux : systemd), même sans session ouverte.
            let installed = startup.0;
            let mut on = installed.unwrap_or(false);
            let text = lang.t(if on { "settings.on" } else { "settings.off" });
            ui_kit::setting_row(ui, &lang.t("service.start_with_pc"), Some(&lang.t("service.start_with_pc_help")), |ui| {
                ui.add_enabled_ui(installed.is_some() && !startup.1, |ui| {
                    if ui_kit::slider2(ui, &mut on, &text).changed() {
                        startup_set = Some(on);
                    }
                });
                if startup.1 {
                    ui.spinner();
                }
            });
            ui_kit::setting_row(ui, &lang.t("settings.check_updates"), Some(&lang.t("settings.check_updates_help")), |ui| {
                let text = lang.t(if check_updates { "settings.on" } else { "settings.off" });
                ui_kit::slider2(ui, &mut check_updates, &text);
            });
            ui.separator();
            ui.add_enabled_ui(!checking, |ui| {
                if ui_kit::button_icon(ui, ui_kit::icons::UPDATE, &lang.t("kit.update_check_now"), ui_kit::ButtonKind::Secondary).clicked() {
                    check_now = true;
                }
            });
            ui.separator();
            ui.label(Text::Heading.rich(lang.t("settings.about")).color(tk::TEXT_PRIMARY));
            ui.label(Text::BodyStrong.rich(&info.name).color(tk::TEXT_PRIMARY));
            ui.label(Text::Body.rich(&info.description).color(tk::TEXT_SECONDARY));
            egui::Grid::new("about_grid").num_columns(2).spacing([tk::SPACE_4, tk::SPACE_1]).show(ui, |ui| {
                for (k, v) in [("settings.version", info.version.as_str()), ("settings.license", LICENSE), ("settings.repository", REPOSITORY), ("settings.authors", AUTHORS)] {
                    ui.label(Text::Label.rich(lang.t(k)).color(tk::TEXT_SECONDARY));
                    ui.label(Text::Body.rich(v).color(tk::TEXT_PRIMARY));
                    ui.end_row();
                }
            });
            ui.add_space(tk::SPACE_2);
            if ui_kit::signature_section(ui, &|k| lang.t(k), &signature) {
                export_log = true;
            }
        },
        |_| {},
    );
    if check_updates != app.settings.common.check_updates {
        app.settings.common.check_updates = check_updates;
        app.save_settings();
    }
    if check_now {
        app.start_update_check(true);
    }
    if let Some(on) = startup_set {
        app.set_start_with_computer(on);
    }

    if export_log {
        app.export_log();
    }
    app.show_settings = open;
}

/// État du réglage « Démarrer avec l'ordinateur » : (installé ? `None` tant qu'inconnu, action
/// en cours).
fn app_service_state(app: &App) -> (Option<bool>, bool) {
    app.service.as_ref().map(|c| (c.installed(), c.busy())).unwrap_or((None, false))
}
