//! Page « Serveur » : démarrer / arrêter la vue web, réglages (dossier des listes, port,
//! noms), adresses et empreinte du certificat, comptes, groupes et droits par dossier.
//! Les comptes et les droits s'appliquent tout de suite au serveur en marche.

use crate::app::App;
use crate::server::accounts::{valid_name, Group, Right, Rules, Source};
use crate::server::store::Mount;
use rusty_ui::{self as ui_kit, tokens as tk, ButtonKind, Text, Tone};

/// Saisies de la page (pas enregistrées).
#[derive(Default)]
pub struct ServerForm {
    pub new_name: String,
    pub new_password: String,
    pub new_admin: bool,
    pub new_group: String,
    pub domains: Option<String>,
    /// Nouveau mot de passe saisi, par compte.
    pub passwords: std::collections::HashMap<String, String>,
    /// Nouveau nom saisi, par groupe.
    pub renames: std::collections::HashMap<String, String>,
    /// Ajout d'un droit, par éditeur : (dossier choisi, droit choisi).
    pub rule_inputs: std::collections::HashMap<String, (usize, usize)>,
    /// Chemin tapé (« Autre dossier… »), par éditeur.
    pub rule_paths: std::collections::HashMap<String, String>,
    /// Dossiers de l'arborescence du serveur proposés dans les listes, et quand ils ont été lus.
    pub folders: Vec<String>,
    pub folders_at: f64,
    /// Suppression d'un compte en cours (fenêtre de confirmation).
    pub delete_flow: Option<DeleteFlow>,
    /// Résultat du dernier changement de mot de passe, affiché dans la carte des comptes
    /// (réussite, texte) : une notification passe trop vite pour savoir ce qui a été fait.
    pub notice: Option<(bool, String)>,
    /// Imprimantes de ce poste (lues en arrière-plan : `lpstat` peut être lent).
    pub system_printers: Option<Vec<rusty_core::print::Printer>>,
    pub printers_rx: Option<std::sync::mpsc::Receiver<Vec<rusty_core::print::Printer>>>,
}

/// Suppression d'un compte : espace personnel à supprimer ou non, export, mot à recopier.
pub struct DeleteFlow {
    pub name: String,
    pub delete_space: bool,
    pub word: String,
    pub typed: String,
    pub exported: Option<usize>,
}

/// Panneau « Mode service » ; renvoie `true` si le serveur tourne en service.
fn service_section(app: &mut App, ui: &mut egui::Ui) -> bool {
    use rusty_server::service::{Action, Controller, Service, State};
    use rusty_ui::{ServiceAction, ServiceLabels, ServiceView};
    let lang = app.lang.clone();
    if app.service.is_none() {
        app.service = Service::current(crate::app::APP_ID, crate::app::APP_NAME, &app.work_dir).map(Controller::new);
    }
    let Some(ctrl) = app.service.as_mut() else { return false };
    // État et fin des actions : relevés à chaque image par `App::service_tick`.
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
    let view = match ctrl.state() {
        None => ServiceView::Unknown,
        Some(State::NotInstalled) => ServiceView::NotInstalled,
        Some(State::Stopped) => ServiceView::Stopped,
        Some(State::Running(s)) => {
            let since = chrono::DateTime::from_timestamp(s.started as i64, 0).map(|d| d.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M").to_string()).unwrap_or_default();
            ServiceView::Running { since, urls: s.urls.clone() }
        }
    };
    let running = matches!(view, ServiceView::Running { .. });
    let busy = ctrl.busy();
    let (title, help, unknown, not_installed, stopped, running_t, install, restart, uninstall, working) = (
        lang.t("service.title"),
        lang.t("service.help"),
        lang.t("service.unknown"),
        lang.t("service.not_installed"),
        lang.t("service.stopped"),
        lang.t("service.running"),
        lang.t("service.install"),
        lang.t("service.restart"),
        lang.t("service.uninstall"),
        lang.t("service.working"),
    );
    let labels = ServiceLabels { title: &title, help: &help, unknown: &unknown, not_installed: &not_installed, stopped: &stopped, running: &running_t, install: &install, restart: &restart, uninstall: &uninstall, working: &working };
    let mut chosen = None;
    ui_kit::card(ui, |ui| chosen = rusty_ui::service_panel(ui, &labels, &view, busy));
    ui.add_space(tk::SPACE_3);
    if let Some(a) = chosen {
        // Installer : le serveur de la fenêtre s'arrête d'abord (le service prend le port).
        if a == ServiceAction::Install {
            app.stop_server();
        }
        let action = match a {
            ServiceAction::Install => Action::Install,
            ServiceAction::Restart => Action::Restart,
            ServiceAction::Uninstall => Action::Uninstall,
        };
        if let Some(c) = app.service.as_mut() {
            c.run(action);
        }
    }
    running
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang.clone();
    let running = app.server.is_some();
    ui.label(Text::Title.rich(lang.t("server.title")).color(tk::TEXT_PRIMARY));
    ui.label(Text::Body.rich(lang.t("server.intro")).color(tk::TEXT_SECONDARY));
    ui.add_space(tk::SPACE_3);

    // Aucun compte : personne ne peut se connecter (serveur neuf, ou comptes de l'ancien
    // Rusty Checklist non retrouvés). Créer un compte, ou reprendre l'ancien dossier.
    if app.accounts.read().is_ok_and(|a| a.accounts.is_empty()) {
        let mut pick = false;
        ui_kit::card(ui, |ui| {
            ui_kit::banner(ui, Tone::Warning, &lang.t("server.no_accounts"), Some(&lang.t("server.import_legacy_help")));
            ui.horizontal(|ui| {
                if ui_kit::button(ui, &lang.t("server.import_legacy"), ButtonKind::Secondary).clicked() {
                    pick = true;
                }
            });
        });
        ui.add_space(tk::SPACE_3);
        if pick {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                app.import_legacy_from(&dir);
            }
        }
    }

    network(app, ui);

    // ── Mode service (standard Rusty Suite) ───────────────────────────────────
    let in_service = service_section(app, ui);

    // ── État ──────────────────────────────────────────────────────────────────
    ui.label(Text::Overline.rich(lang.t("server.status")).color(tk::TEXT_SECONDARY));
    // Adresse de la vue web à ouvrir dans le navigateur : celle du serveur de la fenêtre, ou
    // celle annoncée par le service (fichier d'état).
    let web_url = if in_service {
        rusty_server::service::Service::current(crate::app::APP_ID, crate::app::APP_NAME, &app.work_dir).and_then(|s| match s.state() {
            rusty_server::service::State::Running(st) => st.urls.first().cloned(),
            _ => None,
        })
    } else {
        app.server.as_ref().and_then(|s| s.info.urls.first().cloned())
    };
    ui_kit::card(ui, |ui| {
        if in_service {
            // Le service tient déjà le port : la fenêtre ne lance pas un second serveur.
            ui.label(Text::Body.rich(lang.t("service.gui_disabled")).color(tk::TEXT_SECONDARY));
            if let Some(url) = &web_url {
                open_in_browser(ui, &lang, url);
            }
            return;
        }
        if let Some(server) = &app.server {
            ui_kit::banner(ui, Tone::Success, &lang.t("server.running"), Some(&lang.t("server.running_help")));
            for (i, url) in server.info.urls.iter().enumerate() {
                ui_kit::copy_value(ui, ("srv_url", i), url);
            }
            ui.label(Text::Label.rich(lang.t("server.fingerprint")).color(tk::TEXT_SECONDARY));
            ui_kit::copy_value(ui, "srv_fp", &server.info.fingerprint);
            if let Some(url) = &web_url {
                open_in_browser(ui, &lang, url);
            }
        } else {
            // Serveur arrêté : personne ne peut se connecter (ni navigateur ni client). On le
            // dit clairement, à côté du bouton « Démarrer ».
            ui_kit::banner(ui, Tone::Warning, &lang.t("server.stopped"), Some(&lang.t("server.stopped_help")));
        }
        ui.add_space(tk::SPACE_2);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (label, kind) = if running { (lang.t("server.stop"), ButtonKind::Secondary) } else { (lang.t("server.start"), ButtonKind::Primary) };
            if ui_kit::button(ui, &label, kind).clicked() {
                if running {
                    app.stop_server();
                } else {
                    app.start_server();
                }
            }
        });
    });

    // ── Réglages (modifiables serveur arrêté) ─────────────────────────────────
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("server.settings")).color(tk::TEXT_SECONDARY));
    let mut changed = false;
    ui_kit::card(ui, |ui| {
        ui.add_enabled_ui(!running, |ui| {
            let s = &mut app.settings.server;
            changed |= s.migrate();
            mounts_editor(ui, &mut s.mounts, &lang, &mut changed);
            ui_kit::row_separator(ui);
            ui_kit::setting_row(ui, &lang.t("server.port"), None, |ui| {
                changed |= ui.add(egui::DragValue::new(&mut s.port).range(1024..=65535)).changed();
            });
            ui_kit::setting_row(ui, &lang.t("server.machine"), Some(&lang.t("server.machine_help")), |ui| {
                let mut name = s.machine_name.clone();
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(180.0).char_limit(63));
                if r.changed() {
                    s.machine_name = machine_input(&name);
                    changed = true;
                }
                // Tirets en bord de nom retirés seulement en quittant le champ (sinon « mon- »
                // perdrait son tiret avant qu'on tape la suite).
                if r.lost_focus() {
                    let clean = rusty_server::net::dns_label(&s.machine_name);
                    if !clean.is_empty() && clean != s.machine_name {
                        s.machine_name = clean;
                        changed = true;
                    }
                }
            });
            let domains = app.server_form.domains.get_or_insert_with(|| s.extra_names.join(", "));
            ui_kit::setting_row(ui, &lang.t("server.domains"), Some(&lang.t("server.domains_help")), |ui| {
                if ui.add(egui::TextEdit::singleline(domains).desired_width(240.0).hint_text("listes.exemple.ch")).changed() {
                    s.extra_names = domains.split([',', ' ']).map(str::trim).filter(|d| !d.is_empty()).map(str::to_lowercase).collect();
                    changed = true;
                }
            });
            if let Some(bad) = s.extra_names.iter().find(|n| !rusty_server::net::valid_host_name(n)) {
                ui_kit::banner(ui, Tone::Warning, &lang.tf("server.bad_domain", &[("name", bad)]), None);
            }
            ui_kit::setting_row(ui, &lang.t("server.announce"), Some(&lang.t("server.announce_help")), |ui| {
                let text = lang.t(if s.announce { "settings.on" } else { "settings.off" });
                changed |= ui_kit::slider2(ui, &mut s.announce, &text).changed();
            });
        });
    });
    printers_card(app, ui, &lang, running, &mut changed);
    personal_card(app, ui, &lang, running, &mut changed);
    hidden_card(app, ui, &lang, running, &mut changed);
    maintenance_card(app, ui, &lang);
    activity_card(app, ui, &lang, &mut changed);
    if changed {
        app.save_settings();
    }
}

