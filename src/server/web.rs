//! Vue web du serveur : connexion, accueil (mes listes, récentes, dossiers), dossier, liste
//! (modifiable selon les droits), résumé, événements en direct.
//!
//! Deux espaces : l'**arborescence partagée** (dossiers montés, voir `store`), où chaque
//! fichier est un modèle ou une liste partagée (`shares`), et l'**espace personnel** de
//! chaque compte (adresses `~/…`) qui reçoit les copies des modèles utilisés.
//!
//! Sécurité (voir aussi `rusty_server::web`) :
//! - pages rendues par le serveur, **tout texte échappé** ; aucun HTML du fichier n'est
//!   interprété ; le seul script est `/static/app.js` (pas de script en ligne, CSP stricte) ;
//! - session par cookie `HttpOnly` / `SameSite=Lax` / `Secure` ; chaque modification exige
//!   le jeton anti-CSRF de la session ; essais de connexion limités par adresse ;
//! - page demandée sans session : la connexion y ramène (`?next=`, chemin local seulement) ;
//!   le programme ouvre la vue web déjà connectée avec un ticket à usage unique (`/sso`) ;
//! - droits vérifiés **côté serveur** à chaque requête (voir `Access`) ;
//! - chemins vérifiés par `store` (jamais hors du dossier des listes).

use super::accounts::{Accounts, Perms, Right};
use super::store::{EditOutcome, Expect, Store};
use crate::model::{FieldInput, ItemKind, LineKind, State};
use crate::protocol::{parse_state, state_name};
use axum::extract::{ConnectInfo, Form, Path as UrlPath, Query, State as AxState};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusty_server::auth::Sessions;
pub(super) use rusty_server::web::esc;
use rusty_server::web::enc;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};

pub(super) const COOKIE: &str = "rcl_session";
mod explorer;

const APP_JS: &str = include_str!("static/app.js");
const STYLE_CSS: &str = include_str!("static/style.css");
/// Logo du programme (vue web : en-tête, page de connexion, animation d'ouverture) et icône d'onglet.
const LOGO_SVG: &str = include_str!("../../assets/img/logo-app.svg");
const FAVICON_PNG: &[u8] = include_bytes!("../../assets/img/logo-app-32.png");
/// Cookie de session du navigateur : l'animation d'ouverture n'est montrée qu'une fois par visite.
const SPLASH_COOKIE: &str = "rcl_splash";
/// Listes récentes gardées par compte.
const RECENT_MAX: usize = 10;

/// Modification annoncée aux pages ouvertes sur la même liste.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Change {
    /// Liste concernée, espace personnel distingué par compte (jamais envoyé aux pages).
    #[serde(skip)]
    pub key: String,
    pub path: String,
    pub line: usize,
    pub state: String,
    pub note: String,
    pub version: u64,
    pub by: String,
    /// Pour l'historique affiché en direct : libellé de la ligne et heure (secondes UTC).
    pub label: String,
    pub at: u64,
    /// Copie personnelle créée par cette modification (modèle rempli sans droit de le
    /// changer) : la page continue sur la copie. Seulement dans la réponse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved: Option<String>,
    /// Nom donné à cette nouvelle checklist de travail (à proposer de renommer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_name: Option<String>,
}

/// Textes de la vue web (traduits par le programme, langue de l'interface).
pub type Texts = Arc<dyn Fn(&str) -> String + Send + Sync>;

pub struct AppState {
    pub accounts: Arc<RwLock<Accounts>>,
    /// Arborescence partagée (dossiers montés).
    pub store: Arc<Store>,
    /// Listes partagées (les autres fichiers sont des modèles).
    pub shares: RwLock<super::shares::Shares>,
    /// Historique des modifications des listes partagées.
    pub history: super::history::History,
    /// Données du serveur (marques de partage).
    pub data_dir: std::path::PathBuf,
    /// Dossier des espaces personnels (un sous-dossier par compte), hors des dossiers partagés.
    pub personal_root: std::path::PathBuf,
    pub personal: Mutex<HashMap<String, Arc<Store>>>,
    /// Verrou des index de copies personnelles (une copie par modèle et par compte).
    pub copies_lock: Mutex<()>,
    pub sessions: Sessions<String>,
    pub changes: tokio::sync::broadcast::Sender<Change>,
    pub https: bool,
    pub recent: Mutex<HashMap<String, Vec<String>>>,
    pub t: Texts,
    /// Espace compte : profils (e-mail, image, double authentification, réglages) et
    /// notifications (voir `account`).
    pub profiles: RwLock<rusty_server::profile::Profiles>,
    pub notes: Mutex<rusty_server::notify::Notifications>,
    /// Connexions en attente du code de double authentification : jeton → (compte, heure,
    /// page où revenir).
    pub pending_logins: Mutex<HashMap<String, (String, u64, String)>>,
    /// Tickets d'ouverture de la vue web depuis le programme : ticket → (compte, heure).
    /// Usage unique, valables `TICKET_SECS`.
    pub web_tickets: Mutex<HashMap<String, (String, u64)>>,
    /// Journal d'activité (qui a fait quoi, et quand).
    pub activity: super::activity::Activity,
    /// Imprimantes partagées (réglages du serveur) : les seules acceptées par `/api/print`.
    pub printers: Vec<String>,
}

/// Taille maximale d'un PDF envoyé à l'impression (polices intégrées comprises).
pub const PRINT_MAX_BYTES: usize = 32 * 1024 * 1024;

/// Durée de validité d'un ticket d'ouverture de la vue web (secondes).
pub const TICKET_SECS: u64 = 60;

/// Ce que le serveur dit de lui-même (`GET /api/info`, charte 14). Protocole et capacités
/// sont dans `checklist_core::protocol::compat`, partagés avec le programme.
pub fn api_info() -> rusty_core::compat::ApiInfo {
    rusty_core::compat::ApiInfo {
        app: crate::app::APP_ID.to_string(),
        version: crate::app::VERSION.to_string(),
        protocol: checklist_core::protocol::compat::PROTOCOL,
        min_client_protocol: checklist_core::protocol::compat::MIN_CLIENT_PROTOCOL,
        features: checklist_core::protocol::compat::FEATURES.iter().map(|f| f.to_string()).collect(),
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    let info = Arc::new(api_info());
    let (info_route, info_fallback, info_guard) = (info.clone(), info.clone(), info);
    Router::new()
        .route("/", get(home))
        .route("/login", get(login_page).post(login))
        .route("/sso", get(sso))
        .route("/api/web_ticket", post(api_web_ticket))
        .route("/logout", post(logout))
        .route("/f", get(folder_root))
        .route("/f/{*path}", get(folder))
        .route("/l/{*path}", get(list))
        .route("/e/{*path}", get(template_editor))
        .route("/x/{*path}", get(export_list))
        .route("/api/import", post(api_import))
        .route("/api/template", post(api_template))
        .route("/summary", get(summary))
        .route("/api/edit", post(api_edit))
        .route("/api/image", get(api_image_get).post(api_image_post).layer(axum::extract::DefaultBodyLimit::max(crate::images::MAX_BYTES + 4096)))
        .route("/api/image/part", get(api_image_part_get).post(api_image_part_post).layer(axum::extract::DefaultBodyLimit::max(crate::images::CHUNK + 4096)))
        .route("/api/images/clean", post(api_images_clean))
        .route("/profiles", get(profiles_page).post(profiles_form))
        .route("/api/profiles", get(api_profiles))
        .route("/api/profile", get(api_profile_get).post(api_profile_save))
        .route("/api/profile/rename", post(api_profile_rename))
        .route("/api/profile/delete", post(api_profile_delete))
        .route("/api/assistant/status", get(super::assistant::api_status))
        .route("/api/assistant", post(super::assistant::api_start))
        .route("/api/assistant/job", get(super::assistant::api_job))
        .route("/api/assistant/stop", post(super::assistant::api_stop))
        .route("/api/mkdir", post(api_mkdir))
        .route("/api/mklist", post(api_mklist))
        .route("/api/use", post(api_use))
        .route("/api/copies", get(api_copies))
        .route("/api/printers", get(api_printers))
        // Un PDF dépasse la limite générale des requêtes : limite propre à cette route.
        .route("/api/print", post(api_print).layer(axum::extract::DefaultBodyLimit::max(PRINT_MAX_BYTES)))
        .route("/api/finish", post(api_finish))
        .route("/api/invite", post(api_invite))
        .route("/api/unshare", post(api_unshare))
        .route("/api/revoke", post(api_revoke))
        .route("/api/rename", post(api_rename))
        .route("/api/remove", post(api_remove))
        .route("/api/leave", post(api_leave))
        .route("/api/delete", post(api_delete))
        .route("/api/events", get(events))
        .route("/api/session", get(api_session))
        .route("/api/browse", get(api_browse))
        .route("/api/home", get(api_home))
        .route("/api/list", get(api_list))
        .route("/api/search", get(api_search))
        .route("/api/admin", get(api_admin_view).post(api_admin))
        .route("/login/code", post(super::account::login_code))
        .route("/account", get(super::account::account_page).post(super::account::account_form))
        .route("/account/avatar", post(super::account::avatar_upload))
        .route("/account/avatar/{name}", get(super::account::avatar))
        .route("/api/notifications", get(super::account::api_notifications))
        .route("/api/notifications/read", post(super::account::api_notifications_read))
        .route("/static/bell.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], rusty_server::notify::BELL_JS) }))
        .route("/static/avatar.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], rusty_server::profile::AVATAR_JS) }))
        .route("/admin", get(admin_page).post(admin_form))
        .route("/s", get(search_page))
        .route("/static/app.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], APP_JS) }))
        .route("/static/style.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], format!("{STYLE_CSS}
{}
{}", rusty_server::notify::BELL_CSS, rusty_server::profile::AVATAR_CSS)) }))
        .route("/static/logo.svg", get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], LOGO_SVG) }))
        .route("/static/favicon.png", get(|| async { ([(header::CONTENT_TYPE, "image/png")], FAVICON_PNG) }))
        // Compatibilité (charte 14) : identité du serveur, fonction inconnue, programme trop ancien.
        .route("/api/info", get(move || async move { rusty_server::compat::info_response(&info_route) }))
        .fallback(move |uri: axum::http::Uri| async move { rusty_server::compat::unknown_api(&info_fallback, uri.path()) })
        .with_state(state)
        .layer(axum::middleware::from_fn(move |req, next| rusty_server::compat::guard(info_guard.clone(), req, next)))
        .layer(axum::middleware::map_response(rusty_server::web::security_headers))
        .layer(axum::middleware::from_fn(remember_target))
        .layer(axum::extract::DefaultBodyLimit::max(256 * 1024))
}

// ─── Session ──────────────────────────────────────────────────────────────────

/// Compte et jeton CSRF de la session, ou `None` (non connecté).
pub(super) fn session(st: &AppState, headers: &HeaderMap) -> Option<(String, String)> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    let token = rusty_server::web::cookie_value(cookie, COOKIE)?;
    let s = st.sessions.get(token)?;
    // Compte supprimé depuis l'ouverture de la session : plus d'accès.
    st.accounts.read().ok()?.find(&s.who)?;
    Some((s.who, s.csrf))
}

pub(super) fn to_login() -> Response {
    Redirect::to("/login").into_response()
}

/// Cookie de session. `SameSite=Lax` (et non `Strict`) : le cookie accompagne une simple
/// navigation venue d'ailleurs (lien dans un e-mail, un autre site, le programme), sinon la
/// personne paraît déconnectée en suivant un lien. Sans risque ici : toute modification
/// exige le jeton anti-CSRF de la session, et Lax n'envoie jamais le cookie avec un POST
/// venu d'un autre site.
pub(super) fn session_cookie(token: &str, https: bool) -> String {
    format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax{}", if https { "; Secure" } else { "" })
}

/// Page où revenir après la connexion : chemin local seulement (commence par un seul `/`,
/// sans caractère de contrôle ni retour vers la connexion) ; sinon l'accueil.
pub(super) fn safe_next(next: &str) -> &str {
    let ok = next.starts_with('/')
        && !next.starts_with("//")
        && !next.starts_with("/\\")
        && next.len() <= 2048
        && !next.chars().any(|c| c.is_control() || c == '\\')
        && !next.starts_with("/login")
        && !next.starts_with("/sso");
    if ok {
        next
    } else {
        "/"
    }
}

/// Une page demandée sans session renvoie vers la connexion : on y ajoute la page demandée
/// (`/login?next=…`) pour y revenir une fois connecté.
async fn remember_target(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let target = (req.method() == axum::http::Method::GET).then(|| req.uri().path_and_query().map(|p| p.as_str().to_string())).flatten();
    let mut res = next.run(req).await;
    if let Some(target) = target {
        let to_login = res.status().is_redirection() && res.headers().get(header::LOCATION).is_some_and(|l| l == "/login");
        if to_login && safe_next(&target) != "/" {
            if let Ok(v) = HeaderValue::from_str(&format!("/login?next={}", enc(&target))) {
                res.headers_mut().insert(header::LOCATION, v);
            }
        }
    }
    res
}

/// Connexion réussie par le formulaire : cookie de session posé, redirection (303) vers la
/// page demandée (l'accueil sinon), comme avant pour les programmes déjà installés.
pub(super) fn signed_in(st: &AppState, token: &str, next: &str) -> Response {
    let mut res = Redirect::to(safe_next(next)).into_response();
    if let Ok(v) = HeaderValue::from_str(&session_cookie(token, st.https)) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

/// Ouverture depuis le programme : cookie de session posé, puis la page demandée par une
/// petite page (`meta refresh`) : la navigation suivante part de ce site, le cookie est donc
/// envoyé même si l'ouverture venait d'un autre programme.
fn signed_in_page(st: &AppState, token: &str, next: &str) -> Response {
    let to = safe_next(next);
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0;url={u}\"><title>Rusty Checklist</title></head><body><p><a href=\"{u}\">{go}</a></p></body></html>",
        u = esc(to),
        go = esc(&(st.t)("web.continue")),
    );
    let mut res = Html(body).into_response();
    if let Ok(v) = HeaderValue::from_str(&session_cookie(token, st.https)) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NextQuery {
    next: String,
}

#[derive(Deserialize)]
struct TicketForm {
    csrf: String,
}

/// Le programme connecté demande un ticket pour ouvrir la vue web sans redemander le mot de
/// passe (même compte ; jeton anti-CSRF de sa session exigé).
async fn api_web_ticket(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<TicketForm>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if !rusty_server::auth::constant_eq(&csrf, &f.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ticket = rusty_server::auth::random_token();
    if let Ok(mut t) = st.web_tickets.lock() {
        let now = rusty_server::totp::now();
        t.retain(|_, (_, at)| now.saturating_sub(*at) < TICKET_SECS);
        t.insert(ticket.clone(), (who, now));
    }
    Json(crate::protocol::WebTicket { ticket }).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SsoQuery {
    t: String,
    next: String,
}

/// Ouverture de la vue web depuis le programme : ticket valable une fois, 60 secondes ;
/// sinon la page de connexion habituelle (qui ramènera à la même page).
async fn sso(AxState(st): AxState<Arc<AppState>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, Query(q): Query<SsoQuery>) -> Response {
    let now = rusty_server::totp::now();
    let who = st.web_tickets.lock().ok().and_then(|mut t| t.remove(&q.t)).filter(|(_, at)| now.saturating_sub(*at) < TICKET_SECS).map(|(w, _)| w);
    // Compte supprimé entre-temps : pas de session.
    let who = who.filter(|w| st.accounts.read().is_ok_and(|a| a.find(w).is_some()));
    let Some(who) = who else {
        return Redirect::to(&format!("/login?next={}", enc(safe_next(&q.next)))).into_response();
    };
    crate::activity!(st, "Connexion de {who} depuis {ip} (ouverte depuis le programme)", ip = addr.ip());
    let (token, _) = st.sessions.create(who);
    signed_in_page(&st, &token, &q.next)
}

pub(super) fn forbidden(st: &AppState) -> Response {
    (StatusCode::FORBIDDEN, Html(page(st, &(st.t)("web.forbidden"), "", &format!("<p class=\"msg\">{}</p>", esc(&(st.t)("web.forbidden_text"))), None))).into_response()
}

/// Droits effectifs d'un compte sur un chemin (vide : aucun accès).
fn perms(st: &AppState, who: &str, path: &str) -> Perms {
    st.accounts.read().map(|a| a.perms(who, path)).unwrap_or_default()
}

// ─── Gabarit ──────────────────────────────────────────────────────────────────

/// Page complète. `csrf` : jeton placé dans une balise meta lue par le script.
pub(super) fn page(st: &AppState, title: &str, user: &str, body: &str, csrf: Option<&str>) -> String {
    page_full(st, title, user, body, csrf, false)
}

/// Page complète, avec ou sans l'animation d'ouverture (grand logo qui apparaît puis s'efface ;
/// CSS seulement, désactivée si le système demande moins d'animations).
fn page_full(st: &AppState, title: &str, user: &str, body: &str, csrf: Option<&str>, splash: bool) -> String {
    let t = &st.t;
    let meta = csrf.map(|c| format!("<meta name=\"csrf\" content=\"{}\">", esc(c))).unwrap_or_default();
    let nav = if user.is_empty() {
        String::new()
    } else {
        format!(
            "<nav><a href=\"/\">{home}</a><a href=\"/f/~\">{mine}</a><a href=\"/f\">{folders}</a><a href=\"/summary\">{summary}</a><a href=\"/profiles\">{profiles}</a>{admin}\
             <form method=\"get\" action=\"/s\" class=\"search\" role=\"search\"><input type=\"search\" name=\"q\" maxlength=\"200\" placeholder=\"{search}\" aria-label=\"{search}\"></form>\
             {bell}<a class=\"account-link\" href=\"/account\" title=\"{account}\">{avatar}<span>{user}</span></a><form method=\"post\" action=\"/logout\" class=\"logout\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><button>{out}</button></form></nav><script src=\"/static/bell.js\" defer></script>",
            home = esc(&t("web.home")),
            mine = esc(&t("web.my_lists")),
            folders = esc(&t("web.folders")),
            summary = esc(&t("web.summary")),
            profiles = esc(&t("profiles.title")),
            admin = if super::admin::is_admin(st, user) { format!("<a href=\"/admin\">{}</a>", esc(&t("admin.title"))) } else { String::new() },
            search = esc(&t("web.search_placeholder")),
            csrf = esc(csrf.unwrap_or("")),
            user = esc(user),
            out = esc(&t("web.logout")),
            bell = rusty_server::notify::bell_html((&t("bell.title"), &t("bell.mark_all"), &t("bell.settings"), &t("bell.empty")), "/account#notifications"),
            account = esc(&t("account.title")),
            avatar = if rusty_server::profile::Profiles::avatar(&st.data_dir, user).is_some() { format!("<img class=\"avatar\" src=\"/account/avatar/{}\" alt=\"\">", enc(user)) } else { String::new() },
        )
    };
    format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">{meta}\
         <title>{title} · Rusty Checklist</title><link rel=\"icon\" type=\"image/png\" href=\"/static/favicon.png\"><link rel=\"stylesheet\" href=\"/static/style.css\"></head>\
         <body>{splash}<header><a class=\"brand\" href=\"/\"><img src=\"/static/logo.svg\" alt=\"\" width=\"30\" height=\"30\"><strong>Rusty Checklist</strong></a>{nav}</header><main>{body}</main><script src=\"/static/app.js\"></script></body></html>",
        lang = esc(&t("web.lang")),
        title = esc(title),
        splash = if splash { "<div class=\"splash\" aria-hidden=\"true\"><img src=\"/static/logo.svg\" alt=\"\"><span>Rusty Checklist</span></div>" } else { "" },
    )
}

// ─── Connexion ────────────────────────────────────────────────────────────────

async fn login_page(AxState(st): AxState<Arc<AppState>>, Query(q): Query<NextQuery>) -> Html<String> {
    Html(login_html(&st, None, "", &q.next))
}

/// Formulaire de connexion. Champs nommés et marqués selon les conventions (`id`/`name`
/// « username » et « password », `autocomplete`, étiquettes liées) pour que les
/// gestionnaires de mots de passe les reconnaissent, les remplissent et proposent de les
/// enregistrer ; après un échec, le nom reste rempli.
fn login_html(st: &AppState, error: Option<&str>, username: &str, next: &str) -> String {
    let t = &st.t;
    let mut err = error.map(|e| format!("<p class=\"error\" role=\"alert\">{}</p>", esc(e))).unwrap_or_default();
    // Aucun compte (serveur neuf, ou comptes de l'ancien programme non repris) : personne ne
    // peut se connecter ; on le dit au lieu de refuser sans explication.
    if st.accounts.read().is_ok_and(|a| a.accounts.is_empty()) {
        err.push_str(&format!("<p class=\"error\" role=\"alert\">{}</p>", esc(&t("web.no_accounts"))));
    }
    let body = format!(
        "<form id=\"login\" name=\"login\" method=\"post\" action=\"/login\" autocomplete=\"on\" class=\"card login\"><img class=\"login-logo\" src=\"/static/logo.svg\" alt=\"\"><h1>{title}</h1>{err}\
         <label for=\"username\">{user}</label>\
         <input id=\"username\" name=\"username\" type=\"text\" value=\"{name}\" autocomplete=\"username\" autocapitalize=\"none\" autocorrect=\"off\" spellcheck=\"false\" required maxlength=\"64\" autofocus>\
         <label for=\"password\">{pass}</label>\
         <input id=\"password\" name=\"password\" type=\"password\" autocomplete=\"current-password\" required maxlength=\"256\">\
         <input type=\"hidden\" name=\"next\" value=\"{next}\">\
         <button type=\"submit\" class=\"primary\">{go}</button><p class=\"muted server-id\">{server_id}</p></form>",
        next = esc(safe_next(next)),
        server_id = esc(&format!("{} {}", crate::app::APP_NAME, crate::app::VERSION)),
        name = esc(username),
        title = esc(&t("web.login")),
        user = esc(&t("web.user")),
        pass = esc(&t("web.password")),
        go = esc(&t("web.login_button")),
    );
    page_full(st, &t("web.login"), "", &body, None, true)
}

#[derive(Deserialize)]
struct LoginForm {
    /// `name` : nom du champ des versions 0.3 et 0.4 (page restée ouverte dans un navigateur).
    #[serde(alias = "name")]
    username: String,
    password: String,
    /// Page où revenir une fois connecté (champ caché ; absent des anciennes pages).
    #[serde(default)]
    next: String,
}

async fn login(AxState(st): AxState<Arc<AppState>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, Form(f): Form<LoginForm>) -> Response {
    let ip = addr.ip();
    if st.sessions.locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, Html(login_html(&st, Some(&(st.t)("web.locked")), &f.username, &f.next))).into_response();
    }
    let who = st.accounts.read().ok().and_then(|a| a.login(&f.username, &f.password));
    let Some(who) = who else {
        st.sessions.failed(ip);
        crate::activity!(st, "Connexion refusée depuis {ip}");
        return (StatusCode::UNAUTHORIZED, Html(login_html(&st, Some(&(st.t)("web.login_failed")), &f.username, &f.next))).into_response();
    };
    // Double authentification active : la session attend le code (second pas).
    if let Some(res) = super::account::second_step(&st, &who, &f.next) {
        return res;
    }
    st.sessions.succeeded(ip);
    crate::activity!(st, "Connexion de {who} depuis {ip}");
    let (token, _) = st.sessions.create(who);
    signed_in(&st, &token, &f.next)
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf: String,
}

