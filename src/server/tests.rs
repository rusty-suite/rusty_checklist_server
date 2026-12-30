//! Tests de la vue web, requêtes envoyées directement au routeur (sans réseau) : connexion,
//! droits, jeton anti-CSRF, échappement, chemins, modifications, création, modèles et
//! copies personnelles, listes partagées, dossiers montés.

use super::accounts::{Accounts, Perms, Right};
use super::store::{Mount, Store};
use super::web::{router, AppState};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use tower::ServiceExt;

/// Nom par défaut d'une checklist de travail créée aujourd'hui depuis le modèle `template`.
fn working(template: &str) -> String {
    super::web::working_name(template, &chrono::Local::now().format("%Y-%m-%d").to_string())
}

struct Fixture {
    app: axum::Router,
    state: Arc<AppState>,
    root: std::path::PathBuf,
    data: std::path::PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("rcl_web_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Clients")).unwrap();
    std::fs::create_dir_all(root.join("Interne")).unwrap();
    std::fs::write(root.join("Clients/audit.md"), "# Audit <script>alert(1)</script>\n- [ ] Vérifier <b>tout</b>\n- (OK) Sauvegarde\n").unwrap();
    std::fs::write(root.join("Interne/secret.md"), "# Secret\n- [ ] x\n").unwrap();
    std::fs::write(root.join("Clients/visite.md"), "# Visite\n- [ ] Accueil\n").unwrap();
    // Second dossier monté dans un dossier virtuel « Technique ».
    let extra = root.with_extension("audits");
    let _ = std::fs::remove_dir_all(&extra);
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::write(extra.join("reseau.md"), "# Réseau\n- [ ] Pare-feu\n").unwrap();
    let data = root.with_extension("data");
    let _ = std::fs::remove_dir_all(&data);
    let mut acc = Accounts::default();
    acc.set_password("alice", "mot-de-passe-long").unwrap();
    acc.set_password("lecteur", "mot-de-passe-long").unwrap();
    acc.set_password("chef", "mot-de-passe-long").unwrap();
    acc.set_password("bob", "mot-de-passe-long").unwrap();
    acc.accounts[0].rights.insert("Clients".into(), Perms::up_to(Right::Collaborate));
    acc.accounts[0].rights.insert("Technique".into(), Perms::up_to(Right::Use));
    acc.accounts[1].rights.insert("Clients".into(), Perms::up_to(Right::Read));
    acc.accounts[2].rights.insert("Clients".into(), Perms::up_to(Right::EditTemplates));
    acc.accounts[3].rights.insert("".into(), Perms::up_to(Right::Use));
    // « audit » est une liste partagée ; « visite » reste un modèle.
    let mut shares = super::shares::Shares::default();
    shares.set("Clients/audit.md", true);
    let mounts = [Mount { at: String::new(), path: root.clone() }, Mount { at: "Technique/Audits".into(), path: extra }];
    let state = Arc::new(AppState {
        accounts: Arc::new(RwLock::new(acc)),
        store: Arc::new(Store::with_mounts(&mounts)),
        shares: RwLock::new(shares),
        history: super::history::History::new(&data),
        data_dir: data.clone(),
        personal_root: data.join("personal"),
        personal: Default::default(),
        copies_lock: Default::default(),
        sessions: Default::default(),
        changes: tokio::sync::broadcast::channel(16).0,
        https: true,
        recent: Default::default(),
        profiles: Default::default(),
        notes: Default::default(),
        pending_logins: Default::default(),
        web_tickets: Default::default(),
        activity: super::activity::Activity::new(&data),
        printers: vec!["Imprimante partagée".into()],
        t: Arc::new(|k: &str| k.to_string()),
    });
    Fixture { app: router(state.clone()), state, root, data }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir_all(&self.data);
        let _ = std::fs::remove_dir_all(self.root.with_extension("audits"));
    }
}

/// Fichier (identifiant caché) de la copie personnelle d'un modèle, d'après l'index.
fn my_copy(f: &Fixture, user: &str, source: &str) -> String {
    let dir = f.data.join("personal").join(format!("u_{user}"));
    super::copies::Copies::load(&dir).of_source(&dir, source).expect("copie")
}

fn get(path: &str, cookie: &str) -> Request<Body> {
    // Noms lisibles des fichiers (espaces, accents) : encodés comme le ferait un navigateur.
    let encoded: String = path.chars().map(|c| if c.is_ascii_graphic() { c.to_string() } else { c.to_string().bytes().map(|b| format!("%{b:02X}")).collect() }).collect();
    Request::get(encoded).header(header::COOKIE, cookie).body(Body::empty()).unwrap()
}

fn form(path: &str, cookie: &str, body: &str) -> Request<Body> {
    Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").header(header::COOKIE, cookie).body(Body::from(body.to_string())).unwrap()
}

fn addr() -> ConnectInfo<SocketAddr> {
    ConnectInfo("192.168.1.50:50000".parse().unwrap())
}

async fn call(app: &axum::Router, mut req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    req.extensions_mut().insert(addr());
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, headers, String::from_utf8_lossy(&bytes).into_owned())
}

