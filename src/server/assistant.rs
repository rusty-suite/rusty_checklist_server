//! Assistant de rédaction exécuté par le serveur, pour la page web (le programme utilise son
//! propre modèle local et ne charge pas le serveur).
//!
//! - **Droit** « Assistant depuis le web » par compte (`Account::assistant`) ; un
//!   administrateur l'a toujours. Sans lui, la page renvoie vers le programme.
//! - **Modèle** : le même que le programme (`checklist_core::llm_model`), dans le dossier de
//!   données du serveur ; téléchargé ou supprimé par un administrateur (programme ou page web,
//!   voir `admin`). Chargé à la première demande, libéré après `IDLE_SECS` sans demande.
//! - **Une rédaction à la fois** : un petit serveur ne doit pas être saturé ; une deuxième
//!   demande reçoit « occupé » et la page réessaie plus tard.
//! - **Jamais appliqué ici** : le serveur rend une proposition vérifiée et sa différence avec
//!   la liste envoyée ; la page l'applique seulement sur accord, par l'enregistrement
//!   ordinaire de la structure (`/api/template` : mêmes droits, même contrôle de conflit).
//!
//! Les demandes ne sont pas écrites dans le journal (elles peuvent contenir des données
//! personnelles) : seulement qui a demandé et combien de temps la rédaction a pris.

use super::web::{csrf_ok, session, AppState};
use crate::assistant::Task;
use crate::protocol::{AssistantModel, AssistantStatus, Compute};
use axum::extract::{Query, State as AxState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Modèle libéré après ce temps sans demande (il occupe ≈ 1,5 Go de mémoire).
const IDLE_SECS: u64 = 15 * 60;
/// Résultat gardé pour la page ce temps-là au plus ; ensuite la place est libre.
const KEEP_SECS: u64 = 10 * 60;
/// Longueur maximale d'une demande et d'une liste envoyée.
const REQUEST_MAX: usize = 1000;
const BASE_MAX: usize = 200_000;

/// Rédaction (en cours ou terminée, en attente d'être lue).
struct Job {
    id: String,
    who: String,
    task: Task,
    base: Option<String>,
    partial: String,
    result: Option<Result<String, String>>,
    cancel: Arc<AtomicBool>,
    finished: u64,
}

#[derive(Default)]
struct Download {
    progress: Option<(u64, u64)>,
    error: String,
    cancel: Arc<AtomicBool>,
}

/// État de l'assistant du serveur (un seul par processus : le modèle aussi).
struct Hub {
    job: Mutex<Option<Job>>,
    /// Moteur du modèle (llama.cpp : carte graphique dédiée du serveur s'il en a une, sinon
    /// le processeur ; voir `checklist_core::engine`).
    engine: Mutex<Option<(Compute, Box<dyn crate::engine::Generator>)>>,
    /// Réglage « Calcul de l'IA » (lu dans `assistant.toml` du dossier de données).
    compute: Mutex<Option<Compute>>,
    /// Où le modèle a tourné la dernière fois (« cpu » ou nom de la carte).
    place: Mutex<String>,
    /// Instant de la dernière demande (libération du modèle inutilisé).
    last_use: AtomicU64,
    download: Mutex<Download>,
}

fn hub() -> &'static Hub {
    static H: OnceLock<Hub> = OnceLock::new();
    H.get_or_init(|| Hub { job: Mutex::new(None), engine: Mutex::new(None), compute: Mutex::new(None), place: Mutex::new(String::new()), last_use: AtomicU64::new(0), download: Mutex::new(Download::default()) })
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Le compte peut-il faire rédiger le serveur ?
pub fn allowed(st: &AppState, who: &str) -> bool {
    st.accounts.read().is_ok_and(|a| a.find(who).is_some_and(|x| x.admin || x.assistant))
}

pub fn installed(st: &AppState) -> bool {
    crate::llm_model::installed(&st.data_dir)
}

/// Une rédaction est en cours (pas seulement un résultat en attente).
fn busy() -> bool {
    hub().job.lock().is_ok_and(|j| j.as_ref().is_some_and(|j| j.result.is_none()))
}

/// Fichier du réglage « Calcul de l'IA » du serveur.
fn compute_file(st: &AppState) -> std::path::PathBuf {
    st.data_dir.join("assistant.toml")
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    #[serde(default)]
    compute: Compute,
}

/// Réglage « Calcul de l'IA » du serveur (automatique par défaut).
pub fn compute(st: &AppState) -> Compute {
    let mut c = hub().compute.lock().unwrap_or_else(|e| e.into_inner());
    *c.get_or_insert_with(|| std::fs::read_to_string(compute_file(st)).ok().and_then(|t| toml::from_str::<Saved>(&t).ok()).unwrap_or_default().compute)
}

/// Change le réglage « Calcul de l'IA » (enregistré) ; le modèle sera rechargé à la
/// prochaine demande.
pub fn set_compute(st: &AppState, compute: Compute) -> Result<(), &'static str> {
    let text = toml::to_string(&Saved { compute }).map_err(|_| "unknown")?;
    crate::document::write_atomic(&compute_file(st), &text).map_err(|_| "unknown")?;
    *hub().compute.lock().unwrap_or_else(|e| e.into_inner()) = Some(compute);
    Ok(())
}

