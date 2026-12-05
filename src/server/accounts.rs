//! Comptes du serveur et droits par dossier.
//!
//! - Un **compte** a un nom unique, une empreinte de mot de passe (Argon2id, jamais le mot de
//!   passe), des groupes, et des droits par dossier.
//! - Un **groupe** porte des droits par dossier, partagés par ses membres.
//! - Un dossier peut recevoir **plusieurs droits** à la fois (ex. Utiliser + Collaborer).
//! - Un droit vaut pour le dossier indiqué et tout ce qu'il contient. Les droits
//!   **s'additionnent** : ceux du compte, de ses groupes et des dossiers parents s'ajoutent
//!   (« Clients » = Lire, « Clients/ACME » = Collaborer → dans ACME : Lire + Collaborer).
//! - N'importe quel droit permet de voir ; « Gérer » comprend tous les autres. Un
//!   administrateur peut tout faire.
//!
//! Enregistré dans `<données>/server/accounts.toml` (aucun mot de passe en clair).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Un droit. Les droits sont indépendants et s'additionnent (voir [`Perms`]) ; l'ordre ne
/// sert qu'à l'affichage et à lire les anciens fichiers (un seul niveau par dossier, qui
/// comprenait les niveaux inférieurs).
///
/// Un fichier du dossier partagé est soit un **modèle** (par défaut), soit une **liste
/// partagée** (voir `shares`). Utiliser un modèle en fait une copie personnelle : l'original
/// ne change pas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Right {
    /// Voir les modèles et les listes, sans rien changer.
    Read,
    /// Partir d'un modèle : copie personnelle, remplie dans son espace.
    Use,
    /// Remplir les listes partagées (travail à plusieurs). Ancien nom : `fill`.
    #[serde(alias = "fill")]
    Collaborate,
    /// Créer des dossiers, des listes et des modèles. Ancien nom : `edit`.
    #[serde(alias = "edit")]
    Create,
    /// Changer les modèles d'origine, les partager ou en refaire des modèles.
    EditTemplates,
    /// Tout.
    Manage,
    /// Masqué : le dossier et tout son contenu sont invisibles pour ce compte (ou ce groupe),
    /// même si un autre droit (d'un groupe, d'un dossier parent) y donne accès. L'emporte
    /// sur tous les autres droits ; seul le rôle d'administrateur passe outre.
    Hidden,
}

impl Right {
    /// Tous les droits, dans l'ordre d'affichage (éditeurs, légende).
    pub const ALL: [Right; 7] = [Right::Read, Right::Use, Right::Collaborate, Right::Create, Right::EditTemplates, Right::Manage, Right::Hidden];
    /// Droits qui donnent accès (tout sauf « Masqué »).
    pub const GRANTS: [Right; 6] = [Right::Read, Right::Use, Right::Collaborate, Right::Create, Right::EditTemplates, Right::Manage];

    pub fn key(self) -> &'static str {
        match self {
            Right::Read => "right.read",
            Right::Use => "right.use",
            Right::Collaborate => "right.collaborate",
            Right::Create => "right.create",
            Right::EditTemplates => "right.edit_templates",
            Right::Manage => "right.manage",
            Right::Hidden => "right.hidden",
        }
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }

    /// Explication courte du droit (légende de l'éditeur des droits).
    pub fn help_key(self) -> &'static str {
        match self {
            Right::Read => "right.read_help",
            Right::Use => "right.use_help",
            Right::Collaborate => "right.collaborate_help",
            Right::Create => "right.create_help",
            Right::EditTemplates => "right.edit_templates_help",
            Right::Manage => "right.manage_help",
            Right::Hidden => "right.hidden_help",
        }
    }
}


/// Ensemble de droits (sur un dossier, ou effectifs sur un chemin).
///
/// Enregistré comme une liste (`["use", "collaborate"]`). Un ancien fichier qui donne un seul
/// niveau (`"collaborate"`) est lu comme ce niveau et tous ceux en dessous, ce qui garde
/// exactement les mêmes possibilités qu'avant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Perms(u8);

impl Perms {
    pub const NONE: Perms = Perms(0);

    /// Tous les droits d'accès (jamais « Masqué »).
    pub fn all() -> Self {
        Right::GRANTS.iter().copied().collect()
    }

    /// Un seul droit.
    pub fn one(r: Right) -> Self {
        Perms(r.bit())
    }

