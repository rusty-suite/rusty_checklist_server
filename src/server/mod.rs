//! Mode serveur : les listes d'un dossier partagées par une vue web (HTTPS), avec comptes,
//! droits par dossier, vue détaillée modifiable, vue résumé et travail à plusieurs.
//!
//! - [`account`] : espace compte (profil, double authentification) et notifications ;
//! - [`activity`] : journal d'activité (qui a fait quoi), conservation et export compressé ;
//! - [`accounts`] : comptes, groupes, droits par dossier ;
//! - [`admin`] : administration à distance (API du client et page web, mêmes opérations) ;
//! - [`backup`] : export / import chiffrés de la configuration des utilisateurs ;
//! - [`discovery`] : recherche des serveurs du réseau (côté client) ;
//! - [`store`] : dossiers montés dans une arborescence, chemins vérifiés, modifications sous verrou ;
//! - [`shares`] : listes partagées (les autres fichiers sont des modèles) ;
//! - [`history`] : qui a changé quoi, et quand, dans les listes partagées ;
//! - [`reconcile`] : fichiers déplacés sur le disque, chemins mis à jour seuls ;
//! - [`web`] : routes, pages et événements en direct ;
//! - [`Server`] : démarrage dans un fil séparé (environnement tokio), arrêt, adresses.
//!
//! Le socle commun (HTTPS auto-signé, mots de passe, sessions, mDNS, en-têtes de sécurité)
//! vient de `rusty_server` (kit de la suite).

pub mod account;
pub mod activity;
pub mod accounts;
pub mod admin;
pub mod assistant;
pub mod backup;
pub mod copies;
pub mod discovery;
pub mod history;
pub mod images;
pub mod offboard;
pub mod reconcile;
pub mod repair;
pub mod shares;
pub mod store;
pub mod web;

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// Type DNS-SD annoncé : le client lourd cherche ce service pour trouver les serveurs.
pub const SERVICE_TYPE: &str = "_rusty-checklist._tcp.local.";

/// Réglages du serveur (gardés dans les réglages du programme).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServerSettings {
    /// Ancien réglage (versions 0.3 et 0.4) : un seul dossier, repris comme montage à la racine.
    #[serde(default, skip_serializing_if = "path_is_empty")]
    pub root: PathBuf,
    /// Dossiers partagés (ou lecteurs entiers) et leur place dans l'arborescence.
    #[serde(default)]
    pub mounts: Vec<store::Mount>,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Nom sur le réseau local (`<nom>.local`).
    #[serde(default = "default_machine")]
    pub machine_name: String,
    /// Noms de domaine supplémentaires (interne ou public), couverts par le certificat.
    #[serde(default)]
    pub extra_names: Vec<String>,
    /// Annonce sur le réseau local (découverte par les clients).
    #[serde(default = "yes")]
    pub announce: bool,
    /// Ancien réglage « Démarrer à l'ouverture » (client ≤ 0.13) : gardé pour lire les anciens
    /// fichiers. Le programme serveur démarre toujours à l'ouverture (voir `App::new`).
    #[serde(default)]
    pub auto_start: bool,
    /// Journal d'activité : durée de conservation, export automatique.
    #[serde(default)]
    pub activity: activity::ActivitySettings,
    /// Imprimantes de ce poste proposées aux programmes connectés (noms du système).
    #[serde(default)]
    pub printers: Vec<String>,
    /// Dossier des espaces personnels des comptes (un sous-dossier `u_<compte>` chacun) ;
    /// vide : dans le dossier de données (voir [`personal_root`]).
    #[serde(default, skip_serializing_if = "path_is_empty")]
    pub personal_dir: PathBuf,
    /// Dossiers de l'arborescence cachés (chemins comme « Interne/Archives ») : jamais montrés
    /// ni ouverts, sur le web comme dans le programme.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_folders: Vec<String>,
    /// N'écouter que sur ce poste (127.0.0.1) : tests, sans fenêtre du pare-feu.
    #[serde(skip)]
    pub loopback_only: bool,
}

fn default_port() -> u16 {
    8445
}

fn default_machine() -> String {
    rusty_server::net::default_machine_name("rusty-checklist")
}

fn yes() -> bool {
    true
}

fn path_is_empty(p: &PathBuf) -> bool {
    p.as_os_str().is_empty()
}

impl ServerSettings {
    /// Reprend l'ancien dossier unique comme montage à la racine (une fois).
    pub fn migrate(&mut self) -> bool {
        if self.mounts.is_empty() && !path_is_empty(&self.root) {
            self.mounts.push(store::Mount { at: String::new(), path: std::mem::take(&mut self.root) });
            return true;
        }
        false
    }

