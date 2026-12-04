//! Historique des listes partagées : qui a changé quoi (ligne, avant → après) et quand.
//!
//! Une entrée par modification acceptée par le serveur, ajoutée à un fichier JSON Lines par
//! liste dans `<données>/server/history/` (nom = empreinte SHA-256 du chemin : pas de chemin
//! ni de caractère risqué dans le nom). Le fichier est raccourci quand il devient gros (les
//! entrées les plus anciennes partent).

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Taille au-delà de laquelle le fichier est raccourci, et entrées gardées alors.
const MAX_BYTES: u64 = 1024 * 1024;
const KEEP: usize = 2000;

/// Une modification enregistrée.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Secondes depuis 1970 (UTC).
    pub at: u64,
    /// Compte qui a fait la modification.
    pub by: String,
    pub line: usize,
    /// Libellé de la ligne au moment de la modification.
    pub label: String,
    /// États avant et après (`todo`, `done`…), identiques si seule la note a changé.
    pub from_state: String,
    pub to_state: String,
    pub from_note: String,
    pub to_note: String,
}

pub struct History {
    dir: PathBuf,
    /// Un seul écrivain à la fois (ajout et raccourcissement).
    lock: Mutex<()>,
}

impl History {
    pub fn new(data_dir: &Path) -> Self {
        Self { dir: data_dir.join("server").join("history"), lock: Mutex::new(()) }
    }

    fn file(&self, path: &str) -> PathBuf {
        self.dir.join(format!("{}.jsonl", rusty_server::auth::token_hash(path)))
    }

    /// Ajoute une entrée à l'historique de `path`.
    pub fn append(&self, path: &str, entry: &Entry) -> Result<(), String> {
        let _guard = self.lock.lock().map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let file = self.file(path);
        let line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&file).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| e.to_string())?;
        drop(f);
        if std::fs::metadata(&file).is_ok_and(|m| m.len() > MAX_BYTES) {
            let all = Self::read_file(&file);
            let kept: Vec<String> = all.iter().skip(all.len().saturating_sub(KEEP)).filter_map(|e| serde_json::to_string(e).ok()).collect();
            crate::document::write_atomic(&file, &(kept.join("\n") + "\n")).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn read_file(file: &Path) -> Vec<Entry> {
        std::fs::read_to_string(file).map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
    }

    /// Liste déplacée : son historique la suit.
    pub fn rename(&self, old: &str, new: &str) {
        let Ok(_guard) = self.lock.lock() else { return };
        let (from, to) = (self.file(old), self.file(new));
        if from.is_file() && !to.exists() {
            if let Err(e) = std::fs::rename(&from, &to) {
                log::warn!("Historique non déplacé : {e}");
            }
        }
    }

    /// Dernières entrées de `path`, la plus récente d'abord.
    pub fn recent(&self, path: &str, limit: usize) -> Vec<Entry> {
        let mut all = Self::read_file(&self.file(path));
        all.reverse();
        all.truncate(limit);
        all
    }

    /// Dernière modification d'une ligne (pour dire qui a été le premier en cas de conflit).
    pub fn last_for_line(&self, path: &str, line: usize) -> Option<Entry> {
        Self::read_file(&self.file(path)).into_iter().rev().find(|e| e.line == line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(by: &str, line: usize, to: &str) -> Entry {
        Entry { at: 1, by: by.into(), line, label: "Pare-feu".into(), from_state: "todo".into(), to_state: to.into(), from_note: String::new(), to_note: String::new() }
    }

    #[test]
    fn entries_are_kept_per_list_newest_first() {
        let dir = std::env::temp_dir().join(format!("rcl_hist_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let h = History::new(&dir);
        h.append("Clients/audit.md", &entry("alice", 3, "progress")).unwrap();
        h.append("Clients/audit.md", &entry("bob", 3, "done")).unwrap();
        h.append("Clients/autre.md", &entry("carla", 1, "done")).unwrap();
        let r = h.recent("Clients/audit.md", 10);
        assert_eq!(r.iter().map(|e| e.by.as_str()).collect::<Vec<_>>(), ["bob", "alice"]);
        assert_eq!(h.last_for_line("Clients/audit.md", 3).unwrap().by, "bob");
        assert!(h.last_for_line("Clients/audit.md", 9).is_none());
        assert_eq!(h.recent("Clients/autre.md", 10).len(), 1);
        // Le nom du fichier ne contient pas le chemin.
        let names: Vec<String> = std::fs::read_dir(dir.join("server/history")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| n.len() == 70 && n.ends_with(".jsonl")), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