/// Carte « Espaces des comptes » : où le serveur range l'espace personnel de chaque compte
/// (un dossier `u_<compte>` : ses listes et copies de modèles). Changer de dossier y déplace
/// les espaces existants (jamais de fusion avec un dossier déjà rempli). Serveur arrêté.
fn personal_card(app: &mut App, ui: &mut egui::Ui, lang: &crate::lang::Lang, running: bool, changed: &mut bool) {
    let current = crate::server::personal_root(&app.settings.server, &app.work_dir);
    let custom = !app.settings.server.personal_dir.as_os_str().is_empty();
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("personal.title")).color(tk::TEXT_SECONDARY));
    let mut pick: Option<std::path::PathBuf> = None;
    ui_kit::card(ui, |ui| {
        ui.add(egui::Label::new(Text::Caption.rich(lang.t("personal.help")).color(tk::TEXT_SECONDARY)).wrap());
        ui_kit::copy_value(ui, "srv_personal_dir", &current.display().to_string());
        if !custom {
            ui.label(Text::Caption.rich(lang.t("personal.default")).color(tk::TEXT_MUTED));
        }
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui_kit::button_icon(ui, ui_kit::icons::phosphor::FOLDER_OPEN, &lang.t("personal.choose"), ButtonKind::Secondary).clicked() {
                    pick = rfd::FileDialog::new().pick_folder();
                }
                if custom && ui_kit::button(ui, &lang.t("personal.reset"), ButtonKind::Quiet).clicked() {
                    pick = Some(crate::server::default_personal_root(&app.work_dir));
                }
            });
        });
        if running {
            ui.label(Text::Caption.rich(lang.t("personal.stopped_only")).color(tk::TEXT_MUTED));
        }
    });
    let Some(new) = pick else { return };
    if new == current {
        return;
    }
    match crate::server::move_personal(&current, &new) {
        Ok(n) => {
            let default = crate::server::default_personal_root(&app.work_dir);
            app.settings.server.personal_dir = if new == default { std::path::PathBuf::new() } else { new.clone() };
            *changed = true;
            app.toasts.push(Tone::Success, lang.tf("personal.moved", &[("n", &n.to_string())]), new.display().to_string());
        }
        Err(e) => {
            let text = match e.as_str() {
                "not_empty" => lang.t("personal.not_empty"),
                "inside" => lang.t("personal.inside"),
                _ => e,
            };
            app.toasts.push(Tone::Error, lang.t("personal.move_failed"), text);
        }
    }
}

/// Carte « Dossiers cachés » : dossiers de l'arborescence jamais montrés ni ouverts (web et
/// programme). Le dossier des espaces des comptes et les données du serveur sont toujours
/// cachés, même placés dans un dossier partagé. Serveur arrêté (pris en compte au démarrage).
fn hidden_card(app: &mut App, ui: &mut egui::Ui, lang: &crate::lang::Lang, running: bool, changed: &mut bool) {
    let now = ui.input(|i| i.time);
    if app.server_form.folders.is_empty() || now - app.server_form.folders_at > 10.0 {
        let mut s = app.settings.server.clone();
        s.migrate();
        app.server_form.folders = crate::server::store::Store::with_mounts(&s.valid_mounts()).tree_dirs();
        app.server_form.folders_at = now;
    }
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("hidden.title")).color(tk::TEXT_SECONDARY));
    let choices: Vec<String> = app.server_form.folders.iter().filter(|f| !f.is_empty() && !app.settings.server.hidden_folders.contains(f)).cloned().collect();
    let id = egui::Id::new("srv_hidden_pick");
    let mut pick: usize = ui.ctx().data(|d| d.get_temp(id)).unwrap_or(0).min(choices.len().saturating_sub(1));
    let (mut add, mut remove) = (false, None);
    ui_kit::card(ui, |ui| {
        ui.add(egui::Label::new(Text::Caption.rich(lang.t("hidden.help")).color(tk::TEXT_SECONDARY)).wrap());
        ui.add_enabled_ui(!running, |ui| {
            if app.settings.server.hidden_folders.is_empty() {
                ui.label(Text::Body.rich(lang.t("hidden.none")).color(tk::TEXT_MUTED));
            }
            for (i, f) in app.settings.server.hidden_folders.iter().enumerate() {
                ui_kit::setting_row(ui, f, None, |ui| {
                    if ui_kit::button(ui, &lang.t("hidden.show"), ButtonKind::Quiet).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if !choices.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    if ui_kit::select(ui, "srv_hidden_select", &mut pick, &choices) {
                        ui.ctx().data_mut(|d| d.insert_temp(id, pick));
                    }
                    add = ui_kit::button(ui, &lang.t("hidden.hide"), ButtonKind::Secondary).clicked();
                });
            }
        });
        if running {
            ui.label(Text::Caption.rich(lang.t("personal.stopped_only")).color(tk::TEXT_MUTED));
        }
    });
    if let Some(i) = remove {
        app.settings.server.hidden_folders.remove(i);
        *changed = true;
    }
    if add {
        if let Some(f) = choices.get(pick) {
            app.settings.server.hidden_folders.push(f.clone());
            app.settings.server.hidden_folders.sort();
            *changed = true;
        }
    }
}

