//! Départ d'un compte : ses listes partagées passent à quelqu'un d'autre (par défaut la
//! première personne invitée), son espace personnel peut être exporté puis supprimé.
//!
//! Fonctions sans interface, utilisées par la page « Comptes ». Serveur en marche : le partage
//! est changé dans son état en mémoire (sinon il réécrirait l'ancien) ; sinon sur le disque.

use super::accounts::Accounts;
use super::shares::Shares;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// Espace personnel d'un compte (copies des modèles, listes créées), dans le dossier des
/// espaces choisi dans les réglages du serveur (relus ici : la page « Comptes » et le serveur
/// en marche voient toujours le même dossier, voir `server::personal_root`).
pub fn personal_dir(data_dir: &Path, account: &str) -> PathBuf {
    let settings: crate::app::Settings = rusty_core::settings::load(data_dir);
    super::personal_root(&settings.server, data_dir).join(format!("u_{}", account.to_lowercase()))
}

/// Listes de l'espace personnel : (fichier, nom affiché).
pub fn personal_lists(data_dir: &Path, account: &str) -> Vec<(PathBuf, String)> {
    let dir = personal_dir(data_dir, account);
    let copies = super::copies::Copies::load(&dir);
    let store = super::store::Store::new(dir.clone());
    store.all_lists(&|_| true).into_iter().map(|e| (dir.join(&e.path), copies.display_name(&e.path))).collect()
}

