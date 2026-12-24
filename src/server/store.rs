//! Listes du serveur : un ou plusieurs dossiers (ou lecteurs entiers) choisis dans le
//! programme, chacun **monté** à un endroit de l'arborescence montrée aux utilisateurs
//! (« Clients » → `D:\Partage\Clients`, « Technique/Audits » → `E:\`). Un montage à la
//! racine (`""`) montre directement le contenu de ce dossier ; les dossiers intermédiaires
//! d'un montage (« Technique ») sont virtuels.
//!
//! Les chemins viennent du navigateur : ils sont **toujours** vérifiés (segments sûrs, jamais
//! `..`, jamais hors d'un dossier monté, liens symboliques non suivis).
//!
//! Les modifications d'une liste passent par un verrou par fichier et un numéro de version :
//! deux personnes qui modifient la même liste ne s'écrasent pas, et chaque modification est
//! annoncée aux autres pages ouvertes (voir `web`).

use crate::document;
use crate::markdown;
use crate::model::{Document, ItemKind};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Un dossier partagé et sa place dans l'arborescence.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mount {
    /// Chemin dans l'arborescence (`""` = racine, « Technique/Audits »…).
    #[serde(default)]
    pub at: String,
    /// Dossier réel (ou lecteur).
    pub path: PathBuf,
}

/// Normalise une place de montage ; `None` si un segment n'est pas sûr.
pub fn mount_point(at: &str) -> Option<String> {
    let at = at.replace('\\', "/");
    segments(&at).map(|s| s.join("/"))
}

/// Segment de chemin sûr (nom de dossier ou de fichier).
pub fn safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        // « ~ » désigne l'espace personnel dans les adresses (voir `web`).
        && s != "~"
        && s.chars().count() <= 120
        && !s.starts_with('.')
        && !s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
}

/// Chemin relatif (`Clients/ACME/audit.md`) → segments vérifiés, ou `None`.
pub fn segments(rel: &str) -> Option<Vec<String>> {
    let parts: Vec<String> = rel.split('/').filter(|s| !s.is_empty()).map(str::to_string).collect();
    parts.iter().all(|p| safe_segment(p)).then_some(parts)
}

/// Une entrée de dossier.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// Chemin relatif à la racine.
    pub path: String,
    pub is_dir: bool,
    /// Pour une liste : (éléments traités, total, nombre de « Pas OK » ou « Annulé »).
    pub progress: Option<(usize, usize, usize)>,
    pub modified: Option<std::time::SystemTime>,
}

pub struct Store {
    /// Montages, le plus précis d'abord (segments de la place, dossier réel).
    mounts: Vec<(Vec<String>, PathBuf)>,
    /// Verrou par liste et version (incrémentée à chaque modification).
    versions: Mutex<HashMap<String, u64>>,
    /// Dossiers réels cachés (chemins canoniques) : jamais listés ni ouverts, même par leur
    /// adresse (dossiers choisis, espaces des comptes et données du serveur s'ils se trouvent
    /// dans un dossier partagé).
    hidden: Vec<PathBuf>,
}