async fn logout(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<CsrfForm>) -> Response {
    if let Some((who, csrf)) = session(&st, &headers) {
        if rusty_server::auth::constant_eq(&csrf, &f.csrf) {
            if let Some(token) = headers.get(header::COOKIE).and_then(|c| c.to_str().ok()).and_then(|c| rusty_server::web::cookie_value(c, COOKIE)) {
                st.sessions.remove(token);
                crate::activity!(st, "Déconnexion de {who}");
            }
        }
    }
    let mut res = to_login();
    res.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_static("rcl_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"));
    res
}

// ─── Espaces et droits ────────────────────────────────────────────────────────

/// Un chemin d'adresse désigne l'arborescence partagée, ou l'espace personnel du compte
/// connecté s'il commence par `~/` (copies des modèles utilisés).
struct Target {
    store: Arc<Store>,
    /// Chemin dans ce magasin.
    rel: String,
    mine: bool,
}

impl Target {
    /// Clé des événements en direct : l'espace personnel de chacun est séparé.
    fn key(&self, who: &str) -> String {
        if self.mine {
            format!("~{}/{}", who.to_lowercase(), self.rel)
        } else {
            self.rel.clone()
        }
    }

    /// Chemin d'adresse (`~/…` pour l'espace personnel).
    fn url_path(&self) -> String {
        if self.mine {
            format!("~/{}", self.rel)
        } else {
            self.rel.clone()
        }
    }
}

fn target(st: &AppState, who: &str, path: &str) -> Option<Target> {
    let path = path.trim_matches('/');
    let (mine, rel) = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => (true, rest.trim_start_matches('/')),
        _ => (false, path),
    };
    super::store::segments(rel)?;
    let store = if mine { personal_store(st, who)? } else { st.store.clone() };
    // Liste de l'espace personnel renommée depuis (nom lisible après l'identifiant) : elle est
    // retrouvée par son identifiant caché, l'adresse d'un onglet ouvert reste bonne.
    let rel = if mine { by_id(&store, rel) } else { rel.to_string() };
    Some(Target { store, rel, mine })
}

/// `rel` s'il existe ; sinon le fichier du même dossier qui a le même identifiant caché.
fn by_id(store: &Store, rel: &str) -> String {
    if store.resolve(rel).is_some_and(|p| p.is_file()) {
        return rel.to_string();
    }
    let Some(id) = super::copies::file_id(rel) else { return rel.to_string() };
    let dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let found = store.resolve(dir).and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).find(|n| super::copies::file_id(n) == Some(id));
    match found {
        Some(name) if dir.is_empty() => name,
        Some(name) => format!("{dir}/{name}"),
        None => rel.to_string(),
    }
}


/// Magasin de l'espace personnel d'un compte (créé à la première utilisation).
/// Dossier de l'espace personnel d'un compte.
/// Emplacement (fictif) d'une liste à la racine de l'espace personnel : là où les
/// checklists de travail sont créées ; ses images vont dans son dossier `.images`.
fn personal_list_place(st: &AppState, who: &str) -> std::path::PathBuf {
    personal_dir(st, who).join("liste.md")
}

fn personal_dir(st: &AppState, who: &str) -> std::path::PathBuf {
    st.personal_root.join(format!("u_{}", who.to_lowercase()))
}

/// Index des copies personnelles d'un compte (modèle d'origine, nom affiché).
fn copies_of(st: &AppState, who: &str) -> super::copies::Copies {
    super::copies::Copies::load(&personal_dir(st, who))
}

/// Nom affiché d'une liste de l'espace personnel (copie : le nom qu'on lui a donné).
fn mine_name(copies: &super::copies::Copies, rel: &str) -> String {
    copies.display_name(rel)
}

/// Précision d'une checklist de travail : le modèle dont elle vient (vide sinon). Elle la
/// distingue du modèle dans les listes, même si on lui a laissé un nom proche.
fn mine_sub(st: &AppState, copies: &super::copies::Copies, rel: &str) -> String {
    copies.info(rel).map(|c| c.source.as_str()).filter(|s| !s.is_empty()).map(|s| (st.t)("web.from_template").replace("{name}", &stem_of(s))).unwrap_or_default()
}

/// Nom par défaut d'une nouvelle checklist de travail : le nom du modèle et la date du jour,
/// pour ne jamais la confondre avec le modèle (l'utilisateur est invité à la renommer).
pub fn working_name(template: &str, date: &str) -> String {
    format!("{template} ({date})")
}

fn personal_store(st: &AppState, who: &str) -> Option<Arc<Store>> {
    let mut cache = st.personal.lock().ok()?;
    let key = who.to_lowercase();
    if let Some(s) = cache.get(&key) {
        return Some(s.clone());
    }
    // Préfixe « u_ » : un nom de compte (« .. » compris) reste un seul segment sûr.
    let dir = st.personal_root.join(format!("u_{key}"));
    std::fs::create_dir_all(&dir).ok()?;
    let s = Arc::new(Store::new(dir));
    cache.insert(key, s.clone());
    Some(s)
}

/// Ce qu'un compte peut faire sur une liste ou un dossier.
///
/// Un **modèle n'est jamais modifié** depuis le web : le remplir crée la copie personnelle,
/// le partager crée une nouvelle liste partagée à côté.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Access {
    view: bool,
    /// Changer les cases et les notes (liste partagée, ou sa propre copie).
    fill: bool,
    /// En faire une copie personnelle (automatique au premier changement d'un modèle).
    copy: bool,
    /// Créer une nouvelle liste partagée à partir de ce modèle (droit « Créer » sur son dossier).
    share_new: bool,
    /// Refaire un modèle d'une liste partagée.
    unshare: bool,
    /// Sa propre copie : la partager dans un dossier (déplacée).
    publish: bool,
    /// Créer des dossiers et des listes ici.
    create: bool,
    /// Liste partagée (sinon modèle).
    shared: bool,
    /// Régler avec qui la liste est partagée (personne qui l'a partagée, administrateur,
    /// « Modifier les modèles » sur le dossier).
    edit_audience: bool,
    /// Modifier le contenu du modèle lui-même (éditeur web, droit « Modifier les modèles »).
    edit_template: bool,
}

fn access(st: &AppState, who: &str, t: &Target) -> Access {
    if t.mine {
        // Son propre espace : tout ; partager déplace la liste dans un dossier commun.
        let is_list = t.rel.to_ascii_lowercase().ends_with(".md");
        return Access { view: true, fill: true, create: true, publish: is_list, ..Default::default() };
    }
    let r = perms(st, who, &t.rel);
    let (shared, audience) = st.shares.read().map(|s| (s.is_shared(&t.rel), s.audience(&t.rel))).unwrap_or_default();
    // Liste partagée avec des personnes choisies : seules elles (et qui l'a partagée, et les
    // administrateurs) la voient et la remplissent, quel que soit leur droit sur le dossier.
    if shared && audience.restricted() {
        let groups = st.accounts.read().map(|a| a.group_names_of(who)).unwrap_or_default();
        let admin = st.accounts.read().is_ok_and(|a| a.find(who).is_some_and(|x| x.admin));
        let owner = audience.owner.eq_ignore_ascii_case(who);
        if !(audience.includes(who, &groups) || owner || admin) {
            return Access::default();
        }
        let manager = r.allows(Right::EditTemplates);
        return Access { view: true, fill: true, unshare: manager, edit_audience: owner || manager, shared: true, ..Default::default() };
    }
    if r.is_empty() {
        return Access::default();
    }
    // Le dossier de la liste : c'est là que la nouvelle liste partagée serait créée.
    let parent = t.rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    Access {
        view: true,
        fill: shared && r.allows(Right::Collaborate),
        copy: !shared && r.allows(Right::Use),
        share_new: !shared && perms(st, who, parent).allows(Right::Create),
        unshare: shared && r.allows(Right::EditTemplates),
        publish: false,
        create: r.allows(Right::Create),
        shared,
        edit_audience: shared && (r.allows(Right::EditTemplates) || audience.owner.eq_ignore_ascii_case(who)),
        edit_template: !shared && r.allows(Right::EditTemplates),
    }
}

/// La liste (de l'arborescence partagée) est-elle visible pour ce compte ?
/// La liste (de l'arborescence partagée) existe-t-elle encore, et ce compte y a-t-il accès ?
/// Une liste supprimée ou retirée n'apparaît plus nulle part (cartes, accueil, client).
fn visible(st: &AppState, who: &str, rel: &str) -> bool {
    st.store.resolve(rel).is_some_and(|p| p.is_file()) && access(st, who, &Target { store: st.store.clone(), rel: rel.to_string(), mine: false }).view
}

/// Champs répétés d'un formulaire (cases à cocher « account » et « group »).
fn form_values(form: &[(String, String)], key: &str) -> Vec<String> {
    form.iter().filter(|(k, _)| k == key).map(|(_, v)| v.clone()).collect()
}

fn form_value<'a>(form: &'a [(String, String)], key: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Partage demandé dans un formulaire : seuls les comptes et groupes existants sont gardés.
fn audience_from(st: &AppState, who: &str, form: &[(String, String)]) -> super::shares::Audience {
    let Ok(acc) = st.accounts.read() else { return Default::default() };
    let accounts = form_values(form, "account").into_iter().filter_map(|n| acc.find(&n).map(|a| a.name.clone())).filter(|n| !n.eq_ignore_ascii_case(who)).collect();
    let groups = form_values(form, "group").into_iter().filter_map(|n| acc.groups.iter().find(|g| g.name.eq_ignore_ascii_case(&n)).map(|g| g.name.clone())).collect();
    super::shares::Audience { owner: who.to_string(), accounts, groups, ..Default::default() }
}

/// Cases « partager avec » : comptes (sauf soi-même) et groupes ; rien de coché = tous ceux
/// qui ont accès au dossier.
fn audience_picker(st: &AppState, who: &str, current: &super::shares::Audience) -> String {
    let t = &st.t;
    let Ok(acc) = st.accounts.read() else { return String::new() };
    // Une rangée par groupe puis par personne : initiale, nom, « groupe » ; recherche au-dessus
    // (filtrée par app.js) ; les rangées cochées ressortent (CSS).
    let row = |field: &str, n: &str, chosen: &[String], kind: &str| -> String {
        let on = if chosen.iter().any(|c| c.eq_ignore_ascii_case(n)) { " checked" } else { "" };
        let initial: String = n.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        format!(
            "<li data-name=\"{lower}\"><label><input type=\"checkbox\" name=\"{field}\" value=\"{v}\"{on}><span class=\"avatar {cls}\">{i}</span><span class=\"pname\">{v}</span><span class=\"ptype\">{kind}</span></label></li>",
            lower = esc(&n.to_lowercase()),
            v = esc(n),
            i = esc(&initial),
            cls = if field == "group" { "group" } else { "user" },
            kind = esc(kind),
        )
    };
    let mut rows = String::new();
    for g in &acc.groups {
        rows.push_str(&row("group", &g.name, &current.groups, &t("web.group_word")));
    }
    for a in acc.accounts.iter().filter(|a| !a.name.eq_ignore_ascii_case(who)) {
        rows.push_str(&row("account", &a.name, &current.accounts, ""));
    }
    if rows.is_empty() {
        return format!("<p class=\"muted\">{}</p>", esc(&t("web.nobody_to_invite")));
    }
    format!(
        "<div class=\"picker\"><input type=\"search\" class=\"picker-filter\" placeholder=\"{ph}\" aria-label=\"{ph}\"><ul class=\"picker-list\">{rows}</ul></div>",
        ph = esc(&t("web.search_people")),
    )
}

/// « Partagée avec : … » d'une liste partagée.
fn audience_text(st: &AppState, a: &super::shares::Audience) -> String {
    let t = &st.t;
    if !a.restricted() {
        return t("web.shared_everyone");
    }
    let mut names: Vec<String> = a.groups.iter().map(|g| t("web.group_named").replace("{group}", g)).collect();
    names.extend(a.accounts.iter().cloned());
    t("web.shared_with_list").replace("{names}", &names.join(", "))
}

/// Dossiers réels où le compte peut créer une liste (pour « Partager ma liste »).
fn creatable_folders(st: &AppState, who: &str) -> Vec<String> {
    st.store.all_dirs().into_iter().filter(|d| perms(st, who, d).allows(Right::Create)).collect()
}

// ─── Accueil, dossiers, résumé ────────────────────────────────────────────────

/// Icônes des cartes (SVG en ligne : aucun script, aucune ressource externe).
const ICON_FOLDER: &str = "<svg class=\"ico folder\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"M3 6.5A1.5 1.5 0 0 1 4.5 5H9l2 2h8.5A1.5 1.5 0 0 1 21 8.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z\"/></svg>";
const ICON_LIST: &str = "<svg class=\"ico list\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"4\" y=\"3\" width=\"16\" height=\"18\" rx=\"2\"/><path d=\"M7.5 8.5l1.5 1.5 3-3M14 9h3M7.5 14.5l1.5 1.5 3-3M14 15h3\"/></svg>";
const ICON_SHARED: &str = "<svg class=\"ico list shared\" viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"4\" y=\"3\" width=\"16\" height=\"18\" rx=\"2\"/><circle cx=\"9\" cy=\"10\" r=\"2\"/><circle cx=\"15\" cy=\"10\" r=\"2\"/><path d=\"M6 17c.6-2 1.8-3 3-3s2.4 1 3 3M12 17c.6-2 1.8-3 3-3s2.4 1 3 3\"/></svg>";

fn progress_html(p: Option<(usize, usize, usize)>, t: &dyn Fn(&str) -> String) -> String {
    let Some((done, total, bad)) = p else { return String::new() };
    let pct = if total == 0 { 0 } else { done * 100 / total };
    let bad_html = if bad > 0 { format!(" <span class=\"bad\">{}</span>", esc(&t("web.issues").replace("{n}", &bad.to_string()))) } else { String::new() };
    format!("<div class=\"bar\"><span style=\"width:{pct}%\"></span></div><small>{done}/{total} · {pct} %{bad_html}</small>")
}

/// Ce qu'un compte voit d'une checklist : **à commencer** (modèle pas encore rempli),
/// **en cours** (sa liste) ou **partagée** (remplie à plusieurs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CardState {
    Start,
    Progress,
    Shared,
}

impl CardState {
    fn key(self) -> &'static str {
        match self {
            CardState::Start => "start",
            CardState::Progress => "progress",
            CardState::Shared => "shared",
        }
    }
}

/// Carte d'une checklist, telle que le compte la voit.
struct Card {
    /// Adresse ouverte au clic (sa liste si elle existe, sinon le modèle).
    url: String,
    name: String,
    sub: String,
    progress: Option<(usize, usize, usize)>,
    state: CardState,
    modified: u64,
}

/// Nom affiché d'une liste partagée (rangée sous un identifiant caché).
fn shared_name(shares: &super::shares::Shares, path: &str) -> String {
    let a = shares.audience(path);
    if a.name.is_empty() { stem_of(path) } else { a.name }
}

fn stem_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).trim_end_matches(".md").to_string()
}

fn modified_of(p: Option<std::path::PathBuf>) -> u64 {
    p.and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// La liste du compte pour un modèle : sa copie, ou la liste partagée qu'elle est devenue.
fn my_list_of(st: &AppState, who: &str, copies: &super::copies::Copies, source: &str) -> Option<String> {
    if let Some(file) = copies.of_source(&personal_dir(st, who), source) {
        return Some(format!("~/{file}"));
    }
    copies.shared_of(source).filter(|p| st.shares.read().is_ok_and(|s| s.is_shared(p)) && visible(st, who, p))
}

/// Carte d'une liste de l'arborescence partagée, pour ce compte (`None` : invisible) : une
/// liste partagée reste la liste partagée, un modèle reste **le modèle** (jamais une de mes
/// listes à sa place : on ouvre le modèle, l'écrire crée une copie ; ses listes en cours se
/// trouvent dans « Mes listes » et sur la page du modèle). Même règle pour la page web, la
/// navigation du programme et la recherche.
fn tree_card(st: &AppState, who: &str, shares: &super::shares::Shares, rel: &str, progress: Option<(usize, usize, usize)>) -> Option<Card> {
    if !visible(st, who, rel) {
        return None;
    }
    if shares.is_shared(rel) {
        let a = shares.audience(rel);
        let sub = if a.restricted() { audience_text(st, &a) } else { String::new() };
        return Some(Card { url: rel.to_string(), name: shared_name(shares, rel), sub, progress, state: CardState::Shared, modified: modified_of(st.store.resolve(rel)) });
    }
    Some(Card { url: rel.to_string(), name: stem_of(rel), sub: String::new(), progress, state: CardState::Start, modified: modified_of(st.store.resolve(rel)) })
}

/// Mes listes **en cours** créées depuis le modèle `source` (fichiers de l'espace personnel).
fn open_lists_of(st: &AppState, who: &str, copies: &super::copies::Copies, source: &str) -> Vec<String> {
    copies.all_of_source(&personal_dir(st, who), source).into_iter().filter(|f| !copies.is_finished(f)).collect()
}

/// Mes listes, classées : en cours (les miennes), on m'a invité, j'ai invité.
struct MyLists {
    progress: Vec<Card>,
    /// Mes listes marquées terminées (rangées à part).
    finished: Vec<Card>,
    invited: Vec<Card>,
    by_me: Vec<Card>,
}

/// Classe « mes checklists » : une liste partagée par moi va dans « j'ai invité » (avec
/// qui), une liste partagée par quelqu'un d'autre dans « on m'a invité » (par qui).
fn my_lists(st: &AppState, who: &str) -> MyLists {
    let shares = st.shares.read().map(|s| s.clone()).unwrap_or_default();
    let mut out = MyLists { progress: Vec::new(), finished: Vec::new(), invited: Vec::new(), by_me: Vec::new() };
    let copies = copies_of(st, who);
    for mut c in my_checklists(st, who) {
        if c.state != CardState::Shared {
            if c.url.strip_prefix("~/").is_some_and(|f| copies.is_finished(f)) {
                out.finished.push(c);
            } else {
                out.progress.push(c);
            }
            continue;
        }
        let a = shares.audience(&c.url);
        if a.owner.eq_ignore_ascii_case(who) {
            c.sub = audience_text(st, &a);
            out.by_me.push(c);
        } else {
            c.sub = if a.owner.is_empty() { (st.t)("web.shared_everyone") } else { (st.t)("web.invited_by").replace("{name}", &a.owner) };
            out.invited.push(c);
        }
    }
    out
}

/// « Mes checklists » : mes listes en cours et les listes partagées avec moi, les plus
/// récemment modifiées d'abord.
fn my_checklists(st: &AppState, who: &str) -> Vec<Card> {
    let copies = copies_of(st, who);
    let shares = st.shares.read().map(|s| s.clone()).unwrap_or_default();
    let mut cards = Vec::new();
    if let Some(store) = personal_store(st, who) {
        for e in store.all_lists(&|_| true) {
            let modified = e.modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            cards.push(Card { url: format!("~/{}", e.path), name: mine_name(&copies, &e.path), sub: mine_sub(&st, &copies, &e.path), progress: e.progress, state: CardState::Progress, modified });
        }
    }
    let groups = st.accounts.read().map(|a| a.group_names_of(who)).unwrap_or_default();
    let mut shared: Vec<String> = shares.shared_with(who, &groups);
    // Listes partagées avec tout un dossier, ouvertes récemment.
    let recent: Vec<String> = st.recent.lock().ok().and_then(|r| r.get(who).cloned()).unwrap_or_default();
    shared.extend(recent.into_iter().filter(|p| !p.starts_with('~') && shares.is_shared(p)));
    shared.sort();
    shared.dedup();
    for p in shared {
        let progress = st.store.read(&p).map(|(d, _)| super::store::progress_of(&d));
        if let Some(c) = tree_card(st, who, &shares, &p, progress) {
            cards.push(c);
        }
    }
    cards.sort_by(|a, b| b.modified.cmp(&a.modified));
    cards
}

/// Ce que le compte peut faire d'une liste (menu du clic droit, page de la liste, client).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ListRights {
    rename: bool,
    /// Se retirer du partage : nommé dans un partage restreint, sans en être propriétaire.
    leave: bool,
    /// Accès donné par un groupe du partage : on ne peut pas s'en retirer seul.
    leave_via_group: bool,
    remove: bool,
}

fn list_rights(st: &AppState, who: &str, url: &str) -> ListRights {
    let Some(tg) = target(st, who, url) else { return ListRights::default() };
    let a = access(st, who, &tg);
    if !a.view {
        return ListRights::default();
    }
    let audience = if a.shared { st.shares.read().map(|s| s.audience(&tg.rel)).unwrap_or_default() } else { Default::default() };
    let owner = !audience.owner.is_empty() && audience.owner.eq_ignore_ascii_case(who);
    let named = audience.accounts.iter().any(|x| x.eq_ignore_ascii_case(who));
    let groups = st.accounts.read().map(|x| x.group_names_of(who)).unwrap_or_default();
    let manage = !tg.mine && perms(st, who, &tg.rel).allows(Right::Manage);
    let restricted = a.shared && audience.restricted() && !owner;
    ListRights {
        rename: tg.mine || (a.shared && a.edit_audience),
        leave: restricted && named,
        leave_via_group: restricted && !named && audience.includes(who, &groups),
        remove: tg.mine || (a.shared && (owner || manage)) || (!a.shared && manage),
    }
}

