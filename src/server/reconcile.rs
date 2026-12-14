//! Fichiers déplacés sur le disque du serveur (dans l'Explorateur, hors du programme) : les
//! chemins des droits, des partages, de l'historique et des listes personnelles suivent seuls.
//!
//! - **Dossiers cités par un droit** : un petit marqueur caché (`.rcl-folder`, un identifiant)
//!   est posé dedans ; si le dossier est déplacé ou renommé, il est retrouvé par ce marqueur
//!   et tous les chemins qui commencent par l'ancien sont réécrits.
//! - **Listes partagées** : leur nom de fichier est un identifiant caché unique (`s-…`), elles
//!   sont retrouvées n'importe où dans l'arborescence.
//! - **Modèles** (liés aux listes commencées) : retrouvés par leur nom s'il est unique ; sinon
//!   le lien est simplement oublié (la liste reste, « Voir le modèle » disparaît).
//!
//! Passe lancée au démarrage du serveur puis régulièrement.

use super::web::AppState;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Nom du marqueur caché (les noms commençant par un point ne sont jamais listés).
pub const MARKER: &str = ".rcl-folder";

/// Dossiers marqués : identifiant → chemin connu dans l'arborescence.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Folders {
    #[serde(default)]
    folders: BTreeMap<String, String>,
}

impl Folders {
    fn file(data_dir: &Path) -> PathBuf {
        data_dir.join("server").join("folders.toml")
    }
    fn load(data_dir: &Path) -> Self {
        std::fs::read_to_string(Self::file(data_dir)).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }
    fn save(&self, data_dir: &Path) {
        if let Ok(text) = toml::to_string(self) {
            // Dossier `server/` absent (serveur neuf, aucun compte encore) : créé d'abord.
            let path = Self::file(data_dir);
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = crate::document::write_atomic(&path, &text) {
                log::warn!("Dossiers marqués non enregistrés : {e}");
            }
        }
    }
}

/// Ce qu'une passe a mis à jour (journal, et page Serveur).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// (ancien chemin, nouveau chemin) de chaque dossier ou liste retrouvé ailleurs.
    pub moved: Vec<(String, String)>,
    /// Liens vers des modèles disparus, oubliés.
    pub forgotten: usize,
}

/// Réécrit `path` si c'est `old` ou un chemin dessous.
pub fn rebase(path: &str, old: &str, new: &str) -> Option<String> {
    if path == old {
        Some(new.to_string())
    } else {
        path.strip_prefix(&format!("{old}/")).map(|rest| if new.is_empty() { rest.to_string() } else { format!("{new}/{rest}") })
    }
}

fn read_marker(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(MARKER)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Une passe complète.
pub fn run(st: &AppState) -> Report {
    let mut report = Report::default();
    let dirs = st.store.all_dirs();
    let mut folders = Folders::load(&st.data_dir);

    // 1. Où se trouvent maintenant les dossiers marqués ?
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for d in &dirs {
        if let Some(id) = st.store.resolve(d).and_then(|p| read_marker(&p)) {
            found.entry(id).or_insert_with(|| d.clone());
        }
    }
    for (id, old) in folders.folders.clone() {
        match found.get(&id) {
            Some(new) if *new != old => {
                apply_move(st, &old, new);
                report.moved.push((old.clone(), new.clone()));
                folders.folders.insert(id, new.clone());
            }
            Some(_) => {}
            // Marqueur introuvable (dossier supprimé) : on l'oublie.
            None if st.store.resolve(&old).is_none_or(|p| !p.is_dir()) => {
                folders.folders.remove(&id);
            }
            None => {}
        }
    }

    // 2. Dossiers cités par un droit sans marqueur : on en pose un.
    let rule_folders: Vec<String> = st
        .accounts
        .read()
        .map(|a| a.accounts.iter().flat_map(|x| x.rights.keys().cloned()).chain(a.groups.iter().flat_map(|g| g.rights.keys().cloned())).collect())
        .unwrap_or_default();
    for f in rule_folders.iter().map(|f| super::accounts::norm_folder(f)).filter(|f| !f.is_empty()) {
        let Some(path) = st.store.resolve(&f).filter(|p| p.is_dir()) else { continue };
        if folders.folders.values().any(|v| *v == f) && read_marker(&path).is_some() {
            continue;
        }
        let id = read_marker(&path).unwrap_or_else(|| rusty_server::auth::token_hash(&rusty_server::auth::random_token())[..16].to_string());
        if std::fs::write(path.join(MARKER), &id).is_ok() {
            hide(&path.join(MARKER));
            folders.folders.insert(id, f);
        }
    }
    folders.save(&st.data_dir);

    // 3. Listes partagées introuvables : retrouvées par leur identifiant caché (nom de fichier).
    let shared: Vec<String> = st.shares.read().map(|s| s.paths()).unwrap_or_default();
    let missing: Vec<String> = shared.into_iter().filter(|p| st.store.resolve(p).is_none_or(|f| !f.is_file())).collect();
    if !missing.is_empty() {
        let all = st.store.all_lists(&|_| true);
        for old in missing {
            let name = old.rsplit('/').next().unwrap_or(&old).to_string();
            let matches: Vec<&super::store::Entry> = all.iter().filter(|e| e.name == name).collect();
            if let [only] = matches.as_slice() {
                apply_move(st, &old, &only.path);
                report.moved.push((old, only.path.clone()));
            }
        }
    }

    // 4. Modèles d'origine disparus : retrouvés par leur nom s'il est unique, sinon oubliés.
    report.forgotten += relink_templates(st);
    if !report.moved.is_empty() || report.forgotten > 0 {
        log::info!("Fichiers déplacés : {} chemin(s) mis à jour, {} lien(s) de modèle oublié(s)", report.moved.len(), report.forgotten);
    }
    report
}

/// Windows : marqueur caché aussi dans l'Explorateur (sinon il reste seulement « .rcl-folder »).
/// Attribut posé par l'API (`SetFileAttributesW`), sans lancer `attrib`.
fn hide(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN};
        let Ok(meta) = std::fs::metadata(path) else { return };
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY : chemin terminé par un zéro, vivant pendant l'appel ; attributs existants gardés.
        unsafe { SetFileAttributesW(wide.as_ptr(), meta.file_attributes() | FILE_ATTRIBUTE_HIDDEN) };
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Un dossier ou une liste est passé de `old` à `new` : droits, partages, historique,
/// listes personnelles suivent.
fn apply_move(st: &AppState, old: &str, new: &str) {
    if let Ok(mut acc) = st.accounts.write() {
        if acc.rebase_folders(old, new) {
            if let Err(e) = acc.save(&st.data_dir) {
                log::warn!("Comptes non enregistrés : {e}");
            }
        }
    }
    let moved_lists: Vec<(String, String)> = match st.shares.write() {
        Ok(mut s) => {
            let moved = s.rebase(old, new);
            if !moved.is_empty() {
                if let Err(e) = s.save(&st.data_dir) {
                    log::warn!("Partages non enregistrés : {e}");
                }
            }
            moved
        }
        Err(_) => Vec::new(),
    };
    for (o, n) in &moved_lists {
        st.history.rename(o, n);
    }
    for_each_copies(st, |copies| copies.rebase(old, new));
}

/// Applique `f` à l'index des copies de chaque compte (enregistré s'il a changé).
fn for_each_copies(st: &AppState, mut f: impl FnMut(&mut super::copies::Copies) -> bool) {
    let Ok(_guard) = st.copies_lock.lock() else { return };
    let Ok(entries) = std::fs::read_dir(&st.personal_root) else { return };
    for dir in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let mut copies = super::copies::Copies::load(&dir);
        if f(&mut copies) {
            if let Err(e) = copies.save(&dir) {
                log::warn!("Index des copies non enregistré : {e}");
            }
        }
    }
}