/// Carte « Maintenance » : vider les caches du serveur en marche, réparer les profils et
/// espaces des comptes endommagés (voir `server::repair`). Rien n'est jamais effacé : un
/// fichier illisible est mis de côté avant d'être recréé.
fn maintenance_card(app: &mut App, ui: &mut egui::Ui, lang: &crate::lang::Lang) {
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("maintenance.title")).color(tk::TEXT_SECONDARY));
    let (mut clear, mut repair) = (false, false);
    let running = app.server.is_some();
    ui_kit::card(ui, |ui| {
        ui_kit::setting_row(ui, &lang.t("maintenance.cache"), Some(&lang.t("maintenance.cache_help")), |ui| {
            clear = ui_kit::button_enabled(ui, running, &lang.t("maintenance.cache_button"), ButtonKind::Secondary).clicked();
        });
        ui_kit::row_separator(ui);
        ui_kit::setting_row(ui, &lang.t("maintenance.repair"), Some(&lang.t("maintenance.repair_help")), |ui| {
            repair = ui_kit::button(ui, &lang.t("maintenance.repair_button"), ButtonKind::Secondary).clicked();
        });
    });
    if clear {
        if let Some(s) = &app.server {
            s.clear_cache();
            app.toasts.push(Tone::Success, lang.t("maintenance.cache_done"), String::new());
        }
    }
    if repair {
        let root = crate::server::personal_root(&app.settings.server, &app.work_dir);
        let names: Vec<String> = app.accounts.read().map(|a| a.accounts.iter().map(|x| x.name.clone()).collect()).unwrap_or_default();
        let mut s = app.settings.server.clone();
        s.migrate();
        let tree = crate::server::store::Store::with_mounts(&s.valid_mounts());
        let in_tree = |p: &str| tree.resolve(p).is_some_and(|f| f.is_file());
        match crate::server::repair::repair(&app.work_dir, &root, &names, &in_tree) {
            Ok(r) => {
                // Serveur en marche : il relit ce qui vient d'être réparé.
                if let Some(s) = &app.server {
                    s.clear_cache();
                }
                if r.is_clean() {
                    app.toasts.push(Tone::Success, lang.t("maintenance.repair_clean"), String::new());
                } else {
                    let text = lang.tf(
                        "maintenance.repair_report",
                        &[
                            ("profiles", if r.profiles_reset { "1" } else { "0" }),
                            ("spaces", &r.spaces_created.to_string()),
                            ("indexes", &r.indexes_rebuilt.to_string()),
                            ("entries", &r.entries_removed.to_string()),
                            ("links", &r.links_fixed.to_string()),
                            ("files", &r.files_renamed.to_string()),
                        ],
                    );
                    app.toasts.push(Tone::Success, lang.t("maintenance.repair_done"), text);
                }
            }
            Err(e) => {
                app.toasts.push(Tone::Error, lang.t("maintenance.repair_failed"), e);
            }
        }
    }
}

/// Lit les imprimantes du poste en arrière-plan.
fn load_printers(app: &mut App, ctx: &egui::Context) {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(rusty_core::print::printers());
        ctx.request_repaint();
    });
    app.server_form.printers_rx = Some(rx);
}

/// Carte « Imprimantes partagées » : les imprimantes de ce poste que les comptes connectés
/// peuvent utiliser depuis le programme (papier et orientation du document gardés).
/// Modifiable serveur arrêté, comme les autres réglages (pris en compte au démarrage).
fn printers_card(app: &mut App, ui: &mut egui::Ui, lang: &crate::lang::Lang, running: bool, changed: &mut bool) {
    if let Some(v) = app.server_form.printers_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
        app.server_form.system_printers = Some(v);
        app.server_form.printers_rx = None;
    }
    if app.server_form.system_printers.is_none() && app.server_form.printers_rx.is_none() {
        load_printers(app, ui.ctx());
    }
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("printers.title")).color(tk::TEXT_SECONDARY));
    let mut refresh = false;
    ui_kit::card(ui, |ui| {
        ui.label(Text::Caption.rich(lang.t("printers.help")).color(tk::TEXT_SECONDARY));
        ui.add_enabled_ui(!running, |ui| {
            let shared = &mut app.settings.server.printers;
            match &app.server_form.system_printers {
                None => {
                    ui.spinner();
                }
                Some(list) => {
                    if list.is_empty() {
                        ui.label(Text::Body.rich(lang.t("printers.none")).color(tk::TEXT_MUTED));
                    }
                    for p in list {
                        let mut on = shared.contains(&p.name);
                        ui_kit::setting_row(ui, &p.name, None, |ui| {
                            let text = lang.t(if on { "settings.on" } else { "settings.off" });
                            if ui_kit::slider2(ui, &mut on, &text).changed() {
                                if on {
                                    shared.push(p.name.clone());
                                } else {
                                    shared.retain(|n| n != &p.name);
                                }
                                *changed = true;
                            }
                        });
                    }
                    // Partagées mais plus présentes sur le poste (retirée, renommée) : à retirer.
                    let missing: Vec<String> = shared.iter().filter(|n| !list.iter().any(|p| &p.name == *n)).cloned().collect();
                    for name in missing {
                        ui_kit::setting_row(ui, &name, Some(&lang.t("printers.missing")), |ui| {
                            if ui_kit::button(ui, &lang.t("printers.remove"), ButtonKind::Quiet).clicked() {
                                shared.retain(|n| n != &name);
                                *changed = true;
                            }
                        });
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            refresh = ui_kit::button_icon(ui, ui_kit::icons::phosphor::ARROWS_CLOCKWISE, &lang.t("printers.refresh"), ButtonKind::Secondary).clicked();
        });
    });
    if refresh {
        app.server_form.system_printers = None;
        load_printers(app, ui.ctx());
    }
}

/// Carte « Journal d'activité » : durée de conservation, export automatique tous les X jours
/// (dossier choisi) et export à la demande. Les réglages s'appliquent sans redémarrer : le
/// serveur (fenêtre ou service) les relit chaque heure.
fn activity_card(app: &mut App, ui: &mut egui::Ui, lang: &crate::lang::Lang, changed: &mut bool) {
    use crate::server::activity::Activity;
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("activity.title")).color(tk::TEXT_SECONDARY));
    let dir = Activity::dir_of(&app.work_dir);
    let mut export_now = false;
    ui_kit::card(ui, |ui| {
        ui.label(Text::Caption.rich(lang.t("activity.help")).color(tk::TEXT_SECONDARY));
        let s = &mut app.settings.server.activity;
        ui_kit::setting_row(ui, &lang.t("activity.retention"), Some(&lang.t("activity.retention_help")), |ui| {
            *changed |= ui.add(egui::DragValue::new(&mut s.retention_days).range(0..=3650).suffix(format!(" {}", lang.t("activity.days")))).changed();
        });
        ui_kit::setting_row(ui, &lang.t("activity.auto_export"), Some(&lang.t("activity.auto_export_help")), |ui| {
            *changed |= ui.add(egui::DragValue::new(&mut s.export_every_days).range(0..=365).suffix(format!(" {}", lang.t("activity.days")))).changed();
        });
        ui_kit::setting_row(ui, &lang.t("activity.export_dir"), None, |ui| {
            let shown = if s.export_dir.as_os_str().is_empty() { lang.t("activity.no_dir") } else { s.export_dir.display().to_string() };
            ui.label(Text::Body.rich(shown).color(tk::TEXT_PRIMARY));
            if ui_kit::button(ui, &lang.t("activity.choose"), ButtonKind::Secondary).clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    s.export_dir = d;
                    *changed = true;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            export_now = ui_kit::button_icon(ui, ui_kit::icons::phosphor::FILE_ZIP, &lang.t("activity.export_now"), ButtonKind::Secondary).clicked();
            if dir.is_dir() && ui_kit::button(ui, &lang.t("activity.open_dir"), ButtonKind::Quiet).clicked() {
                ui_kit::open_path(&dir.display().to_string());
            }
            let days = Activity::files(&dir).len();
            ui.label(Text::Caption.rich(lang.t("activity.days_kept").replace("{n}", &days.to_string())).color(tk::TEXT_MUTED));
        });
    });
    if export_now {
        if let Some(dest) = rfd::FileDialog::new().set_file_name(Activity::export_name()).add_filter("Zip", &["zip"]).save_file() {
            match Activity::export_zip(&dir, &dest) {
                Ok(n) => app.toasts.push(Tone::Success, lang.t("activity.exported").replace("{n}", &n.to_string()), dest.display().to_string()),
                Err(e) => app.toasts.push(Tone::Error, lang.t("activity.export_failed"), e),
            };
        }
    }
}