    /// Montages utilisables : place sûre et dossier existant.
    pub fn valid_mounts(&self) -> Vec<store::Mount> {
        self.mounts.iter().filter(|m| store::mount_point(&m.at).is_some() && m.path.is_dir()).cloned().collect()
    }
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self { root: PathBuf::new(), mounts: Vec::new(), port: default_port(), machine_name: default_machine(), extra_names: Vec::new(), announce: true, auto_start: false, activity: Default::default(), printers: Vec::new(), personal_dir: PathBuf::new(), hidden_folders: Vec::new(), loopback_only: false }
    }
}

/// Dossiers réels à cacher dans l'arborescence : ceux choisis, et **toujours** le dossier
/// des espaces des comptes et le dossier de données du serveur (s'ils se trouvent dans un
/// dossier partagé, ils ne doivent jamais apparaître dans les explorateurs).
pub fn hidden_dirs(settings: &ServerSettings, data_dir: &Path, mounts: &[store::Mount]) -> Vec<PathBuf> {
    let tree = store::Store::with_mounts(mounts);
    let mut out: Vec<PathBuf> = settings.hidden_folders.iter().filter_map(|f| tree.resolve(f)).collect();
    out.push(personal_root(settings, data_dir));
    // Données du serveur : le dossier entier, ou seulement ses fichiers du serveur si un
    // dossier partagé se trouve dedans (sinon tout le partage disparaîtrait).
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let contains_mount = |d: &Path| mounts.iter().any(|m| canon(&m.path).starts_with(canon(d)));
    if contains_mount(data_dir) {
        out.push(data_dir.join("server"));
    } else {
        out.push(data_dir.to_path_buf());
    }
    // Jamais un dossier qui contient un dossier partagé.
    out.retain(|d| !contains_mount(d));
    out
}

/// Dossier des espaces personnels par défaut : `<données>/server/personal`.
pub fn default_personal_root(data_dir: &Path) -> PathBuf {
    data_dir.join("server").join("personal")
}

/// Dossier des espaces personnels en usage : celui choisi, sinon celui par défaut.
pub fn personal_root(settings: &ServerSettings, data_dir: &Path) -> PathBuf {
    if path_is_empty(&settings.personal_dir) {
        default_personal_root(data_dir)
    } else {
        settings.personal_dir.clone()
    }
}

/// Déplace les espaces personnels de `from` vers `to` (dossier absent ou vide, jamais
/// fusionné : deux espaces du même compte ne doivent pas se mélanger). Chaque élément est
/// renommé, ou copié puis effacé s'il change de disque. Renvoie le nombre d'éléments déplacés.
pub fn move_personal(from: &Path, to: &Path) -> Result<usize, String> {
    if from == to || !from.is_dir() {
        return Ok(0);
    }
    if to.starts_with(from) {
        return Err("inside".into());
    }
    if std::fs::read_dir(to).map(|mut r| r.next().is_some()).unwrap_or(false) {
        return Err("not_empty".into());
    }
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut moved = 0;
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let dest = to.join(entry.file_name());
        if std::fs::rename(entry.path(), &dest).is_err() {
            copy_tree(&entry.path(), &dest).map_err(|e| e.to_string())?;
            // Effacé seulement une fois la copie entière réussie.
            let src = entry.path();
            let removed = if src.is_dir() { std::fs::remove_dir_all(&src) } else { std::fs::remove_file(&src) };
            removed.map_err(|e| e.to_string())?;
        }
        moved += 1;
    }
    log::info!("Espaces personnels déplacés ({moved} éléments)");
    Ok(moved)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)?.flatten() {
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Serveur en marche : adresses et empreinte du certificat à montrer.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub urls: Vec<String>,
    pub fingerprint: String,
}

pub struct Server {
    handle: axum_server::Handle,
    thread: Option<std::thread::JoinHandle<()>>,
    announcer: Option<rusty_server::mdns::Announcer>,
    pub info: Running,
    /// État du serveur en marche (partages en mémoire, changés par la page Comptes).
    state: Arc<web::AppState>,
}