/// Chemin canonique de `p`, ou de son plus proche parent existant suivi du reste (un chemin
/// à créer dans un dossier caché reste caché).
fn canonical(p: &std::path::Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = p.to_path_buf();
    loop {
        if let Ok(c) = std::fs::canonicalize(&cur) {
            return tail.iter().rev().fold(c, |acc: PathBuf, part| acc.join(part));
        }
        match (cur.file_name().map(|n| n.to_os_string()), cur.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                cur = parent.to_path_buf();
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// Valeurs que la personne voyait avant sa modification. Si la ligne a été changée entre-
/// temps par quelqu'un d'autre, la modification est refusée : **le premier arrivé gagne**.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Expect {
    pub kind: Option<ItemKind>,
    pub note: Option<String>,
}

/// Résultat d'une modification.
#[derive(Debug, PartialEq)]
pub enum EditOutcome {
    /// Nouvelle version de la liste, et la ligne avant / après.
    Saved { version: u64, before: crate::model::Item, after: crate::model::Item },
    /// La ligne a changé depuis ce que la personne voyait : rien n'est écrit ; valeur actuelle.
    Conflict(crate::model::Item),
    /// La ligne n'est pas une case ou un champ (liste changée entre-temps).
    NotAnItem,
    Failed(document::SaveFailure, String),
}

impl Store {
    /// Un seul dossier, à la racine (espace personnel, tests).
    pub fn new(root: PathBuf) -> Self {
        Self::with_mounts(&[Mount { at: String::new(), path: root }])
    }

    /// Plusieurs dossiers montés ; une place invalide est ignorée, et pour une même place,
    /// le premier montage l'emporte.
    pub fn with_mounts(mounts: &[Mount]) -> Self {
        let mut list: Vec<(Vec<String>, PathBuf)> = Vec::new();
        for m in mounts {
            let Some(at) = mount_point(&m.at) else { continue };
            let segs: Vec<String> = at.split('/').filter(|s| !s.is_empty()).map(str::to_string).collect();
            if !list.iter().any(|(s, _)| *s == segs) {
                list.push((segs, m.path.clone()));
            }
        }
        // Le montage le plus précis est trouvé d'abord.
        list.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        Self { mounts: list, versions: Mutex::new(HashMap::new()), hidden: Vec::new() }
    }

    /// Cache ces dossiers réels (et tout ce qu'ils contiennent).
    pub fn with_hidden(mut self, dirs: &[PathBuf]) -> Self {
        self.hidden = dirs.iter().filter(|d| !d.as_os_str().is_empty()).map(|d| canonical(d)).collect();
        self
    }

    /// Le chemin réel est-il dans un dossier caché ?
    fn is_hidden(&self, p: &std::path::Path) -> bool {
        !self.hidden.is_empty() && {
            let c = canonical(p);
            self.hidden.iter().any(|h| c.starts_with(h))
        }
    }

    /// Dossiers réels montés (nettoyage des images).
    pub fn roots(&self) -> Vec<PathBuf> {
        self.mounts.iter().map(|(_, p)| p.clone()).collect()
    }

    /// Dossier réel du montage à la racine (utilisé par les tests pour nettoyer).
    #[cfg(test)]
    pub fn root(&self) -> &std::path::Path {
        self.mounts.iter().find(|(s, _)| s.is_empty()).map(|(_, p)| p.as_path()).unwrap_or(std::path::Path::new(""))
    }

    /// Chemin réel d'un chemin vérifié de l'arborescence, sans sortir du dossier monté
    /// (il peut ne pas exister : dossier seulement virtuel, liste à créer).
    pub fn resolve(&self, rel: &str) -> Option<PathBuf> {
        let parts = segments(rel)?;
        let (at, base) = self.mounts.iter().find(|(at, _)| parts.starts_with(at))?;
        let mut p = base.clone();
        for part in &parts[at.len()..] {
            p.push(part);
            // Lien symbolique refusé : il pourrait mener hors de la racine.
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                return None;
            }
        }
        if self.is_hidden(&p) {
            return None;
        }
        Some(p)
    }

    /// Dossiers montés plus bas que `parts` : nom du segment suivant (dossiers virtuels).
    fn virtual_children(&self, parts: &[String]) -> Vec<String> {
        let mut names: Vec<String> = self.mounts.iter().filter(|(at, _)| at.len() > parts.len() && at.starts_with(parts)).map(|(at, _)| at[parts.len()].clone()).collect();
        names.sort();
        names.dedup();
        names
    }

    /// Contenu d'un dossier : dossiers (réels et montés) puis listes, par nom ; `None` si le
    /// chemin n'existe pas dans l'arborescence.
    pub fn list_dir(&self, rel: &str) -> Option<Vec<Entry>> {
        let parts = segments(rel)?;
        let base = parts.join("/");
        let real = self.resolve(rel).filter(|d| d.is_dir());
        let virtuals = self.virtual_children(&parts);
        if real.is_none() && virtuals.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for name in virtuals {
            let path = if base.is_empty() { name.clone() } else { format!("{base}/{name}") };
            out.push(Entry { name, path, is_dir: true, progress: None, modified: None });
        }
        let entries = real.and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten();
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(kind) = e.file_type() else { continue };
            if !safe_segment(&name) || kind.is_symlink() {
                continue;
            }
            let path = if base.is_empty() { name.clone() } else { format!("{base}/{name}") };
            // Un dossier monté au même endroit cache le dossier réel du même nom.
            if out.iter().any(|x: &Entry| x.name == name) {
                continue;
            }
            let modified = e.metadata().and_then(|m| m.modified()).ok();
            if kind.is_dir() && self.is_hidden(&e.path()) {
                continue;
            }
            if kind.is_dir() {
                out.push(Entry { name, path, is_dir: true, progress: None, modified });
            } else if name.to_ascii_lowercase().ends_with(".md") {
                let progress = std::fs::read_to_string(e.path()).ok().map(|t| progress_of(&markdown::parse(&t)));
                out.push(Entry { name, path, is_dir: false, progress, modified });
            }
        }
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Some(out)
    }

    /// Tous les dossiers réels de l'arborescence (racine comprise s'il y en a une), dans
    /// l'ordre ; bornés en profondeur et en nombre.
    pub fn all_dirs(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![(String::new(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if self.resolve(&dir).is_some_and(|d| d.is_dir()) {
                out.push(dir.clone());
            }
            if depth >= 32 || out.len() >= 2000 {
                continue;
            }
            for e in self.list_dir(&dir).unwrap_or_default().into_iter().filter(|e| e.is_dir) {
                stack.push((e.path, depth + 1));
            }
        }
        out.sort_by_key(|d| d.to_lowercase());
        out
    }

    /// Tous les dossiers de l'arborescence montrée aux utilisateurs, réels **et virtuels**
    /// (racine `""` comprise), dans l'ordre : ce sont les cibles possibles d'un droit.
    pub fn tree_dirs(&self) -> Vec<String> {
        let mut out = vec![String::new()];
        let mut stack = vec![(String::new(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if depth >= 16 || out.len() >= 2000 {
                continue;
            }
            for e in self.list_dir(&dir).unwrap_or_default().into_iter().filter(|e| e.is_dir) {
                out.push(e.path.clone());
                stack.push((e.path, depth + 1));
            }
        }
        out.sort_by_key(|d| d.to_lowercase());
        out
    }

    /// Le chemin est-il la place d'un dossier monté (ou un dossier virtuel au-dessus) ? Ces
    /// dossiers-là ne se suppriment pas depuis le web (ils se règlent dans le programme).
    pub fn is_mount_point(&self, rel: &str) -> bool {
        let Some(parts) = segments(rel) else { return false };
        self.mounts.iter().any(|(at, _)| at.starts_with(&parts))
    }

    /// Met une liste ou un dossier à la corbeille du serveur (`trash`) au lieu de le
    /// supprimer : un administrateur peut encore le récupérer. Renvoie le chemin dans la corbeille.
    pub fn move_to_trash(&self, rel: &str, trash: &std::path::Path) -> Result<std::path::PathBuf, String> {
        let src = self.resolve(rel).filter(|p| p.exists()).ok_or("path")?;
        if rel.is_empty() || self.is_mount_point(rel) {
            return Err("mount".into());
        }
        std::fs::create_dir_all(trash).map_err(|e| e.to_string())?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let name = rel.replace('/', "__");
        let dest = trash.join(format!("{stamp}-{name}"));
        // Même disque : simple déplacement ; sinon copie puis suppression.
        if std::fs::rename(&src, &dest).is_err() {
            copy_all(&src, &dest).map_err(|e| e.to_string())?;
            if src.is_dir() { std::fs::remove_dir_all(&src) } else { std::fs::remove_file(&src) }.map_err(|e| e.to_string())?;
        }
        Ok(dest)
    }

    /// Le chemin est-il un dossier de l'arborescence (réel ou virtuel) ?
    pub fn is_dir(&self, rel: &str) -> bool {
        self.list_dir(rel).is_some()
    }

    /// Toutes les listes (récursif), pour la vue résumé ; `allowed` filtre par droits.
    pub fn all_lists(&self, allowed: &dyn Fn(&str) -> bool) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut stack = vec![(String::new(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            for e in self.list_dir(&dir).unwrap_or_default() {
                if e.is_dir {
                    if depth < 32 {
                        stack.push((e.path.clone(), depth + 1));
                    }
                } else if allowed(&e.path) {
                    out.push(e);
                }
            }
        }
        out.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
        out
    }

    /// Lit une liste et sa version.
    pub fn read(&self, rel: &str) -> Option<(Document, u64)> {
        if !rel.to_ascii_lowercase().ends_with(".md") {
            return None;
        }
        let text = std::fs::read_to_string(self.resolve(rel)?).ok()?;
        let version = self.versions.lock().ok()?.get(rel).copied().unwrap_or(0);
        Some((markdown::parse(&text), version))
    }

    /// Modifie une case ou un champ (état et/ou note), sous verrou ; écriture atomique.
    ///
    /// C'est le serveur qui applique la modification : il relit le fichier, vérifie que la
    /// ligne vaut toujours ce que la personne voyait (`expect`), puis écrit. Une demande
    /// déjà appliquée (même valeur) réussit sans rien réécrire : un renvoi après une coupure
    /// est sans effet.
    pub fn edit(&self, rel: &str, line: usize, kind: Option<ItemKind>, note: Option<String>, expect: &Expect) -> EditOutcome {
        let Some(path) = self.resolve(rel).filter(|_| rel.to_ascii_lowercase().ends_with(".md")) else { return EditOutcome::Failed(document::SaveFailure::Missing, "path".into()) };
        let Ok(mut versions) = self.versions.lock() else { return EditOutcome::Failed(document::SaveFailure::Other, "lock".into()) };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return EditOutcome::Failed(document::SaveFailure::of(&e), e.to_string()),
        };
        let mut doc = markdown::parse(&text);
        let Some(item) = doc.item(line).cloned() else { return EditOutcome::NotAnItem };
        let note = note.map(|n| n.chars().take(2000).collect::<String>());
        let wanted_kind = kind.filter(|k| std::mem::discriminant(k) == std::mem::discriminant(&item.kind));
        // Déjà à la valeur demandée (renvoi, ou deux personnes font la même chose) : rien à faire.
        let already = wanted_kind.is_none_or(|k| k == item.kind) && note.as_ref().is_none_or(|n| crate::markdown::clean_note(n) == item.note);
        if already {
            let v = *versions.entry(rel.to_string()).or_insert(0);
            return EditOutcome::Saved { version: v, before: item.clone(), after: item };
        }
        let stale = expect.kind.is_some_and(|k| k != item.kind) || expect.note.as_ref().is_some_and(|n| crate::markdown::clean_note(n) != item.note);
        if stale {
            return EditOutcome::Conflict(item);
        }
        doc.edit_item(line, |it| {
            // Le type de case ne change pas : seulement son état.
            if let Some(k) = wanted_kind {
                it.kind = k;
            }
            if let Some(n) = note {
                it.note = n;
            }
        });
        let after = doc.item(line).cloned().unwrap_or_else(|| item.clone());
        if let Err(e) = document::write_atomic(&path, &markdown::write(&doc)) {
            return EditOutcome::Failed(document::SaveFailure::of(&e), e.to_string());
        }
        let v = versions.entry(rel.to_string()).or_insert(0);
        *v += 1;
        EditOutcome::Saved { version: *v, before: item, after: crate::model::Item { note: crate::markdown::clean_note(&after.note), ..after } }
    }

    /// Crée un dossier dans `parent`.
    pub fn create_dir(&self, parent: &str, name: &str) -> Result<String, String> {
        if !safe_segment(name) {
            return Err("name".into());
        }
        let dir = self.resolve(parent).filter(|d| d.is_dir()).ok_or("path")?.join(name);
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
        Ok(join(parent, name))
    }

    /// Crée une liste (`content` : modèle ou liste vide) ; `.md` ajouté au besoin.
    pub fn create_list(&self, parent: &str, name: &str, content: &str) -> Result<String, String> {
        let name = if name.to_ascii_lowercase().ends_with(".md") { name.to_string() } else { format!("{name}.md") };
        if !safe_segment(&name) {
            return Err("name".into());
        }
        let path = self.resolve(parent).filter(|d| d.is_dir()).ok_or("path")?.join(&name);
        if path.exists() {
            return Err("exists".into());
        }
        document::write_atomic(&path, content).map_err(|e| e.to_string())?;
        Ok(join(parent, &name))
    }
}

/// Résultat du remplacement du texte d'un modèle.
#[derive(Debug, PartialEq)]
pub enum ReplaceOutcome {
    Saved,
    /// Le fichier a changé depuis son ouverture dans l'éditeur : rien n'est écrit.
    Conflict,
    Failed(String),
}

/// Empreinte du contenu d'un fichier (SHA-256), pour savoir s'il a changé entre-temps.
pub fn content_hash(text: &str) -> String {
    rusty_server::auth::token_hash(text)
}

impl Store {
    /// Remplace le texte d'une liste (édition d'un modèle depuis le web), sous le même verrou
    /// que les modifications de cases, et seulement si son contenu vaut encore `base_hash`.
    pub fn replace_text(&self, rel: &str, base_hash: &str, text: &str) -> ReplaceOutcome {
        let Some(path) = self.resolve(rel).filter(|p| p.is_file() && rel.to_ascii_lowercase().ends_with(".md")) else { return ReplaceOutcome::Failed("path".into()) };
        let Ok(mut versions) = self.versions.lock() else { return ReplaceOutcome::Failed("lock".into()) };
        let current = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return ReplaceOutcome::Failed(e.to_string()),
        };
        if content_hash(&current) != base_hash {
            return ReplaceOutcome::Conflict;
        }
        // Fins de ligne du fichier gardées (le navigateur envoie toujours \r\n ou \n).
        let normalized = text.replace("\r\n", "\n");
        let out = if current.contains("\r\n") { normalized.replace('\n', "\r\n") } else { normalized };
        if let Err(e) = document::write_atomic(&path, &out) {
            return ReplaceOutcome::Failed(e.to_string());
        }
        *versions.entry(rel.to_string()).or_insert(0) += 1;
        ReplaceOutcome::Saved
    }

    /// Texte brut d'une liste (copie d'un modèle : rien n'est réécrit).
    pub fn read_text(&self, rel: &str) -> Option<String> {
        if !rel.to_ascii_lowercase().ends_with(".md") {
            return None;
        }
        std::fs::read_to_string(self.resolve(rel)?).ok()
    }

    /// Supprime une liste (espace personnel seulement : vérifié par l'appelant).
    pub fn delete_list(&self, rel: &str) -> Result<(), String> {
        let path = self.resolve(rel).filter(|p| p.is_file() && rel.to_ascii_lowercase().ends_with(".md")).ok_or("path")?;
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }
}

/// Copie un fichier ou un dossier entier (liens symboliques ignorés).
fn copy_all(src: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dest)?;
        for e in std::fs::read_dir(src)?.flatten() {
            if e.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
                continue;
            }
            copy_all(&e.path(), &dest.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dest).map(|_| ())
    }
}

fn join(parent: &str, name: &str) -> String {
    let p = segments(parent).unwrap_or_default().join("/");
    if p.is_empty() {
        name.to_string()
    } else {
        format!("{p}/{name}")
    }
}

/// (traités, total, « Pas OK » + « Annulé ») d'une liste.
pub fn progress_of(doc: &Document) -> (usize, usize, usize) {
    let (counts, _) = crate::stats::compute(doc);
    use crate::model::State;
    let done = counts.total - counts.get(State::Todo) - counts.get(State::Progress);
    (done, counts.total, counts.get(State::Nok) + counts.get(State::Cancel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChoiceStatus, TaskStatus};

    fn store(name: &str) -> Store {
        let root = std::env::temp_dir().join(format!("rcl_store_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Clients/ACME")).unwrap();
        std::fs::write(root.join("Clients/ACME/audit.md"), "# Audit\n- [ ] a\n- (OK) b\n- Client {}\n").unwrap();
        std::fs::write(root.join("notes.txt"), "pas une liste").unwrap();
        Store::new(root)
    }

    #[test]
    fn paths_cannot_leave_the_root() {
        let s = store("paths");
        assert!(s.resolve("Clients/ACME/audit.md").is_some());
        for bad in ["../x.md", "Clients/../../x", "C:/Windows", "a\\..\\b", ".cache", "Clients/\0x"] {
            assert!(s.resolve(bad).is_none(), "{bad:?}");
        }
        assert!(s.read("notes.txt").is_none(), "seulement les .md");
        let _ = std::fs::remove_dir_all(s.root());
    }

    #[test]
    fn lists_folders_and_progress() {
        let s = store("list");
        let root = s.list_dir("").unwrap();
        assert_eq!(root.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Clients"]);
        let lists = s.all_lists(&|_| true);
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0].path, "Clients/ACME/audit.md");
        // Le choix « (OK) b » ne compte pas dans l'avancement (pas de `<!-- count -->`).
        assert_eq!(lists[0].progress, Some((0, 2, 0)));
        assert!(s.all_lists(&|p| !p.starts_with("Clients")).is_empty());
        let _ = std::fs::remove_dir_all(s.root());
    }

    #[test]
    fn edits_are_saved_with_a_new_version() {
        let s = store("edit");
        let (doc, v0) = s.read("Clients/ACME/audit.md").unwrap();
        let task = doc.item_indices().next().unwrap();
        let none = Expect::default();
        assert!(matches!(s.edit("Clients/ACME/audit.md", task, Some(ItemKind::Task(TaskStatus::Done)), Some("vu".into()), &none), EditOutcome::Saved { version, .. } if version == v0 + 1));
        // Un choix ne peut pas devenir une tâche (seulement changer d'état) : rien ne change.
        assert!(matches!(s.edit("Clients/ACME/audit.md", task, Some(ItemKind::Choice(ChoiceStatus::Ok)), None, &none), EditOutcome::Saved { version, .. } if version == v0 + 1));
        let text = std::fs::read_to_string(s.root().join("Clients/ACME/audit.md")).unwrap();
        assert!(text.contains("- [Validé] a {vu}"), "{text}");
        assert_eq!(s.edit("Clients/ACME/audit.md", 0, None, Some("x".into()), &none), EditOutcome::NotAnItem);
        let _ = std::fs::remove_dir_all(s.root());
    }

    #[test]
    fn several_folders_mounted_in_one_tree() {
        let base = std::env::temp_dir().join(format!("rcl_mounts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in ["racine/Commun", "clients/ACME", "audits", "racine/Clients"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(base.join("clients/ACME/visite.md"), "# Visite\n- [ ] a\n").unwrap();
        std::fs::write(base.join("audits/securite.md"), "# Sécurité\n- [ ] b\n").unwrap();
        std::fs::write(base.join("racine/Clients/cache.md"), "# Caché\n").unwrap();
        let s = Store::with_mounts(&[
            Mount { at: String::new(), path: base.join("racine") },
            Mount { at: "Clients".into(), path: base.join("clients") },
            Mount { at: "Technique\\Audits".into(), path: base.join("audits") },
            Mount { at: "../hors".into(), path: base.clone() },
        ]);
        let names = |p: &str| s.list_dir(p).unwrap().into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names(""), ["Clients", "Commun", "Technique"]);
        // « Clients » monté cache le dossier réel du même nom.
        assert_eq!(names("Clients"), ["ACME"]);
        assert_eq!(names("Technique"), ["Audits"]);
        assert!(!s.resolve("Technique").is_some_and(|p| p.exists()), "dossier virtuel");
        assert!(s.read("Technique/Audits/securite.md").is_some());
        assert!(s.read("Clients/ACME/visite.md").is_some());
        assert!(s.read("Clients/cache.md").is_none());
        assert_eq!(s.all_lists(&|_| true).len(), 2);
        // Dossiers proposés pour les droits : réels et virtuels, racine comprise.
        assert_eq!(s.tree_dirs(), ["", "Clients", "Clients/ACME", "Commun", "Technique", "Technique/Audits"]);
        // Rien de créé dans un dossier virtuel ; montage invalide ignoré.
        assert_eq!(s.create_dir("Technique", "x"), Err("path".into()));
        assert!(s.list_dir("hors").is_none() && s.list_dir("..").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn first_change_wins_and_replays_are_harmless() {
        let s = store("conflict");
        let rel = "Clients/ACME/audit.md";
        let task = s.read(rel).unwrap().0.item_indices().next().unwrap();
        let saw_todo = Expect { kind: Some(ItemKind::Task(TaskStatus::Todo)), note: None };
        // Alice et Bob voyaient « à faire » ; Alice arrive la première.
        assert!(matches!(s.edit(rel, task, Some(ItemKind::Task(TaskStatus::Done)), None, &saw_todo), EditOutcome::Saved { .. }));
        match s.edit(rel, task, Some(ItemKind::Task(TaskStatus::Cancel)), None, &saw_todo) {
            EditOutcome::Conflict(now) => assert_eq!(now.kind, ItemKind::Task(TaskStatus::Done)),
            other => panic!("{other:?}"),
        }
        // Renvoi de la modification d'Alice (après une coupure) : sans effet, pas un conflit.
        let v = s.read(rel).unwrap().1;
        assert!(matches!(s.edit(rel, task, Some(ItemKind::Task(TaskStatus::Done)), None, &saw_todo), EditOutcome::Saved { version, .. } if version == v));
        // Note : même règle.
        let saw_empty = Expect { kind: None, note: Some(String::new()) };
        assert!(matches!(s.edit(rel, task, None, Some("vu".into()), &saw_empty), EditOutcome::Saved { .. }));
        assert!(matches!(s.edit(rel, task, None, Some("autre".into()), &saw_empty), EditOutcome::Conflict(_)));
        assert!(std::fs::read_to_string(s.root().join(rel)).unwrap().contains("- [Validé] a {vu}"));
        let _ = std::fs::remove_dir_all(s.root());
    }

    #[test]
    fn template_text_is_replaced_only_if_unchanged() {
        let s = store("replace");
        let rel = "Clients/ACME/audit.md";
        let base = content_hash(&s.read_text(rel).unwrap());
        assert_eq!(s.replace_text(rel, &base, "# Audit v2\r\n- [ ] nouveau\r\n"), ReplaceOutcome::Saved);
        assert_eq!(s.read_text(rel).unwrap(), "# Audit v2\n- [ ] nouveau\n", "fins de ligne du fichier gardées");
        // Deuxième éditeur ouvert avant : refusé, rien d'écrasé.
        assert_eq!(s.replace_text(rel, &base, "# Autre\n"), ReplaceOutcome::Conflict);
        assert!(s.read_text(rel).unwrap().starts_with("# Audit v2"));
        assert!(matches!(s.replace_text("../x.md", &base, "x"), ReplaceOutcome::Failed(_)));
        let _ = std::fs::remove_dir_all(s.root());
    }

    #[test]
    fn trash_keeps_what_is_deleted_and_protects_mounts() {
        let s = store("trash");
        let trash = s.root().with_extension("trash");
        let _ = std::fs::remove_dir_all(&trash);
        let dest = s.move_to_trash("Clients/ACME/audit.md", &trash).unwrap();
        assert!(dest.is_file() && s.read("Clients/ACME/audit.md").is_none());
        let dir = s.move_to_trash("Clients/ACME", &trash).unwrap();
        assert!(dir.is_dir() && !s.is_dir("Clients/ACME"));
        assert!(s.move_to_trash("", &trash).is_err(), "la racine ne part jamais");
        assert!(s.is_mount_point("") && !s.is_mount_point("Clients"));
        assert!(s.move_to_trash("absent.md", &trash).is_err());
        let _ = std::fs::remove_dir_all(&trash);
        let _ = std::fs::remove_dir_all(s.root());
    }

    #[test]
    fn creation_of_folders_and_lists() {
        let s = store("create");
        assert_eq!(s.create_dir("Clients", "Nouveau").unwrap(), "Clients/Nouveau");
        assert_eq!(s.create_list("Clients/Nouveau", "Visite", "# Visite\n").unwrap(), "Clients/Nouveau/Visite.md");
        assert_eq!(s.create_list("Clients/Nouveau", "Visite", "x"), Err("exists".into()));
        assert_eq!(s.create_dir("Clients", ".."), Err("name".into()));
        assert_eq!(s.create_dir("../..", "x"), Err("path".into()));
        s.delete_list("Clients/Nouveau/Visite.md").unwrap();
        assert!(s.read("Clients/Nouveau/Visite.md").is_none());
        assert!(s.delete_list("Clients/Nouveau").is_err(), "pas un dossier");
        let _ = std::fs::remove_dir_all(s.root());
    }

    #[test]
    fn hidden_folders_are_never_listed_nor_opened() {
        let base = std::env::temp_dir().join(format!("rcl_hidden_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("Clients")).unwrap();
        std::fs::create_dir_all(base.join("comptes/u_alice")).unwrap();
        std::fs::write(base.join("comptes/u_alice/c-1.md"), "# Ma liste
- [ ] x
").unwrap();
        std::fs::write(base.join("Clients/visite.md"), "# Visite
- [ ] x
").unwrap();
        let s = Store::new(base.clone()).with_hidden(&[base.join("comptes")]);
        let names: Vec<String> = s.list_dir("").unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Clients"]);
        assert!(s.resolve("comptes/u_alice/c-1.md").is_none() && s.read("comptes/u_alice/c-1.md").is_none(), "pas même par l'adresse");
        assert!(s.resolve("comptes/nouveau.md").is_none(), "rien à créer dedans");
        assert!(s.all_lists(&|_| true).iter().all(|e| !e.path.starts_with("comptes")));
        assert!(s.read("Clients/visite.md").is_some());
        let _ = std::fs::remove_dir_all(&base);
    }
}