/// Page « Comptes » : comptes, groupes et droits par dossier, à part de la page Serveur.
pub fn accounts_page(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang.clone();
    ui.label(Text::Title.rich(lang.t("accounts_page.title")).color(tk::TEXT_PRIMARY));
    ui.label(Text::Body.rich(lang.t("accounts_page.intro")).color(tk::TEXT_SECONDARY));
    accounts(app, ui);
    crate::ui::backup::card(app, ui);
}

/// Serveurs Rusty Checklist trouvés sur le réseau local : ouverture dans le navigateur, avec
/// l'empreinte annoncée pour vérifier le certificat présenté.
fn network(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang.clone();
    app.discovery.poll();
    if !app.discovery.done && !app.discovery.searching() {
        app.discovery.start(ui.ctx());
    }
    let own = app.server.as_ref().map(|s| s.info.fingerprint.clone());
    ui.label(Text::Overline.rich(lang.t("server.network")).color(tk::TEXT_SECONDARY));
    ui_kit::card(ui, |ui| {
        ui.label(Text::Body.rich(lang.t("server.network_help")).color(tk::TEXT_SECONDARY));
        ui.add_space(tk::SPACE_2);
        if let Some(e) = &app.discovery.error {
            ui_kit::banner(ui, Tone::Warning, &lang.t("server.network_failed"), Some(e));
        } else if app.discovery.found.is_empty() && app.discovery.done {
            ui.label(Text::Body.rich(lang.t("server.network_none")).color(tk::TEXT_SECONDARY));
        }
        for (i, remote) in app.discovery.found.iter().enumerate() {
            ui.add_space(tk::SPACE_1);
            ui.horizontal(|ui| {
                ui.label(Text::Label.rich(&remote.name).color(tk::TEXT_PRIMARY));
                if own.as_deref() == Some(remote.fingerprint.as_str()) {
                    ui.label(Text::Caption.rich(lang.t("server.network_self")).color(tk::ACCENT_TEAL_TEXT));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(url) = remote.urls.first() {
                        if ui_kit::button(ui, &lang.t("server.network_open"), ButtonKind::Secondary).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                });
            });
            for (j, url) in remote.urls.iter().enumerate() {
                ui_kit::copy_value(ui, ("net_url", i * 100 + j), url);
            }
            if !remote.fingerprint.is_empty() {
                ui.label(Text::Caption.rich(lang.t("server.fingerprint")).color(tk::TEXT_SECONDARY));
                ui_kit::copy_value(ui, ("net_fp", i), &remote.fingerprint);
            }
        }
        ui.add_space(tk::SPACE_2);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if app.discovery.searching() {
                ui.spinner();
                ui.label(Text::Body.rich(lang.t("server.network_searching")).color(tk::TEXT_SECONDARY));
            } else if ui_kit::button(ui, &lang.t("server.network_refresh"), ButtonKind::Secondary).clicked() {
                app.discovery.start(ui.ctx());
            }
        });
    });
    ui.add_space(tk::SPACE_3);
}

/// Dossiers partagés : chacun (ou un lecteur entier) placé dans l'arborescence montrée aux
/// utilisateurs. Glisser des dossiers de l'Explorateur les ajoute ; la place se règle dans
/// le champ de gauche (« Technique/Audits » : dossier « Audits » dans un dossier virtuel
/// « Technique » ; vide : à la racine). Un aperçu montre l'arborescence obtenue.
fn mounts_editor(ui: &mut egui::Ui, mounts: &mut Vec<Mount>, lang: &crate::lang::Lang, changed: &mut bool) {
    ui.label(Text::LabelStrong.rich(lang.t("server.mounts")).color(tk::TEXT_PRIMARY));
    ui.label(Text::Caption.rich(lang.t("server.mounts_help")).color(tk::TEXT_SECONDARY));
    let mut op: Option<(usize, i8)> = None;
    let count = mounts.len();
    for (i, m) in mounts.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let mut at = m.at.clone();
            let r = ui.add(egui::TextEdit::singleline(&mut at).desired_width(150.0).hint_text(lang.t("server.mount_root")).char_limit(240));
            if r.changed() {
                m.at = at;
                *changed = true;
            }
            ui.label(ui_kit::icons::rich(ui_kit::icons::phosphor::ARROW_RIGHT, 14.0).color(tk::TEXT_MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui_kit::icon_button(ui, ui_kit::icons::phosphor::TRASH, &lang.t("server.delete")).clicked() {
                    op = Some((i, 0));
                }
                ui.add_enabled_ui(i + 1 < count, |ui| {
                    if ui_kit::icon_button(ui, ui_kit::icons::phosphor::ARROW_DOWN, &lang.t("editor.down")).clicked() {
                        op = Some((i, 1));
                    }
                });
                ui.add_enabled_ui(i > 0, |ui| {
                    if ui_kit::icon_button(ui, ui_kit::icons::phosphor::ARROW_UP, &lang.t("editor.up")).clicked() {
                        op = Some((i, -1));
                    }
                });
                let mut path = m.path.display().to_string();
                match ui_kit::path_field(ui, ("srv_mount", i), &mut path, true) {
                    ui_kit::PathAction::Browse => {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            m.path = dir;
                            *changed = true;
                        }
                    }
                    _ if path != m.path.display().to_string() => {
                        m.path = path.into();
                        *changed = true;
                    }
                    _ => {}
                }
            });
        });
        if crate::server::store::mount_point(&m.at).is_none() {
            ui_kit::banner(ui, Tone::Warning, &lang.tf("server.mount_bad_place", &[("place", &m.at)]), None);
        } else if !m.path.is_dir() {
            ui_kit::banner(ui, Tone::Warning, &lang.tf("server.mount_missing", &[("path", &m.path.display().to_string())]), None);
        }
    }
    match op {
        Some((i, 0)) => {
            mounts.remove(i);
            *changed = true;
        }
        Some((i, d)) => {
            let j = if d < 0 { i - 1 } else { i + 1 };
            mounts.swap(i, j);
            *changed = true;
        }
        None => {}
    }
    ui.add_space(tk::SPACE_1);
    ui.label(Text::Caption.rich(lang.t("server.mounts_drop")).color(tk::TEXT_SECONDARY));
    match ui_kit::drop_zone(ui, 64.0) {
        ui_kit::DropResult::Dropped(paths) => {
            for p in paths.into_iter().filter(|p| p.is_dir()) {
                add_mount(mounts, p);
                *changed = true;
            }
        }
        ui_kit::DropResult::Browse => {
            if let Some(dirs) = rfd::FileDialog::new().pick_folders() {
                for d in dirs {
                    add_mount(mounts, d);
                    *changed = true;
                }
            }
        }
        ui_kit::DropResult::None => {}
    }
    if !mounts.is_empty() {
        ui.add_space(tk::SPACE_2);
        ui.label(Text::Label.rich(lang.t("server.mounts_preview")).color(tk::TEXT_SECONDARY));
        for (depth, name, real) in tree_preview(mounts) {
            ui.horizontal(|ui| {
                ui.add_space(depth as f32 * 18.0);
                let icon = if real.is_some() { ui_kit::icons::phosphor::FOLDER } else { ui_kit::icons::phosphor::FOLDER_DASHED };
                ui.label(ui_kit::icons::rich(icon, 15.0).color(tk::ACCENT_RUST));
                let label = if name.is_empty() { lang.t("server.mount_root") } else { name };
                ui.label(Text::Body.rich(label).color(tk::TEXT_PRIMARY));
                if let Some(path) = real {
                    ui.label(Text::MonoSmall.rich(path).color(tk::ACCENT_TEAL_TEXT));
                }
            });
        }
    }
}

