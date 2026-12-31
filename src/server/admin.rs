//! Administration à distance (comptes administrateurs) : une seule mise en œuvre des
//! opérations, utilisée par l'API du client lourd (`/api/admin`, JSON) et par la page web
//! « Administration » (`/admin`, formulaires). Client et web font donc exactement la même
//! chose, avec les mêmes contrôles.
//!
//! Garde-fous : on ne peut ni supprimer son propre compte ni se retirer le rôle
//! d'administrateur, et il reste toujours au moins un administrateur.

use super::accounts::{valid_name, Accounts, Group, Perms, Right, Rules};
use super::web::AppState;
use crate::protocol::{AdminAccount, AdminGroup, AdminOp, AdminRules, AdminView};

/// Identifiant d'un droit dans les messages (`read`, `edit_templates`…).
pub fn right_id(r: Right) -> String {
    serde_json::to_value(r).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn parse_right(id: &str) -> Option<Right> {
    serde_json::from_value(serde_json::Value::String(id.to_string())).ok()
}

fn rules_out(rules: &Rules) -> AdminRules {
    rules.iter().map(|(f, p)| (f.clone(), p.iter().map(right_id).collect())).collect()
}

/// Vue d'ensemble envoyée au client (jamais les empreintes des mots de passe).
pub fn view(st: &AppState) -> AdminView {
    let acc = st.accounts.read().map(|a| a.clone()).unwrap_or_default();
    AdminView {
        accounts: acc.accounts.iter().map(|a| AdminAccount { name: a.name.clone(), admin: a.admin, groups: a.groups.clone(), rights: rules_out(&a.rights), assistant: a.assistant }).collect(),
        groups: acc.groups.iter().map(|g| AdminGroup { name: g.name.clone(), rights: rules_out(&g.rights) }).collect(),
        // Racine exclue : le client la propose lui-même en tête de liste.
        folders: st.store.tree_dirs().into_iter().filter(|d| !d.is_empty()).collect(),
        rights: Right::ALL.iter().map(|r| right_id(*r)).collect(),
        min_password: rusty_server::auth::MIN_PASSWORD,
        assistant: Some(super::assistant::model_info(st)),
    }
}

/// Le compte est-il administrateur ?
pub fn is_admin(st: &AppState, who: &str) -> bool {
    st.accounts.read().is_ok_and(|a| a.find(who).is_some_and(|x| x.admin))
}

fn admins(acc: &Accounts) -> usize {
    acc.accounts.iter().filter(|a| a.admin).count()
}

/// Applique une opération pour l'administrateur `who` ; erreur : code court (voir
/// `protocol::AdminReply`). Les comptes sont enregistrés à chaque changement.
pub fn apply(st: &AppState, who: &str, op: AdminOp) -> Result<(), &'static str> {
    match op {
        // Suppression : même procédure que la fenêtre du serveur (listes partagées transmises,
        // espace personnel gardé sur le disque).
        AdminOp::DeleteAccount { name } => {
            if name.eq_ignore_ascii_case(who) {
                return Err("self");
            }
            {
                let acc = st.accounts.read().map_err(|_| "unknown")?;
                let target = acc.find(&name).ok_or("unknown")?;
                if target.admin && admins(&acc) <= 1 {
                    return Err("last_admin");
                }
            }
            super::offboard::delete_account(&st.data_dir, &st.accounts, Some(&st.shares), &name, false).map_err(|_| "unknown")?;
            super::account::reload(st);
            crate::activity!(st, "Administration : {who} a supprimé le compte {name}");
            return Ok(());
        }
        AdminOp::RenameAccount { name, new_name } => {
            super::offboard::rename_account(&st.data_dir, &st.accounts, Some(&st.shares), &name, &new_name).map_err(|e| match e.as_str() {
                "name" => "name",
                "exists" => "exists",
                _ => "unknown",
            })?;
            super::account::reload(st);
            super::account::notify(st, new_name.trim(), "admin", &(st.t)("notify.renamed").replace("{name}", new_name.trim()), "/account");
            crate::activity!(st, "Administration : {who} a renommé un compte");
            return Ok(());
        }
        AdminOp::AssistantModel { install } => {
            super::assistant::set_model(st, install)?;
            crate::activity!(st, "Administration : {who} a {} le modèle de l'assistant", if install { "téléchargé" } else { "supprimé" });
            return Ok(());
        }
        AdminOp::AssistantCompute { compute } => {
            super::assistant::set_compute(st, compute)?;
            crate::activity!(st, "Administration : {who} a changé le calcul de l'IA du serveur");
            return Ok(());
        }
        AdminOp::Mkdir { parent, name } => {
            st.store.create_dir(&parent, name.trim()).map_err(|_| "folder")?;
            crate::activity!(st, "Administration : {who} a créé un dossier dans « {parent} »");
            return Ok(());
        }
        _ => {}
    }
    // Comptes à prévenir après le changement (droits, groupe, rôle).
    let touched: Vec<String> = match &op {
        AdminOp::SetAdmin { name, .. } | AdminOp::SetPassword { name, .. } | AdminOp::SetAssistant { name, .. } => vec![name.clone()],
        AdminOp::SetMember { account, .. } => vec![account.clone()],
        AdminOp::SetRights { group: false, subject, .. } => vec![subject.clone()],
        AdminOp::SetRights { group: true, subject, .. } => st.accounts.read().map(|a| a.accounts.iter().filter(|x| x.groups.iter().any(|g| g.eq_ignore_ascii_case(subject))).map(|x| x.name.clone()).collect()).unwrap_or_default(),
        _ => Vec::new(),
    };
    let key = match &op {
        AdminOp::SetPassword { .. } => "notify.password",
        _ => "notify.rights",
    };
    apply_accounts(st, who, op)?;
    for name in touched.iter().filter(|n| !n.eq_ignore_ascii_case(who)) {
        super::account::notify(st, name, "admin", &(st.t)(key).replace("{who}", who), "/");
    }
    Ok(())
}

