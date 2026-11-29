use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DARKTIDE: &str = "darktide";
pub const READY_OR_NOT: &str = "ready_or_not";
pub const DEADLOCK: &str = "deadlock";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModFormat {
    #[default]
    DarktideLua,
    UnrealPak,
    Source2Vpk,
    FolderMods,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameProfile {
    pub id: String,
    pub title: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ModFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mods_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_app_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_dir_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameAdapter {
    pub id: String,
    pub title: String,
    pub format: ModFormat,
    pub mods_dir: String,
    pub steam_app_id: Option<u32>,
    pub steam_dir_name: Option<String>,
    pub nexus_domain: Option<String>,
    pub executable: Option<String>,
    pub supports_load_order: bool,
    pub supports_patch: bool,
}

impl GameAdapter {
    pub fn mod_root(&self, game_dir: &Path) -> PathBuf {
        let mut out = game_dir.to_path_buf();
        for part in self.mods_dir.replace('\\', "/").split('/') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && trimmed != "." && trimmed != ".." {
                out.push(trimmed);
            }
        }
        out
    }

    pub fn launch_url(&self) -> Option<String> {
        self.steam_app_id.map(|app_id| format!("steam://run/{app_id}"))
    }
}

pub fn builtin_adapter(id: &str) -> Option<GameAdapter> {
    match id {
        DARKTIDE => Some(GameAdapter {
            id: DARKTIDE.to_string(),
            title: "Darktide".to_string(),
            format: ModFormat::DarktideLua,
            mods_dir: "mods".to_string(),
            steam_app_id: Some(1_361_210),
            steam_dir_name: Some("Warhammer 40,000 DARKTIDE".to_string()),
            nexus_domain: Some("warhammer40kdarktide".to_string()),
            executable: Some("Darktide.exe".to_string()),
            supports_load_order: true,
            supports_patch: true,
        }),
        READY_OR_NOT => Some(GameAdapter {
            id: READY_OR_NOT.to_string(),
            title: "Ready or Not".to_string(),
            format: ModFormat::UnrealPak,
            mods_dir: "ReadyOrNot/Content/Paks/~mods".to_string(),
            steam_app_id: Some(1_144_200),
            steam_dir_name: Some("Ready Or Not".to_string()),
            nexus_domain: Some("readyornot".to_string()),
            executable: Some("ReadyOrNotSteam-Win64-Shipping.exe".to_string()),
            supports_load_order: false,
            supports_patch: false,
        }),
        DEADLOCK => Some(GameAdapter {
            id: DEADLOCK.to_string(),
            title: "Deadlock".to_string(),
            format: ModFormat::Source2Vpk,
            mods_dir: "game/citadel/addons".to_string(),
            steam_app_id: Some(1_422_450),
            steam_dir_name: Some("Deadlock".to_string()),
            nexus_domain: Some("deadlock".to_string()),
            executable: Some("deadlock.exe".to_string()),
            supports_load_order: true,
            supports_patch: true,
        }),
        _ => None,
    }
}

pub fn resolve_adapter(id: &str, games: &[GameProfile]) -> Option<GameAdapter> {
    let profile = games.iter().find(|g| g.id == id);
    if let Some(mut base) = builtin_adapter(id) {
        if let Some(p) = profile {
            if !p.title.trim().is_empty() {
                base.title = p.title.clone();
            }
            if let Some(fmt) = p.format {
                base.format = fmt;
                base.supports_load_order =
                    matches!(fmt, ModFormat::DarktideLua | ModFormat::Source2Vpk);
                base.supports_patch = (fmt == ModFormat::DarktideLua && id == DARKTIDE)
                    || (fmt == ModFormat::Source2Vpk && id == DEADLOCK);
            }
            if let Some(dir) = p.mods_dir.as_deref().filter(|s| !s.trim().is_empty()) {
                base.mods_dir = dir.to_string();
            }
            if p.steam_app_id.is_some() {
                base.steam_app_id = p.steam_app_id;
            }
            if p.steam_dir_name.is_some() {
                base.steam_dir_name = p.steam_dir_name.clone();
            }
            if p.nexus_domain.is_some() {
                base.nexus_domain = p.nexus_domain.clone();
            }
            if p.executable.is_some() {
                base.executable = p.executable.clone();
            }
        }
        return Some(base);
    }

    let p = profile?;
    let format = p.format.unwrap_or(ModFormat::FolderMods);
    let mods_dir = p
        .mods_dir
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| match format {
            ModFormat::UnrealPak => "Content/Paks/~mods".to_string(),
            ModFormat::Source2Vpk => "game/citadel/addons".to_string(),
            ModFormat::DarktideLua | ModFormat::FolderMods => "mods".to_string(),
        });
    Some(GameAdapter {
        id: p.id.clone(),
        title: p.title.clone(),
        format,
        mods_dir,
        steam_app_id: p.steam_app_id,
        steam_dir_name: p.steam_dir_name.clone(),
        nexus_domain: p.nexus_domain.clone(),
        executable: p.executable.clone(),
        supports_load_order: matches!(format, ModFormat::DarktideLua | ModFormat::Source2Vpk),
        supports_patch: format == ModFormat::Source2Vpk,
    })
}

pub fn profile(id: &str, path: PathBuf) -> Option<GameProfile> {
    let adapter = builtin_adapter(id)?;
    Some(GameProfile {
        id: adapter.id,
        title: adapter.title,
        path,
        format: Some(adapter.format),
        mods_dir: Some(adapter.mods_dir),
        steam_app_id: adapter.steam_app_id,
        steam_dir_name: adapter.steam_dir_name,
        nexus_domain: adapter.nexus_domain,
        executable: adapter.executable,
    })
}