/// Ajoute un dossier déposé, placé sous son nom (lecteur : sa lettre), sans doublon.
fn add_mount(mounts: &mut Vec<Mount>, path: std::path::PathBuf) {
    if mounts.iter().any(|m| m.path == path) {
        return;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| {
        // « D:\ » : pas de nom de dossier, on prend la lettre du lecteur.
        path.to_string_lossy().chars().take_while(|c| c.is_alphanumeric()).collect()
    });
    let base = if crate::server::store::safe_segment(&name) { name } else { "Dossier".to_string() };
    let mut at = base.clone();
    let mut n = 2;
    while mounts.iter().any(|m| m.at.eq_ignore_ascii_case(&at)) {
        at = format!("{base} {n}");
        n += 1;
    }
    mounts.push(Mount { at, path });
}

/// Aperçu de l'arborescence : (profondeur, nom, dossier réel s'il est monté là), dossiers
/// virtuels intermédiaires compris, dans l'ordre alphabétique.
pub fn tree_preview(mounts: &[Mount]) -> Vec<(usize, String, Option<String>)> {
    use std::collections::BTreeMap;
    let mut nodes: BTreeMap<Vec<String>, Option<String>> = BTreeMap::new();
    for m in mounts {
        let Some(at) = crate::server::store::mount_point(&m.at) else { continue };
        let segs: Vec<String> = at.split('/').filter(|s| !s.is_empty()).map(str::to_string).collect();
        for k in 1..segs.len() {
            nodes.entry(segs[..k].to_vec()).or_insert(None);
        }
        nodes.entry(segs).or_insert_with(|| Some(m.path.display().to_string()));
    }
    nodes.into_iter().map(|(segs, real)| (segs.len().saturating_sub(1), segs.last().cloned().unwrap_or_default(), real)).collect()
}

/// Saisie du nom de machine : minuscules, chiffres et tirets (espace et `_` deviennent `-`),
/// sans retirer les tirets en bord pendant la frappe.
fn machine_input(text: &str) -> String {
    text.to_ascii_lowercase().chars().filter_map(|c| match c {
        'a'..='z' | '0'..='9' | '-' => Some(c),
        ' ' | '_' | '.' => Some('-'),
        _ => None,
    }).collect()
}

