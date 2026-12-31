//! État de Rusty Checklist Server : serveur en marche, comptes, mode service, tâches du kit
//! (réseau, langues, mise à jour vérifiée, signature) et châssis de la charte (menu
//! latéral, barre d'outils, barre d'état, fenêtres communes).
//!
//! Programme serveur pur : pas d'éditeur ni de listes ouvertes (c'est le rôle du client
//! `rusty_checklist`). Deux pages : « Serveur » (dossiers, réseau, service) et « Comptes »
//! (utilisateurs, groupes, droits, export chiffré).

use crate::lang::{self, Lang};
use rusty_core::settings::CommonSettings;
use rusty_core::update::{self, Release, UpdateStatus};
use rusty_ui::rusty_logo::{Logo, LogoAnim};
use rusty_ui::{self as ui_kit, Tone};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, RwLock};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Identifiant (dossier portable, journal, dépôt, mises à jour, service).
pub const APP_ID: &str = "rusty_checklist_server";
pub const APP_NAME: &str = "Rusty Checklist Server";
pub const LICENSE: &str = env!("CARGO_PKG_LICENSE");
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
pub const AUTHORS: &str = env!("CARGO_PKG_AUTHORS");

/// Agent HTTP générique (jamais d'information personnelle).
pub fn user_agent() -> String {
    format!("{APP_ID}/{VERSION}")
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub common: CommonSettings,
    /// Dossiers partagés, réseau, démarrage automatique.
    #[serde(default)]
    pub server: crate::server::ServerSettings,
    /// « Démarrer avec l'ordinateur » déjà proposé (activé par défaut une seule fois).
    #[serde(default)]
    pub startup_offered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Dossiers partagés, adresses, certificat, mode service.
    Server,
    /// Comptes, groupes et droits.
    Accounts,
}

/// Sections du menu : (section, clé de langue, icône).
pub const SECTIONS: [(Section, &str, &str); 2] = [
    (Section::Server, "nav.server", ui_kit::icons::phosphor::GLOBE_HEMISPHERE_WEST),
    (Section::Accounts, "nav.accounts", ui_kit::icons::phosphor::USERS_THREE),
];

pub struct App {
    pub lang: Lang,
    pub work_dir: PathBuf,
    pub settings: Settings,
    pub logo: Logo,
    pub toasts: ui_kit::Toasts,
    pub zones: ui_kit::Zones,
    pub key_help: ui_kit::KeyHelp,
    pub signature: ui_kit::SignatureBadge,
    signature_rx: Option<Receiver<ui_kit::SignatureBadge>>,
    pub show_language: bool,
    pub show_settings: bool,
    pub show_update: bool,
    pub online: Option<bool>,
    net_rx: Option<Receiver<bool>>,
    lang_rx: Option<Receiver<Result<usize, String>>>,
    pub update: Option<Release>,
    update_rx: Option<Receiver<UpdateStatus>>,
    update_manual: bool,
    pub install_rx: Option<Receiver<Result<(), String>>>,
    args_rx: Receiver<Vec<String>>,

