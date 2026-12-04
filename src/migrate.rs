//! Reprise des données du serveur intégré à Rusty Checklist (versions ≤ 0.13, avant la
//! séparation client / serveur).
//!
//! Au premier démarrage, si ce programme n'a encore aucun compte et que le dossier de données
//! de `rusty_checklist` contient un serveur configuré, on en copie :
//! - `server/` : comptes, groupes, droits, partages, historique, espaces personnels ;
//! - `tls/` : le même certificat, pour que les clients qui l'ont déjà accepté (empreinte
//!   épinglée) se reconnectent sans nouvelle confirmation ;
//! - la section `server` des réglages (dossiers partagés, port, nom, démarrage automatique).
//!
//! Rien n'est supprimé de l'ancien dossier : l'ancien programme reste utilisable.

use crate::server::ServerSettings;
use std::path::{Path, PathBuf};

/// Identifiant de l'ancien programme (dossier de données `<id>-data` ou `rusty-suite/<id>`).
const OLD_APP_ID: &str = "rusty_checklist";

/// Sous-dossiers repris tels quels.
const COPIED_DIRS: [&str; 2] = ["server", "tls"];

/// Réglages de l'ancien programme : seule la section du serveur nous intéresse (les autres
/// champs sont ignorés à la lecture).
#[derive(Default, serde::Deserialize)]
struct OldSettings {
    #[serde(default)]
    server: Option<ServerSettings>,
}

/// Dossiers où l'ancien programme a pu ranger ses données : à côté de cet exécutable
/// (installation portable dans le même dossier), puis le dossier de configuration commun.
fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = rusty_core::paths::exe_dir() {
        out.push(dir.join(format!("{OLD_APP_ID}-data")));
    }
    if let Some(cfg) = dirs_config() {
        out.push(cfg.join("rusty-suite").join(OLD_APP_ID));
    }
    out
}

/// Dossier de configuration de l'utilisateur (même règle que `rusty_core::paths`).
fn dirs_config() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

/// Un serveur a-t-il déjà été configuré dans `dir` ?
fn has_server(dir: &Path) -> bool {
    dir.join("server").join("accounts.toml").is_file()
}

/// Reprend les données de l'ancien programme si ce dossier n'a encore aucun serveur.
/// Renvoie le dossier repris (pour l'annoncer), ou `None` s'il n'y avait rien à faire.
pub fn import_legacy(work_dir: &Path, settings: &mut ServerSettings) -> Option<PathBuf> {
    if has_server(work_dir) {
        return None;
    }
    let old = candidates().into_iter().find(|d| d != work_dir && has_server(d))?;
    import_from(&old, work_dir, settings).map_err(|e| log::warn!("Reprise des données de {OLD_APP_ID} impossible : {e}")).ok()?;
    log::info!("Données du serveur reprises depuis l'ancien programme ({OLD_APP_ID}).");
    Some(old)
}

/// Reprise manuelle : `dir` est le dossier de données de l'ancien programme
/// (`rusty_checklist-data`) ou le dossier qui le contient. Erreur `empty` : aucun serveur
/// configuré dedans.
pub fn import_dir(dir: &Path, work_dir: &Path, settings: &mut ServerSettings) -> Result<(), String> {
    let old = [dir.to_path_buf(), dir.join(format!("{OLD_APP_ID}-data"))].into_iter().find(|d| has_server(d)).ok_or("empty")?;
    import_from(&old, work_dir, settings)?;
    log::info!("Données du serveur reprises (dossier choisi)");
    Ok(())
}

/// Copie les dossiers et la section `server` des réglages de `old` vers `work_dir`.
fn import_from(old: &Path, work_dir: &Path, settings: &mut ServerSettings) -> Result<(), String> {
    for name in COPIED_DIRS {
        let src = old.join(name);
        if src.is_dir() {
            copy_tree(&src, &work_dir.join(name)).map_err(|e| format!("{name} : {e}"))?;
        }
    }
    let old_settings: OldSettings = rusty_core::settings::load(old);
    if let Some(s) = old_settings.server {
        *settings = s;
    }
    Ok(())
}

/// Copie récursive ; un fichier déjà présent à destination est gardé (jamais écrasé).
fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to)?;
        } else if !to.exists() {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copie_comptes_certificat_et_reglages_sans_ecraser() {
        let base = std::env::temp_dir().join(format!("rcs-migrate-{}", std::process::id()));
        let (old, new) = (base.join("old"), base.join("new"));
        std::fs::create_dir_all(old.join("server/personal/u_a")).unwrap();
        std::fs::create_dir_all(old.join("tls")).unwrap();
        std::fs::write(old.join("server/accounts.toml"), "x").unwrap();
        std::fs::write(old.join("server/personal/u_a/l.md"), "# L\n").unwrap();
        std::fs::write(old.join("tls/cert.pem"), "ancien").unwrap();
        let mut s = ServerSettings { port: 9999, ..Default::default() };
        rusty_core::settings::save(&old, &OldWrite { server: s.clone() }).unwrap();
        std::fs::create_dir_all(new.join("tls")).unwrap();
        std::fs::write(new.join("tls/cert.pem"), "garde").unwrap();
        s.port = 1;
        import_from(&old, &new, &mut s).unwrap();
        assert!(has_server(&new));
        assert!(new.join("server/personal/u_a/l.md").is_file());
        assert_eq!(std::fs::read_to_string(new.join("tls/cert.pem")).unwrap(), "garde");
        assert_eq!(s.port, 9999);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[derive(serde::Serialize)]
    struct OldWrite {
        server: ServerSettings,
    }
}
