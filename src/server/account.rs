//! Espace compte de la vue web (standard des serveurs Rusty Suite, voir `rusty_server::profile`,
//! `totp` et `notify`) : page « Mon compte » (e-mail, image de profil, mot de passe, double
//! authentification, réglages des notifications), second pas de connexion par code
//! temporaire, cloche de notifications et envoi des notifications.

use super::web::{csrf_ok, esc, forbidden, page, session, to_login, AppState, COOKIE};
use axum::extract::{Form, Multipart, Path as UrlPath, Query, State as AxState};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Json;
use rusty_server::notify::Notifications;
use rusty_server::profile::Profiles;
use serde::Deserialize;
use std::sync::Arc;

/// Types de notifications de ce programme (réglables dans « Mon compte »).
pub const KINDS: [&str; 2] = ["share", "admin"];
/// Durée de validité du second pas de connexion (secondes).
const PENDING_SECS: u64 = 300;

// ─── Notifications ──────────────────────────────────────────────────────────

/// Envoie une notification à un compte (si ce type n'est pas coupé dans son profil).
pub fn notify(st: &AppState, account: &str, kind: &str, text: &str, link: &str) {
    let wanted = st.profiles.read().map(|p| p.get(account).wants(kind)).unwrap_or(true);
    let Ok(mut notes) = st.notes.lock() else { return };
    if notes.push(account, kind, text, link, rusty_server::totp::now(), wanted).is_some() {
        if let Err(e) = notes.save(&st.data_dir) {
            log::warn!("Notifications non enregistrées : {e}");
        }
    }
}

/// Comptes nommés par un partage (comptes et membres des groupes), sans `except`.
pub fn audience_accounts(st: &AppState, a: &super::shares::Audience, except: &str) -> Vec<String> {
    let acc = st.accounts.read().map(|x| x.clone()).unwrap_or_default();
    let mut out: Vec<String> = a.accounts.clone();
    for g in &a.groups {
        out.extend(acc.accounts.iter().filter(|x| x.groups.iter().any(|n| n.eq_ignore_ascii_case(g))).map(|x| x.name.clone()));
    }
    out.retain(|n| !n.eq_ignore_ascii_case(except));
    out.sort_by_key(|n| n.to_lowercase());
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out
}

pub async fn api_notifications(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let feed = st.notes.lock().map(|n| n.feed(&who)).unwrap_or_default();
    Json(feed).into_response()
}

#[derive(Deserialize)]
pub struct ReadReq {
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    all: bool,
}