/// Connexion : renvoie le cookie de session et le jeton CSRF (lu dans la page d'accueil).
async fn login(app: &axum::Router, name: &str) -> (String, String) {
    let req = Request::post("/login")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("username={name}&password=mot-de-passe-long")))
        .unwrap();
    let (status, headers, _) = call(app, req).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let (_, _, home) = call(app, Request::get("/").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    let csrf = home.split("name=\"csrf\" content=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    (cookie, csrf)
}

fn edit(cookie: &str, csrf: Option<&str>, body: &str) -> Request<Body> {
    let mut b = Request::post("/api/edit").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie);
    if let Some(c) = csrf {
        b = b.header("x-csrf", c);
    }
    b.body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn login_returns_to_the_asked_page_and_the_program_opens_the_web_signed_in() {
    let f = fixture("retour");
    // Formulaire : la page demandée y est, la connexion y ramène ; cookie Lax.
    let (_, _, page) = call(&f.app, Request::get("/login?next=%2Fl%2FClients%2Faudit.md").body(Body::empty()).unwrap()).await;
    assert!(page.contains("name=\"next\" value=\"/l/Clients/audit.md\""), "{page}");
    let req = Request::post("/login").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from("username=alice&password=mot-de-passe-long&next=%2Fl%2FClients%2Faudit.md")).unwrap();
    let (status, headers, _) = call(&f.app, req).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/l/Clients/audit.md");
    assert!(headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().contains("SameSite=Lax"));
    // Adresse d'un autre site : jamais suivie.
    for evil in ["https%3A%2F%2Fevil.example", "%2F%2Fevil.example", "%2F%5Cevil.example", "%2Flogin"] {
        let req = Request::post("/login").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(format!("username=alice&password=mot-de-passe-long&next={evil}"))).unwrap();
        let (_, headers, _) = call(&f.app, req).await;
        assert_eq!(headers.get(header::LOCATION).unwrap(), "/", "{evil}");
    }
    // Programme connecté : ticket (jeton CSRF exigé), puis /sso ouvre la session web.
    let (cookie, csrf) = login(&f.app, "alice").await;
    let ticket_req = |c: &str| Request::post("/api/web_ticket").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").header(header::COOKIE, &cookie).body(Body::from(format!("csrf={c}"))).unwrap();
    let (status, _, _) = call(&f.app, ticket_req("faux")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, body) = call(&f.app, ticket_req(&csrf)).await;
    assert_eq!(status, StatusCode::OK);
    let ticket: crate::protocol::WebTicket = serde_json::from_str(&body).unwrap();
    let sso = format!("/sso?t={}&next=%2Fl%2FClients%2Faudit.md", ticket.ticket);
    let (status, headers, page) = call(&f.app, Request::get(&sso).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("url=/l/Clients/audit.md"), "{page}");
    let web = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    assert_ne!(web, cookie, "session web distincte de celle du programme");
    let (status, _, _) = call(&f.app, Request::get("/l/Clients/audit.md").header(header::COOKIE, &web).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    // Usage unique : le même ticket renvoie vers la connexion (qui ramènera à la page).
    let (status, headers, _) = call(&f.app, Request::get(&sso).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/login?next=%2Fl%2FClients%2Faudit%2Emd");
    // Sans session : pas de ticket.
    let (status, _, _) = call(&f.app, Request::post("/api/web_ticket").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from("csrf=x")).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pages_require_login_and_security_headers() {
    let f = fixture("login");
    let (status, headers, _) = call(&f.app, Request::get("/l/Clients/audit.md").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // La page demandée est gardée pour y revenir après la connexion.
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/login?next=%2Fl%2FClients%2Faudit%2Emd");
    let (_, headers, _) = call(&f.app, Request::get("/login").body(Body::empty()).unwrap()).await;
    assert!(headers.get("content-security-policy").unwrap().to_str().unwrap().contains("script-src 'self'"));
    assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
    // Mauvais mot de passe : refusé.
    let bad = Request::post("/login").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from("name=alice&password=faux")).unwrap();
    let (status, _, page) = call(&f.app, bad).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Ancien nom de champ (« name ») accepté, nom gardé après l'échec, champs reconnus des
    // gestionnaires de mots de passe.
    assert!(page.contains("value=\"alice\""), "{page}");
    assert!(page.contains("id=\"username\" name=\"username\"") && page.contains("autocomplete=\"username\""));
    assert!(page.contains("id=\"password\" name=\"password\" type=\"password\" autocomplete=\"current-password\""));
    assert!(page.contains("for=\"username\"") && page.contains("for=\"password\""));
    let _ = std::fs::remove_dir_all(&f.root);
}

#[tokio::test]
async fn list_is_escaped_and_rights_are_enforced() {
    let f = fixture("rights");
    let (cookie, _) = login(&f.app, "alice").await;
    let (status, headers, page) = call(&f.app, Request::get("/l/Clients/audit.md").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::SET_COOKIE).is_none());
    assert!(!page.contains("<script>alert") && page.contains("&lt;script&gt;"));
    assert!(!page.contains("<b>tout</b>"));
    // Dossier sans droit, chemin hors du dossier : refusés.
    assert_eq!(call(&f.app, Request::get("/l/Interne/secret.md").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, Request::get("/l/..%2F..%2Fsecret.md").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await.0, StatusCode::FORBIDDEN);
    // Le résumé ne montre que les listes accessibles.
    let (_, _, summary) = call(&f.app, Request::get("/summary").header(header::COOKIE, &cookie).body(Body::empty()).unwrap()).await;
    assert!(summary.contains("audit") && !summary.contains("secret"));
    let _ = std::fs::remove_dir_all(&f.root);
}

#[tokio::test]
async fn images_follow_list_rights_and_only_safe_formats_are_stored() {
    let f = fixture("images");
    let (cookie, csrf) = login(&f.app, "alice").await;
    let png = b"\x89PNG\r\n\x1a\nimage-de-test".to_vec();
    let post = |body: Vec<u8>, csrf: Option<&str>, cookie: &str| {
        let mut b = Request::post("/api/image?path=Clients/audit.md").header(header::COOKIE, cookie);
        if let Some(c) = csrf {
            b = b.header("x-csrf", c);
        }
        b.body(Body::from(body)).unwrap()
    };
    assert_eq!(call(&f.app, post(png.clone(), None, &cookie)).await.0, StatusCode::FORBIDDEN, "sans jeton CSRF");
    let (status, _, json) = call(&f.app, post(png.clone(), Some(&csrf), &cookie)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let src = json.split("\"src\":\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    assert!(src.starts_with(".images/") && f.root.join("Clients").join(&src).is_file());
    assert_eq!(call(&f.app, post(b"<svg onload=alert(1)>".to_vec(), Some(&csrf), &cookie)).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE, "SVG refusé");
    // Relue avec les droits de la liste, type sûr, jamais un autre chemin.
    let url = format!("/api/image?path=Clients/audit.md&src={}", src.replace('/', "%2F"));
    let (status, headers, _) = call(&f.app, get(&url, &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/png");
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(call(&f.app, get("/api/image?path=Clients/audit.md&src=..%2Fvisite.md", &cookie)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&f.app, get("/api/image?path=Interne/secret.md&src=.images%2Fx.png", &cookie)).await.0, StatusCode::FORBIDDEN, "dossier sans droit");
    // Lecture seule : peut voir, pas envoyer.
    let (rc, rcsrf) = login(&f.app, "lecteur").await;
    assert_eq!(call(&f.app, get(&url, &rc)).await.0, StatusCode::OK);
    assert_eq!(call(&f.app, post(png, Some(&rcsrf), &rc)).await.0, StatusCode::FORBIDDEN);
    // Une ligne d'images s'affiche en galerie dans la page.
    let text = std::fs::read_to_string(f.root.join("Clients/audit.md")).unwrap();
    std::fs::write(f.root.join("Clients/audit.md"), format!("{text}![Tableau]({src})\n")).unwrap();
    let (_, _, page) = call(&f.app, get("/l/Clients/audit.md", &cookie)).await;
    assert!(page.contains("class=\"gallery\"") && page.contains("Tableau"), "galerie dans la page");
    // Plus utilisée par aucune liste : retirée au nettoyage.
    std::fs::write(f.root.join("Clients/audit.md"), text).unwrap();
    assert_eq!(super::web::clean_all_images(&f.state).files, 1);
    let _ = std::fs::remove_dir_all(&f.root);
}

#[tokio::test]
async fn images_on_a_template_go_to_the_new_working_list_with_its_images() {
    let f = fixture("images_modele");
    // Modèle avec une image fixe et un champ « images à joindre ».
    let png = b"\x89PNG\r\n\x1a\nimage-du-modele".to_vec();
    let fixed = super::images::store(&f.root.join("Clients/visite.md"), &png).unwrap();
    std::fs::write(f.root.join("Clients/visite.md"), format!("# Visite\n- [ ] Accueil\n![Plan]({fixed})\n- Photos {{}} <!-- images -->\n")).unwrap();
    let (cookie, csrf) = login(&f.app, "alice").await;
    // Envoi d'une image sur le modèle (droit « Utiliser ») : accepté, rangée dans l'espace
    // personnel ; le modèle ne change pas et aucune copie n'est créée par l'envoi.
    let photo = b"\x89PNG\r\n\x1a\nphoto-de-alice".to_vec();
    let req = Request::post("/api/image?path=Clients/visite.md").header(header::COOKIE, &cookie).header("x-csrf", &csrf).body(Body::from(photo)).unwrap();
    let (status, _, json) = call(&f.app, req).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let src = json.split("\"src\":\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let personal = f.data.join("personal/u_alice");
    assert!(personal.join(&src).is_file(), "photo dans l'espace personnel");
    assert!(!f.root.join("Clients").join(&src).exists(), "le modèle ne change pas");
    // Aperçu sur la page du modèle avant la création de la copie.
    let img = |p: &str| format!("/api/image?path={p}&src={}", src.replace('/', "%2F"));
    assert_eq!(call(&f.app, get(&img("Clients/visite.md"), &cookie)).await.0, StatusCode::OK, "aperçu sur le modèle");
    let (bob, _) = login(&f.app, "lecteur").await;
    assert_eq!(call(&f.app, get(&img("Clients/visite.md"), &bob)).await.0, StatusCode::NOT_FOUND, "jamais l'espace d'un autre compte");
    // La valeur du champ crée la checklist de travail (comme toute première modification).
    let body = format!(r#"{{"path":"Clients/visite.md","line":3,"note":"![photo]({src})"}}"#);
    let (status, _, json) = call(&f.app, edit(&cookie, Some(&csrf), &body)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    assert!(json.contains(&format!("\"moved\":\"~/{copy}\"")), "{json}");
    // L'image fixe du modèle a été copiée avec lui ; la photo et le plan sont lisibles.
    assert!(personal.join(&fixed).is_file(), "image du modèle copiée avec la liste");
    let (_, _, page) = call(&f.app, get(&format!("/l/~/{copy}"), &cookie)).await;
    assert!(page.contains(&format!("data-src=\"{src}\"")) && page.contains("photo"), "vignette et nom dans la page");
    assert_eq!(call(&f.app, get(&img(&format!("~/{copy}")), &cookie)).await.0, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&f.root);
}

#[tokio::test]
async fn a_phone_photo_of_several_megabytes_is_accepted() {
    let f = fixture("grande_photo");
    let (cookie, csrf) = login(&f.app, "alice").await;
    // Photo de téléphone : plusieurs Mo (en-tête JPEG puis contenu).
    let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpg.resize(4 * 1024 * 1024, 0x55);
    let req = Request::post("/api/image?path=Clients/audit.md").header(header::COOKIE, &cookie).header("x-csrf", &csrf).body(Body::from(jpg)).unwrap();
    let (status, _, json) = call(&f.app, req).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let _ = std::fs::remove_dir_all(&f.root);
}

#[tokio::test]
async fn writing_profiles_are_private_to_each_account() {
    let f = fixture("profils");
    let (alice, acsrf) = login(&f.app, "alice").await;
    let save = |cookie: &str, body: String| form("/api/profile", cookie, &body);
    assert_eq!(call(&f.app, save(&alice, "name=Visite&text=Phrases+courtes&csrf=faux".into())).await.0, StatusCode::FORBIDDEN, "jeton CSRF");
    assert_eq!(call(&f.app, save(&alice, format!("name=Visite&text=Phrases+courtes&csrf={acsrf}"))).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(&f.app, save(&alice, format!("name=..%2Fevasion&text=x&csrf={acsrf}"))).await.0, StatusCode::BAD_REQUEST, "nom dangereux");
    let (_, _, list) = call(&f.app, get("/api/profiles", &alice)).await;
    assert!(list.contains("Visite"), "{list}");
    let (_, _, one) = call(&f.app, get("/api/profile?name=Visite", &alice)).await;
    assert!(one.contains("Phrases courtes"), "{one}");
    // Un autre compte ne voit rien et ne peut rien lire.
    let (bob, _) = login(&f.app, "bob").await;
    let (_, _, other) = call(&f.app, get("/api/profiles", &bob)).await;
    assert!(!other.contains("Visite"), "{other}");
    assert_eq!(call(&f.app, get("/api/profile?name=Visite", &bob)).await.0, StatusCode::NOT_FOUND);
    // Renommer : nom pris refusé ; supprimer.
    call(&f.app, save(&alice, format!("name=Audit&text=x&csrf={acsrf}"))).await;
    assert_eq!(call(&f.app, form("/api/profile/rename", &alice, &format!("name=Audit&new=visite&csrf={acsrf}"))).await.0, StatusCode::CONFLICT);
    assert_eq!(call(&f.app, form("/api/profile/rename", &alice, &format!("name=Audit&new=Audits&csrf={acsrf}"))).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(&f.app, form("/api/profile/delete", &alice, &format!("name=Audits&csrf={acsrf}"))).await.0, StatusCode::NO_CONTENT);
    let (_, _, list) = call(&f.app, get("/api/profiles", &alice)).await;
    assert!(!list.contains("Audits"), "{list}");
    let _ = std::fs::remove_dir_all(&f.root);
}

#[tokio::test]
async fn web_assistant_needs_its_right_and_the_model() {
    let f = fixture("assistant");
    let (alice, acsrf) = login(&f.app, "alice").await;
    let start = |cookie: &str, csrf: &str| Request::post("/api/assistant").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie).header("x-csrf", csrf).body(Body::from(r#"{"task":"new","request":"visite"}"#)).unwrap();
    // Sans le droit : refusé, et la page renvoie vers le programme.
    let (_, _, status) = call(&f.app, get("/api/assistant/status", &alice)).await;
    assert!(status.contains("\"allowed\":false"), "{status}");
    let (code, _, body) = call(&f.app, start(&alice, &acsrf)).await;
    assert_eq!((code, body.as_str()), (StatusCode::FORBIDDEN, r#"{"error":"right"}"#));
    assert_eq!(call(&f.app, start(&alice, "faux")).await.0, StatusCode::FORBIDDEN, "jeton CSRF");
    let (_, _, page) = call(&f.app, get("/l/Clients/audit.md", &alice)).await;
    assert!(!page.contains("id=\"assistant\""), "pas de conversation sans droit");
    // Droit donné par l'administration (même opération que le programme) ; modèle absent.
    super::admin::apply(&f.state, "admin", crate::protocol::AdminOp::SetAssistant { name: "alice".into(), assistant: true }).unwrap();
    let (_, _, status) = call(&f.app, get("/api/assistant/status", &alice)).await;
    assert!(status.contains("\"allowed\":true") && status.contains("\"installed\":false"), "{status}");
    let (code, _, body) = call(&f.app, start(&alice, &acsrf)).await;
    assert_eq!((code, body.as_str()), (StatusCode::PRECONDITION_FAILED, r#"{"error":"no_model"}"#));
    // Vue d'administration : droit et état du modèle transmis au programme.
    let view = super::admin::view(&f.state);
    assert!(view.accounts.iter().any(|a| a.name == "alice" && a.assistant));
    assert!(view.assistant.is_some_and(|m| !m.installed && m.size > 1_000_000_000));
    // Rédaction d'un autre compte : introuvable.
    let (bob, _) = login(&f.app, "bob").await;
    assert_eq!(call(&f.app, get("/api/assistant/job?id=x", &bob)).await.0, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&f.root);
}

/// Essai réel par l'API web : rédaction d'une modification avec le modèle déjà téléchargé
/// (`RC_MODEL_DATA`, voir le test du même nom dans checklist_core ; liens physiques, pas de
/// copie). `cargo test --release -- --ignored real_model`.
#[tokio::test]
#[ignore]
async fn web_assistant_real_model_proposes_a_diff() {
    let f = fixture("assistant_reel");
    let src = crate::llm_model::dir(std::path::Path::new(&std::env::var("RC_MODEL_DATA").expect("RC_MODEL_DATA")));
    let dst = crate::llm_model::dir(&f.data);
    std::fs::create_dir_all(&dst).unwrap();
    for file in crate::llm_model::FILES {
        std::fs::hard_link(src.join(file.name), dst.join(file.name)).unwrap();
    }
    super::admin::apply(&f.state, "admin", crate::protocol::AdminOp::SetAssistant { name: "alice".into(), assistant: true }).unwrap();
    let (alice, acsrf) = login(&f.app, "alice").await;
    let body = serde_json::json!({ "task": "edit", "request": "Ajoute une tâche : prendre des photos du tableau", "base": "# Visite\n- [x] Accueil\n- [ ] Contrôler le tableau\n" }).to_string();
    let req = Request::post("/api/assistant").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &alice).header("x-csrf", &acsrf).body(Body::from(body)).unwrap();
    let (code, _, started) = call(&f.app, req).await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let id = serde_json::from_str::<serde_json::Value>(&started).unwrap()["id"].as_str().unwrap().to_string();
    let (_, _, page) = call(&f.app, get("/l/Clients/audit.md", &alice)).await;
    assert!(page.contains("id=\"assistant\""), "conversation proposée avec le droit et le modèle");
    let done = loop {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let (_, _, j) = call(&f.app, get(&format!("/api/assistant/job?id={id}"), &alice)).await;
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        if v["state"] != "writing" {
            break v;
        }
    };
    eprintln!("{done:#}");
    assert_eq!(done["state"], "done");
    let md = done["md"].as_str().unwrap();
    assert!(md.contains("- [Validé] Accueil"), "état gardé : {md}");
    assert!(done["changes"].as_array().unwrap().iter().any(|c| c["op"] == "added"), "différence : {done}");
    let _ = std::fs::remove_dir_all(&f.root);
    let _ = std::fs::remove_dir_all(&f.data);
}

#[tokio::test]
async fn edits_need_csrf_and_fill_right() {
    let f = fixture("edit");
    let (cookie, csrf) = login(&f.app, "alice").await;
    let body = r#"{"path":"Clients/audit.md","line":1,"state":"done","note":"fait <i>ok</i>"}"#;
    assert_eq!(call(&f.app, edit(&cookie, None, body)).await.0, StatusCode::FORBIDDEN, "sans jeton");
    assert_eq!(call(&f.app, edit(&cookie, Some("faux"), body)).await.0, StatusCode::FORBIDDEN, "mauvais jeton");
    let (status, _, json) = call(&f.app, edit(&cookie, Some(&csrf), body)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json.contains("\"state\":\"done\""));
    let text = std::fs::read_to_string(f.root.join("Clients/audit.md")).unwrap();
    assert!(text.contains("- [Validé] Vérifier <b>tout</b> {fait <i>ok</i>}"), "{text}");
    // Ligne qui n'est pas une case : raison claire (liste changée).
    let (status, _, json) = call(&f.app, edit(&cookie, Some(&csrf), r#"{"path":"Clients/audit.md","line":0,"state":"done"}"#)).await;
    assert_eq!((status, json.as_str()), (StatusCode::CONFLICT, r#"{"error":"changed"}"#));
    // Un état d'un autre type de case est refusé.
    let wrong = r#"{"path":"Clients/audit.md","line":1,"state":"nok"}"#;
    assert_eq!(call(&f.app, edit(&cookie, Some(&csrf), wrong)).await.0, StatusCode::BAD_REQUEST);
    // Lecture seule : modification refusée.
    let (rc, rcsrf) = login(&f.app, "lecteur").await;
    assert_eq!(call(&f.app, edit(&rc, Some(&rcsrf), body)).await.0, StatusCode::FORBIDDEN);
    let _ = std::fs::remove_dir_all(&f.root);
}

#[tokio::test]
async fn creation_needs_edit_right() {
    let f = fixture("create");
    let (cookie, csrf) = login(&f.app, "alice").await;
    let form = |csrf: &str| {
        Request::post("/api/mklist")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, &cookie)
            .body(Body::from(format!("csrf={csrf}&parent=Clients&name=Rapport")))
            .unwrap()
    };
    // Alice peut remplir mais pas créer.
    assert_eq!(call(&f.app, form(&csrf)).await.0, StatusCode::FORBIDDEN);
    assert!(!f.root.join("Clients/Rapport.md").exists());
    let _ = std::fs::remove_dir_all(&f.root);
}

/// Vrai serveur HTTPS sur ce poste, interrogé avec curl (lancé à la main :
/// `cargo test live_https_server -- --ignored`).
#[test]
#[ignore]
fn live_https_server() {
    let dir = std::env::temp_dir().join(format!("rcl_live_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("listes")).unwrap();
    let settings = super::ServerSettings { root: dir.join("listes"), mounts: vec![], port: 18445, machine_name: "rcl-test".into(), extra_names: vec![], announce: false, auto_start: false, activity: Default::default(), printers: vec![], personal_dir: Default::default(), hidden_folders: vec![], loopback_only: true };
    let server = super::Server::start(&settings, &dir, Arc::new(RwLock::new(Accounts::default())), Arc::new(|k: &str| k.to_string())).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let out = std::process::Command::new("curl").args(["-sk", "-D", "-", "https://127.0.0.1:18445/login"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let fp = server.info.fingerprint.clone();
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/2 200"), "{text}");
    assert!(text.to_lowercase().contains("content-security-policy") && text.contains("Rusty Checklist"));
    assert_eq!(fp.len(), 95);
}

/// Annonce mDNS réelle puis recherche comme le client lourd. Le multicast passe par le
/// réseau (fenêtre du pare-feu Windows) : seulement si `RCL_LIVE_MDNS=1`, par exemple
/// `RCL_LIVE_MDNS=1 cargo test live_discovery -- --ignored`.
#[test]
#[ignore]
fn live_discovery() {
    if std::env::var("RCL_LIVE_MDNS").as_deref() != Ok("1") {
        eprintln!("live_discovery ignoré (RCL_LIVE_MDNS=1 pour le lancer)");
        return;
    }
    let dir = std::env::temp_dir().join(format!("rcl_disc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("listes")).unwrap();
    let settings = super::ServerSettings { root: dir.join("listes"), mounts: vec![], port: 18446, machine_name: "rcl-disc-test".into(), extra_names: vec![], announce: true, auto_start: false, activity: Default::default(), printers: vec![], personal_dir: Default::default(), hidden_folders: vec![], loopback_only: false };
    let server = super::Server::start(&settings, &dir, Arc::new(RwLock::new(Accounts::default())), Arc::new(|k: &str| k.to_string())).unwrap();
    let found = rusty_server::mdns::browse(super::SERVICE_TYPE, std::time::Duration::from_secs(4)).unwrap();
    let fp = server.info.fingerprint.clone();
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
    let mine = found.iter().find(|f| f.port == 18446).expect("serveur non trouvé");
    assert!(mine.instance.starts_with("Rusty Checklist (rcl-disc-test)"), "{}", mine.instance);
    assert!(mine.properties.iter().any(|(k, v)| k == "fingerprint" && *v == fp));
}

#[tokio::test]
async fn templates_are_copied_never_changed() {
    let f = fixture("templates");
    let (cookie, csrf) = login(&f.app, "alice").await;
    // Lecture seule : ni modification, ni copie automatique.
    let (lc, lcsrf) = login(&f.app, "lecteur").await;
    let body = r#"{"path":"Clients/visite.md","line":1,"state":"done"}"#;
    assert_eq!(call(&f.app, edit(&lc, Some(&lcsrf), body)).await.0, StatusCode::FORBIDDEN);
    let (_, _, page) = call(&f.app, get("/l/Clients/visite.md", &cookie)).await;
    assert!(page.contains("web.badge_template") && page.contains("web.explain_template_auto"), "{page}");
    // Utiliser : copie personnelle, puis remplie ; l'original ne change pas.
    let (status, headers, _) = call(&f.app, form("/api/use", &cookie, &format!("csrf={csrf}&path=Clients%2Fvisite.md"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let first = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    assert!(copy.starts_with("c-") && first.starts_with("/l/~/c"), "identifiant caché : {first}");
    let mine = format!(r#"{{"path":"~/{copy}","line":1,"state":"done"}}"#);
    assert_eq!(call(&f.app, edit(&cookie, Some(&csrf), &mine)).await.0, StatusCode::OK);
    assert!(std::fs::read_to_string(f.root.join("Clients/visite.md")).unwrap().contains("- [ ] Accueil"));
    let text = std::fs::read_to_string(f.data.join("personal/u_alice").join(&copy)).unwrap();
    assert!(text.contains("- [Validé] Accueil"), "{text}");
    // Une seule liste par modèle : l'utiliser à nouveau rouvre la même.
    let (_, headers, _) = call(&f.app, form("/api/use", &cookie, &format!("csrf={csrf}&path=Clients%2Fvisite.md"))).await;
    assert_eq!(headers.get(header::LOCATION).unwrap().to_str().unwrap(), first);
    // Ouvrir le modèle montre **le modèle** (même si l'on a déjà une liste) : y écrire crée
    // une nouvelle copie ; « Mes listes de ce modèle » (lien vers la liste) et « Nouvelle liste ».
    let (status, _, tpl) = call(&f.app, get("/l/Clients/visite.md", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(tpl.contains("data-path=\"Clients/visite.md\"") && tpl.contains("data-copy=\"true\"") && tpl.contains("web.template_lists") && tpl.contains(&format!("href=\"{first}\"")) && tpl.contains("web.new_list"), "{tpl}");
    // L'accueil montre la checklist de travail sous son propre nom (modèle + date), avec le
    // modèle d'origine en précision, jamais l'identifiant.
    let (_, _, home) = call(&f.app, get("/", &cookie)).await;
    assert!(home.contains(&first) && home.contains("web.nature_mine") && home.contains(&format!(">{}</a>", working("visite"))) && home.contains("web.from_template") && !home.contains(&format!(">{copy}<")), "{home}");
    let (_, _, page) = call(&f.app, get(&first, &cookie)).await;
    assert!(page.contains("web.view_template") && page.contains("web.explain_my_list"));
}

#[tokio::test]
async fn personal_spaces_are_private() {
    let f = fixture("private");
    let (alice, acsrf) = login(&f.app, "alice").await;
    call(&f.app, form("/api/use", &alice, &format!("csrf={acsrf}&path=Clients%2Fvisite.md"))).await;
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    // Bob n'a pas cette copie : « ~/… » désigne son propre espace, vide.
    let (bob, bcsrf) = login(&f.app, "bob").await;
    assert_eq!(call(&f.app, get(&format!("/l/~/{copy}"), &bob)).await.0, StatusCode::FORBIDDEN);
    let body = format!(r#"{{"path":"~/{copy}","line":1,"state":"done"}}"#);
    assert_eq!(call(&f.app, edit(&bob, Some(&bcsrf), &body)).await.0, StatusCode::NOT_FOUND);
    // Supprimer : seulement dans son espace, jamais dans l'arborescence partagée.
    assert_eq!(call(&f.app, form("/api/delete", &alice, &format!("csrf={acsrf}&path=Clients%2Fvisite.md"))).await.0, StatusCode::FORBIDDEN);
    assert!(f.root.join("Clients/visite.md").exists());
    assert_eq!(call(&f.app, form("/api/delete", &alice, &format!("csrf={acsrf}&path=~%2F{copy}"))).await.0, StatusCode::SEE_OTHER);
    assert!(!f.data.join("personal/u_alice").join(&copy).exists());
}

#[tokio::test]
async fn inviting_turns_my_list_into_a_shared_one_and_never_changes_the_template() {
    let f = fixture("invite");
    let original = std::fs::read_to_string(f.root.join("Clients/visite.md")).unwrap();
    let (chef, ccsrf) = login(&f.app, "chef").await;
    // Chef commence sa liste en cochant une case : copie créée, modèle intact.
    let fill = r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#;
    let (_, _, json) = call(&f.app, edit(&chef, Some(&ccsrf), fill)).await;
    assert!(json.contains("\"moved\""), "{json}");
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    // « Inviter… » sur sa liste, avec Alice : elle devient une liste partagée.
    let (_, _, page) = call(&f.app, get(&format!("/l/~/{copy}"), &chef)).await;
    assert!(page.contains("action=\"/api/invite\"") && page.contains("value=\"alice\""), "{page}");
    // Personne de coché : rien ne change.
    assert_eq!(call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}"))).await.0, StatusCode::SEE_OTHER);
    assert!(f.data.join("personal/u_chef").join(&copy).exists());
    let (status, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=alice"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let shared_url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    assert!(shared_url.starts_with("/l/Clients/s"), "identifiant caché dans le dossier du modèle : {shared_url}");
    assert!(!f.data.join("personal/u_chef").join(&copy).exists(), "une seule version");
    assert_eq!(std::fs::read_to_string(f.root.join("Clients/visite.md")).unwrap(), original, "modèle intact");
    // Le modèle montre à Chef sa liste (devenue partagée) parmi « Mes listes de ce modèle ».
    let (status, _, tpl) = call(&f.app, get("/l/Clients/visite.md", &chef)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(tpl.contains(&format!("href=\"{shared_url}\"")), "{tpl}");
    // Alice la voit dans « Mes checklists », sous le nom du modèle, et la remplit.
    let (alice, acsrf) = login(&f.app, "alice").await;
    let (_, _, home) = call(&f.app, get("/", &alice)).await;
    assert!(home.contains(&shared_url) && home.contains(&format!(">{}</a>", working("visite"))) && home.contains("web.nature_shared"), "{home}");
    let rel = shared_url.trim_start_matches("/l/").replace("%2E", ".").replace("%2D", "-");
    let fill = format!(r#"{{"path":"{rel}","line":1,"state":"done","expect_state":"progress"}}"#);
    let (status, _, json) = call(&f.app, edit(&alice, Some(&acsrf), &fill)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    // Le lecteur (droit Lire sur le dossier) n'est pas invité : il ne la voit pas.
    let (lc, _) = login(&f.app, "lecteur").await;
    assert_eq!(call(&f.app, get(&shared_url, &lc)).await.0, StatusCode::FORBIDDEN);
    let (_, _, folder) = call(&f.app, get("/f/Clients", &lc)).await;
    assert!(!folder.contains(&shared_url));
    // Le dossier montre le modèle « à commencer » au lecteur, et sa liste partagée à Chef.
    let (_, _, cfolder) = call(&f.app, get("/f/Clients", &chef)).await;
    assert!(cfolder.contains(&shared_url) && cfolder.contains("web.nature_shared"), "{cfolder}");
}

#[tokio::test]
async fn list_page_has_readable_status_messages() {
    let f = fixture("status");
    let (alice, _) = login(&f.app, "alice").await;
    let (_, _, page) = call(&f.app, get("/l/Clients/audit.md", &alice)).await;
    assert!(page.contains("id=\"status\"") && page.contains("data-msg-offline=\"web.msg_offline\"") && page.contains("data-msg-refused=\"web.msg_refused\""), "{page}");
}

#[tokio::test]
async fn mounted_folders_and_cards() {
    let f = fixture("mounts");
    let (alice, _) = login(&f.app, "alice").await;
    let (_, _, root) = call(&f.app, get("/f", &alice)).await;
    // Dossiers et listes en rangées distinctes ; « Technique » est un dossier virtuel.
    assert!(root.contains("class=\"xentry dir\" data-href=\"/f/Technique\"") && root.contains("ico folder"), "{root}");
    assert!(!root.contains("Interne"), "dossier sans droit caché");
    let (_, _, tech) = call(&f.app, get("/f/Technique/Audits", &alice)).await;
    assert!(tech.contains("ico list") && tech.contains("reseau"), "{tech}");
    let (status, _, page) = call(&f.app, get("/l/Technique/Audits/reseau.md", &alice)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("web.explain_template_auto"), "commencer permis dans Technique");
    // Rien à créer dans un dossier virtuel, même pour un administrateur de dossier.
    let (chef, ccsrf) = login(&f.app, "chef").await;
    assert_eq!(call(&f.app, form("/api/mkdir", &chef, &format!("csrf={ccsrf}&parent=Technique&name=x"))).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn filling_a_template_creates_the_copy_automatically() {
    let f = fixture("autocopy");
    let (cookie, csrf) = login(&f.app, "alice").await;
    let (_, _, page) = call(&f.app, get("/l/Clients/visite.md", &cookie)).await;
    assert!(page.contains("data-fill=\"true\" data-copy=\"true\""), "{page}");
    // Le modèle prévoit la proposition de nommer la future checklist de travail.
    assert!(page.contains("id=\"rename-new\""), "{page}");
    // Première modification d'un modèle : copie créée, modification enregistrée dedans.
    let body = r#"{"path":"Clients/visite.md","line":1,"state":"done"}"#;
    let (status, _, json) = call(&f.app, edit(&cookie, Some(&csrf), body)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    assert!(json.contains(&format!("\"moved\":\"~/{copy}\"")), "{json}");
    // Nom proposé : le modèle et la date, distinct du modèle.
    assert!(json.contains(&format!("\"moved_name\":\"{}\"", working("visite"))), "{json}");
    assert!(std::fs::read_to_string(f.root.join("Clients/visite.md")).unwrap().contains("- [ ] Accueil"), "original intact");
    assert!(std::fs::read_to_string(f.data.join("personal/u_alice").join(&copy)).unwrap().contains("- [Validé] Accueil"));
    // La suite va dans la copie (sauvegarde automatique), sans nouvelle copie.
    let next = format!(r#"{{"path":"~/{copy}","line":1,"note":"fait"}}"#);
    let (_, _, json) = call(&f.app, edit(&cookie, Some(&csrf), &next)).await;
    assert!(!json.contains("moved"), "{json}");
    // La checklist de travail affiche son modèle d'origine et ne repropose pas de nom.
    let (_, _, mine) = call(&f.app, get(&format!("/l/~/{copy}"), &cookie)).await;
    assert!(mine.contains("class=\"muted from\"") && !mine.contains("id=\"rename-new\""), "{mine}");
    // Une seule copie dans l'espace personnel (plus l'index).
    let count = |d: &std::path::Path| std::fs::read_dir(d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".md")).count();
    assert_eq!(count(&f.data.join("personal/u_alice")), 1);
    // Une ligne qui n'est pas une case ne crée pas de copie.
    let title = r#"{"path":"Clients/visite.md","line":0,"state":"done"}"#;
    assert_eq!(call(&f.app, edit(&cookie, Some(&csrf), title)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(count(&f.data.join("personal/u_alice")), 1);
}

#[tokio::test]
async fn simultaneous_changes_first_wins_and_history_shows_who() {
    let f = fixture("conflict");
    let (alice, acsrf) = login(&f.app, "alice").await;
    let (chef, ccsrf) = login(&f.app, "chef").await;
    // Les deux voyaient « à faire » sur la liste partagée ; Alice arrive la première.
    let a = r#"{"path":"Clients/audit.md","line":1,"state":"done","expect_state":"todo"}"#;
    let c = r#"{"path":"Clients/audit.md","line":1,"state":"cancel","expect_state":"todo"}"#;
    assert_eq!(call(&f.app, edit(&alice, Some(&acsrf), a)).await.0, StatusCode::OK);
    let (status, _, json) = call(&f.app, edit(&chef, Some(&ccsrf), c)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(json.contains("\"error\":\"conflict\"") && json.contains("\"by\":\"alice\"") && json.contains("\"state\":\"done\""), "{json}");
    assert!(std::fs::read_to_string(f.root.join("Clients/audit.md")).unwrap().contains("- [Validé] Vérifier"), "la première modification reste");
    // Renvoi de l'instruction d'Alice (après une coupure) : accepté, sans effet ni entrée en double.
    assert_eq!(call(&f.app, edit(&alice, Some(&acsrf), a)).await.0, StatusCode::OK);
    // Note de Chef, à partir de la valeur actuelle : acceptée.
    let note = r#"{"path":"Clients/audit.md","line":1,"note":"vu <b>ok</b>","expect_note":""}"#;
    assert_eq!(call(&f.app, edit(&chef, Some(&ccsrf), note)).await.0, StatusCode::OK);
    // Historique sur la page : qui, quoi, échappé ; une entrée par vraie modification.
    let (_, _, page) = call(&f.app, get("/l/Clients/audit.md", &alice)).await;
    let hist = page.split("id=\"history\"").nth(1).unwrap_or_default().to_string();
    assert!(hist.contains("<strong>alice</strong>") && hist.contains("<strong>chef</strong>"), "{hist}");
    assert!(hist.contains("vu &lt;b&gt;ok&lt;/b&gt;") && !hist.contains("<b>ok</b>"));
    assert_eq!(hist.matches("<li>").count(), 2, "{hist}");
    // Pas d'historique pour un modèle.
    let (_, _, tpl) = call(&f.app, get("/l/Clients/visite.md", &alice)).await;
    assert!(!tpl.contains("id=\"history\""));
}

#[tokio::test]
async fn a_shared_list_changes_who_it_is_shared_with() {
    let f = fixture("audience");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    let fill = r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#;
    call(&f.app, edit(&chef, Some(&ccsrf), fill)).await;
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    let (_, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=bob&account=inconnu"))).await;
    let url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let rel = url.trim_start_matches("/l/").replace("%2E", ".").replace("%2D", "-");
    let a = super::shares::Shares::load(&f.data).audience(&rel);
    assert_eq!((a.owner.as_str(), a.accounts.clone(), a.name.as_str()), ("chef", vec!["bob".to_string()], working("visite").as_str()), "compte inconnu ignoré");
    // Bob (aucun droit sur Clients) la voit dans ses checklists et la remplit.
    let (bob, bcsrf) = login(&f.app, "bob").await;
    assert_eq!(call(&f.app, get(&url, &bob)).await.0, StatusCode::OK);
    let fill = format!(r#"{{"path":"{rel}","line":1,"state":"done","expect_state":"progress"}}"#);
    assert_eq!(call(&f.app, edit(&bob, Some(&bcsrf), &fill)).await.0, StatusCode::OK);
    // Alice n'est pas invitée.
    let (alice, _) = login(&f.app, "alice").await;
    assert_eq!(call(&f.app, get(&url, &alice)).await.0, StatusCode::FORBIDDEN);
    // Bob ne peut pas changer le partage ; Chef ajoute Alice (« Inviter… » sur la liste partagée).
    let add = |c: &str, csrf: &str| form("/api/invite", c, &format!("csrf={csrf}&path={}&account=bob&account=alice", rel.replace('/', "%2F")));
    assert_eq!(call(&f.app, add(&bob, &bcsrf)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, add(&chef, &ccsrf)).await.0, StatusCode::SEE_OTHER);
    assert_eq!(call(&f.app, get(&url, &alice)).await.0, StatusCode::OK);
    let (_, _, page) = call(&f.app, get(&url, &chef)).await;
    assert!(page.contains("class=\"shared-with\"") && page.contains("web.view_template"), "{page}");
}

#[tokio::test]
async fn right_click_menu_follows_rights_and_leaving_needs_confirmation() {
    let f = fixture("leave");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    let fill = r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#;
    call(&f.app, edit(&chef, Some(&ccsrf), fill)).await;
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    let (_, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=bob"))).await;
    let url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let rel = url.trim_start_matches("/l/").replace("%2E", ".").replace("%2D", "-");
    let enc = rel.replace('/', "%2F");
    // Bob, invité : son menu propose « se retirer », pas « supprimer » ni « renommer ».
    let (bob, bcsrf) = login(&f.app, "bob").await;
    let (_, _, home) = call(&f.app, get("/", &bob)).await;
    let menu = home.split("class=\"ctx-menu\"").nth(1).expect("menu du clic droit").split("</div>").next().unwrap().to_string();
    assert!(menu.contains("#leave") && !menu.contains("#remove") && !menu.contains("#rename"), "{menu}");
    // La propriétaire peut renommer et supprimer, pas se retirer.
    let (_, _, home) = call(&f.app, get("/", &chef)).await;
    let menu = home.split("class=\"ctx-menu\"").nth(1).unwrap().split("</div>").next().unwrap().to_string();
    assert!(menu.contains("#rename") && menu.contains("#remove") && !menu.contains("#leave"), "{menu}");
    // Page de la liste : la confirmation double (case requise).
    let (_, _, page) = call(&f.app, get(&url, &bob)).await;
    assert!(page.contains("id=\"leave\"") && page.contains("name=\"confirm\" value=\"1\" required"), "{page}");
    // Sans la case cochée : refusé, Bob garde l'accès.
    assert_eq!(call(&f.app, form("/api/leave", &bob, &format!("csrf={bcsrf}&path={enc}"))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, get(&url, &bob)).await.0, StatusCode::OK);
    // La propriétaire ne « se retire » pas de sa propre liste.
    assert_eq!(call(&f.app, form("/api/leave", &chef, &format!("csrf={ccsrf}&path={enc}&confirm=1"))).await.0, StatusCode::FORBIDDEN);
    // Avec la confirmation : Bob n'y a plus accès ; le partage reste restreint (pas ouvert au dossier).
    assert_eq!(call(&f.app, form("/api/leave", &bob, &format!("csrf={bcsrf}&path={enc}&confirm=1"))).await.0, StatusCode::SEE_OTHER);
    assert_eq!(call(&f.app, get(&url, &bob)).await.0, StatusCode::FORBIDDEN);
    let a = super::shares::Shares::load(&f.data).audience(&rel);
    assert!(a.restricted() && a.accounts == vec!["chef".to_string()], "{a:?}");
    let (alice, _) = login(&f.app, "alice").await;
    assert_eq!(call(&f.app, get(&url, &alice)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn who_has_access_is_shown_and_access_can_be_removed() {
    let f = fixture("revoke");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    // « audit » est partagée avec tout le dossier : Alice (Collaborer) et Lecteur (Lire) y ont accès.
    let (_, _, page) = call(&f.app, get("/l/Clients/audit.md", &chef)).await;
    let panel = page.split("id=\"access\"").nth(1).unwrap_or_default().split("</details>").next().unwrap_or_default().to_string();
    assert!(panel.contains("<strong>alice</strong> · web.access_fill") && panel.contains("<strong>lecteur</strong> · web.access_view"), "{panel}");
    // Bob a « Utiliser » sur la racine : il voit la liste, sans la remplir.
    assert!(panel.contains("<strong>bob</strong> · web.access_view"), "{panel}");
    // Lecteur ne voit pas de bouton « Retirer » et ne peut pas retirer.
    let (lc, lcsrf) = login(&f.app, "lecteur").await;
    let (_, _, lpage) = call(&f.app, get("/l/Clients/audit.md", &lc)).await;
    assert!(!lpage.contains("/api/revoke"));
    let revoke = |c: &str, csrf: &str, who: &str| form("/api/revoke", c, &format!("csrf={csrf}&path=Clients%2Faudit.md&account={who}"));
    assert_eq!(call(&f.app, revoke(&lc, &lcsrf, "alice")).await.0, StatusCode::FORBIDDEN);
    // Chef retire Alice : la liste devient partagée avec les autres personnes, sans elle.
    assert_eq!(call(&f.app, revoke(&chef, &ccsrf, "alice")).await.0, StatusCode::SEE_OTHER);
    let (alice, _) = login(&f.app, "alice").await;
    assert_eq!(call(&f.app, get("/l/Clients/audit.md", &alice)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, get("/l/Clients/audit.md", &chef)).await.0, StatusCode::OK, "qui a partagé garde l'accès");
    let a = super::shares::Shares::load(&f.data).audience("Clients/audit.md");
    assert!(a.restricted() && !a.accounts.iter().any(|n| n == "alice"), "{a:?}");
    // La personne qui a partagé ne peut pas être retirée.
    assert_eq!(call(&f.app, revoke(&chef, &ccsrf, "chef")).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn templates_are_edited_on_the_web_with_conflict_protection() {
    let f = fixture("tpledit");
    // Alice (Collaborer) : ni bouton, ni page, ni enregistrement.
    let (alice, acsrf) = login(&f.app, "alice").await;
    let (_, _, page) = call(&f.app, get("/l/Clients/visite.md", &alice)).await;
    assert!(!page.contains("/e/Clients"));
    assert_eq!(call(&f.app, get("/e/Clients/visite.md", &alice)).await.0, StatusCode::FORBIDDEN);
    // Chef (Modifier les modèles) : éditeur avec le texte échappé et son empreinte.
    let (chef, ccsrf) = login(&f.app, "chef").await;
    let (_, _, page) = call(&f.app, get("/l/Clients/visite.md", &chef)).await;
    assert!(page.contains("href=\"/e/Clients/visite%2Emd\""), "{page}");
    let (status, _, editor) = call(&f.app, get("/e/Clients/visite.md", &chef)).await;
    assert_eq!(status, StatusCode::OK);
    let base = editor.split("name=\"base\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    assert!(editor.contains("class=\"md-text\"") && editor.contains("- [ ] Accueil"));
    let save = |c: &str, csrf: &str, base: &str, text: &str| form("/api/template", c, &format!("csrf={csrf}&path=Clients%2Fvisite.md&base={base}&text={}", text.replace(' ', "+").replace('\n', "%0A").replace('[', "%5B").replace(']', "%5D")));
    assert_eq!(call(&f.app, save(&alice, &acsrf, &base, "# x")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, save(&chef, &ccsrf, &base, "# Visite v2\n- [ ] Accueil\n- [ ] Badge\n")).await.0, StatusCode::SEE_OTHER);
    assert!(std::fs::read_to_string(f.root.join("Clients/visite.md")).unwrap().contains("- [ ] Badge"));
    // Ancienne empreinte (éditeur ouvert avant) : refusé, texte saisi gardé dans la page.
    let (status, _, page) = call(&f.app, save(&chef, &ccsrf, &base, "# Ecrase\n")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(page.contains("web.template_conflict") && page.contains("# Ecrase"));
    assert!(std::fs::read_to_string(f.root.join("Clients/visite.md")).unwrap().contains("- [ ] Badge"), "rien d'écrasé");
    // Une liste partagée ne s'édite pas comme un modèle.
    assert_eq!(call(&f.app, get("/e/Clients/audit.md", &chef)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn owners_change_the_structure_of_their_own_list_only() {
    let f = fixture("structure");
    let (alice, csrf) = login(&f.app, "alice").await;
    call(&f.app, form("/api/use", &alice, &format!("csrf={csrf}&path=Clients%2Fvisite.md"))).await;
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    let path = format!("~/{copy}");
    // Une valeur saisie, puis la ligne passe en champ date : la valeur reste.
    let file = f.data.join("personal/u_alice").join(&copy);
    let before = std::fs::read_to_string(&file).unwrap();
    let edited = format!("{before}- Date de visite {{09.12.2026}} <!-- date -->
");
    let base = crate::server::store::content_hash(&before);
    let enc = |t: &str| rusty_server::web::enc(t);
    let save = |c: &str, csrf: &str, path: &str, text: &str, base: &str| form("/api/template", c, &format!("csrf={csrf}&path={}&base={base}&text={}", enc(path), enc(text)));
    // Le propriétaire : enregistré.
    assert_eq!(call(&f.app, save(&alice, &csrf, &path, &edited, &base)).await.0, StatusCode::SEE_OTHER);
    assert!(std::fs::read_to_string(&file).unwrap().contains("- Date de visite {09.12.2026} <!-- date -->"));
    // Un autre compte ne voit pas l'espace d'Alice (son « ~ » est le sien).
    let (chef, ccsrf) = login(&f.app, "chef").await;
    let new_base = crate::server::store::content_hash(&edited);
    assert_ne!(call(&f.app, save(&chef, &ccsrf, &path, "# x
", &new_base)).await.0, StatusCode::SEE_OTHER);
    assert!(std::fs::read_to_string(&file).unwrap().contains("Date de visite"), "rien d'écrasé");
    // Une liste partagée : jamais par ce chemin, même pour qui peut modifier les modèles.
    let shared = std::fs::read_to_string(f.root.join("Clients/audit.md")).unwrap();
    let sb = crate::server::store::content_hash(&shared);
    assert_eq!(call(&f.app, save(&chef, &ccsrf, "Clients/audit.md", "# x
", &sb)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn program_makes_several_lists_per_template_and_finishes_them() {
    let f = fixture("plusieurs");
    let (alice, csrf) = login(&f.app, "alice").await;
    let use_new = |new: bool| form("/api/use", &alice, &format!("csrf={csrf}&path=Clients%2Fvisite.md{}", if new { "&new=1" } else { "" }));
    let loc = |h: &axum::http::HeaderMap| h.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    // Page web : une seule liste par modèle ; programme (new=1) : une de plus à chaque fois.
    let (_, h1, _) = call(&f.app, use_new(false)).await;
    let (_, h2, _) = call(&f.app, use_new(false)).await;
    assert_eq!(loc(&h1), loc(&h2));
    let (_, h3, _) = call(&f.app, use_new(true)).await;
    assert_ne!(loc(&h1), loc(&h3));
    // Navigation du programme : le modèle reste le modèle, avec 2 listes en cours.
    let (_, _, json) = call(&f.app, get("/api/browse?path=Clients", &alice)).await;
    let b: crate::protocol::Browse = serde_json::from_str(&json).unwrap();
    let tpl = b.entries.iter().find(|e| e.name == "visite").unwrap();
    assert_eq!((tpl.path.as_str(), tpl.state.as_str(), tpl.lists), ("Clients/visite.md", "start", 2), "{tpl:?}");
    // Mes listes de ce modèle : les deux ; l'une terminée n'y est plus.
    let (_, _, json) = call(&f.app, get("/api/copies?path=Clients%2Fvisite.md", &alice)).await;
    let lists: Vec<crate::protocol::RemoteEntry> = serde_json::from_str(&json).unwrap();
    assert_eq!(lists.len(), 2);
    // Une case changée sur le modèle ouvert (programme) : une nouvelle liste, jamais une des
    // listes existantes.
    let before: Vec<String> = lists.iter().map(|e| e.path.clone()).collect();
    let (_, _, json) = call(&f.app, edit(&alice, Some(&csrf), r#"{"path":"Clients/visite.md","line":1,"state":"done","expect_state":"todo"}"#)).await;
    let r: crate::protocol::EditReply = serde_json::from_str(&json).unwrap();
    let created = r.moved.expect("nouvelle liste");
    assert!(!before.contains(&created), "{created} ∉ {before:?}");
    let (_, _, json) = call(&f.app, get("/api/copies?path=Clients%2Fvisite.md", &alice)).await;
    let lists: Vec<crate::protocol::RemoteEntry> = serde_json::from_str(&json).unwrap();
    assert_eq!(lists.len(), 3);
    let first = lists.iter().find(|e| e.path != created).unwrap().path.clone();
    let finish = |v: &str| form("/api/finish", &alice, &format!("csrf={csrf}&path={}&finished={v}", rusty_server::web::enc(&first)));
    assert_eq!(call(&f.app, form("/api/finish", &alice, &format!("csrf=faux&path={}&finished=1", rusty_server::web::enc(&first)))).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, finish("1")).await.0, StatusCode::OK);
    let (_, _, json) = call(&f.app, get("/api/copies?path=Clients%2Fvisite.md", &alice)).await;
    let lists: Vec<crate::protocol::RemoteEntry> = serde_json::from_str(&json).unwrap();
    assert_eq!(lists.len(), 2, "3 listes, dont une terminée");
    let (_, _, json) = call(&f.app, get("/api/home", &alice)).await;
    let home: crate::protocol::Home = serde_json::from_str(&json).unwrap();
    assert!(home.mine.iter().any(|e| e.path == first && e.finished), "{:?}", home.mine);
    // Rouvrir ; une liste partagée ou un modèle ne se « termine » pas par ce chemin.
    assert_eq!(call(&f.app, finish("0")).await.0, StatusCode::OK);
    assert_eq!(call(&f.app, form("/api/finish", &alice, &format!("csrf={csrf}&path=Clients%2Faudit.md&finished=1"))).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn web_page_offers_structure_finish_and_password_settings() {
    let f = fixture("parite");
    let (alice, csrf) = login(&f.app, "alice").await;
    call(&f.app, form("/api/use", &alice, &format!("csrf={csrf}&path=Clients%2Fvisite.md&new=1"))).await;
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    let url = format!("/l/~/{}", rusty_server::web::enc(&copy));
    // Sa liste : « Modifier la structure » (éditeur ouvert pour elle) et « Marquer comme terminée ».
    let (_, _, page) = call(&f.app, get(&format!("/l/~/{copy}"), &alice)).await;
    assert!(page.contains("web.edit_structure") && page.contains("web.finish"), "{page}");
    let (status, _, editor) = call(&f.app, get(&format!("/e/~/{copy}"), &alice)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(editor.contains("name=\"path\" value=\"~/"), "{editor}");
    // Un autre compte : son propre « ~ » (la liste d'Alice n'y est pas).
    let (chef, _) = login(&f.app, "chef").await;
    assert_ne!(call(&f.app, get(&format!("/e/~/{copy}"), &chef)).await.0, StatusCode::OK);
    // Terminée depuis la page : retour à la liste, rangée à part à l'accueil.
    let (status, headers, _) = call(&f.app, form("/api/finish", &alice, &format!("csrf={csrf}&path=~%2F{copy}&finished=1&back=1"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers.get(header::LOCATION).unwrap().to_str().unwrap(), url);
    let (_, _, home) = call(&f.app, get("/", &alice)).await;
    assert!(home.contains("web.finished_lists"), "{home}");
    // Champ mot de passe : réglages de génération transmis au navigateur.
    let file = f.data.join("personal/u_alice").join(&copy);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}- Wi-Fi {{}} <!-- password words=3 sep=space -->
")).unwrap();
    let (_, _, page) = call(&f.app, get(&format!("/l/~/{copy}"), &alice)).await;
    assert!(page.contains("data-gen=\"words=3 sep=space\""), "{page}");
}

#[tokio::test]
async fn heavy_client_api_follows_the_same_rights() {
    let f = fixture("clientapi");
    assert_eq!(call(&f.app, Request::get("/api/session").body(Body::empty()).unwrap()).await.0, StatusCode::UNAUTHORIZED);
    let (alice, csrf) = login(&f.app, "alice").await;
    let (_, _, json) = call(&f.app, get("/api/session", &alice)).await;
    let s: crate::protocol::SessionInfo = serde_json::from_str(&json).unwrap();
    assert_eq!((s.user.as_str(), s.csrf.as_str()), ("alice", csrf.as_str()));
    // Racine : Clients et le dossier virtuel Technique ; pas Interne.
    let (_, _, json) = call(&f.app, get("/api/browse?path=", &alice)).await;
    let b: crate::protocol::Browse = serde_json::from_str(&json).unwrap();
    let names: Vec<&str> = b.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"Clients") && names.contains(&"Technique") && !names.contains(&"Interne"), "{names:?}");
    let (_, _, json) = call(&f.app, get("/api/browse?path=Clients", &alice)).await;
    let b: crate::protocol::Browse = serde_json::from_str(&json).unwrap();
    assert!(b.entries.iter().any(|e| e.path == "Clients/audit.md" && e.state == "shared") && b.entries.iter().any(|e| e.path == "Clients/visite.md" && e.state == "start"));
    assert_eq!(call(&f.app, get("/api/browse?path=Interne", &alice)).await.0, StatusCode::FORBIDDEN);
    // Lire une liste : texte brut et droits ; modèle → copie au premier changement.
    let (_, _, json) = call(&f.app, get("/api/list?path=Clients%2Fvisite.md", &alice)).await;
    let l: crate::protocol::ListData = serde_json::from_str(&json).unwrap();
    assert!(l.text.contains("- [ ] Accueil") && l.copy && !l.fill && !l.shared);
    assert_eq!(call(&f.app, get("/api/list?path=Interne%2Fsecret.md", &alice)).await.0, StatusCode::FORBIDDEN);
    let body = r#"{"path":"Clients/visite.md","line":1,"state":"done","expect_state":"todo"}"#;
    let (_, _, json) = call(&f.app, edit(&alice, Some(&csrf), body)).await;
    let r: crate::protocol::EditReply = serde_json::from_str(&json).unwrap();
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    assert_eq!(r.moved, Some(format!("~/{copy}")));
    // Accueil : la copie dans « mes listes » sous le nom du modèle, la liste ouverte dans les récentes.
    let (_, _, json) = call(&f.app, get("/api/home", &alice)).await;
    let h: crate::protocol::Home = serde_json::from_str(&json).unwrap();
    assert!(h.mine.iter().any(|e| e.path == format!("~/{copy}") && e.mine && e.name == working("visite") && e.state == "progress" && !e.sub.is_empty()), "{h:?}");
    // Le dossier (programme) : le modèle reste le modèle, avec sa liste en cours comptée ;
    // la liste elle-même est dans « Mes listes » et au clic droit (« Mes listes de ce modèle »).
    let (_, _, json) = call(&f.app, get("/api/browse?path=Clients", &alice)).await;
    let b: crate::protocol::Browse = serde_json::from_str(&json).unwrap();
    assert!(b.entries.iter().any(|e| e.path == "Clients/visite.md" && e.state == "start" && e.name == "visite" && e.lists == 1), "{b:?}");
    // Refus de conflit lisible par le client.
    let conflict = format!(r#"{{"path":"~/{copy}","line":1,"state":"cancel","expect_state":"todo"}}"#);
    let (_, _, json) = call(&f.app, edit(&alice, Some(&csrf), &conflict)).await;
    let refusal: crate::protocol::EditRefusal = serde_json::from_str(&json).unwrap();
    assert_eq!((refusal.error.as_str(), refusal.state.as_deref()), ("conflict", Some("done")));
}

/// Client lourd contre un vrai serveur HTTPS (sur ce poste seulement : pas de pare-feu).
#[test]
fn heavy_client_talks_to_a_real_server() {
    use crate::remote::{self, RemoteError};
    let dir = std::env::temp_dir().join(format!("rcl_client_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("listes/Equipe")).unwrap();
    std::fs::write(dir.join("listes/Equipe/tour.md"), "# Tour\n- [ ] Portes\n").unwrap();
    let mut acc = Accounts::default();
    acc.set_password("tech", "mot-de-passe-long").unwrap();
    acc.accounts[0].rights.insert("Equipe".into(), Perms::up_to(Right::Collaborate));
    acc.set_password("chef", "mot-de-passe-long").unwrap();
    acc.accounts[1].admin = true;
    let mut settings = super::ServerSettings { mounts: vec![Mount { at: String::new(), path: dir.join("listes") }], port: 18447, loopback_only: true, announce: false, printers: vec!["Imprimante de test".into()], ..Default::default() };
    settings.machine_name = "rcl-client-test".into();
    let server = super::Server::start(&settings, &dir, Arc::new(RwLock::new(acc)), Arc::new(|k: &str| k.to_string())).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let base = remote::normalize("127.0.0.1:18447");
    let result = (|| {
        // Empreinte vue au premier contact = celle du serveur.
        let fp = remote::probe(&base).unwrap();
        assert_eq!(fp, server.info.fingerprint);
        // Mauvaise empreinte : refusé, rien envoyé.
        let wrong = fp.replace(&fp[..2], if &fp[..2] == "00" { "11" } else { "00" });
        assert!(matches!(remote::connect(&base, &wrong, "tech", "mot-de-passe-long"), Err(RemoteError::Certificate { .. })));
        assert!(matches!(remote::connect(&base, &fp, "tech", "faux"), Err(RemoteError::Login)));
        let c = remote::connect(&base, &fp, "tech", "mot-de-passe-long").unwrap();
        // Standard de compatibilité : le programme connaît la version du serveur.
        assert_eq!(c.server.as_ref().map(|i| i.protocol), Some(checklist_core::protocol::compat::PROTOCOL));
        assert_eq!(c.user, "tech");
        // Imprimantes partagées : liste, imprimante non partagée refusée, refus de l'imprimante
        // (absente du poste) rapporté avec son message.
        assert_eq!(c.printers().unwrap().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Imprimante de test"]);
        assert_eq!(c.print("Inconnue", "Audit", 1, b"%PDF-1.4"), Err(RemoteError::NotFound));
        assert!(matches!(c.print("Imprimante de test", "Audit", 1, b"%PDF-1.4"), Err(RemoteError::Network(m)) if !m.is_empty()));
        let b = c.browse("Equipe").unwrap();
        assert!(b.entries.iter().any(|e| e.path == "Equipe/tour.md" && e.state == "start"), "{b:?}");
        // Modèle : la première instruction crée sa liste.
        let l = c.list("Equipe/tour.md").unwrap();
        assert!(l.copy && l.text.contains("- [ ] Portes"));
        let r = c.edit("Equipe/tour.md", 1, Some("done"), None, Some("todo"), None).unwrap();
        let mine = r.moved.clone().expect("copie");
        assert!(mine.starts_with("~/c-"));
        // Grande image envoyée par morceaux sur HTTPS : progression suivie, reprise par nom.
        let mut photo = vec![0xFF, 0xD8, 0xFF, 0xE0];
        photo.resize(1_500_000, 0x37);
        let steps = std::sync::atomic::AtomicUsize::new(0);
        let src = c.upload_image_resumable(&mine, &photo, &|_, _| { steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }, &|| false).unwrap();
        assert!(src.starts_with(".images/") && steps.load(std::sync::atomic::Ordering::Relaxed) > 5, "plusieurs morceaux");
        assert_eq!(c.image(&mine, &src).unwrap().len(), photo.len(), "image complète relue");
        // Déjà sur le serveur : réponse immédiate, rien à renvoyer.
        assert_eq!(c.upload_image_resumable(&mine, &photo, &|_, _| {}, &|| false).unwrap(), src);
        // Annulation : arrêt propre, rien de rangé.
        let mut other = photo.clone();
        other[100] = 1;
        assert!(matches!(c.upload_image_resumable(&mine, &other, &|_, _| {}, &|| true), Err(RemoteError::Network(m)) if m == "cancelled"));
        // Conflit : la valeur vue n'est plus la bonne.
        match c.edit(&mine, 1, Some("cancel"), None, Some("todo"), None) {
            Err(RemoteError::Refused(rf)) => assert_eq!((rf.error.as_str(), rf.state.as_deref()), ("conflict", Some("done"))),
            other => panic!("{other:?}"),
        }
        let h = c.home().unwrap();
        assert!(h.mine.iter().any(|e| e.path == mine && e.name == working("tour")));
        // Le client renomme sa checklist de travail ; le modèle garde son nom.
        c.rename(&mine, "Tour du matin").unwrap();
        let h = c.home().unwrap();
        // Le fichier prend le nom choisi après son identifiant caché…
        let id = super::copies::file_id(&mine).unwrap();
        assert!(h.mine.iter().any(|e| e.path == format!("~/{id}-Tour du matin.md") && e.name == "Tour du matin"), "{h:?}");
        // … et l'ancienne adresse (onglet déjà ouvert) mène toujours à la liste.
        assert_eq!(c.list(&mine).unwrap().name, "Tour du matin");
        // Structure de sa liste (programme) : texte lu à l'ouverture, puis une case remplie
        // (le fichier change), puis la nouvelle structure. Avec l'ancienne base, le serveur
        // refuse (le changement se perdait) ; `save_own_structure` relit la base et réussit.
        let opened = c.list(&mine).unwrap().text;
        c.edit(&mine, 1, Some("progress"), None, Some("done"), None).unwrap();
        let mut doc = crate::markdown::parse(&c.list(&mine).unwrap().text);
        let mut text = crate::markdown::write(&doc);
        text.push_str("- Date du tour {09.12.2026} <!-- date -->
");
        assert!(matches!(c.save_template(&mine, &opened, &text), Err(RemoteError::Conflict)), "base périmée refusée");
        c.save_own_structure(&mine, &text).unwrap();
        let saved = c.list(&mine).unwrap().text;
        assert!(saved.contains("- Date du tour {09.12.2026} <!-- date -->") && saved.contains("[En cours] Portes"), "{saved}");
        doc = crate::markdown::parse(&saved);
        assert!(doc.lines.iter().any(|l| matches!(&l.kind, crate::model::LineKind::Item(it) if it.input == crate::model::FieldInput::Date)));
        // Envoi d'un fichier Markdown depuis le client : dans son espace, il devient une liste.
        c.import("~", "Inventaire", "# Inventaire

- [ ] Câbles
").unwrap();
        let b = c.browse("~").unwrap();
        assert!(b.entries.iter().any(|e| e.name == "Inventaire"), "{b:?}");
        // Même nom une seconde fois : refusé (rien n'est écrasé).
        assert!(c.import("~", "Inventaire", "# Autre
").is_err());
        // Dossier partagé sans le droit « Créer » (Collaborer seulement) : refusé.
        assert!(c.import("Equipe", "Nouveau", "# Nouveau
").is_err());
        assert!(matches!(c.list("Autre/x.md"), Err(RemoteError::Forbidden | RemoteError::NotFound)));
        // Administration : refusée à un compte ordinaire, faite par un administrateur.
        assert!(!c.admin);
        assert!(matches!(c.admin_view(), Err(RemoteError::Forbidden)));
        let a = remote::connect(&base, &fp, "chef", "mot-de-passe-long").unwrap();
        assert!(a.admin);
        assert!(a.admin_view().unwrap().accounts.iter().any(|x| x.name == "tech"));
        let r = a.admin(&crate::protocol::AdminOp::SetRights { group: false, subject: "tech".into(), folder: "".into(), rights: vec!["read".into()] }).unwrap();
        assert!(r.error.is_none() && r.view.unwrap().accounts.iter().any(|x| x.name == "tech" && x.rights.contains_key("")));
        // Cloche du client : le changement de droits fait par « chef » arrive à « tech ».
        let feed = c.notifications().unwrap();
        assert!(feed.unread >= 1 && feed.items.iter().any(|n| n.kind == "admin"), "{feed:?}");
        c.notifications_read(None).unwrap();
        assert_eq!(c.notifications().unwrap().unread, 0);
        // Enregistrer sur le serveur depuis le client : dans son espace (ouverte aussitôt),
        // jamais là où l'on ne peut pas créer.
        assert!(c.browse("~").unwrap().can_create && !c.browse("Equipe").unwrap().can_create);
        let path = c.create_list("~", "Nouvelle ronde", "# Nouvelle ronde

- [ ] Porte
").unwrap();
        assert!(path.starts_with("~/"), "{path}");
        assert!(c.list(&path).unwrap().text.contains("- [ ] Porte"));
        assert!(matches!(c.create_list("Equipe", "Interdit", "# X
"), Err(RemoteError::Forbidden)));
        // Nouveau dossier depuis l'explorateur du client, puis une liste dedans ; refusé sans
        // le droit « Créer ».
        let dir_path = c.create_folder("~", "Rondes").unwrap();
        assert_eq!(dir_path, "~/Rondes");
        assert!(c.browse(&dir_path).unwrap().can_create);
        assert!(c.create_list(&dir_path, "Matin", "# Matin
- [ ] Porte
").unwrap().starts_with("~/Rondes/"));
        assert!(matches!(c.create_folder("Equipe", "Interdit"), Err(RemoteError::Forbidden)));
        // Port déjà pris : le second serveur refuse de démarrer (au lieu de se dire « en marche »
        // pendant que les connexions arrivent sur le premier).
        let dir2 = dir.join("second");
        std::fs::create_dir_all(dir2.join("listes")).unwrap();
        let s2 = super::ServerSettings { mounts: vec![Mount { at: String::new(), path: dir2.join("listes") }], port: 18447, loopback_only: true, announce: false, machine_name: "rcl-second".into(), ..Default::default() };
        let err = super::Server::start(&s2, &dir2, Arc::new(RwLock::new(Accounts::default())), Arc::new(|k: &str| k.to_string())).err().expect("port déjà pris");
        assert!(err.contains("18447"), "{err}");
        // Écoute IPv6 aussi (nom de la machine souvent traduit en IPv6 sur elle-même).
        if std::net::TcpStream::connect("[::1]:18447").is_ok() {
            assert!(remote::probe(&remote::normalize("[::1]:18447")).is_ok_and(|f| f == fp), "même serveur en IPv6");
        }
        // Double authentification : le client reçoit le jeton du second pas, puis se connecte
        // avec le code (code faux refusé).
        let secret = rusty_server::totp::new_secret();
        server.state_for_tests().profiles.write().unwrap().update("tech", |p| p.totp = Some(secret.clone()));
        let token = match remote::connect(&base, &fp, "tech", "mot-de-passe-long") {
            Err(RemoteError::TwoFactor(t)) => t,
            other => panic!("second pas attendu : {other:?}"),
        };
        assert!(matches!(remote::connect_code(&base, &fp, &token, "000000x"), Err(RemoteError::Login)));
        let raw = rusty_server::totp::base32_decode(&secret).unwrap();
        let code = format!("{:06}", rusty_server::totp::hotp(&raw, rusty_server::totp::step_at(rusty_server::totp::now())));
        let c2 = remote::connect_code(&base, &fp, &token, &code).expect("connexion avec le code");
        assert_eq!(c2.user, "tech");
        server.state_for_tests().profiles.write().unwrap().update("tech", |p| p.totp = None);
        // Compte ajouté au fichier par un autre processus (fenêtre du serveur pendant que le
        // service tourne) : utilisable sans redémarrer le serveur.
        let mut other = Accounts::load(&dir);
        other.set_password("tard", "mot-de-passe-long").unwrap();
        other.save(&dir).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2600));
        assert!(remote::connect(&base, &fp, "tard", "mot-de-passe-long").is_ok(), "compte relu par le serveur en marche");
    })();
    server.stop();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[tokio::test]
async fn deleted_or_withdrawn_lists_disappear_everywhere() {
    let f = fixture("gone");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    call(&f.app, edit(&chef, Some(&ccsrf), r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#)).await;
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    let (_, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=bob"))).await;
    let url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let rel = url.trim_start_matches("/l/").replace("%2E", ".").replace("%2D", "-");
    let (bob, _) = login(&f.app, "bob").await;
    assert!(call(&f.app, get("/", &bob)).await.2.contains(&url));
    // Retiré du partage : plus rien chez Bob (accueil, client).
    let revoke = form("/api/revoke", &chef, &format!("csrf={ccsrf}&path={}&account=bob", rel.replace('/', "%2F")));
    assert_eq!(call(&f.app, revoke).await.0, StatusCode::SEE_OTHER);
    assert!(!call(&f.app, get("/", &bob)).await.2.contains(&url));
    let (_, _, json) = call(&f.app, get("/api/home", &bob)).await;
    assert!(!json.contains(&rel), "{json}");
    // Supprimée du disque (hors du programme) : plus rien nulle part, même pour Chef.
    assert!(call(&f.app, get("/", &chef)).await.2.contains(&url));
    std::fs::remove_file(f.root.join(&rel)).unwrap();
    let (_, _, home) = call(&f.app, get("/", &chef)).await;
    assert!(!home.contains(&url), "{home}");
    let (_, _, folder) = call(&f.app, get("/f/Clients", &chef)).await;
    assert!(!folder.contains(&url));
    let (_, _, json) = call(&f.app, get("/api/home", &chef)).await;
    assert!(!json.contains(&rel), "{json}");
    // Le modèle redevient « à commencer » pour Chef.
    let (_, _, json) = call(&f.app, get("/api/browse?path=Clients", &chef)).await;
    assert!(json.contains("\"path\":\"Clients/visite.md\"") && json.contains("\"state\":\"start\""), "{json}");
}

#[tokio::test]
async fn my_shares_show_who_invited_me_and_whom_i_invited() {
    let f = fixture("myshares");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    call(&f.app, edit(&chef, Some(&ccsrf), r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#)).await;
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    let (_, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=bob"))).await;
    let url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    // Chef : « J'ai invité », avec qui.
    let (_, _, home) = call(&f.app, get("/", &chef)).await;
    let by_me = home.split("web.invited_by_me").nth(1).unwrap_or_default().to_string();
    assert!(home.contains("web.my_shares") && by_me.contains(&url) && by_me.contains("web.shared_with_list"), "{home}");
    // Bob : « On m'a invité », par qui.
    let (bob, _) = login(&f.app, "bob").await;
    let (_, _, home) = call(&f.app, get("/", &bob)).await;
    let invited = home.split("web.invited_me").nth(1).unwrap_or_default().split("web.invited_by_me").next().unwrap_or_default().to_string();
    assert!(invited.contains(&url) && invited.contains("web.invited_by"), "{home}");
    // Client : mêmes catégories.
    let (_, _, json) = call(&f.app, get("/api/home", &chef)).await;
    let h: crate::protocol::Home = serde_json::from_str(&json).unwrap();
    assert_eq!((h.shared_by_me.len(), h.shared_with_me.len()), (1, 0));
    let (_, _, json) = call(&f.app, get("/api/home", &bob)).await;
    let h: crate::protocol::Home = serde_json::from_str(&json).unwrap();
    assert_eq!((h.shared_by_me.len(), h.shared_with_me.len()), (0, 1));
    assert_eq!(h.shared_with_me[0].sub, "web.invited_by".to_string(), "texte traduit côté serveur (clé dans les tests)");
}

#[tokio::test]
async fn owner_is_shown_admins_only_by_role_are_hidden_and_lists_can_be_renamed() {
    let f = fixture("rename");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    call(&f.app, edit(&chef, Some(&ccsrf), r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#)).await;
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    // Renommer sa liste : nom affiché changé, le modèle ne bouge pas.
    let (status, _, _) = call(&f.app, form("/api/rename", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&name=Visite+ACME"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, _, home) = call(&f.app, get("/", &chef)).await;
    assert!(home.contains(">Visite ACME</a>"), "{home}");
    assert!(f.root.join("Clients/visite.md").exists());
    let (_, _, page) = call(&f.app, get(&format!("/l/~/{copy}"), &chef)).await;
    assert!(page.contains("web.owner") && page.contains("action=\"/api/rename\""), "{page}");
    // Partagée avec Bob : Chef propriétaire ; l'administrateur (rôle seul) n'apparaît pas.
    let (_, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=bob"))).await;
    let url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let rel = url.trim_start_matches("/l/").replace("%2E", ".").replace("%2D", "-");
    {
        // Un administrateur sans droit explicite.
        let mut acc = f.state.accounts.write().unwrap();
        acc.set_password("adm", "mot-de-passe-long").unwrap();
        acc.accounts.iter_mut().find(|a| a.name == "adm").unwrap().admin = true;
    }
    let (_, _, page) = call(&f.app, get(&url, &chef)).await;
    let panel = page.split("id=\"access\"").nth(1).unwrap_or_default().split("</details>").next().unwrap_or_default().to_string();
    assert!(panel.contains("<strong>chef</strong>") && panel.contains("web.via_owner_role") && panel.contains("<strong>bob</strong>"), "{panel}");
    assert!(!panel.contains("<strong>adm</strong>"), "administrateur par son rôle seulement : caché");
    // Le nom suit la liste partagée ; Bob ne peut pas la renommer, Chef oui.
    assert!(page.contains("<strong>Visite ACME</strong>"));
    let (bob, bcsrf) = login(&f.app, "bob").await;
    let rename = |c: &str, csrf: &str| form("/api/rename", c, &format!("csrf={csrf}&path={}&name=Autre", rel.replace('/', "%2F")));
    assert_eq!(call(&f.app, rename(&bob, &bcsrf)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, rename(&chef, &ccsrf)).await.0, StatusCode::SEE_OTHER);
    assert!(call(&f.app, get("/", &bob)).await.2.contains(">Autre</a>"));
    // Un modèle ne se renomme pas depuis le web.
    let tpl = form("/api/rename", &chef, &format!("csrf={ccsrf}&path=Clients%2Fvisite.md&name=x"));
    assert_eq!(call(&f.app, tpl).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn my_lists_page_people_list_and_deletion_to_trash() {
    let f = fixture("remove");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    call(&f.app, edit(&chef, Some(&ccsrf), r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#)).await;
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    // Liste des personnes : une rangée par groupe ou personne, recherche, pas soi-même.
    let (_, _, page) = call(&f.app, get(&format!("/l/~/{copy}"), &chef)).await;
    assert!(page.contains("class=\"picker-filter\"") && page.contains("data-name=\"bob\"") && !page.contains("data-name=\"chef\""), "{page}");
    let (_, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=bob"))).await;
    let url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let rel = url.trim_start_matches("/l/").replace("%2E", ".").replace("%2D", "-");
    // « Mes listes » montre aussi la liste que j'ai partagée.
    let (_, _, mine) = call(&f.app, get("/f/~", &chef)).await;
    assert!(mine.contains(&url), "{mine}");
    // Bob (invité, pas propriétaire) ne peut pas la supprimer ; Chef oui (corbeille).
    let (bob, bcsrf) = login(&f.app, "bob").await;
    let del = |c: &str, csrf: &str, p: &str| form("/api/remove", c, &format!("csrf={csrf}&path={}", p.replace('/', "%2F")));
    assert_eq!(call(&f.app, del(&bob, &bcsrf, &rel)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, del(&chef, &ccsrf, &rel)).await.0, StatusCode::SEE_OTHER);
    assert!(!f.root.join(&rel).exists());
    let trash: Vec<_> = std::fs::read_dir(f.data.join("server/trash")).unwrap().flatten().collect();
    assert!(trash.iter().any(|e| e.file_name().to_string_lossy().contains("Clients__s-")), "dans la corbeille");
    assert!(!call(&f.app, get("/", &bob)).await.2.contains(&url));
    // Modèle et dossier : « Gérer » seulement (Chef a « Modifier les modèles » : refusé).
    assert_eq!(call(&f.app, del(&chef, &ccsrf, "Clients/visite.md")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, del(&chef, &ccsrf, "Clients")).await.0, StatusCode::FORBIDDEN);
    {
        let mut acc = f.state.accounts.write().unwrap();
        acc.accounts.iter_mut().find(|a| a.name == "chef").unwrap().rights.insert("Clients".into(), Perms::up_to(Right::Manage));
    }
    let (_, _, folder) = call(&f.app, get("/f/Clients", &chef)).await;
    assert!(folder.contains("danger-zone"));
    assert_eq!(call(&f.app, del(&chef, &ccsrf, "Clients")).await.0, StatusCode::SEE_OTHER);
    assert!(!f.root.join("Clients").exists());
    // Un dossier monté ne se supprime pas.
    assert_eq!(call(&f.app, del(&chef, &ccsrf, "Technique")).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn logo_and_opening_animation() {
    let f = fixture("logo");
    let (status, headers, svg) = call(&f.app, Request::get("/static/logo.svg").body(Body::empty()).unwrap()).await;
    assert_eq!((status, headers.get(header::CONTENT_TYPE).unwrap().to_str().unwrap()), (StatusCode::OK, "image/svg+xml"));
    assert!(svg.starts_with("<svg"));
    assert_eq!(call(&f.app, Request::get("/static/favicon.png").body(Body::empty()).unwrap()).await.0, StatusCode::OK);
    let (_, _, login_page) = call(&f.app, Request::get("/login").body(Body::empty()).unwrap()).await;
    assert!(login_page.contains("class=\"splash\"") && login_page.contains("login-logo") && login_page.contains("rel=\"icon\""));
    // Accueil : animation la première fois de la visite seulement.
    let (cookie, _) = login(&f.app, "alice").await;
    let (_, headers, home) = call(&f.app, get("/", &cookie)).await;
    assert!(home.contains("class=\"splash\"") && home.contains("class=\"brand\""));
    let splash = headers.get_all(header::SET_COOKIE).iter().find_map(|v| v.to_str().ok().filter(|s| s.starts_with("rcl_splash=")).map(|s| s.split(';').next().unwrap().to_string())).expect("cookie");
    let (_, _, again) = call(&f.app, get("/", &format!("{cookie}; {splash}"))).await;
    assert!(!again.contains("class=\"splash\"") && again.contains("class=\"brand\""));
}

#[tokio::test]
async fn moved_folders_and_lists_keep_their_rights_and_sharing() {
    let f = fixture("moved");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    call(&f.app, edit(&chef, Some(&ccsrf), r#"{"path":"Clients/visite.md","line":1,"state":"progress","expect_state":"todo"}"#)).await;
    let copy = my_copy(&f, "chef", "Clients/visite.md");
    let (_, headers, _) = call(&f.app, form("/api/invite", &chef, &format!("csrf={ccsrf}&path=~%2F{copy}&account=bob"))).await;
    let url = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let rel = url.trim_start_matches("/l/").replace("%2E", ".").replace("%2D", "-");
    let file = rel.rsplit('/').next().unwrap().to_string();
    // Première passe : marqueur caché posé dans « Clients » (cité par des droits).
    let st = f.state.clone();
    tokio::task::spawn_blocking(move || super::reconcile::run(&st)).await.unwrap();
    assert!(f.root.join("Clients").join(super::reconcile::MARKER).is_file());
    // « Clients » est déplacé sur le disque (hors du programme) vers « Archives/Clients ».
    std::fs::create_dir_all(f.root.join("Archives")).unwrap();
    std::fs::rename(f.root.join("Clients"), f.root.join("Archives/Clients")).unwrap();
    let st = f.state.clone();
    let report = tokio::task::spawn_blocking(move || super::reconcile::run(&st)).await.unwrap();
    assert!(report.moved.contains(&("Clients".to_string(), "Archives/Clients".to_string())), "{report:?}");
    // Droits, partage, modèle d'origine : suivis.
    let acc = f.state.accounts.read().unwrap().clone();
    assert!(acc.find("alice").unwrap().rights.contains_key("Archives/Clients") && !acc.find("alice").unwrap().rights.contains_key("Clients"));
    let new_rel = format!("Archives/Clients/{file}");
    let shares = f.state.shares.read().unwrap().clone();
    assert!(shares.is_shared(&new_rel) && shares.audience(&new_rel).source == "Archives/Clients/visite.md");
    let (bob, _) = login(&f.app, "bob").await;
    assert!(call(&f.app, get("/", &bob)).await.2.contains("Archives/Clients"), "Bob retrouve la liste");
    // Une liste partagée déplacée seule est retrouvée par son identifiant caché.
    std::fs::create_dir_all(f.root.join("Ailleurs")).unwrap();
    std::fs::rename(f.root.join(&new_rel), f.root.join("Ailleurs").join(&file)).unwrap();
    let st = f.state.clone();
    tokio::task::spawn_blocking(move || super::reconcile::run(&st)).await.unwrap();
    assert!(f.state.shares.read().unwrap().is_shared(&format!("Ailleurs/{file}")));
}

#[tokio::test]
async fn new_templates_open_the_editor_and_lists_import_and_export() {
    let f = fixture("impexp");
    let (chef, ccsrf) = login(&f.app, "chef").await;
    {
        let mut acc = f.state.accounts.write().unwrap();
        acc.accounts.iter_mut().find(|a| a.name == "chef").unwrap().rights.insert("Clients".into(), Perms::up_to(Right::Manage));
    }
    // Nouveau modèle : l'éditeur s'ouvre, avec ses boutons d'insertion.
    let (status, headers, _) = call(&f.app, form("/api/mklist", &chef, &format!("csrf={ccsrf}&parent=Clients&name=Ronde"))).await;
    assert_eq!((status, headers.get(header::LOCATION).unwrap().to_str().unwrap()), (StatusCode::SEE_OTHER, "/e/Clients/Ronde%2Emd"));
    let (_, _, editor) = call(&f.app, get("/e/Clients/Ronde.md", &chef)).await;
    assert!(editor.contains("class=\"md-insert\"") && editor.contains("data-text=\"- [ ] \""), "{editor}");
    // Importer un modèle (Créer) ; Alice (Collaborer) ne peut pas.
    let body = format!("csrf={ccsrf}&parent=Clients&name=Import%C3%A9&text=%23+Ronde+de+nuit%0A-+%5B+%5D+Portes%0A");
    let (status, headers, _) = call(&f.app, form("/api/import", &chef, &body)).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "import");
    let loc = headers.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    assert!(f.root.join("Clients/Importé.md").is_file(), "{loc}");
    let (alice, acsrf) = login(&f.app, "alice").await;
    assert_eq!(call(&f.app, form("/api/import", &alice, &format!("csrf={acsrf}&parent=Clients&name=x&text=%23+x"))).await.0, StatusCode::FORBIDDEN);
    // Mes listes : chacun peut importer sa propre liste.
    assert_eq!(call(&f.app, form("/api/import", &alice, &format!("csrf={acsrf}&parent=~&name=Perso&text=%23+Perso%0A-+%5B+%5D+a"))).await.0, StatusCode::SEE_OTHER);
    // Exporter : Markdown téléchargé, rapport HTML sans script.
    let (status, headers, md) = call(&f.app, get("/x/Clients/visite.md?format=md", &alice)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap().starts_with("attachment") && md.contains("- [ ] Accueil"));
    let (_, headers, html) = call(&f.app, get("/x/Clients/visite.md?format=html", &alice)).await;
    assert!(html.contains("Accueil") && !html.contains("<script"), "{html}");
    assert!(headers.get("content-security-policy").unwrap().to_str().unwrap().contains("default-src 'none'"));
    assert_eq!(call(&f.app, get("/x/Interne/secret.md?format=md", &alice)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn folders_without_access_are_never_shown() {
    let f = fixture("nofolder");
    std::fs::create_dir_all(f.root.join("Clients/ACME")).unwrap();
    std::fs::write(f.root.join("Clients/ACME/fiche.md"), "# Fiche\n- [ ] x\n").unwrap();
    {
        let mut acc = f.state.accounts.write().unwrap();
        acc.set_password("acme", "mot-de-passe-long").unwrap();
        let a = acc.accounts.iter_mut().find(|a| a.name == "acme").unwrap();
        // Droit seulement dans Clients/ACME, plus un droit sur un dossier qui n'existe plus.
        a.rights.insert("Clients/ACME".into(), Perms::one(Right::Read));
        a.rights.insert("Interne/Disparu".into(), Perms::one(Right::Read));
    }
    let (cookie, _) = login(&f.app, "acme").await;
    let (_, _, root) = call(&f.app, get("/", &cookie)).await;
    let (_, _, top) = call(&f.app, get("/f", &cookie)).await;
    for page in [&root, &top] {
        assert!(!page.contains("href=\"/f/Interne\"") && !page.contains("href=\"/f/Technique\""), "aucun dossier sans droit : {page}");
    }
    // Accès direct : ACME en premier niveau, le dossier parent « Clients » jamais montré.
    assert!(top.contains("href=\"/f/Clients/ACME\"") && !top.contains("href=\"/f/Clients\""), "seulement ACME : {top}");
    assert_eq!(call(&f.app, get("/f/Clients", &cookie)).await.0, StatusCode::FORBIDDEN, "dossier parent refusé");
    let (_, _, acme) = call(&f.app, get("/f/Clients/ACME", &cookie)).await;
    assert!(acme.contains("fiche") && !acme.contains(">Clients</a>"), "fil d'Ariane sans le parent : {acme}");
    // L'API du programme client applique la même règle.
    let (_, _, browse) = call(&f.app, get("/api/browse?path=", &cookie)).await;
    let b: crate::protocol::Browse = serde_json::from_str(&browse).unwrap();
    assert_eq!(b.entries.iter().map(|e| (e.path.as_str(), e.name.as_str())).collect::<Vec<_>>(), vec![("Clients/ACME", "ACME")]);
    let (_, _, inside) = call(&f.app, get("/api/browse?path=Clients/ACME", &cookie)).await;
    assert_eq!(serde_json::from_str::<crate::protocol::Browse>(&inside).unwrap().base, "Clients/ACME");
    assert_eq!(call(&f.app, get("/api/browse?path=Clients", &cookie)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, get("/f/Interne", &cookie)).await.0, StatusCode::FORBIDDEN);
    // Masqué : ACME disparaît même avec un droit d'un groupe sur la racine.
    {
        let mut acc = f.state.accounts.write().unwrap();
        acc.groups.push(super::accounts::Group { name: "tous".into(), rights: std::collections::BTreeMap::from([(String::new(), Perms::one(Right::Read))]) });
        let a = acc.accounts.iter_mut().find(|a| a.name == "acme").unwrap();
        a.groups.push("tous".into());
        a.rights.insert("Clients/ACME".into(), Perms::one(Right::Hidden));
    }
    let (_, _, top) = call(&f.app, get("/f/Clients", &cookie)).await;
    assert!(top.contains("visite") && !top.contains("href=\"/f/Clients/ACME\""), "dossier masqué invisible : {top}");
    assert_eq!(call(&f.app, get("/f/Clients/ACME", &cookie)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, get("/l/Clients/ACME/fiche.md", &cookie)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn search_finds_lists_by_words_with_typos_and_respects_rights() {
    let f = fixture("search");
    let (alice, _) = login(&f.app, "alice").await;
    // « Visite » (modèle de Clients) avec une faute ; « Accueil » est dans son contenu.
    let (status, _, page) = call(&f.app, get("/s?q=vsite%20acceuil", &alice)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("/l/Clients/visite%2Emd") && page.contains("web.search_count"), "{page}");
    // Liste d'un dossier sans droit (Interne/secret.md) : jamais dans les résultats.
    let (_, _, page) = call(&f.app, get("/s?q=secret", &alice)).await;
    assert!(!page.contains("Interne/secret") && page.contains("web.search_none"), "{page}");
    // API du programme client : mêmes résultats.
    let (_, _, json) = call(&f.app, get("/api/search?q=pare-fe", &alice)).await;
    let s: crate::protocol::Search = serde_json::from_str(&json).unwrap();
    assert_eq!(s.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["reseau"], "{json}");
    assert_eq!(call(&f.app, Request::get("/api/search?q=x").body(Body::empty()).unwrap()).await.0, StatusCode::UNAUTHORIZED);
}

/// Requête JSON de l'administration (jeton anti-CSRF en en-tête, comme le client lourd).
fn admin_json(cookie: &str, csrf: &str, op: &crate::protocol::AdminOp) -> Request<Body> {
    Request::post("/api/admin").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie).header("X-CSRF", csrf).body(Body::from(serde_json::to_string(op).unwrap())).unwrap()
}

#[tokio::test]
async fn administration_from_the_client_and_the_web_does_the_same() {
    use crate::protocol::{AdminOp, AdminReply, AdminView, SessionInfo};
    let f = fixture("admin");
    f.state.accounts.write().unwrap().accounts.iter_mut().find(|a| a.name == "bob").unwrap().admin = true;
    let (bob, bob_csrf) = login(&f.app, "bob").await;
    let (alice, alice_csrf) = login(&f.app, "alice").await;

    // Journal d'activité : les connexions y sont écrites (une ligne horodatée chacune).
    let journal: String = super::activity::Activity::files(&super::activity::Activity::dir_of(&f.data)).iter().map(|p| std::fs::read_to_string(p).unwrap()).collect();
    assert!(journal.contains("Connexion de bob") && journal.contains("Connexion de alice"), "{journal}");
    // Session : drapeau administrateur ; vue et page réservées aux administrateurs.
    let (_, _, s) = call(&f.app, get("/api/session", &bob)).await;
    assert!(serde_json::from_str::<SessionInfo>(&s).unwrap().admin);
    let (_, _, s) = call(&f.app, get("/api/session", &alice)).await;
    assert!(!serde_json::from_str::<SessionInfo>(&s).unwrap().admin);
    assert_eq!(call(&f.app, get("/api/admin", &alice)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, get("/admin", &alice)).await.0, StatusCode::FORBIDDEN);
    let op = AdminOp::CreateGroup { name: "x".into() };
    assert_eq!(call(&f.app, admin_json(&alice, &alice_csrf, &op)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, admin_json(&bob, "faux", &op)).await.0, StatusCode::FORBIDDEN, "jeton exigé");
    let (status, _, v) = call(&f.app, get("/api/admin", &bob)).await;
    assert_eq!(status, StatusCode::OK);
    let view: AdminView = serde_json::from_str(&v).unwrap();
    assert!(view.accounts.iter().any(|a| a.name == "alice") && !v.contains("argon2"), "jamais d'empreinte de mot de passe");
    assert!(view.folders.contains(&"Clients".to_string()));

    // Client : compte, groupe, appartenance, droits sur un dossier.
    let apply = |op: AdminOp| {
        let (app, bob, csrf) = (f.app.clone(), bob.clone(), bob_csrf.clone());
        async move {
            let (_, _, r) = call(&app, admin_json(&bob, &csrf, &op)).await;
            serde_json::from_str::<AdminReply>(&r).unwrap()
        }
    };
    assert_eq!(apply(AdminOp::CreateAccount { name: "carla".into(), password: "court".into(), admin: false }).await.error.as_deref(), Some("password"));
    assert!(apply(AdminOp::CreateAccount { name: "carla".into(), password: "mot-de-passe-long".into(), admin: false }).await.error.is_none());
    assert_eq!(apply(AdminOp::CreateAccount { name: "CARLA".into(), password: "mot-de-passe-long".into(), admin: false }).await.error.as_deref(), Some("exists"));
    assert!(apply(AdminOp::CreateGroup { name: "equipe".into() }).await.error.is_none());
    assert!(apply(AdminOp::SetMember { account: "carla".into(), group: "equipe".into(), member: true }).await.error.is_none());
    let r = apply(AdminOp::SetRights { group: true, subject: "equipe".into(), folder: "Clients".into(), rights: vec!["read".into(), "use".into()] }).await;
    let v = r.view.unwrap();
    assert_eq!(v.groups[0].rights["Clients"], vec!["read".to_string(), "use".to_string()]);
    assert!(f.state.accounts.read().unwrap().perms("carla", "Clients/visite.md").allows(Right::Use));
    // La nouvelle personne se connecte, le fichier des comptes est enregistré.
    login(&f.app, "carla").await;
    assert!(Accounts::load(&f.data).find("carla").is_some());
    assert_eq!(apply(AdminOp::SetRights { group: false, subject: "carla".into(), folder: "".into(), rights: vec!["voler".into()] }).await.error.as_deref(), Some("right"));

    // Garde-fous : pas soi-même, toujours un administrateur.
    assert_eq!(apply(AdminOp::DeleteAccount { name: "bob".into() }).await.error.as_deref(), Some("self"));
    assert_eq!(apply(AdminOp::SetAdmin { name: "bob".into(), admin: false }).await.error.as_deref(), Some("self"));
    assert!(apply(AdminOp::RenameGroup { name: "equipe".into(), new_name: "techniciens".into() }).await.error.is_none());
    assert_eq!(f.state.accounts.read().unwrap().find("carla").unwrap().groups, vec!["techniciens".to_string()]);
    assert!(apply(AdminOp::Mkdir { parent: "Clients".into(), name: "Nouveau".into() }).await.error.is_none());
    assert!(f.root.join("Clients/Nouveau").is_dir());

    // Page web : mêmes opérations par formulaires.
    let (status, _, page) = call(&f.app, get("/admin", &bob)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("carla") && page.contains("techniciens") && page.contains("href=\"/admin\""));
    let (status, h, _) = call(&f.app, form("/admin", &bob, &format!("csrf={bob_csrf}&op=add_rights&subject=alice&is_group=0&folder=Interne&right_read=on"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(h.get(header::LOCATION).unwrap(), "/admin?ok=1");
    assert!(f.state.accounts.read().unwrap().perms("alice", "Interne/secret.md").allows(Right::Read));
    let (_, h, _) = call(&f.app, form("/admin", &bob, &format!("csrf={bob_csrf}&op=delete_account&name=bob"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/admin?err=self");
    let (_, h, _) = call(&f.app, form("/admin", &bob, &format!("csrf={bob_csrf}&op=delete_account&name=carla"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/admin?ok=1");
    assert!(f.state.accounts.read().unwrap().find("carla").is_none());
    assert_eq!(call(&f.app, form("/admin", &alice, &format!("csrf={alice_csrf}&op=create_group&name=y"))).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn accounts_changed_by_another_process_work_at_once_and_accounts_can_be_renamed() {
    use crate::protocol::{AdminOp, AdminReply};
    let f = fixture("watch");
    // La fenêtre du serveur (autre processus) crée un compte pendant que le service tourne.
    let mut watch = super::accounts::Watcher::new(&f.data);
    let mut other = f.state.accounts.read().unwrap().clone();
    other.set_password("nouveau", "mot-de-passe-long").unwrap();
    other.accounts.iter_mut().find(|a| a.name == "bob").unwrap().admin = true;
    other.save(&f.data).unwrap();
    assert!(watch.poll(&f.state.accounts), "fichier changé : relu");
    assert!(!watch.poll(&f.state.accounts), "pas de changement : rien");
    login(&f.app, "nouveau").await;

    // Renommer par l'administration : la personne se reconnecte sous son nouveau nom.
    let (bob, csrf) = login(&f.app, "bob").await;
    let op = AdminOp::RenameAccount { name: "nouveau".into(), new_name: "nouveau.nom".into() };
    let req = Request::post("/api/admin").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &bob).header("X-CSRF", &csrf).body(Body::from(serde_json::to_string(&op).unwrap())).unwrap();
    let (_, _, r) = call(&f.app, req).await;
    let r: AdminReply = serde_json::from_str(&r).unwrap();
    assert!(r.error.is_none() && r.view.unwrap().accounts.iter().any(|a| a.name == "nouveau.nom"));
    login(&f.app, "nouveau.nom").await;
    // Page web : même opération par formulaire.
    let (_, h, _) = call(&f.app, form("/admin", &bob, &format!("csrf={csrf}&op=rename_account&name=nouveau.nom&new_name=alice"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/admin?err=exists");

    // Aucun compte : la page de connexion le dit.
    f.state.accounts.write().unwrap().accounts.clear();
    let (_, _, page) = call(&f.app, Request::get("/login").body(Body::empty()).unwrap()).await;
    assert!(page.contains("web.no_accounts"));
}

#[tokio::test]
async fn choice_lines_cycle_ok_not_ok_empty() {
    let f = fixture("choice");
    let (cookie, csrf) = login(&f.app, "alice").await;
    for (state, expect, mark) in [("nok", "ok", "- (Pas OK) Sauvegarde"), ("todo", "nok", "- ( ) Sauvegarde"), ("ok", "todo", "- (OK) Sauvegarde")] {
        let body = format!(r#"{{"path":"Clients/audit.md","line":2,"state":"{state}","expect_state":"{expect}"}}"#);
        let (status, _, json) = call(&f.app, edit(&cookie, Some(&csrf), &body)).await;
        assert_eq!(status, StatusCode::OK, "{state}: {json}");
        let text = std::fs::read_to_string(f.root.join("Clients/audit.md")).unwrap();
        assert!(text.contains(mark), "{state}: {text}");
    }
    // Choix écrit en oui / non à la main : case à choix, modifiable.
    std::fs::write(f.root.join("Clients/audit.md"), "# Audit
- [ ] a
- (Oui) Antivirus
").unwrap();
    let (_, _, page) = call(&f.app, get("/l/Clients/audit.md", &cookie)).await;
    assert!(page.contains("class=\"item choice\""), "{page}");
    let (status, _, json) = call(&f.app, edit(&cookie, Some(&csrf), r#"{"path":"Clients/audit.md","line":2,"state":"nok","expect_state":"ok"}"#)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(std::fs::read_to_string(f.root.join("Clients/audit.md")).unwrap().contains("- (Pas OK) Antivirus"));
}

#[tokio::test]
async fn account_space_two_factor_avatar_and_notifications() {
    let f = fixture("compte");
    let (alice, csrf) = login(&f.app, "alice").await;
    // Page et en-tête : cloche et lien « Mon compte ».
    let (status, _, page) = call(&f.app, get("/account", &alice)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("rs-bell") && page.contains("href=\"/account\"") && page.contains("/static/bell.js"));
    // Image de profil : zone de dépôt du kit et son script.
    assert!(page.contains("rs-avatar-drop") && page.contains("/static/avatar.js"));
    assert_eq!(call(&f.app, get("/static/avatar.js", &alice)).await.0, StatusCode::OK);
    // E-mail.
    let (_, h, _) = call(&f.app, form("/account", &alice, &format!("csrf={csrf}&op=email&email=pas-une-adresse"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/account?err=email");
    let (_, h, _) = call(&f.app, form("/account", &alice, &format!("csrf={csrf}&op=email&email=alice%40exemple.ch"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/account?ok=1");
    assert_eq!(f.state.profiles.read().unwrap().get("alice").email, "alice@exemple.ch");
    // Mot de passe : l'actuel est exigé.
    let (_, h, _) = call(&f.app, form("/account", &alice, &format!("csrf={csrf}&op=password&current=faux&password=nouveau-mot-de-passe"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/account?err=password_current");
    let (_, h, _) = call(&f.app, form("/account", &alice, &format!("csrf={csrf}&op=password&current=mot-de-passe-long&password=mot-de-passe-long"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/account?ok=1");
    // Double authentification : code QR proposé, activée avec un bon code.
    let secret = rusty_server::totp::new_secret();
    let (_, _, setup) = call(&f.app, get(&format!("/account?setup={secret}"), &alice)).await;
    assert!(setup.contains("<svg") && setup.contains(&secret));
    let raw = rusty_server::totp::base32_decode(&secret).unwrap();
    let now = rusty_server::totp::now();
    let (_, h, _) = call(&f.app, form("/account", &alice, &format!("csrf={csrf}&op=totp_on&secret={secret}&code=000000"))).await;
    assert!(h.get(header::LOCATION).unwrap().to_str().unwrap().contains("err=code") || rusty_server::totp::hotp(&raw, rusty_server::totp::step_at(now)) == 0);
    let code = format!("{:06}", rusty_server::totp::hotp(&raw, rusty_server::totp::step_at(now) + 1));
    let (_, h, _) = call(&f.app, form("/account", &alice, &format!("csrf={csrf}&op=totp_on&secret={secret}&code={code}"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/account?ok=1");
    // Connexion : mot de passe seul → second pas, pas de session.
    let req = Request::post("/login").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from("username=alice&password=mot-de-passe-long")).unwrap();
    let (status, headers, body) = call(&f.app, req).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::SET_COOKIE).is_none() && body.contains("/login/code"));
    let token = body.split("name=\"token\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let bad = Request::post("/login/code").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(format!("token={token}&code=12"))).unwrap();
    assert_eq!(call(&f.app, bad).await.0, StatusCode::UNAUTHORIZED);
    let reused = Request::post("/login/code").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(format!("token={token}&code={code}"))).unwrap();
    assert_eq!(call(&f.app, reused).await.0, StatusCode::UNAUTHORIZED, "un code ne sert qu'une fois");
    // Image de profil (multipart) : image refusée si ce n'en est pas une.
    let boundary = "XXB";
    let png = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0];
    let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\n{csrf}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n").into_bytes();
    body.extend_from_slice(&png);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let req = Request::post("/account/avatar").header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}")).header(header::COOKIE, &alice).body(Body::from(body)).unwrap();
    let (_, h, _) = call(&f.app, req).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/account?ok=1");
    let (status, h, _) = call(&f.app, get("/account/avatar/alice", &alice)).await;
    assert_eq!((status, h.get(header::CONTENT_TYPE).unwrap().to_str().unwrap()), (StatusCode::OK, "image/png"));
    // Notifications : un administrateur change les droits d'alice → cloche.
    f.state.accounts.write().unwrap().accounts.iter_mut().find(|a| a.name == "bob").unwrap().admin = true;
    let (bob, bcsrf) = login(&f.app, "bob").await;
    let op = crate::protocol::AdminOp::SetRights { group: false, subject: "alice".into(), folder: "Interne".into(), rights: vec!["read".into()] };
    let req = Request::post("/api/admin").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &bob).header("X-CSRF", &bcsrf).body(Body::from(serde_json::to_string(&op).unwrap())).unwrap();
    call(&f.app, req).await;
    let (_, _, feed) = call(&f.app, get("/api/notifications", &alice)).await;
    let feed: rusty_server::notify::Feed = serde_json::from_str(&feed).unwrap();
    assert_eq!(feed.unread, 1);
    assert_eq!((feed.items[0].text.as_str(), feed.items[0].kind.as_str()), ("notify.rights", "admin"));
    let read = Request::post("/api/notifications/read").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &alice).header("X-CSRF", &csrf).body(Body::from("{\"all\":true}")).unwrap();
    assert_eq!(call(&f.app, read).await.0, StatusCode::NO_CONTENT);
    let (_, _, feed) = call(&f.app, get("/api/notifications", &alice)).await;
    assert_eq!(serde_json::from_str::<rusty_server::notify::Feed>(&feed).unwrap().unread, 0);
    // Type coupé dans le profil : plus de notification de ce type.
    let (_, h, _) = call(&f.app, form("/account", &alice, &format!("csrf={csrf}&op=notify&kind_share=on"))).await;
    assert_eq!(h.get(header::LOCATION).unwrap(), "/account?ok=1");
    assert!(!f.state.profiles.read().unwrap().get("alice").wants("admin"));
}

/// Standard de compatibilité (charte 14) : le serveur se présente sans connexion, répond par
/// l'erreur standard à une fonction qu'il ne connaît pas, et sert un programme qui annonce
/// son protocole.
#[tokio::test]
async fn server_tells_its_version_and_unknown_functions() {
    let f = fixture("compat");
    let (status, _, body) = call(&f.app, Request::get("/api/info").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    let info: rusty_core::compat::ApiInfo = serde_json::from_str(&body).unwrap();
    assert_eq!(info.app, crate::app::APP_ID);
    assert_eq!(info.protocol, checklist_core::protocol::compat::PROTOCOL);
    assert!(info.features.iter().any(|x| x == "copies"));

    let (status, _, body) = call(&f.app, Request::get("/api/fonction-future").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let err: rusty_core::compat::ApiError = serde_json::from_str(&body).unwrap();
    assert_eq!(err.error, rusty_core::compat::UNKNOWN_API);

    // Un programme qui annonce son protocole est servi normalement (protocole minimal 0).
    let req = Request::get("/api/info").header(rusty_core::compat::PROTOCOL_HEADER, "1").body(Body::empty()).unwrap();
    assert_eq!(call(&f.app, req).await.0, StatusCode::OK);
}

/// Imprimantes partagées : liste pour un compte connecté ; impression refusée sans session,
/// sans jeton anti-CSRF, sur une imprimante non partagée, ou pour autre chose qu'un PDF.
#[tokio::test]
async fn shared_printers_are_listed_and_guarded() {
    let f = fixture("printers");
    let (status, _, _) = call(&f.app, Request::get("/api/printers").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (cookie, csrf) = login(&f.app, "alice").await;
    let (status, _, body) = call(&f.app, get("/api/printers", &cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let list: Vec<checklist_core::protocol::ServerPrinter> = serde_json::from_str(&body).unwrap();
    assert_eq!(list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Imprimante partagée"]);
    let print = |printer: &str, csrf: &str, body: &'static [u8]| {
        Request::post(format!("/api/print?printer={}&title=Audit&copies=1", checklist_core::connection::enc(printer)))
            .header(header::COOKIE, &cookie)
            .header("x-csrf", csrf)
            .header(header::CONTENT_TYPE, "application/pdf")
            .body(Body::from(body))
            .unwrap()
    };
    assert_eq!(call(&f.app, print("Imprimante partagée", "faux", b"%PDF-1.4")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&f.app, print("Autre imprimante", &csrf, b"%PDF-1.4")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&f.app, print("Imprimante partagée", &csrf, b"pas un pdf")).await.0, StatusCode::BAD_REQUEST);
}

#[test]
fn personal_spaces_move_to_the_chosen_folder_never_merged() {
    let base = std::env::temp_dir().join(format!("rcl_move_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (from, to) = (base.join("a"), base.join("b"));
    std::fs::create_dir_all(from.join("u_alice")).unwrap();
    std::fs::write(from.join("u_alice/liste.md"), "- [ ] x").unwrap();
    assert_eq!(super::move_personal(&from, &to), Ok(1));
    assert!(to.join("u_alice/liste.md").is_file() && !from.join("u_alice").exists());
    // Dossier choisi déjà rempli : rien n'est mélangé.
    std::fs::create_dir_all(from.join("u_bob")).unwrap();
    assert_eq!(super::move_personal(&from, &to), Err("not_empty".into()));
    assert!(from.join("u_bob").is_dir());
    assert_eq!(super::move_personal(&from, &from.join("sous")), Err("inside".into()));
    // Réglage vide : dossier par défaut dans les données.
    let s = super::ServerSettings::default();
    assert_eq!(super::personal_root(&s, &base), base.join("server").join("personal"));
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn explorers_always_point_to_the_template_never_to_my_list() {
    let f = fixture("treepaths");
    let (cookie, csrf) = login(&f.app, "alice").await;
    // Alice commence une liste en écrivant dans le modèle.
    let body = r#"{"path":"Clients/visite.md","line":1,"state":"done"}"#;
    assert_eq!(call(&f.app, edit(&cookie, Some(&csrf), body)).await.0, StatusCode::OK);
    let copy = my_copy(&f, "alice", "Clients/visite.md");
    // Programme : la navigation donne le chemin du modèle, état « à commencer ».
    let (_, _, json) = call(&f.app, get("/api/browse?path=Clients", &cookie)).await;
    let b: crate::protocol::Browse = serde_json::from_str(&json).unwrap();
    let e = b.entries.iter().find(|e| e.name == "visite").expect("modèle listé");
    assert_eq!((e.path.as_str(), e.state.as_str(), e.lists), ("Clients/visite.md", "start", 1));
    // Web : la carte du dossier ouvre le modèle, jamais la liste.
    let (_, _, page) = call(&f.app, get("/f/Clients", &cookie)).await;
    assert!(page.contains("/l/Clients/visite%2Emd") && !page.contains(&copy.replace('.', "%2E")), "{page}");
    // Le modèle lu par le programme est le modèle lui-même (texte d'origine).
    let (_, _, json) = call(&f.app, get("/api/list?path=Clients%2Fvisite.md", &cookie)).await;
    let l: crate::protocol::ListData = serde_json::from_str(&json).unwrap();
    assert!(l.path == "Clients/visite.md" && l.text.contains("- [ ] Accueil") && !l.mine, "{l:?}");
}

#[test]
fn account_spaces_inside_a_shared_folder_are_never_visible() {
    let base = std::env::temp_dir().join(format!("rcl_hidden_srv_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let share = base.join("partage");
    std::fs::create_dir_all(share.join("Clients")).unwrap();
    std::fs::create_dir_all(share.join("comptes/u_alice")).unwrap();
    std::fs::write(share.join("comptes/u_alice/c-0123456789abcdef-Ma liste.md"), "# Ma liste\n").unwrap();
    // Dossier de données contenant le partage : seul son sous-dossier `server` est caché.
    let data = base.clone();
    let mounts = vec![Mount { at: String::new(), path: share.clone() }];
    let settings = super::ServerSettings { mounts: mounts.clone(), personal_dir: share.join("comptes"), hidden_folders: vec!["Clients".into()], ..Default::default() };
    let hidden = super::hidden_dirs(&settings, &data, &mounts);
    assert!(hidden.contains(&share.join("comptes")) && hidden.contains(&data.join("server")) && !hidden.contains(&data), "{hidden:?}");
    let store = Store::with_mounts(&mounts).with_hidden(&hidden);
    assert!(store.list_dir("").unwrap().is_empty(), "comptes (toujours) et Clients (choisi) cachés");
    assert!(store.read("comptes/u_alice/c-0123456789abcdef-Ma liste.md").is_none());
    let _ = std::fs::remove_dir_all(&base);
}