/// Menu du clic droit d'une carte : seulement les actions permises au compte. Les actions
/// sensibles ouvrent la page de la liste sur leur confirmation (`#rename`, `#leave`, `#remove`).
fn card_menu(st: &AppState, who: &str, c: &Card) -> String {
    let t = &st.t;
    let r = list_rights(st, who, &c.url);
    let href = path_url(&c.url);
    let mut items = format!(
        "<a role=\"menuitem\" href=\"/l/{href}\">{open}</a><a role=\"menuitem\" href=\"/l/{href}\" target=\"_blank\" rel=\"noopener\">{tab}</a>\
         <a role=\"menuitem\" href=\"/x/{href}?format=md\">{md}</a><a role=\"menuitem\" href=\"/x/{href}?format=html\" target=\"_blank\" rel=\"noopener\">{html}</a>",
        open = esc(&t("web.menu_open")),
        tab = esc(&t("web.menu_new_tab")),
        md = esc(&t("export.markdown")),
        html = esc(&t("export.html")),
    );
    if r.rename {
        items.push_str(&format!("<a role=\"menuitem\" href=\"/l/{href}#rename\">{}</a>", esc(&t("web.rename"))));
    }
    if r.leave {
        items.push_str(&format!("<a role=\"menuitem\" class=\"danger\" href=\"/l/{href}#leave\">{}</a>", esc(&t("web.leave"))));
    } else if r.leave_via_group {
        items.push_str(&format!("<span role=\"menuitem\" aria-disabled=\"true\" class=\"disabled\" title=\"{tip}\">{}</span>", esc(&t("web.leave")), tip = esc(&t("web.leave_via_group"))));
    }
    if r.remove {
        items.push_str(&format!("<a role=\"menuitem\" class=\"danger\" href=\"/l/{href}#remove\">{}</a>", esc(&t("web.remove"))));
    }
    format!("<div class=\"ctx-menu\" role=\"menu\" hidden>{items}</div>")
}

fn card_html(st: &AppState, who: &str, c: &Card) -> String {
    let t = &st.t;
    let (icon, class, key) = match c.state {
        CardState::Start => (ICON_LIST, "template", "web.badge_template"),
        CardState::Progress => (ICON_LIST, "mine", "web.badge_mine"),
        CardState::Shared => (ICON_SHARED, "shared", "web.badge_shared"),
    };
    let prog = if c.state == CardState::Start { format!("<small class=\"muted\">{}</small>", esc(&t("web.start_hint"))) } else { progress_html(c.progress, &**t) };
    format!(
        "<a class=\"card entry\" href=\"/l/{href}\">{icon}<div class=\"body\"><div class=\"title\"><strong>{name}</strong><span class=\"badge {class}\">{badge}</span></div>{sub}{prog}</div></a>{menu}",
        href = path_url(&c.url),
        name = esc(&c.name),
        badge = esc(&t(key)),
        sub = if c.sub.is_empty() { String::new() } else { format!("<small class=\"muted\">{}</small>", esc(&c.sub)) },
        menu = card_menu(st, who, c),
    )
}

/// Badge d'une liste : modèle, liste partagée ou copie personnelle.
fn badge(t: &dyn Fn(&str) -> String, mine: bool, shared: bool) -> String {
    let (class, key) = if mine {
        ("mine", "web.badge_mine")
    } else if shared {
        ("shared", "web.badge_shared")
    } else {
        ("template", "web.badge_template")
    };
    format!("<span class=\"badge {class}\">{}</span>", esc(&t(key)))
}


async fn home(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let t = &st.t;
    let first_visit = !headers.get(header::COOKIE).and_then(|c| c.to_str().ok()).is_some_and(|c| rusty_server::web::cookie_value(c, SPLASH_COOKIE).is_some());
    // Explorateur (même logique que le client) : mes listes, puis celles où l'on m'a invité ;
    // les dossiers du serveur sont dans la colonne de gauche.
    let mine = my_lists(&st, &who);
    let rows = |cards: &[Card]| -> String { cards.iter().map(|c| explorer::card_row(&st, &who, c, &csrf)).collect() };
    let table = if mine.progress.is_empty() { format!("<p class=\"msg\">{}</p>", esc(&t("web.no_mine"))) } else { explorer::table(&st, &rows(&mine.progress)) };
    // Mes partages : où l'on m'a invité (par qui), puis ce que j'ai partagé (avec qui).
    let mut extra = String::new();
    if !mine.finished.is_empty() {
        extra.push_str(&format!("<h2>{}</h2>{}", esc(&t("web.finished_lists")), explorer::table(&st, &rows(&mine.finished))));
    }
    if !mine.invited.is_empty() || !mine.by_me.is_empty() {
        extra.push_str(&format!("<h2>{}</h2>", esc(&t("web.my_shares"))));
        if !mine.invited.is_empty() {
            extra.push_str(&format!("<h3>{}</h3>{}", esc(&t("web.invited_me")), explorer::table(&st, &rows(&mine.invited))));
        }
        if !mine.by_me.is_empty() {
            extra.push_str(&format!("<h3>{}</h3>{}", esc(&t("web.invited_by_me")), explorer::table(&st, &rows(&mine.by_me))));
        }
    }
    let info = t("web.count").replace("{n}", &mine.progress.len().to_string());
    let body = explorer::layout(&st, &who, &explorer::Place::Home, &explorer::Content { crumbs: "", title: &t("web.my_checklists"), info: &info, table: &table, extra: &extra });
    let mut res = Html(page_full(&st, &t("web.home"), &who, &body, Some(&csrf), first_visit)).into_response();
    if first_visit {
        let secure = if st.https { "; Secure" } else { "" };
        if let Ok(v) = HeaderValue::from_str(&format!("{SPLASH_COOKIE}=1; Path=/; HttpOnly; SameSite=Strict{secure}")) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    res
}

/// Chemin relatif → adresse (chaque segment encodé ; `~` gardé tel quel).
fn path_url(p: &str) -> String {
    p.split('/').map(|s| if s == "~" { "~".to_string() } else { enc(s) }).collect::<Vec<_>>().join("/")
}

/// Accès direct : dossiers de premier niveau du compte (`[""]` : toute l'arborescence).
fn visible_roots(st: &AppState, who: &str) -> Vec<String> {
    // Dossiers virtuels de montage compris (`is_dir`) : ils existent pour la navigation.
    st.accounts.read().map(|a| a.visible_roots(who, |f| st.store.is_dir(f))).unwrap_or_default()
}

/// Dossier de premier niveau qui contient `path` pour ce compte : le fil d'Ariane commence
/// là (les dossiers parents ne sont jamais montrés). Vide : depuis la racine.
fn base_of(st: &AppState, who: &str, path: &str) -> String {
    let roots = visible_roots(st, who);
    if roots.iter().any(|r| r.is_empty()) {
        return String::new();
    }
    let p = super::accounts::norm_folder(path);
    roots.into_iter().find(|r| p == *r || p.starts_with(&format!("{r}/"))).unwrap_or_default()
}

/// Noms affichés des dossiers de premier niveau : le dernier segment, avec le chemin du parent
/// entre parenthèses quand deux dossiers portent le même nom.
fn root_names(roots: &[String]) -> Vec<(String, String)> {
    let last = |r: &str| r.rsplit('/').next().unwrap_or(r).to_string();
    roots
        .iter()
        .map(|r| {
            let name = last(r);
            let twin = roots.iter().filter(|o| last(o).eq_ignore_ascii_case(&name)).count() > 1;
            let shown = match (twin, r.rsplit_once('/')) {
                (true, Some((parent, _))) => format!("{name} ({parent})"),
                _ => name,
            };
            (r.clone(), shown)
        })
        .collect()
}

/// Fil d'Ariane d'un dossier : chaque niveau est un lien.
/// Accès direct : les dossiers au-dessus du premier niveau du compte ne sont pas montrés.
fn breadcrumb(st: &AppState, who: &str, path: &str, mine: bool) -> String {
    let t = &st.t;
    let (root_url, root_name) = if mine { ("/f/~".to_string(), t("web.my_lists")) } else { ("/f".to_string(), t("web.folders")) };
    let mut html = format!("<nav class=\"crumbs\"><a href=\"{root_url}\">{}</a>", esc(&root_name));
    let base = if mine { String::new() } else { base_of(st, who, path) };
    // Segments du parent du premier niveau : cachés.
    let hidden = base.split('/').filter(|s| !s.is_empty()).count().saturating_sub(1);
    let mut acc = String::new();
    for (i, seg) in path.split('/').filter(|s| !s.is_empty()).enumerate() {
        acc = if acc.is_empty() { seg.to_string() } else { format!("{acc}/{seg}") };
        if i < hidden {
            continue;
        }
        let url = if mine { format!("~/{acc}") } else { acc.clone() };
        html.push_str(&format!(" / <a href=\"/f/{}\">{}</a>", path_url(&url), esc(seg)));
    }
    html.push_str("</nav>");
    html
}

async fn folder_root(st: AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    folder(st, headers, UrlPath(String::new())).await
}

async fn folder(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, UrlPath(path): UrlPath<String>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, &path) else { return forbidden(&st) };
    if !tg.store.is_dir(&tg.rel) {
        return forbidden(&st);
    }
    let a = access(&st, &who, &tg);
    // Accès direct : un dossier sans droit (même parent d'un dossier autorisé) est refusé.
    if !tg.mine && !tg.rel.is_empty() && !a.view {
        return forbidden(&st);
    }
    let t = &st.t;
    let roots = visible_roots(&st, &who);
    let direct = !tg.mine && tg.rel.is_empty() && !roots.iter().any(|r| r.is_empty());
    let mut rows = String::new();
    let mut extra = String::new();
    if tg.mine && tg.rel.is_empty() {
        // « Mes listes » : les miennes, en cours ou que j'ai partagées (elles restent les miennes),
        // puis celles où l'on m'a invité.
        let lists = my_lists(&st, &who);
        rows = lists.progress.iter().chain(&lists.by_me).map(|c| explorer::card_row(&st, &who, c, &csrf)).collect();
        if !lists.finished.is_empty() {
            let finished: String = lists.finished.iter().map(|c| explorer::card_row(&st, &who, c, &csrf)).collect();
            extra.push_str(&format!("<h2>{}</h2>{}", esc(&t("web.finished_lists")), explorer::table(&st, &finished)));
        }
        if !lists.invited.is_empty() {
            let invited: String = lists.invited.iter().map(|c| explorer::card_row(&st, &who, c, &csrf)).collect();
            extra.push_str(&format!("<h2>{}</h2>{}", esc(&t("web.invited_me")), explorer::table(&st, &invited)));
        }
    } else if tg.mine {
        let copies = copies_of(&st, &who);
        for e in tg.store.list_dir(&tg.rel).unwrap_or_default() {
            if e.is_dir {
                rows.push_str(&explorer::folder_row(&st, &format!("~/{}", e.path), &e.name));
            } else {
                let c = Card { url: format!("~/{}", e.path), name: mine_name(&copies, &e.path), sub: mine_sub(&st, &copies, &e.path), progress: e.progress, state: CardState::Progress, modified: modified_of(tg.store.resolve(&e.path)) };
                rows.push_str(&explorer::card_row(&st, &who, &c, &csrf));
            }
        }
    } else if direct {
        // Racine sans droit : seulement les dossiers où le compte a un droit, en premier niveau.
        rows = root_names(&roots).iter().map(|(path, name)| explorer::folder_row(&st, path, name)).collect();
    } else {
        // Dossiers montrés s'ils contiennent un élément accessible ; listes, si elles sont lisibles.
        let shares = st.shares.read().map(|s| s.clone()).unwrap_or_default();
        let (mut dirs, mut lists) = (String::new(), String::new());
        for e in st.store.list_dir(&tg.rel).unwrap_or_default() {
            if e.is_dir {
                if !perms(&st, &who, &e.path).is_empty() {
                    dirs.push_str(&explorer::folder_row(&st, &e.path, &e.name));
                }
            } else if let Some(c) = tree_card(&st, &who, &shares, &e.path, e.progress) {
                lists.push_str(&explorer::card_row(&st, &who, &c, &csrf));
            }
        }
        rows = dirs + &lists;
    }
    let count = rows.matches("<tr class=\"xentry").count();
    let mut info = t("web.count").replace("{n}", &count.to_string());
    if a.create && !tg.mine {
        info = format!("{info} · {}", t("web.right_create"));
    }
    let crumbs = if tg.mine { breadcrumb(&st, &who, &tg.rel, true) } else { explorer::crumbs(&st, &who, &tg.rel) };
    let place = if tg.mine { explorer::Place::Mine } else { explorer::Place::Folder(tg.rel.clone()) };
    let title_text = if tg.rel.is_empty() { t(if tg.mine { "web.my_lists" } else { "web.folders" }) } else { tg.rel.rsplit('/').next().unwrap_or(&tg.rel).to_string() };
    let table = if rows.is_empty() && tg.mine { format!("<p class=\"msg\">{}</p>", esc(&t("web.no_mine"))) } else { explorer::table(&st, &rows) };
    let mut body = String::new();
    if !tg.mine && !tg.rel.is_empty() && !tg.store.is_mount_point(&tg.rel) && perms(&st, &who, &tg.rel).allows(Right::Manage) {
        body.push_str(&format!("<div class=\"actions\">{}</div>", danger_form(&st, "/api/remove", &csrf, &tg.rel, &t("web.remove_folder"))));
    }
    // Importer un fichier .md : modèle dans un dossier (« Créer »), ou liste dans « Mes listes ».
    if (tg.mine || a.create) && tg.store.resolve(&tg.rel).is_some_and(|d| d.is_dir()) {
        body.push_str(&import_form(&st, &csrf, &tg.url_path(), tg.mine));
    }
    // Création seulement dans un vrai dossier (pas un dossier virtuel de montage).
    if a.create && tg.store.resolve(&tg.rel).is_some_and(|d| d.is_dir()) {
        body.push_str(&format!(
            "<div class=\"actions\"><form method=\"post\" action=\"/api/mkdir\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{c}\"><input type=\"hidden\" name=\"parent\" value=\"{p}\">\
             <input name=\"name\" required maxlength=\"120\" placeholder=\"{dir_ph}\"><button>{dir}</button></form>\
             <form method=\"post\" action=\"/api/mklist\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{c}\"><input type=\"hidden\" name=\"parent\" value=\"{p}\">\
             <input name=\"name\" required maxlength=\"120\" placeholder=\"{list_ph}\"><button class=\"primary\">{list}</button></form></div>",
            c = esc(&csrf),
            p = esc(&tg.url_path()),
            dir_ph = esc(&t("web.folder_name")),
            dir = esc(&t("web.new_folder")),
            list_ph = esc(&t(if tg.mine { "web.list_name" } else { "web.template_name" })),
            list = esc(&t(if tg.mine { "web.new_list" } else { "web.new_template" })),
        ));
    }
    // Formulaires (supprimer le dossier, importer, créer) sous le tableau.
    let forms = std::mem::take(&mut body);
    let below = format!("{extra}{forms}");
    let body = explorer::layout(&st, &who, &place, &explorer::Content { crumbs: &crumbs, title: &title_text, info: &info, table: &table, extra: &below });
    Html(page(&st, &title_text, &who, &body, Some(&csrf))).into_response()
}

async fn summary(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let t = &st.t;
    let mut body = format!("<h1>{}</h1>", esc(&t("web.summary")));
    let mine = my_checklists(&st, &who);
    if !mine.is_empty() {
        body.push_str(&format!("<h2>{}</h2><div class=\"grid\">", esc(&t("web.my_checklists"))));
        for c in &mine {
            body.push_str(&card_html(&st, &who, c));
        }
        body.push_str("</div>");
    }
    let shares = st.shares.read().map(|s| s.clone()).unwrap_or_default();
    let cards: Vec<Card> = st.store.all_lists(&|p| visible(&st, &who, p)).iter().filter_map(|e| tree_card(&st, &who, &shares, &e.path, e.progress)).collect();
    body.push_str(&format!("<h2>{}</h2>", esc(&t("web.folders"))));
    if cards.is_empty() {
        body.push_str(&format!("<p class=\"msg\">{}</p>", esc(&t("web.empty_folder"))));
    } else {
        body.push_str("<div class=\"grid\">");
        for c in &cards {
            body.push_str(&card_html(&st, &who, c));
        }
        body.push_str("</div>");
    }
    Html(page(&st, &t("web.summary"), &who, &body, Some(&csrf))).into_response()
}

