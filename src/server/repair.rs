//! Maintenance du serveur : **réparer les profils** endommagés et **vider les caches**.
//!
//! Réparer (serveur en marche ou arrêté) :
//! - `server/profiles.toml` illisible (e-mail, notifications) : mis de côté
//!   (`profiles.toml.damaged-<date>`) puis recréé vide ; les images de profil restent ;
//! - espace personnel d'un compte absent (`u_<compte>`) : recréé ;
//! - index d'un espace (`copies.toml`) illisible : mis de côté puis reconstruit depuis les
//!   listes présentes (nom = premier titre de la liste) ; les entrées dont le fichier a
//!   disparu sont retirées d'un index lisible ;
//! - **liens corrompus** d'un index : un modèle d'origine ou une liste partagée qui n'existe
//!   plus dans l'arborescence est oublié (la liste reste, sans lien).
//!   (C'est ce qui pouvait faire ouvrir une de ses listes à la place d'un modèle.)
//! - **fichiers mal nommés** : une liste à identifiant caché prend le nom `c-<id>-<nom>.md`
//!   d'après son nom affiché (anciens fichiers `c-<id>.md` compris).
//!
//! Les listes elles-mêmes ne sont jamais modifiées ni supprimées : un fichier endommagé est
//! toujours **mis de côté**, jamais effacé.

use super::copies::{CopyInfo, Copies};
use std::path::{Path, PathBuf};

/// Ce que la réparation a fait.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Fichier des profils recréé (il était illisible).
    pub profiles_reset: bool,
    /// Espaces personnels recréés.
    pub spaces_created: usize,
    /// Index d'espaces reconstruits (ils étaient illisibles).
    pub indexes_rebuilt: usize,
    /// Entrées d'index retirées (fichier disparu).
    pub entries_removed: usize,
    /// Liens corrompus oubliés (modèle d'origine ou liste partagée introuvable).
    pub links_fixed: usize,
    /// Fichiers renommés d'après leur nom affiché.
    pub files_renamed: usize,
}