    /// Ancien niveau : ce droit et tous ceux qui le précèdent.
    pub fn up_to(level: Right) -> Self {
        Right::GRANTS.iter().copied().filter(|r| *r <= level).collect()
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Droit présent tel quel (sans les déductions de [`Perms::allows`]).
    pub fn contains(self, r: Right) -> bool {
        self.0 & r.bit() != 0
    }

    /// Ce que l'ensemble permet : le droit lui-même, « Gérer » comprend tout, et n'importe
    /// quel droit permet de voir (« Lire »).
    pub fn allows(self, r: Right) -> bool {
        self.contains(r) || self.contains(Right::Manage) || (r == Right::Read && !self.is_empty())
    }

    pub fn insert(&mut self, r: Right) {
        self.0 |= r.bit();
    }

    pub fn remove(&mut self, r: Right) {
        self.0 &= !r.bit();
    }

    pub fn union(self, other: Perms) -> Perms {
        Perms(self.0 | other.0)
    }

    /// Droits présents, dans l'ordre d'affichage.
    pub fn iter(self) -> impl Iterator<Item = Right> {
        Right::ALL.into_iter().filter(move |r| self.contains(*r))
    }
}

impl FromIterator<Right> for Perms {
    fn from_iter<I: IntoIterator<Item = Right>>(it: I) -> Self {
        let mut p = Perms::NONE;
        for r in it {
            p.insert(r);
        }
        p
    }
}

impl From<Right> for Perms {
    fn from(r: Right) -> Self {
        Perms::one(r)
    }
}

impl Serialize for Perms {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Perms {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            /// Ancien format : un niveau.
            Level(Right),
            List(Vec<Right>),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::Level(r) => Perms::up_to(r),
            Raw::List(l) => l.into_iter().collect(),
        })
    }
}

/// Droits par dossier (chemin relatif, `""` = racine).
pub type Rules = BTreeMap<String, Perms>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub password_hash: String,
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub groups: Vec<String>,
    /// Dossier (chemin relatif, `""` = racine) → droits.
    #[serde(default)]
    pub rights: Rules,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    #[serde(default)]
    pub rights: Rules,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Accounts {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub groups: Vec<Group>,
}

/// Suit le fichier des comptes : quand un autre processus le change (la fenêtre du serveur
/// pendant que le service tourne, ou l'inverse), la copie en mémoire est relue. Sans cela,
/// un compte créé ou un mot de passe changé dans la fenêtre ne permettait pas de se
/// connecter au service avant son redémarrage.
pub struct Watcher {
    path: PathBuf,
    seen: Option<std::time::SystemTime>,
}

impl Watcher {
    pub fn new(data_dir: &Path) -> Self {
        let path = Accounts::file(data_dir);
        let seen = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        Self { path, seen }
    }

    /// Relit le fichier s'il a changé depuis la dernière fois ; `true` si la copie en mémoire
    /// a été remplacée. Un fichier illisible (en cours d'écriture) est ignoré jusqu'au
    /// prochain passage.
    pub fn poll(&mut self, target: &std::sync::RwLock<Accounts>) -> bool {
        let Ok(modified) = std::fs::metadata(&self.path).and_then(|m| m.modified()) else { return false };
        if self.seen == Some(modified) {
            return false;
        }
        let Some(fresh) = std::fs::read_to_string(&self.path).ok().and_then(|t| toml::from_str::<Accounts>(&t).ok()) else { return false };
        self.seen = Some(modified);
        match target.write() {
            Ok(mut acc) if *acc != fresh => {
                *acc = fresh;
                true
            }
            _ => false,
        }
    }
}

/// Provenance d'un droit effectif.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// Compte administrateur : tous les droits.
    Admin,
    /// Droit donné explicitement au compte.
    Account,
    /// Droit reçu d'un groupe dont le compte est membre.
    Group(String),
}

/// Nom de compte ou de groupe valide : lettres, chiffres, `.`, `-`, `_`, 1 à 64 caractères.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 64 && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Normalise un chemin de dossier pour les droits : segments séparés par `/`, sans `/` au bord.
pub fn norm_folder(path: &str) -> String {
    path.split(['/', '\\']).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/")
}

/// Le dossier `folder` (normalisé) contient-il `path` (normalisé) ?
fn folder_contains(folder: &str, path: &str) -> bool {
    folder.is_empty() || path == folder || path.starts_with(&format!("{folder}/"))
}

