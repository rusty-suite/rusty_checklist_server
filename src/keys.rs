//! Raccourcis clavier : une seule table, utilisée par la fenêtre d'aide F1 et par les
//! étiquettes affichées quand F1 est maintenue (voir `rusty_ui::help`). Les touches
//! elles-mêmes sont lues dans `App::shortcuts`.

/// (touches, clé de texte de l'action).
pub const SHORTCUTS: &[(&str, &str)] = &[("Ctrl+1", "nav.server"), ("Ctrl+2", "nav.accounts")];

/// Lignes de la fenêtre d'aide, traduites.
pub fn help_rows(lang: &crate::lang::Lang) -> Vec<(String, String)> {
    SHORTCUTS.iter().map(|(k, t)| (k.to_string(), lang.t(t))).collect()
}
