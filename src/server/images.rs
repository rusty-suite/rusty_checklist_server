//! Images jointes aux listes du serveur.
//!
//! Rangées dans le dossier caché `.images` à côté des listes (jamais listé ni ouvert par
//! l'explorateur : les noms commençant par un point sont refusés partout ailleurs), un
//! fichier par contenu (`checklist_core::images::file_name`) : la même photo n'est gardée
//! qu'une fois par dossier, les sauvegardes et copies du dossier emportent les images.
//!
//! - envoi (`store`) : seulement PNG, JPEG, GIF, WebP d'après les octets (le SVG, qui peut
//!   contenir du script, est refusé), 10 Mo au plus, écrit à côté puis renommé ;
//! - lecture (`load`) : seulement un nom du dossier `.images` (jamais `..`, jamais un autre
//!   chemin choisi par le contenu d'une liste) ;
//! - nettoyage (`clean_tree`) : fichiers qu'aucune liste du dossier n'utilise plus supprimés
//!   (bouton de l'administration et chaque nuit).

use crate::images::{self as core, Format};
use std::path::{Path, PathBuf};

/// Résultat d'un nettoyage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Cleaned {
    pub files: u64,
    pub bytes: u64,
}

impl std::ops::AddAssign for Cleaned {
    fn add_assign(&mut self, o: Cleaned) {
        self.files += o.files;
        self.bytes += o.bytes;
    }
}

/// Range une image envoyée à côté de la liste `list_file` ; renvoie le chemin à écrire
/// dans la liste (`.images/<nom>`), ou la raison du refus.
pub fn store(list_file: &Path, data: &[u8]) -> Result<String, &'static str> {
    if data.len() > core::MAX_BYTES {
        return Err("too_big");
    }
    let fmt = Format::sniff(data).ok_or("format")?;
    let dir = list_file.parent().ok_or("path")?.join(core::DIR);
    std::fs::create_dir_all(&dir).map_err(|_| "write")?;
    let name = core::file_name(data, fmt);
    let dest = dir.join(&name);
    if !dest.exists() {
        let tmp = dir.join(format!(".{name}.tmp"));
        std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, &dest)).map_err(|_| "write")?;
    }
    Ok(core::src_of(&name))
}

/// Copie les images utilisées par `text` du dossier de la liste `from` vers celui de la
/// liste `to` (copie d'un modèle dans un autre dossier). Les images déjà présentes (même
/// nom = même contenu) ne sont pas recopiées ; une image absente est ignorée.
pub fn copy_referenced(text: &str, from: &Path, to: &Path) {
    let (Some(src_dir), Some(dst_dir)) = (from.parent().map(|p| p.join(core::DIR)), to.parent().map(|p| p.join(core::DIR))) else { return };
    if src_dir == dst_dir {
        return;
    }
    for name in core::referenced(text) {
        let (src, dst) = (src_dir.join(&name), dst_dir.join(&name));
        if dst.exists() || !src.is_file() {
            continue;
        }
        if std::fs::create_dir_all(&dst_dir).and_then(|_| std::fs::copy(&src, &dst)).is_err() {
            log::warn!("Image non copiée avec le modèle : {name}");
        }
    }
}

/// Octets et type d'une image d'une liste (`src` tel qu'écrit dans la liste).
pub fn load(list_file: &Path, src: &str) -> Option<(Vec<u8>, &'static str)> {
    let name = core::stored_name(src)?;
    let path = list_file.parent()?.join(core::DIR).join(name);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() as usize > core::MAX_BYTES {
        return None;
    }
    let data = std::fs::read(&path).ok()?;
    let fmt = Format::sniff(&data)?;
    Some((data, fmt.mime()))
}

/// Nettoie le dossier d'images de `dir` : supprime les fichiers qu'aucune liste de `dir`
/// n'utilise (et les fichiers temporaires restés d'un envoi interrompu).
pub fn clean_dir(dir: &Path) -> Cleaned {
    let images = dir.join(core::DIR);
    let Ok(entries) = std::fs::read_dir(&images) else { return Cleaned::default() };
    let lists: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("md")))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    let stored: Vec<(String, PathBuf, u64)> = entries
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (e.file_name().to_string_lossy().to_string(), e.path(), m.len()))
        })
        .collect();
    let unused = core::unused(stored.iter().map(|(n, _, _)| n.as_str()), lists.iter().map(String::as_str));
    let mut out = Cleaned::default();
    for (name, path, len) in &stored {
        if unused.contains(name) && std::fs::remove_file(path).is_ok() {
            out += Cleaned { files: 1, bytes: *len };
        }
    }
    // Dossier d'images vide : retiré aussi.
    let _ = std::fs::remove_dir(&images);
    out
}

/// Nettoie tous les dossiers d'images sous `root` (dossiers partagés, espaces des comptes).
/// Les liens symboliques ne sont pas suivis.
pub fn clean_tree(root: &Path) -> Cleaned {
    let mut out = Cleaned::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if dir.join(core::DIR).is_dir() {
            out += clean_dir(&dir);
        }
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(t) = e.file_type() else { continue };
            let name = e.file_name();
            if t.is_dir() && !name.to_string_lossy().starts_with('.') {
                stack.push(e.path());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_images_are_served_back_and_unused_ones_are_cleaned() {
        let root = std::env::temp_dir().join(format!("rcls_img_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("Clients");
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("audit.md");
        let png = b"\x89PNG\r\n\x1a\nimage-test".to_vec();
        let src = store(&list, &png).unwrap();
        assert_eq!(store(&list, &png).unwrap(), src, "même contenu : même fichier");
        assert!(store(&list, b"<svg onload=x>").is_err(), "SVG refusé");
        assert!(store(&list, &vec![0xFF; core::MAX_BYTES + 1]).is_err(), "trop grand");
        let (data, mime) = load(&list, &src).unwrap();
        assert_eq!((data, mime), (png.clone(), "image/png"));
        assert!(load(&list, "../audit.md").is_none() && load(&list, ".images/../audit.md").is_none());
        // Une liste l'utilise : gardée ; plus aucune : supprimée.
        std::fs::write(&list, format!("# A\n![x]({src})\n")).unwrap();
        let orphan = store(&list, b"\x89PNG\r\n\x1a\norpheline").unwrap();
        assert_eq!(clean_tree(&root).files, 1, "seule l'image orpheline part");
        assert!(load(&list, &src).is_some() && load(&list, &orphan).is_none());
        std::fs::write(&list, "# A\n").unwrap();
        assert_eq!(clean_tree(&root).files, 1);
        assert!(!dir.join(core::DIR).exists(), "dossier vide retiré");
        let _ = std::fs::remove_dir_all(&root);
    }
}