/// Comptes et groupes. Un compte a des **droits propres** (dossier → droit) et peut être
/// **membre de groupes** qui lui donnent les leurs ; le résumé montre le droit effectif de
/// chaque dossier et d'où il vient. Un groupe se gère aussi de son côté (droits, membres).
fn accounts(app: &mut App, ui: &mut egui::Ui) {
    let lang = app.lang.clone();
    ui.add_space(tk::SPACE_3);
    ui.label(Text::Overline.rich(lang.t("server.accounts")).color(tk::TEXT_SECONDARY));
    ui.label(Text::Caption.rich(lang.t("server.accounts_help")).color(tk::TEXT_SECONDARY));
    rights_legend(ui, &lang);
    let right_labels: Vec<String> = Right::ALL.iter().map(|r| lang.t(r.key())).collect();
    // Dossiers proposés dans les listes de choix : l'arborescence du serveur (relue au plus
    // toutes les 10 s), plus les dossiers déjà cités par des droits.
    let now = ui.input(|i| i.time);
    if app.server_form.folders.is_empty() || now - app.server_form.folders_at > 10.0 {
        let mut s = app.settings.server.clone();
        s.migrate();
        app.server_form.folders = crate::server::store::Store::with_mounts(&s.valid_mounts()).tree_dirs();
        app.server_form.folders_at = now;
    }
    let mut save = false;
    let mut error: Option<String> = None;
    let mut rename_account: Option<(String, String)> = None;
    // Retour affiché dans la carte des comptes (voir `ServerForm::notice`).
    let mut notice: Option<(bool, String)> = None;
    let mut changed_password: Option<String> = None;
    let app_dir = app.work_dir.clone();
    {
        let Ok(mut acc) = app.accounts.write() else { return };
        let form = &mut app.server_form;
        let mut folders = form.folders.clone();
        for f in acc.accounts.iter().flat_map(|a| a.rights.keys()).chain(acc.groups.iter().flat_map(|g| g.rights.keys())) {
            let f = crate::server::accounts::norm_folder(f);
            if !folders.contains(&f) {
                folders.push(f);
            }
        }
        folders.sort_by_key(|f| f.to_lowercase());
        let group_names: Vec<String> = acc.groups.iter().map(|g| g.name.clone()).collect();

        // ── Comptes ───────────────────────────────────────────────────────────
        ui_kit::card(ui, |ui| {
            if acc.accounts.is_empty() {
                ui_kit::banner(ui, Tone::Info, &lang.t("server.no_account"), None);
            }
            if let Some((ok, text)) = form.notice.clone() {
                ui_kit::banner(ui, if ok { Tone::Success } else { Tone::Error }, &text, None);
            }
            let mut delete = None;
            let names: Vec<String> = acc.accounts.iter().map(|a| a.name.clone()).collect();
            for name in &names {
                let effective = acc.effective(name);
                let Some(a) = acc.accounts.iter_mut().find(|a| &a.name == name) else { continue };
                let mut title = a.name.clone();
                if a.admin {
                    title.push_str(&format!(" · {}", lang.t("server.admin")));
                }
                if !a.groups.is_empty() {
                    title.push_str(&format!(" · {}", a.groups.join(", ")));
                }
                egui::CollapsingHeader::new(Text::BodyStrong.rich(title)).id_salt(("acc", name.as_str())).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        save |= ui.checkbox(&mut a.admin, lang.t("server.admin")).changed();
                        // Droit « Assistant depuis le web » (inutile pour un administrateur : il l'a).
                        ui.add_enabled_ui(!a.admin, |ui| {
                            save |= ui.checkbox(&mut a.assistant, lang.t("server.assistant")).on_hover_text(lang.t("assistant.right_help")).changed();
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui_kit::button(ui, &lang.t("server.delete"), ButtonKind::Quiet).clicked() {
                                delete = Some(name.clone());
                            }
                        });
                    });
                    // Renommer (droits, groupes, listes partagées et espace personnel suivent).
                    ui.horizontal_wrapped(|ui| {
                        let field = form.renames.entry(format!("acc:{name}")).or_insert_with(|| name.clone());
                        ui.add(egui::TextEdit::singleline(field).desired_width(160.0).char_limit(64));
                        if ui_kit::button(ui, &lang.t("server.rename"), ButtonKind::Secondary).clicked() && field.trim() != name {
                            rename_account = Some((name.clone(), field.trim().to_string()));
                        }
                    });
                    // Nouveau mot de passe (le champ est propre à ce compte).
                    ui.horizontal_wrapped(|ui| {
                        let pw = form.passwords.entry(name.clone()).or_default();
                        // Longueur minimale montrée dans le champ : un mot de passe trop court est
                        // refusé (rien n'est changé), il faut le savoir avant de cliquer.
                        let hint = lang.t("server.new_password_min").replace("{n}", &rusty_server::auth::MIN_PASSWORD.to_string());
                        ui_kit::password_field(ui, pw, None, Some(&hint));
                        if ui_kit::button(ui, &lang.t("server.change_password"), ButtonKind::Secondary).clicked() {
                            if pw.chars().count() < rusty_server::auth::MIN_PASSWORD {
                                notice = Some((false, lang.t("server.error_password")));
                            } else {
                                match rusty_server::auth::hash_password(pw) {
                                    Ok(h) => {
                                        a.password_hash = h;
                                        pw.clear();
                                        save = true;
                                        changed_password = Some(name.clone());
                                    }
                                    Err(e) => notice = Some((false, e)),
                                }
                            }
                        }
                    });
                    if a.admin {
                        ui.label(Text::Caption.rich(lang.t("server.admin_all")).color(tk::ACCENT_RUST));
                    }
                    ui.label(Text::LabelStrong.rich(lang.t("server.own_rights")).color(tk::TEXT_PRIMARY));
                    rules_editor(ui, &format!("acc:{name}"), &mut a.rights, form, &folders, &right_labels, &lang, &mut save);
                    ui.label(Text::LabelStrong.rich(lang.t("server.member_of")).color(tk::TEXT_PRIMARY));
                    if group_names.is_empty() {
                        ui.label(Text::Caption.rich(lang.t("server.no_group_yet")).color(tk::TEXT_MUTED));
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for g in &group_names {
                                let mut member = a.groups.iter().any(|x| x.eq_ignore_ascii_case(g));
                                if ui.checkbox(&mut member, g).changed() {
                                    a.groups.retain(|x| !x.eq_ignore_ascii_case(g));
                                    if member {
                                        a.groups.push(g.clone());
                                    }
                                    save = true;
                                }
                            }
                        });
                    }
                    effective_rights(ui, &effective, &lang);
                    let lists = crate::server::offboard::personal_lists(&app_dir, name);
                    ui.horizontal(|ui| {
                        ui.label(Text::LabelStrong.rich(lang.t("accounts_page.space")).color(tk::TEXT_PRIMARY));
                        ui.label(Text::Caption.rich(lang.tf("accounts_page.space_count", &[("n", &lists.len().to_string())])).color(tk::TEXT_SECONDARY));
                        let dir = crate::server::offboard::personal_dir(&app_dir, name);
                        if dir.is_dir() && ui_kit::button(ui, &lang.t("accounts_page.open_space"), ButtonKind::Quiet).clicked() {
                            ui_kit::open_path(&dir.display().to_string());
                        }
                    });
                });
            }
            if let Some(name) = delete {
                form.delete_flow = Some(DeleteFlow { name, delete_space: false, word: crate::server::offboard::confirmation_word(), typed: String::new(), exported: None });
            }
            ui_kit::row_separator(ui);
            // Nouveau compte.
            ui.label(Text::LabelStrong.rich(lang.t("server.add_account")).color(tk::TEXT_PRIMARY));
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut form.new_name).desired_width(140.0).hint_text(lang.t("web.user")).char_limit(64));
                ui_kit::password_field(ui, &mut form.new_password, None, Some(&lang.t("web.password")));
                ui.checkbox(&mut form.new_admin, lang.t("server.admin"));
                if ui_kit::button(ui, &lang.t("server.add_account"), ButtonKind::Primary).clicked() {
                    let name = form.new_name.trim().to_string();
                    if acc.find(&name).is_some() {
                        error = Some(lang.t("server.error_exists"));
                    } else {
                        match acc.set_password(&name, &form.new_password) {
                            Ok(()) => {
                                if let Some(a) = acc.accounts.iter_mut().find(|a| a.name == name) {
                                    a.admin = form.new_admin;
                                }
                                form.new_name.clear();
                                form.new_password.clear();
                                save = true;
                            }
                            Err(e) => error = Some(lang.t(&format!("server.error_{e}"))),
                        }
                    }
                }
            });
        });

        // ── Groupes ───────────────────────────────────────────────────────────
        ui.add_space(tk::SPACE_3);
        ui.label(Text::Overline.rich(lang.t("server.groups")).color(tk::TEXT_SECONDARY));
        ui.label(Text::Caption.rich(lang.t("server.groups_help")).color(tk::TEXT_SECONDARY));
        ui_kit::card(ui, |ui| {
            let account_names: Vec<String> = acc.accounts.iter().map(|a| a.name.clone()).collect();
            let (mut delete, mut rename, mut membership) = (None, None, Vec::new());
            for g in &group_names {
                let members: Vec<String> = acc.accounts.iter().filter(|a| a.groups.iter().any(|x| x.eq_ignore_ascii_case(g))).map(|a| a.name.clone()).collect();
                let title = format!("{g} · {}", lang.tf("server.members_count", &[("n", &members.len().to_string())]));
                let Some(group) = acc.groups.iter_mut().find(|x| &x.name == g) else { continue };
                egui::CollapsingHeader::new(Text::BodyStrong.rich(title)).id_salt(("grp", g.as_str())).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let field = form.renames.entry(g.clone()).or_insert_with(|| g.clone());
                        ui.add(egui::TextEdit::singleline(field).desired_width(160.0).char_limit(64));
                        if ui_kit::button(ui, &lang.t("server.rename"), ButtonKind::Secondary).clicked() && field.trim() != g {
                            rename = Some((g.clone(), field.trim().to_string()));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui_kit::button(ui, &lang.t("server.delete"), ButtonKind::Quiet).clicked() {
                                delete = Some(g.clone());
                            }
                        });
                    });
                    ui.label(Text::LabelStrong.rich(lang.t("server.group_rights")).color(tk::TEXT_PRIMARY));
                    rules_editor(ui, &format!("grp:{g}"), &mut group.rights, form, &folders, &right_labels, &lang, &mut save);
                    ui.label(Text::LabelStrong.rich(lang.t("server.members")).color(tk::TEXT_PRIMARY));
                    if account_names.is_empty() {
                        ui.label(Text::Caption.rich(lang.t("server.no_account")).color(tk::TEXT_MUTED));
                    }
                    ui.horizontal_wrapped(|ui| {
                        for name in &account_names {
                            let mut member = members.contains(name);
                            if ui.checkbox(&mut member, name).changed() {
                                membership.push((name.clone(), g.clone(), member));
                            }
                        }
                    });
                });
            }
            for (name, g, member) in membership {
                acc.set_member(&name, &g, member);
                save = true;
            }
            if let Some(g) = delete {
                acc.remove_group(&g);
                save = true;
            }
            if let Some((old, new)) = rename {
                match acc.rename_group(&old, &new) {
                    Ok(()) => {
                        form.renames.remove(&old);
                        save = true;
                    }
                    Err(e) => error = Some(lang.t(&format!("server.error_{e}"))),
                }
            }
            ui_kit::row_separator(ui);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut form.new_group).desired_width(160.0).hint_text(lang.t("server.group_name")).char_limit(64));
                if ui_kit::button(ui, &lang.t("server.add_group"), ButtonKind::Secondary).clicked() {
                    let name = form.new_group.trim().to_string();
                    if !valid_name(&name) {
                        error = Some(lang.t("server.error_name"));
                    } else if acc.groups.iter().any(|g| g.name.eq_ignore_ascii_case(&name)) {
                        error = Some(lang.t("server.error_exists"));
                    } else {
                        acc.groups.push(Group { name, rights: Default::default() });
                        form.new_group.clear();
                        save = true;
                    }
                }
            });
        });
        if save {
            match acc.save(&app.work_dir) {
                Err(e) => {
                    // Fichier des comptes non écrit (droits, disque plein…) : rien n'a changé
                    // pour le serveur ; la cause est montrée telle quelle.
                    notice = Some((false, format!("{} : {e}", lang.t("server.error_save_accounts"))));
                    error = Some(e);
                }
                Ok(()) => {
                    // Vérifié en relisant le fichier : c'est lui que le serveur (ou le service)
                    // utilise pour les connexions.
                    if let Some(name) = &changed_password {
                        let on_disk = crate::server::accounts::Accounts::load(&app.work_dir);
                        let same = on_disk.find(name).map(|a| a.password_hash.clone()) == acc.find(name).map(|a| a.password_hash.clone());
                        notice = Some(if same { (true, lang.t("server.password_changed").replace("{name}", name)) } else { (false, lang.t("server.error_save_accounts")) });
                    }
                }
            }
        }
    }
    if let Some(n) = notice {
        app.server_form.notice = Some(n);
    }
    // Renommage hors du verrou des comptes (il touche aussi aux partages et aux dossiers).
    if let Some((old, new)) = rename_account {
        let shares = app.server.as_ref().map(|s| s.shares());
        match crate::server::offboard::rename_account(&app.work_dir, &app.accounts, shares, &old, &new) {
            Ok(_) => {
                app.server_form.renames.remove(&format!("acc:{old}"));
                app.toasts.push(Tone::Success, lang.t("server.account_renamed"), new);
            }
            Err(e) => error = Some(lang.t(&format!("server.error_{e}"))),
        }
    }
    if let Some(e) = error {
        app.toasts.push(Tone::Error, lang.t("server.error"), e);
    }
    delete_dialog(app, ui.ctx());
}