    pub section: Section,
    /// Serveur en marche (dans ce programme ; en mode service, c'est le service qui le fait
    /// tourner), comptes partagés avec lui, saisies de la page.
    pub server: Option<crate::server::Server>,
    pub accounts: Arc<RwLock<crate::server::accounts::Accounts>>,
    pub server_form: crate::ui::server::ServerForm,
    /// Mode service du serveur (état lu en arrière-plan, actions sans bloquer la fenêtre).
    pub service: Option<rusty_server::service::Controller>,
    /// Recherche des serveurs du réseau (page « Serveur » : autres serveurs déjà présents).
    pub discovery: crate::server::discovery::Discovery,
    /// Export / import chiffrés de la configuration (page Comptes).
    pub backup: crate::ui::backup::BackupForm,
    /// Comptes changés par le service (page web Administration, client) : relus ici aussi.
    accounts_watch: crate::server::accounts::Watcher,
    accounts_polled: f64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, lang: Lang, work_dir: PathBuf, settings: Settings, args_rx: Receiver<Vec<String>>, rolled_back: Option<String>) -> Self {
        ui_kit::install(&cc.egui_ctx);
        let tr = lang.clone();
        ui_kit::set_texts(&cc.egui_ctx, ui_kit::KitTexts::from_lookup(|k| tr.t(k)));
        let mut logo = Logo::new(LogoAnim::Scan);
        logo.play_launch(0.0);
        let work_dir_for_watch = work_dir.clone();
        let mut app = Self {
            lang,
            work_dir,
            settings,
            logo,
            toasts: ui_kit::Toasts::default(),
            zones: ui_kit::Zones::default(),
            key_help: ui_kit::KeyHelp::default(),
            signature: ui_kit::SignatureBadge::Checking,
            signature_rx: Some(spawn_signature_check()),
            show_language: false,
            show_settings: false,
            show_update: false,
            online: None,
            net_rx: Some(rusty_core::net::check_in_background(user_agent())),
            lang_rx: None,
            update: None,
            update_rx: None,
            update_manual: false,
            install_rx: None,
            args_rx,
            section: Section::Server,
            server: None,
            accounts: Default::default(),
            server_form: Default::default(),
            service: None,
            discovery: Default::default(),
            backup: Default::default(),
            accounts_watch: crate::server::accounts::Watcher::new(&work_dir_for_watch),
            accounts_polled: 0.0,
        };
        // Première ouverture après la séparation : comptes, certificat et dossiers du serveur
        // intégré à l'ancien Rusty Checklist repris ici (voir `migrate`).
        if let Some(old) = crate::migrate::import_legacy(&app.work_dir, &mut app.settings.server) {
            app.save_settings();
            app.toasts.push(Tone::Success, app.lang.t("server.imported_legacy"), old.display().to_string());
        }
        app.accounts = Arc::new(RwLock::new(crate::server::accounts::Accounts::load(&app.work_dir)));
        // Programme serveur : le serveur démarre dès l'ouverture de la fenêtre (sinon personne
        // ne peut se connecter), sauf si le mode service le fait déjà tourner (même port).
        if !service_running(&app.work_dir) {
            app.start_server();
        }
        if let Some(v) = rolled_back {
            let text = app.lang.tf("kit.update_restored_text", &[("version", &v)]);
            app.toasts.push(Tone::Warning, app.lang.t("kit.update_restored"), text);
        }
        app
    }

    pub fn start_server(&mut self) {
        if self.server.is_some() {
            return;
        }
        // Nom saisi librement (tirets compris) : mis en forme DNS seulement au démarrage.
        let name = rusty_server::net::dns_label(&self.settings.server.machine_name);
        if name != self.settings.server.machine_name {
            self.settings.server.machine_name = if name.is_empty() { crate::server::ServerSettings::default().machine_name } else { name };
            self.save_settings();
        }
        let lang = self.lang.clone();
        let texts: crate::server::web::Texts = Arc::new(move |k: &str| lang.t(k));
        match crate::server::Server::start(&self.settings.server, &self.work_dir, self.accounts.clone(), texts) {
            Ok(s) => {
                self.toasts.push(Tone::Success, self.lang.t("server.started"), s.info.urls.first().cloned().unwrap_or_default());
                self.server = Some(s);
            }
            Err(e) => {
                let text = match e.as_str() {
                    "root" => self.lang.t("server.error_root"),
                    other => other.to_string(),
                };
                self.toasts.push(Tone::Error, self.lang.t("server.error"), text);
            }
        }
    }

    pub fn stop_server(&mut self) {
        if let Some(s) = self.server.take() {
            s.stop();
        }
    }

    /// Reprise manuelle des données de l'ancien Rusty Checklist (dossier choisi), quand la
    /// reprise automatique ne l'a pas trouvé (installation ailleurs, autre système).
    pub fn import_legacy_from(&mut self, dir: &std::path::Path) {
        match crate::migrate::import_dir(dir, &self.work_dir, &mut self.settings.server) {
            Ok(()) => {
                self.save_settings();
                let fresh = crate::server::accounts::Accounts::load(&self.work_dir);
                if let Ok(mut acc) = self.accounts.write() {
                    *acc = fresh;
                }
                if self.server.is_some() {
                    self.stop_server();
                    self.start_server();
                }
                self.toasts.push(Tone::Success, self.lang.t("server.imported_legacy"), dir.display().to_string());
            }
            Err(e) => {
                let text = if e == "empty" { self.lang.t("server.import_legacy_none") } else { e };
                self.toasts.push(Tone::Error, self.lang.t("server.error"), text);
            }
        }
    }

    /// Mode service, à chaque image : état relu en arrière-plan, fin des actions annoncée,
    /// et « Démarrer avec l'ordinateur » activé par défaut au premier lancement (voir
    /// `rusty_server::service::Controller::offer_default`).
    fn service_tick(&mut self, ctx: &egui::Context) {
        use rusty_server::service::{Action, Controller, Service};
        if self.service.is_none() {
            self.service = Service::current(APP_ID, APP_NAME, &self.work_dir).map(Controller::new);
        }
        let Some(ctrl) = self.service.as_mut() else { return };
        if let Some((action, result)) = ctrl.tick() {
            let key = match action {
                Action::Install => "service.installed",
                Action::Restart => "service.restarted",
                Action::Uninstall => "service.removed",
                Action::Stop => "service.stopped_done",
                Action::Start => "service.started",
            };
            match result {
                Ok(()) => self.toasts.push(Tone::Success, self.lang.t(key), String::new()),
                Err(e) => self.toasts.push(Tone::Error, self.lang.t("service.failed"), e),
            };
        }
        let mut offered = self.settings.startup_offered;
        let installing = ctrl.offer_default(&mut offered);
        if offered != self.settings.startup_offered {
            self.settings.startup_offered = offered;
            self.save_settings();
        }
        if installing {
            // Le service prend le port : le serveur de la fenêtre s'arrête d'abord.
            self.stop_server();
            self.toasts.push(Tone::Info, self.lang.t("service.startup_asked"), self.lang.t("service.startup_asked_text"));
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
    }

    /// Réglage « Démarrer avec l'ordinateur » : installe ou retire le service.
    pub fn set_start_with_computer(&mut self, on: bool) {
        use rusty_server::service::Action;
        if on {
            self.stop_server();
        }
        if let Some(c) = self.service.as_mut() {
            c.run(if on { Action::Install } else { Action::Uninstall });
        }
    }

    pub fn save_settings(&self) {
        if let Err(e) = rusty_core::settings::save(&self.work_dir, &self.settings) {
            log::warn!("Réglages non enregistrés : {e}");
        }
    }

    pub fn reload_language(&mut self, ctx: &egui::Context) {
        self.lang = lang::load(&self.work_dir, &self.settings.common.language);
        let tr = self.lang.clone();
        ui_kit::set_texts(ctx, ui_kit::KitTexts::from_lookup(|k| tr.t(k)));
    }

    /// « Exporter le journal » (À propos) : dossier personnel et nom du compte masqués.
    pub fn export_log(&mut self) {
        let Some(dest) = rfd::FileDialog::new().set_file_name(format!("{APP_ID}-journal.log")).add_filter("Log", &["log", "txt"]).save_file() else {
            return;
        };
        let log = self.work_dir.join(format!("{APP_ID}.log"));
        match rusty_core::journal::export(&log, &dest) {
            Ok(()) => {
                self.toasts.push(Tone::Success, self.lang.t("kit.log_exported"), dest.display().to_string());
            }
            Err(e) => {
                self.toasts.push(Tone::Error, self.lang.t("kit.log_exported"), e.to_string());
            }
        }
    }

    /// Réseau, langues distantes, mise à jour, signature, second lancement.
    fn poll_kit(&mut self, ctx: &egui::Context) {
        if let Some(online) = self.net_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.net_rx = None;
            self.online = Some(online);
            if online {
                let (dir, ua) = (self.work_dir.clone(), user_agent());
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(rusty_core::lang::refresh_remote(APP_ID, lang::PACKS, &dir, &ua));
                });
                self.lang_rx = Some(rx);
                if self.settings.common.check_updates {
                    self.start_update_check(false);
                }
            }
        }
        if let Some(Ok(n)) = self.lang_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.lang_rx = None;
            if n > 0 {
                self.reload_language(ctx);
            }
        }
        if let Some(sig) = self.signature_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.signature = sig;
            self.signature_rx = None;
        }
        if let Some(status) = self.update_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.update_rx = None;
            let manual = std::mem::take(&mut self.update_manual);
            match status {
                // Proposée aussi au démarrage (le badge seul passait inaperçu).
                UpdateStatus::Available(release) => {
                    let _ = manual;
                    self.update = Some(release);
                    self.show_update = true;
                }
                UpdateStatus::UpToDate => {
                    if manual {
                        self.toasts.push(Tone::Success, self.lang.t("kit.update_up_to_date"), String::new());
                    }
                }
                UpdateStatus::RateLimited => {
                    self.toasts.push(Tone::Warning, self.lang.t("kit.update_rate_limited"), String::new());
                }
                UpdateStatus::Failed(e) => {
                    log::warn!("Vérification des mises à jour impossible : {e}");
                    if manual {
                        self.toasts.push(Tone::Error, self.lang.t("kit.update_failed"), e);
                    }
                }
            }
        }
        if let Some(result) = self.install_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.install_rx = None;
            match result {
                Ok(()) => {
                    // Le serveur de cette fenêtre s'arrête proprement avant le redémarrage.
                    self.stop_server();
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = std::process::Command::new(exe).spawn();
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(e) => {
                    self.show_update = false;
                    self.toasts.push(Tone::Error, self.lang.t("kit.update_failed"), e);
                }
            }
        }
        // Second lancement : la fenêtre ouverte revient au premier plan.
        if self.args_rx.try_iter().count() > 0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    pub fn start_update_check(&mut self, manual: bool) {
        if self.update_rx.is_some() {
            return;
        }
        let (dir, ua) = (self.work_dir.clone(), user_agent());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let f = if manual { update::check_now } else { update::check_throttled };
            let _ = tx.send(f(&dir, APP_ID, APP_ID, VERSION, &ua));
        });
        self.update_rx = Some(rx);
        self.update_manual = manual;
    }

    pub fn checking_update(&self) -> bool {
        self.update_rx.is_some()
    }

    fn start_install(&mut self) {
        let Some(release) = self.update.clone() else { return };
        let (dir, ua) = (self.work_dir.clone(), user_agent());
        let (checksum_text, unsigned_text) = (self.lang.t("kit.update_checksum"), self.lang.t("kit.update_unsigned"));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = update::install(&release, VERSION, &dir, &ua).map_err(|e| match e {
                update::UpdateError::Checksum => checksum_text,
                update::UpdateError::Unsigned => unsigned_text,
                other => other.to_string(),
            });
            let _ = tx.send(r);
        });
        self.install_rx = Some(rx);
    }

    pub fn app_info(&self) -> ui_kit::AppInfo {
        ui_kit::AppInfo { name: APP_NAME.into(), description: self.lang.t("app.description"), version: VERSION.into() }
    }

    fn kit_windows(&mut self, ctx: &egui::Context) {
        let lang = self.lang.clone();
        let tr = |k: &str| lang.t(k);
        let langs: Vec<(String, String)> = rusty_core::lang::STEMS.iter().map(|s| (s.to_string(), rusty_core::lang::language_name(lang::PACKS, s))).collect();
        let folder = self.work_dir.join("lang").display().to_string();
        if let Some(stem) = ui_kit::language_window(ctx, &mut self.show_language, &tr, &lang.stem, &langs, &folder) {
            self.settings.common.language = stem;
            self.save_settings();
            self.reload_language(ctx);
        }
        crate::ui::settings::show(self, ctx);
        let rows = crate::keys::help_rows(&lang);
        ui_kit::help_window(ctx, &mut self.key_help, &tr, &rows);
        if let Some(v) = self.update.as_ref().map(|r| r.version.clone()) {
            let installing = self.install_rx.is_some();
            if ui_kit::update_window(ctx, &mut self.show_update, &tr, &v, installing) == ui_kit::UpdateChoice::Install && !installing {
                self.start_install();
            }
        }
    }

    /// Raccourcis : passer d'une page à l'autre.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let pressed = |k: Key| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, k)));
        if pressed(Key::Num1) {
            self.section = Section::Server;
        }
        if pressed(Key::Num2) {
            self.section = Section::Accounts;
        }
    }
}

