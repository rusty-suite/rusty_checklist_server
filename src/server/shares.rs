//! Listes partagées : un fichier du dossier partagé est un **modèle** par défaut (l'utiliser
//! en fait une copie personnelle) ou une **liste partagée** (remplie à plusieurs, en direct).
//!
//! Une liste partagée peut l'être avec **tout le monde** (ceux qui ont le droit
//! « Collaborer » sur son dossier) ou avec des **comptes et groupes choisis** : seuls eux, la
//! personne qui l'a partagée et les administrateurs la voient alors.
//!
//! Gardé dans les données du serveur (`<données>/server/shared.toml`), hors des dossiers
//! partagés : personne ne peut le changer en déposant un fichier.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Avec qui une liste est partagée.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audience {
    /// Compte qui a partagé la liste (la voit et règle le partage).
    #[serde(default)]
    pub owner: String,
    /// Comptes et groupes choisis ; les deux vides : tous ceux qui ont accès au dossier.
    #[serde(default)]
    pub accounts: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    /// Nom affiché (la liste est rangée sous un identifiant caché).
    #[serde(default)]
    pub name: String,
    /// Modèle d'origine (pour « Voir le modèle »).
    #[serde(default)]
    pub source: String,
}

impl Audience {
    /// Partagée avec des personnes choisies (et non avec tout le dossier) ?
    pub fn restricted(&self) -> bool {
        !self.accounts.is_empty() || !self.groups.is_empty()
    }

    /// Le compte fait-il partie du partage (nommé, ou membre d'un groupe nommé) ?
    pub fn includes(&self, account: &str, groups_of_account: &[String]) -> bool {
        self.accounts.iter().any(|a| a.eq_ignore_ascii_case(account)) || self.groups.iter().any(|g| groups_of_account.iter().any(|x| x.eq_ignore_ascii_case(g)))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Shares {
    /// Chemins (dans l'arborescence du serveur) des listes partagées.
    #[serde(default)]
    shared: BTreeSet<String>,
    /// Avec qui chaque liste est partagée (absente : tout le dossier, sans propriétaire).
    #[serde(default)]
    audience: BTreeMap<String, Audience>,
}

impl Shares {
    pub fn load(data_dir: &Path) -> Self {
        std::fs::read_to_string(Self::file(data_dir)).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), String> {
        let path = Self::file(data_dir);
        std::fs::create_dir_all(path.parent().unwrap_or(data_dir)).map_err(|e| e.to_string())?;
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        crate::document::write_atomic(&path, &text).map_err(|e| e.to_string())
    }

    fn file(data_dir: &Path) -> PathBuf {
        data_dir.join("server").join("shared.toml")
    }

    pub fn is_shared(&self, path: &str) -> bool {
        self.shared.contains(path)
    }

    /// Marque ou démarque une liste partagée (démarquée : son partage est oublié).
    pub fn set(&mut self, path: &str, shared: bool) {
        if shared {
            self.shared.insert(path.to_string());
        } else {
            self.shared.remove(path);
            self.audience.remove(path);
        }
    }

    pub fn audience(&self, path: &str) -> Audience {
        self.audience.get(path).cloned().unwrap_or_default()
    }

    pub fn set_audience(&mut self, path: &str, audience: Audience) {
        self.audience.insert(path.to_string(), audience);
    }

    /// Oublie les listes dont le fichier n'existe plus (supprimées hors du programme) ;
    /// renvoie le nombre de listes oubliées.
    pub fn retain_existing(&mut self, exists: impl Fn(&str) -> bool) -> usize {
        let gone: Vec<String> = self.shared.iter().filter(|p| !exists(p)).cloned().collect();
        for p in &gone {
            self.set(p, false);
        }
        gone.len()
    }

    /// Toutes les listes partagées.
    pub fn paths(&self) -> Vec<String> {
        self.shared.iter().cloned().collect()
    }

    /// Modèles d'origine cités par les partages.
    pub fn sources(&self) -> Vec<String> {
        self.audience.values().map(|a| a.source.clone()).filter(|s| !s.is_empty()).collect()
    }

    /// Dossier ou liste déplacé : les listes partagées dessous changent de chemin (avec leur
    /// partage), ainsi que les modèles d'origine cités. Renvoie (ancien, nouveau) des listes.
    pub fn rebase(&mut self, old: &str, new: &str) -> Vec<(String, String)> {
        use super::reconcile::rebase;
        let moved: Vec<(String, String)> = self.shared.iter().filter_map(|p| rebase(p, old, new).map(|n| (p.clone(), n))).collect();
        for (o, n) in &moved {
            self.shared.remove(o);
            self.shared.insert(n.clone());
            if let Some(a) = self.audience.remove(o) {
                self.audience.insert(n.clone(), a);
            }
        }
        for a in self.audience.values_mut() {
            if let Some(n) = rebase(&a.source, old, new) {
                a.source = n;
            }
        }
        moved
    }

    /// Modèle d'origine retrouvé ailleurs (`new`) ou disparu (`new` vide).
    pub fn set_source(&mut self, old: &str, new: &str) -> bool {
        let mut changed = false;
        for a in self.audience.values_mut().filter(|a| a.source == old) {
            a.source = new.to_string();
            changed = true;
        }
        changed
    }

    /// Listes partagées nommément avec ce compte (pour « Partagées avec moi »).
    pub fn shared_with(&self, account: &str, groups_of_account: &[String]) -> Vec<String> {
        self.shared
            .iter()
            .filter(|p| self.audience.get(*p).is_some_and(|a| a.restricted() && (a.includes(account, groups_of_account) || a.owner.eq_ignore_ascii_case(account))))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_saved_and_read() {
        let dir = std::env::temp_dir().join(format!("rcl_shares_{}", std::process::id()));
        let mut s = Shares::default();
        s.set("Clients/audit.md", true);
        s.set("x.md", true);
        s.set("x.md", false);
        s.set_audience("Clients/audit.md", Audience { owner: "chef".into(), accounts: vec!["alice".into()], groups: vec!["techs".into()], ..Default::default() });
        s.save(&dir).unwrap();
        let back = Shares::load(&dir);
        assert!(back.is_shared("Clients/audit.md") && !back.is_shared("x.md"));
        let a = back.audience("Clients/audit.md");
        assert!(a.restricted() && a.includes("Alice", &[]) && a.includes("bob", &["TECHS".into()]) && !a.includes("bob", &[]));
        assert_eq!(back.shared_with("bob", &["techs".into()]), ["Clients/audit.md"]);
        assert!(back.shared_with("carla", &[]).is_empty());
        // Liste supprimée : oubliée (partage compris).
        let mut pruned = back.clone();
        assert_eq!(pruned.retain_existing(|p| p != "Clients/audit.md"), 1);
        assert!(!pruned.is_shared("Clients/audit.md") && !pruned.audience("Clients/audit.md").restricted());
        // Ancien fichier (sans partage nommé) : lu, partagé avec tout le dossier.
        let old: Shares = toml::from_str("shared = [\"a.md\"]").unwrap();
        assert!(old.is_shared("a.md") && !old.audience("a.md").restricted());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
