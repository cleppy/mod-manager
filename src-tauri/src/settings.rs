use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::games::GameProfile;

// The Nexus API key is not a settings field. Commands store it in the keyring
// under service `mod-manager` and user `nexus`. If that keyring cannot be
// created, the key is a user-only file in the config directory, never here.
#[derive(Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub games: Vec<GameProfile>,
    #[serde(default)]
    pub active_game: Option<String>,
    // Kept for settings.json compatibility; always mirrors the active profile path.
    pub game_dir: Option<PathBuf>,
    pub downloads_dir: Option<PathBuf>,
    pub nexus_user_id: Option<u64>,
    pub skipped: Vec<String>,
    pub mods: Vec<ModRecord>,
    #[serde(default)]
    pub pack: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub packs: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ModRecord {
    pub folder: String,
    #[serde(default)]
    pub game: Option<String>,
    pub nexus_mod_id: Option<u64>,
    pub nexus_file_id: Option<u64>,
    pub version: Option<String>,
}

pub fn to_json(settings: &Settings) -> String {
    serde_json::to_string(settings).expect("settings serialize")
}

pub const SCAN_DAYS: u64 = 14;

pub fn should_offer(age_days: u64, hash: &str, skipped: &[String]) -> bool {
    age_days <= SCAN_DAYS && !skipped.iter().any(|item| item == hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_omit_the_key_and_old_files_are_skipped() {
        let settings = Settings {
            games: vec![],
            active_game: None,
            game_dir: None,
            downloads_dir: None,
            nexus_user_id: Some(99),
            skipped: vec!["abc".into()],
            mods: vec![],
            pack: vec![],
            packs: BTreeMap::new(),
            theme: None,
        };
        let json = to_json(&settings);
        assert!(!json.contains("api_key"));
        assert!(!json.contains("apikey"));
        assert!(!should_offer(15, "zzz", &[]));
        assert!(should_offer(14, "zzz", &[]));
        assert!(!should_offer(1, "abc", &settings.skipped));
        assert!(should_offer(1, "abd", &settings.skipped));
    }
}
