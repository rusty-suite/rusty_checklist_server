//! Explorateur de la vue web (charte 12, même logique que le client) : une colonne d'accès
//! rapide et de dossiers, puis le contenu de l'emplacement en tableau (nom, nature,
//! progression, date) avec, pour un modèle, les deux actions de la suite : **Utiliser**
//! (crée sa copie, l'original ne change pas) et **Éditer** (seulement avec le droit).
//!
//! Tout le texte affiché est échappé ; les actions passent par les formulaires protégés
//! par le jeton anti-CSRF (mêmes routes que le reste du site).

use super::{access, base_of, card_menu, esc, format_date, path_url, perms, root_names, target, visible_roots, AppState, Card, CardState, ICON_FOLDER, ICON_LIST, ICON_SHARED};

/// Emplacement actif dans la colonne de gauche.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Home,
    Mine,
    /// Dossier de l'arborescence partagée (chemin relatif, vide : racine).
    Folder(String),
}

/// Contenu de la partie droite d'une page explorateur (HTML déjà échappé sauf `title` et
/// `info`, échappés ici).
pub(super) struct Content<'a> {
    pub crumbs: &'a str,
    pub title: &'a str,
    pub info: &'a str,
    pub table: &'a str,
    /// Sous le tableau : autres tableaux, formulaires (importer, créer…).
    pub extra: &'a str,
}

/// Page explorateur : colonne de gauche, fil d'Ariane, titre, tableau, puis le reste.
pub(super) fn layout(st: &AppState, who: &str, place: &Place, c: &Content) -> String {
    format!(
        "<div class=\"explorer\"><aside class=\"xtree\" aria-label=\"{nav}\">{tree}</aside><section class=\"xmain\">{crumbs}\
         <div class=\"xhead\"><h1>{title}</h1><span class=\"muted\">{info}</span></div>{table}{extra}</section></div>",
        nav = esc(&(st.t)("web.folders")),
        tree = tree(st, who, place),
        crumbs = c.crumbs,
        title = esc(c.title),
        info = esc(c.info),
        table = c.table,
        extra = c.extra,
    )
}

/// Colonne de gauche : accès rapide, puis les dossiers de premier niveau du compte (le
/// dossier actif et ses parents sont dépliés).
fn tree(st: &AppState, who: &str, place: &Place) -> String {
    let t = &st.t;
    let row = |href: &str, label: &str, active: bool, depth: usize, icon: &str| {
        format!(
            "<a class=\"xrow{a}\" style=\"--depth:{depth}\" href=\"{href}\"{cur}>{icon}<span>{label}</span></a>",
            a = if active { " active" } else { "" },
            cur = if active { " aria-current=\"page\"" } else { "" },
            label = esc(label),
        )
    };
    let mut html = format!("<h4>{}</h4>", esc(&t("web.quick_access")));
    html.push_str(&row("/", &t("web.home"), *place == Place::Home, 0, ICON_HOME));
    html.push_str(&row("/f/~", &t("web.my_lists"), *place == Place::Mine, 0, ICON_HOUSE_LIST));
    html.push_str(&row("/s", &t("web.search"), false, 0, ICON_SEARCH));
    html.push_str(&format!("<h4>{}</h4>", esc(&t("web.server_folders"))));
    let current = match place {
        Place::Folder(p) => p.clone(),
        _ => String::new(),
    };
    // Accès direct : seulement les dossiers où le compte a un droit (premier niveau).
    let roots = visible_roots(st, who);
    let tops: Vec<(String, String)> = if roots.iter().any(|r| r.is_empty()) {
        st.store.list_dir("").unwrap_or_default().into_iter().filter(|e| e.is_dir && !perms(st, who, &e.path).is_empty()).map(|e| (e.path, e.name)).collect()
    } else {
        root_names(&roots)
    };
    for (path, name) in tops {
        let open = current == path || current.starts_with(&format!("{path}/"));
        html.push_str(&row(&format!("/f/{}", path_url(&path)), &name, current == path, 0, if open { ICON_FOLDER_OPEN } else { ICON_FOLDER_SMALL }));
        if open {
            // Dossiers intermédiaires jusqu'au dossier actif.
            let mut acc = path.clone();
            for (depth, seg) in current[path.len()..].split('/').filter(|s| !s.is_empty()).enumerate() {
                acc = format!("{acc}/{seg}");
                html.push_str(&row(&format!("/f/{}", path_url(&acc)), seg, acc == current, depth + 1, ICON_FOLDER_OPEN));
            }
        }
    }
    html
}

/// Tableau des éléments ; `rows` déjà rendues (dossiers puis listes).
pub(super) fn table(st: &AppState, rows: &str) -> String {
    let t = &st.t;
    if rows.is_empty() {
        return format!("<p class=\"msg\">{}</p>", esc(&t("web.empty_folder")));
    }
    format!(
        "<table class=\"files\"><thead><tr><th class=\"ico-col\"></th><th>{name}</th><th>{nature}</th><th class=\"prog-col\">{progress}</th><th class=\"date-col\">{modified}</th><th></th></tr></thead><tbody>{rows}</tbody></table>",
        name = esc(&t("web.col_name")),
        nature = esc(&t("web.col_nature")),
        progress = esc(&t("web.col_progress")),
        modified = esc(&t("web.col_modified")),
    )
}