/// Fenêtre de suppression d'un compte : listes transmises (à la première personne invitée),
/// espace personnel supprimé ou non (export proposé avant), mot aléatoire à recopier.
fn delete_dialog(app: &mut App, ctx: &egui::Context) {
    let lang = app.lang.clone();
    let Some(flow) = app.server_form.delete_flow.as_mut() else { return };
    let name = flow.name.clone();
    let planned = {
        let acc = app.accounts.read().map(|a| a.clone()).unwrap_or_default();
        let shares = match &app.server {
            Some(s) => s.shares().read().map(|s| s.clone()).unwrap_or_default(),
            None => crate::server::shares::Shares::load(&app.work_dir),
        };
        crate::server::offboard::owned_lists(&shares, &name, &acc)
    };
    let lists = crate::server::offboard::personal_lists(&app.work_dir, &name);
    let mut open = true;
    let (mut confirm, mut export) = (false, false);
    // Mot recopié (lu avant la fenêtre : les deux parties de la fenêtre ne peuvent pas le tenir).
    let word_ok = flow.typed.trim() == flow.word;
    ui_kit::dialog(
        ctx,
        "delete_account",
        ui_kit::icons::phosphor::WARNING,
        &lang.tf("accounts_page.delete_title", &[("name", &name)]),
        &mut open,
        |ui| {
            ui.label(Text::LabelStrong.rich(lang.t("accounts_page.transfer_title")).color(tk::TEXT_PRIMARY));
            if planned.is_empty() {
                ui.label(Text::Caption.rich(lang.t("accounts_page.transfer_none")).color(tk::TEXT_SECONDARY));
            }
            for (_, list, heir) in &planned {
                let to = if heir.is_empty() { lang.t("accounts_page.no_heir") } else { heir.clone() };
                ui.label(Text::Body.rich(format!("{list} → {to}")).color(tk::TEXT_SECONDARY));
            }
            ui_kit::row_separator(ui);
            ui.checkbox(&mut flow.delete_space, lang.tf("accounts_page.delete_space", &[("n", &lists.len().to_string())]));
            if flow.delete_space && !lists.is_empty() {
                ui.horizontal(|ui| {
                    if ui_kit::button(ui, &lang.t("accounts_page.export_first"), ButtonKind::Secondary).clicked() {
                        export = true;
                    }
                    if let Some(n) = flow.exported {
                        ui.label(Text::Caption.rich(lang.tf("accounts_page.exported", &[("n", &n.to_string())])).color(tk::SUCCESS));
                    }
                });
            }
            ui_kit::row_separator(ui);
            ui.label(Text::Body.rich(lang.tf("accounts_page.type_word", &[("word", &flow.word)])).color(tk::TEXT_PRIMARY));
            ui.label(Text::Mono.rich(&flow.word).color(tk::ACCENT_RUST));
            ui.add(egui::TextEdit::singleline(&mut flow.typed).desired_width(220.0).char_limit(40));
        },
        |ui| {
            if ui_kit::button_enabled(ui, word_ok, &lang.t("accounts_page.delete_confirm"), ButtonKind::Destructive).clicked() {
                confirm = true;
            }
        },
    );
    if export {
        if let Some(dest) = rfd::FileDialog::new().pick_folder() {
            match crate::server::offboard::export_space(&app.work_dir, &name, &dest) {
                Ok(n) => flow.exported = Some(n),
                Err(e) => {
                    app.toasts.push(Tone::Error, lang.t("server.error"), e);
                }
            }
        }
    }
    if !open {
        app.server_form.delete_flow = None;
        return;
    }
    if confirm {
        let delete_space = flow.delete_space;
        let shares = app.server.as_ref().map(|s| s.shares());
        match crate::server::offboard::delete_account(&app.work_dir, &app.accounts, shares, &name, delete_space) {
            Ok(r) => {
                app.toasts.push(Tone::Success, lang.t("accounts_page.deleted"), lang.tf("accounts_page.deleted_text", &[("name", &name), ("n", &r.transferred.len().to_string())]));
            }
            Err(e) => {
                app.toasts.push(Tone::Error, lang.t("server.error"), e);
            }
        }
        app.server_form.delete_flow = None;
    }
}

