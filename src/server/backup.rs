//! Export et import chiffrés de la configuration des utilisateurs : comptes (avec les
//! empreintes des mots de passe, jamais les mots de passe eux-mêmes), groupes, droits par
//! dossier, partages, dossiers suivis et réglages du serveur (dossiers montés, port, nom).
//!
//! Le fichier est chiffré par un mot de passe choisi à l'export, parce qu'il contient de quoi
//! attaquer les mots de passe hors ligne :
//! - clé : Argon2id (paramètres par défaut de la bibliothèque) sur le mot de passe et un sel
//!   aléatoire de 16 octets ;
//! - chiffrement : AES-256-GCM, nonce aléatoire de 12 octets ; l'en-tête (format, sel, nonce)
//!   est authentifié avec le contenu, toute modification du fichier est détectée.
//!
//! Format : `MAGIC` | sel | nonce | contenu chiffré (JSON de [`Bundle`]) + étiquette.
//! Les espaces personnels et les listes elles-mêmes ne sont pas inclus (ce sont des données,
//! pas de la configuration ; voir `offboard` pour l'export d'un espace).

use super::ServerSettings;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::BTreeMap;
use std::path::Path;

/// Début de fichier : type et version du format.
const MAGIC: &[u8; 8] = b"RCSCFG01";
const SALT_LEN: usize = 16;
/// Extension proposée pour le fichier exporté.
pub const EXTENSION: &str = "rcscfg";
/// Longueur minimale du mot de passe de l'export.
pub const MIN_PASSWORD: usize = 8;

/// Fichiers de configuration repris (relatifs au dossier de données).
const FILES: [&str; 3] = ["server/accounts.toml", "server/shared.toml", "server/folders.toml"];

/// Contenu déchiffré.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Bundle {
    /// Programme et version qui ont exporté (information).
    pub app: String,
    pub version: String,
    /// Fichiers : chemin relatif → texte.
    pub files: BTreeMap<String, String>,
    /// Réglages du serveur au moment de l'export.
    pub server: ServerSettings,
}

#[derive(Debug, PartialEq)]
pub enum BackupError {
    /// Mot de passe faux ou fichier modifié (indiscernables, par construction).
    WrongPassword,
    /// Pas un export de ce programme, ou format inconnu.
    Format,
    Io(String),
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongPassword => f.write_str("wrong password"),
            Self::Format => f.write_str("format"),
            Self::Io(e) => f.write_str(e),
        }
    }
}

/// Clé AES-256 dérivée du mot de passe.
fn derive(password: &str, salt: &[u8]) -> Result<LessSafeKey, BackupError> {
    let mut key = [0u8; 32];
    argon2::Argon2::default().hash_password_into(password.as_bytes(), salt, &mut key).map_err(|e| BackupError::Io(e.to_string()))?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key).map_err(|_| BackupError::Io("key".into()))?;
    Ok(LessSafeKey::new(unbound))
}

/// Rassemble la configuration actuelle.
pub fn collect(data_dir: &Path, server: &ServerSettings, app: &str, version: &str) -> Bundle {
    let files = FILES.iter().filter_map(|f| std::fs::read_to_string(data_dir.join(f)).ok().map(|t| (f.to_string(), t))).collect();
    Bundle { app: app.into(), version: version.into(), files, server: server.clone() }
}

/// Chiffre un ensemble de configuration.
pub fn seal(bundle: &Bundle, password: &str) -> Result<Vec<u8>, BackupError> {
    let rng = SystemRandom::new();
    let (mut salt, mut nonce) = ([0u8; SALT_LEN], [0u8; NONCE_LEN]);
    rng.fill(&mut salt).map_err(|_| BackupError::Io("rng".into()))?;
    rng.fill(&mut nonce).map_err(|_| BackupError::Io("rng".into()))?;
    let mut out = Vec::with_capacity(MAGIC.len() + SALT_LEN + NONCE_LEN);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    let mut body = serde_json::to_vec(bundle).map_err(|e| BackupError::Io(e.to_string()))?;
    derive(password, &salt)?
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(&out[..]), &mut body)
        .map_err(|_| BackupError::Io("seal".into()))?;
    out.extend_from_slice(&body);
    Ok(out)
}

/// Déchiffre un export ; mot de passe faux ou fichier modifié : [`BackupError::WrongPassword`].
pub fn open(data: &[u8], password: &str) -> Result<Bundle, BackupError> {
    let head = MAGIC.len() + SALT_LEN + NONCE_LEN;
    if data.len() < head || &data[..MAGIC.len()] != MAGIC {
        return Err(BackupError::Format);
    }
    let salt = &data[MAGIC.len()..MAGIC.len() + SALT_LEN];
    let nonce: [u8; NONCE_LEN] = data[MAGIC.len() + SALT_LEN..head].try_into().map_err(|_| BackupError::Format)?;
    let mut body = data[head..].to_vec();
    let plain = derive(password, salt)?.open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(&data[..head]), &mut body).map_err(|_| BackupError::WrongPassword)?;
    serde_json::from_slice(plain).map_err(|_| BackupError::Format)
}

/// Écrit les fichiers d'un export dans le dossier de données (remplace la configuration).
/// Seuls les fichiers connus sont acceptés : un export modifié ne peut rien écrire ailleurs.
pub fn restore(bundle: &Bundle, data_dir: &Path) -> Result<(), BackupError> {
    for (rel, text) in &bundle.files {
        if !FILES.contains(&rel.as_str()) {
            continue;
        }
        let path = data_dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| BackupError::Io(e.to_string()))?;
        }
        crate::document::write_atomic(&path, text).map_err(|e| BackupError::Io(e.to_string()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Bundle {
        let mut files = BTreeMap::new();
        files.insert("server/accounts.toml".to_string(), "[[accounts]]\nname = \"a\"\n".to_string());
        files.insert("../hors.toml".to_string(), "x".to_string());
        Bundle { app: "t".into(), version: "0".into(), files, server: ServerSettings { port: 9001, ..Default::default() } }
    }

    #[test]
    fn aller_retour_avec_le_bon_mot_de_passe() {
        let sealed = seal(&sample(), "un mot de passe").unwrap();
        // Le contenu n'apparaît pas en clair.
        assert!(!sealed.windows(8).any(|w| w == b"accounts"));
        let back = open(&sealed, "un mot de passe").unwrap();
        assert_eq!(back.server.port, 9001);
        assert_eq!(back.files["server/accounts.toml"], sample().files["server/accounts.toml"]);
    }

    #[test]
    fn mauvais_mot_de_passe_ou_fichier_modifie_refuses() {
        let mut sealed = seal(&sample(), "un mot de passe").unwrap();
        assert_eq!(open(&sealed, "autre chose").err(), Some(BackupError::WrongPassword));
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(open(&sealed, "un mot de passe").err(), Some(BackupError::WrongPassword));
        assert_eq!(open(b"pas un export", "x").err(), Some(BackupError::Format));
    }

    #[test]
    fn restauration_limitee_aux_fichiers_connus() {
        let dir = std::env::temp_dir().join(format!("rcs-backup-{}", std::process::id()));
        restore(&sample(), &dir.join("data")).unwrap();
        assert!(dir.join("data/server/accounts.toml").is_file());
        assert!(!dir.join("hors.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