/// Droits d'une table pour `path` : union de ceux de tous les dossiers qui le contiennent.
fn rules_for(rights: &Rules, path: &str) -> Perms {
    let path = norm_folder(path);
    rights.iter().filter(|(f, _)| folder_contains(&norm_folder(f), &path)).fold(Perms::NONE, |acc, (_, p)| acc.union(*p))
}

impl Accounts {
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
        data_dir.join("server").join("accounts.toml")
    }

    /// Renomme un compte (nom valide et libre ; un simple changement de casse est permis).
    /// Droits et groupes suivent : ils sont portés par le compte.
    pub fn rename_account(&mut self, old: &str, new: &str) -> Result<String, String> {
        let new = new.trim();
        if !valid_name(new) {
            return Err("name".into());
        }
        if !old.eq_ignore_ascii_case(new) && self.find(new).is_some() {
            return Err("exists".into());
        }
        let a = self.accounts.iter_mut().find(|a| a.name.eq_ignore_ascii_case(old)).ok_or("unknown")?;
        let before = std::mem::replace(&mut a.name, new.to_string());
        Ok(before)
    }

    pub fn find(&self, name: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.name.eq_ignore_ascii_case(name))
    }

    /// Droits effectifs d'un compte sur un chemin (dossier ou liste) ; vide : aucun accès.
    /// Union des droits du compte et de ses groupes, sur ce dossier et ses parents ; tous les
    /// droits pour un administrateur.
    pub fn perms(&self, account: &str, path: &str) -> Perms {
        match self.find(account) {
            Some(a) if a.admin => Perms::all(),
            Some(_) => self.explicit_perms(account, path),
            None => Perms::NONE,
        }
    }

    /// Droits donnés **explicitement** (au compte ou à ses groupes) sur un chemin, sans
    /// compter le rôle d'administrateur.
    pub fn explicit_perms(&self, account: &str, path: &str) -> Perms {
        let Some(a) = self.find(account) else { return Perms::NONE };
        let all = self.groups_of(a).fold(rules_for(&a.rights, path), |acc, g| acc.union(rules_for(&g.rights, path)));
        // « Masqué » sur ce dossier ou un parent (compte ou groupe) : plus aucun accès.
        if all.contains(Right::Hidden) {
            Perms::NONE
        } else {
            all
        }
    }

    /// Accès direct : dossiers les plus hauts où le compte a un droit (aucun dossier parent
    /// accessible). La personne voit ces dossiers comme premier niveau, jamais leurs parents.
    /// `[""]` (la racine) pour un administrateur ou un droit sur la racine. `exists` : le
    /// dossier existe-t-il encore (un droit sur un dossier disparu n'est pas proposé).
    pub fn visible_roots(&self, account: &str, exists: impl Fn(&str) -> bool) -> Vec<String> {
        let Some(a) = self.find(account) else { return Vec::new() };
        if a.admin || !self.perms(account, "").is_empty() {
            return vec![String::new()];
        }
        let mut folders: Vec<String> = a.rights.keys().map(|f| norm_folder(f)).collect();
        for g in self.groups_of(a) {
            folders.extend(g.rights.keys().map(|f| norm_folder(f)));
        }
        folders.sort();
        folders.dedup();
        let viewable = |f: &str| !self.perms(account, f).is_empty();
        let mut roots: Vec<String> = folders
            .into_iter()
            .filter(|f| !f.is_empty() && viewable(f) && exists(f))
            .filter(|f| {
                // Aucun parent strict accessible.
                let segs: Vec<&str> = f.split('/').collect();
                (1..segs.len()).all(|n| !viewable(&segs[..n].join("/")))
            })
            .collect();
        roots.sort_by_key(|f| f.to_lowercase());
        roots
    }

    /// Dossier de premier niveau (accès direct) qui contient `path`, s'il y en a un.
    pub fn root_of(&self, account: &str, path: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
        let p = norm_folder(path);
        self.visible_roots(account, exists).into_iter().find(|r| folder_contains(r, &p))
    }

    /// Chaque droit effectif sur un chemin et d'où il vient (le compte d'abord, puis le
    /// premier groupe qui le donne).
    pub fn explain(&self, account: &str, path: &str) -> Vec<(Right, Source)> {
        let Some(a) = self.find(account) else { return Vec::new() };
        if a.admin {
            return vec![(Right::Manage, Source::Admin)];
        }
        let own = rules_for(&a.rights, path);
        let groups: Vec<(&Group, Perms)> = self.groups_of(a).map(|g| (g, rules_for(&g.rights, path))).collect();
        let mut out: Vec<(Right, Source)> = Right::ALL
            .into_iter()
            .filter_map(|r| {
                if own.contains(r) {
                    Some((r, Source::Account))
                } else {
                    groups.iter().find(|(_, p)| p.contains(r)).map(|(g, _)| (r, Source::Group(g.name.clone())))
                }
            })
            .collect();
        // Masqué : aucun autre droit ne compte.
        if out.iter().any(|(r, _)| *r == Right::Hidden) {
            out.retain(|(r, _)| *r == Right::Hidden);
        }
        out
    }

    /// Noms des groupes (existants) dont le compte est membre.
    pub fn group_names_of(&self, account: &str) -> Vec<String> {
        self.find(account).map(|a| self.groups_of(a).map(|g| g.name.clone()).collect()).unwrap_or_default()
    }

    /// Groupes dont le compte est membre.
    fn groups_of<'a>(&'a self, a: &'a Account) -> impl Iterator<Item = &'a Group> + 'a {
        self.groups.iter().filter(move |g| a.groups.iter().any(|n| n.eq_ignore_ascii_case(&g.name)))
    }

    /// Droits effectifs d'un compte sur chaque dossier cité par ses droits ou ceux de ses
    /// groupes (pour le résumé de la page Serveur), par dossier.
    pub fn effective(&self, account: &str) -> Vec<(String, Vec<(Right, Source)>)> {
        let Some(a) = self.find(account) else { return Vec::new() };
        if a.admin {
            return vec![(String::new(), self.explain(account, ""))];
        }
        let mut folders: Vec<String> = a.rights.keys().map(|f| norm_folder(f)).collect();
        for g in self.groups_of(a) {
            folders.extend(g.rights.keys().map(|f| norm_folder(f)));
        }
        folders.sort();
        folders.dedup();
        folders.into_iter().map(|f| (f.clone(), self.explain(account, &f))).filter(|(_, r)| !r.is_empty()).collect()
    }

    /// Dossier déplacé (`old` → `new`) : les droits sur lui et ses sous-dossiers suivent.
    /// Renvoie `true` si un droit a changé.
    pub fn rebase_folders(&mut self, old: &str, new: &str) -> bool {
        let mut changed = false;
        let maps = self.accounts.iter_mut().map(|a| &mut a.rights).chain(self.groups.iter_mut().map(|g| &mut g.rights));
        for rights in maps {
            let moved: Vec<(String, String)> = rights.keys().filter_map(|k| super::reconcile::rebase(&norm_folder(k), old, new).map(|n| (k.clone(), n))).collect();
            for (k, n) in moved {
                if let Some(r) = rights.remove(&k) {
                    let merged = rights.get(&n).copied().unwrap_or_default().union(r);
                    rights.insert(n, merged);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Renomme un groupe (et l'appartenance de ses membres) ; erreur si le nom est invalide
    /// ou déjà pris.
    pub fn rename_group(&mut self, old: &str, new: &str) -> Result<(), String> {
        let new = new.trim();
        if !valid_name(new) {
            return Err("name".into());
        }
        if !old.eq_ignore_ascii_case(new) && self.groups.iter().any(|g| g.name.eq_ignore_ascii_case(new)) {
            return Err("exists".into());
        }
        let Some(g) = self.groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(old)) else { return Err("name".into()) };
        g.name = new.to_string();
        for a in &mut self.accounts {
            for n in &mut a.groups {
                if n.eq_ignore_ascii_case(old) {
                    *n = new.to_string();
                }
            }
        }
        Ok(())
    }

    /// Ajoute ou retire un compte d'un groupe.
    pub fn set_member(&mut self, account: &str, group: &str, member: bool) {
        if let Some(a) = self.accounts.iter_mut().find(|a| a.name.eq_ignore_ascii_case(account)) {
            a.groups.retain(|n| !n.eq_ignore_ascii_case(group));
            if member {
                a.groups.push(group.to_string());
            }
        }
    }

    /// Supprime un groupe et l'appartenance de ses membres.
    pub fn remove_group(&mut self, group: &str) {
        self.groups.retain(|g| !g.name.eq_ignore_ascii_case(group));
        for a in &mut self.accounts {
            a.groups.retain(|n| !n.eq_ignore_ascii_case(group));
        }
    }

    /// Vérifie un mot de passe ; renvoie le nom exact du compte.
    pub fn login(&self, name: &str, password: &str) -> Option<String> {
        let a = self.find(name)?;
        rusty_server::auth::verify_password(password, &a.password_hash).then(|| a.name.clone())
    }

    /// Crée ou remplace le mot de passe d'un compte.
    pub fn set_password(&mut self, name: &str, password: &str) -> Result<(), String> {
        if !valid_name(name) {
            return Err("name".into());
        }
        if password.chars().count() < rusty_server::auth::MIN_PASSWORD {
            return Err("password".into());
        }
        let hash = rusty_server::auth::hash_password(password)?;
        match self.accounts.iter_mut().find(|a| a.name.eq_ignore_ascii_case(name)) {
            Some(a) => a.password_hash = hash,
            None => self.accounts.push(Account { name: name.into(), password_hash: hash, ..Default::default() }),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Accounts {
        let mut acc = Accounts::default();
        acc.set_password("alice", "mot-de-passe-long").unwrap();
        acc.set_password("bob", "mot-de-passe-long").unwrap();
        acc.set_password("admin", "mot-de-passe-long").unwrap();
        acc.accounts[2].admin = true;
        acc.accounts[0].rights.insert("Clients".into(), Right::Read.into());
        acc.accounts[0].rights.insert("Clients/ACME".into(), Right::Collaborate.into());
        acc.accounts[1].groups.push("techniciens".into());
        acc.groups.push(Group { name: "techniciens".into(), rights: BTreeMap::from([("".into(), Right::Read.into()), ("Interventions".into(), Right::Create.into())]) });
        acc
    }

    fn set(rs: &[Right]) -> Perms {
        rs.iter().copied().collect()
    }

    #[test]
    fn hidden_wins_and_direct_access_shows_only_top_folders() {
        let mut a = sample();
        // alice : Lire sur Clients, Collaborer sur Clients/ACME ; bob (techniciens) : Lire partout.
        assert_eq!(a.visible_roots("alice", |_| true), vec!["Clients".to_string()]);
        assert_eq!(a.visible_roots("bob", |_| true), vec![String::new()], "droit sur la racine");
        assert_eq!(a.visible_roots("admin", |_| true), vec![String::new()]);
        a.accounts[0].rights.insert("Interne/RH".into(), Right::Read.into());
        assert_eq!(a.visible_roots("alice", |_| true), vec!["Clients".to_string(), "Interne/RH".to_string()]);
        assert_eq!(a.visible_roots("alice", |f| f != "Interne/RH"), vec!["Clients".to_string()], "dossier disparu");
        assert_eq!(a.root_of("alice", "Clients/ACME/x.md", |_| true).as_deref(), Some("Clients"));
        assert_eq!(a.root_of("alice", "Interne", |_| true), None);
        // Masqué sur un dossier : invisible même avec le droit d'un groupe sur la racine.
        a.accounts[1].rights.insert("Interventions/Secret".into(), Right::Hidden.into());
        assert!(a.perms("bob", "Interventions/Secret/x.md").is_empty());
        assert!(!a.perms("bob", "Interventions/autre.md").is_empty());
        assert_eq!(a.explain("bob", "Interventions/Secret").into_iter().map(|x| x.0).collect::<Vec<_>>(), vec![Right::Hidden]);
        // Masqué donné au groupe : vaut pour tous ses membres ; l'administrateur passe outre.
        a.groups[0].rights.insert("Clients".into(), Right::Hidden.into());
        assert!(a.perms("bob", "Clients/x.md").is_empty());
        assert!(!a.perms("admin", "Clients/x.md").is_empty());
        assert!(!Perms::all().contains(Right::Hidden) && !Perms::up_to(Right::Manage).contains(Right::Hidden));
    }

    #[test]
    fn rights_add_up_over_parent_folders() {
        let a = sample();
        assert_eq!(a.perms("alice", "Clients/Autre/liste.md"), set(&[Right::Read]));
        assert_eq!(a.perms("alice", "Clients/ACME/audit.md"), set(&[Right::Read, Right::Collaborate]), "parent + sous-dossier");
        assert_eq!(a.perms("alice", "Clients/ACMEX/audit.md"), set(&[Right::Read]), "préfixe de nom, pas de dossier");
        assert!(a.perms("alice", "Interne/x.md").is_empty());
    }

    #[test]
    fn several_rights_on_one_folder_and_groups() {
        let mut a = sample();
        // Plusieurs droits sur un même dossier, plus ceux du groupe : tout s'additionne.
        a.accounts[1].rights.insert("Interventions".into(), set(&[Right::Use, Right::Collaborate]));
        let p = a.perms("bob", "Interventions/2026/01.md");
        assert_eq!(p, set(&[Right::Read, Right::Use, Right::Collaborate, Right::Create]));
        assert!(!p.allows(Right::EditTemplates));
        assert_eq!(a.perms("bob", "partout.md"), set(&[Right::Read]));
        assert!(!a.perms("bob", "Clients/x.md").allows(Right::Collaborate));
        // Gérer comprend tout ; n'importe quel droit permet de voir.
        assert!(Perms::one(Right::Manage).allows(Right::EditTemplates));
        assert!(Perms::one(Right::Create).allows(Right::Read) && !Perms::NONE.allows(Right::Read));
        assert_eq!(a.perms("ADMIN", "n/importe/ou.md"), Perms::all());
        assert!(a.perms("inconnu", "x.md").is_empty());
    }

    #[test]
    fn effective_rights_say_where_they_come_from() {
        let mut a = sample();
        a.accounts[1].rights.insert("Interventions/Urgent".into(), Right::Use.into());
        assert_eq!(a.explain("bob", "Interventions/x.md"), [(Right::Read, Source::Group("techniciens".into())), (Right::Create, Source::Group("techniciens".into()))]);
        assert_eq!(a.explain("bob", "Interventions/Urgent/x.md")[1], (Right::Use, Source::Account), "les droits du compte s'ajoutent à ceux du groupe");
        assert_eq!(a.explain("admin", "x"), [(Right::Manage, Source::Admin)]);
        assert!(a.explicit_perms("admin", "x").is_empty(), "le rôle d'administrateur n'est pas un droit explicite");
        assert_eq!(a.explicit_perms("bob", "Interventions/x.md"), set(&[Right::Read, Right::Create]));
        let eff = a.effective("bob");
        assert_eq!(eff.iter().map(|(f, r)| (f.as_str(), r.len())).collect::<Vec<_>>(), [("", 1), ("Interventions", 2), ("Interventions/Urgent", 3)]);
        // Renommer un groupe garde ses membres ; le supprimer les retire.
        a.rename_group("techniciens", "techs").unwrap();
        assert_eq!(a.explain("bob", "Interventions/x.md")[0].1, Source::Group("techs".into()));
        assert_eq!(a.rename_group("techs", "../x"), Err("name".into()));
        a.set_member("alice", "techs", true);
        assert!(a.perms("alice", "Interventions/x.md").contains(Right::Create));
        a.remove_group("techs");
        assert!(a.accounts.iter().all(|x| x.groups.is_empty()));
    }

    #[test]
    fn old_right_names_are_read() {
        let a: Accounts = toml::from_str("[[accounts]]
name = \"x\"
password_hash = \"h\"
[accounts.rights]
A = \"fill\"
B = \"edit\"
C = \"edit_templates\"
").unwrap();
        let r = &a.accounts[0].rights;
        // Un ancien niveau devient ce droit et tous ceux en dessous : rien ne change.
        assert_eq!(r["A"], set(&[Right::Read, Right::Use, Right::Collaborate]));
        assert_eq!(r["B"], Perms::up_to(Right::Create));
        assert!(r["C"].contains(Right::EditTemplates) && !r["C"].contains(Right::Manage));
        // Nouveau format : une liste, relue telle quelle.
        let text = toml::to_string(&a).unwrap();
        assert!(text.contains("A = [\"read\", \"use\", \"collaborate\"]"), "{text}");
        assert_eq!(toml::from_str::<Accounts>(&text).unwrap(), a);
    }

    #[test]
    fn passwords_and_names_are_checked() {
        let mut a = sample();
        assert_eq!(a.login("Alice", "mot-de-passe-long").as_deref(), Some("alice"));
        assert!(a.login("alice", "faux").is_none());
        assert_eq!(a.set_password("x", "court"), Err("password".into()));
        assert_eq!(a.set_password("../x", "mot-de-passe-long"), Err("name".into()));
        assert!(!a.accounts.iter().any(|x| x.password_hash.contains("mot-de-passe")));
    }

    #[test]
    fn saved_and_loaded() {
        let dir = std::env::temp_dir().join(format!("rcl_acc_{}", std::process::id()));
        let a = sample();
        a.save(&dir).unwrap();
        assert_eq!(Accounts::load(&dir), a);
        let _ = std::fs::remove_dir_all(dir);
    }
}