pub async fn api_notifications_read(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Json(r): Json<ReadReq>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if !csrf_ok(&csrf, headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Ok(mut n) = st.notes.lock() {
        n.mark_read(&who, if r.all { None } else { r.id });
        let _ = n.save(&st.data_dir);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Profils et notifications relus après un changement fait sur le disque (renommage ou
/// suppression d'un compte, voir `offboard`).
pub fn reload(st: &AppState) {
    if let Ok(mut p) = st.profiles.write() {
        *p = Profiles::load(&st.data_dir);
    }
    if let Ok(mut n) = st.notes.lock() {
        *n = Notifications::load(&st.data_dir);
    }
}

// ─── Connexion en deux étapes ───────────────────────────────────────────────

/// Mot de passe accepté : si la double authentification est active, la session n'est créée
/// qu'après le code (page du second pas, jeton de 5 minutes). Sinon, `None`.
pub fn second_step(st: &AppState, who: &str) -> Option<Response> {
    st.profiles.read().ok()?.get(who).totp.as_ref()?;
    let token = rusty_server::auth::random_token();
    if let Ok(mut p) = st.pending_logins.lock() {
        let now = rusty_server::totp::now();
        p.retain(|_, (_, at)| now.saturating_sub(*at) < PENDING_SECS);
        p.insert(token.clone(), (who.to_string(), now));
    }
    Some(Html(totp_html(st, &token, None)).into_response())
}

fn totp_html(st: &AppState, token: &str, error: Option<&str>) -> String {
    let t = &st.t;
    let err = error.map(|e| format!("<p class=\"error\" role=\"alert\">{}</p>", esc(e))).unwrap_or_default();
    let body = format!(
        "<form method=\"post\" action=\"/login/code\" autocomplete=\"off\" class=\"card login\"><img class=\"login-logo\" src=\"/static/logo.svg\" alt=\"\"><h1>{title}</h1>{err}<p class=\"muted\">{help}</p>\
         <input type=\"hidden\" name=\"token\" value=\"{token}\"><label for=\"code\">{code}</label>\
         <input id=\"code\" name=\"code\" inputmode=\"numeric\" autocomplete=\"one-time-code\" pattern=\"[0-9 ]{{6,7}}\" maxlength=\"7\" required autofocus>\
         <button type=\"submit\" class=\"primary\">{go}</button></form>",
        title = esc(&t("web.totp_title")),
        help = esc(&t("web.totp_help")),
        code = esc(&t("web.totp_code")),
        go = esc(&t("web.login_button")),
        token = esc(token),
    );
    page(st, &t("web.totp_title"), "", &body, None)
}

#[derive(Deserialize)]
pub struct CodeForm {
    token: String,
    code: String,
}

pub async fn login_code(AxState(st): AxState<Arc<AppState>>, axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>, Form(f): Form<CodeForm>) -> Response {
    let ip = addr.ip();
    if st.sessions.locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, Html(totp_html(&st, &f.token, Some(&(st.t)("web.locked"))))).into_response();
    }
    let now = rusty_server::totp::now();
    let who = st.pending_logins.lock().ok().and_then(|p| p.get(&f.token).filter(|(_, at)| now.saturating_sub(*at) < PENDING_SECS).map(|(w, _)| w.clone()));
    let Some(who) = who else { return to_login() };
    let accepted = st.profiles.write().ok().and_then(|mut profiles| {
        let p = profiles.get(&who);
        let step = rusty_server::totp::verify(p.totp.as_deref()?, &f.code, now, p.totp_last)?;
        profiles.update(&who, |x| x.totp_last = Some(step));
        let _ = profiles.save(&st.data_dir);
        Some(())
    });
    if accepted.is_none() {
        st.sessions.failed(ip);
        crate::activity!(st, "Code de double authentification refusé depuis {ip}");
        return (StatusCode::UNAUTHORIZED, Html(totp_html(&st, &f.token, Some(&(st.t)("web.totp_failed"))))).into_response();
    }
    if let Ok(mut p) = st.pending_logins.lock() {
        p.remove(&f.token);
    }
    st.sessions.succeeded(ip);
    crate::activity!(st, "Connexion de {who} depuis {ip} (double authentification)");
    let (token, _) = st.sessions.create(who);
    let mut res = Redirect::to("/").into_response();
    if let Ok(v) = HeaderValue::from_str(&rusty_server::web::session_cookie(COOKIE, &token, st.https)) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

// ─── Page « Mon compte » ────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AccountQuery {
    ok: String,
    err: String,
    /// Mise en route de la double authentification : secret proposé, à confirmer par un code.
    setup: String,
}

/// Code QR (SVG) de l'adresse `otpauth://`, à scanner avec le téléphone.
fn qr_svg(data: &str) -> String {
    qrcode::QrCode::new(data.as_bytes()).map(|c| c.render::<qrcode::render::svg::Color>().min_dimensions(180, 180).quiet_zone(true).build()).unwrap_or_default()
}

pub async fn account_page(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<AccountQuery>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let t = &st.t;
    let profile = st.profiles.read().map(|p| p.get(&who)).unwrap_or_default();
    let has_avatar = Profiles::avatar(&st.data_dir, &who).is_some();
    let hidden = |op: &str| format!("<input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"op\" value=\"{op}\">", esc(&csrf));
    let mut body = format!("<h1>{}</h1><p class=\"muted\">{}</p>", esc(&t("account.title")), esc(&t("account.intro")));
    if !q.err.is_empty() {
        let code: String = q.err.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        body.push_str(&format!("<p class=\"msg error\">{}</p>", esc(&t(&format!("account.err_{code}")))));
    } else if !q.ok.is_empty() {
        body.push_str(&format!("<p class=\"msg\">{}</p>", esc(&t("account.saved"))));
    }
    // Image de profil.
    let img = if has_avatar { format!("<img class=\"avatar big\" src=\"/account/avatar/{}\" alt=\"\">", rusty_server::web::enc(&who)) } else { String::new() };
    body.push_str(&format!(
        "<section class=\"card admin\"><strong>{title}</strong><div class=\"row\">{img}<span class=\"muted\">{help}</span></div>\
         <form method=\"post\" action=\"/account/avatar\" enctype=\"multipart/form-data\" class=\"row\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><input type=\"file\" name=\"image\" accept=\"image/png,image/jpeg,image/webp\" required> <button>{send}</button></form>{remove}</section>",
        title = esc(&t("account.avatar")),
        help = esc(&t("account.avatar_help")),
        csrf = esc(&csrf),
        send = esc(&t("account.save")),
        remove = if has_avatar { format!("<form method=\"post\" action=\"/account\" class=\"row\">{}<button>{}</button></form>", hidden("avatar_remove"), esc(&t("account.avatar_remove"))) } else { String::new() },
    ));
    // E-mail.
    body.push_str(&format!(
        "<section class=\"card admin\"><strong>{title}</strong><form method=\"post\" action=\"/account\" class=\"row\">{h}<input type=\"email\" name=\"email\" value=\"{v}\" maxlength=\"254\" placeholder=\"{ph}\"> <button>{save}</button></form><span class=\"muted\">{help}</span></section>",
        title = esc(&t("account.email")),
        h = hidden("email"),
        v = esc(&profile.email),
        ph = esc(&t("account.email")),
        save = esc(&t("account.save")),
        help = esc(&t("account.email_help")),
    ));
    // Mot de passe.
    body.push_str(&format!(
        "<section class=\"card admin\"><strong>{title}</strong><form method=\"post\" action=\"/account\" class=\"row\">{h}\
         <input type=\"password\" name=\"current\" autocomplete=\"current-password\" required placeholder=\"{cur}\"> <input type=\"password\" name=\"password\" autocomplete=\"new-password\" minlength=\"{min}\" required placeholder=\"{new}\"> <button>{save}</button></form></section>",
        title = esc(&t("account.password")),
        h = hidden("password"),
        cur = esc(&t("account.password_current")),
        new = esc(&t("account.password_new").replace("{n}", &rusty_server::auth::MIN_PASSWORD.to_string())),
        min = rusty_server::auth::MIN_PASSWORD,
        save = esc(&t("account.save")),
    ));
    // Double authentification.
    let totp = if profile.totp.is_some() {
        format!(
            "<p class=\"msg\">{on}</p><form method=\"post\" action=\"/account\" class=\"row\">{h}<input name=\"code\" inputmode=\"numeric\" autocomplete=\"one-time-code\" maxlength=\"7\" required placeholder=\"{code}\"> <button class=\"danger\">{off}</button></form>",
            on = esc(&t("account.totp_on_text")),
            h = hidden("totp_off"),
            code = esc(&t("account.totp_code")),
            off = esc(&t("account.totp_disable")),
        )
    } else if rusty_server::totp::base32_decode(&q.setup).is_some_and(|b| b.len() == 20) {
        let uri = rusty_server::totp::otpauth_uri("Rusty Checklist", &who, &q.setup);
        format!(
            "<p class=\"muted\">{scan}</p><div class=\"qr\">{qr}</div><p class=\"muted\">{secret_label} <code>{secret}</code></p>\
             <form method=\"post\" action=\"/account\" class=\"row\">{h}<input type=\"hidden\" name=\"secret\" value=\"{secret}\"><input name=\"code\" inputmode=\"numeric\" autocomplete=\"one-time-code\" maxlength=\"7\" required placeholder=\"{code}\"> <button class=\"primary\">{enable}</button></form>",
            scan = esc(&t("account.totp_scan")),
            qr = qr_svg(&uri),
            secret_label = esc(&t("account.totp_secret")),
            secret = esc(&q.setup),
            h = hidden("totp_on"),
            code = esc(&t("account.totp_code")),
            enable = esc(&t("account.totp_enable")),
        )
    } else {
        format!(
            "<p class=\"muted\">{off}</p><a class=\"button\" href=\"/account?setup={secret}#totp\">{enable}</a>",
            off = esc(&t("account.totp_off_text")),
            secret = rusty_server::totp::new_secret(),
            enable = esc(&t("account.totp_enable")),
        )
    };
    body.push_str(&format!("<section class=\"card admin\" id=\"totp\"><strong>{}</strong>{totp}</section>", esc(&t("account.totp"))));
    // Notifications : types reçus.
    let boxes: String = KINDS
        .iter()
        .map(|k| format!("<label class=\"pick\"><input type=\"checkbox\" name=\"kind_{k}\"{c}> {l}</label>", c = if profile.wants(k) { " checked" } else { "" }, l = esc(&t(&format!("account.kind_{k}")))))
        .collect();
    body.push_str(&format!(
        "<section class=\"card admin\" id=\"notifications\"><strong>{title}</strong><form method=\"post\" action=\"/account\" class=\"row\">{h}{boxes} <button>{save}</button></form></section>",
        title = esc(&t("account.notifications")),
        h = hidden("notify"),
        save = esc(&t("account.save")),
    ));
    Html(page(&st, &t("account.title"), &who, &body, Some(&csrf))).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AccountForm {
    csrf: String,
    op: String,
    email: String,
    current: String,
    password: String,
    secret: String,
    code: String,
    kind_share: String,
    kind_admin: String,
}

pub async fn account_form(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Form(f): Form<AccountForm>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    if !csrf_ok(&csrf, &f.csrf) {
        return forbidden(&st);
    }
    let result: Result<(), &str> = (|| {
        match f.op.as_str() {
            "email" => {
                if !rusty_server::profile::valid_email(&f.email) {
                    return Err("email");
                }
                save_profile(&st, &who, |p| p.email = f.email.trim().to_string())
            }
            "password" => {
                let mut acc = st.accounts.write().map_err(|_| "io")?;
                acc.login(&who, &f.current).ok_or("password_current")?;
                acc.set_password(&who, &f.password).map_err(|_| "password")?;
                acc.save(&st.data_dir).map_err(|_| "io")?;
                crate::activity!(st, "{who} a changé son mot de passe");
                Ok(())
            }
            "totp_on" => {
                let now = rusty_server::totp::now();
                let step = rusty_server::totp::verify(&f.secret, &f.code, now, None).ok_or("code")?;
                crate::activity!(st, "{who} a activé la double authentification");
                save_profile(&st, &who, |p| {
                    p.totp = Some(f.secret.trim().to_string());
                    p.totp_last = Some(step);
                })
            }
            "totp_off" => {
                let p = st.profiles.read().map(|p| p.get(&who)).unwrap_or_default();
                let secret = p.totp.ok_or("code")?;
                rusty_server::totp::verify(&secret, &f.code, rusty_server::totp::now(), p.totp_last).ok_or("code")?;
                crate::activity!(st, "{who} a désactivé la double authentification");
                save_profile(&st, &who, |p| {
                    p.totp = None;
                    p.totp_last = None;
                })
            }
            "notify" => save_profile(&st, &who, |p| {
                p.set_wanted("share", !f.kind_share.is_empty());
                p.set_wanted("admin", !f.kind_admin.is_empty());
            }),
            "avatar_remove" => {
                Profiles::clear_avatar(&st.data_dir, &who);
                Ok(())
            }
            _ => Err("io"),
        }
    })();
    match result {
        Ok(()) => Redirect::to("/account?ok=1").into_response(),
        Err(code) => Redirect::to(&format!("/account?err={code}")).into_response(),
    }
}

fn save_profile(st: &AppState, who: &str, f: impl FnOnce(&mut rusty_server::profile::Profile)) -> Result<(), &'static str> {
    let mut p = st.profiles.write().map_err(|_| "io")?;
    p.update(who, f);
    p.save(&st.data_dir).map_err(|_| "io")
}

pub async fn avatar_upload(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, mut form: Multipart) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return to_login() };
    let (mut token, mut image) = (String::new(), Vec::new());
    while let Ok(Some(field)) = form.next_field().await {
        match field.name() {
            Some("csrf") => token = field.text().await.unwrap_or_default(),
            Some("image") => image = field.bytes().await.map(|b| b.to_vec()).unwrap_or_default(),
            _ => {}
        }
    }
    if !csrf_ok(&csrf, &token) {
        return forbidden(&st);
    }
    match Profiles::set_avatar(&st.data_dir, &who, &image) {
        Ok(()) => Redirect::to("/account?ok=1").into_response(),
        Err(_) => Redirect::to("/account?err=avatar").into_response(),
    }
}

/// Image de profil d'un compte (pour toute personne connectée : elle s'affiche à côté du nom).
pub async fn avatar(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, UrlPath(name): UrlPath<String>) -> Response {
    if session(&st, &headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match Profiles::avatar(&st.data_dir, &name).and_then(|(p, ext)| std::fs::read(p).ok().map(|b| (b, ext))) {
        Some((bytes, ext)) => ([(header::CONTENT_TYPE, rusty_server::profile::image_mime(ext)), (header::CACHE_CONTROL, "private, max-age=300")], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