/// État du modèle pour l'administration.
pub fn model_info(st: &AppState) -> AssistantModel {
    let d = hub().download.lock();
    AssistantModel {
        installed: installed(st),
        size: crate::llm_model::total_size(),
        downloading: d.as_ref().ok().and_then(|d| d.progress),
        error: d.as_ref().map(|d| d.error.clone()).unwrap_or_default(),
        compute: compute(st),
        devices: crate::engine::devices().into_iter().map(|d| (d.name, d.integrated)).collect(),
        place: hub().place.lock().map(|p| p.clone()).unwrap_or_default(),
    }
}

/// Télécharge le modèle (tâche de fond ; rien si déjà en cours) ou le supprime.
pub fn set_model(st: &AppState, install: bool) -> Result<(), &'static str> {
    let h = hub();
    if !install {
        if let Ok(d) = h.download.lock() {
            d.cancel.store(true, Ordering::Relaxed);
        }
        // Modèle chargé : libéré avant de retirer ses fichiers.
        if let Ok(mut e) = h.engine.lock() {
            *e = None;
        }
        return crate::llm_model::remove(&st.data_dir).map_err(|_| "unknown");
    }
    let mut d = h.download.lock().map_err(|_| "unknown")?;
    if d.progress.is_some() || installed(st) {
        return Ok(());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *d = Download { progress: Some((0, crate::llm_model::total_size())), error: String::new(), cancel: cancel.clone() };
    let dir = st.data_dir.clone();
    std::thread::spawn(move || {
        let r = crate::llm_model::download(
            &dir,
            &|done, total| {
                if let Ok(mut d) = hub().download.lock() {
                    d.progress = Some((done, total));
                }
            },
            &|| cancel.load(Ordering::Relaxed),
        );
        if let Ok(mut d) = hub().download.lock() {
            d.progress = None;
            d.error = r.err().unwrap_or_default();
        }
    });
    Ok(())
}

/// Libère le modèle s'il n'a pas servi depuis `IDLE_SECS` (appelé par la tâche de nuit et
/// après chaque rédaction, voir `start`).
fn release_if_idle() {
    let h = hub();
    if now().saturating_sub(h.last_use.load(Ordering::Relaxed)) >= IDLE_SECS && !busy() {
        if let Ok(mut e) = h.engine.lock() {
            *e = None;
        }
    }
}

// ─── API de la page ───────────────────────────────────────────────────────────

pub async fn api_status(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    Json(AssistantStatus { allowed: allowed(&st, &who), installed: installed(&st), busy: busy() }).into_response()
}

#[derive(Deserialize)]
pub struct StartRequest {
    /// `edit` (modifier la liste envoyée) ou `new` (nouvelle liste).
    task: String,
    request: String,
    #[serde(default)]
    earlier: Vec<String>,
    /// Liste à modifier (texte Markdown), pour `edit`.
    #[serde(default)]
    base: Option<String>,
    /// Profil d'écriture du compte à suivre.
    #[serde(default)]
    profile: Option<String>,
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(serde_json::json!({ "error": code }))).into_response()
}