/// Liens vers des modèles disparus : retrouvés par leur nom s'il est unique dans
/// l'arborescence, sinon oubliés. Renvoie le nombre de liens oubliés.
fn relink_templates(st: &AppState) -> usize {
    let exists = |p: &str| st.store.resolve(p).is_some_and(|f| f.is_file());
    let mut sources: Vec<String> = Vec::new();
    for_each_copies(st, |c| {
        sources.extend(c.sources());
        false
    });
    if let Ok(s) = st.shares.read() {
        sources.extend(s.sources());
    }
    sources.sort();
    sources.dedup();
    let gone: Vec<String> = sources.into_iter().filter(|p| !p.is_empty() && !exists(p)).collect();
    if gone.is_empty() {
        return 0;
    }
    let all = st.store.all_lists(&|_| true);
    let mut forgotten = 0;
    for old in gone {
        let name = old.rsplit('/').next().unwrap_or(&old);
        let matches: Vec<&super::store::Entry> = all.iter().filter(|e| e.name.eq_ignore_ascii_case(name)).collect();
        let new = if let [only] = matches.as_slice() { only.path.clone() } else { String::new() };
        if new.is_empty() {
            forgotten += 1;
        }
        for_each_copies(st, |c| c.set_source(&old, &new));
        if let Ok(mut s) = st.shares.write() {
            if s.set_source(&old, &new) {
                let _ = s.save(&st.data_dir);
            }
        }
    }
    forgotten
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_rebased_below_the_moved_folder_only() {
        assert_eq!(rebase("Clients/ACME", "Clients/ACME", "Archives/ACME").as_deref(), Some("Archives/ACME"));
        assert_eq!(rebase("Clients/ACME/audit.md", "Clients/ACME", "Archives/ACME").as_deref(), Some("Archives/ACME/audit.md"));
        assert_eq!(rebase("Clients/ACMEX/a.md", "Clients/ACME", "Archives/ACME"), None, "préfixe de nom, pas de dossier");
        assert_eq!(rebase("Clients/ACME/a.md", "Clients/ACME", "").as_deref(), Some("a.md"));
    }
}

#[cfg(all(test, windows))]
mod hide_tests {
    /// Machine réelle : le marqueur reçoit l'attribut « caché », ses autres attributs restent.
    #[test]
    fn marker_is_hidden_natively() {
        use std::os::windows::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("rcl_hide_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(".rcl-folder");
        std::fs::write(&f, "x").unwrap();
        super::hide(&f);
        assert_ne!(std::fs::metadata(&f).unwrap().file_attributes() & 0x2, 0, "FILE_ATTRIBUTE_HIDDEN");
        let _ = std::fs::remove_dir_all(dir);
    }
}