impl Server {
    /// Démarre le serveur ; `texts` traduit la vue web (langue de l'interface).
    pub fn start(settings: &ServerSettings, data_dir: &Path, accounts: Arc<RwLock<accounts::Accounts>>, texts: web::Texts) -> Result<Self, String> {
        let mut settings = settings.clone();
        settings.migrate();
        let mounts = settings.valid_mounts();
        if mounts.is_empty() {
            return Err("root".into());
        }
        if let Some(bad) = settings.extra_names.iter().find(|n| !rusty_server::net::valid_host_name(n)) {
            return Err(format!("name:{bad}"));
        }
        let ips = rusty_server::net::local_ips();
        let tls = rusty_server::tls::load_or_create(data_dir, "Rusty Checklist", &settings.machine_name, &settings.extra_names, &ips)?;
        // rustls a besoin d'un fournisseur de chiffrement choisi une fois par processus.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let state = Arc::new(web::AppState {
            accounts,
            store: Arc::new(store::Store::with_mounts(&mounts).with_hidden(&hidden_dirs(&settings, data_dir, &mounts))),
            shares: RwLock::new(load_shares(data_dir, &mounts)),
            history: history::History::new(data_dir),
            data_dir: data_dir.to_path_buf(),
            personal_root: personal_root(&settings, data_dir),
            personal: Default::default(),
            copies_lock: Default::default(),
            sessions: Default::default(),
            changes: tokio::sync::broadcast::channel(256).0,
            https: true,
            recent: Default::default(),
            profiles: RwLock::new(rusty_server::profile::Profiles::load(data_dir)),
            notes: std::sync::Mutex::new(rusty_server::notify::Notifications::load(data_dir)),
            pending_logins: Default::default(),
            web_tickets: Default::default(),
            activity: activity::Activity::new(data_dir),
            printers: settings.printers.clone(),
            t: texts,
        });
        let app = web::router(state.clone());
        let watcher = state.clone();
        let accounts_state = Arc::downgrade(&state);
        let mut accounts_watch = accounts::Watcher::new(data_dir);
        let keep = state.clone();
        let handle = axum_server::Handle::new();
        // Ports ouverts ICI, avant de dire que le serveur tourne : un port déjà pris par un autre
        // programme (par exemple un ancien Rusty Checklist) est une erreur montrée tout de suite.
        // Avant, l'erreur restait dans le fil du serveur : la fenêtre affichait « en marche »
        // et les connexions arrivaient sur l'autre programme (mot de passe refusé).
        let listeners = listen(settings.port, settings.loopback_only)?;
        let (cert, key) = (tls.cert_pem.clone().into_bytes(), tls.key_pem.clone().into_bytes());
        let h = handle.clone();
        let data_dir_owned = data_dir.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("rcl-server".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => return log::error!("Serveur : environnement tokio : {e}"),
                };
                let activity_dir = data_dir_owned.clone();
                rt.block_on(async move {
                    // Journal d'activité : conservation et export automatique, au démarrage puis
                    // chaque heure. Réglages relus à chaque fois (modifiables depuis la fenêtre,
                    // même quand le serveur tourne en service).
                    tokio::spawn(async move {
                        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
                        loop {
                            tick.tick().await;
                            let dir = activity_dir.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let settings: crate::app::Settings = rusty_core::settings::load(&dir);
                                activity::Activity::maintain(&activity::Activity::dir_of(&dir), &settings.server.activity);
                            })
                            .await;
                        }
                    });
                    // Images plus utilisées par aucune liste : supprimées chaque nuit (premier
                    // passage 10 min après le démarrage, puis toutes les 24 h).
                    let images_state = state.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                        let mut tick = tokio::time::interval(std::time::Duration::from_secs(24 * 3600));
                        loop {
                            tick.tick().await;
                            let st = images_state.clone();
                            let _ = tokio::task::spawn_blocking(move || web::clean_all_images(&st)).await;
                        }
                    });
                    // Comptes changés par un autre processus (fenêtre / service) : relus.
                    tokio::spawn(async move {
                        let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
                        loop {
                            tick.tick().await;
                            let Some(st) = accounts_state.upgrade() else { break };
                            if accounts_watch.poll(&st.accounts) {
                                log::info!("Comptes relus (modifiés hors de ce processus)");
                            }
                        }
                    });
                    // Fichiers déplacés hors du programme : chemins mis à jour au démarrage puis chaque minute.
                    tokio::spawn(async move {
                        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
                        loop {
                            tick.tick().await;
                            let st = watcher.clone();
                            let _ = tokio::task::spawn_blocking(move || reconcile::run(&st)).await;
                        }
                    });
                    let config = match axum_server::tls_rustls::RustlsConfig::from_pem(cert, key).await {
                        Ok(c) => c,
                        Err(e) => return log::error!("Serveur : certificat : {e}"),
                    };
                    // Une écoute par famille d'adresses (IPv4, IPv6), même arrêt pour toutes.
                    let mut serving = Vec::new();
                    for listener in listeners {
                        let (app, config, h) = (app.clone(), config.clone(), h.clone());
                        serving.push(tokio::spawn(async move {
                            if let Err(e) = axum_server::from_tcp_rustls(listener, config).handle(h).serve(app.into_make_service_with_connect_info::<SocketAddr>()).await {
                                log::error!("Serveur arrêté : {e}");
                            }
                        }));
                    }
                    for s in serving {
                        let _ = s.await;
                    }
                });
            })
            .map_err(|e| e.to_string())?;
        let port = settings.port;
        let mut urls = vec![format!("https://{}.local:{port}/", settings.machine_name)];
        urls.extend(settings.extra_names.iter().map(|n| format!("https://{n}:{port}/")));
        urls.extend(ips.iter().map(|ip| format!("https://{ip}:{port}/")));
        let announcer = if settings.announce {
            let services = [
                rusty_server::mdns::Service { service_type: SERVICE_TYPE, properties: vec![("fingerprint", tls.fingerprint.clone()), ("path", "/".into())] },
                rusty_server::mdns::Service { service_type: "_https._tcp.local.", properties: vec![("path", "/".into())] },
            ];
            // Le nom d'instance doit être unique sur le réseau : on y met le nom de la machine.
            let instance = format!("Rusty Checklist ({})", settings.machine_name);
            rusty_server::mdns::Announcer::start(&instance, &settings.machine_name, &ips, port, &services).map_err(|e| log::warn!("Annonce mDNS impossible : {e}")).ok()
        } else {
            None
        };
        log::info!("Serveur démarré sur le port {port}");
        Ok(Self { handle, thread: Some(thread), announcer, info: Running { urls, fingerprint: tls.fingerprint }, state: keep })
    }

    /// Partages du serveur en marche (à changer ici plutôt que sur le disque).
    /// État du serveur en marche (tests de bout en bout).
    #[cfg(test)]
    pub fn state_for_tests(&self) -> &web::AppState {
        &self.state
    }

    pub fn shares(&self) -> &RwLock<shares::Shares> {
        &self.state.shares
    }

    /// Vide les caches du serveur en marche : espaces personnels ouverts (relus au prochain
    /// accès), puis partages et profils relus depuis le disque (après une réparation, ou des
    /// fichiers changés hors du programme). Les listes ne sont jamais gardées en mémoire.
    pub fn clear_cache(&self) {
        if let Ok(mut p) = self.state.personal.lock() {
            p.clear();
        }
        let mut fresh = shares::Shares::load(&self.state.data_dir);
        fresh.retain_existing(|p| self.state.store.resolve(p).is_some_and(|f| f.is_file()));
        if let Ok(mut s) = self.state.shares.write() {
            *s = fresh;
        }
        if let Ok(mut p) = self.state.profiles.write() {
            *p = rusty_server::profile::Profiles::load(&self.state.data_dir);
        }
        log::info!("Caches du serveur vidés");
    }

    pub fn stop(mut self) {
        if let Some(a) = self.announcer.take() {
            a.stop();
        }
        self.handle.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        log::info!("Serveur arrêté");
    }
}