/// Date UTC lisible `AAAA-MM-JJ HH:MM` (algorithme de H. Hinnant).
fn format_date(secs: u64) -> String {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

// ─── Liste ────────────────────────────────────────────────────────────────────

/// Petit formulaire d'une action (bouton), avec le jeton anti-CSRF.
fn action_form(action: &str, csrf: &str, path: &str, extra: &str, label: &str, class: &str) -> String {
    format!(
        "<form method=\"post\" action=\"{action}\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"path\" value=\"{}\">{extra}<button class=\"{class}\">{}</button></form>",
        esc(csrf),
        esc(path),
        esc(label),
    )
}

#[derive(Deserialize, Default)]
struct ViewQuery {
    /// `template` : voir le modèle même si l'on a déjà sa liste.
    #[serde(default)]
    view: Option<String>,
}

async fn list(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, UrlPath(path): UrlPath<String>, Query(vq): Query<ViewQuery>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, &path) else { return forbidden(&st) };
    let a = access(&st, &who, &tg);
    if !a.view {
        return forbidden(&st);
    }
    // Modèle dont on a déjà sa liste (copie, ou partagée depuis) : c'est elle qui s'ouvre ;
    // le modèle reste visible sur demande (« Voir le modèle »).
    let copies = copies_of(&st, &who);
    let my_list = if !tg.mine && !a.shared && (a.copy || a.view) { my_list_of(&st, &who, &copies, &tg.rel) } else { None };
    // Le modèle s'ouvre toujours (comme dans le programme) : ses listes en cours sont listées
    // dessous, avec « Nouvelle liste » ; plus de renvoi automatique vers sa liste.
    let _ = vq.view.as_deref();
    let template_lists: Vec<String> = if !tg.mine && !a.shared { open_lists_of(&st, &who, &copies, &tg.rel) } else { Vec::new() };
    // Modèle d'origine de la liste affichée (sa copie, ou une liste partagée par « Inviter… »).
    let source = if tg.mine {
        copies.info(&tg.rel).map(|c| c.source.clone())
    } else if a.shared {
        st.shares.read().ok().map(|s| s.audience(&tg.rel).source).filter(|s| !s.is_empty())
    } else {
        None
    };
    let Some((doc, version)) = tg.store.read(&tg.rel) else { return forbidden(&st) };
    let url = tg.url_path();
    if !tg.mine {
        if let Ok(mut recent) = st.recent.lock() {
            let list = recent.entry(who.clone()).or_default();
            list.retain(|p| p != &url);
            list.insert(0, url.clone());
            list.truncate(RECENT_MAX);
        }
    }
    let t = &st.t;
    let (done, total, bad) = super::store::progress_of(&doc);
    // Bandeau : nature de la liste et actions permises.
    let explain = if tg.mine {
        "web.explain_mine"
    } else if a.shared {
        if a.fill { "web.explain_shared" } else { "web.explain_shared_ro" }
    } else if a.copy {
        "web.explain_template_auto"
    } else {
        "web.explain_template"
    };
    // Modèle : c'est lui qui s'affiche ; la première modification crée une **nouvelle** copie
    // personnelle, où va la suite (l'original ne change jamais), même si l'on a déjà des
    // listes de ce modèle (elles restent listées au-dessus, à ouvrir).
    let auto_copy = a.copy;
    let editable = a.fill || auto_copy;
    let explain = if my_list.is_some() && !auto_copy { "web.explain_template_view" } else if tg.mine && source.is_some() { "web.explain_my_list" } else { explain };
    // Nom affiché et propriétaire (sa liste, ou la personne qui a partagé la liste).
    let display = if tg.mine { copies.display_name(&tg.rel) } else if a.shared { st.shares.read().map(|s| shared_name(&s, &tg.rel)).unwrap_or_default() } else { stem_of(&tg.rel) };
    let owner = if tg.mine { who.clone() } else if a.shared { st.shares.read().map(|s| s.audience(&tg.rel).owner).unwrap_or_default() } else { String::new() };
    let can_rename = tg.mine || (a.shared && a.edit_audience);
    let mut actions = String::new();
    // Mes listes en cours de ce modèle (et la liste partagée qui en vient), à ouvrir.
    let mut links: Vec<(String, String)> = template_lists.iter().map(|f| (format!("~/{f}"), copies.display_name(f))).collect();
    if let Some(l) = my_list.as_ref().filter(|l| !l.starts_with('~')) {
        let name = st.shares.read().map(|s| shared_name(&s, l)).unwrap_or_default();
        links.push((l.clone(), name));
    }
    if !links.is_empty() {
        let items: String = links.iter().map(|(u, n)| format!("<li><a href=\"/l/{}\">{}</a></li>", path_url(u), esc(n))).collect();
        actions.push_str(&format!("<details class=\"template-lists\" open><summary class=\"button\">{}</summary><ul>{items}</ul></details>", esc(&t("web.template_lists"))));
    }
    if a.copy && !tg.mine && !a.shared {
        // Nouvelle liste depuis ce modèle (une par client…).
        actions.push_str(&format!(
            "<form method=\"post\" action=\"/api/use\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{c}\"><input type=\"hidden\" name=\"path\" value=\"{p}\"><input type=\"hidden\" name=\"new\" value=\"1\"><button class=\"primary\">{l}</button></form>",
            c = esc(&csrf),
            p = esc(&tg.rel),
            l = esc(&t("web.new_list"))
        ));
    }
    // Sa propre liste (non partagée) : structure modifiable, terminée / rouverte.
    if tg.mine && !a.shared {
        actions.push_str(&format!("<a class=\"button\" href=\"/e/{}\">{}</a>", path_url(&tg.url_path()), esc(&t("web.edit_structure"))));
        let finished = copies.is_finished(&tg.rel);
        actions.push_str(&format!(
            "<form method=\"post\" action=\"/api/finish\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{c}\"><input type=\"hidden\" name=\"path\" value=\"{p}\"><input type=\"hidden\" name=\"finished\" value=\"{v}\"><input type=\"hidden\" name=\"back\" value=\"1\"><button>{l}</button></form>",
            c = esc(&csrf),
            p = esc(&tg.url_path()),
            v = if finished { "0" } else { "1" },
            l = esc(&t(if finished { "web.reopen" } else { "web.finish" }))
        ));
    }
    // « Inviter… » : sa liste devient partagée avec les personnes choisies ; sur une liste
    // déjà partagée, change avec qui (personne qui l'a partagée, gestionnaire).
    let mut shared_line = String::new();
    let audience = if a.shared && !tg.mine { st.shares.read().map(|s| s.audience(&tg.rel)).unwrap_or_default() } else { Default::default() };
    if a.shared && !tg.mine {
        shared_line = format!("<p class=\"shared-with\">{}</p>", esc(&audience_text(&st, &audience)));
    }
    let can_invite = (tg.mine && a.publish && (source.is_some() || !creatable_folders(&st, &who).is_empty())) || (a.shared && a.edit_audience);
    if can_invite {
        actions.push_str(&invite_form(&st, &who, &url, &csrf, &audience, tg.mine && source.is_none()));
    }
    if let Some(src) = &source {
        let s_target = Target { store: st.store.clone(), rel: src.clone(), mine: false };
        if access(&st, &who, &s_target).view {
            actions.push_str(&format!("<a class=\"button\" href=\"/l/{}?view=template\">{}</a>", path_url(src), esc(&t("web.view_template"))));
        }
    }
    if a.unshare {
        actions.push_str(&action_form("/api/unshare", &csrf, &url, "", &t("web.unshare"), ""));
    }
    if a.edit_template {
        actions.push_str(&format!("<a class=\"button\" href=\"/e/{}\">{}</a>", path_url(&url), esc(&t("web.edit_template"))));
    }
    // Exporter : Markdown (fichier) ou rapport HTML (à imprimer ou enregistrer en PDF).
    actions.push_str(&format!(
        "<details class=\"export\"><summary class=\"button\">{title}</summary><a class=\"button\" href=\"/x/{href}?format=md\">{md}</a> <a class=\"button\" href=\"/x/{href}?format=html\" target=\"_blank\" rel=\"noopener\">{html}</a></details>",
        title = esc(&t("web.export")),
        href = path_url(&url),
        md = esc(&t("export.markdown")),
        html = esc(&t("export.html")),
    ));
    if can_rename {
        let field = format!("<input name=\"name\" required maxlength=\"120\" value=\"{}\" aria-label=\"{}\">", esc(&display), esc(&t("web.rename")));
        actions.push_str(&format!("<details class=\"rename\" id=\"rename\"><summary class=\"button\">{}</summary>{}</details>", esc(&t("web.rename")), action_form("/api/rename", &csrf, &url, &field, &t("web.rename_save"), "")));
    }
    // Supprimer : sa liste ; une liste partagée (propriétaire ou « Gérer ») ; un modèle (« Gérer »).
    let manage = !tg.mine && perms(&st, &who, &tg.rel).allows(Right::Manage);
    let can_remove = tg.mine || (a.shared && (owner.eq_ignore_ascii_case(&who) || manage)) || (!a.shared && manage);
    if can_remove {
        let warn = if tg.mine { "web.remove_mine" } else if a.shared { "web.remove_shared" } else { "web.remove_template" };
        actions.push_str(&danger_form(&st, "/api/remove", &csrf, &url, &t(warn)).replacen("<details class=\"danger-zone\">", "<details class=\"danger-zone\" id=\"remove\">", 1));
    }
    // Se retirer d'un partage : double validation (ouvrir, cocher « je confirme », valider).
    if list_rights(&st, &who, &url).leave {
        actions.push_str(&format!(
            "<details class=\"danger-zone\" id=\"leave\"><summary class=\"button danger\">{open}</summary><form method=\"post\" action=\"/api/leave\">\
             <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"path\" value=\"{path}\"><p>{warning}</p>\
             <label class=\"confirm\"><input type=\"checkbox\" name=\"confirm\" value=\"1\" required> {check}</label> <button class=\"danger\" type=\"submit\">{confirm}</button></form></details>",
            open = esc(&t("web.leave")),
            csrf = esc(&csrf),
            path = esc(&url),
            warning = esc(&t("web.leave_warning")),
            check = esc(&t("web.leave_check")),
            confirm = esc(&t("web.leave_confirm")),
        ));
    }
    let owner_line = if owner.is_empty() { String::new() } else { format!("<p class=\"muted\">{}</p>", esc(&t("web.owner").replace("{name}", &owner))) };
    let name_line = if tg.mine || a.shared { format!("<p class=\"list-name\"><strong>{}</strong></p>", esc(&display)) } else { String::new() };
    let from_line = match (&source, tg.mine) {
        (Some(src), true) => format!("<p class=\"muted from\">{}</p>", esc(&t("web.from_template").replace("{name}", &stem_of(src)))),
        _ => String::new(),
    };
    // Modèle rempli pour la première fois : la checklist de travail créée est proposée au
    // renommage (formulaire montré par la page à la création, voir app.js).
    let rename_new = if auto_copy {
        format!(
            "<form id=\"rename-new\" class=\"rename-new card\" hidden><p><strong>{title}</strong></p><p class=\"muted\">{text}</p>\
             <input name=\"name\" required maxlength=\"120\" aria-label=\"{title}\"> <button type=\"submit\">{save}</button> <button type=\"button\" class=\"quiet\" data-keep>{keep}</button></form>",
            title = esc(&t("web.rename_new_title")),
            text = esc(&t("web.rename_new_text")),
            save = esc(&t("web.rename_save")),
            keep = esc(&t("web.rename_new_keep")),
        )
    } else {
        String::new()
    };
    let dir = tg.rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let mut body = format!(
        "{crumbs}<div class=\"listhead\" data-path=\"{p}\" data-version=\"{version}\" data-fill=\"{fill}\" data-copy=\"{auto_copy}\" data-copied=\"{copied}\" data-badge=\"{badge_mine}\" \
         data-msg-offline=\"{m_off}\" data-msg-session=\"{m_session}\" data-msg-refused=\"{m_refused}\" data-msg-error=\"{m_error}\" \
         data-msg-locked=\"{m_locked}\" data-msg-denied=\"{m_denied}\" data-msg-missing=\"{m_missing}\" data-msg-full=\"{m_full}\" data-msg-changed=\"{m_changed}\" \
         data-msg-saving=\"{m_saving}\" data-msg-saved=\"{m_saved}\" data-msg-unsaved=\"{m_unsaved}\" data-msg-retry=\"{m_retry}\" \
         data-msg-pending=\"{m_pending}\" data-msg-conflict=\"{m_conflict}\" data-msg-conflict-by=\"{m_conflict_by}\" data-msg-synced=\"{m_synced}\" data-msg-cancel=\"{m_cancel}\" \
         data-state-names=\"{state_names}\" data-note-word=\"{note_word}\">{name_line}{badge}{from_line}{owner_line}<p class=\"muted explain\">{explain}</p>{shared_line}{prog}<p class=\"save-state\" id=\"save-state\" aria-live=\"polite\"></p><div class=\"actions\">{actions}</div>{rename_new}</div>\
         <div id=\"status\" class=\"status\" role=\"status\" aria-live=\"polite\" hidden></div><div class=\"doc\">",
        m_off = esc(&t("web.msg_offline")),
        m_session = esc(&t("web.msg_session")),
        m_refused = esc(&t("web.msg_refused")),
        m_error = esc(&t("web.msg_error")),
        m_locked = esc(&t("web.msg_locked")),
        m_denied = esc(&t("web.msg_denied")),
        m_missing = esc(&t("web.msg_missing")),
        m_full = esc(&t("web.msg_full")),
        m_changed = esc(&t("web.msg_changed")),
        m_saving = esc(&t("web.msg_saving")),
        m_saved = esc(&t("web.msg_saved")),
        m_unsaved = esc(&t("web.msg_unsaved")),
        m_retry = esc(&t("web.msg_retry")),
        m_pending = esc(&t("web.msg_pending")),
        m_conflict = esc(&t("web.msg_conflict")),
        m_conflict_by = esc(&t("web.msg_conflict_by")),
        m_synced = esc(&t("web.msg_synced")),
        m_cancel = esc(&t("web.msg_cancel")),
        // Noms des états pour l'historique ajouté en direct (« todo=À faire|done=Validé… »).
        state_names = esc(&["todo", "progress", "done", "cancel", "ok", "nok"].iter().map(|n| format!("{n}={}", t(state_key_of(n)))).collect::<Vec<_>>().join("|")),
        note_word = esc(&t("web.history_note")),
        crumbs = breadcrumb(&st, &who, dir, tg.mine),
        p = esc(&url),
        fill = editable,
        copied = esc(&t("web.explain_copied")),
        badge_mine = esc(&t("web.badge_mine")),
        badge = badge(&**t, tg.mine, a.shared),
        explain = esc(&t(explain)),
        prog = progress_html(Some((done, total, bad)), &**t),
    );
    for (i, line) in doc.lines.iter().enumerate() {
        match &line.kind {
            LineKind::Heading { level, text, .. } => body.push_str(&format!("<h{l}>{}</h{l}>", esc(text), l = (*level).clamp(1, 6))),
            LineKind::Item(it) => {
                let state = it.kind.state(&it.note);
                let kind = match it.kind {
                    ItemKind::Task(_) => "task",
                    ItemKind::Choice(_) => "choice",
                    ItemKind::Field => "field",
                };
                // Champ date, mot de passe : boutons à droite de la valeur (voir app.js).
                let input = if it.kind == ItemKind::Field { it.input } else { FieldInput::Text };
                let mut tools = field_tools(input, editable, &**t);
                if let FieldInput::Images { icons, .. } = input {
                    let figs: String = crate::images::of_field(&it.note).iter().map(|im| image_figure(&url, im, editable, &**t)).collect();
                    tools = format!("<div class=\"imgs{}\">{figs}</div>{tools}", if icons { " icons" } else { "" });
                }
                let control = if it.kind == ItemKind::Field {
                    String::new()
                } else {
                    format!("<button class=\"box {kind}\" data-state=\"{s}\" title=\"{title}\"{dis}></button>", s = state_name(state), title = esc(&t(state.key())), dis = if editable { "" } else { " disabled" })
                };
                body.push_str(&format!(
                    "<div class=\"item {kind}\" data-line=\"{i}\" data-state=\"{s}\">{control}<span class=\"label\">{label}</span>\
                     <input class=\"note\"{ty} value=\"{note}\" maxlength=\"2000\" placeholder=\"{ph}\"{ro}>{tools}</div>",
                    s = state_name(state),
                    label = esc(&it.label),
                    // Mot de passe : masqué (affiché pendant la saisie, voir app.js). Images : la
                    // valeur reste dans un champ caché, les vignettes sont montrées à part.
                    ty = match input {
                        FieldInput::Password { .. } => " type=\"password\" data-pw=\"1\" autocomplete=\"off\"",
                        FieldInput::Images { .. } => " type=\"hidden\"",
                        _ => "",
                    },
                    note = esc(&it.note),
                    ph = esc(&t(if it.kind == ItemKind::Field { "list.field_hint" } else { "list.note_hint" })),
                    // Mot de passe verrouillé : conservé, plus modifiable ici.
                    ro = if editable && !matches!(input, FieldInput::Password { locked: true, .. }) { "" } else { " readonly" },
                ));
            }
            // Commentaire seul (réglage du document) : invisible, comme en Markdown.
            LineKind::Text if crate::markdown::is_comment_line(&line.raw) => {}
            LineKind::Text => body.push_str(&format!("<p>{}</p>", esc(line.raw.trim()))),
            LineKind::TableRow | LineKind::Code => body.push_str(&format!("<pre>{}</pre>", esc(&line.raw))),
            LineKind::Rule => body.push_str("<hr>"),
            LineKind::Images { images, noprint, .. } => {
                let figs: String = images.iter().map(|im| image_figure(&url, im, false, &**t)).collect();
                body.push_str(&format!("<div class=\"gallery{}\">{figs}</div>", if *noprint { " noprint" } else { "" }));
            }
            LineKind::Blank => {}
        }
    }
    body.push_str("</div>");
    // Assistant de rédaction : exécuté par le serveur pour les comptes qui ont le droit (et si
    // le modèle est installé) ; sinon, renvoi vers le programme (modèle local).
    let restructure = (tg.mine && !a.shared) || a.edit_template;
    if super::assistant::allowed(&st, &who) && super::assistant::installed(&st) {
        let current = tg.store.read_text(&tg.rel).unwrap_or_default();
        body.push_str(&assistant_drawer(&st, &who, &url, restructure, &current));
    } else if editable {
        body.push_str(&format!("<p class=\"msg info noprint\">{}</p>", esc(&t("profiles.assistant_needs_program"))));
    }
    if !tg.mine && a.shared {
        body.push_str(&access_panel(&st, &who, &tg.rel, a.edit_audience, &csrf));
        body.push_str(&history_html(&st, &tg.rel));
    }
    let title = doc.title().unwrap_or(&tg.rel).to_string();
    Html(page(&st, &title, &who, &body, Some(&csrf))).into_response()
}

/// Boutons d'un champ typé (même rôle que dans le client) : date → calendrier du
/// navigateur ; mot de passe → générer, copier, et le verrou en lecture seule (il se pose
/// dans le programme, sur la liste elle-même).
fn field_tools(input: FieldInput, editable: bool, t: &dyn Fn(&str) -> String) -> String {
    const CAL: &str = "<svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"><rect x=\"3\" y=\"5\" width=\"18\" height=\"16\" rx=\"2\"/><path d=\"M16 3v4M8 3v4M3 10h18\"/></svg>";
    const GEN: &str = "<svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"><path d=\"M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5\"/></svg>";
    const COPY: &str = "<svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"><rect x=\"8\" y=\"8\" width=\"13\" height=\"13\" rx=\"2\"/><path d=\"M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3\"/></svg>";
    const IMG: &str = "<svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"><rect x=\"3\" y=\"4\" width=\"18\" height=\"16\" rx=\"2\"/><circle cx=\"9\" cy=\"10\" r=\"2\"/><path d=\"M21 17l-5-5-9 8\"/></svg>";
    const LOCK: &str = "<svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"><rect x=\"4\" y=\"11\" width=\"16\" height=\"10\" rx=\"2\"/><path d=\"M8 11V7a4 4 0 0 1 8 0v4\"/></svg>";
    let dis = if editable { "" } else { " disabled" };
    match input {
        FieldInput::Text => String::new(),
        // Images : choisir une ou plusieurs images (envoi et mise à jour dans app.js).
        FieldInput::Images { .. } => format!(
            "<label class=\"ftool upimg\" title=\"{tip}\"{dis}>{IMG}<input type=\"file\" accept=\"image/png,image/jpeg,image/gif,image/webp\" multiple hidden{dis}></label>",
            tip = esc(&t("images.field_add")),
            dis = if editable { "" } else { " disabled" }
        ),
        FieldInput::Date => format!(
            "<button type=\"button\" class=\"ftool cal\" title=\"{tip}\"{dis}>{CAL}</button><input type=\"date\" class=\"cal-pick\" tabindex=\"-1\" aria-hidden=\"true\">",
            tip = esc(&t("field.calendar"))
        ),
        FieldInput::Password { locked, gen } => {
            let gen_dis = if editable && !locked { "" } else { " disabled" };
            // Réglages de génération du champ (mêmes mots que la marque), lus par app.js.
            let spec = crate::markdown::gen_tokens(gen).join(" ");
            let lock = if locked { format!("<span class=\"ftool locked\" title=\"{}\">{LOCK}</span>", esc(&t("field.locked"))) } else { String::new() };
            format!(
                "<button type=\"button\" class=\"ftool gen\" data-gen=\"{spec}\" title=\"{g}\"{gen_dis}>{GEN}</button><button type=\"button\" class=\"ftool copy\" title=\"{c}\">{COPY}</button>{lock}",
                g = esc(&t("field.generate")),
                c = esc(&t("field.copy")),
                spec = esc(&spec)
            )
        }
    }
}

/// Vignette d'une image d'une liste (`url` : adresse de la liste) ; `removable` : bouton
/// « × » (champ d'images, liste modifiable).
fn image_figure(url: &str, im: &crate::images::ImageRef, removable: bool, t: &dyn Fn(&str) -> String) -> String {
    let caption = if im.alt.trim().is_empty() { im.src.rsplit('/').next().unwrap_or(&im.src).to_string() } else { im.alt.trim().to_string() };
    let src = format!("/api/image?path={}&src={}", crate::remote::enc(url), crate::remote::enc(&im.src));
    let rm = if removable { format!("<button type=\"button\" class=\"img-rm\" title=\"{}\">×</button>", esc(&t("images.remove"))) } else { String::new() };
    format!(
        "<figure data-src=\"{s}\" data-alt=\"{a}\"><a href=\"{u}\" target=\"_blank\" rel=\"noopener\"><img src=\"{u}\" alt=\"{a}\" loading=\"lazy\"></a><figcaption>{c}</figcaption>{rm}</figure>",
        s = esc(&im.src),
        a = esc(&im.alt),
        u = esc(&src),
        c = esc(&caption)
    )
}

// ─── Importer, exporter ───────────────────────────────────────────────────────

/// Taille maximale d'une checklist importée (Markdown).
const IMPORT_MAX: usize = 200_000;

/// « Importer un fichier » : le fichier est lu dans le navigateur (app.js) et envoyé comme
/// texte ; le serveur le vérifie puis crée le modèle (ou la liste).
fn import_form(st: &AppState, csrf: &str, parent: &str, mine: bool) -> String {
    let t = &st.t;
    format!(
        "<details class=\"import\"><summary class=\"button\">{title}</summary><form method=\"post\" action=\"/api/import\" class=\"inline import-form\" data-drop=\"{drop}\" data-done=\"{done}\" data-failed=\"{failed}\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"parent\" value=\"{parent}\"><textarea name=\"text\" hidden></textarea>\
         <p class=\"muted\">{help}</p><input type=\"file\" class=\"import-file\" accept=\".md,.markdown,.txt,text/markdown,text/plain\" required><input name=\"name\" required maxlength=\"120\" placeholder=\"{name_ph}\"><button class=\"primary\" type=\"submit\">{save}</button></form></details>",
        title = esc(&t(if mine { "web.import_list" } else { "web.import_template" })),
        csrf = esc(csrf),
        parent = esc(parent),
        help = esc(&t("web.import_help")),
        name_ph = esc(&t(if mine { "web.list_name" } else { "web.template_name" })),
        save = esc(&t("web.import")),
        drop = esc(&t(if mine { "web.drop_import_mine" } else { "web.drop_import" })),
        done = esc(&t("web.import_done")),
        failed = esc(&t("web.import_failed")),
    )
}

async fn api_import(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, form_value(&form, "parent").unwrap_or("")) else { return forbidden(&st) };
    if !csrf_ok(&csrf, form_value(&form, "csrf").unwrap_or("")) || !(tg.mine || access(&st, &who, &tg).create) {
        return forbidden(&st);
    }
    let text = form_value(&form, "text").unwrap_or("");
    let name = form_value(&form, "name").unwrap_or("").trim().trim_end_matches(".md").to_string();
    // Texte seulement, taille bornée ; il est relu par le lecteur Markdown (jamais interprété).
    if text.trim().is_empty() || text.len() > IMPORT_MAX || text.contains('\0') || name.is_empty() {
        return forbidden(&st);
    }
    match tg.store.create_list(&tg.rel, &name, text) {
        Ok(path) => {
            crate::activity!(st, "{who} a importé {path}");
            let url = if tg.mine { format!("~/{path}") } else { path };
            Redirect::to(&format!("/l/{}", path_url(&url))).into_response()
        }
        Err(e) => {
            crate::activity!(st, "Import refusé ({e})");
            forbidden(&st)
        }
    }
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    #[serde(default)]
    format: String,
}

/// Exporter une liste visible : Markdown (téléchargement) ou rapport HTML (texte échappé,
/// aucun script, lignes « non imprimées » retirées).
async fn export_list(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, UrlPath(path): UrlPath<String>, Query(q): Query<ExportQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, &path) else { return forbidden(&st) };
    if !access(&st, &who, &tg).view {
        return forbidden(&st);
    }
    let Some((doc, _)) = tg.store.read(&tg.rel) else { return forbidden(&st) };
    let name = if tg.mine { copies_of(&st, &who).display_name(&tg.rel) } else { st.shares.read().map(|s| shared_name(&s, &tg.rel)).unwrap_or_else(|_| stem_of(&tg.rel)) };
    let t = &st.t;
    if q.format == "md" {
        let text = crate::markdown::write(&doc);
        // Nom : le premier titre de la liste, valable sous Windows (comme le programme). En-tête
        // RFC 6266 : un nom ASCII de repli, puis le vrai nom (accents) encodé en UTF-8.
        let file = format!("{}.md", doc.export_name(&name));
        let ascii: String = file.chars().map(|c| if c.is_ascii() && c != '"' && c != '\\' { c } else { '_' }).collect();
        let disposition = format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{}", checklist_core::connection::enc(&file));
        return ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, disposition)], text).into_response();
    }
    let state = |s: State| t(s.key());
    let generated = t("export.generated").replace("{app}", "Rusty Checklist").replace("{date}", &format_date(now_secs()));
    let html = crate::export::render(&doc, crate::export::Format::Html, &crate::export::Labels { state: &state, generated });
    // Rapport autonome : ses propres styles en ligne, aucun script (politique stricte).
    let mut res = Html(html).into_response();
    res.headers_mut().insert("content-security-policy", HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; img-src data:"));
    res
}

// ─── Édition d'un modèle ──────────────────────────────────────────────────────

/// Éditeur web d'un modèle : son Markdown, coloré par `app.js` (calque derrière la zone de
/// texte), enregistré par le serveur seulement si le modèle n'a pas changé entre-temps.
async fn template_editor(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, UrlPath(path): UrlPath<String>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, &path) else { return forbidden(&st) };
    // Modèle : droit « Modifier les modèles » ; sa propre liste (non partagée) : toujours.
    let a = access(&st, &who, &tg);
    let allowed = if tg.mine { !a.shared } else { a.edit_template };
    if !allowed {
        return forbidden(&st);
    }
    let Some(text) = tg.store.read_text(&tg.rel) else { return forbidden(&st) };
    Html(page(&st, &tg.rel, &who, &editor_html(&st, &who, &tg.url_path(), &text, &csrf, None), Some(&csrf))).into_response()
}