pub async fn api_start(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Json(req): Json<StartRequest>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if !csrf_ok(&csrf, headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !allowed(&st, &who) {
        return error(StatusCode::FORBIDDEN, "right");
    }
    if !installed(&st) {
        return error(StatusCode::PRECONDITION_FAILED, "no_model");
    }
    let task = match req.task.as_str() {
        "edit" => Task::Edit,
        "spelling" => Task::Spelling,
        _ => Task::NewList,
    };
    let request = req.request.trim();
    let base = req.base.filter(|_| task.rewrites());
    if request.is_empty() || request.chars().count() > REQUEST_MAX || base.as_ref().is_some_and(|b| b.len() > BASE_MAX) || (task.rewrites() && base.is_none()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let profile = req.profile.as_deref().and_then(|n| super::web::profile_file(&st, &who, n)).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    let earlier: Vec<String> = req.earlier.into_iter().take(20).collect();
    let (system, user) = crate::assistant::prompt(task, request, &profile, base.as_deref(), &earlier);
    let max_tokens = crate::assistant::max_tokens(task, base.as_deref());
    let h = hub();
    let id = rusty_server::auth::random_token();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let Ok(mut slot) = h.job.lock() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        // Place libre : aucune rédaction, ou un résultat déjà ancien, ou celui du même
        // compte (sa page a envoyé une nouvelle demande). Une rédaction du même compte en
        // cours est arrêtée : sa place se libère au jeton suivant, la page réessaie.
        if let Some(j) = slot.as_ref() {
            let mine = j.who.eq_ignore_ascii_case(&who);
            if j.result.is_none() {
                if mine {
                    j.cancel.store(true, Ordering::Relaxed);
                }
                return error(StatusCode::CONFLICT, "busy");
            }
            if !mine && now().saturating_sub(j.finished) <= KEEP_SECS {
                return error(StatusCode::CONFLICT, "busy");
            }
        }
        *slot = Some(Job { id: id.clone(), who: who.clone(), task, base, partial: String::new(), result: None, cancel: cancel.clone(), finished: 0 });
    }
    h.last_use.store(now(), Ordering::Relaxed);
    let dir = crate::llm_model::dir(&st.data_dir);
    let wanted = compute(&st);
    let started = std::time::Instant::now();
    crate::activity!(st, "Assistant : rédaction demandée par {who}");
    let job_id = id.clone();
    std::thread::spawn(move || {
        let h = hub();
        let result = (|| {
            let mut engine = h.engine.lock().map_err(|_| "busy".to_string())?;
            // Réglage changé depuis le dernier chargement : ancien moteur libéré d'abord.
            if engine.as_ref().is_none_or(|(c, _)| *c != wanted) {
                *engine = None;
                *engine = Some((wanted, crate::engine::load(&dir, wanted)?));
            }
            let llm = &mut engine.as_mut().expect("modèle chargé").1;
            if let Ok(mut p) = h.place.lock() {
                *p = match llm.place() {
                    crate::engine::Place::Cpu => "cpu".to_string(),
                    crate::engine::Place::Gpu(name) => name,
                };
            }
            let mut last = std::time::Instant::now();
            llm.generate(&system, &user, max_tokens, &mut |t| {
                // Texte partiel rendu à la page quelques fois par seconde.
                if last.elapsed().as_millis() > 300 {
                    if let Ok(mut slot) = h.job.lock() {
                        if let Some(j) = slot.as_mut().filter(|j| j.id == job_id) {
                            j.partial = t.to_string();
                        }
                    }
                    last = std::time::Instant::now();
                }
                !cancel.load(Ordering::Relaxed)
            })
        })();
        if let Ok(mut slot) = h.job.lock() {
            match slot.as_mut().filter(|j| j.id == job_id) {
                Some(j) if !j.cancel.load(Ordering::Relaxed) => {
                    j.result = Some(result);
                    j.finished = now();
                }
                // Annulée (arrêt ou nouvelle demande du même compte) : place libérée.
                _ => *slot = None,
            }
        }
        log::info!("Assistant : rédaction terminée en {} s", started.elapsed().as_secs());
        h.last_use.store(now(), Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_secs(IDLE_SECS));
        release_if_idle();
    });
    Json(serde_json::json!({ "id": id })).into_response()
}

#[derive(Deserialize)]
pub struct JobQuery {
    id: String,
}

/// Où en est la rédaction : texte partiel, puis proposition vérifiée et sa différence.
pub async fn api_job(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Query(q): Query<JobQuery>) -> Response {
    let Some((who, _)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    let Ok(mut slot) = hub().job.lock() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    let Some(j) = slot.as_ref().filter(|j| j.id == q.id && j.who.eq_ignore_ascii_case(&who)) else { return error(StatusCode::NOT_FOUND, "gone") };
    let Some(result) = &j.result else { return Json(serde_json::json!({ "state": "writing", "partial": j.partial })).into_response() };
    let reply = match result.clone().and_then(|answer| {
        crate::assistant::check_for(j.task, &answer, j.base.as_deref()).map_err(|e| e.to_string())
    }) {
        Ok(md) => {
            // Liste d'avant relue et réécrite comme la proposition : une ancienne écriture
            // (`[x]` pour `[Validé]`…) n'apparaît pas comme un changement.
            let changes = j.base.as_deref().map(|b| {
                let before = crate::markdown::write(&crate::markdown::parse(b));
                crate::line_diff::diff(&before, &md).into_iter().map(|c| serde_json::to_value(c).unwrap_or_default()).collect::<Vec<_>>()
            });
            serde_json::json!({ "state": "done", "task": match j.task { Task::Edit => "edit", Task::Spelling => "spelling", Task::NewList => "new" }, "md": md, "changes": changes })
        }
        Err(e) => serde_json::json!({ "state": "error", "error": e }),
    };
    // Résultat lu : la place est libre pour la demande suivante.
    *slot = None;
    Json(reply).into_response()
}

#[derive(Deserialize)]
pub struct StopRequest {
    id: String,
}

pub async fn api_stop(AxState(st): AxState<Arc<AppState>>, headers: HeaderMap, Json(req): Json<StopRequest>) -> Response {
    let Some((who, csrf)) = session(&st, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if !csrf_ok(&csrf, headers.get("x-csrf").and_then(|v| v.to_str().ok()).unwrap_or("")) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Ok(slot) = hub().job.lock() {
        if let Some(j) = slot.as_ref().filter(|j| j.id == req.id && j.who.eq_ignore_ascii_case(&who)) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}
