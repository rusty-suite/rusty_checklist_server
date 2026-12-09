//! Copies personnelles des modèles, rangées sous un identifiant unique jamais affiché
//! (`c-<16 caractères>.md`) ; l'utilisateur voit toujours le nom qu'il leur a donné. Sur la
//! page web, utiliser à nouveau un modèle rouvre sa liste ; le programme peut en créer
//! plusieurs (une par client…), retrouvées par modèle (`all_of_source`). Une liste peut être
//! marquée « terminée » (rangée à part).
//!
//! L'index (`copies.toml`, dans l'espace personnel du compte, hors des fichiers listés)
//! relie chaque copie à son modèle d'origine et à son nom affiché.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Une copie : modèle d'origine et nom affiché.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyInfo {
    /// Chemin du modèle dans l'arborescence partagée.
    pub source: String,
    /// Nom affiché (celui du modèle, sans extension).
    pub name: String,
    /// La liste a été partagée (« Inviter… ») : elle vit maintenant à ce chemin de
    /// l'arborescence partagée, et c'est toujours « la » liste du compte pour ce modèle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<String>,
    /// Liste terminée : rangée à part dans « Mes listes », plus proposée parmi les listes
    /// en cours de son modèle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finished: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copies {
    /// Fichier de la copie (dans l'espace personnel) → informations.
    #[serde(default)]
    copies: BTreeMap<String, CopyInfo>,
}

impl Copies {
    fn file(dir: &Path) -> PathBuf {
        dir.join("copies.toml")
    }

    pub fn load(dir: &Path) -> Self {
        std::fs::read_to_string(Self::file(dir)).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        crate::document::write_atomic(&Self::file(dir), &text).map_err(|e| e.to_string())
    }

    /// Copie existante d'un modèle (dont le fichier existe encore).
    pub fn of_source(&self, dir: &Path, source: &str) -> Option<String> {
        if source.is_empty() {
            return None;
        }
        self.copies.iter().find(|(f, c)| c.source == source && dir.join(f).is_file()).map(|(f, _)| f.clone())
    }

    /// Toutes mes copies d'un modèle (fichiers existants), les plus récentes d'abord.
    pub fn all_of_source(&self, dir: &Path, source: &str) -> Vec<String> {
        if source.is_empty() {
            return Vec::new();
        }
        let mut v: Vec<(std::time::SystemTime, String)> = self
            .copies
            .iter()
            .filter(|(f, c)| c.source == source && dir.join(f).is_file())
            .map(|(f, _)| (std::fs::metadata(dir.join(f)).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), f.clone()))
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v.into_iter().map(|(_, f)| f).collect()
    }

    /// Liste terminée ?
    pub fn is_finished(&self, file: &str) -> bool {
        self.copies.get(file).is_some_and(|c| c.finished)
    }

    /// Marque une liste de l'espace personnel terminée (ou la rouvre).
    pub fn set_finished(&mut self, file: &str, finished: bool) {
        let name = self.display_name(file);
        self.copies.entry(file.to_string()).or_insert(CopyInfo { source: String::new(), name, shared: None, finished: false }).finished = finished;
    }

    /// Liste partagée issue de la copie d'un modèle (après « Inviter… »).
    pub fn shared_of(&self, source: &str) -> Option<String> {
        self.copies.values().find(|c| c.source == source).and_then(|c| c.shared.clone())
    }

    /// Note que la copie `file` est devenue la liste partagée `path`.
    pub fn set_shared(&mut self, file: &str, path: &str) {
        if let Some(c) = self.copies.get_mut(file) {
            c.shared = Some(path.to_string());
        }
    }

    pub fn info(&self, file: &str) -> Option<&CopyInfo> {
        self.copies.get(file)
    }

    /// Nom affiché d'un fichier de l'espace personnel (copie : nom du modèle ; sinon le nom
    /// du fichier sans extension).
    pub fn display_name(&self, file: &str) -> String {
        self.copies.get(file).map(|c| c.name.clone()).unwrap_or_else(|| file.rsplit('/').next().unwrap_or(file).trim_end_matches(".md").to_string())
    }

    /// Modèles d'origine cités par les copies.
    pub fn sources(&self) -> Vec<String> {
        self.copies.values().map(|c| c.source.clone()).filter(|s| !s.is_empty()).collect()
    }

    /// Dossier ou liste déplacé : modèles d'origine et listes partagées cités suivent.
    pub fn rebase(&mut self, old: &str, new: &str) -> bool {
        use super::reconcile::rebase;
        let mut changed = false;
        for c in self.copies.values_mut() {
            if let Some(n) = rebase(&c.source, old, new) {
                c.source = n;
                changed = true;
            }
            if let Some(n) = c.shared.as_deref().and_then(|s| rebase(s, old, new)) {
                c.shared = Some(n);
                changed = true;
            }
        }
        changed
    }

    /// Modèle d'origine retrouvé ailleurs (`new`) ou disparu (`new` vide : lien oublié).
    pub fn set_source(&mut self, old: &str, new: &str) -> bool {
        let mut changed = false;
        for c in self.copies.values_mut().filter(|c| c.source == old) {
            c.source = new.to_string();
            changed = true;
        }
        changed
    }

    /// Renomme une liste de l'espace personnel (copie d'un modèle ou liste créée).
    pub fn set_name(&mut self, file: &str, name: &str) {
        match self.copies.get_mut(file) {
            Some(c) => c.name = name.to_string(),
            None => {
                self.copies.insert(file.to_string(), CopyInfo { source: String::new(), name: name.to_string(), shared: None, finished: false });
            }
        }
    }

    pub fn add(&mut self, file: &str, info: CopyInfo) {
        self.copies.insert(file.to_string(), info);
    }

    pub fn remove(&mut self, file: &str) {
        self.copies.remove(file);
    }
}