/// Boutons d'insertion de l'éditeur : (clé de langue, texte inséré, en début de ligne, recul du
/// curseur depuis la fin) — comme le mode Texte du programme.
const EDITOR_SNIPPETS: [(&str, &str, bool, usize); 8] = [
    ("editor.type_title", "# ", true, 0),
    ("editor.type_section", "## ", true, 0),
    ("editor.type_task", "- [ ] ", true, 0),
    ("editor.type_choice", "- ( ) ", true, 0),
    ("editor.type_field", "-  {}", true, 3),
    ("editor.snippet_note", " {}", false, 1),
    ("editor.snippet_noprint", " <!-- noprint -->", false, 0),
    ("editor.snippet_count", " <!-- count -->", false, 0),
];

fn editor_tools(st: &AppState) -> String {
    EDITOR_SNIPPETS
        .iter()
        .map(|(key, text, line, back)| format!("<button type=\"button\" class=\"md-insert\" data-text=\"{}\" data-line=\"{line}\" data-back=\"{back}\">{}</button>", esc(text), esc(&(st.t)(key))))
        .collect()
}

fn editor_html(st: &AppState, who: &str, rel: &str, text: &str, csrf: &str, message: Option<&str>) -> String {
    let t = &st.t;
    let dir = rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let msg = message.map(|m| format!("<div class=\"status conflict\" role=\"alert\">{}</div>", esc(m))).unwrap_or_default();
    format!(
        "{crumbs}<h1>{title}</h1><p class=\"muted\">{help}</p>{msg}\
         <form method=\"post\" action=\"/api/template\" class=\"editor\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"path\" value=\"{path}\"><input type=\"hidden\" name=\"base\" value=\"{base}\">\
         <div class=\"md-tools\">{tools}</div><div class=\"md-edit\"><pre class=\"md-layer\" aria-hidden=\"true\"></pre><textarea name=\"text\" class=\"md-text\" spellcheck=\"false\" maxlength=\"200000\">{text}</textarea></div>\
         <details class=\"history\"><summary>{syntax_title}</summary><pre>{syntax}</pre></details>\
         <div class=\"actions\"><button class=\"primary\" type=\"submit\">{save}</button><a class=\"button\" href=\"/l/{url}\">{cancel}</a></div></form>",
        crumbs = breadcrumb(st, who, dir, false),
        tools = editor_tools(st),
        title = esc(&t("web.edit_template_title").replace("{name}", rel.rsplit('/').next().unwrap_or(rel))),
        help = esc(&t("web.edit_template_help")),
        csrf = esc(csrf),
        path = esc(rel),
        base = esc(&super::store::content_hash(text)),
        text = esc(text),
        syntax_title = esc(&t("web.syntax")),
        syntax = esc("# Titre\n## Section\n- [ ] Tâche   ([En cours] [Validé] [Annulé])\n- ( ) Choix OK / Pas OK   ((OK) (Pas OK))\n- Champ {}\n- Date {} <!-- date -->\n- Mot de passe {} <!-- password -->   (words=3 sep=space chars=20 symbols upper nodigits locked)\n- [ ] Tâche {note}\n- [ ] Ligne non imprimée <!-- noprint -->\n- ( ) Choix compté dans l'avancement <!-- count -->   (<!-- nocount --> : ne pas compter)\n<!-- keep-sections -->   (en tête : sections entières sur une page)\n---   (séparateur)"),
        save = esc(&t("web.save_template")),
        url = path_url(rel),
        cancel = esc(&t("web.cancel")),
    )
}

/// Enregistrer un modèle édité : droit vérifié, puis remplacement seulement si personne ne
/// l'a changé depuis l'ouverture de l'éditeur (sinon l'éditeur revient avec le texte saisi).
async fn api_template(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, form_value(&form, "path").unwrap_or("")) else { return forbidden(&st) };
    // Modèle : droit « Modifier les modèles ». Sa propre liste (« Mes listes », non partagée) :
    // son propriétaire peut en changer la structure (type d'une ligne, textes), les valeurs
    // déjà saisies restent dans le texte envoyé. Une liste partagée, jamais : les autres
    // personnes la remplissent par numéros de ligne en même temps.
    let a = access(&st, &who, &tg);
    let allowed = if tg.mine { !a.shared } else { a.edit_template };
    if !csrf_ok(&csrf, form_value(&form, "csrf").unwrap_or("")) || !allowed {
        return forbidden(&st);
    }
    let text = form_value(&form, "text").unwrap_or("");
    let base = form_value(&form, "base").unwrap_or("");
    match tg.store.replace_text(&tg.rel, base, text) {
        super::store::ReplaceOutcome::Saved => {
            if tg.mine {
                crate::activity!(st, "{who} a modifié la structure de sa liste {}", tg.rel);
            } else {
                crate::activity!(st, "{who} a modifié le modèle {}", tg.rel);
            }
            Redirect::to(&format!("/l/{}", path_url(&tg.rel))).into_response()
        }
        super::store::ReplaceOutcome::Conflict => {
            // Le texte saisi n'est pas perdu : l'éditeur revient avec, sur la version actuelle.
            let current = tg.store.read_text(&tg.rel).unwrap_or_default();
            let mut body = editor_html(&st, &who, &tg.url_path(), text, &csrf, Some(&(st.t)("web.template_conflict")));
            body = body.replace(&format!("name=\"base\" value=\"{}\"", esc(&super::store::content_hash(text))), &format!("name=\"base\" value=\"{}\"", esc(&super::store::content_hash(&current))));
            (StatusCode::CONFLICT, Html(page(&st, &tg.rel, &who, &body, Some(&csrf)))).into_response()
        }
        super::store::ReplaceOutcome::Failed(e) => {
            log::warn!("Modèle non enregistré : {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Html(page(&st, &tg.rel, &who, &format!("<p class=\"msg\">{}</p>", esc(&(st.t)("web.msg_error"))), Some(&csrf)))).into_response()
        }
    }
}

// ─── API ──────────────────────────────────────────────────────────────────────

/// Le jeton anti-CSRF envoyé (en-tête `X-CSRF` ou champ de formulaire) est-il le bon ?
pub(super) fn csrf_ok(expected: &str, given: &str) -> bool {
    !given.is_empty() && rusty_server::auth::constant_eq(expected, given)
}

#[derive(Deserialize)]
struct EditRequest {
    path: String,
    line: usize,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    note: Option<String>,
    /// Valeurs vues par la personne avant sa modification (protection des conflits).
    #[serde(default)]
    expect_state: Option<String>,
    #[serde(default)]
    expect_note: Option<String>,
}

async fn api_edit(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Json(req): Json<EditRequest>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let given = headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !csrf_ok(&csrf, given) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(tg) = target(&st, &who, &req.path) else { return StatusCode::FORBIDDEN.into_response() };
    let a = access(&st, &who, &tg);
    // Modèle qu'on peut utiliser sans pouvoir le changer : la modification va dans une
    // **nouvelle** liste personnelle créée à l'instant (l'original reste intact ; jamais dans
    // une de ses listes existantes, il peut en avoir une par client).
    let (tg, moved) = if a.fill {
        (tg, None)
    } else if a.copy && tg.store.read(&tg.rel).is_some_and(|(d, _)| d.item(req.line).is_some()) {
        let Some(path) = make_copy(&st, &who, &tg, true) else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        let url = format!("~/{path}");
        let Some(copy) = target(&st, &who, &url) else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        (copy, Some(url))
    } else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some((doc, _)) = tg.store.read(&tg.rel) else { return save_error(StatusCode::NOT_FOUND, "missing") };
    let Some(item) = doc.item(req.line) else { return save_error(StatusCode::CONFLICT, "changed") };
    let state_of = |name: Option<&str>| match name {
        Some(s) => parse_state(item.kind, s).map(Some).ok_or(()),
        None => Ok(None),
    };
    let (Ok(kind), Ok(expect_kind)) = (state_of(req.state.as_deref()), state_of(req.expect_state.as_deref())) else { return StatusCode::BAD_REQUEST.into_response() };
    // Copie toute neuve : elle vaut le modèle, l'attente reste valable.
    let expect = Expect { kind: expect_kind, note: req.expect_note.clone() };
    match tg.store.edit(&tg.rel, req.line, kind, req.note.clone(), &expect) {
        EditOutcome::Saved { version, before, after } => {
            let at = now_secs();
            let (from_state, to_state) = (state_name(before.kind.state(&before.note)), state_name(after.kind.state(&after.note)));
            // Historique des listes partagées : seulement les vraies modifications.
            if !tg.mine && before != after {
                let entry = super::history::Entry { at, by: who.clone(), line: req.line, label: after.label.clone(), from_state: from_state.into(), to_state: to_state.into(), from_note: before.note.clone(), to_note: after.note.clone() };
                if let Err(e) = st.history.append(&tg.rel, &entry) {
                    log::warn!("Historique non enregistré : {e}");
                }
            }
            // Nouvelle checklist de travail : son nom, pour proposer de la renommer.
            let moved_name = moved.as_ref().map(|_| copies_of(&st, &who).display_name(&tg.rel));
            let change = Change { key: tg.key(&who), path: tg.url_path(), line: req.line, state: to_state.into(), note: after.note.clone(), version, by: who, label: after.label, at, moved, moved_name };
            let _ = st.changes.send(change.clone());
            Json(change).into_response()
        }
        EditOutcome::Conflict(now) => {
            // Quelqu'un est passé avant : sa modification est gardée, la page reçoit la valeur actuelle.
            let by = if tg.mine { String::new() } else { st.history.last_for_line(&tg.rel, req.line).map(|e| e.by).unwrap_or_default() };
            let body = serde_json::json!({ "error": "conflict", "line": req.line, "state": state_name(now.kind.state(&now.note)), "note": now.note, "by": by });
            (StatusCode::CONFLICT, Json(body)).into_response()
        }
        EditOutcome::NotAnItem => save_error(StatusCode::CONFLICT, "changed"),
        EditOutcome::Failed(why, e) => {
            log::warn!("Modification non enregistrée ({}) : {e}", why.key());
            let status = match why {
                crate::document::SaveFailure::Missing => StatusCode::NOT_FOUND,
                crate::document::SaveFailure::Locked => StatusCode::LOCKED,
                crate::document::SaveFailure::Full => StatusCode::INSUFFICIENT_STORAGE,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            save_error(status, why.key())
        }
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Nom d'état (`todo`…) → clé de langue de l'état.
fn state_key_of(name: &str) -> &'static str {
    match name {
        "progress" => State::Progress.key(),
        "done" => State::Done.key(),
        "cancel" => State::Cancel.key(),
        "ok" => State::Ok.key(),
        "nok" => State::Nok.key(),
        _ => State::Todo.key(),
    }
}

/// Historique d'une liste partagée (les plus récentes d'abord), repliable.
fn history_html(st: &AppState, rel: &str) -> String {
    let t = &st.t;
    let entries = st.history.recent(rel, 200);
    let mut rows = String::new();
    for e in &entries {
        rows.push_str(&history_row(&**t, e));
    }
    if rows.is_empty() {
        rows = format!("<li class=\"muted empty\">{}</li>", esc(&t("web.history_empty")));
    }
    format!(
        "<details class=\"history\" id=\"history\"><summary>{title}</summary><ol>{rows}</ol></details>",
        title = esc(&t("web.history")),
    )
}

/// Une ligne de l'historique : heure, compte, ligne, avant → après.
fn history_row(t: &dyn Fn(&str) -> String, e: &super::history::Entry) -> String {
    let mut what = Vec::new();
    if e.from_state != e.to_state {
        what.push(format!("{} → {}", esc(&t(state_key_of(&e.from_state))), esc(&t(state_key_of(&e.to_state)))));
    }
    if e.from_note != e.to_note {
        what.push(format!("{} « {} » → « {} »", esc(&t("web.history_note")), esc(&e.from_note), esc(&e.to_note)));
    }
    format!(
        "<li><time>{when}</time> <strong>{by}</strong> · <span class=\"label\">{label}</span> · {what}</li>",
        when = esc(&format_date(e.at)),
        by = esc(&e.by),
        label = esc(&e.label),
        what = what.join(" · "),
    )
}

/// Réponse d'échec d'un enregistrement : la raison (clé courte) est lue par la page, qui
/// l'affiche en clair.
fn save_error(status: StatusCode, reason: &str) -> Response {
    (status, Json(serde_json::json!({ "error": reason }))).into_response()
}

#[derive(Deserialize)]
struct CreateForm {
    csrf: String,
    parent: String,
    name: String,
}

async fn api_mkdir(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<CreateForm>) -> Response {
    create(&st, &headers, f, true)
}

async fn api_mklist(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<CreateForm>) -> Response {
    create(&st, &headers, f, false)
}

fn create(st: &AppState, headers: &HeaderMap, f: CreateForm, dir: bool) -> Response {
    let Some((who, csrf)) = session(st, headers) else { return to_login() };
    let Some(tg) = target(st, &who, &f.parent) else { return forbidden(st) };
    if !csrf_ok(&csrf, &f.csrf) || !access(st, &who, &tg).create {
        return forbidden(st);
    }
    let name = f.name.trim();
    let result = if dir {
        tg.store.create_dir(&tg.rel, name)
    } else {
        // Nouvelle liste : titre = nom saisi (échappé à la lecture, jamais interprété).
        tg.store.create_list(&tg.rel, name, &format!("# {}\n\n- [ ] \n", name.replace(['\r', '\n'], " ")))
    };
    match result {
        Ok(path) => {
            crate::activity!(st, "{who} a créé {path}");
            let url = if tg.mine { format!("~/{path}") } else { path };
            // Nouveau modèle (arborescence partagée) : son éditeur s'ouvre tout de suite.
            let page = if dir { "f" } else if tg.mine { "l" } else { "e" };
            Redirect::to(&format!("/{page}/{}", path_url(&url))).into_response()
        }
        Err(e) => {
            crate::activity!(st, "Création refusée ({e})");
            forbidden(st)
        }
    }
}

#[derive(Deserialize)]
struct PathForm {
    csrf: String,
    path: String,
    /// « 1 » : nouvelle liste même si j'en ai déjà une de ce modèle (programme 0.24 ou plus).
    #[serde(default)]
    new: String,
}

/// Utiliser un modèle (ou une liste partagée) : copie dans l'espace personnel, original intact.
async fn api_use(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<PathForm>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, &f.path) else { return forbidden(&st) };
    if !csrf_ok(&csrf, &f.csrf) || !access(&st, &who, &tg).copy {
        return forbidden(&st);
    }
    match make_copy(&st, &who, &tg, f.new == "1") {
        Some(path) => Redirect::to(&format!("/l/{}", path_url(&format!("~/{path}")))).into_response(),
        None => forbidden(&st),
    }
}

/// Copie d'une liste dans l'espace personnel (nom libre) ; chemin de la copie dans cet espace.
///
/// Page web : **une liste par modèle** (si elle existe déjà, c'est elle qui est rendue).
/// `new` (programme) : toujours une nouvelle liste (une par client…). Une copie est rangée
/// sous un identifiant unique jamais affiché.
fn make_copy(st: &AppState, who: &str, tg: &Target, new: bool) -> Option<String> {
    let mine = personal_store(st, who)?;
    let dir = personal_dir(st, who);
    // Un seul écrivain de l'index à la fois (deux onglets qui copient le même modèle).
    let _guard = st.copies_lock.lock().ok()?;
    let mut copies = super::copies::Copies::load(&dir);
    if let Some(existing) = copies.of_source(&dir, &tg.rel).filter(|_| !new) {
        return Some(existing);
    }
    let text = tg.store.read_text(&tg.rel)?;
    let template = tg.rel.rsplit('/').next().unwrap_or("liste").trim_end_matches(".md").to_string();
    let name = working_name(&template, &chrono::Local::now().format("%Y-%m-%d").to_string());
    // Identifiant caché puis le nom, lisible sur le disque (`c-<id>-<nom>.md`).
    let file = super::copies::new_copy_file(&name);
    match mine.create_list("", &file, &text) {
        Ok(path) => {
            // Images du modèle : copiées avec lui (la copie est dans un autre dossier ; sans
            // elles, ses images restaient introuvables).
            if let (Some(from), Some(to)) = (tg.store.resolve(&tg.rel), mine.resolve(&path)) {
                super::images::copy_referenced(&text, &from, &to);
            }
            copies.add(&path, super::copies::CopyInfo { source: tg.rel.clone(), name, shared: None, finished: false });
            if let Err(e) = copies.save(&dir) {
                log::warn!("Index des copies non enregistré : {e}");
            }
            crate::activity!(st, "{who} utilise le modèle {}", tg.rel);
            Some(path)
        }
        Err(e) => {
            log::warn!("Copie impossible : {e}");
            None
        }
    }
}


/// Refaire un modèle d'une liste partagée (droit « Modifier les modèles »).
async fn api_unshare(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<PathForm>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, &f.path).filter(|tg| !tg.mine) else { return forbidden(&st) };
    if !csrf_ok(&csrf, &f.csrf) || !access(&st, &who, &tg).unshare {
        return forbidden(&st);
    }
    mark_shared(&st, &tg.rel, false);
    crate::activity!(st, "{who} : {} redevenue modèle", tg.rel);
    Redirect::to(&format!("/l/{}", path_url(&tg.rel))).into_response()
}



/// Comment un compte accède à une liste partagée.
#[derive(Clone, Debug, PartialEq)]
enum Via {
    Owner,
    Admin,
    Named,
    Group(String),
    /// Droit sur le dossier (liste partagée avec tout le dossier).
    Folder,
}

/// Comptes qui voient une liste partagée : (compte, peut remplir, d'où vient l'accès).
fn who_has_access(st: &AppState, rel: &str) -> Vec<(String, bool, Via)> {
    let (accounts, audience) = match (st.accounts.read(), st.shares.read()) {
        (Ok(a), Ok(s)) => (a.clone(), s.audience(rel)),
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for acc in &accounts.accounts {
        let a = access(st, &acc.name, &Target { store: st.store.clone(), rel: rel.to_string(), mine: false });
        if !a.view {
            continue;
        }
        let groups = accounts.group_names_of(&acc.name);
        let via = if audience.owner.eq_ignore_ascii_case(&acc.name) {
            Via::Owner
        } else if audience.accounts.iter().any(|n| n.eq_ignore_ascii_case(&acc.name)) {
            Via::Named
        } else if let Some(g) = audience.groups.iter().find(|g| groups.iter().any(|x| x.eq_ignore_ascii_case(g))) {
            Via::Group(g.clone())
        } else if !audience.restricted() && !accounts.explicit_perms(&acc.name, rel).is_empty() {
            Via::Folder
        } else {
            Via::Admin
        };
        // Un administrateur qui n'a accès que par son rôle n'est pas montré : seulement les
        // accès donnés explicitement (invitation, groupe invité, droit sur le dossier).
        if via != Via::Admin {
            out.push((acc.name.clone(), a.fill, via));
        }
    }
    out
}

/// Panneau « Qui a accès » d'une liste partagée ; boutons « Retirer » pour qui règle le partage.
fn access_panel(st: &AppState, who: &str, rel: &str, can_edit: bool, csrf: &str) -> String {
    let t = &st.t;
    let audience = st.shares.read().map(|s| s.audience(rel)).unwrap_or_default();
    let mut rows = String::new();
    for (name, fill, via) in who_has_access(st, rel) {
        let level = t(if fill { "web.access_fill" } else { "web.access_view" });
        let from = match &via {
            Via::Owner => t("web.via_owner_role"),
            Via::Admin => t("web.via_admin"),
            Via::Named => t("web.via_named"),
            Via::Group(g) => t("web.via_group").replace("{group}", g),
            Via::Folder => t("web.via_folder"),
        };
        // Retirer : pas la personne qui a partagé, ni un administrateur, ni soi-même via un groupe.
        let removable = can_edit && matches!(via, Via::Named | Via::Folder) && !name.eq_ignore_ascii_case(who);
        let button = if removable { action_form("/api/revoke", csrf, rel, &format!("<input type=\"hidden\" name=\"account\" value=\"{}\">", esc(&name)), &t("web.revoke"), "danger") } else { String::new() };
        rows.push_str(&format!("<li><strong>{}</strong> · {} <span class=\"muted\">({})</span>{button}</li>", esc(&name), esc(&level), esc(&from)));
    }
    // Groupes nommés dans le partage : retirables d'un coup.
    if can_edit {
        for g in &audience.groups {
            let button = action_form("/api/revoke", csrf, rel, &format!("<input type=\"hidden\" name=\"group\" value=\"{}\">", esc(g)), &t("web.revoke"), "danger");
            rows.push_str(&format!("<li><strong>{}</strong> <span class=\"muted\">({})</span>{button}</li>", esc(&t("web.group_named").replace("{group}", g)), esc(&t("web.via_named"))));
        }
    }
    format!("<details class=\"history access\" id=\"access\"><summary>{}</summary><ol>{rows}</ol></details>", esc(&t("web.who_has_access")))
}

/// Retirer l'accès d'un compte ou d'un groupe à une liste partagée. Une liste partagée avec
/// tout le dossier devient alors partagée avec les personnes qui y ont accès, moins celle-là.
async fn api_revoke(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, form_value(&form, "path").unwrap_or("")).filter(|tg| !tg.mine) else { return forbidden(&st) };
    if !csrf_ok(&csrf, form_value(&form, "csrf").unwrap_or("")) || !access(&st, &who, &tg).edit_audience {
        return forbidden(&st);
    }
    let mut audience = st.shares.read().map(|s| s.audience(&tg.rel)).unwrap_or_default();
    if audience.owner.is_empty() {
        audience.owner = who.clone();
    }
    if let Some(account) = form_value(&form, "account") {
        if account.eq_ignore_ascii_case(&audience.owner) {
            return forbidden(&st);
        }
        if !audience.restricted() {
            // Tout le dossier → les personnes qui y ont accès (sauf administrateurs, toujours là).
            audience.accounts = who_has_access(&st, &tg.rel).into_iter().filter(|(_, fill, via)| *fill && *via == Via::Folder).map(|(n, _, _)| n).collect();
        }
        audience.accounts.retain(|n| !n.eq_ignore_ascii_case(account));
        if !audience.restricted() {
            // Plus personne de nommé : seule la personne qui l'a partagée garde l'accès.
            audience.accounts.push(audience.owner.clone());
        }
    } else if let Some(group) = form_value(&form, "group") {
        audience.groups.retain(|g| !g.eq_ignore_ascii_case(group));
        if !audience.restricted() {
            audience.accounts.push(audience.owner.clone());
        }
    } else {
        return forbidden(&st);
    }
    crate::activity!(st, "{who} : accès retiré sur {}", tg.rel);
    set_audience(&st, &tg.rel, audience);
    Redirect::to(&format!("/l/{}#access", path_url(&tg.rel))).into_response()
}