/// Opérations sur le fichier des comptes (verrou en écriture le temps du changement).
fn apply_accounts(st: &AppState, who: &str, op: AdminOp) -> Result<(), &'static str> {
    let mut acc = st.accounts.write().map_err(|_| "unknown")?;
    match op {
        AdminOp::CreateAccount { name, password, admin } => {
            let name = name.trim().to_string();
            if !valid_name(&name) {
                return Err("name");
            }
            if acc.find(&name).is_some() {
                return Err("exists");
            }
            acc.set_password(&name, &password).map_err(|e| if e == "password" { "password" } else { "name" })?;
            if let Some(a) = acc.accounts.iter_mut().find(|a| a.name == name) {
                a.admin = admin;
            }
        }
        AdminOp::SetPassword { name, password } => {
            acc.find(&name).ok_or("unknown")?;
            acc.set_password(&name, &password).map_err(|e| if e == "password" { "password" } else { "name" })?;
        }
        AdminOp::SetAdmin { name, admin } => {
            if !admin && name.eq_ignore_ascii_case(who) {
                return Err("self");
            }
            let others = admins(&acc);
            let a = acc.accounts.iter_mut().find(|a| a.name.eq_ignore_ascii_case(&name)).ok_or("unknown")?;
            if a.admin && !admin && others <= 1 {
                return Err("last_admin");
            }
            a.admin = admin;
        }
        AdminOp::SetAssistant { name, assistant } => {
            let a = acc.accounts.iter_mut().find(|a| a.name.eq_ignore_ascii_case(&name)).ok_or("unknown")?;
            a.assistant = assistant;
        }
        AdminOp::CreateGroup { name } => {
            let name = name.trim().to_string();
            if !valid_name(&name) {
                return Err("name");
            }
            if acc.groups.iter().any(|g| g.name.eq_ignore_ascii_case(&name)) {
                return Err("exists");
            }
            acc.groups.push(Group { name, rights: Rules::new() });
        }
        AdminOp::RenameGroup { name, new_name } => {
            if !acc.groups.iter().any(|g| g.name.eq_ignore_ascii_case(&name)) {
                return Err("unknown");
            }
            acc.rename_group(&name, &new_name).map_err(|e| if e == "exists" { "exists" } else { "name" })?;
        }
        AdminOp::DeleteGroup { name } => {
            if !acc.groups.iter().any(|g| g.name.eq_ignore_ascii_case(&name)) {
                return Err("unknown");
            }
            acc.remove_group(&name);
        }
        AdminOp::SetMember { account, group, member } => {
            if acc.find(&account).is_none() || !acc.groups.iter().any(|g| g.name.eq_ignore_ascii_case(&group)) {
                return Err("unknown");
            }
            // Nom exact du groupe (casse d'origine).
            let exact = acc.groups.iter().find(|g| g.name.eq_ignore_ascii_case(&group)).map(|g| g.name.clone()).unwrap_or(group);
            acc.set_member(&account, &exact, member);
        }
        AdminOp::SetRights { group, subject, folder, rights } => {
            let mut perms = Perms::NONE;
            for id in &rights {
                perms.insert(parse_right(id).ok_or("right")?);
            }
            let folder = super::accounts::norm_folder(&folder);
            let rules = if group {
                &mut acc.groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(&subject)).ok_or("unknown")?.rights
            } else {
                &mut acc.accounts.iter_mut().find(|a| a.name.eq_ignore_ascii_case(&subject)).ok_or("unknown")?.rights
            };
            // Ancienne écriture du même dossier (barres, casse des séparateurs) remplacée.
            rules.retain(|f, _| super::accounts::norm_folder(f) != folder);
            if !perms.is_empty() {
                rules.insert(folder, perms);
            }
        }
        AdminOp::DeleteAccount { .. } | AdminOp::RenameAccount { .. } | AdminOp::Mkdir { .. } | AdminOp::AssistantModel { .. } | AdminOp::AssistantCompute { .. } => unreachable!("traités plus haut"),
    }
    acc.save(&st.data_dir).map_err(|_| "unknown")?;
    crate::activity!(st, "Administration : changement par {who}");
    Ok(())
}