/// Le serveur tourne-t-il en service (fichier d'état récent) ?
fn service_running(work_dir: &std::path::Path) -> bool {
    rusty_server::service::Service::current(APP_ID, APP_NAME, work_dir).is_some_and(|s| matches!(s.state(), rusty_server::service::State::Running(_)))
}

/// Signature de l'exécutable, lue en arrière-plan au démarrage.
fn spawn_signature_check() -> Receiver<ui_kit::SignatureBadge> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        use rusty_core::signature::{check_self, Signature};
        let badge = match check_self() {
            Signature::Trusted { signer, timestamped } => ui_kit::SignatureBadge::Signed { signer, timestamped },
            Signature::Unknown(_) if !cfg!(windows) => ui_kit::SignatureBadge::Unsupported,
            _ => ui_kit::SignatureBadge::NotSigned,
        };
        let _ = tx.send(badge);
    });
    rx
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_server();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.service_tick(ctx);
        self.zones.begin_frame(ctx);
        self.key_help.begin_frame(ctx);
        self.poll_kit(ctx);
        self.shortcuts(ctx);
        let now = ctx.input(|i| i.time);
        if now - self.accounts_polled > 2.0 {
            self.accounts_polled = now;
            self.accounts_watch.poll(&self.accounts);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));

        // ── Châssis : barre d'état, menu latéral, barre d'outils ─────────────────
        let languages = self.lang.tf("kit.languages_count", &[("count", &rusty_core::lang::STEMS.len().to_string())]);
        let update_version = self.update.as_ref().map(|r| r.version.clone());
        let mut action = ui_kit::status_bar(ctx, &ui_kit::StatusInfo { online: self.online, languages: &languages, update: update_version.as_deref(), version: VERSION });
        let info = self.app_info();
        let labels: Vec<String> = SECTIONS.iter().map(|(_, key, _)| self.lang.t(key)).collect();
        let items: Vec<ui_kit::SidebarItem> = SECTIONS.iter().zip(&labels).map(|((_, _, icon), label)| ui_kit::SidebarItem { icon, label }).collect();
        let mut selected = SECTIONS.iter().position(|(s, _, _)| *s == self.section).unwrap_or(0);
        let collapsed_before = self.settings.common.sidebar_collapsed;
        let a = ui_kit::sidebar(ctx, &mut self.logo, &info, &items, &mut selected, &mut self.settings.common.sidebar_collapsed);
        if a != ui_kit::ChromeAction::None {
            action = a;
        }
        self.section = SECTIONS[selected.min(SECTIONS.len() - 1)].0;
        if self.settings.common.sidebar_collapsed != collapsed_before {
            self.save_settings();
        }
        let title = labels[selected.min(labels.len() - 1)].clone();
        let a = ui_kit::toolbar(ctx, &title, |_| {});
        if a != ui_kit::ChromeAction::None {
            action = a;
        }
        match action {
            // « À propos » est dans la fenêtre des paramètres (rouage).
            ui_kit::ChromeAction::Settings | ui_kit::ChromeAction::About => self.show_settings = true,
            ui_kit::ChromeAction::Language => self.show_language = true,
            ui_kit::ChromeAction::Update => self.show_update = true,
            ui_kit::ChromeAction::None => {}
        }

        match self.section {
            Section::Server => ui_kit::content(ctx, true, |ui| crate::ui::server::show(self, ui)),
            Section::Accounts => ui_kit::content(ctx, true, |ui| crate::ui::server::accounts_page(self, ui)),
        }

        self.kit_windows(ctx);
        self.toasts.show(ctx);
        self.zones.end_frame(ctx);
    }
}
