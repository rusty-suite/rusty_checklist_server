//! Journal d'activité du serveur : qui a fait quoi, et quand (connexions, refus, double
//! authentification, modifications, créations, suppressions, partages, administration,
//! changements de compte).
//!
//! Séparé du journal technique du programme (`rusty_core::journal`, limité en taille et
//! rempli aussi par les bibliothèques) : un fichier par jour dans
//! `<données>/server/activity/AAAA-MM-JJ.log`, une ligne par action. Les jours plus anciens que
//! la durée de conservation sont supprimés ; le journal peut être exporté en `.zip`, à la
//! demande ou automatiquement tous les X jours (réglages de la page Serveur, relus chaque
//! heure : ils s'appliquent aussi au mode service, sans redémarrage).

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Écrit une action dans le journal d'activité (et dans le journal technique).
/// `activity!(st, "texte {}", valeur)` : `st` est l'état du serveur (`AppState`).
#[macro_export]
macro_rules! activity {
    ($st:expr, $($arg:tt)*) => {{
        let line = format!($($arg)*);
        log::info!("{line}");
        $st.activity.record(&line);
    }};
}

/// Réglages du journal d'activité (dans les réglages du serveur).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivitySettings {
    /// Jours gardés (les plus anciens sont supprimés) ; 0 : tout garder.
    #[serde(default = "default_retention")]
    pub retention_days: u32,
    /// Export automatique tous les X jours ; 0 : seulement à la demande.
    #[serde(default)]
    pub export_every_days: u32,
    /// Dossier des exports automatiques.
    #[serde(default)]
    pub export_dir: PathBuf,
}

fn default_retention() -> u32 {
    365
}

impl Default for ActivitySettings {
    fn default() -> Self {
        Self { retention_days: default_retention(), export_every_days: 0, export_dir: PathBuf::new() }
    }
}

pub struct Activity {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl Activity {
    pub fn new(data_dir: &Path) -> Self {
        Self { dir: Self::dir_of(data_dir), lock: Mutex::new(()) }
    }

    pub fn dir_of(data_dir: &Path) -> PathBuf {
        data_dir.join("server").join("activity")
    }

    /// Ajoute une ligne horodatée au fichier du jour.
    pub fn record(&self, message: &str) {
        let now = chrono::Local::now();
        let Ok(_guard) = self.lock.lock() else { return };
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let file = self.dir.join(format!("{}.log", now.format("%Y-%m-%d")));
        // Une ligne = une action : retours à la ligne du texte remplacés.
        let line = format!("{}  {}\n", now.format("%Y-%m-%d %H:%M:%S"), message.replace(['\r', '\n'], " "));
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    /// Fichiers du journal (un par jour), du plus ancien au plus récent.
    pub fn files(dir: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "log") && day_of(p).is_some()).collect())
            .unwrap_or_default();
        out.sort();
        out
    }

    /// Supprime les jours plus anciens que `days` (0 : rien) ; renvoie le nombre de fichiers.
    pub fn purge(dir: &Path, days: u32, today: chrono::NaiveDate) -> usize {
        if days == 0 {
            return 0;
        }
        let limit = today - chrono::Duration::days(days as i64);
        Self::files(dir).into_iter().filter(|p| day_of(p).is_some_and(|d| d < limit)).filter(|p| std::fs::remove_file(p).is_ok()).count()
    }

    /// Exporte tout le journal dans une archive `.zip` ; renvoie le nombre de jours exportés.
    pub fn export_zip(dir: &Path, dest: &Path) -> Result<usize, String> {
        let files = Self::files(dir);
        let out = std::fs::File::create(dest).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipWriter::new(out);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for f in &files {
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            zip.start_file(name, options).map_err(|e| e.to_string())?;
            zip.write_all(&std::fs::read(f).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;
        Ok(files.len())
    }

    /// Nom proposé pour un export (`activite-AAAAMMJJ-HHMM.zip`).
    pub fn export_name() -> String {
        format!("activite-{}.zip", chrono::Local::now().format("%Y%m%d-%H%M"))
    }

    /// Entretien (chaque heure, et au démarrage) : purge selon la durée de conservation, puis
    /// export automatique s'il est dû. La date du dernier export est gardée à côté du journal.
    pub fn maintain(dir: &Path, settings: &ActivitySettings) {
        let n = Self::purge(dir, settings.retention_days, chrono::Local::now().date_naive());
        if n > 0 {
            log::info!("Journal d'activité : {n} jour(s) supprimé(s) (conservation {} jours)", settings.retention_days);
        }
        if settings.export_every_days == 0 || settings.export_dir.as_os_str().is_empty() {
            return;
        }
        let marker = dir.join("last_export");
        let now = chrono::Local::now().timestamp();
        let last: i64 = std::fs::read_to_string(&marker).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        if now - last < settings.export_every_days as i64 * 86_400 {
            return;
        }
        if std::fs::create_dir_all(&settings.export_dir).is_err() {
            log::warn!("Journal d'activité : dossier d'export inaccessible");
            return;
        }
        match Self::export_zip(dir, &settings.export_dir.join(Self::export_name())) {
            Ok(n) => {
                let _ = std::fs::write(&marker, now.to_string());
                log::info!("Journal d'activité exporté automatiquement ({n} jour(s))");
            }
            Err(e) => log::warn!("Export automatique du journal d'activité impossible : {e}"),
        }
    }
}

/// Jour d'un fichier du journal (d'après son nom `AAAA-MM-JJ.log`).
fn day_of(p: &Path) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(p.file_stem()?.to_str()?, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_purge_and_export() {
        let data = std::env::temp_dir().join(format!("rcs-activity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let a = Activity::new(&data);
        a.record("Connexion de anne\nfausse ligne");
        let dir = Activity::dir_of(&data);
        // Deux vieux jours, dont un au-delà de la conservation.
        std::fs::write(dir.join("2020-01-01.log"), "2020-01-01 10:00:00  vieux\n").unwrap();
        let recent = chrono::Local::now().date_naive() - chrono::Duration::days(3);
        std::fs::write(dir.join(format!("{}.log", recent.format("%Y-%m-%d"))), "x\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "pas un jour").unwrap();
        assert_eq!(Activity::files(&dir).len(), 3);
        let today = Activity::files(&dir).pop().unwrap();
        let text = std::fs::read_to_string(&today).unwrap();
        assert_eq!(text.lines().count(), 1, "une action = une ligne");
        assert!(text.contains("Connexion de anne fausse ligne"));
        assert_eq!(Activity::purge(&dir, 30, chrono::Local::now().date_naive()), 1);
        assert_eq!(Activity::files(&dir).len(), 2);
        // Export à la demande, puis export automatique dû (et pas deux fois).
        let zip_path = data.join("journal-test.zip");
        assert_eq!(Activity::export_zip(&dir, &zip_path).unwrap(), 2);
        assert!(std::fs::metadata(&zip_path).unwrap().len() > 0);
        let s = ActivitySettings { retention_days: 30, export_every_days: 7, export_dir: data.join("exports") };
        Activity::maintain(&dir, &s);
        Activity::maintain(&dir, &s);
        assert_eq!(std::fs::read_dir(data.join("exports")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&data);
    }
}
