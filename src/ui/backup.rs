//! Carte « Sauvegarde de la configuration » (page Comptes) : export chiffré par un mot de
//! passe et import (remplace la configuration actuelle). Le chiffrement est dans
//! `server::backup`.

use crate::app::App;
use crate::server::backup::{self, BackupError};
use rusty_ui::{self as ui_kit, tokens as tk, ButtonKind, Text, Tone};
use std::path::PathBuf;

/// Saisies de la carte (jamais enregistrées).
#[derive(Default)]
pub struct BackupForm {
    pub password: String,
    pub confirm: String,
    /// Fichier choisi pour l'import, en attente du mot de passe.
    pub import_file: Option<PathBuf>,
    pub import_password: String,
}

pub fn card(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang.clone();
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("backup.title")).color(tk::TEXT_SECONDARY));
    let (mut export, mut pick, mut import, mut cancel) = (false, false, false, false);
    ui_kit::card(ui, |ui| {
        ui.label(Text::Body.rich(lang.t("backup.help")).color(tk::TEXT_SECONDARY));
        ui.add_space(tk::SPACE_2);
        let f = &mut app.backup;
        ui_kit::password_field(ui, &mut f.password, None, Some(&lang.t("backup.password")));
        ui_kit::password_field(ui, &mut f.confirm, None, Some(&lang.t("backup.password_confirm")));
        ui.add_space(tk::SPACE_1);
        ui.horizontal(|ui| {
            export = ui_kit::button_icon(ui, ui_kit::icons::phosphor::EXPORT, &lang.t("backup.export"), ButtonKind::Secondary).clicked();
            pick = ui_kit::button_icon(ui, ui_kit::icons::phosphor::DOWNLOAD_SIMPLE, &lang.t("backup.import"), ButtonKind::Secondary).clicked();
        });
        if let Some(file) = &f.import_file {
            ui.add_space(tk::SPACE_2);
            ui_kit::banner(ui, Tone::Warning, &lang.t("backup.import_warning"), Some(&file.display().to_string()));
            ui_kit::password_field(ui, &mut f.import_password, None, Some(&lang.t("backup.password")));
            ui.horizontal(|ui| {
                import = ui_kit::button(ui, &lang.t("backup.import_confirm"), ButtonKind::Primary).clicked();
                cancel = ui_kit::button(ui, &lang.t("backup.cancel"), ButtonKind::Secondary).clicked();
            });
        }
    });
    if export {
        run_export(app);
    }
    if pick {
        app.backup.import_file = rfd::FileDialog::new().add_filter("Rusty Checklist Server", &[backup::EXTENSION]).pick_file();
        app.backup.import_password.clear();
    }
    if cancel {
        app.backup.import_file = None;
        app.backup.import_password.clear();
    }
    if import {
        run_import(app);
    }
}

fn run_export(app: &mut App) {
    let lang = app.lang.clone();
    let f = &app.backup;
    if f.password.chars().count() < backup::MIN_PASSWORD {
        let text = lang.tf("backup.too_short", &[("count", &backup::MIN_PASSWORD.to_string())]);
        app.toasts.push(Tone::Error, lang.t("backup.failed"), text);
        return;
    }
    if f.password != f.confirm {
        app.toasts.push(Tone::Error, lang.t("backup.failed"), lang.t("backup.mismatch"));
        return;
    }
    let name = format!("{}-config.{}", crate::app::APP_ID, backup::EXTENSION);
    let Some(dest) = rfd::FileDialog::new().set_file_name(name).add_filter("Rusty Checklist Server", &[backup::EXTENSION]).save_file() else { return };
    let bundle = backup::collect(&app.work_dir, &app.settings.server, crate::app::APP_ID, crate::app::VERSION);
    let result = backup::seal(&bundle, &f.password).and_then(|data| std::fs::write(&dest, data).map_err(|e| BackupError::Io(e.to_string())));
    match result {
        Ok(()) => {
            app.backup.password.clear();
            app.backup.confirm.clear();
            app.toasts.push(Tone::Success, lang.t("backup.exported"), dest.display().to_string());
        }
        Err(e) => {
            app.toasts.push(Tone::Error, lang.t("backup.failed"), e.to_string());
        }
    }
}

fn run_import(app: &mut App) {
    let lang = app.lang.clone();
    let Some(file) = app.backup.import_file.clone() else { return };
    let opened = std::fs::read(&file).map_err(|e| BackupError::Io(e.to_string())).and_then(|data| backup::open(&data, &app.backup.import_password));
    let bundle = match opened {
        Ok(b) => b,
        Err(e) => {
            let text = match e {
                BackupError::WrongPassword => lang.t("backup.wrong_password"),
                BackupError::Format => lang.t("backup.bad_file"),
                BackupError::Io(e) => e,
            };
            app.toasts.push(Tone::Error, lang.t("backup.failed"), text);
            return;
        }
    };
    if let Err(e) = backup::restore(&bundle, &app.work_dir) {
        app.toasts.push(Tone::Error, lang.t("backup.failed"), e.to_string());
        return;
    }
    app.settings.server = bundle.server;
    app.save_settings();
    // Comptes relus dans l'objet partagé avec le serveur en marche.
    let fresh = crate::server::accounts::Accounts::load(&app.work_dir);
    if let Ok(mut acc) = app.accounts.write() {
        *acc = fresh;
    }
    app.server_form.folders.clear();
    // Partages et réglages : le serveur redémarre pour les relire (fenêtre ou service).
    if app.server.is_some() {
        app.stop_server();
        app.start_server();
    }
    if let Some(ctrl) = app.service.as_mut() {
        if matches!(ctrl.state(), Some(rusty_server::service::State::Running(_))) {
            ctrl.run(rusty_server::service::Action::Restart);
        }
    }
    app.backup = BackupForm::default();
    app.toasts.push(Tone::Success, lang.t("backup.imported"), file.display().to_string());
}
