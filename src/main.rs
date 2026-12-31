#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// =============================================================================
// Rusty Checklist Server : point d'entrée
//
// Serveur des checklists Rusty Checklist : dossiers partagés par une vue web (HTTPS) et
// pour le client lourd, comptes, groupes, droits, mode service (démarrage automatique).
// Deux façons de le lancer :
// - `--serve [--data <dossier>]` : sans fenêtre (mode service, voir `rusty_server::service`) ;
// - sans argument : fenêtre d'administration (pages Serveur et Comptes).
// =============================================================================

mod app;
mod keys;
mod lang;
mod migrate;
mod serve;
mod server;
mod ui;

// Bibliothèque commune avec le client (`rusty_checklist`), réexportée à ses anciens chemins
// pour que le code du serveur reste inchangé : `document` (écriture sûre des fichiers) et
// `remote` (connexion du client, utilisée par les tests de bout en bout du serveur).
pub use checklist_core::{assistant, engine, line_diff, llm, llm_model};
pub use checklist_core::connection as remote;
pub use checklist_core::export;
pub use checklist_core::images;
pub use checklist_core::fsio as document;
pub use checklist_core::markdown;
pub use checklist_core::model;
pub use checklist_core::profile_names;
pub use checklist_core::protocol;
pub use checklist_core::search;
pub use checklist_core::stats;

use rusty_core::{instance, journal, settings, update};

fn main() -> eframe::Result<()> {
    // Agent utilisateur des connexions (tests de bout en bout du serveur).
    checklist_core::connection::set_user_agent(&app::user_agent());
    // Mode service : serveur sans fenêtre, dossier de données imposé par le service.
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if let Some(data) = rusty_server::service::serve_args(&raw) {
        let work_dir = data.unwrap_or_else(|| rusty_core::paths::data_dir(app::APP_ID));
        let _ = std::fs::create_dir_all(&work_dir);
        journal::init(app::APP_ID, app::VERSION, &work_dir);
        rusty_core::lang::install_local(lang::PACKS, &work_dir, app::VERSION);
        if let Err(e) = serve::run(work_dir) {
            log::error!("Serveur en service : démarrage impossible : {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let work_dir = rusty_core::paths::data_dir(app::APP_ID);
    journal::init(app::APP_ID, app::VERSION, &work_dir);
    rusty_core::lang::install_local(lang::PACKS, &work_dir, app::VERSION);

    let settings: app::Settings = settings::load(&work_dir);
    let rolled_back = match update::startup(&work_dir, app::VERSION) {
        update::Startup::Relaunched => return Ok(()),
        update::Startup::RolledBack(v) => Some(v),
        update::Startup::Normal => None,
    };
    // Une seule fenêtre d'administration : un second lancement la ramène au premier plan
    // (deux fenêtres voudraient le même port).
    let args_rx = match instance::start(app::APP_ID, &raw) {
        instance::Instance::Primary(rx) => rx,
        instance::Instance::Secondary => return Ok(()),
    };
    update::mark_healthy_later(work_dir.clone());

    let lang = lang::load(&work_dir, &settings.common.language);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // Linux (Wayland) : identifiant = nom du lanceur du paquet (.desktop), pour que le dock et la barre des tâches affichent le logo du programme.
            .with_app_id("rusty_checklist_server")
            .with_inner_size([1000.0, 660.0])
            .with_min_inner_size([720.0, 460.0])
            .with_title(app::APP_NAME)
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/img/logo-app-256.png")).unwrap_or_default()),
        // Centrée : la fenêtre reste au-dessus de la barre des tâches sur un écran 1080p à 150 %.
        centered: true,
        ..Default::default()
    };
    eframe::run_native(app::APP_NAME, options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, lang, work_dir, settings, args_rx, rolled_back)))))
}