pub fn slugify_game_id(title: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in title.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    out.trim_end_matches('_').to_string()
}

pub fn validate_relative_mods_dir(mods_dir: &str) -> Result<String, String> {
    let normalized = mods_dir.trim().replace('\\', "/");
    let parts: Vec<&str> = normalized
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() {
        return Err("Enter a relative mods folder (for example, mods or Content/Paks/~mods).".into());
    }
    if normalized.starts_with('/')
        || normalized.contains(':')
        || parts.iter().any(|part| *part == ".." || part.ends_with('.'))
    {
        return Err("Mods folder must stay inside the game directory.".into());
    }
    Ok(parts.join("/"))
}

pub fn steam_dir_names(id: &str, games: &[GameProfile]) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(primary) = resolve_adapter(id, games).and_then(|a| a.steam_dir_name) {
        names.push(primary);
    }
    if id == READY_OR_NOT && !names.iter().any(|n| n.eq_ignore_ascii_case("ReadyOrNot")) {
        names.push("ReadyOrNot".to_string());
    }
    names
}

pub fn executables(id: &str, games: &[GameProfile]) -> Vec<String> {
    let mut exes = Vec::new();
    if let Some(primary) = resolve_adapter(id, games).and_then(|a| a.executable) {
        exes.push(primary);
    }
    if id == READY_OR_NOT {
        for alt in ["ReadyOrNot-Win64-Shipping.exe", "ReadyOrNot.exe"] {
            if !exes.iter().any(|e| e.eq_ignore_ascii_case(alt)) {
                exes.push(alt.to_string());
            }
        }
    } else if id == DEADLOCK {
        for alt in ["project8.exe"] {
            if !exes.iter().any(|e| e.eq_ignore_ascii_case(alt)) {
                exes.push(alt.to_string());
            }
        }
    }
    exes
}

pub fn nexus_domain(id: &str, games: &[GameProfile]) -> Option<String> {
    resolve_adapter(id, games).and_then(|a| a.nexus_domain)
}

pub fn from_nexus_domain(domain: &str, games: &[GameProfile]) -> Option<String> {
    for builtin in [DARKTIDE, READY_OR_NOT, DEADLOCK] {
        if builtin_adapter(builtin)
            .and_then(|a| a.nexus_domain)
            .is_some_and(|d| d.eq_ignore_ascii_case(domain))
        {
            return Some(builtin.to_string());
        }
    }
    games
        .iter()
        .find(|g| {
            g.nexus_domain
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(domain))
        })
        .map(|g| g.id.clone())
}

pub fn launch_url(id: &str, games: &[GameProfile]) -> Option<String> {
    resolve_adapter(id, games).and_then(|a| a.launch_url())
}

pub fn pak_folder(game_dir: &Path) -> PathBuf {
    game_dir.join("ReadyOrNot").join("Content").join("Paks")
}

pub fn ron_fmod_desktop_dir(game_dir: &Path) -> PathBuf {
    game_dir
        .join("ReadyOrNot")
        .join("Content")
        .join("FMOD")
        .join("Desktop")
}

pub fn ron_mod_io_dir(game_dir: &Path) -> PathBuf {
    pak_folder(game_dir).join("mod.io")
}

pub fn ron_win64_dir(game_dir: &Path) -> PathBuf {
    game_dir
        .join("ReadyOrNot")
        .join("Binaries")
        .join("Win64")
}

pub fn deadlock_citadel_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("game").join("citadel")
}

pub fn deadlock_gameinfo(game_dir: &Path) -> PathBuf {
    deadlock_citadel_dir(game_dir).join("gameinfo.gi")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_builtin_and_custom_adapters() {
        let dt = resolve_adapter(DARKTIDE, &[]).unwrap();
        assert_eq!(dt.format, ModFormat::DarktideLua);
        assert!(dt.supports_load_order);
        assert!(dt.supports_patch);
        assert_eq!(dt.launch_url().as_deref(), Some("steam://run/1361210"));

        let ron = resolve_adapter(READY_OR_NOT, &[]).unwrap();
        assert_eq!(ron.format, ModFormat::UnrealPak);
        assert!(!ron.supports_load_order);
        assert!(!ron.supports_patch);

        let custom = GameProfile {
            id: slugify_game_id("S.T.A.L.K.E.R. 2"),
            title: "S.T.A.L.K.E.R. 2".into(),
            path: PathBuf::from("D:/Games/Stalker2"),
            format: Some(ModFormat::UnrealPak),
            mods_dir: Some("Stalker2/Content/Paks/~mods".into()),
            steam_app_id: Some(1643320),
            steam_dir_name: Some("S.T.A.L.K.E.R. 2 Heart of Chornobyl".into()),
            nexus_domain: Some("stalker2heartofchornobyl".into()),
            executable: Some("Stalker2-Win64-Shipping.exe".into()),
        };
        assert_eq!(custom.id, "s_t_a_l_k_e_r_2");
        let resolved = resolve_adapter(&custom.id, std::slice::from_ref(&custom)).unwrap();
        assert_eq!(resolved.format, ModFormat::UnrealPak);
        assert_eq!(
            from_nexus_domain("stalker2heartofchornobyl", std::slice::from_ref(&custom)).as_deref(),
            Some("s_t_a_l_k_e_r_2")
        );
    }

    #[test]
    fn rejects_unsafe_relative_mods_dir() {
        assert!(validate_relative_mods_dir("../outside").is_err());
        assert!(validate_relative_mods_dir("C:/Windows").is_err());
        assert!(validate_relative_mods_dir("/etc/mods").is_err());
        assert_eq!(
            validate_relative_mods_dir(r"ReadyOrNot\Content\Paks\~mods").unwrap(),
            "ReadyOrNot/Content/Paks/~mods"
        );
    }
}