/// Nouvel identifiant de copie, jamais affiché : `c-` et 16 caractères hexadécimaux.
pub fn new_copy_file() -> String {
    new_hidden_file("c")
}

/// Nom de fichier unique jamais affiché : `<préfixe>-` et 16 caractères hexadécimaux
/// (`c` : copie personnelle, `s` : liste partagée par « Inviter… »).
pub fn new_hidden_file(prefix: &str) -> String {
    let token = rusty_server::auth::random_token();
    let hex = rusty_server::auth::token_hash(&token);
    format!("{prefix}-{}.md", &hex[..16])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_copy_per_template_with_hidden_name() {
        let dir = std::env::temp_dir().join(format!("rcl_copies_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = new_copy_file();
        assert!(file.starts_with("c-") && file.len() == 21 && file.ends_with(".md"));
        assert_ne!(file, new_copy_file());
        let mut c = Copies::default();
        c.add(&file, CopyInfo { source: "Clients/visite.md".into(), name: "visite".into(), shared: None, finished: false });
        // Le fichier n'existe pas encore : pas de copie connue.
        assert_eq!(c.of_source(&dir, "Clients/visite.md"), None);
        std::fs::write(dir.join(&file), "# Visite\n").unwrap();
        assert_eq!(c.of_source(&dir, "Clients/visite.md"), Some(file.clone()));
        assert_eq!(c.display_name(&file), "visite");
        assert_eq!(c.display_name("notes perso.md"), "notes perso");
        // Renommer : la copie garde son modèle ; une liste créée reçoit un nom affiché.
        c.set_name(&file, "Visite ACME");
        assert_eq!((c.display_name(&file).as_str(), c.of_source(&dir, "Clients/visite.md")), ("Visite ACME", Some(file.clone())));
        c.set_name("notes perso.md", "Mes notes");
        assert_eq!(c.display_name("notes perso.md"), "Mes notes");
        assert_eq!(c.of_source(&dir, ""), None);
        c.save(&dir).unwrap();
        let back = Copies::load(&dir);
        assert_eq!(back.info(&file).unwrap().source, "Clients/visite.md");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