/// Copie les listes de l'espace personnel dans `dest`, sous leur nom affiché (noms uniques).
pub fn export_space(data_dir: &Path, account: &str, dest: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut n = 0;
    for (file, name) in personal_lists(data_dir, account) {
        let base: String = name.chars().map(|c| if c.is_alphanumeric() || " ._-()".contains(c) { c } else { '_' }).collect();
        let base = if base.trim().is_empty() { "liste".to_string() } else { base.trim().to_string() };
        let mut target = dest.join(format!("{base}.md"));
        let mut k = 2;
        while target.exists() {
            target = dest.join(format!("{base} ({k}).md"));
            k += 1;
        }
        std::fs::copy(&file, &target).map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

/// Nouveau propriétaire d'une liste partagée : la première personne invitée (autre que
/// celle qui part), sinon le premier membre d'un groupe invité, sinon personne (les
/// gestionnaires du dossier la gèrent alors).
pub fn heir(audience: &super::shares::Audience, leaving: &str, accounts: &Accounts) -> String {
    if let Some(a) = audience.accounts.iter().find(|a| !a.eq_ignore_ascii_case(leaving) && accounts.find(a).is_some()) {
        return a.clone();
    }
    for g in &audience.groups {
        if let Some(m) = accounts.accounts.iter().find(|a| !a.name.eq_ignore_ascii_case(leaving) && a.groups.iter().any(|x| x.eq_ignore_ascii_case(g))) {
            return m.name.clone();
        }
    }
    String::new()
}

/// Listes partagées dont le compte est propriétaire : (chemin, nom affiché, héritier).
pub fn owned_lists(shares: &Shares, leaving: &str, accounts: &Accounts) -> Vec<(String, String, String)> {
    shares
        .paths()
        .into_iter()
        .filter_map(|p| {
            let a = shares.audience(&p);
            a.owner.eq_ignore_ascii_case(leaving).then(|| {
                let name = if a.name.is_empty() { p.rsplit('/').next().unwrap_or(&p).trim_end_matches(".md").to_string() } else { a.name.clone() };
                (p.clone(), name, heir(&a, leaving, accounts))
            })
        })
        .collect()
}

/// Transmet les listes du compte qui part et le retire des partages. Renvoie
/// (nom affiché, nouveau propriétaire) de chaque liste transmise.
pub fn transfer(shares: &mut Shares, leaving: &str, accounts: &Accounts) -> Vec<(String, String)> {
    let mut done = Vec::new();
    for p in shares.paths() {
        let mut a = shares.audience(&p);
        let before = a.clone();
        if a.owner.eq_ignore_ascii_case(leaving) {
            let new = heir(&a, leaving, accounts);
            done.push((if a.name.is_empty() { p.clone() } else { a.name.clone() }, new.clone()));
            a.owner = new;
        }
        a.accounts.retain(|n| !n.eq_ignore_ascii_case(leaving));
        // L'héritier n'a plus besoin d'être nommé : il est propriétaire.
        let owner = a.owner.clone();
        a.accounts.retain(|n| !n.eq_ignore_ascii_case(&owner));
        if a.restricted() || !before.restricted() {
            shares.set_audience(&p, a);
        } else {
            // Plus personne d'invité : la liste reste au nouveau propriétaire seul.
            a.accounts.push(owner);
            shares.set_audience(&p, a);
        }
    }
    done
}

/// Ce qu'a fait la suppression d'un compte.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub transferred: Vec<(String, String)>,
    pub space_deleted: bool,
}

/// Supprime un compte : listes partagées transmises, compte retiré, espace personnel supprimé
/// si demandé. `shares` : l'état du serveur en marche, sinon `None` (fichier sur le disque).
pub fn delete_account(data_dir: &Path, accounts: &Arc<RwLock<Accounts>>, shares: Option<&RwLock<Shares>>, leaving: &str, delete_space: bool) -> Result<Report, String> {
    let mut report = Report::default();
    {
        let acc = accounts.read().map_err(|e| e.to_string())?.clone();
        match shares {
            Some(lock) => {
                let mut s = lock.write().map_err(|e| e.to_string())?;
                report.transferred = transfer(&mut s, leaving, &acc);
                s.save(data_dir)?;
            }
            None => {
                let mut s = Shares::load(data_dir);
                report.transferred = transfer(&mut s, leaving, &acc);
                s.save(data_dir)?;
            }
        }
    }
    {
        let mut acc = accounts.write().map_err(|e| e.to_string())?;
        acc.accounts.retain(|a| !a.name.eq_ignore_ascii_case(leaving));
        acc.save(data_dir)?;
    }
    // Profil, image et notifications du compte supprimés.
    let mut profiles = rusty_server::profile::Profiles::load(data_dir);
    profiles.remove(data_dir, leaving);
    profiles.save(data_dir)?;
    let mut notes = rusty_server::notify::Notifications::load(data_dir);
    notes.clear(leaving);
    notes.save(data_dir)?;
    if delete_space {
        let dir = personal_dir(data_dir, leaving);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        report.space_deleted = true;
    }
    log::info!("Compte supprimé ; {} liste(s) transmise(s)", report.transferred.len());
    Ok(report)
}

/// Renomme un compte : droits et groupes (portés par le compte), listes partagées (propriétaire
/// et invités) et espace personnel suivent. `shares` : l'état du serveur en marche, sinon
/// `None` (fichier sur le disque). Les sessions ouvertes sous l'ancien nom se terminent.
pub fn rename_account(data_dir: &Path, accounts: &Arc<RwLock<Accounts>>, shares: Option<&RwLock<Shares>>, old: &str, new: &str) -> Result<String, String> {
    let (before, after) = {
        let mut acc = accounts.write().map_err(|e| e.to_string())?;
        let before = acc.rename_account(old, new)?;
        let after = new.trim().to_string();
        acc.save(data_dir)?;
        (before, after)
    };
    let rename_in = |s: &mut Shares| {
        for p in s.paths() {
            let mut a = s.audience(&p);
            let mut changed = false;
            if a.owner.eq_ignore_ascii_case(&before) {
                a.owner = after.clone();
                changed = true;
            }
            for n in &mut a.accounts {
                if n.eq_ignore_ascii_case(&before) {
                    *n = after.clone();
                    changed = true;
                }
            }
            if changed {
                s.set_audience(&p, a);
            }
        }
    };
    match shares {
        Some(lock) => {
            let mut s = lock.write().map_err(|e| e.to_string())?;
            rename_in(&mut s);
            s.save(data_dir)?;
        }
        None => {
            let mut s = Shares::load(data_dir);
            rename_in(&mut s);
            s.save(data_dir)?;
        }
    }
    // Profil, image et notifications suivent (fichiers de l'espace compte).
    let mut profiles = rusty_server::profile::Profiles::load(data_dir);
    profiles.rename(data_dir, &before, &after);
    profiles.save(data_dir)?;
    let mut notes = rusty_server::notify::Notifications::load(data_dir);
    notes.rename(&before, &after);
    notes.save(data_dir)?;
    let (from, to) = (personal_dir(data_dir, &before), personal_dir(data_dir, &after));
    if from != to && from.is_dir() && !to.exists() {
        std::fs::rename(&from, &to).map_err(|e| e.to_string())?;
    }
    log::info!("Compte renommé");
    Ok(after)
}

/// Mot de confirmation aléatoire (à recopier pour valider une suppression).
pub fn confirmation_word() -> String {
    const WORDS: [&str; 12] = ["MONTAGNE", "RIVIERE", "SOLEIL", "FORET", "NUAGE", "ORANGE", "LUNE", "VOLCAN", "GLACIER", "PRAIRIE", "TEMPETE", "OCEAN"];
    let hex = rusty_server::auth::token_hash(&rusty_server::auth::random_token());
    let n = u32::from_str_radix(&hex[..8], 16).unwrap_or(0);
    format!("{}-{:03}", WORDS[(n as usize) % WORDS.len()], (n >> 8) % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::shares::Audience;

    #[test]
    fn shared_lists_go_to_the_first_invited_and_space_is_exported_then_deleted() {
        let dir = std::env::temp_dir().join(format!("rcl_offboard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut acc = Accounts::default();
        for n in ["paul", "anne", "marc"] {
            acc.set_password(n, "mot-de-passe-long").unwrap();
        }
        acc.accounts[2].groups.push("techs".into());
        let accounts = Arc::new(RwLock::new(acc));
        let mut shares = Shares::default();
        shares.set("A/s-1.md", true);
        shares.set_audience("A/s-1.md", Audience { owner: "paul".into(), accounts: vec!["anne".into()], groups: vec![], name: "Visite".into(), source: String::new() });
        shares.set("A/s-2.md", true);
        shares.set_audience("A/s-2.md", Audience { owner: "paul".into(), accounts: vec![], groups: vec!["techs".into()], name: "Ronde".into(), source: String::new() });
        shares.save(&dir).unwrap();
        // Héritiers prévus : la première invitée, sinon un membre du groupe invité.
        let planned = owned_lists(&shares, "paul", &accounts.read().unwrap());
        assert_eq!(planned.iter().map(|(_, n, h)| (n.as_str(), h.as_str())).collect::<Vec<_>>(), [("Visite", "anne"), ("Ronde", "marc")]);
        // Espace personnel exporté sous les noms affichés.
        let space = personal_dir(&dir, "paul");
        std::fs::create_dir_all(&space).unwrap();
        std::fs::write(space.join("c-1234.md"), "# Ma liste\n").unwrap();
        let mut copies = crate::server::copies::Copies::default();
        copies.set_name("c-1234.md", "Ma liste");
        copies.save(&space).unwrap();
        let out = dir.join("export");
        assert_eq!(export_space(&dir, "paul", &out).unwrap(), 1);
        assert!(out.join("Ma liste.md").is_file());
        // Suppression : listes transmises, compte retiré, espace supprimé.
        let r = delete_account(&dir, &accounts, None, "paul", true).unwrap();
        assert_eq!(r.transferred.len(), 2);
        assert!(r.space_deleted && !space.exists());
        let s = Shares::load(&dir);
        assert_eq!(s.audience("A/s-1.md").owner, "anne");
        assert!(s.audience("A/s-1.md").restricted(), "toujours réservée");
        assert_eq!(s.audience("A/s-2.md").owner, "marc");
        assert!(accounts.read().unwrap().find("paul").is_none());
        // Renommer : listes partagées, invités et espace personnel suivent.
        std::fs::create_dir_all(personal_dir(&dir, "anne")).unwrap();
        rename_account(&dir, &accounts, None, "anne", "anne.m").unwrap();
        let s = Shares::load(&dir);
        assert_eq!(s.audience("A/s-1.md").owner, "anne.m");
        assert!(personal_dir(&dir, "anne.m").is_dir() && !personal_dir(&dir, "anne").exists());
        assert!(accounts.read().unwrap().find("anne.m").is_some());
        assert_eq!(rename_account(&dir, &accounts, None, "anne.m", "marc").err().as_deref(), Some("exists"));
        assert_eq!(rename_account(&dir, &accounts, None, "anne.m", "pas valide").err().as_deref(), Some("name"));
        let w = confirmation_word();
        assert!(w.contains('-') && w.len() >= 8);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