/// Listes partagées, sans celles dont le fichier a disparu (supprimées hors du programme).
fn load_shares(data_dir: &Path, mounts: &[store::Mount]) -> shares::Shares {
    let mut s = shares::Shares::load(data_dir);
    let tree = store::Store::with_mounts(mounts);
    let gone = s.retain_existing(|p| tree.resolve(p).is_some_and(|f| f.is_file()));
    if gone > 0 {
        log::info!("{gone} liste(s) partagée(s) supprimée(s) oubliée(s)");
        if let Err(e) = s.save(data_dir) {
            log::warn!("Partages non enregistrés : {e}");
        }
    }
    s
}

#[cfg(test)]
mod tests;

/// Ouvre le port d'écoute en IPv4 et, si le système le permet, en IPv6.
///
/// IPv6 compte : sur la machine du serveur, son propre nom (`last-help`, `last-help.local`) est
/// souvent traduit d'abord en adresse IPv6 ; sans écoute IPv6, le navigateur pouvait arriver
/// sur un autre programme. IPv6 seul (`only_v6`) : l'écoute IPv4 reste séparée et identique
/// sur tous les systèmes. Erreur si le port IPv4 est déjà pris ; IPv6 absent : IPv4 seul.
fn listen(port: u16, loopback_only: bool) -> Result<Vec<std::net::TcpListener>, String> {
    use socket2::{Domain, Protocol, Socket, Type};
    let v4 = SocketAddr::new(IpAddr::V4(if loopback_only { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED }), port);
    let first = std::net::TcpListener::bind(v4).map_err(|e| format!("port {port} : {e}"))?;
    first.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut out = vec![first];
    let v6_ip = if loopback_only { std::net::Ipv6Addr::LOCALHOST } else { std::net::Ipv6Addr::UNSPECIFIED };
    let v6 = (|| -> std::io::Result<std::net::TcpListener> {
        let s = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        s.set_only_v6(true)?;
        s.bind(&SocketAddr::new(IpAddr::V6(v6_ip), port).into())?;
        s.listen(1024)?;
        s.set_nonblocking(true)?;
        Ok(s.into())
    })();
    match v6 {
        Ok(l) => out.push(l),
        // Port IPv6 pris par un autre programme : même problème qu'en IPv4, refusé.
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Err(format!("port {port} (IPv6) : {e}")),
        Err(e) => log::info!("Écoute IPv6 indisponible ({e}) : IPv4 seulement"),
    }
    Ok(out)
}