/// Droits effectifs d'un compte : par dossier, chaque droit et d'où il vient.
fn effective_rights(ui: &mut egui::Ui, effective: &[(String, Vec<(Right, Source)>)], lang: &crate::lang::Lang) {
    ui.label(Text::LabelStrong.rich(lang.t("server.effective")).color(tk::TEXT_PRIMARY));
    if effective.is_empty() {
        ui.label(Text::Caption.rich(lang.t("server.effective_none")).color(tk::TEXT_MUTED));
        return;
    }
    egui::Grid::new(ui.next_auto_id()).num_columns(2).spacing([tk::SPACE_3, tk::SPACE_1]).show(ui, |ui| {
        for (folder, rights) in effective {
            ui.label(Text::Mono.rich(if folder.is_empty() { "/".to_string() } else { folder.clone() }).color(tk::TEXT_PRIMARY));
            ui.horizontal_wrapped(|ui| {
                for (right, source) in rights {
                    let from = match source {
                        Source::Admin => lang.t("server.from_admin"),
                        Source::Account => lang.t("server.from_account"),
                        Source::Group(g) => lang.tf("server.from_group", &[("group", g)]),
                    };
                    ui.label(Text::Label.rich(lang.t(right.key())).color(tk::ACCENT_TEAL_TEXT));
                    ui.label(Text::Caption.rich(format!("({from})")).color(tk::TEXT_SECONDARY));
                }
            });
            ui.end_row();
        }
    });
}

/// Ce que permet chaque droit (les droits s'additionnent ; « Gérer » comprend tout).
fn rights_legend(ui: &mut egui::Ui, lang: &crate::lang::Lang) {
    egui::CollapsingHeader::new(Text::Label.rich(lang.t("server.rights_legend")).color(tk::TEXT_SECONDARY)).id_salt("rights_legend").show(ui, |ui| {
        egui::Grid::new("rights_legend_grid").num_columns(2).spacing([tk::SPACE_3, tk::SPACE_1]).show(ui, |ui| {
            for r in Right::ALL {
                ui.label(Text::LabelStrong.rich(lang.t(r.key())).color(tk::TEXT_PRIMARY));
                ui.add(egui::Label::new(Text::Caption.rich(lang.t(r.help_key())).color(tk::TEXT_SECONDARY)).wrap());
                ui.end_row();
            }
        });
        ui.label(Text::Caption.rich(lang.t("server.rights_rule")).color(tk::TEXT_MUTED));
    });
}

/// Droits par dossier : chaque dossier montre ses droits (une pastille par droit, retirable),
/// puis une ligne d'ajout toujours présente, sans limite. Ajouter un droit à un dossier qui
/// en a déjà l'ajoute aux siens. Le dossier choisi reste sélectionné pour l'ajout suivant
/// (plusieurs droits d'affilée sur le même dossier). `key` sépare les saisies de chaque éditeur.
#[allow(clippy::too_many_arguments)]
fn rules_editor(ui: &mut egui::Ui, key: &str, rights: &mut Rules, form: &mut ServerForm, folders: &[String], labels: &[String], lang: &crate::lang::Lang, save: &mut bool) {
    let mut remove_folder = None;
    let mut remove_right = None;
    if rights.is_empty() {
        ui.label(Text::Caption.rich(lang.t("server.no_rule")).color(tk::TEXT_MUTED));
    }
    for (folder, perms) in rights.iter() {
        ui.horizontal_wrapped(|ui| {
            ui.label(ui_kit::icons::rich(ui_kit::icons::phosphor::FOLDER, 15.0).color(tk::ACCENT_RUST));
            ui.label(Text::Mono.rich(if folder.is_empty() { "/".to_string() } else { folder.clone() }).color(tk::TEXT_PRIMARY));
            for r in perms.iter() {
                // Pastille : le nom du droit et une croix pour le retirer de ce dossier.
                let chip = egui::Button::new(Text::Label.rich(format!("{}  {}", lang.t(r.key()), ui_kit::icons::CLOSE)).color(tk::ACCENT_TEAL_TEXT))
                    .fill(tk::INFO_BG)
                    .stroke(egui::Stroke::new(1.0, tk::INFO_BORDER))
                    .corner_radius(ui_kit::theme::radius(tk::RADIUS_LG));
                if ui.add(chip).on_hover_text(lang.t("server.remove_right")).clicked() {
                    remove_right = Some((folder.clone(), r));
                }
            }
            if ui_kit::icon_button(ui, ui_kit::icons::phosphor::TRASH, &lang.t("server.delete")).clicked() {
                remove_folder = Some(folder.clone());
            }
        });
    }
    if let Some((f, r)) = remove_right {
        if let Some(p) = rights.get_mut(&f) {
            p.remove(r);
            if p.is_empty() {
                rights.remove(&f);
            }
        }
        *save = true;
    }
    if let Some(f) = remove_folder {
        rights.remove(&f);
        *save = true;
    }
    // Ligne d'ajout : tous les dossiers de l'arborescence, plus « Autre dossier… » pour taper
    // n'importe quel chemin (dossier pas encore créé, hors de la liste).
    let other = folders.len();
    let (sel, right) = form.rule_inputs.entry(key.to_string()).or_insert((0, 0));
    *sel = (*sel).min(other);
    *right = (*right).min(Right::ALL.len() - 1);
    let typed = form.rule_paths.entry(key.to_string()).or_default();
    ui.horizontal_wrapped(|ui| {
        let shown = |f: &str| if f.is_empty() { format!("/ ({})", lang.t("server.mount_root")) } else { f.to_string() };
        let current = if *sel < other { shown(&folders[*sel]) } else { lang.t("server.other_folder") };
        egui::ComboBox::from_id_salt(("rule_folder", key)).width(220.0).selected_text(current).show_ui(ui, |ui| {
            for (i, f) in folders.iter().enumerate() {
                ui.selectable_value(sel, i, shown(f));
            }
            ui.selectable_value(sel, other, lang.t("server.other_folder"));
        });
        if *sel == other {
            ui.add(egui::TextEdit::singleline(typed).desired_width(200.0).hint_text(lang.t("server.folder_hint")).char_limit(240));
        }
        ui_kit::select(ui, ("rule_new", key), right, labels);
        let folder = if *sel < other { folders[*sel].clone() } else { crate::server::accounts::norm_folder(typed) };
        // Chemin sûr (ou racine) : le même contrôle que pour le navigateur.
        let valid = folder.is_empty() || crate::server::store::segments(&folder).is_some();
        let have = rights.get(&folder).copied().unwrap_or_default();
        let exists = have.contains(Right::ALL[*right]);
        let add = ui.add_enabled(valid && !exists, egui::Button::new(lang.t("server.add_rule")));
        let add = if exists { add.on_disabled_hover_text(lang.t("server.rule_exists")) } else { add };
        if add.clicked() {
            let mut p = have;
            p.insert(Right::ALL[*right]);
            rights.insert(folder, p);
            // Le dossier reste choisi ; le droit proposé passe au suivant qu'il n'a pas encore.
            if let Some(next) = (1..Right::ALL.len()).map(|k| (*right + k) % Right::ALL.len()).find(|i| !p.contains(Right::ALL[*i])) {
                *right = next;
            }
            *save = true;
        }
    });
}

/// Bouton « Ouvrir dans le navigateur » : la vue web du serveur (certificat auto-signé : le
/// navigateur demande une fois de l'accepter ; l'empreinte affichée permet de le vérifier).
fn open_in_browser(ui: &mut egui::Ui, lang: &crate::lang::Lang, url: &str) {
    ui.add_space(tk::SPACE_1);
    if ui_kit::button_icon(ui, ui_kit::icons::phosphor::GLOBE, &lang.t("server.open_browser"), ButtonKind::Secondary).on_hover_text(url).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}