/// Bouton « Inviter… » : personnes et groupes à cocher (et, pour une liste sans modèle, le
/// dossier où la partager).
fn invite_form(st: &AppState, who: &str, url: &str, csrf: &str, current: &super::shares::Audience, choose_folder: bool) -> String {
    let t = &st.t;
    let folder = if choose_folder {
        let options: String = creatable_folders(st, who).iter().map(|d| format!("<option value=\"{}\">{}</option>", esc(d), esc(if d.is_empty() { "/" } else { d }))).collect();
        format!("<label class=\"muted\">{} <select name=\"folder\">{options}</select></label>", esc(&t("web.share_folder")))
    } else {
        String::new()
    };
    let picker = audience_picker(st, who, current);
    format!(
        "<details class=\"invite\"><summary class=\"button primary\">{title}</summary><form method=\"post\" action=\"/api/invite\" class=\"inline\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"path\" value=\"{path}\">\
         <p class=\"muted\">{help}</p>{folder}{picker}<button class=\"primary\" type=\"submit\">{save}</button></form></details>",
        title = esc(&t("web.invite")),
        csrf = esc(csrf),
        path = esc(url),
        help = esc(&t("web.invite_help")),
        save = esc(&t("web.invite_save")),
    )
}

/// « Inviter… ». Sur **sa liste** : elle devient une liste partagée (rangée sous un
/// identifiant caché dans le dossier de son modèle, ou le dossier choisi) avec les personnes
/// cochées, et reste « sa » liste pour ce modèle. Sur une **liste partagée** : change avec qui.
async fn api_invite(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, form_value(&form, "path").unwrap_or("")) else { return forbidden(&st) };
    if !csrf_ok(&csrf, form_value(&form, "csrf").unwrap_or("")) {
        return forbidden(&st);
    }
    let a = access(&st, &who, &tg);
    let mut audience = audience_from(&st, &who, &form);
    if !tg.mine {
        // Liste déjà partagée : la personne qui l'a partagée, son nom et son modèle restent.
        if !(a.shared && a.edit_audience) {
            return forbidden(&st);
        }
        let old = st.shares.read().map(|s| s.audience(&tg.rel)).unwrap_or_default();
        audience.owner = if old.owner.is_empty() { who.clone() } else { old.owner };
        audience.name = old.name;
        audience.source = old.source;
        if !audience.restricted() {
            audience.accounts.push(audience.owner.clone());
        }
        crate::activity!(st, "{who} : partage de {} changé", tg.rel);
        // Nouvelles personnes invitées : prévenues (cloche).
        let before = super::account::audience_accounts(&st, &st.shares.read().map(|s| s.audience(&tg.rel)).unwrap_or_default(), &who);
        let after = super::account::audience_accounts(&st, &audience, &who);
        let name = if audience.name.is_empty() { stem_of(&tg.rel) } else { audience.name.clone() };
        let link = format!("/l/{}", path_url(&tg.rel));
        set_audience(&st, &tg.rel, audience);
        for n in after.iter().filter(|n| !before.iter().any(|b| b.eq_ignore_ascii_case(n))) {
            super::account::notify(&st, n, "share", &(st.t)("notify.shared").replace("{who}", &who).replace("{name}", &name), &link);
        }
        return Redirect::to(&format!("/l/{}", path_url(&tg.rel))).into_response();
    }
    // Sa liste : personne de coché, rien à partager.
    if !a.publish || !audience.restricted() {
        return Redirect::to(&format!("/l/{}", path_url(&tg.url_path()))).into_response();
    }
    let copies = copies_of(&st, &who);
    let info = copies.info(&tg.rel).cloned();
    let folder = match &info {
        Some(c) => c.source.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default(),
        None => match form_value(&form, "folder") {
            Some(f) if creatable_folders(&st, &who).iter().any(|d| d == f) => f.to_string(),
            _ => return forbidden(&st),
        },
    };
    let Some(text) = tg.store.read_text(&tg.rel) else { return forbidden(&st) };
    audience.name = copies.display_name(&tg.rel);
    audience.source = info.as_ref().map(|c| c.source.clone()).unwrap_or_default();
    match st.store.create_list(&folder, &super::copies::new_hidden_file("s"), &text) {
        Ok(path) => {
            mark_shared(&st, &path, true);
            let invited = super::account::audience_accounts(&st, &audience, &who);
            let name = audience.name.clone();
            set_audience(&st, &path, audience);
            for n in &invited {
                super::account::notify(&st, n, "share", &(st.t)("notify.shared").replace("{who}", &who).replace("{name}", &name), &format!("/l/{}", path_url(&path)));
            }
            // La copie personnelle devient la liste partagée : une seule version.
            {
                let Ok(_guard) = st.copies_lock.lock() else { return forbidden(&st) };
                let dir = personal_dir(&st, &who);
                let mut copies = super::copies::Copies::load(&dir);
                copies.set_shared(&tg.rel, &path);
                if let Err(e) = copies.save(&dir) {
                    log::warn!("Index des copies non enregistré : {e}");
                }
            }
            if let Err(e) = tg.store.delete_list(&tg.rel) {
                log::warn!("Copie personnelle gardée : {e}");
            }
            crate::activity!(st, "{who} a partagé sa liste ({path})");
            Redirect::to(&format!("/l/{}", path_url(&path))).into_response()
        }
        Err(e) => {
            crate::activity!(st, "Partage refusé ({e})");
            forbidden(&st)
        }
    }
}

/// « Supprimer… » en deux temps : le bouton déplie une confirmation qui dit ce qui part.
fn danger_form(st: &AppState, action: &str, csrf: &str, path: &str, warning: &str) -> String {
    let t = &st.t;
    format!(
        "<details class=\"danger-zone\"><summary class=\"button danger\">{open}</summary><form method=\"post\" action=\"{action}\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"hidden\" name=\"path\" value=\"{path}\"><p>{warning}</p><button class=\"danger\" type=\"submit\">{confirm}</button></form></details>",
        open = esc(&t("web.remove")),
        csrf = esc(csrf),
        path = esc(path),
        warning = esc(warning),
        confirm = esc(&t("web.remove_confirm")),
    )
}

/// Supprimer une liste ou un dossier : à la corbeille du serveur (un administrateur peut le
/// récupérer). Sa liste : toujours ; liste partagée : propriétaire ou « Gérer » ; modèle et
/// dossier : « Gérer ». Les dossiers montés ne se suppriment pas depuis le web.
async fn api_remove(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, form_value(&form, "path").unwrap_or("")) else { return forbidden(&st) };
    if !csrf_ok(&csrf, form_value(&form, "csrf").unwrap_or("")) {
        return forbidden(&st);
    }
    let trash = st.data_dir.join("server").join("trash");
    if tg.mine {
        let trash = trash.join(format!("u_{}", who.to_lowercase()));
        if tg.store.move_to_trash(&tg.rel, &trash).is_err() {
            return forbidden(&st);
        }
        forget_copy(&st, &who, &tg.rel);
        crate::activity!(st, "{who} a supprimé une de ses listes");
        return Redirect::to("/f/~").into_response();
    }
    let a = access(&st, &who, &tg);
    let manage = perms(&st, &who, &tg.rel).allows(Right::Manage);
    let is_dir = tg.store.resolve(&tg.rel).is_some_and(|p| p.is_dir());
    let owner = st.shares.read().map(|s| s.audience(&tg.rel).owner).unwrap_or_default();
    let allowed = if is_dir { manage } else if a.shared { owner.eq_ignore_ascii_case(&who) || manage } else { manage };
    if !allowed || tg.store.move_to_trash(&tg.rel, &trash).is_err() {
        return forbidden(&st);
    }
    // Les partages de ce qui part sont oubliés (la liste, ou tout ce que contenait le dossier).
    let prefix = format!("{}/", tg.rel);
    let saved = st.shares.write().map_err(|e| e.to_string()).and_then(|mut s| {
        s.retain_existing(|p| p != tg.rel && !p.starts_with(&prefix));
        s.save(&st.data_dir)
    });
    if let Err(e) = saved {
        log::warn!("Partages non enregistrés : {e}");
    }
    crate::activity!(st, "{who} a mis à la corbeille {}", tg.rel);
    let parent = tg.rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    Redirect::to(&format!("/f/{}", path_url(parent))).into_response()
}

/// Se retirer d'une liste partagée avec des personnes choisies (double validation : la case
/// « je confirme » doit être cochée). La personne propriétaire et un accès donné par un
/// groupe ne se quittent pas ainsi. Le partage reste restreint même si l'on était le dernier
/// nommé (la propriétaire garde la liste) : il ne s'ouvre jamais à tout le dossier.
async fn api_leave(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let path = form_value(&form, "path").unwrap_or("").to_string();
    if !csrf_ok(&csrf, form_value(&form, "csrf").unwrap_or("")) || form_value(&form, "confirm") != Some("1") || !list_rights(&st, &who, &path).leave {
        return forbidden(&st);
    }
    let Some(tg) = target(&st, &who, &path) else { return forbidden(&st) };
    let mut audience = st.shares.read().map(|s| s.audience(&tg.rel)).unwrap_or_default();
    audience.accounts.retain(|a| !a.eq_ignore_ascii_case(&who));
    if !audience.restricted() {
        if audience.owner.is_empty() {
            return forbidden(&st);
        }
        audience.accounts.push(audience.owner.clone());
    }
    set_audience(&st, &tg.rel, audience);
    crate::activity!(st, "{who} se retire du partage de {}", tg.rel);
    Redirect::to("/").into_response()
}

/// Renommer une liste : sa liste (nom affiché, le modèle ne change pas) ou une liste partagée
/// (sa personne propriétaire ou un gestionnaire). Le nom est échappé à l'affichage.
async fn api_rename(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, form_value(&form, "path").unwrap_or("")) else { return forbidden(&st) };
    let name: String = form_value(&form, "name").unwrap_or("").chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(120).collect();
    if !csrf_ok(&csrf, form_value(&form, "csrf").unwrap_or("")) || name.is_empty() || tg.store.read(&tg.rel).is_none() {
        return forbidden(&st);
    }
    let a = access(&st, &who, &tg);
    if tg.mine {
        let Ok(_guard) = st.copies_lock.lock() else { return forbidden(&st) };
        let dir = personal_dir(&st, &who);
        let mut copies = super::copies::Copies::load(&dir);
        copies.set_name(&tg.rel, &name);
        // Le fichier prend aussi le nouveau nom (après son identifiant, qui ne change pas :
        // les onglets déjà ouverts retrouvent la liste, voir `target`).
        let renamed = super::copies::rename_to_name(&dir, &tg.rel, &name);
        if let Some(new) = &renamed {
            copies.rename_file(&tg.rel, new);
        }
        if let Err(e) = copies.save(&dir) {
            log::warn!("Nom non enregistré : {e}");
        }
        if let Some(new) = renamed {
            return Redirect::to(&format!("/l/{}", path_url(&format!("~/{new}")))).into_response();
        }
    } else if a.shared && a.edit_audience {
        let mut audience = st.shares.read().map(|s| s.audience(&tg.rel)).unwrap_or_default();
        audience.name = name;
        set_audience(&st, &tg.rel, audience);
    } else {
        return forbidden(&st);
    }
    Redirect::to(&format!("/l/{}", path_url(&tg.url_path()))).into_response()
}

/// Enregistre avec qui une liste est partagée.
fn set_audience(st: &AppState, path: &str, audience: super::shares::Audience) {
    let saved = st.shares.write().map_err(|e| e.to_string()).and_then(|mut s| {
        s.set_audience(path, audience);
        s.save(&st.data_dir)
    });
    if let Err(e) = saved {
        log::warn!("Partage non enregistré : {e}");
    }
}

/// Marque (ou démarque) une liste partagée et l'enregistre.
fn mark_shared(st: &AppState, path: &str, shared: bool) {
    let saved = st.shares.write().map_err(|e| e.to_string()).and_then(|mut s| {
        s.set(path, shared);
        s.save(&st.data_dir)
    });
    if let Err(e) = saved {
        log::warn!("Partage non enregistré : {e}");
    }
}

/// Supprimer une liste de son espace personnel (jamais de l'arborescence partagée).
async fn api_delete(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<PathForm>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let Some(tg) = target(&st, &who, &f.path).filter(|tg| tg.mine) else { return forbidden(&st) };
    let trash = st.data_dir.join("server").join("trash").join(format!("u_{}", who.to_lowercase()));
    if !csrf_ok(&csrf, &f.csrf) || tg.store.move_to_trash(&tg.rel, &trash).is_err() {
        return forbidden(&st);
    }
    forget_copy(&st, &who, &tg.rel);
    Redirect::to("/").into_response()
}