impl Report {
    /// Rien n'était endommagé.
    pub fn is_clean(&self) -> bool {
        *self == Report::default()
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Fichier présent mais illisible en TOML (absent : pas endommagé).
fn damaged(path: &Path) -> bool {
    match std::fs::read_to_string(path) {
        Ok(text) => text.parse::<toml::Table>().is_err(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Met un fichier endommagé de côté (jamais effacé).
fn set_aside(path: &Path) -> Result<PathBuf, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let aside = path.with_file_name(format!("{name}.damaged-{}", now_secs()));
    std::fs::rename(path, &aside).map_err(|e| e.to_string())?;
    log::warn!("Fichier endommagé mis de côté : {}", aside.display());
    Ok(aside)
}

/// Listes (`.md`) d'un espace personnel, chemins relatifs avec `/`.
fn lists_in(dir: &Path) -> Vec<String> {
    let store = super::store::Store::new(dir.to_path_buf());
    store.all_lists(&|_| true).into_iter().map(|e| e.path).collect()
}

/// Répare profils et espaces des `accounts` ; `personal_root` : dossier des espaces.
/// `in_tree` : le chemin est-il une liste existante de l'arborescence partagée ?
pub fn repair(data_dir: &Path, personal_root: &Path, accounts: &[String], in_tree: &dyn Fn(&str) -> bool) -> Result<Report, String> {
    let mut report = Report::default();
    let profiles = data_dir.join("server").join("profiles.toml");
    if damaged(&profiles) {
        set_aside(&profiles)?;
        rusty_server::profile::Profiles::default().save(data_dir)?;
        report.profiles_reset = true;
    }
    for account in accounts {
        let dir = personal_root.join(format!("u_{}", account.to_lowercase()));
        if !dir.is_dir() {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            report.spaces_created += 1;
            continue;
        }
        let index = dir.join("copies.toml");
        if damaged(&index) {
            set_aside(&index)?;
            let mut copies = Copies::default();
            for file in lists_in(&dir) {
                // Nom : celui écrit dans le nom du fichier, sinon le premier titre de la liste.
                let name = super::copies::name_from_file(&file)
                    .or_else(|| std::fs::read_to_string(dir.join(&file)).ok().and_then(|t| crate::markdown::parse(&t).first_heading().map(str::to_string)))
                    .unwrap_or_else(|| file.trim_end_matches(".md").to_string());
                copies.add(&file, CopyInfo { source: String::new(), name, shared: None, finished: false });
            }
            copies.save(&dir)?;
            report.indexes_rebuilt += 1;
            continue;
        }
        // Index lisible : entrées sans fichier retirées (liste effacée hors du programme),
        // liens vers un modèle ou une liste partagée disparus oubliés.
        let mut copies = Copies::load(&dir);
        let present = lists_in(&dir);
        let mut touched = false;
        for f in copies.files() {
            let Some(info) = copies.info(&f).cloned() else { continue };
            if let Some(shared) = info.shared.as_deref() {
                if !in_tree(shared) {
                    copies.clear_shared(&f);
                    report.links_fixed += 1;
                    touched = true;
                } else {
                    continue;
                }
            }
            if !present.contains(&f) {
                copies.remove(&f);
                report.entries_removed += 1;
                touched = true;
                continue;
            }
            if !info.source.is_empty() && !in_tree(&info.source) {
                copies.set_source(&info.source, "");
                report.links_fixed += 1;
                touched = true;
            }
        }
        // Fichiers mal nommés : nom lisible d'après le nom affiché (identifiant gardé).
        for f in lists_in(&dir) {
            if let Some(new) = super::copies::rename_to_name(&dir, &f, &copies.display_name(&f)) {
                copies.rename_file(&f, &new);
                report.files_renamed += 1;
                touched = true;
            }
        }
        if touched {
            copies.save(&dir)?;
        }
    }
    log::info!("Réparation des profils : {report:?}");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_files_are_set_aside_and_rebuilt_lists_untouched() {
        let base = std::env::temp_dir().join(format!("rcl_repair_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (data, root) = (base.join("data"), base.join("personal"));
        std::fs::create_dir_all(data.join("server")).unwrap();
        std::fs::write(data.join("server/profiles.toml"), "[[[ pas du toml").unwrap();
        let alice = root.join("u_alice");
        std::fs::create_dir_all(&alice).unwrap();
        std::fs::write(alice.join("c-1.md"), "# Visite du lundi\n- [x] Accueil\n").unwrap();
        std::fs::write(alice.join("copies.toml"), "copies = 12 ]").unwrap();
        let tree = |p: &str| p == "Clients/visite.md";
        let r = repair(&data, &root, &["Alice".into(), "Bob".into()], &tree).unwrap();
        assert!(r.profiles_reset && r.indexes_rebuilt == 1 && r.spaces_created == 1, "{r:?}");
        assert!(root.join("u_bob").is_dir());
        assert_eq!(Copies::load(&alice).display_name("c-1.md"), "Visite du lundi");
        assert!(std::fs::read_to_string(alice.join("c-1.md")).unwrap().contains("- [x] Accueil"), "liste intacte");
        let aside = std::fs::read_dir(&alice).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("copies.toml.damaged-"));
        assert!(aside, "index endommagé gardé à part");
        // Deuxième passage : plus rien d'endommagé.
        assert!(repair(&data, &root, &["Alice".into(), "Bob".into()], &tree).unwrap().is_clean());
        // Liens corrompus : modèle disparu et liste partagée introuvable oubliés.
        let mut c = Copies::load(&alice);
        c.add("c-1.md", CopyInfo { source: "Ancien/modele.md".into(), name: "Visite du lundi".into(), shared: Some("Clients/s-perdue.md".into()), finished: false });
        c.save(&alice).unwrap();
        let r = repair(&data, &root, &["Alice".into()], &tree).unwrap();
        assert_eq!(r.links_fixed, 2, "{r:?}");
        let info = Copies::load(&alice).info("c-1.md").cloned().unwrap();
        assert!(info.source.is_empty() && info.shared.is_none() && info.name == "Visite du lundi");
        // Fichier mal nommé (ancien nom sans le nom lisible) : renommé d'après son nom affiché.
        let old = "c-0123456789abcdef.md";
        std::fs::write(alice.join(old), "# Audit
- [ ] y
").unwrap();
        let mut c = Copies::load(&alice);
        c.add(old, CopyInfo { source: String::new(), name: "Audit ACME".into(), shared: None, finished: true });
        c.save(&alice).unwrap();
        let r = repair(&data, &root, &["Alice".into()], &tree).unwrap();
        assert_eq!(r.files_renamed, 1, "{r:?}");
        let new = "c-0123456789abcdef-Audit ACME.md";
        assert!(alice.join(new).is_file() && !alice.join(old).exists());
        let c = Copies::load(&alice);
        assert!(c.display_name(new) == "Audit ACME" && c.is_finished(new), "entrée suivie");
        // Liste effacée hors du programme : son entrée disparaît de l'index.
        std::fs::remove_file(alice.join("c-1.md")).unwrap();
        assert_eq!(repair(&data, &root, &["Alice".into()], &tree).unwrap().entries_removed, 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}