/// Rangée d'un dossier.
pub(super) fn folder_row(st: &AppState, url: &str, name: &str) -> String {
    let href = format!("/f/{}", path_url(url));
    format!(
        "<tr class=\"xentry dir\" data-href=\"{href}\"><td>{ICON_FOLDER}</td><td><a class=\"name\" href=\"{href}\">{name}</a></td><td class=\"muted\">{kind}</td><td></td><td></td><td></td></tr>",
        name = esc(name),
        kind = esc(&(st.t)("web.folder_kind")),
    )
}

/// Rangée d'une checklist : nature, progression (ou nombre d'éléments d'un modèle), date,
/// actions selon la nature et les droits, menu du clic droit.
pub(super) fn card_row(st: &AppState, who: &str, c: &Card, csrf: &str) -> String {
    let t = &st.t;
    let href = format!("/l/{}", path_url(&c.url));
    let (icon, class, key) = match c.state {
        CardState::Start => (ICON_LIST, "template", "web.nature_template"),
        CardState::Progress => (ICON_LIST, "mine", "web.nature_mine"),
        CardState::Shared => (ICON_SHARED, "shared", "web.nature_shared"),
    };
    let progress = match (c.state, c.progress) {
        (CardState::Start, Some((_, total, _))) => format!("<span class=\"muted\">{}</span>", esc(&t("web.items").replace("{n}", &total.to_string()))),
        (_, Some((done, total, _))) => {
            let pct = if total == 0 { 0 } else { done * 100 / total };
            format!("<span class=\"mini\"><span style=\"width:{pct}%\"></span></span><small class=\"mono\">{done}/{total}</small>")
        }
        _ => String::new(),
    };
    // Modèle : Utiliser (action principale) et, avec le droit, Éditer ; sinon Ouvrir.
    let actions = if c.state == CardState::Start {
        let edit = target(st, who, &c.url).is_some_and(|tg| access(st, who, &tg).edit_template);
        let edit_html = if edit { format!("<a class=\"button\" href=\"/e/{}\">{}</a>", path_url(&c.url), esc(&t("web.edit_short"))) } else { String::new() };
        format!(
            "<form method=\"post\" action=\"/api/use\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"path\" value=\"{path}\"><button class=\"primary\">{use_}</button></form>{edit_html}",
            csrf = esc(csrf),
            path = esc(&c.url),
            use_ = esc(&t("web.use_short")),
        )
    } else {
        format!("<a class=\"button\" href=\"{href}\">{}</a>", esc(&t("web.menu_open")))
    };
    format!(
        "<tr class=\"xentry\" data-href=\"{href}\"><td>{icon}</td><td><a class=\"name\" href=\"{href}\">{name}</a>{sub}</td>\
         <td><span class=\"badge {class}\">{badge}</span></td><td>{progress}</td><td class=\"mono muted\">{date}</td><td class=\"acts\">{actions}{menu}</td></tr>",
        name = esc(&c.name),
        sub = if c.sub.is_empty() { String::new() } else { format!("<small class=\"muted\">{}</small>", esc(&c.sub)) },
        badge = esc(&t(key)),
        date = if c.modified > 0 { esc(&format_date(c.modified)[..10]) } else { String::new() },
        menu = card_menu(st, who, c),
    )
}

/// Fil d'Ariane d'un dossier partagé (accès direct : parents du premier niveau cachés).
pub(super) fn crumbs(st: &AppState, who: &str, path: &str) -> String {
    let t = &st.t;
    let mut html = format!("<nav class=\"crumbs\"><a href=\"/f\">{}</a>", esc(&t("web.folders")));
    let base = base_of(st, who, path);
    let hidden = base.split('/').filter(|s| !s.is_empty()).count().saturating_sub(1);
    let mut acc = String::new();
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    for (i, seg) in segs.iter().enumerate() {
        acc = if acc.is_empty() { seg.to_string() } else { format!("{acc}/{seg}") };
        if i < hidden {
            continue;
        }
        if i + 1 == segs.len() {
            html.push_str(&format!(" › <strong>{}</strong>", esc(seg)));
        } else {
            html.push_str(&format!(" › <a href=\"/f/{}\">{}</a>", path_url(&acc), esc(seg)));
        }
    }
    html.push_str("</nav>");
    html
}

// Petites icônes de la colonne de gauche (SVG en ligne, sans ressource externe).
const ICON_HOME: &str = "<svg class=\"xico\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M4 11l8-7 8 7v9h-5v-6H9v6H4z\"/></svg>";
const ICON_HOUSE_LIST: &str = "<svg class=\"xico\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M5 6h14M5 12h14M5 18h9\"/></svg>";
const ICON_SEARCH: &str = "<svg class=\"xico\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><circle cx=\"11\" cy=\"11\" r=\"6\"/><path d=\"M16 16l4 4\"/></svg>";
const ICON_FOLDER_SMALL: &str = "<svg class=\"xico folder\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M3 7h7l2 2h9v10H3z\"/></svg>";
const ICON_FOLDER_OPEN: &str = "<svg class=\"xico folder\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M3 7h7l2 2h9v3H7l-4 7z\"/><path d=\"M7 12h15l-4 7H3z\"/></svg>";