/// Retire une copie de l'index (supprimée, ou partagée et donc déplacée).
fn forget_copy(st: &AppState, who: &str, rel: &str) {
    let Ok(_guard) = st.copies_lock.lock() else { return };
    let dir = personal_dir(st, who);
    let mut copies = super::copies::Copies::load(&dir);
    copies.remove(rel);
    if let Err(e) = copies.save(&dir) {
        log::warn!("Index des copies non enregistré : {e}");
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    path: String,
}

// ─── API du client lourd (JSON, voir `crate::protocol`) ────────────────────────
//
// Mêmes sessions, mêmes droits et mêmes contrôles que les pages : le client lit, puis envoie
// ses modifications à `/api/edit` comme la page web.

/// Session en cours : compte et jeton anti-CSRF (le client s'est connecté par `/login`).
async fn api_session(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let admin = super::admin::is_admin(&st, &who);
    Json(crate::protocol::SessionInfo { user: who, csrf, admin }).into_response()
}

#[derive(Deserialize)]
struct PathQuery {
    #[serde(default)]
    path: String,
}


fn remote_entry(st: &AppState, who: &str, c: &Card) -> crate::protocol::RemoteEntry {
    let r = list_rights(st, who, &c.url);
    crate::protocol::RemoteEntry {
        path: c.url.clone(),
        name: c.name.clone(),
        is_dir: false,
        shared: c.state == CardState::Shared,
        mine: c.url.starts_with('~'),
        progress: c.progress,
        state: c.state.key().to_string(),
        sub: c.sub.clone(),
        can_rename: r.rename,
        can_leave: r.leave,
        can_remove: r.remove,
        modified: (c.modified > 0).then_some(c.modified),
        lists: if c.state == CardState::Start { open_lists_of(st, who, &copies_of(st, who), &c.url).len() } else { 0 },
        finished: c.url.strip_prefix("~/").is_some_and(|f| copies_of(st, who).is_finished(f)),
    }
}

/// Imprimantes partagées par le serveur (compte connecté).
async fn api_printers(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    if session(&st, &headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let list: Vec<crate::protocol::ServerPrinter> = st.printers.iter().map(|n| crate::protocol::ServerPrinter { name: n.clone() }).collect();
    Json(list).into_response()
}

#[derive(Deserialize)]
struct PrintQuery {
    printer: String,
    #[serde(default)]
    title: String,
    #[serde(default = "one")]
    copies: u32,
}

fn one() -> u32 {
    1
}

/// Impression d'un PDF (corps de la requête) sur une imprimante partagée : papier et
/// orientation lus dans le PDF (`rusty_core::print`). Seules les imprimantes choisies dans
/// les réglages du serveur sont acceptées.
async fn api_print(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<PrintQuery>, body: axum::body::Bytes) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let given = headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !csrf_ok(&csrf, given) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !st.printers.iter().any(|p| p == &q.printer) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !body.starts_with(b"%PDF-") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // Titre de la file d'attente : nom de fichier sûr, borné.
    let title = checklist_core::fsio::windows_file_name(&q.title, "checklist");
    let job = rusty_core::print::PrintJob { title: title.clone(), copies: q.copies.clamp(1, rusty_core::print::MAX_COPIES), output: None };
    let printer = q.printer.clone();
    let r = tokio::task::spawn_blocking(move || rusty_core::print::print_pdf(&printer, &body, &job)).await;
    match r {
        Ok(Ok(())) => {
            crate::activity!(st, "Impression de « {title} » par {who} sur {printer}", printer = q.printer);
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(Err(e)) => {
            crate::activity!(st, "Impression refusée par l'imprimante {printer} : {e}", printer = q.printer);
            (StatusCode::BAD_GATEWAY, e).into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct CopiesQuery {
    #[serde(default)]
    path: String,
}

/// Programme : mes listes **en cours** créées depuis un modèle (clic droit « Mes listes de
/// ce modèle »), les plus récentes d'abord.
async fn api_copies(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<CopiesQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(store) = personal_store(&st, &who) else { return StatusCode::FORBIDDEN.into_response() };
    let copies = copies_of(&st, &who);
    let entries: Vec<crate::protocol::RemoteEntry> = open_lists_of(&st, &who, &copies, &q.path)
        .into_iter()
        .map(|f| {
            let progress = store.read(&f).map(|(d, _)| super::store::progress_of(&d));
            let c = Card { url: format!("~/{f}"), name: mine_name(&copies, &f), sub: mine_sub(&st, &copies, &f), progress, state: CardState::Progress, modified: modified_of(store.resolve(&f)) };
            remote_entry(&st, &who, &c)
        })
        .collect();
    Json(entries).into_response()
}

#[derive(Deserialize)]
struct FinishForm {
    csrf: String,
    path: String,
    finished: String,
    /// Page web : revenir à la liste après l'enregistrement (le programme attend un 200).
    #[serde(default)]
    back: String,
}

/// Programme : marque une de mes listes terminée (`finished=1`) ou la rouvre.
async fn api_finish(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<FinishForm>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if !csrf_ok(&csrf, &f.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Seulement une liste de son propre espace (pas une liste partagée, pas un modèle).
    let Some(file) = f.path.strip_prefix("~/").filter(|p| !p.is_empty() && !p.contains("..")) else { return StatusCode::FORBIDDEN.into_response() };
    let dir = personal_dir(&st, &who);
    if !dir.join(file).is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(_guard) = st.copies_lock.lock() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    let mut copies = super::copies::Copies::load(&dir);
    copies.set_finished(file, f.finished == "1");
    match copies.save(&dir) {
        Ok(()) if f.back == "1" => Redirect::to(&format!("/l/{}", path_url(&f.path))).into_response(),
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => {
            log::warn!("Liste non marquée terminée : {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

// ─── Recherche ────────────────────────────────────────────────────────────────

/// Nombre maximal de résultats montrés.
const SEARCH_MAX: usize = 50;

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
}

/// Checklists du compte qui correspondent à la recherche (voir `crate::search`), les plus
/// pertinentes d'abord : ses listes, celles partagées avec lui, et les modèles et listes
/// partagées des dossiers où il a un droit. Jamais une liste qu'il ne peut pas voir.
fn search_cards(st: &AppState, who: &str, query: &str) -> Vec<Card> {
    use crate::search::{query_words, score, words, MAX_CONTENT, WEIGHT_CONTENT, WEIGHT_FOLDER, WEIGHT_NAME};
    let q = query_words(query);
    if q.is_empty() {
        return Vec::new();
    }
    let shares = st.shares.read().map(|s| s.clone()).unwrap_or_default();
    let mut cards = my_checklists(st, who);
    // Modèles trouvés : le modèle lui-même (ses listes sont dans « Mes listes »).
    for e in st.store.all_lists(&|p| visible(st, who, p)) {
        if let Some(c) = tree_card(st, who, &shares, &e.path, e.progress) {
            cards.push(c);
        }
    }
    let mut seen = std::collections::HashSet::new();
    cards.retain(|c| seen.insert(c.url.clone()));
    let mine_label = (st.t)("web.my_lists");
    let mut found: Vec<(u32, Card)> = cards
        .into_iter()
        .filter_map(|mut c| {
            let tg = target(st, who, &c.url)?;
            // Dossier montré sous le nom : celui de la liste, ou « Mes listes ».
            let folder = if tg.mine { mine_label.clone() } else { tg.rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default() };
            let mut text = tg.store.read_text(&tg.rel).unwrap_or_default();
            if text.len() > MAX_CONTENT {
                let mut cut = MAX_CONTENT;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
            }
            let (n, f, b) = (words(&c.name), words(&folder), words(&text));
            let s = score(&q, &[(&n, WEIGHT_NAME), (&f, WEIGHT_FOLDER), (&b, WEIGHT_CONTENT)])?;
            if c.sub.is_empty() {
                c.sub = if folder.is_empty() { "/".into() } else { folder };
            }
            Some((s, c))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase())));
    found.into_iter().take(SEARCH_MAX).map(|(_, c)| c).collect()
}

/// Page de résultats : la recherche reprise dans un grand champ, puis les cartes.
async fn search_page(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let t = &st.t;
    let query: String = q.q.chars().take(200).collect();
    let mut body = format!(
        "<h1>{title}</h1><form method=\"get\" action=\"/s\" class=\"search big\" role=\"search\"><input type=\"search\" name=\"q\" value=\"{value}\" maxlength=\"200\" placeholder=\"{ph}\" aria-label=\"{ph}\" autofocus><button type=\"submit\" class=\"primary\">{go}</button></form><p class=\"muted\">{hint}</p>",
        title = esc(&t("web.search")),
        value = esc(&query),
        ph = esc(&t("web.search_placeholder")),
        go = esc(&t("web.search")),
        hint = esc(&t("web.search_hint")),
    );
    if !query.trim().is_empty() {
        let cards = search_cards(&st, &who, &query);
        if cards.is_empty() {
            body.push_str(&format!("<p class=\"msg\">{}</p>", esc(&t("web.search_none").replace("{q}", &query))));
        } else {
            body.push_str(&format!("<p class=\"muted\">{}</p><div class=\"grid\">{}</div>", esc(&t("web.search_count").replace("{n}", &cards.len().to_string())), cards.iter().map(|c| card_html(&st, &who, c)).collect::<String>()));
        }
    }
    Html(page(&st, &t("web.search"), &who, &body, Some(&csrf))).into_response()
}

/// Recherche pour le programme client (mêmes résultats que la page web).
async fn api_search(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let query: String = q.q.chars().take(200).collect();
    let entries = search_cards(&st, &who, &query).iter().map(|c| remote_entry(&st, &who, c)).collect();
    Json(crate::protocol::Search { query, entries }).into_response()
}

/// Contenu d'un dossier (arborescence partagée, ou `~` : espace personnel), selon les droits,
/// avec l'état de chaque checklist pour le compte (comme les cartes des pages).
async fn api_browse(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<PathQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(tg) = target(&st, &who, &q.path) else { return StatusCode::FORBIDDEN.into_response() };
    if !tg.store.is_dir(&tg.rel) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !tg.mine && !tg.rel.is_empty() && !access(&st, &who, &tg).view {
        return StatusCode::FORBIDDEN.into_response();
    }
    let base = if tg.mine { String::new() } else { base_of(&st, &who, &tg.rel) };
    let roots = visible_roots(&st, &who);
    // Accès direct (même règle que la page web) : la racine ne montre que les dossiers de
    // premier niveau du compte.
    if !tg.mine && tg.rel.is_empty() && !roots.iter().any(|r| r.is_empty()) {
        let entries = root_names(&roots).into_iter().map(|(path, name)| crate::protocol::RemoteEntry { path, name, is_dir: true, ..Default::default() }).collect();
        return Json(crate::protocol::Browse { path: String::new(), entries, base, can_create: false }).into_response();
    }
    let shares = st.shares.read().map(|s| s.clone()).unwrap_or_default();
    let copies = copies_of(&st, &who);
    let mut entries = Vec::new();
    for e in tg.store.list_dir(&tg.rel).unwrap_or_default() {
        if e.is_dir {
            let shown = tg.mine || !perms(&st, &who, &e.path).is_empty();
            if shown {
                let path = if tg.mine { format!("~/{}", e.path) } else { e.path.clone() };
                entries.push(crate::protocol::RemoteEntry { path, name: e.name.clone(), is_dir: true, shared: false, mine: tg.mine, progress: None, state: String::new(), sub: String::new(), ..Default::default() });
            }
        } else if tg.mine {
            let c = Card { url: format!("~/{}", e.path), name: mine_name(&copies, &e.path), sub: mine_sub(&st, &copies, &e.path), progress: e.progress, state: CardState::Progress, modified: 0 };
            entries.push(remote_entry(&st, &who, &c));
        } else if let Some(c) = tree_card(&st, &who, &shares, &e.path, e.progress) {
            entries.push(remote_entry(&st, &who, &c));
        }
    }
    // Le client propose « Enregistrer ici » seulement où l'on peut créer (comme la page web).
    let can_create = tg.store.resolve(&tg.rel).is_some_and(|d| d.is_dir()) && (tg.mine || access(&st, &who, &tg).create);
    Json(crate::protocol::Browse { path: tg.url_path(), entries, base, can_create }).into_response()
}

/// Accueil du client : mes checklists (en cours et partagées avec moi).
async fn api_home(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let lists = my_lists(&st, &who);
    Json(crate::protocol::Home {
        // Le programme range lui-même les terminées (champ `finished`).
        mine: lists.progress.iter().chain(&lists.finished).map(|c| remote_entry(&st, &who, c)).collect(),
        shared_with_me: lists.invited.iter().map(|c| remote_entry(&st, &who, c)).collect(),
        shared_by_me: lists.by_me.iter().map(|c| remote_entry(&st, &who, c)).collect(),
        recent: Vec::new(),
    })
    .into_response()
}

/// Une liste : son Markdown, sa version et ce que le compte peut en faire.
async fn api_list(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<PathQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(tg) = target(&st, &who, &q.path) else { return StatusCode::FORBIDDEN.into_response() };
    let a = access(&st, &who, &tg);
    if !a.view {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (Some(text), Some((_, version))) = (tg.store.read_text(&tg.rel), tg.store.read(&tg.rel)) else { return StatusCode::NOT_FOUND.into_response() };
    let url = tg.url_path();
    if !tg.mine {
        if let Ok(mut recent) = st.recent.lock() {
            let list = recent.entry(who.clone()).or_default();
            list.retain(|p| p != &url);
            list.insert(0, url.clone());
            list.truncate(RECENT_MAX);
        }
    }
    let name = if tg.mine { copies_of(&st, &who).display_name(&tg.rel) } else if a.shared { st.shares.read().map(|s| shared_name(&s, &tg.rel)).unwrap_or_default() } else { stem_of(&tg.rel) };
    Json(crate::protocol::ListData { path: url, text, version, shared: a.shared, mine: tg.mine, fill: a.fill, copy: a.copy, name, edit_template: a.edit_template }).into_response()
}

#[derive(serde::Deserialize)]
struct ImageQuery {
    path: String,
    #[serde(default)]
    src: String,
}

/// Image d'une liste (mêmes droits que la liste) : `?path=<liste>&src=.images/<nom>`.
async fn api_image_get(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<ImageQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(tg) = target(&st, &who, &q.path) else { return StatusCode::FORBIDDEN.into_response() };
    if !access(&st, &who, &tg).view {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(file) = tg.store.resolve(&tg.rel) else { return StatusCode::NOT_FOUND.into_response() };
    // Modèle en cours de remplissage : une image ajoutée attend dans son espace personnel
    // (voir `api_image_post`) jusqu'à la création de sa checklist de travail.
    let found = super::images::load(&file, &q.src).or_else(|| (!tg.mine && access(&st, &who, &tg).copy).then(|| super::images::load(&personal_list_place(&st, &who), &q.src)).flatten());
    let Some((data, mime)) = found else { return StatusCode::NOT_FOUND.into_response() };
    let mut res = data.into_response();
    let h = res.headers_mut();
    h.insert("content-type", HeaderValue::from_static(mime));
    // Nom = empreinte du contenu : une image ne change jamais sous le même nom.
    h.insert("cache-control", HeaderValue::from_static("private, max-age=31536000, immutable"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("content-security-policy", HeaderValue::from_static("default-src 'none'; img-src 'self'"));
    res
}

/// Liste à côté de laquelle ranger les images envoyées pour `tg` (droits vérifiés).
/// Modèle qu'on peut utiliser sans le changer : l'image va dans son espace personnel, là où
/// sa checklist de travail sera créée par la première valeur enregistrée (`api_edit`,
/// « moved »). Le modèle ne change jamais ; aucune copie n'est créée ici (le programme et la
/// page web suivent la copie au même moment qu'avant).
fn image_place(st: &AppState, who: &str, tg: &Target) -> Result<std::path::PathBuf, StatusCode> {
    let a = access(st, who, tg);
    if a.fill || a.edit_template {
        tg.store.resolve(&tg.rel).filter(|p| p.is_file()).ok_or(StatusCode::NOT_FOUND)
    } else if a.copy && !tg.mine {
        Ok(personal_list_place(st, who))
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

#[derive(Deserialize)]
struct PartQuery {
    path: String,
    name: String,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    cancel: String,
}

fn part_reply(r: Result<super::images::Part, &'static str>) -> Response {
    match r {
        Ok(super::images::Part::Received(n)) => Json(serde_json::json!({ "received": n })).into_response(),
        Ok(super::images::Part::Done(src)) => Json(serde_json::json!({ "src": src })).into_response(),
        Err("too_big") => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err("format") => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "PNG, JPEG, GIF, WebP").into_response(),
        Err("name") | Err("size") => StatusCode::BAD_REQUEST.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Envoi d'une image par morceaux : où en est l'envoi `name` (reprise après une coupure).
async fn api_image_part_get(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<PartQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(tg) = target(&st, &who, &q.path) else { return StatusCode::FORBIDDEN.into_response() };
    match image_place(&st, &who, &tg) {
        Ok(file) => part_reply(super::images::part_status(&file, &q.name)),
        Err(code) => code.into_response(),
    }
}

/// Envoi d'une image par morceaux : un morceau (corps) à la position `offset`, ou l'abandon
/// (`cancel=1`). Chaque morceau est petit (`images::CHUNK`) : il passe toujours dans le délai
/// d'une requête, et une coupure ne fait perdre que lui.
async fn api_image_part_post(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<PartQuery>, body: axum::body::Bytes) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if !csrf_ok(&csrf, headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(tg) = target(&st, &who, &q.path) else { return StatusCode::FORBIDDEN.into_response() };
    let file = match image_place(&st, &who, &tg) {
        Ok(f) => f,
        Err(code) => return code.into_response(),
    };
    if !q.cancel.is_empty() {
        super::images::part_cancel(&file, &q.name);
        return StatusCode::NO_CONTENT.into_response();
    }
    let (name, offset, total) = (q.name.clone(), q.offset, q.total);
    let r = tokio::task::spawn_blocking(move || super::images::part_append(&file, &name, offset, total, &body)).await.unwrap_or(Err("write"));
    part_reply(r)
}

/// Envoi d'une image pour la liste `?path=` (corps : les octets de l'image). Il faut pouvoir
/// remplir la liste ou en modifier le modèle. Réponse : `{"src": ".images/<nom>"}`.
async fn api_image_post(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<ImageQuery>, body: axum::body::Bytes) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let given = headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !csrf_ok(&csrf, given) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(tg) = target(&st, &who, &q.path) else { return StatusCode::FORBIDDEN.into_response() };
    let file = match image_place(&st, &who, &tg) {
        Ok(f) => f,
        Err(code) => return code.into_response(),
    };
    match super::images::store(&file, &body) {
        Ok(src) => Json(serde_json::json!({ "src": src })).into_response(),
        Err("too_big") => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err("format") => (StatusCode::UNSUPPORTED_MEDIA_TYPE, "PNG, JPEG, GIF, WebP").into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Nettoyage des images plus utilisées, dans tous les dossiers (administrateurs).
async fn api_images_clean(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let given = headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !csrf_ok(&csrf, given) || !super::admin::is_admin(&st, &who) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let st2 = st.clone();
    let done = tokio::task::spawn_blocking(move || clean_all_images(&st2)).await.unwrap_or_default();
    Json(done).into_response()
}

/// Nettoie les dossiers d'images de tous les dossiers partagés et des espaces des comptes.
pub fn clean_all_images(st: &AppState) -> super::images::Cleaned {
    let mut total = super::images::Cleaned::default();
    for root in st.store.roots().into_iter().chain(std::iter::once(st.personal_root.clone())) {
        total += super::images::clean_tree(&root);
    }
    if total.files > 0 {
        log::info!("Images plus utilisées supprimées : {} ({} Ko)", total.files, total.bytes / 1024);
    }
    total
}

// ─── Profils d'écriture de l'assistant (privés : seul le compte connecté y accède) ───

/// Taille maximale d'un profil (texte).
const PROFILE_MAX: usize = 20_000;

/// Colonne de conversation avec l'assistant (page d'une liste) ; le fonctionnement est dans
/// `app.js` (« Assistant »). `restructure` : la liste peut être modifiée (sinon : nouvelle
/// liste seulement). La liste actuelle et son empreinte servent à proposer puis appliquer
/// (enregistrement ordinaire de la structure, refusé si la liste a changé entre-temps).
fn assistant_drawer(st: &AppState, who: &str, url: &str, restructure: bool, current: &str) -> String {
    let t = &st.t;
    let profiles: String = profile_names_of(st, who).iter().map(|n| format!("<option value=\"{0}\">{0}</option>", esc(n))).collect();
    // Textes de l'interface, lus par app.js.
    let keys = [
        "me", "title", "writing", "stop", "proposal", "counts", "apply", "use_new", "reject", "applied", "rejected", "replaced", "revert", "reverted", "no_change", "unchanged", "refine",
        "busy", "right", "no_model", "error", "empty", "draft_title", "spelling_me",
    ];
    let texts: String = keys.iter().map(|k| format!(" data-t-{}=\"{}\"", k.replace('_', "-"), esc(&t(&format!("assistant.{k}"))))).collect();
    format!(
        "<button type=\"button\" class=\"assistant-toggle noprint\" id=\"assistant-toggle\" title=\"{open_help}\">✦ {open}</button>\
         <aside class=\"assistant noprint\" id=\"assistant\" hidden data-path=\"{path}\" data-edit=\"{restructure}\" data-base=\"{base}\"{texts}>\
         <div class=\"assistant-head\"><strong>{title}</strong><span><button type=\"button\" class=\"quiet\" data-clear title=\"{clear}\">🗑</button><button type=\"button\" class=\"quiet\" data-close title=\"{close}\">✕</button></span></div>\
         <div class=\"assistant-opts\"><label><input type=\"radio\" name=\"assistant-task\" value=\"edit\"{edit_on}{edit_dis}> {task_edit}</label> <label><input type=\"radio\" name=\"assistant-task\" value=\"new\"{new_on}> {task_new}</label>\
         <label class=\"assistant-profile\">{profile} <select data-profile><option value=\"\">{profile_no}</option>{profiles}</select></label> <a href=\"/profiles\">{edit_profiles}</a></div>\
         {spell}{ro}<div class=\"assistant-log\" data-log><p class=\"muted\" data-empty>{empty_chat}</p></div>\
         <p class=\"muted assistant-note\" data-note></p>\
         <form class=\"assistant-input\" data-form><textarea rows=\"2\" maxlength=\"1000\" placeholder=\"{hint}\" data-input></textarea><button class=\"primary\">{send}</button></form>\
         <textarea hidden data-md>{md}</textarea></aside>",
        open = esc(&t("assistant.open")),
        open_help = esc(&t("assistant.open_help")),
        path = esc(url),
        base = esc(&super::store::content_hash(current)),
        title = esc(&t("assistant.title")),
        clear = esc(&t("assistant.clear")),
        close = esc(&t("assistant.close")),
        edit_on = if restructure { " checked" } else { "" },
        edit_dis = if restructure { "" } else { " disabled" },
        new_on = if restructure { "" } else { " checked" },
        task_edit = esc(&t("assistant.task_edit")),
        task_new = esc(&t("assistant.task_new")),
        profile = esc(&t("assistant.profile")),
        profile_no = esc(&t("assistant.profile_no")),
        edit_profiles = esc(&t("assistant.edit_profiles")),
        // Orthographe de toute la liste, en un clic (proposition à valider).
        spell = if restructure { format!("<button type=\"button\" data-spelling title=\"{}\">✓ {}</button>", esc(&t("assistant.spelling_help")), esc(&t("assistant.spelling"))) } else { String::new() },
        ro = if restructure { String::new() } else { format!("<p class=\"muted\">{}</p>", esc(&t("assistant.read_only"))) },
        empty_chat = esc(&t("assistant.chat_empty")),
        hint = esc(&t("assistant.hint")),
        send = esc(&t("assistant.send")),
        md = esc(current),
    )
}

/// Dossier des profils du compte : dans son espace personnel, caché (`.profiles`, jamais
/// listé ni ouvert par l'explorateur ni par un autre compte).
fn profiles_dir(st: &AppState, who: &str) -> std::path::PathBuf {
    st.personal_root.join(format!("u_{}", who.to_lowercase())).join(".profiles")
}

pub(super) fn profile_file(st: &AppState, who: &str, name: &str) -> Option<std::path::PathBuf> {
    crate::profile_names::clean_name(name).filter(|n| n == name).map(|n| profiles_dir(st, who).join(format!("{n}.md")))
}

fn profile_names_of(st: &AppState, who: &str) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(profiles_dir(st, who))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("md")))
        .filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().to_string()))
        .collect();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct ProfileForm {
    name: String,
    text: String,
    new: String,
    csrf: String,
}

/// Session et jeton CSRF d'un envoi de formulaire ; `None` : refusé.
fn form_session(st: &AppState, headers: &HeaderMap, csrf_given: &str) -> Option<String> {
    let (who, csrf) = session(st, headers)?;
    csrf_ok(&csrf, csrf_given).then_some(who)
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct ProfilesQuery {
    open: String,
    err: String,
}

/// Page web « Mes profils d'écriture » : mêmes actions que dans le programme (sauf copier
/// vers un poste, qui n'existe pas dans le navigateur). Privée : le compte connecté seulement.
async fn profiles_page(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<ProfilesQuery>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let t = &st.t;
    let names = profile_names_of(&st, &who);
    let open = names.iter().find(|n| **n == q.open).cloned();
    let hidden = |op: &str| format!("<input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"op\" value=\"{op}\">", esc(&csrf));
    let mut body = format!("<h1>{}</h1><p class=\"help\">{}</p>", esc(&t("profiles.title")), esc(&t("profiles.help")));
    if !q.err.is_empty() {
        let code: String = q.err.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        body.push_str(&format!("<p class=\"msg error\">{}</p>", esc(&t(&format!("profiles.err_{code}")))));
    }
    body.push_str("<div class=\"profiles\"><aside><ul class=\"plist\">");
    for n in &names {
        let cls = if Some(n) == open.as_ref() { " class=\"on\"" } else { "" };
        body.push_str(&format!("<li{cls}><a href=\"/profiles?open={}\">{}</a></li>", crate::remote::enc(n), esc(n)));
    }
    if names.is_empty() {
        body.push_str(&format!("<li class=\"empty\">{}</li>", esc(&t("profiles.empty"))));
    }
    body.push_str(&format!(
        "</ul><form method=\"post\" action=\"/profiles\">{h}<input name=\"name\" maxlength=\"60\" required placeholder=\"{ph}\"><button>{go}</button></form></aside><section>",
        h = hidden("new"),
        ph = esc(&t("profiles.name")),
        go = esc(&t("profiles.new")),
    ));
    match open {
        Some(n) => {
            let text = profile_file(&st, &who, &n).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
            body.push_str(&format!(
                "<form method=\"post\" action=\"/profiles\" class=\"pedit\">{h}<input type=\"hidden\" name=\"name\" value=\"{n}\">\
                 <textarea name=\"text\" rows=\"16\" maxlength=\"20000\" placeholder=\"{ph}\">{text}</textarea><button>{save}</button></form>\
                 <p class=\"help\">{vars}</p>\
                 <form method=\"post\" action=\"/profiles\" class=\"inline\">{hr}<input type=\"hidden\" name=\"name\" value=\"{n}\"><input name=\"new\" maxlength=\"60\" required value=\"{n}\"><button>{rename}</button></form>\
                 <form method=\"post\" action=\"/profiles\" class=\"inline\" onsubmit=\"return confirm(this.dataset.q)\" data-q=\"{q}\">{hd}<input type=\"hidden\" name=\"name\" value=\"{n}\"><button class=\"danger\">{delete}</button></form>",
                h = hidden("save"),
                hr = hidden("rename"),
                hd = hidden("delete"),
                n = esc(&n),
                ph = esc(&t("profiles.hint")),
                text = esc(&text),
                save = esc(&t("profiles.save")),
                vars = esc(&t("profiles.vars")),
                rename = esc(&t("profiles.rename")),
                q = esc(&t("profiles.delete_confirm")),
                delete = esc(&t("profiles.delete")),
            ));
        }
        None => body.push_str(&format!("<p class=\"help\">{}</p>", esc(&t("profiles.pick")))),
    }
    body.push_str(&format!("</section></div><p class=\"help\">{}</p>", esc(&t("profiles.private"))));
    Html(page(&st, &t("profiles.title"), &who, &body, Some(&csrf))).into_response()
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct ProfilesForm {
    op: String,
    name: String,
    new: String,
    text: String,
    csrf: String,
}

async fn profiles_form(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<ProfilesForm>) -> Response {
    let Some(who) = form_session(&st, &headers, &f.csrf) else { return forbidden(&st) };
    let back = |name: &str, err: &str| Redirect::to(&format!("/profiles?open={}&err={err}", crate::remote::enc(name))).into_response();
    match f.op.as_str() {
        "new" => {
            let Some(name) = crate::profile_names::clean_name(&f.name) else { return back("", "name") };
            let name = crate::profile_names::unique_name(&name, &profile_names_of(&st, &who));
            let Some(file) = profile_file(&st, &who, &name) else { return back("", "name") };
            match std::fs::create_dir_all(profiles_dir(&st, &who)).and_then(|_| crate::document::write_atomic(&file, "")) {
                Ok(()) => back(&name, ""),
                Err(_) => back("", "write"),
            }
        }
        "save" => {
            let Some(file) = profile_file(&st, &who, &f.name) else { return back("", "name") };
            if f.text.len() > PROFILE_MAX {
                return back(&f.name, "too_long");
            }
            match crate::document::write_atomic(&file, &f.text) {
                Ok(()) => back(&f.name, ""),
                Err(_) => back(&f.name, "write"),
            }
        }
        "rename" => {
            let Some(new) = crate::profile_names::clean_name(&f.new) else { return back(&f.name, "name") };
            let (Some(from), Some(to)) = (profile_file(&st, &who, &f.name), profile_file(&st, &who, &new)) else { return back(&f.name, "name") };
            if !f.name.eq_ignore_ascii_case(&new) && profile_names_of(&st, &who).iter().any(|n| n.eq_ignore_ascii_case(&new)) {
                return back(&f.name, "taken");
            }
            match std::fs::rename(from, to) {
                Ok(()) => back(&new, ""),
                Err(_) => back(&f.name, "write"),
            }
        }
        "delete" => {
            if let Some(file) = profile_file(&st, &who, &f.name) {
                let _ = std::fs::remove_file(file);
            }
            back("", "")
        }
        _ => back("", "name"),
    }
}

async fn api_profiles(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    Json(serde_json::json!({ "names": profile_names_of(&st, &who) })).into_response()
}

async fn api_profile_get(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<ProfileForm>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(file) = profile_file(&st, &who, &q.name) else { return StatusCode::BAD_REQUEST.into_response() };
    match std::fs::read_to_string(file) {
        Ok(text) => Json(serde_json::json!({ "name": q.name, "text": text })).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn api_profile_save(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<ProfileForm>) -> Response {
    let Some(who) = form_session(&st, &headers, &f.csrf) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(file) = profile_file(&st, &who, &f.name) else { return StatusCode::BAD_REQUEST.into_response() };
    if f.text.len() > PROFILE_MAX {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let written = std::fs::create_dir_all(profiles_dir(&st, &who)).and_then(|_| crate::document::write_atomic(&file, &f.text));
    match written {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn api_profile_rename(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<ProfileForm>) -> Response {
    let Some(who) = form_session(&st, &headers, &f.csrf) else { return StatusCode::FORBIDDEN.into_response() };
    let (Some(from), Some(to)) = (profile_file(&st, &who, &f.name), profile_file(&st, &who, &f.new)) else { return StatusCode::BAD_REQUEST.into_response() };
    if !f.name.eq_ignore_ascii_case(&f.new) && profile_names_of(&st, &who).iter().any(|n| n.eq_ignore_ascii_case(&f.new)) {
        return StatusCode::CONFLICT.into_response();
    }
    match std::fs::rename(from, to) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn api_profile_delete(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<ProfileForm>) -> Response {
    let Some(who) = form_session(&st, &headers, &f.csrf) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(file) = profile_file(&st, &who, &f.name) else { return StatusCode::BAD_REQUEST.into_response() };
    match std::fs::remove_file(file) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Événements en direct (Server-Sent Events) d'une liste : modifications faites par les autres.
async fn events(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<EventsQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Some(tg) = target(&st, &who, &q.path) else { return StatusCode::FORBIDDEN.into_response() };
    if !access(&st, &who, &tg).view {
        return StatusCode::FORBIDDEN.into_response();
    }
    use tokio_stream::StreamExt;
    let key = tg.key(&who);
    let stream = tokio_stream::wrappers::BroadcastStream::new(st.changes.subscribe()).filter_map(move |c| match c {
        Ok(c) if c.key == key => Some(Ok::<_, std::convert::Infallible>(SseEvent::default().json_data(&c).unwrap_or_default())),
        _ => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_fields_get_their_tools() {
        let t = |k: &str| k.to_string();
        assert_eq!(field_tools(FieldInput::Text, true, &t), "");
        assert!(field_tools(FieldInput::Date, true, &t).contains("class=\"cal-pick\""));
        let open = field_tools(FieldInput::password(), true, &t);
        assert!(open.contains("ftool gen") && !open.contains("gen\" title=\"field.generate\" disabled") && !open.contains("locked"));
        let locked = field_tools(FieldInput::Password { locked: true, gen: crate::model::PwGen::default() }, true, &t);
        assert!(locked.contains("field.generate\" disabled") && locked.contains("ftool locked"), "{locked}");
    }

    use crate::model::{ChoiceStatus, TaskStatus};

    #[test]
    fn states_keep_the_kind_of_box() {
        let task = ItemKind::Task(TaskStatus::Todo);
        assert_eq!(parse_state(task, "done"), Some(ItemKind::Task(TaskStatus::Done)));
        assert_eq!(parse_state(task, "ok"), None);
        assert_eq!(parse_state(ItemKind::Choice(ChoiceStatus::Todo), "nok"), Some(ItemKind::Choice(ChoiceStatus::Nok)));
        assert_eq!(parse_state(ItemKind::Field, "done"), None);
        assert_eq!(parse_state(task, "<script>"), None);
    }

    #[test]
    fn dates_and_urls() {
        assert_eq!(format_date(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_date(1_764_633_600), "2025-12-02 00:00 UTC");
        assert_eq!(path_url("Clients/A B/é.md"), "Clients/A%20B/%C3%A9%2Emd");
        assert_eq!(path_url("~/audit.md"), "~/audit%2Emd");
    }

    #[test]
    fn csrf_must_match() {
        assert!(csrf_ok("abc", "abc"));
        assert!(!csrf_ok("abc", "abd") && !csrf_ok("abc", ""));
    }
}


// ─── Administration (comptes administrateurs) ────────────────────────────────
//
// Mêmes opérations pour le client (`/api/admin`, JSON) et pour la page web (`/admin`,
// formulaires) : voir `super::admin`.

async fn api_admin_view(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if !super::admin::is_admin(&st, &who) {
        return StatusCode::FORBIDDEN.into_response();
    }
    Json(super::admin::view(&st)).into_response()
}

async fn api_admin(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Json(op): Json<crate::protocol::AdminOp>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let given = headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !csrf_ok(&csrf, given) || !super::admin::is_admin(&st, &who) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let reply = match super::admin::apply(&st, &who, op) {
        Ok(()) => crate::protocol::AdminReply { error: None, view: Some(super::admin::view(&st)) },
        Err(code) => crate::protocol::AdminReply { error: Some(code.to_string()), view: None },
    };
    Json(reply).into_response()
}

/// Champs des formulaires de la page web (une opération par formulaire). Les droits cochés
/// arrivent un par un (`right_read=on`…).
#[derive(Deserialize, Default)]
#[serde(default)]
struct AdminForm {
    csrf: String,
    op: String,
    name: String,
    password: String,
    admin: String,
    new_name: String,
    account: String,
    group: String,
    member: String,
    subject: String,
    is_group: String,
    folder: String,
    parent: String,
    right_read: String,
    right_use: String,
    right_collaborate: String,
    right_create: String,
    right_edit_templates: String,
    right_manage: String,
}

impl AdminForm {
    fn op(self) -> Option<crate::protocol::AdminOp> {
        use crate::protocol::AdminOp as O;
        let on = |v: &str| !v.is_empty();
        Some(match self.op.as_str() {
            "create_account" => O::CreateAccount { name: self.name, password: self.password, admin: on(&self.admin) },
            "set_password" => O::SetPassword { name: self.name, password: self.password },
            "set_admin" => O::SetAdmin { name: self.name, admin: self.admin == "1" },
            "set_assistant" => O::SetAssistant { name: self.name, assistant: self.admin == "1" },
            "assistant_model" => O::AssistantModel { install: self.admin == "1" },
            "assistant_compute" => O::AssistantCompute {
                compute: match self.admin.as_str() {
                    "cpu" => crate::protocol::Compute::Cpu,
                    "gpu" => crate::protocol::Compute::Gpu,
                    _ => crate::protocol::Compute::Auto,
                },
            },
            "rename_account" => O::RenameAccount { name: self.name, new_name: self.new_name },
            "delete_account" => O::DeleteAccount { name: self.name },
            "create_group" => O::CreateGroup { name: self.name },
            "rename_group" => O::RenameGroup { name: self.name, new_name: self.new_name },
            "delete_group" => O::DeleteGroup { name: self.name },
            "set_member" => O::SetMember { account: self.account, group: self.group, member: self.member == "1" },
            "set_rights" | "add_rights" => {
                let picked: Vec<String> = [
                    ("read", &self.right_read),
                    ("use", &self.right_use),
                    ("collaborate", &self.right_collaborate),
                    ("create", &self.right_create),
                    ("edit_templates", &self.right_edit_templates),
                    ("manage", &self.right_manage),
                ]
                .iter()
                .filter(|(_, v)| on(v))
                .map(|(k, _)| k.to_string())
                .collect();
                O::SetRights { group: self.is_group == "1", subject: self.subject, folder: self.folder, rights: picked }
            }
            "mkdir" => O::Mkdir { parent: self.parent, name: self.name },
            _ => return None,
        })
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AdminQuery {
    ok: String,
    err: String,
    /// Nettoyage des images : fichiers supprimés, place libérée (Ko).
    n: u64,
    kb: u64,
}

async fn admin_form(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<AdminForm>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    if !csrf_ok(&csrf, &f.csrf) || !super::admin::is_admin(&st, &who) {
        return forbidden(&st);
    }
    // Nettoyage des images plus utilisées (toutes les listes du serveur).
    if f.op == "clean_images" {
        let st2 = st.clone();
        let done = tokio::task::spawn_blocking(move || clean_all_images(&st2)).await.unwrap_or_default();
        return Redirect::to(&format!("/admin?ok=images&n={}&kb={}", done.files, done.bytes / 1024)).into_response();
    }
    let add = f.op == "add_rights";
    let Some(mut op) = f.op() else { return Redirect::to("/admin?err=unknown").into_response() };
    // « Donner » ajoute aux droits déjà présents sur ce dossier (comme le client).
    if let (true, crate::protocol::AdminOp::SetRights { group, subject, folder, rights }) = (add, &mut op) {
        let view = super::admin::view(&st);
        let current = if *group { view.groups.iter().find(|g| g.name.eq_ignore_ascii_case(subject)).map(|g| g.rights.clone()) } else { view.accounts.iter().find(|a| a.name.eq_ignore_ascii_case(subject)).map(|a| a.rights.clone()) };
        let folder_n = super::accounts::norm_folder(folder);
        for r in current.and_then(|c| c.get(&folder_n).cloned()).unwrap_or_default() {
            if !rights.contains(&r) {
                rights.push(r);
            }
        }
        if rights.is_empty() {
            return Redirect::to("/admin").into_response();
        }
    }
    match super::admin::apply(&st, &who, op) {
        Ok(()) => Redirect::to("/admin?ok=1").into_response(),
        Err(code) => Redirect::to(&format!("/admin?err={code}")).into_response(),
    }
}

async fn admin_page(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<AdminQuery>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    if !super::admin::is_admin(&st, &who) {
        return forbidden(&st);
    }
    let t = &st.t;
    let view = super::admin::view(&st);
    let hidden = |op: &str| format!("<input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"op\" value=\"{op}\">", esc(&csrf));
    let field = |name: &str, value: &str| format!("<input type=\"hidden\" name=\"{name}\" value=\"{}\">", esc(value));
    let folder_options = |selected: &str| -> String {
        std::iter::once(String::new()).chain(view.folders.iter().cloned()).map(|f| {
            let label = if f.is_empty() { t("admin.root") } else { f.clone() };
            format!("<option value=\"{}\"{}>{}</option>", esc(&f), if f == selected { " selected" } else { "" }, esc(&label))
        }).collect()
    };
    let right_label = |r: &str| t(&format!("right.{r}"));
    let rules_html = |is_group: bool, subject: &str, rules: &crate::protocol::AdminRules| -> String {
        let mut out = String::from("<div class=\"rules\">");
        for (folder, rights) in rules {
            let place = if folder.is_empty() { t("admin.root") } else { folder.clone() };
            out.push_str(&format!(
                "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{s}{g}{f}<strong>{place}</strong> <span class=\"muted\">{rights}</span> <button>{remove}</button></form>",
                h = hidden("set_rights"),
                s = field("subject", subject),
                g = field("is_group", if is_group { "1" } else { "0" }),
                f = field("folder", folder),
                place = esc(&place),
                rights = esc(&rights.iter().map(|r| right_label(r)).collect::<Vec<_>>().join(", ")),
                remove = esc(&t("admin.remove")),
            ));
        }
        let boxes: String = view.rights.iter().map(|r| format!("<label class=\"pick\" title=\"{help}\"><input type=\"checkbox\" name=\"right_{r}\"> {label}</label>", help = esc(&t(&format!("right.{r}_help"))), label = esc(&right_label(r)))).collect();
        out.push_str(&format!(
            "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{s}{g}<span class=\"muted\">{give_on}</span> <select name=\"folder\">{opts}</select> {boxes} <button>{give}</button></form></div>",
            h = hidden("add_rights"),
            s = field("subject", subject),
            g = field("is_group", if is_group { "1" } else { "0" }),
            give_on = esc(&t("admin.add_rights")),
            opts = folder_options(""),
            give = esc(&t("admin.give")),
        ));
        out
    };
    let delete_form = |op: &str, name: &str| format!(
        "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{n}<label class=\"pick\"><input type=\"checkbox\" required> {check}</label><button class=\"danger\">{del}</button></form>",
        h = hidden(op),
        n = field("name", name),
        check = esc(&t("admin.confirm_check")),
        del = esc(&t("admin.delete")),
    );

    let mut body = format!("<h1>{}</h1><p class=\"muted\">{}</p>", esc(&t("admin.title")), esc(&t("admin.intro")));
    if !q.err.is_empty() {
        let code = q.err.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>();
        let text = if code == "password" { t("admin.err_password").replace("{n}", &view.min_password.to_string()) } else { t(&format!("admin.err_{code}")) };
        body.push_str(&format!("<p class=\"msg error\">{}</p>", esc(&text)));
    } else if q.ok == "images" {
        let text = t("images.cleaned").replace("{n}", &q.n.to_string()).replace("{kb}", &q.kb.to_string());
        body.push_str(&format!("<p class=\"msg\">{}</p>", esc(&text)));
    } else if !q.ok.is_empty() {
        body.push_str(&format!("<p class=\"msg\">{}</p>", esc(&t("admin.saved"))));
    }

    // Comptes.
    body.push_str(&format!("<h2>{}</h2><div class=\"admin-list\">", esc(&t("admin.accounts"))));
    for a in &view.accounts {
        let me = a.name.eq_ignore_ascii_case(&who);
        body.push_str(&format!("<section class=\"card admin\"><div class=\"title\"><strong>{}</strong>{}{}</div>", esc(&a.name), if a.admin { format!(" <span class=\"badge mine\">{}</span>", esc(&t("admin.is_admin"))) } else { String::new() }, if me { format!(" <span class=\"muted\">{}</span>", esc(&t("admin.you"))) } else { String::new() }));
        body.push_str(&format!(
            "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{n}{v}<button>{label}</button></form>",
            h = hidden("set_admin"),
            n = field("name", &a.name),
            v = field("admin", if a.admin { "0" } else { "1" }),
            label = esc(&t(if a.admin { "admin.unmake_admin" } else { "admin.make_admin" })),
        ));
        // Droit « Assistant depuis le web » (toujours là pour un administrateur).
        if a.admin {
            body.push_str(&format!("<p class=\"row muted\">{}</p>", esc(&t("assistant.right_admin"))));
        } else {
            body.push_str(&format!(
                "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{n}{v}<span class=\"muted\">{state}</span> <button title=\"{help}\">{label}</button></form>",
                h = hidden("set_assistant"),
                n = field("name", &a.name),
                v = field("admin", if a.assistant { "0" } else { "1" }),
                state = esc(&t(if a.assistant { "assistant.right_on" } else { "assistant.right_off" })),
                help = esc(&t("assistant.right_help")),
                label = esc(&t(if a.assistant { "assistant.right_remove" } else { "assistant.right_give" })),
            ));
        }
        body.push_str(&format!(
            "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{n}<input type=\"password\" name=\"password\" autocomplete=\"new-password\" minlength=\"{min}\" required placeholder=\"{ph}\"> <button>{label}</button></form>",
            h = hidden("set_password"),
            n = field("name", &a.name),
            min = view.min_password,
            ph = esc(&t("admin.new_password")),
            label = esc(&t("admin.change_password")),
        ));
        body.push_str(&format!(
            "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{n}<input name=\"new_name\" maxlength=\"64\" required placeholder=\"{ph}\"> <button>{label}</button></form>",
            h = hidden("rename_account"),
            n = field("name", &a.name),
            ph = esc(&t("admin.new_name")),
            label = esc(&t("admin.rename")),
        ));
        if !view.groups.is_empty() {
            body.push_str(&format!("<div class=\"row\"><span class=\"muted\">{}</span>", esc(&t("admin.member_of"))));
            for g in &view.groups {
                let member = a.groups.iter().any(|n| n.eq_ignore_ascii_case(&g.name));
                body.push_str(&format!(
                    "<form method=\"post\" action=\"/admin\" class=\"inline\">{h}{acc}{grp}{m}<button class=\"{cls}\">{label}</button></form>",
                    h = hidden("set_member"),
                    acc = field("account", &a.name),
                    grp = field("group", &g.name),
                    m = field("member", if member { "0" } else { "1" }),
                    cls = if member { "primary" } else { "" },
                    label = esc(&g.name),
                ));
            }
            body.push_str("</div>");
        }
        if a.admin {
            body.push_str(&format!("<p class=\"muted\">{}</p>", esc(&t("admin.admin_all"))));
        } else {
            body.push_str(&rules_html(false, &a.name, &a.rights));
        }
        if !me {
            body.push_str(&delete_form("delete_account", &a.name));
        }
        body.push_str("</section>");
    }
    body.push_str(&format!(
        "<section class=\"card admin\"><strong>{title}</strong><form method=\"post\" action=\"/admin\" class=\"row\">{h}<input name=\"name\" maxlength=\"64\" required placeholder=\"{name}\"> <input type=\"password\" name=\"password\" autocomplete=\"new-password\" minlength=\"{min}\" required placeholder=\"{pw}\"> <label class=\"pick\"><input type=\"checkbox\" name=\"admin\"> {admin}</label><button class=\"primary\">{create}</button></form></section></div>",
        title = esc(&t("admin.new_account")),
        h = hidden("create_account"),
        name = esc(&t("admin.name")),
        min = view.min_password,
        pw = esc(&t("admin.password_hint").replace("{n}", &view.min_password.to_string())),
        admin = esc(&t("admin.is_admin")),
        create = esc(&t("admin.create")),
    ));

    // Groupes.
    body.push_str(&format!("<h2>{}</h2><div class=\"admin-list\">", esc(&t("admin.groups"))));
    for g in &view.groups {
        let members = view.accounts.iter().filter(|a| a.groups.iter().any(|n| n.eq_ignore_ascii_case(&g.name))).count();
        body.push_str(&format!("<section class=\"card admin\"><div class=\"title\"><strong>{}</strong> <span class=\"muted\">{}</span></div>", esc(&g.name), esc(&t("admin.members").replace("{n}", &members.to_string()))));
        body.push_str(&format!(
            "<form method=\"post\" action=\"/admin\" class=\"row\">{h}{n}<input name=\"new_name\" maxlength=\"64\" required placeholder=\"{ph}\"> <button>{label}</button></form>",
            h = hidden("rename_group"),
            n = field("name", &g.name),
            ph = esc(&t("admin.new_name")),
            label = esc(&t("admin.rename")),
        ));
        body.push_str(&rules_html(true, &g.name, &g.rights));
        body.push_str(&delete_form("delete_group", &g.name));
        body.push_str("</section>");
    }
    body.push_str(&format!(
        "<section class=\"card admin\"><form method=\"post\" action=\"/admin\" class=\"row\">{h}<input name=\"name\" maxlength=\"64\" required placeholder=\"{ph}\"> <button>{create}</button></form></section></div>",
        h = hidden("create_group"),
        ph = esc(&t("admin.new_group")),
        create = esc(&t("admin.create")),
    ));

    // Dossiers.
    body.push_str(&format!(
        "<h2>{title}</h2><section class=\"card admin\"><p class=\"muted\">{help}</p><form method=\"post\" action=\"/admin\" class=\"row\">{h}<span class=\"muted\">{parent}</span> <select name=\"parent\">{opts}</select> <input name=\"name\" maxlength=\"120\" required placeholder=\"{ph}\"> <button>{create}</button></form></section>",
        title = esc(&t("admin.folders")),
        help = esc(&t("admin.folders_help")),
        h = hidden("mkdir"),
        parent = esc(&t("admin.parent")),
        opts = folder_options(""),
        ph = esc(&t("admin.folder_name")),
        create = esc(&t("admin.create_folder")),
    ));
    // Modèle de l'assistant sur le serveur : état, téléchargement, suppression.
    if let Some(m) = &view.assistant {
        let mb = format!("{:.0}", m.size as f64 / 1_048_576.0);
        let state = match (m.downloading, m.installed) {
            (Some((done, total)), _) => t("assistant.model_downloading").replace("{pct}", &format!("{}", done * 100 / total.max(1))),
            (None, true) => t("assistant.model_installed"),
            (None, false) => t("assistant.model_missing").replace("{mb}", &mb),
        };
        let button = match (m.downloading, m.installed) {
            (Some(_), _) => String::new(),
            (None, true) => format!("<form method=\"post\" action=\"/admin\" class=\"inline\" onsubmit=\"return confirm(this.dataset.q)\" data-q=\"{q}\">{h}{v}<button class=\"danger\">{l}</button></form>", q = esc(&t("assistant.model_remove_confirm")), h = hidden("assistant_model"), v = field("admin", "0"), l = esc(&t("assistant.model_remove"))),
            (None, false) => format!("<form method=\"post\" action=\"/admin\" class=\"inline\">{h}{v}<button class=\"primary\">{l}</button></form>", h = hidden("assistant_model"), v = field("admin", "1"), l = esc(&t("assistant.model_download").replace("{mb}", &mb))),
        };
        let error = if m.error.is_empty() { String::new() } else { format!("<p class=\"msg error\">{}</p>", esc(&m.error)) };
        // Pendant le téléchargement, la page se recharge d'elle-même pour suivre la progression.
        let refresh = if m.downloading.is_some() { "<meta http-equiv=\"refresh\" content=\"5\">" } else { "" };
        // « Calcul de l'IA » du serveur et cartes graphiques vues.
        use crate::protocol::Compute;
        let choice = |c: Compute, v: &str, key: &str| {
            let on = m.compute == c;
            format!(
                "<form method=\"post\" action=\"/admin\" class=\"inline\">{h}{f}<button{cls} title=\"{help}\">{l}</button></form>",
                h = hidden("assistant_compute"),
                f = field("admin", v),
                cls = if on { " class=\"primary\" disabled" } else { "" },
                help = esc(&t(&format!("{key}_help"))),
                l = esc(&t(key)),
            )
        };
        let cards: String = if m.devices.is_empty() {
            format!("<p class=\"muted\">{}</p>", esc(&t("assistant.compute_no_card")))
        } else {
            m.devices.iter().map(|(n, integ)| format!("<p class=\"muted\">{} — {}</p>", esc(n), esc(&t(if *integ { "assistant.compute_integrated" } else { "assistant.compute_dedicated" })))).collect()
        };
        let place = match m.place.as_str() {
            "" => String::new(),
            "cpu" => format!("<p class=\"muted\">{}</p>", esc(&t("assistant.compute_ran_cpu"))),
            name => format!("<p class=\"muted\">{}</p>", esc(&t("assistant.compute_ran_gpu").replace("{name}", name))),
        };
        let compute_html = format!(
            "<h3>{title}</h3><div class=\"row\">{a}{c}{g}</div>{cards}{place}",
            title = esc(&t("assistant.compute_title")),
            a = choice(Compute::Auto, "auto", "assistant.compute_auto"),
            c = choice(Compute::Cpu, "cpu", "assistant.compute_cpu"),
            g = choice(Compute::Gpu, "gpu", "assistant.compute_gpu"),
        );
        body.push_str(&format!(
            "<section id=\"assistant-model\">{refresh}<h2>{title}</h2><p class=\"help\">{help}</p><p><strong>{state}</strong></p>{error}{button}{compute_html}</section>",
            title = esc(&t("assistant.model_title")),
            help = esc(&t("assistant.model_help")),
            state = esc(&state),
        ));
    }
    // Images jointes : supprimer celles qu'aucune liste n'utilise plus (aussi fait chaque nuit).
    body.push_str(&format!(
        "<section><h2>{title}</h2><p class=\"help\">{help}</p><form method=\"post\" action=\"/admin\">{h}<button type=\"submit\">{go}</button></form></section>",
        title = esc(&t("images.admin_title")),
        help = esc(&t("images.admin_help")),
        h = hidden("clean_images"),
        go = esc(&t("images.admin_clean")),
    ));
    Html(page(&st, &t("admin.title"), &who, &body, Some(&csrf))).into_response()
}
