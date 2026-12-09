//! Serveur sans fenêtre : mode service (`--serve --data <dossier>`, voir
//! `rusty_server::service`). Mêmes réglages, comptes et listes que l'interface, lus dans le
//! dossier de données ; le serveur tourne jusqu'à l'arrêt du service.

use crate::{app, lang};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// Démarre la vue web et la garde en marche ; ne revient qu'en cas d'échec au démarrage.
pub fn run(work_dir: PathBuf) -> Result<(), String> {
    let settings: app::Settings = rusty_core::settings::load(&work_dir);
    let lang = lang::load(&work_dir, &settings.common.language);
    let accounts = Arc::new(RwLock::new(crate::server::accounts::Accounts::load(&work_dir)));
    let texts: crate::server::web::Texts = Arc::new(move |k: &str| lang.t(k));
    let mut server_settings = settings.server.clone();
    // Nom de machine mis en forme DNS, comme au démarrage depuis l'interface.
    let name = rusty_server::net::dns_label(&server_settings.machine_name);
    server_settings.machine_name = if name.is_empty() { crate::server::ServerSettings::default().machine_name } else { name };
    let server = crate::server::Server::start(&server_settings, &work_dir, accounts, texts)?;
    let urls = server.info.urls.clone();
    log::info!("Serveur démarré en service : {}", urls.join(", "));
    // Mises à jour sans fenêtre pour les proposer : installées seules, puis le système
    // relance le service sur la nouvelle version (réglage « Rechercher les mises à jour »).
    rusty_core::update::mark_healthy_later(work_dir.clone());
    let settings_dir = work_dir.clone();
    rusty_core::update::spawn_service_updates(work_dir.clone(), crate::app::APP_ID, crate::app::APP_ID, crate::app::VERSION, crate::app::user_agent(), move || {
        rusty_core::settings::load::<crate::app::Settings>(&settings_dir).common.check_updates
    });
    rusty_server::service::start_heartbeat(work_dir, urls);
    // Le serveur vit dans ses propres fils : celui-ci attend sans rien consommer.
    let _keep = server;
    loop {
        std::thread::park();
    }
}
