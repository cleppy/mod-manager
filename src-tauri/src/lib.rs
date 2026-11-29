mod archive;
mod deadlock;
mod games;
mod incoming;
mod install;
mod load_order;
mod nexus;
mod pack;
mod patch;
mod settings;
mod steam;

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{Emitter, Manager};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_opener::OpenerExt;

use crate::patch::PatchState;

pub const CLOSE_GAME: &str = "close the game first";
pub const LOADER_MISMATCH: &str =
    "the loader may not match this game version; download a new one from Nexus";
pub const LAUNCH_URL: &str = "steam://run/1361210";
pub const DOWNLOAD_LINK_NOTICE: &str =
    "Another app owns the Nexus download link. Confirm to use this app instead.";

const KEY_SERVICE: &str = "mod-manager";
const LEGACY_KEY_SERVICE: &str = "darktide-mods";
const LEGACY_IDENTIFIER: &str = "com.darktide.mods";
const KEY_USER: &str = "nexus";
const SCHEME: &str = "nxm";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const DOWNLOAD_CAP: u64 = 1024 * 1024 * 1024;
const NEXUS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const FILE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
#[cfg_attr(windows, allow(dead_code))]
const PATCHER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const KEY_FILE: &str = ".nexus-key";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModRow {
    pub name: String,
    pub enabled: bool,
    pub version: Option<String>,
    pub author: Option<String>,
    pub missing: Vec<String>,
    pub nexus_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RonStatus {
    pub mod_io_files: usize,
    pub ue4ss_installed: bool,
    pub loose_paks_in_root: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IncomingRow {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub installable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedDownload {
    id: String,
    label: String,
    kind: String,
    installable: bool,
    path: String,
    #[serde(default = "default_cached_game")]
    game: String,
    nexus_mod_id: Option<u64>,
    nexus_file_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hint_name: Option<String>,
}

/// `true` means spawn the patcher. `false` means leave it alone.
pub fn patch_action(running: bool, state: PatchState, enable: bool) -> Result<bool, &'static str> {
    if running {
        return Err(CLOSE_GAME);
    }
    let spawn = if enable {
        patch::should_enable(state)
    } else {
        patch::should_disable(state)
    };
    Ok(spawn)
}

pub fn patch_word(state: PatchState) -> &'static str {
    match state {
        PatchState::On => "on",
        PatchState::Off => "off",
        PatchState::RemovedByUpdate => "removed",
        PatchState::Unknown => "unknown",
    }
}

pub fn link_error(err: nexus::NxmError) -> String {
    match err {
        nexus::NxmError::NotDarktide => {
            "That Nexus download link is for an unsupported game.".into()
        }
        nexus::NxmError::WrongUser => "That Nexus download link belongs to another account.".into(),
        nexus::NxmError::Malformed => "That is not a Nexus download link.".into(),
    }
}

pub fn launch_url() -> &'static str {
    LAUNCH_URL
}

pub fn update_target(game: &str, mod_id: u64) -> String {
    nexus::update_page_url(game, mod_id)
}

/// Saved folder wins. Otherwise every discovered path is returned so the window can ask.
pub fn game_dir_choices(saved: Option<&Path>, found: &[PathBuf]) -> Vec<String> {
    if let Some(saved) = saved {
        return vec![saved.display().to_string()];
    }
    found
        .iter()
        .map(|path| path.display().to_string())
        .collect()
}

fn public_error(err: impl std::fmt::Display) -> String {
    let text = err.to_string();
    if text.contains("nxm") || text.contains("bundle") {
        "Something went wrong.".into()
    } else {
        text
    }
}

fn install_error(err: install::InstallError) -> String {
    match err {
        install::InstallError::GameRunning => CLOSE_GAME.into(),
        install::InstallError::ZipSlip => {
            "That archive tried to write outside the game folder.".into()
        }
        install::InstallError::Unknown => "Could not install that mod.".into(),
    }
}

fn empty_settings() -> settings::Settings {
    settings::Settings {
        games: Vec::new(),
        active_game: None,
        game_dir: None,
        downloads_dir: None,
        nexus_user_id: None,
        skipped: Vec::new(),
        mods: Vec::new(),
        pack: Vec::new(),
        packs: std::collections::BTreeMap::new(),
        theme: None,
    }
}

fn sync_active_pack(saved: &mut settings::Settings) {
    let game_id = active_game_id(saved).to_string();
    if !saved.packs.contains_key(&game_id) && !saved.pack.is_empty() {
        saved.packs.insert(game_id.clone(), saved.pack.clone());
    }
    saved.pack = saved.packs.get(&game_id).cloned().unwrap_or_default();
}

fn default_cached_game() -> String {
    games::DARKTIDE.to_string()
}

fn config_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|_| "Could not open the settings folder.".to_string())?;
    migrate_legacy_config(&dir);
    Ok(dir)
}

fn migrate_legacy_config(dir: &Path) {
    if settings_file(dir).is_file() {
        return;
    }
    let Some(parent) = dir.parent() else {
        return;
    };
    let legacy = parent.join(LEGACY_IDENTIFIER);
    if !legacy.is_dir() {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    for file in ["settings.json", KEY_FILE] {
        let src = legacy.join(file);
        let dst = dir.join(file);
        if src.is_file() && !dst.exists() {
            let _ = std::fs::copy(src, dst);
        }
    }
}

fn cache_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_cache_dir()
        .map_err(|_| "Could not open the download cache.".to_string())
}

fn settings_file(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

fn load_settings_from(dir: &Path) -> Result<settings::Settings, String> {
    let path = settings_file(dir);
    if !path.is_file() {
        return Ok(empty_settings());
    }
    let text =
        std::fs::read_to_string(&path).map_err(|_| "Could not read settings.".to_string())?;
    let mut saved = serde_json::from_str::<settings::Settings>(&text)
        .map_err(|_| "Could not read settings.".to_string())?;
    if saved.games.is_empty() {
        if let Some(path) = saved.game_dir.clone() {
            saved
                .games
                .push(games::profile(games::DARKTIDE, path).expect("known game"));
            saved.active_game = Some(games::DARKTIDE.into());
        }
    }
    if let Some(active) = saved.active_game.as_deref() {
        if let Some(profile) = saved.games.iter().find(|game| game.id == active) {
            saved.game_dir = Some(profile.path.clone());
        }
    }
    sync_active_pack(&mut saved);
    Ok(saved)
}

fn save_settings_to(dir: &Path, settings: &settings::Settings) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(public_error)?;
    let path = settings_file(dir);
    let text = settings::to_json(settings);
    if text.contains("api_key") || text.contains("apikey") {
        return Err("Refusing to write the API key into settings.".into());
    }
    std::fs::write(path, text).map_err(public_error)
}

fn load_settings(app: &tauri::AppHandle) -> Result<settings::Settings, String> {
    load_settings_from(&config_dir(app)?)
}

fn save_settings(app: &tauri::AppHandle, settings: &settings::Settings) -> Result<(), String> {
    save_settings_to(&config_dir(app)?, settings)
}

#[cfg(any(not(windows), test))]
fn sha256_hex(bytes: &[u8]) -> String {
    hex_of(Sha256::digest(bytes))
}

fn plain_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err("That mod name is not valid.".into());
    }
    Ok(())
}

fn discover_game_dirs(game_id: &str, games: &[games::GameProfile]) -> Vec<PathBuf> {
    let folders = games::steam_dir_names(game_id, games);
    if folders.is_empty() {
        return Vec::new();
    }
    let mut libraries = Vec::new();
    for root in steam_roots() {
        for relative in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            let path = root.join(relative);
            if let Ok(text) = std::fs::read_to_string(path) {
                libraries.extend(steam::parse_library_folders(&text));
                break;
            }
        }
    }
    let mut found = Vec::new();
    for folder in folders {
        for dir in steam::dirs_for_folder(&libraries, &folder) {
            if !found.iter().any(|existing| existing == &dir) {
                found.push(dir);
            }
        }
    }
    found
}

fn steam_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        steam::steam_roots_windows(steam_registry_path().as_deref())
    }
    #[cfg(not(windows))]
    {
        let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        else {
            return Vec::new();
        };
        steam::steam_roots_from_home(Path::new(&home), steam::Platform::Linux)
    }
}

#[cfg(windows)]
fn steam_registry_path() -> Option<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey(r"Software\Valve\Steam") {
        if let Ok(path) = key.get_value::<String, _>("SteamPath") {
            return Some(PathBuf::from(path));
        }
    }
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    for sub in [r"SOFTWARE\WOW6432Node\Valve\Steam", r"SOFTWARE\Valve\Steam"] {
        if let Ok(key) = hklm.open_subkey(sub) {
            if let Ok(path) = key.get_value::<String, _>("InstallPath") {
                return Some(PathBuf::from(path));
            }
        }
    }
    None
}

fn resolve_game_dir(settings: &settings::Settings) -> Result<PathBuf, String> {
    if let Some(dir) = &settings.game_dir {
        return Ok(dir.clone());
    }
    let game_id = settings.active_game.as_deref().unwrap_or(games::DARKTIDE);
    let found = discover_game_dirs(game_id, &settings.games);
    match found.len() {
        0 => Err("choose a game folder".into()),
        1 => Ok(found.into_iter().next().expect("one path")),
        _ => {
            let listed = found
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            Err(format!("choose a game folder:\n{listed}"))
        }
    }
}

fn active_game_id(settings: &settings::Settings) -> &str {
    settings.active_game.as_deref().unwrap_or(games::DARKTIDE)
}

fn active_adapter(settings: &settings::Settings) -> games::GameAdapter {
    let id = active_game_id(settings);
    games::resolve_adapter(id, &settings.games)
        .unwrap_or_else(|| games::builtin_adapter(games::DARKTIDE).expect("builtin darktide"))
}

fn upsert_game(
    settings: &mut settings::Settings,
    game_id: &str,
    path: PathBuf,
) -> Result<(), String> {
    if !path.is_dir() {
        return Err("That game folder does not exist.".into());
    }
    if game_id == games::READY_OR_NOT && !games::pak_folder(&path).is_dir() {
        return Err(
            "Choose the Ready or Not folder that contains ReadyOrNot\\Content\\Paks.".into(),
        );
    }
    if game_id == games::DEADLOCK && !games::deadlock_citadel_dir(&path).is_dir() {
        return Err("Choose the Deadlock folder that contains game\\citadel.".into());
    }
    if let Some(existing) = settings.games.iter_mut().find(|game| game.id == game_id) {
        existing.path = path.clone();
    } else {
        let profile = games::profile(game_id, path.clone())
            .ok_or_else(|| "Choose a supported game.".to_string())?;
        settings.games.push(profile);
    }
    settings.active_game = Some(game_id.to_string());
    settings.game_dir = Some(path);
    sync_active_pack(settings);
    Ok(())
}

fn game_is_running(game_dir: &Path, game_id: &str, games: &[games::GameProfile]) -> bool {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let expected_exes = games::executables(game_id, games);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    for process in system.processes().values() {
        let name = process.name().to_string_lossy();
        if expected_exes
            .iter()
            .any(|exe| name.eq_ignore_ascii_case(exe))
        {
            return true;
        }
        if let Some(exe) = process.exe() {
            if path_under(game_dir, exe) {
                return true;
            }
        }
    }
    false
}

fn path_under(root: &Path, candidate: &Path) -> bool {
    let fold = |path: &Path| {
        path.components()
            .map(|component| component.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect::<Vec<_>>()
    };
    fold(candidate).starts_with(&fold(root))
}

fn require_stopped(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let settings = load_settings(app)?;
    let game_dir = resolve_game_dir(&settings)?;
    if game_is_running(
        &game_dir,
        settings.active_game.as_deref().unwrap_or(games::DARKTIDE),
        &settings.games,
    ) {
        return Err(CLOSE_GAME.into());
    }
    Ok(game_dir)
}

fn order_path(game_dir: &Path) -> PathBuf {
    game_dir.join("mods").join("mod_load_order.txt")
}

fn read_order(game_dir: &Path) -> Result<load_order::LoadOrder, String> {
    let path = order_path(game_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(public_error(err)),
    };
    Ok(load_order::parse(&text))
}

fn write_order(game_dir: &Path, order: &load_order::LoadOrder) -> Result<(), String> {
    install::write_load_order(game_dir, &load_order::to_text(order)).map_err(|err| match err {
        install::InstallError::GameRunning => CLOSE_GAME.into(),
        install::InstallError::ZipSlip => {
            "That archive tried to write outside the game folder.".into()
        }
        install::InstallError::Unknown => "Could not update the mod list.".into(),
    })
}

fn key_path(dir: &Path) -> PathBuf {
    dir.join(KEY_FILE)
}

static API_KEY_CACHE: Mutex<Option<String>> = Mutex::new(None);

fn cache_api_key(key: String) {
    if let Ok(mut guard) = API_KEY_CACHE.lock() {
        *guard = Some(key);
    }
}

fn store_api_key(dir: &Path, key: &str) -> Result<(), String> {
    let res = match keyring::Entry::new(KEY_SERVICE, KEY_USER) {
        Ok(entry) => match entry.set_password(key) {
            Ok(()) => {
                let _ = std::fs::remove_file(key_path(dir));
                Ok(())
            }
            Err(_) => write_key_file(dir, key),
        },
        Err(_) => write_key_file(dir, key),
    };
    if res.is_ok() {
        cache_api_key(key.to_string());
    }
    res
}

fn write_key_file(dir: &Path, key: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|_| "Could not store the API key.".to_string())?;
    let path = key_path(dir);
    write_user_only(&path, key.as_bytes())?;
    if read_key_file(dir) != key {
        let _ = std::fs::remove_file(&path);
        return Err("Could not store the API key.".into());
    }
    Ok(())
}

fn read_key_file(dir: &Path) -> String {
    std::fs::read_to_string(key_path(dir))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn read_api_key(dir: &Path) -> String {
    if let Ok(guard) = API_KEY_CACHE.lock() {
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
    }
    // Check fast local key file first to avoid slow Linux D-Bus Secret Service round-trips.
    let file_key = read_key_file(dir);
    if !file_key.is_empty() {
        cache_api_key(file_key.clone());
        return file_key;
    }
    for service in [KEY_SERVICE, LEGACY_KEY_SERVICE] {
        if let Ok(entry) = keyring::Entry::new(service, KEY_USER) {
            if let Ok(key) = entry.get_password() {
                let key = key.trim().to_string();
                if !key.is_empty() {
                    cache_api_key(key.clone());
                    return key;
                }
            }
        }
    }
    cache_api_key(String::new());
    String::new()
}

fn forget_api_key(dir: &Path) {
    for service in [KEY_SERVICE, LEGACY_KEY_SERVICE] {
        if let Ok(entry) = keyring::Entry::new(service, KEY_USER) {
            let _ = entry.delete_credential();
        }
    }
    let _ = std::fs::remove_file(key_path(dir));
    cache_api_key(String::new());
}

fn api_key_is_stored(dir: &Path) -> bool {
    !read_api_key(dir).is_empty()
}

#[cfg(unix)]
fn write_user_only(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| "Could not store the API key.".to_string())?;
    file.write_all(bytes)
        .map_err(|_| "Could not store the API key.".to_string())
}

#[cfg(windows)]
fn write_user_only(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|_| "Could not store the API key.".to_string())?;
    restrict_to_current_user(path)
}

#[cfg(not(any(unix, windows)))]
fn write_user_only(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|_| "Could not store the API key.".to_string())
}

#[cfg(windows)]
fn restrict_to_current_user(path: &Path) -> Result<(), String> {
    let status = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$acl = New-Object System.Security.AccessControl.FileSecurity; $acl.SetAccessRuleProtection($true, $false); $rule = New-Object System.Security.AccessControl.FileSystemAccessRule($env:USERNAME, 'Read,Write', 'Allow'); [void]$acl.AddAccessRule($rule); Set-Acl -LiteralPath $env:KEYFILE -AclObject $acl",
        ])
        .env("KEYFILE", path)
        .status()
        .map_err(|_| "Could not store the API key.".to_string())?;
    if status.success() {
        Ok(())
    } else {
        let _ = std::fs::remove_file(path);
        Err("Could not store the API key.".into())
    }
}

fn nexus_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(NEXUS_TIMEOUT)
        .build()
        .map_err(|_| "Could not reach Nexus.".to_string())
}

async fn send_nexus_once(
    client: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<reqwest::Response, String> {
    let mut request = client.get(url);
    for (name, value) in nexus::nexus_headers(APP_VERSION) {
        request = request.header(name, value);
    }
    request
        .header("apikey", key)
        .send()
        .await
        .map_err(|_| "Could not reach Nexus.".to_string())
}

async fn nexus_send(
    client: &reqwest::Client,
    url: &str,
    key: &str,
) -> Result<reqwest::Response, String> {
    let response = send_nexus_once(client, url, key).await?;
    if !nexus::backoff_after_429(response.status().as_u16()) {
        return Ok(response);
    }
    let wait = retry_after_secs(&response).min(60);
    tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    let retried = send_nexus_once(client, url, key).await?;
    after_rate_limit_retry(retried.status().as_u16())?;
    Ok(retried)
}

fn after_rate_limit_retry(status: u16) -> Result<(), String> {
    if nexus::backoff_after_429(status) {
        Err("Could not reach Nexus.".into())
    } else {
        Ok(())
    }
}

fn download_response_ok(status: u16) -> bool {
    (200..300).contains(&status)
}

fn accept_download_bytes(written: &mut u64, chunk_len: u64, cap: u64) -> Result<(), String> {
    let next = written.saturating_add(chunk_len);
    if next > cap {
        return Err("Could not download the Nexus download link.".into());
    }
    *written = next;
    Ok(())
}

fn retry_after_secs(response: &reqwest::Response) -> u64 {
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or(1)
}

fn read_patch_state(game_dir: &Path) -> PatchState {
    let file_exists = game_dir.join(patch::PATCH_REL).is_file();
    let database = game_dir.join("bundle").join("bundle_database.data");
    let marker = match std::fs::read(database) {
        Ok(bytes) => Some(patch::database_has_marker(&bytes)),
        Err(_) => None,
    };
    patch::patch_state(file_exists, marker)
}

struct PatchSpawn {
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
}

fn enable_spawn(game_dir: &Path, tools_dir: &Path) -> Result<PatchSpawn, String> {
    #[cfg(windows)]
    {
        let _ = tools_dir;
        let command = patch::windows_enable_command(game_dir);
        Ok(PatchSpawn {
            program: command.program,
            args: command.args,
            cwd: command.cwd,
        })
    }
    #[cfg(not(windows))]
    {
        Ok(PatchSpawn {
            program: ensure_linux_patcher(tools_dir)?,
            args: vec!["--patch".into(), "bundle".into()],
            cwd: game_dir.to_path_buf(),
        })
    }
}

fn disable_spawn(game_dir: &Path, tools_dir: &Path) -> Result<PatchSpawn, String> {
    #[cfg(windows)]
    {
        let _ = tools_dir;
        let command = patch::windows_disable_command(game_dir);
        Ok(PatchSpawn {
            program: command.program,
            args: command.args,
            cwd: command.cwd,
        })
    }
    #[cfg(not(windows))]
    {
        Ok(PatchSpawn {
            program: ensure_linux_patcher(tools_dir)?,
            args: vec!["--unpatch".into(), "bundle".into()],
            cwd: game_dir.to_path_buf(),
        })
    }
}

#[cfg(not(windows))]
fn ensure_linux_patcher(tools_dir: &Path) -> Result<PathBuf, String> {
    use flate2::read::GzDecoder;
    use tar::Archive;

    let pinned = patch::linux_patcher();
    let dest = tools_dir.join("dtkit-patch");
    if cached_binary_matches(&dest, pinned.sha256) {
        return Ok(dest);
    }
    if dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(PATCHER_TIMEOUT)
        .build()
        .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
    let response = client
        .get(pinned.url)
        .send()
        .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
    let bytes = response
        .bytes()
        .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
    if sha256_hex(&bytes) != pinned.sha256 {
        return Err(LOADER_MISMATCH.into());
    }
    std::fs::create_dir_all(tools_dir)
        .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
    let mut archive = Archive::new(GzDecoder::new(std::io::Cursor::new(bytes.as_ref())));
    let entries = archive
        .entries()
        .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
    for entry in entries {
        let mut entry = entry.map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
        let path = entry
            .path()
            .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
        if path.file_name().and_then(|name| name.to_str()) != Some("dtkit-patch") {
            continue;
        }
        let mut binary = Vec::new();
        entry
            .read_to_end(&mut binary)
            .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
        std::fs::write(&dest, binary)
            .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
        }
        return Ok(dest);
    }
    Err("Could not prepare the game's mod patch.".into())
}

fn patch_failure_message(output: &std::process::Output) -> String {
    let mut extra = String::new();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    extra.push_str(stderr.trim());
    if !stdout.trim().is_empty() {
        if !extra.is_empty() {
            extra.push('\n');
        }
        extra.push_str(stdout.trim());
    }
    if extra.len() > 4000 {
        let mut end = 4000;
        while !extra.is_char_boundary(end) {
            end -= 1;
        }
        extra.truncate(end);
    }
    if extra.is_empty() {
        LOADER_MISMATCH.to_string()
    } else {
        format!("{LOADER_MISMATCH}\n{extra}")
    }
}

fn run_patcher(spawn: &PatchSpawn) -> Result<(), String> {
    let output = std::process::Command::new(&spawn.program)
        .args(&spawn.args)
        .current_dir(&spawn.cwd)
        .output()
        .map_err(|_| LOADER_MISMATCH.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(patch_failure_message(&output))
    }
}

fn apply_patch(app: &tauri::AppHandle, enable: bool) -> Result<(), String> {
    let game_dir = require_stopped(app)?;
    let settings = load_settings(app)?;
    let game_id = active_game_id(&settings);
    if game_id == games::DEADLOCK {
        let state = deadlock::patch_state(&game_dir);
        if !patch_action(false, state, enable)? {
            return Ok(());
        }
        return if enable {
            deadlock::enable_patch(&game_dir)
        } else {
            deadlock::disable_patch(&game_dir)
        };
    }
    if game_id != games::DARKTIDE {
        return Err("The mod patch is only available for Darktide and Deadlock.".into());
    }
    let state = read_patch_state(&game_dir);
    if !patch_action(false, state, enable)? {
        return Ok(());
    }
    let tools = app
        .path()
        .app_data_dir()
        .map_err(|_| "Could not prepare the game's mod patch.".to_string())?;
    let spawn = if enable {
        enable_spawn(&game_dir, &tools)?
    } else {
        disable_spawn(&game_dir, &tools)?
    };
    run_patcher(&spawn)
}

fn list_mod_rows(game_dir: &Path, saved: &settings::Settings) -> Vec<ModRow> {
    let adapter = active_adapter(saved);
    match adapter.format {
        games::ModFormat::UnrealPak => list_pak_mod_rows(game_dir, &adapter, saved),
        games::ModFormat::FolderMods => list_folder_mod_rows(game_dir, &adapter, saved),
        games::ModFormat::Source2Vpk => list_deadlock_mod_rows(game_dir, &adapter, saved),
        games::ModFormat::DarktideLua => list_darktide_mod_rows(game_dir, saved),
    }
}

fn list_deadlock_mod_rows(
    game_dir: &Path,
    adapter: &games::GameAdapter,
    saved: &settings::Settings,
) -> Vec<ModRow> {
    deadlock::list_vpk_mods(game_dir)
        .into_iter()
        .map(|info| {
            let record = saved.mods.iter().find(|record| {
                record.folder == info.name
                    && record.game.as_deref().unwrap_or(games::DARKTIDE) == adapter.id
            });
            let kind = match info.slot {
                Some(slot) => format!("vpk:pak{slot:02}"),
                None => "vpk".to_string(),
            };
            ModRow {
                name: info.name,
                enabled: info.enabled,
                version: record.and_then(|record| record.version.clone()),
                author: None,
                missing: Vec::new(),
                nexus_url: record.and_then(|record| record.nexus_mod_id).map(|id| {
                    nexus::update_page_url_for_games(&adapter.id, id, &saved.games)
                }),
                kind: Some(kind),
                contents: info.contents,
            }
        })
        .collect()
}

fn list_darktide_mod_rows(game_dir: &Path, saved: &settings::Settings) -> Vec<ModRow> {
    let order = read_order(game_dir).unwrap_or_else(|_| load_order::parse(""));
    let mut names = Vec::new();
    let mods = game_dir.join("mods");
    let Ok(entries) = std::fs::read_dir(&mods) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if plain_name(&name).is_err() {
            continue;
        }
        if mod_marker(&entry.path(), &name).is_some() {
            names.push(name);
        }
    }
    let installed = names.clone();
    names.sort_by_key(|name| {
        let at = order
            .lines
            .iter()
            .position(|line| line == name || line == &format!("--{name}"))
            .unwrap_or(usize::MAX);
        (at, name.clone())
    });
    names
        .into_iter()
        .map(|name| mod_row(game_dir, &name, &installed, &order, saved))
        .collect()
}

fn has_iostore_companions(mods_dir: &Path, name: &str, enabled: bool) -> bool {
    let suffix = if enabled { "" } else { ".disabled" };
    ["utoc", "ucas"]
        .iter()
        .any(|ext| mods_dir.join(format!("{name}.{ext}{suffix}")).is_file())
}

fn list_pak_mod_rows(
    game_dir: &Path,
    adapter: &games::GameAdapter,
    saved: &settings::Settings,
) -> Vec<ModRow> {
    let mods_dir = adapter.mod_root(game_dir);
    let mut rows = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&mods_dir) {
        rows.extend(entries.flatten().filter_map(|entry| {
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let filename = entry.file_name().to_string_lossy().into_owned();
            if filename.starts_with('.') {
                return None;
            }
            let lower = filename.to_ascii_lowercase();
            let (name, enabled) = if lower.ends_with(".pak.disabled") {
                (&filename[..filename.len() - ".pak.disabled".len()], false)
            } else if lower.ends_with(".pak") {
                (&filename[..filename.len() - ".pak".len()], true)
            } else {
                return None;
            };
            if plain_name(name).is_err() {
                return None;
            }
            let record = saved.mods.iter().find(|record| {
                record.folder == name
                    && record.game.as_deref().unwrap_or(games::DARKTIDE) == adapter.id
            });
            let kind = if has_iostore_companions(&mods_dir, name, enabled) {
                "iostore"
            } else {
                "pak"
            };
            Some(ModRow {
                name: name.to_string(),
                enabled,
                version: record.and_then(|record| record.version.clone()),
                author: None,
                missing: Vec::new(),
                nexus_url: record.and_then(|record| record.nexus_mod_id).map(|id| {
                    nexus::update_page_url_for_games(&adapter.id, id, &saved.games)
                }),
                kind: Some(kind.to_string()),
                contents: Vec::new(),
            })
        }));
    }

    if adapter.id == games::READY_OR_NOT {
        rows.extend(list_ron_fmod_bank_rows(game_dir, saved));
    }

    rows.sort_by(|left, right| left.name.cmp(&right.name));
    rows
}

fn list_ron_fmod_bank_rows(game_dir: &Path, saved: &settings::Settings) -> Vec<ModRow> {
    let desktop = games::ron_fmod_desktop_dir(game_dir);
    let backup_dir = desktop.join(".modmanager-backup");
    let disabled_dir = desktop.join(".modmanager-disabled");
    let mut names = Vec::new();
    for dir in [&backup_dir, &disabled_dir] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|k| k.is_file()) {
                continue;
            }
            let filename = entry.file_name().to_string_lossy().into_owned();
            if filename.starts_with('.') || !filename.to_ascii_lowercase().ends_with(".bank") {
                continue;
            }
            if plain_name(&filename).is_ok()
                && !names
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(&filename))
            {
                names.push(filename);
            }
        }
    }
    names
        .into_iter()
        .map(|name| {
            let enabled = !disabled_dir.join(&name).is_file() && desktop.join(&name).is_file();
            let record = saved.mods.iter().find(|record| {
                record.folder == name
                    && record.game.as_deref().unwrap_or(games::DARKTIDE) == games::READY_OR_NOT
            });
            ModRow {
                name,
                enabled,
                version: record.and_then(|record| record.version.clone()),
                author: None,
                missing: Vec::new(),
                nexus_url: record.and_then(|record| record.nexus_mod_id).map(|id| {
                    nexus::update_page_url_for_games(games::READY_OR_NOT, id, &saved.games)
                }),
                kind: Some("fmod_bank".to_string()),
                contents: Vec::new(),
            }
        })
        .collect()
}

fn list_folder_mod_rows(
    game_dir: &Path,
    adapter: &games::GameAdapter,
    saved: &settings::Settings,
) -> Vec<ModRow> {
    let mods_dir = adapter.mod_root(game_dir);
    let Ok(entries) = std::fs::read_dir(&mods_dir) else {
        return Vec::new();
    };
    let mut rows = entries
        .flatten()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let raw_name = entry.file_name().to_string_lossy().into_owned();
            if raw_name.starts_with('.') {
                return None;
            }
            let (name, enabled) = match raw_name.strip_suffix(".disabled") {
                Some(stem) if !stem.is_empty() => (stem, false),
                _ => (raw_name.as_str(), true),
            };
            if plain_name(name).is_err() {
                return None;
            }
            let (mut version, author, _) = read_mod_meta(&entry.path());
            let record = saved.mods.iter().find(|record| {
                record.folder == name
                    && record.game.as_deref().unwrap_or(games::DARKTIDE) == adapter.id
            });
            if version.is_none() {
                version = record.and_then(|record| record.version.clone());
            }
            Some(ModRow {
                name: name.to_string(),
                enabled,
                version,
                author,
                missing: Vec::new(),
                nexus_url: record.and_then(|record| record.nexus_mod_id).map(|id| {
                    nexus::update_page_url_for_games(&adapter.id, id, &saved.games)
                }),
                kind: None,
                contents: Vec::new(),
            })
        })
        .collect::<Vec<_>>();
    rows.sort_by(|left, right| left.name.cmp(&right.name));
    rows
}

fn mod_marker(dir: &Path, name: &str) -> Option<PathBuf> {
    let wanted = format!("{name}.mod");
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(&wanted)
        {
            return Some(entry.path());
        }
    }
    None
}

fn mod_row(
    game_dir: &Path,
    name: &str,
    installed: &[String],
    order: &load_order::LoadOrder,
    saved: &settings::Settings,
) -> ModRow {
    let dir = game_dir.join("mods").join(name);
    let (mut version, author, required) = read_mod_meta(&dir);
    let game_id = active_game_id(saved);
    let record = saved.mods.iter().find(|record| {
        record.folder == name && record.game.as_deref().unwrap_or(games::DARKTIDE) == game_id
    });
    if version.is_none() {
        version = record.and_then(|record| record.version.clone());
    }
    let nexus_url = record
        .and_then(|record| record.nexus_mod_id)
        .map(|id| nexus::update_page_url_for_games(game_id, id, &saved.games));
    ModRow {
        name: name.to_string(),
        enabled: load_order::is_enabled(order, name),
        version,
        author,
        missing: install::missing_required(&required, installed),
        nexus_url,
        kind: None,
        contents: Vec::new(),
    }
}

fn read_mod_meta(dir: &Path) -> (Option<String>, Option<String>, Vec<String>) {
    let info_path = if dir.join("info.json").is_file() {
        dir.join("info.json")
    } else {
        dir.join("manifest.json")
    };
    let Ok(text) = std::fs::read_to_string(info_path) else {
        return (None, None, Vec::new());
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return (None, None, Vec::new());
    };
    let version = value
        .get("version")
        .and_then(|item| item.as_str())
        .map(str::to_string);
    let author = value
        .get("author")
        .and_then(|item| item.as_str())
        .map(str::to_string);
    let required = value
        .pointer("/dependencies/required")
        .and_then(|item| item.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (version, author, required)
}

pub fn install_archive(
    game_dir: &Path,
    files: &[(&str, &[u8])],
    running: bool,
) -> Result<(), String> {
    install_archive_only(game_dir, files, running, None)
}

pub fn install_archive_only(
    game_dir: &Path,
    files: &[(&str, &[u8])],
    running: bool,
    only: Option<&str>,
) -> Result<(), String> {
    let adapter = games::builtin_adapter(games::DARKTIDE).expect("darktide adapter");
    install_archive_for_adapter(&adapter, game_dir, files, running, only)
}

fn install_archive_for_adapter(
    adapter: &games::GameAdapter,
    game_dir: &Path,
    files: &[(&str, &[u8])],
    running: bool,
    only: Option<&str>,
) -> Result<(), String> {
    install_archive_for_adapter_with_hint(adapter, game_dir, files, running, only, None)
}

fn install_archive_for_adapter_with_hint(
    adapter: &games::GameAdapter,
    game_dir: &Path,
    files: &[(&str, &[u8])],
    running: bool,
    only: Option<&str>,
    archive_hint: Option<&str>,
) -> Result<(), String> {
    if running {
        return Err(CLOSE_GAME.into());
    }
    if files.iter().any(|(name, _)| archive::is_zip_slip(name)) {
        return Err("That archive tried to write outside the game folder.".into());
    }
    let names: Vec<String> = files.iter().map(|(name, _)| (*name).to_string()).collect();
    let allow_banks = adapter.id == games::READY_OR_NOT;
    let detected =
        archive::classify_for_format_with_hint(&names, adapter.format, allow_banks, archive_hint);
    match adapter.format {
        games::ModFormat::UnrealPak => {
            return install_pak_archive(adapter, game_dir, files, &detected, only);
        }
        games::ModFormat::FolderMods => {
            return install_folder_archive(adapter, game_dir, files, &detected, only);
        }
        games::ModFormat::Source2Vpk => {
            return install_vpk_archive(game_dir, files, &detected, only);
        }
        games::ModFormat::DarktideLua => {}
    }
    if detected
        .iter()
        .any(|item| matches!(item, archive::Detected::Loader))
    {
        if only.is_some() {
            return Err("Could not install that mod.".into());
        }
        install::install_loader(game_dir, files, false).map_err(install_error)?;
        return Ok(());
    }
    let mods: Vec<_> = detected
        .iter()
        .filter_map(|item| match item {
            archive::Detected::Mod { name, root } => Some((name, root)),
            _ => None,
        })
        .filter(|(name, _)| only.is_none() || only == Some(name.as_str()))
        .collect();
    if mods.is_empty() {
        return Err(if only.is_some() {
            "Could not install that mod.".into()
        } else {
            "Unrecognized".into()
        });
    }
    let mut plans = Vec::new();
    for (name, root) in mods {
        let mut owned = Vec::new();
        for (path, bytes) in files {
            if let Some(relative) = install::strip_mod_root(root, path) {
                if !install::planned_file_is_safe(&relative) {
                    return Err("That archive tried to write outside the game folder.".into());
                }
                owned.push((relative, *bytes));
            }
        }
        plans.push((name.clone(), owned));
    }
    for (name, owned) in &plans {
        let refs: Vec<(&str, &[u8])> = owned
            .iter()
            .map(|(path, bytes)| (path.as_str(), *bytes))
            .collect();
        install::install_mod(game_dir, name, &refs, false).map_err(install_error)?;
    }
    Ok(())
}

fn atomic_write_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| "Invalid destination path.".to_string())?;
    std::fs::create_dir_all(parent).map_err(public_error)?;
    let filename = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("modfile");
    let temp = parent.join(format!(".{filename}.installing"));
    let backup = parent.join(format!(".{filename}.backup"));
    std::fs::write(&temp, bytes).map_err(public_error)?;
    let had_old = dest.exists();
    if had_old {
        let _ = std::fs::remove_file(&backup);
        if let Err(err) = std::fs::rename(dest, &backup) {
            let _ = std::fs::remove_file(&temp);
            return Err(public_error(err));
        }
    }
    if let Err(err) = std::fs::rename(&temp, dest) {
        let _ = std::fs::remove_file(&temp);
        if had_old {
            let _ = std::fs::rename(&backup, dest);
        }
        return Err(public_error(err));
    }
    if had_old {
        let _ = std::fs::remove_file(backup);
    }
    Ok(())
}

fn install_pak_archive(
    adapter: &games::GameAdapter,
    game_dir: &Path,
    files: &[(&str, &[u8])],
    detected: &[archive::Detected],
    only: Option<&str>,
) -> Result<(), String> {
    let mods_dir = adapter.mod_root(game_dir);
    let paks: Vec<_> = detected
        .iter()
        .filter_map(|item| match item {
            archive::Detected::Pak {
                name,
                path,
                companions,
            } => Some((name, path, companions)),
            _ => None,
        })
        .filter(|(name, _, _)| only.is_none() || only == Some(name.as_str()))
        .collect();
    let banks: Vec<_> = if adapter.id == games::READY_OR_NOT {
        detected
            .iter()
            .filter_map(|item| match item {
                archive::Detected::Bank { name, path } => Some((name, path)),
                _ => None,
            })
            .filter(|(name, _)| only.is_none() || only == Some(name.as_str()))
            .collect()
    } else {
        Vec::new()
    };

    if paks.is_empty() && banks.is_empty() {
        return Err(if only.is_some() {
            "Could not install that mod."
        } else {
            "Unrecognized"
        }
        .into());
    }

    if !paks.is_empty() {
        std::fs::create_dir_all(&mods_dir).map_err(public_error)?;
        for (name, archive_path, companions) in paks {
            plain_name(name)?;
            let bytes = files
                .iter()
                .find(|(path, _)| path.replace('\\', "/") == archive_path.as_str())
                .map(|(_, bytes)| *bytes)
                .ok_or_else(|| "Could not read that mod.".to_string())?;
            let is_disabled = mods_dir.join(format!("{name}.pak.disabled")).is_file();
            let suffix = if is_disabled { ".disabled" } else { "" };
            let dest = mods_dir.join(format!("{name}.pak{suffix}"));
            atomic_write_file(&dest, bytes)?;

            let mut installed_exts = Vec::new();
            for comp_path in companions {
                let Some(ext) = comp_path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
                else {
                    continue;
                };
                if !archive::PAK_COMPANION_EXTS.contains(&ext.as_str()) {
                    continue;
                }
                let Some(comp_bytes) = files
                    .iter()
                    .find(|(path, _)| path.replace('\\', "/") == comp_path.as_str())
                    .map(|(_, bytes)| *bytes)
                else {
                    continue;
                };
                let comp_dest = mods_dir.join(format!("{name}.{ext}{suffix}"));
                atomic_write_file(&comp_dest, comp_bytes)?;
                installed_exts.push(ext);
            }
            for ext in archive::PAK_COMPANION_EXTS {
                if installed_exts.iter().any(|e| e == ext) {
                    continue;
                }
                for stale in [
                    mods_dir.join(format!("{name}.{ext}")),
                    mods_dir.join(format!("{name}.{ext}.disabled")),
                ] {
                    if stale.is_file() {
                        let _ = std::fs::remove_file(stale);
                    }
                }
            }
        }
    }

    if !banks.is_empty() {
        let desktop = games::ron_fmod_desktop_dir(game_dir);
        let backup_dir = desktop.join(".modmanager-backup");
        let disabled_dir = desktop.join(".modmanager-disabled");
        std::fs::create_dir_all(&desktop).map_err(public_error)?;
        std::fs::create_dir_all(&backup_dir).map_err(public_error)?;
        for (name, archive_path) in banks {
            plain_name(name)?;
            let bytes = files
                .iter()
                .find(|(path, _)| path.replace('\\', "/") == archive_path.as_str())
                .map(|(_, bytes)| *bytes)
                .ok_or_else(|| "Could not read that audio mod.".to_string())?;
            let live = desktop.join(name);
            let orig_backup = backup_dir.join(name);
            if live.is_file() && !orig_backup.is_file() {
                std::fs::copy(&live, &orig_backup).map_err(public_error)?;
            }
            if disabled_dir.join(name).is_file() {
                atomic_write_file(&disabled_dir.join(name), bytes)?;
            } else {
                atomic_write_file(&live, bytes)?;
            }
        }
    }
    Ok(())
}

fn install_folder_archive(
    adapter: &games::GameAdapter,
    game_dir: &Path,
    files: &[(&str, &[u8])],
    detected: &[archive::Detected],
    only: Option<&str>,
) -> Result<(), String> {
    let mods_root = adapter.mod_root(game_dir);
    let folders: Vec<_> = detected
        .iter()
        .filter_map(|item| match item {
            archive::Detected::Folder { name, root } => Some((name, root)),
            _ => None,
        })
        .filter(|(name, _)| only.is_none() || only == Some(name.as_str()))
        .collect();
    if folders.is_empty() {
        return Err(if only.is_some() {
            "Could not install that mod."
        } else {
            "Unrecognized"
        }
        .into());
    }
    let mut plans = Vec::new();
    for (name, root) in folders {
        let mut owned = Vec::new();
        for (path, bytes) in files {
            if let Some(relative) = install::strip_mod_root(root, path) {
                if !install::planned_file_is_safe(&relative) {
                    return Err("That archive tried to write outside the game folder.".into());
                }
                owned.push((relative, *bytes));
            }
        }
        if owned.is_empty() {
            return Err("Could not install that mod.".into());
        }
        plans.push((name.clone(), owned));
    }
    for (name, owned) in &plans {
        let refs: Vec<(&str, &[u8])> = owned
            .iter()
            .map(|(path, bytes)| (path.as_str(), *bytes))
            .collect();
        install::install_folder_mod(game_dir, &mods_root, name, &refs, false)
            .map_err(install_error)?;
    }
    Ok(())
}

fn install_vpk_archive(
    game_dir: &Path,
    files: &[(&str, &[u8])],
    detected: &[archive::Detected],
    only: Option<&str>,
) -> Result<(), String> {
    let vpks: Vec<_> = detected
        .iter()
        .filter_map(|item| match item {
            archive::Detected::Vpk { name, path, chunks } => Some((name, path, chunks)),
            _ => None,
        })
        .filter(|(name, _, _)| only.is_none() || only == Some(name.as_str()))
        .collect();
    if vpks.is_empty() {
        return Err(if only.is_some() {
            "Could not install that mod."
        } else {
            "Unrecognized"
        }
        .into());
    }
    for (name, archive_path, chunks) in vpks {
        plain_name(name)?;
        let dir_bytes = files
            .iter()
            .find(|(path, _)| path.replace('\\', "/") == archive_path.as_str())
            .map(|(_, bytes)| *bytes)
            .ok_or_else(|| "Could not read that VPK mod.".to_string())?;
        let mut chunk_bytes = Vec::with_capacity(chunks.len());
        for chunk_path in chunks {
            let bytes = files
                .iter()
                .find(|(path, _)| path.replace('\\', "/") == chunk_path.as_str())
                .map(|(_, bytes)| *bytes)
                .ok_or_else(|| "Could not read a VPK chunk.".to_string())?;
            chunk_bytes.push(bytes);
        }
        deadlock::install_vpk_mod(game_dir, name, dir_bytes, &chunk_bytes)?;
    }
    Ok(())
}

fn read_archive(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pak") || ext.eq_ignore_ascii_case("vpk"))
    {
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| "Could not read that download.".to_string())?
            .to_string();
        let bytes =
            std::fs::read(path).map_err(|_| "Could not read that download.".to_string())?;
        return Ok(vec![(filename, bytes)]);
    }
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("7z"))
    {
        incoming::read_seven_zip(path)
    } else {
        read_zip(path)
    }
}

fn read_zip(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let file =
        std::fs::File::open(path).map_err(|_| "Could not read that download.".to_string())?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|_| "Could not read that download.".to_string())?;
    let mut files = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| "Could not read that download.".to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|_| "Could not read that download.".to_string())?;
        files.push((name, bytes));
    }
    Ok(files)
}

fn incoming_dir(cache: &Path) -> PathBuf {
    cache.join("incoming")
}

fn is_sha256_hex(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn checked_id(id: &str) -> Result<(), String> {
    if let Some((hash, name)) = incoming::split_row_id(id) {
        if is_sha256_hex(hash) && plain_name(name).is_ok() {
            return Ok(());
        }
        return Err("That download is no longer available.".into());
    }
    if is_sha256_hex(id) || plain_name(id).is_ok() {
        Ok(())
    } else {
        Err("That download is no longer available.".into())
    }
}

fn split_install_id(id: &str) -> (String, Option<String>) {
    if let Some((hash, name)) = incoming::split_row_id(id) {
        (hash.to_string(), Some(name.to_string()))
    } else {
        (id.to_string(), None)
    }
}

fn path_contained(root: &Path, candidate: &Path) -> bool {
    let Ok(relative) = candidate.strip_prefix(root) else {
        return false;
    };
    !relative.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir
                | std::path::Component::Prefix(_)
                | std::path::Component::RootDir
        )
    })
}

fn row_json_path(cache: &Path, id: &str) -> Result<PathBuf, String> {
    checked_id(id)?;
    let dir = incoming_dir(cache);
    let path = dir.join(format!("{id}.json"));
    if !path_contained(&dir, &path) {
        return Err("That download is no longer available.".into());
    }
    Ok(path)
}

fn write_cached_row(cache: &Path, row: &CachedDownload) -> Result<(), String> {
    let path = row_json_path(cache, &row.id)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(public_error)?;
    }
    let text = serde_json::to_string(row).map_err(public_error)?;
    std::fs::write(path, text).map_err(public_error)
}

fn read_cached_row(cache: &Path, id: &str) -> Option<CachedDownload> {
    let path = row_json_path(cache, id).ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn remove_cached_row(cache: &Path, id: &str) {
    if let Ok(path) = row_json_path(cache, id) {
        let _ = std::fs::remove_file(path);
    }
}

fn archive_is_allowed(path: &Path, cache: &Path, downloads: Option<&Path>) -> bool {
    if !path.is_file() {
        return false;
    }
    path_contained(&cache.join("nexus"), path)
        || downloads.is_some_and(|dir| path_contained(dir, path))
}

#[cfg_attr(windows, allow(dead_code))]
fn cached_binary_matches(path: &Path, sha256: &str) -> bool {
    path.is_file() && file_sha256(path).as_deref() == Some(sha256)
}

fn file_sha256(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return None,
        }
    }
    Some(hex_of(hasher.finalize()))
}

fn hex_of(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn locate_download(cache: &Path, downloads: Option<&Path>, id: &str) -> Result<PathBuf, String> {
    checked_id(id)?;
    let (key, _) = split_install_id(id);
    for lookup in [id, key.as_str()] {
        if let Some(row) = read_cached_row(cache, lookup) {
            let path = PathBuf::from(&row.path);
            if archive_is_allowed(&path, cache, downloads) {
                return Ok(path);
            }
        }
    }
    if let Some(path) = cached_path_for_hash(cache, &key) {
        if archive_is_allowed(&path, cache, downloads) {
            return Ok(path);
        }
    }
    let mut dirs = Vec::new();
    if let Some(dir) = downloads {
        dirs.push(dir.to_path_buf());
    }
    dirs.push(cache.join("nexus"));
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            if entry.file_name().to_str() == Some(id)
                || entry.file_name().to_str() == Some(key.as_str())
            {
                return Ok(entry.path());
            }
            if is_sha256_hex(&key) && file_sha256(&entry.path()).as_deref() == Some(key.as_str()) {
                return Ok(entry.path());
            }
        }
    }
    Err("That download is no longer available.".into())
}

fn cached_path_for_hash(cache: &Path, hash: &str) -> Option<PathBuf> {
    if !is_sha256_hex(hash) {
        return None;
    }
    let entries = std::fs::read_dir(incoming_dir(cache)).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_str()?;
        let Some(row_id) = name.strip_suffix(".json") else {
            continue;
        };
        if row_id != hash && !row_id.starts_with(&format!("{hash}--")) {
            continue;
        }
        let row = read_cached_row(cache, row_id)?;
        let path = PathBuf::from(row.path);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn cached_row_for_hash(cache: &Path, hash: &str) -> Option<CachedDownload> {
    if let Some(row) = read_cached_row(cache, hash) {
        return Some(row);
    }
    let entries = std::fs::read_dir(incoming_dir(cache)).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_str()?;
        let Some(row_id) = name.strip_suffix(".json") else {
            continue;
        };
        if row_id.starts_with(&format!("{hash}--")) {
            return read_cached_row(cache, row_id);
        }
    }
    None
}

fn choose_downloads_dir(saved: Option<&Path>, fallback: Option<&Path>) -> Option<PathBuf> {
    if let Some(saved) = saved {
        if !saved.as_os_str().is_empty() {
            return Some(saved.to_path_buf());
        }
    }
    fallback.filter(|path| path.is_dir()).map(Path::to_path_buf)
}

fn effective_downloads_dir(app: &tauri::AppHandle, saved: &settings::Settings) -> Option<PathBuf> {
    let fallback = app.path().download_dir().ok();
    choose_downloads_dir(saved.downloads_dir.as_deref(), fallback.as_deref())
}

fn find_download(app: &tauri::AppHandle, id: &str) -> Result<PathBuf, String> {
    checked_id(id)?;
    let cache = cache_dir(app)?;
    let settings = load_settings(app).unwrap_or_else(|_| empty_settings());
    let downloads = effective_downloads_dir(app, &settings);
    locate_download(&cache, downloads.as_deref(), id)
}

fn remember_installed(
    app: &tauri::AppHandle,
    game_id: &str,
    folder: &str,
    mod_id: Option<u64>,
    file_id: Option<u64>,
    version: Option<String>,
) -> Result<(), String> {
    if mod_id.is_none() && file_id.is_none() && version.is_none() {
        return Ok(());
    }
    let mut saved = load_settings(app)?;
    if let Some(record) = saved.mods.iter_mut().find(|record| {
        record.folder == folder && record.game.as_deref().unwrap_or(games::DARKTIDE) == game_id
    }) {
        record.nexus_mod_id = mod_id.or(record.nexus_mod_id);
        record.nexus_file_id = file_id.or(record.nexus_file_id);
        if version.is_some() {
            record.version = version;
        }
    } else {
        saved.mods.push(settings::ModRecord {
            folder: folder.to_string(),
            game: Some(game_id.to_string()),
            nexus_mod_id: mod_id,
            nexus_file_id: file_id,
            version,
        });
    }
    save_settings(app, &saved)
}

fn other_app_has_scheme() -> bool {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CLASSES_ROOT;
        let root = RegKey::predef(HKEY_CLASSES_ROOT);
        return root.open_subkey(SCHEME).is_ok();
    }
    #[cfg(not(windows))]
    {
        let Ok(output) = std::process::Command::new("xdg-mime")
            .args(["query", "default", &format!("x-scheme-handler/{SCHEME}")])
            .output()
        else {
            return false;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let text = text.trim();
        !text.is_empty()
            && !text.contains("mod-manager")
            && !text.contains("com.modmanager")
    }
}

fn notice_path(dir: &Path) -> PathBuf {
    dir.join("download-link-notice")
}

fn said_path(dir: &Path) -> PathBuf {
    dir.join("download-link-said")
}

fn note_other_owner(app: &tauri::AppHandle) {
    let Ok(dir) = config_dir(app) else {
        return;
    };
    if said_path(&dir).is_file() || notice_path(&dir).is_file() {
        return;
    }
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(notice_path(&dir), DOWNLOAD_LINK_NOTICE);
    let _ = app.emit("download-link-notice", DOWNLOAD_LINK_NOTICE);
}

fn register_scheme(app: &tauri::AppHandle) -> Result<(), String> {
    app.deep_link()
        .register(SCHEME)
        .map_err(|_| "Could not register the Nexus download link.".to_string())
}

fn prepare_download_link(app: &tauri::AppHandle) {
    if app.deep_link().is_registered(SCHEME).unwrap_or(false) {
        return;
    }
    if other_app_has_scheme() {
        note_other_owner(app);
        return;
    }
    let _ = register_scheme(app);
}

fn is_download_link(arg: &str) -> bool {
    arg.starts_with("nxm://")
}

struct DownloadWatch(Mutex<Option<notify::RecommendedWatcher>>);

fn watch_downloads(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<DownloadWatch>() else {
        return;
    };
    let mut slot = state.0.lock().unwrap_or_else(|err| err.into_inner());
    *slot = None;
    let saved = load_settings(app).unwrap_or_else(|_| empty_settings());
    let Some(dir) = effective_downloads_dir(app, &saved) else {
        return;
    };
    let handle = app.clone();
    let pending = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = pending.clone();
    *slot = incoming::watch_dir(&dir, move || {
        if flag.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let handle = handle.clone();
        let flag = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            flag.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = handle.emit("incoming-changed", ());
        });
    });
}

#[derive(Clone, Serialize)]
struct NxmTransferEvent {
    key: String,
    stage: String,
    label: String,
    written: u64,
    total: Option<u64>,
}

fn focus_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_always_on_top(true);
        let _ = window.set_focus();
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
        let win_clone = window.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(280));
            let _ = win_clone.set_always_on_top(false);
            let _ = win_clone.set_focus();
        });
    }
}

static IN_FLIGHT: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn spawn_link(app: tauri::AppHandle, url: String) {
    focus_main(&app);
    {
        let mut guard = IN_FLIGHT.lock().unwrap_or_else(|err| err.into_inner());
        let seen = guard.get_or_insert_with(HashSet::new);
        if !seen.insert(url.clone()) {
            return;
        }
    }
    tauri::async_runtime::spawn(async move {
        let result = handle_nxm(app.clone(), url.clone()).await;
        if let Err(err) = result {
            let _ = app.emit(
                "nxm-transfer",
                NxmTransferEvent {
                    key: url.clone(),
                    stage: "error".into(),
                    label: err.clone(),
                    written: 0,
                    total: None,
                },
            );
            let _ = app.emit("download-link-error", err);
        }
        if let Ok(mut guard) = IN_FLIGHT.lock() {
            if let Some(seen) = guard.as_mut() {
                seen.remove(&url);
            }
        }
    });
}

async fn run_blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| "Background operation failed.".to_string())?
}

async fn run_blocking_or<T, F>(default: T, work: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .unwrap_or(default)
}

#[tauri::command]
async fn list_mods(app: tauri::AppHandle) -> Vec<ModRow> {
    run_blocking_or(Vec::new(), move || {
        let Ok(saved) = load_settings(&app) else {
            return Vec::new();
        };
        let Ok(game_dir) = resolve_game_dir(&saved) else {
            return Vec::new();
        };
        let _ = persist_installed_versions(&app);
        let saved = load_settings(&app).unwrap_or(saved);
        list_mod_rows(&game_dir, &saved)
    })
    .await
}

fn toggle_pak_mod(mods: &Path, name: &str, enabled: bool) -> Result<(), String> {
    let mut pairs = Vec::new();
    let main_from = mods.join(if enabled {
        format!("{name}.pak.disabled")
    } else {
        format!("{name}.pak")
    });
    let main_to = mods.join(if enabled {
        format!("{name}.pak")
    } else {
        format!("{name}.pak.disabled")
    });
    pairs.push((main_from, main_to));
    for ext in archive::PAK_COMPANION_EXTS {
        let from = mods.join(if enabled {
            format!("{name}.{ext}.disabled")
        } else {
            format!("{name}.{ext}")
        });
        let to = mods.join(if enabled {
            format!("{name}.{ext}")
        } else {
            format!("{name}.{ext}.disabled")
        });
        if from.is_file() {
            pairs.push((from, to));
        }
    }
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (from, to) in pairs {
        if let Err(_) = std::fs::rename(&from, &to) {
            for (orig_from, orig_to) in done.into_iter().rev() {
                let _ = std::fs::rename(orig_to, orig_from);
            }
            return Err("Could not update that mod.".into());
        }
        done.push((from, to));
    }
    Ok(())
}

fn toggle_ron_bank_mod(game_dir: &Path, name: &str, enabled: bool) -> Result<(), String> {
    let desktop = games::ron_fmod_desktop_dir(game_dir);
    let backup = desktop.join(".modmanager-backup").join(name);
    let disabled_dir = desktop.join(".modmanager-disabled");
    let disabled = disabled_dir.join(name);
    let live = desktop.join(name);
    if enabled {
        if !disabled.is_file() {
            return Err("Could not enable that audio mod.".into());
        }
        std::fs::rename(&disabled, &live).map_err(|_| "Could not update that mod.".to_string())
    } else {
        if !live.is_file() {
            return Err("Could not disable that audio mod.".into());
        }
        std::fs::create_dir_all(&disabled_dir).map_err(public_error)?;
        std::fs::rename(&live, &disabled).map_err(|_| "Could not update that mod.".to_string())?;
        if backup.is_file() {
            let _ = std::fs::copy(&backup, &live);
        }
        Ok(())
    }
}

fn remove_pak_mod_files(mods: &Path, name: &str) -> Result<(), String> {
    let mut candidates = vec![
        mods.join(format!("{name}.pak")),
        mods.join(format!("{name}.pak.disabled")),
    ];
    for ext in archive::PAK_COMPANION_EXTS {
        candidates.push(mods.join(format!("{name}.{ext}")));
        candidates.push(mods.join(format!("{name}.{ext}.disabled")));
    }
    for path in candidates {
        if path.is_file() {
            std::fs::remove_file(path).map_err(public_error)?;
        }
    }
    Ok(())
}

fn remove_ron_bank_mod(game_dir: &Path, name: &str) -> Result<(), String> {
    let desktop = games::ron_fmod_desktop_dir(game_dir);
    let backup = desktop.join(".modmanager-backup").join(name);
    let disabled = desktop.join(".modmanager-disabled").join(name);
    let live = desktop.join(name);
    if disabled.is_file() {
        let _ = std::fs::remove_file(&disabled);
    }
    if backup.is_file() {
        std::fs::copy(&backup, &live).map_err(public_error)?;
        std::fs::remove_file(&backup).map_err(public_error)?;
    } else if live.is_file() {
        std::fs::remove_file(&live).map_err(public_error)?;
    }
    Ok(())
}

#[tauri::command]
async fn set_enabled(app: tauri::AppHandle, name: String, enabled: bool) -> Result<(), String> {
    run_blocking(move || {
        plain_name(&name)?;
        let game_dir = require_stopped(&app)?;
        let saved = load_settings(&app)?;
        let adapter = active_adapter(&saved);
        match adapter.format {
            games::ModFormat::UnrealPak => {
                if adapter.id == games::READY_OR_NOT && name.to_ascii_lowercase().ends_with(".bank")
                {
                    return toggle_ron_bank_mod(&game_dir, &name, enabled);
                }
                toggle_pak_mod(&adapter.mod_root(&game_dir), &name, enabled)
            }
            games::ModFormat::FolderMods => {
                let mods = adapter.mod_root(&game_dir);
                let from = mods.join(if enabled {
                    format!("{name}.disabled")
                } else {
                    name.clone()
                });
                let to = mods.join(if enabled {
                    name
                } else {
                    format!("{name}.disabled")
                });
                std::fs::rename(from, to).map_err(|_| "Could not update that mod.".to_string())
            }
            games::ModFormat::Source2Vpk => deadlock::set_vpk_enabled(&game_dir, &name, enabled),
            games::ModFormat::DarktideLua => {
                let mut order = read_order(&game_dir)?;
                if enabled {
                    load_order::add(&mut order, &name);
                    load_order::enable(&mut order, &name);
                } else {
                    load_order::disable(&mut order, &name);
                }
                write_order(&game_dir, &order)
            }
        }
    })
    .await
}

#[tauri::command]
async fn reorder(app: tauri::AppHandle, names: Vec<String>) -> Result<(), String> {
    run_blocking(move || {
        let saved = load_settings(&app)?;
        let adapter = active_adapter(&saved);
        if !adapter.supports_load_order {
            return Err(format!("{} does not use a mod load order.", adapter.title));
        }
        let game_dir = require_stopped(&app)?;
        if adapter.format == games::ModFormat::Source2Vpk {
            return deadlock::reorder_vpk_mods(&game_dir, &names);
        }
        let mut order = read_order(&game_dir)?;
        load_order::reorder(&mut order, &names);
        write_order(&game_dir, &order)
    })
    .await
}

#[tauri::command]
async fn remove_mod(app: tauri::AppHandle, name: String) -> Result<(), String> {
    run_blocking(move || {
        plain_name(&name)?;
        let game_dir = require_stopped(&app)?;
        let mut saved = load_settings(&app)?;
        let adapter = active_adapter(&saved);
        match adapter.format {
            games::ModFormat::UnrealPak => {
                if adapter.id == games::READY_OR_NOT && name.to_ascii_lowercase().ends_with(".bank")
                {
                    remove_ron_bank_mod(&game_dir, &name)?;
                } else {
                    remove_pak_mod_files(&adapter.mod_root(&game_dir), &name)?;
                }
            }
            games::ModFormat::FolderMods => {
                let mods = adapter.mod_root(&game_dir);
                for path in [mods.join(&name), mods.join(format!("{name}.disabled"))] {
                    if path.is_dir() {
                        std::fs::remove_dir_all(path).map_err(public_error)?;
                    }
                }
            }
            games::ModFormat::Source2Vpk => {
                deadlock::remove_vpk_mod(&game_dir, &name)?;
            }
            games::ModFormat::DarktideLua => {
                let mut order = read_order(&game_dir)?;
                load_order::remove(&mut order, &name);
                write_order(&game_dir, &order)?;
                let folder = game_dir.join("mods").join(&name);
                if folder.is_dir() {
                    std::fs::remove_dir_all(folder).map_err(public_error)?;
                }
            }
        }
        let game_id = adapter.id;
        if let Some(pack_list) = saved.packs.get_mut(&game_id) {
            pack_list.retain(|item| item != &name);
        }
        saved.pack.retain(|item| item != &name);
        let _ = save_settings(&app, &saved);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn incoming(app: tauri::AppHandle) -> Vec<IncomingRow> {
    run_blocking_or(Vec::new(), move || {
        let saved = load_settings(&app).unwrap_or_else(|_| empty_settings());
        let adapter = active_adapter(&saved);
        let scanned = effective_downloads_dir(&app, &saved)
            .as_deref()
            .map(incoming::download_entries)
            .unwrap_or_default();
        let skipped = skips_for_game(&saved.skipped, &adapter.id);
        let allow_banks = adapter.id == games::READY_OR_NOT;
        let mut rows = incoming::collect_incoming_for_game(
            &scanned,
            &skipped,
            adapter.format,
            allow_banks,
        );
        if let Ok(cache) = cache_dir(&app) {
            rows.extend(cached_incoming(&cache, &skipped, &adapter.id));
        }
        rows
    })
    .await
}

fn cached_incoming(cache: &Path, skipped: &[String], game_id: &str) -> Vec<IncomingRow> {
    let Ok(entries) = std::fs::read_dir(incoming_dir(cache)) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(id) = name.strip_suffix(".json") else {
            continue;
        };
        if !settings::should_offer(0, id, skipped) {
            continue;
        }
        if let Some((hash, _)) = incoming::split_row_id(id) {
            if !settings::should_offer(0, hash, skipped) {
                continue;
            }
        }
        let Some(cached) = read_cached_row(cache, id) else {
            continue;
        };
        if cached.game != game_id {
            continue;
        }
        if !Path::new(&cached.path).is_file() {
            continue;
        }
        rows.push(IncomingRow {
            id: cached.id,
            label: cached.label,
            kind: cached.kind,
            installable: cached.installable,
        });
    }
    rows
}

#[tauri::command]
async fn rename_mod(
    app: tauri::AppHandle,
    name: String,
    new_name: String,
) -> Result<String, String> {
    run_blocking(move || {
        plain_name(&name)?;
        let game_dir = require_stopped(&app)?;
        let mut saved = load_settings(&app)?;
        let adapter = active_adapter(&saved);
        if adapter.format != games::ModFormat::Source2Vpk {
            return Err(format!(
                "Renaming is only supported for {} VPK mods.",
                adapter.title
            ));
        }
        let renamed = deadlock::rename_vpk_mod(&game_dir, &name, &new_name)?;
        let game_id = adapter.id;
        for record in &mut saved.mods {
            if record.folder == name
                && record.game.as_deref().unwrap_or(games::DARKTIDE) == game_id
            {
                record.folder = renamed.clone();
            }
        }
        if let Some(pack_list) = saved.packs.get_mut(&game_id) {
            for item in pack_list.iter_mut() {
                if *item == name {
                    *item = renamed.clone();
                }
            }
        }
        for item in &mut saved.pack {
            if *item == name {
                *item = renamed.clone();
            }
        }
        let _ = save_settings(&app, &saved);
        Ok(renamed)
    })
    .await
}

#[tauri::command]
async fn confirm_install(app: tauri::AppHandle, id: String) -> Result<(), String> {
    run_blocking(move || {
        checked_id(&id)?;
        let (archive_key, only) = split_install_id(&id);
        let saved = load_settings(&app)?;
        let adapter = active_adapter(&saved);
        let game_id = adapter.id.clone();
        let game_dir = require_stopped(&app)?;
        let cache = cache_dir(&app)?;
        let cached = read_cached_row(&cache, &id)
            .or_else(|| read_cached_row(&cache, &archive_key))
            .or_else(|| cached_row_for_hash(&cache, &archive_key));
        if cached.as_ref().is_some_and(|row| row.game != game_id) {
            return Err("Select the game this download was made for.".into());
        }
        let archive_path = find_download(&app, &archive_key)?;
        let archive_hint: Option<String> = cached
            .as_ref()
            .and_then(|row| row.hint_name.clone())
            .or_else(|| {
                archive_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
            });
        let owned = read_archive(&archive_path)?;
        let refs: Vec<(&str, &[u8])> = owned
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        install_archive_for_adapter_with_hint(
            &adapter,
            &game_dir,
            &refs,
            false,
            only.as_deref(),
            archive_hint.as_deref(),
        )?;
        record_skip_token(&app, &game_id, &id, &archive_path, only.is_none())?;
        let names: Vec<String> = refs.iter().map(|(name, _)| (*name).to_string()).collect();
        let allow_banks = adapter.id == games::READY_OR_NOT;
        let detected = archive::classify_for_format_with_hint(
            &names,
            adapter.format,
            allow_banks,
            archive_hint.as_deref(),
        );
        if adapter.supports_patch
            && detected
                .iter()
                .any(|item| matches!(item, archive::Detected::Loader))
        {
            apply_patch(&app, true)?;
        }
        let installed = installed_names(&detected, only.as_deref());
        let stamp = installed.len() == 1;
        let mods_root = adapter.mod_root(&game_dir);
        for name in &installed {
            let version = match adapter.format {
                games::ModFormat::UnrealPak | games::ModFormat::Source2Vpk => None,
                games::ModFormat::DarktideLua | games::ModFormat::FolderMods => {
                    read_mod_meta(&mods_root.join(name)).0
                }
            };
            let mod_id = if stamp {
                cached.as_ref().and_then(|row| row.nexus_mod_id)
            } else {
                None
            };
            let file_id = if stamp {
                cached.as_ref().and_then(|row| row.nexus_file_id)
            } else {
                None
            };
            remember_installed(&app, &game_id, name, mod_id, file_id, version)?;
        }
        remove_cached_install(&cache, &id, only.is_none());
        if let Some(row) = &cached {
            if row.kind == "pack" {
                let _ = std::fs::remove_file(&row.path);
            }
        }
        Ok(())
    })
    .await
}

fn installed_names(detected: &[archive::Detected], only: Option<&str>) -> Vec<String> {
    detected
        .iter()
        .filter_map(|item| match item {
            archive::Detected::Mod { name, .. }
            | archive::Detected::Pak { name, .. }
            | archive::Detected::Bank { name, .. }
            | archive::Detected::Vpk { name, .. }
            | archive::Detected::Folder { name, .. } => Some(name.clone()),
            _ => None,
        })
        .filter(|name| only.is_none() || only == Some(name.as_str()))
        .collect()
}

fn note_skipped(skipped: &mut Vec<String>, hash: &str) {
    if hash.is_empty() || skipped.iter().any(|item| item == hash) {
        return;
    }
    skipped.push(hash.to_string());
}

fn skips_for_game(skipped: &[String], game_id: &str) -> Vec<String> {
    let prefix = format!("{game_id}::");
    let mut result: Vec<String> = skipped
        .iter()
        .filter_map(|item| item.strip_prefix(&prefix).map(str::to_string))
        .collect();
    if game_id == games::DARKTIDE {
        result.extend(skipped.iter().filter(|item| !item.contains("::")).cloned());
    }
    result
}

fn record_skip_token(
    app: &tauri::AppHandle,
    game_id: &str,
    id: &str,
    path: &Path,
    whole: bool,
) -> Result<(), String> {
    let token = if whole {
        if is_sha256_hex(id) {
            id.to_string()
        } else if let Some((hash, _)) = incoming::split_row_id(id) {
            hash.to_string()
        } else {
            file_sha256(path).unwrap_or_else(|| id.to_string())
        }
    } else {
        id.to_string()
    };
    let mut saved = load_settings(app)?;
    note_skipped(&mut saved.skipped, &format!("{game_id}::{token}"));
    save_settings(app, &saved)
}

fn remove_cached_install(cache: &Path, id: &str, whole: bool) {
    remove_cached_row(cache, id);
    if !whole {
        return;
    }
    let (key, _) = split_install_id(id);
    let Ok(entries) = std::fs::read_dir(incoming_dir(cache)) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Some(row_id) = name.strip_suffix(".json") else {
            continue;
        };
        if row_id == key || row_id.starts_with(&format!("{key}--")) {
            remove_cached_row(cache, row_id);
        }
    }
}

#[tauri::command]
async fn skip_incoming(app: tauri::AppHandle, id: String) -> Result<(), String> {
    run_blocking(move || {
        checked_id(&id)?;
        let mut saved = load_settings(&app)?;
        let hash = if is_sha256_hex(&id) || incoming::split_row_id(&id).is_some() {
            id.clone()
        } else {
            find_download(&app, &id)
                .ok()
                .and_then(|path| file_sha256(&path))
                .unwrap_or_else(|| id.clone())
        };
        let game_id = active_game_id(&saved).to_string();
        note_skipped(&mut saved.skipped, &format!("{game_id}::{hash}"));
        save_settings(&app, &saved)?;
        if let Ok(cache) = cache_dir(&app) {
            let cached = read_cached_row(&cache, &id);
            remove_cached_row(&cache, &id);
            if let Some(row) = cached.filter(|row| row.kind == "pack") {
                let _ = std::fs::remove_file(row.path);
            }
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn patch_status(app: tauri::AppHandle) -> String {
    run_blocking_or("unknown".into(), move || {
        let Ok(saved) = load_settings(&app) else {
            return "unknown".into();
        };
        let game_id = active_game_id(&saved);
        if game_id != games::DARKTIDE && game_id != games::DEADLOCK {
            return "not used".into();
        }
        let Ok(game_dir) = resolve_game_dir(&saved) else {
            return "unknown".into();
        };
        let state = if game_id == games::DEADLOCK {
            deadlock::patch_state(&game_dir)
        } else {
            read_patch_state(&game_dir)
        };
        patch_word(state).to_string()
    })
    .await
}

#[tauri::command]
async fn enable_patch(app: tauri::AppHandle) -> Result<(), String> {
    run_blocking(move || apply_patch(&app, true)).await
}

#[tauri::command]
async fn disable_patch(app: tauri::AppHandle) -> Result<(), String> {
    run_blocking(move || apply_patch(&app, false)).await
}

#[tauri::command]
fn launch_game(app: tauri::AppHandle) -> Result<(), String> {
    let settings = load_settings(&app)?;
    let url = games::launch_url(active_game_id(&settings), &settings.games)
        .ok_or_else(|| "Set a Steam App ID for this game to launch via Steam.".to_string())?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| "Could not open Steam.".to_string())
}

#[tauri::command]
fn get_settings(app: tauri::AppHandle) -> settings::Settings {
    let mut saved = load_settings(&app).unwrap_or_else(|_| empty_settings());
    saved.downloads_dir = effective_downloads_dir(&app, &saved);
    saved
}

#[tauri::command]
fn set_game_dir(app: tauri::AppHandle, path: String) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("choose a game folder".into());
    }
    let mut saved = load_settings(&app)?;
    let game_id = active_game_id(&saved).to_string();
    upsert_game(&mut saved, &game_id, PathBuf::from(path))?;
    save_settings(&app, &saved)
}

#[tauri::command]
fn add_game(app: tauri::AppHandle, game_id: String, path: String) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("Choose a game folder.".into());
    }
    let mut saved = load_settings(&app)?;
    upsert_game(&mut saved, &game_id, PathBuf::from(path))?;
    save_settings(&app, &saved)
}

#[tauri::command]
fn select_game(app: tauri::AppHandle, game_id: String) -> Result<(), String> {
    let mut saved = load_settings(&app)?;
    let path = saved
        .games
        .iter()
        .find(|game| game.id == game_id)
        .map(|profile| profile.path.clone())
        .ok_or_else(|| "Add this game first.".to_string())?;
    saved.active_game = Some(game_id);
    saved.game_dir = Some(path);
    sync_active_pack(&mut saved);
    save_settings(&app, &saved)
}

#[tauri::command]
fn remove_game(app: tauri::AppHandle, game_id: String) -> Result<(), String> {
    let mut saved = load_settings(&app)?;
    let before = saved.games.len();
    saved.games.retain(|game| game.id != game_id);
    if saved.games.len() == before {
        return Err("Game profile not found.".into());
    }
    saved.packs.remove(&game_id);
    if saved.active_game.as_deref() == Some(game_id.as_str()) {
        if let Some(first) = saved.games.first() {
            saved.active_game = Some(first.id.clone());
            saved.game_dir = Some(first.path.clone());
        } else {
            saved.active_game = None;
            saved.game_dir = None;
        }
    }
    sync_active_pack(&mut saved);
    save_settings(&app, &saved)
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
fn save_custom_game(
    app: tauri::AppHandle,
    title: String,
    path: String,
    format: games::ModFormat,
    mods_dir: String,
    steam_app_id: Option<u32>,
    steam_dir_name: Option<String>,
    nexus_domain: Option<String>,
    executable: Option<String>,
) -> Result<String, String> {
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err("Enter a game title.".into());
    }
    let id = games::slugify_game_id(&title);
    if id.is_empty() {
        return Err("Enter a valid game title.".into());
    }
    let game_path = PathBuf::from(path.trim());
    if !game_path.is_dir() {
        return Err("That game folder does not exist.".into());
    }
    let clean_mods_dir = games::validate_relative_mods_dir(&mods_dir)?;
    let clean_opt = |opt: Option<String>| {
        opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    };
    let profile = games::GameProfile {
        id: id.clone(),
        title,
        path: game_path.clone(),
        format: Some(format),
        mods_dir: Some(clean_mods_dir),
        steam_app_id,
        steam_dir_name: clean_opt(steam_dir_name),
        nexus_domain: clean_opt(nexus_domain),
        executable: clean_opt(executable),
    };
    if let Some(adapter) = games::resolve_adapter(&id, std::slice::from_ref(&profile)) {
        let _ = std::fs::create_dir_all(adapter.mod_root(&game_path));
    }
    let mut saved = load_settings(&app)?;
    if let Some(existing) = saved.games.iter_mut().find(|game| game.id == id) {
        *existing = profile;
    } else {
        saved.games.push(profile);
    }
    saved.active_game = Some(id.clone());
    saved.game_dir = Some(game_path);
    sync_active_pack(&mut saved);
    save_settings(&app, &saved)?;
    Ok(id)
}

#[tauri::command]
fn set_downloads_dir(app: tauri::AppHandle, path: String) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("choose a downloads folder".into());
    }
    let mut saved = load_settings(&app)?;
    saved.downloads_dir = Some(PathBuf::from(path));
    save_settings(&app, &saved)?;
    watch_downloads(&app);
    Ok(())
}

#[tauri::command]
async fn set_api_key(app: tauri::AppHandle, key: String) -> Result<(), String> {
    let dir = config_dir(&app)?;
    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("The API key is empty.".into());
    }
    store_api_key(&dir, &key)?;
    let client = match nexus_client() {
        Ok(client) => client,
        Err(_) => {
            let mut saved = load_settings(&app)?;
            saved.nexus_user_id = None;
            save_settings(&app, &saved)?;
            return Ok(());
        }
    };
    let response = match nexus_send(
        &client,
        "https://api.nexusmods.com/v1/users/validate.json",
        &key,
    )
    .await
    {
        Ok(response) => response,
        Err(_) => {
            let mut saved = load_settings(&app)?;
            saved.nexus_user_id = None;
            save_settings(&app, &saved)?;
            return Ok(());
        }
    };
    if response.status().as_u16() == 401 || response.status().as_u16() == 403 {
        forget_api_key(&dir);
        return Err("Nexus rejected the API key.".into());
    }
    if !response.status().is_success() {
        let mut saved = load_settings(&app)?;
        saved.nexus_user_id = None;
        save_settings(&app, &saved)?;
        return Ok(());
    }
    let body: serde_json::Value = match response.json().await {
        Ok(body) => body,
        Err(_) => {
            let mut saved = load_settings(&app)?;
            saved.nexus_user_id = None;
            save_settings(&app, &saved)?;
            return Ok(());
        }
    };
    let mut saved = load_settings(&app)?;
    saved.nexus_user_id = body.get("user_id").and_then(|value| value.as_u64());
    save_settings(&app, &saved)
}

fn accept_download_link(
    url: &str,
    account_user_id: Option<u64>,
    games: &[games::GameProfile],
) -> Result<nexus::NxmLink, nexus::NxmError> {
    match account_user_id {
        Some(id) => nexus::decide_nxm_for_games(url, id, games),
        None => nexus::parse_nxm_for_games(url, games),
    }
}

#[tauri::command]
async fn handle_nxm(app: tauri::AppHandle, url: String) -> Result<(), String> {
    focus_main(&app);
    let saved = load_settings(&app)?;
    let link = accept_download_link(&url, saved.nexus_user_id, &saved.games).map_err(link_error)?;
    let transfer_label = format!("Nexus mod #{} (file #{})", link.mod_id, link.file_id);
    let _ = app.emit(
        "nxm-transfer",
        NxmTransferEvent {
            key: url.clone(),
            stage: "connecting".into(),
            label: transfer_label.clone(),
            written: 0,
            total: None,
        },
    );
    let dir = config_dir(&app)?;
    let key = read_api_key(&dir);
    if key.is_empty() {
        return Err("A Nexus API key is required for a Nexus download link.".into());
    }
    let client = nexus_client()?;
    let api = format!(
        "https://api.nexusmods.com{}",
        nexus::download_link_path(&link)
    );
    let response = nexus_send(&client, &api, &key).await?;
    if !response.status().is_success() {
        return Err("Could not download the Nexus download link.".into());
    }
    let files: Vec<serde_json::Value> = response
        .json()
        .await
        .map_err(|_| "Could not read the Nexus download link.".to_string())?;
    let uri = files
        .iter()
        .find_map(|item| {
            item.get("URI")
                .or_else(|| item.get("uri"))
                .and_then(|value| value.as_str())
        })
        .ok_or_else(|| "The Nexus download link returned no file.".to_string())?
        .to_string();
    let response = client
        .get(&uri)
        .timeout(FILE_TIMEOUT)
        .send()
        .await
        .map_err(|_| "Could not download the Nexus download link.".to_string())?;
    let disposition = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let named = disposition
        .as_deref()
        .and_then(extension_from_disposition)
        .or_else(|| extension_from_url(&uri))
        .unwrap_or("zip");
    let cdn_filename = disposition
        .as_deref()
        .and_then(filename_from_disposition)
        .or_else(|| filename_from_url(&uri));
    let nexus_title = fetch_nexus_mod_title(&client, &link.game, link.mod_id, &key).await;
    let hint_name = nexus_title.clone().or(cdn_filename);
    let transfer_label = nexus_title.unwrap_or(transfer_label);
    let game_id = games::from_nexus_domain(&link.game, &saved.games)
        .unwrap_or_else(|| games::DARKTIDE.to_string());
    let format = games::resolve_adapter(&game_id, &saved.games)
        .map(|a| a.format)
        .unwrap_or(games::ModFormat::DarktideLua);
    let cache = cache_dir(&app)?;
    let folder = cache.join("nexus");
    std::fs::create_dir_all(&folder).map_err(public_error)?;
    let file_path = folder.join(format!(
        "{}-{}-{}.{}",
        game_id, link.mod_id, link.file_id, named
    ));
    let id = save_download(&app, &url, &transfer_label, response, &file_path).await?;
    let file_path = align_archive_extension(&file_path)?;
    let (detected, label, kind, installable) = classify_saved(
        &file_path,
        format,
        game_id == games::READY_OR_NOT,
        hint_name.as_deref(),
    );
    let final_label = label.clone();
    cache_download_rows(
        &cache,
        &id,
        &file_path,
        &detected,
        link.mod_id,
        link.file_id,
        &game_id,
        hint_name,
        (label, kind, installable),
    )?;
    let _ = app.emit(
        "nxm-transfer",
        NxmTransferEvent {
            key: url,
            stage: "done".into(),
            label: final_label,
            written: 0,
            total: None,
        },
    );
    let _ = app.emit("incoming-changed", ());
    Ok(())
}

fn extension_from_name(name: &str) -> Option<&'static str> {
    let name = name.split('?').next().unwrap_or(name);
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let ext = name.rsplit_once('.')?.1;
    if ext.eq_ignore_ascii_case("7z") {
        Some("7z")
    } else if ext.eq_ignore_ascii_case("zip") {
        Some("zip")
    } else if ext.eq_ignore_ascii_case("pak") {
        Some("pak")
    } else if ext.eq_ignore_ascii_case("vpk") {
        Some("vpk")
    } else {
        None
    }
}

fn extension_from_url(uri: &str) -> Option<&'static str> {
    let path = uri.split('?').next().unwrap_or(uri);
    extension_from_name(path)
}

async fn fetch_nexus_mod_title(
    client: &reqwest::Client,
    game_domain: &str,
    mod_id: u64,
    key: &str,
) -> Option<String> {
    let url = format!("https://api.nexusmods.com/v1/games/{game_domain}/mods/{mod_id}.json");
    let response = nexus_send(client, &url, key).await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: serde_json::Value = response.json().await.ok()?;
    body.get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn filename_from_url(uri: &str) -> Option<String> {
    let path = uri.split('?').next().unwrap_or(uri);
    let name = path.rsplit('/').next()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.replace("%20", " "))
    }
}

fn filename_from_disposition(value: &str) -> Option<String> {
    for part in value.split(';') {
        let part = part.trim();
        if let Some(rest) = strip_prefix_ignore(part, "filename*=") {
            let name = rest.rsplit_once("''").map(|(_, name)| name).unwrap_or(rest);
            let name = name.trim().trim_matches('"');
            if !name.is_empty() {
                return Some(name.replace("%20", " "));
            }
        } else if let Some(rest) = strip_prefix_ignore(part, "filename=") {
            let name = rest.trim().trim_matches('"');
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn extension_from_disposition(value: &str) -> Option<&'static str> {
    for part in value.split(';') {
        let part = part.trim();
        if let Some(rest) = strip_prefix_ignore(part, "filename*=") {
            let name = rest.rsplit_once("''").map(|(_, name)| name).unwrap_or(rest);
            let name = name.trim_matches('"');
            if let Some(ext) = extension_from_name(name) {
                return Some(ext);
            }
        } else if let Some(rest) = strip_prefix_ignore(part, "filename=") {
            let name = rest.trim().trim_matches('"');
            if let Some(ext) = extension_from_name(name) {
                return Some(ext);
            }
        }
    }
    None
}

fn strip_prefix_ignore<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() >= prefix.len() && text[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

fn extension_from_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"7z\xBC\xAF\x27\x1C") {
        Some("7z")
    } else if bytes.starts_with(b"PK") {
        Some("zip")
    } else {
        None
    }
}

fn align_archive_extension(path: &Path) -> Result<PathBuf, String> {
    let mut file = std::fs::File::open(path).map_err(public_error)?;
    let mut magic = [0u8; 6];
    let read = std::io::Read::read(&mut file, &mut magic).map_err(public_error)?;
    drop(file);
    let Some(detected) = extension_from_magic(&magic[..read]) else {
        return Ok(path.to_path_buf());
    };
    let current = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    if current.eq_ignore_ascii_case(detected) {
        return Ok(path.to_path_buf());
    }
    let dest = path.with_extension(detected);
    std::fs::rename(path, &dest).map_err(public_error)?;
    Ok(dest)
}

fn classify_saved(
    path: &Path,
    format: games::ModFormat,
    allow_fmod_banks: bool,
    hint_name: Option<&str>,
) -> (Vec<archive::Detected>, String, String, bool) {
    let name = path
        .file_name()
        .and_then(|item| item.to_str())
        .unwrap_or("");
    if name.to_ascii_lowercase().ends_with(".7z") && !incoming::seven_zip_on_path() {
        return (
            vec![archive::Detected::Unknown],
            "need a zip".into(),
            "unknown".into(),
            false,
        );
    }
    let names: Vec<String> = read_archive(path)
        .map(|files| files.into_iter().map(|(entry, _)| entry).collect())
        .unwrap_or_default();
    let detected = archive::classify_for_format_with_hint(
        &names,
        format,
        allow_fmod_banks,
        hint_name.or(Some(name)),
    );
    let (label, kind, installable) = incoming_label(&detected, path);
    (detected, label, kind, installable)
}

#[allow(clippy::too_many_arguments)]
fn cache_download_rows(
    cache: &Path,
    hash: &str,
    path: &Path,
    detected: &[archive::Detected],
    mod_id: u64,
    file_id: u64,
    game_id: &str,
    hint_name: Option<String>,
    fallback: (String, String, bool),
) -> Result<(), String> {
    let mods: Vec<&str> = detected
        .iter()
        .filter_map(|item| match item {
            archive::Detected::Mod { name, .. }
            | archive::Detected::Pak { name, .. }
            | archive::Detected::Bank { name, .. }
            | archive::Detected::Vpk { name, .. }
            | archive::Detected::Folder { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let loader = detected
        .iter()
        .any(|item| matches!(item, archive::Detected::Loader));
    if loader || mods.is_empty() {
        let (label, kind, installable) = fallback;
        return write_cached_row(
            cache,
            &CachedDownload {
                id: hash.to_string(),
                label,
                kind,
                installable,
                path: path.display().to_string(),
                game: game_id.to_string(),
                nexus_mod_id: Some(mod_id),
                nexus_file_id: Some(file_id),
                hint_name,
            },
        );
    }
    for name in mods {
        write_cached_row(
            cache,
            &CachedDownload {
                id: incoming::mod_row_id(hash, name),
                label: name.to_string(),
                kind: "mod".into(),
                installable: true,
                path: path.display().to_string(),
                game: game_id.to_string(),
                nexus_mod_id: Some(mod_id),
                nexus_file_id: Some(file_id),
                hint_name: hint_name.clone(),
            },
        )?;
    }
    Ok(())
}

async fn save_download(
    app: &tauri::AppHandle,
    key: &str,
    label: &str,
    mut response: reqwest::Response,
    dest: &Path,
) -> Result<String, String> {
    if !download_response_ok(response.status().as_u16()) {
        return Err("Could not download the Nexus download link.".into());
    }
    let total = response.content_length();
    if total.is_some_and(|len| len > DOWNLOAD_CAP) {
        return Err("Could not download the Nexus download link.".into());
    }
    let result = write_download(app, key, label, total, &mut response, dest).await;
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

async fn write_download(
    app: &tauri::AppHandle,
    key: &str,
    label: &str,
    total: Option<u64>,
    response: &mut reqwest::Response,
    dest: &Path,
) -> Result<String, String> {
    let mut file = std::fs::File::create(dest).map_err(public_error)?;
    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut last_emit = std::time::Instant::now();
    let _ = app.emit(
        "nxm-transfer",
        NxmTransferEvent {
            key: key.to_string(),
            stage: "downloading".into(),
            label: label.to_string(),
            written: 0,
            total,
        },
    );
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not download the Nexus download link.".to_string())?
    {
        accept_download_bytes(&mut written, chunk.len() as u64, DOWNLOAD_CAP)?;
        hasher.update(&chunk);
        std::io::Write::write_all(&mut file, &chunk).map_err(public_error)?;
        if last_emit.elapsed() >= std::time::Duration::from_millis(110) {
            last_emit = std::time::Instant::now();
            let _ = app.emit(
                "nxm-transfer",
                NxmTransferEvent {
                    key: key.to_string(),
                    stage: "downloading".into(),
                    label: label.to_string(),
                    written,
                    total,
                },
            );
        }
    }
    Ok(hex_of(hasher.finalize()))
}

fn incoming_label(detected: &[archive::Detected], path: &Path) -> (String, String, bool) {
    if detected
        .iter()
        .any(|item| matches!(item, archive::Detected::Loader))
    {
        return ("loader".into(), "loader".into(), true);
    }
    for item in detected {
        match item {
            archive::Detected::Mod { name, .. }
            | archive::Detected::Pak { name, .. }
            | archive::Detected::Bank { name, .. }
            | archive::Detected::Vpk { name, .. }
            | archive::Detected::Folder { name, .. } => {
                return (name.clone(), "mod".into(), true);
            }
            _ => {}
        }
    }
    let label = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("download")
        .to_string();
    (label, "unknown".into(), false)
}

#[tauri::command]
async fn auto_find_game(app: tauri::AppHandle, game_id: String) -> Result<Vec<String>, String> {
    run_blocking(move || {
        let settings = load_settings(&app)?;
        if games::resolve_adapter(&game_id, &settings.games).is_none() {
            return Err("Choose a supported game.".into());
        }
        let saved = settings
            .games
            .iter()
            .find(|game| game.id == game_id)
            .map(|game| game.path.clone());
        let mut found = discover_game_dirs(&game_id, &settings.games);
        if let Some(path) = saved.filter(|path| path.is_dir()) {
            if !found.iter().any(|found| found == &path) {
                found.push(path);
            }
        }
        let found = found
            .into_iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>();
        if found.len() == 1 {
            add_game(app, game_id, found[0].clone())?;
        }
        Ok(found)
    })
    .await
}

fn count_files_recursive(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0usize;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            total += count_files_recursive(&entry.path());
        } else if kind.is_file() {
            total += 1;
        }
    }
    total
}

fn is_ron_loose_user_pak(filename: &str) -> Option<String> {
    let lower = filename.to_ascii_lowercase();
    if !lower.ends_with(".pak") {
        return None;
    }
    let stem = &filename[..filename.len() - 4];
    if stem.is_empty() || stem.starts_with('.') {
        return None;
    }
    let stem_lower = stem.to_ascii_lowercase();
    // Never touch Ready or Not vanilla game archives (e.g. pakchunk0-Windows.pak, ReadyOrNot-Windows.pak).
    let is_vanilla = stem_lower.contains("-windows")
        || stem_lower.starts_with("readyornot")
        || stem_lower == "global";
    if is_vanilla {
        return None;
    }
    if stem_lower.ends_with("_p") || stem_lower.starts_with("pakchunk99") {
        return plain_name(stem).ok().map(|_| stem.to_string());
    }
    None
}

fn inspect_ron_status(game_dir: &Path) -> RonStatus {
    let mod_io_dir = games::ron_mod_io_dir(game_dir);
    let mod_io_files = if mod_io_dir.is_dir() {
        count_files_recursive(&mod_io_dir)
    } else {
        0
    };
    let win64 = games::ron_win64_dir(game_dir);
    let ue4ss_installed = win64.join("ue4ss").is_dir() && win64.join("dwmapi.dll").is_file();

    let mut loose_paks_in_root = Vec::new();
    let paks_dir = games::pak_folder(game_dir);
    if let Ok(entries) = std::fs::read_dir(&paks_dir) {
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|k| k.is_file()) {
                continue;
            }
            let filename = entry.file_name().to_string_lossy().into_owned();
            if let Some(stem) = is_ron_loose_user_pak(&filename) {
                loose_paks_in_root.push(stem);
            }
        }
    }
    loose_paks_in_root.sort();
    RonStatus {
        mod_io_files,
        ue4ss_installed,
        loose_paks_in_root,
    }
}

fn clear_ron_mod_io_in(game_dir: &Path) -> Result<usize, String> {
    let mod_io_dir = games::ron_mod_io_dir(game_dir);
    if !mod_io_dir.is_dir() {
        return Ok(0);
    }
    if !path_contained(&games::pak_folder(game_dir), &mod_io_dir) {
        return Err("Refusing to modify a folder outside Ready or Not Paks.".into());
    }
    let count = count_files_recursive(&mod_io_dir);
    std::fs::remove_dir_all(&mod_io_dir).map_err(public_error)?;
    Ok(count)
}

fn migrate_ron_root_paks_in(game_dir: &Path) -> Result<usize, String> {
    let paks_dir = games::pak_folder(game_dir);
    let mods_dir = paks_dir.join("~mods");
    let status = inspect_ron_status(game_dir);
    if status.loose_paks_in_root.is_empty() {
        return Ok(0);
    }
    std::fs::create_dir_all(&mods_dir).map_err(public_error)?;
    let mut moved = 0usize;
    for stem in status.loose_paks_in_root {
        let src_pak = paks_dir.join(format!("{stem}.pak"));
        let dst_pak = mods_dir.join(format!("{stem}.pak"));
        if !src_pak.is_file() {
            continue;
        }
        if dst_pak.exists() {
            let _ = std::fs::remove_file(&dst_pak);
        }
        std::fs::rename(&src_pak, &dst_pak).map_err(public_error)?;
        for ext in archive::PAK_COMPANION_EXTS {
            let src_comp = paks_dir.join(format!("{stem}.{ext}"));
            if src_comp.is_file() {
                let dst_comp = mods_dir.join(format!("{stem}.{ext}"));
                if dst_comp.exists() {
                    let _ = std::fs::remove_file(&dst_comp);
                }
                let _ = std::fs::rename(&src_comp, &dst_comp);
            }
        }
        moved += 1;
    }
    Ok(moved)
}

#[tauri::command]
async fn ron_status(app: tauri::AppHandle) -> RonStatus {
    run_blocking_or(RonStatus::default(), move || {
        let Ok(saved) = load_settings(&app) else {
            return RonStatus::default();
        };
        if active_game_id(&saved) != games::READY_OR_NOT {
            return RonStatus::default();
        }
        let Ok(game_dir) = resolve_game_dir(&saved) else {
            return RonStatus::default();
        };
        inspect_ron_status(&game_dir)
    })
    .await
}

#[tauri::command]
async fn clear_ron_mod_io(app: tauri::AppHandle) -> Result<usize, String> {
    run_blocking(move || {
        let saved = load_settings(&app)?;
        if active_game_id(&saved) != games::READY_OR_NOT {
            return Err("mod.io cleanup is only available for Ready or Not.".into());
        }
        let game_dir = require_stopped(&app)?;
        clear_ron_mod_io_in(&game_dir)
    })
    .await
}

#[tauri::command]
async fn migrate_ron_root_paks(app: tauri::AppHandle) -> Result<usize, String> {
    run_blocking(move || {
        let saved = load_settings(&app)?;
        if active_game_id(&saved) != games::READY_OR_NOT {
            return Err("This action is only available for Ready or Not.".into());
        }
        let game_dir = require_stopped(&app)?;
        migrate_ron_root_paks_in(&game_dir)
    })
    .await
}

#[tauri::command]
fn open_mods_folder(app: tauri::AppHandle) -> Result<(), String> {
    let saved = load_settings(&app)?;
    let adapter = active_adapter(&saved);
    let game_dir = resolve_game_dir(&saved)?;
    let dir = adapter.mod_root(&game_dir);
    std::fs::create_dir_all(&dir).map_err(public_error)?;
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|_| "Could not open the mods folder.".to_string())
}

#[tauri::command]
fn set_theme(app: tauri::AppHandle, theme: String) -> Result<(), String> {
    let mut saved = load_settings(&app).unwrap_or_else(|_| empty_settings());
    let normalized = theme.trim().to_ascii_lowercase();
    saved.theme = if normalized.is_empty() || normalized == "default" {
        None
    } else {
        Some(normalized)
    };
    save_settings(&app, &saved)
}

#[tauri::command]
fn set_pack(app: tauri::AppHandle, names: Vec<String>) -> Result<(), String> {
    for name in &names {
        plain_name(name)?;
    }
    let mut saved = load_settings(&app).unwrap_or_else(|_| empty_settings());
    let game_id = active_game_id(&saved).to_string();
    saved.packs.insert(game_id, names.clone());
    saved.pack = names;
    save_settings(&app, &saved)
}

#[tauri::command]
async fn export_pack(app: tauri::AppHandle) -> Result<String, String> {
    run_blocking(move || {
        let mut saved = load_settings(&app)?;
        let adapter = active_adapter(&saved);
        let game_dir = resolve_game_dir(&saved)?;
        let downloads =
            effective_downloads_dir(&app, &saved).ok_or("No downloads folder set.")?;
        let dest = pack::pack_dest(&downloads, &[]);
        pack::write_pack_for_adapter(&game_dir, &adapter, &dest, &saved.pack)?;
        if let Some(hash) = file_sha256(&dest) {
            note_skipped(&mut saved.skipped, &format!("{}::{hash}", adapter.id));
            note_skipped(&mut saved.skipped, &hash);
            let _ = save_settings(&app, &saved);
        }
        Ok(dest.display().to_string())
    })
    .await
}

#[tauri::command]
async fn import_pack(app: tauri::AppHandle, path: String) -> Result<(), String> {
    run_blocking(move || {
        let saved = load_settings(&app)?;
        let adapter = active_adapter(&saved);
        let game_id = adapter.id.clone();
        let source = PathBuf::from(path);
        if !source.is_file()
            || !source
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            return Err("Choose a mod pack ZIP file.".into());
        }
        let size = std::fs::metadata(&source).map_err(public_error)?.len();
        if size > DOWNLOAD_CAP {
            return Err("That pack is too large to import.".into());
        }
        let files = read_archive(&source)?;
        if files.iter().any(|(name, _)| archive::is_zip_slip(name)) {
            return Err("That pack tried to write outside the game folder.".into());
        }
        let names: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
        let allow_banks = adapter.id == games::READY_OR_NOT;
        let detected =
            archive::classify_for_format_with_options(&names, adapter.format, allow_banks);
        let mods: HashSet<String> = detected
            .iter()
            .filter_map(|item| match item {
                archive::Detected::Mod { name, .. }
                | archive::Detected::Pak { name, .. }
                | archive::Detected::Bank { name, .. }
                | archive::Detected::Vpk { name, .. }
                | archive::Detected::Folder { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        if mods.is_empty()
            || detected
                .iter()
                .any(|item| matches!(item, archive::Detected::Loader))
        {
            return Err(format!(
                "This ZIP does not contain an installable {} mod pack.",
                adapter.title
            ));
        }
        let hash = file_sha256(&source).ok_or("Could not read that pack.")?;
        let cache = cache_dir(&app)?;
        let dir = cache.join("nexus");
        std::fs::create_dir_all(&dir).map_err(public_error)?;
        let dest = dir.join(format!("mod-manager-pack-{hash}.zip"));
        if !dest.is_file() {
            if let Err(err) = std::fs::copy(&source, &dest) {
                let _ = std::fs::remove_file(&dest);
                return Err(public_error(err));
            }
        }
        let filename = source
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Shared pack.zip");
        let row = CachedDownload {
            id: hash,
            label: format!("{filename} · {} mods", mods.len()),
            kind: "pack".into(),
            installable: true,
            path: dest.display().to_string(),
            game: game_id,
            nexus_mod_id: None,
            nexus_file_id: None,
            hint_name: None,
        };
        if let Err(err) = write_cached_row(&cache, &row) {
            let _ = std::fs::remove_file(dest);
            return Err(err);
        }
        let _ = app.emit("incoming-changed", ());
        Ok(())
    })
    .await
}

#[tauri::command]
async fn game_dirs(app: tauri::AppHandle, game_id: String) -> Vec<String> {
    run_blocking_or(Vec::new(), move || {
        let saved = load_settings(&app).unwrap_or_else(|_| empty_settings());
        let current = saved
            .games
            .iter()
            .find(|game| game.id == game_id)
            .map(|game| game.path.as_path());
        game_dir_choices(current, &discover_game_dirs(&game_id, &saved.games))
    })
    .await
}

#[tauri::command]
async fn open_update(app: tauri::AppHandle, name: String) -> Result<bool, String> {
    if !name.is_empty() {
        plain_name(&name)?;
    }
    check_updates(&app, &name, !name.is_empty()).await
}

fn open_files_page(
    app: &tauri::AppHandle,
    game_id: &str,
    mod_id: u64,
    games: &[games::GameProfile],
) -> Result<(), String> {
    app.opener()
        .open_url(
            nexus::update_page_url_for_games(game_id, mod_id, games),
            None::<&str>,
        )
        .map_err(|_| "Could not open the Nexus page.".to_string())
}

fn persist_installed_versions(app: &tauri::AppHandle) -> Result<(), String> {
    let mut saved = load_settings(app)?;
    let Ok(game_dir) = resolve_game_dir(&saved) else {
        return Ok(());
    };
    let adapter = active_adapter(&saved);
    if matches!(
        adapter.format,
        games::ModFormat::UnrealPak | games::ModFormat::Source2Vpk
    ) {
        return Ok(());
    }
    let mods_root = adapter.mod_root(&game_dir);
    let mut dirty = false;
    for record in &mut saved.mods {
        if record.nexus_mod_id.is_none()
            || record.game.as_deref().unwrap_or(games::DARKTIDE) != adapter.id
        {
            continue;
        }
        let (version, _, _) = read_mod_meta(&mods_root.join(&record.folder));
        if let Some(version) = version {
            if record.version.as_deref() != Some(version.as_str()) {
                record.version = Some(version);
                dirty = true;
            }
        }
    }
    if dirty {
        save_settings(app, &saved)?;
    }
    Ok(())
}

async fn check_updates(app: &tauri::AppHandle, name: &str, from_row: bool) -> Result<bool, String> {
    let _ = persist_installed_versions(app);
    let saved = load_settings(app)?;
    let game_id = active_game_id(&saved);
    let mod_id = saved
        .mods
        .iter()
        .filter(|record| record.game.as_deref().unwrap_or(games::DARKTIDE) == game_id)
        .find(|record| name.is_empty() || record.folder == name)
        .and_then(|record| record.nexus_mod_id);
    let dir = config_dir(app)?;
    let key = read_api_key(&dir);
    if key.is_empty() {
        if from_row {
            let id = saved
                .mods
                .iter()
                .filter(|record| record.game.as_deref().unwrap_or(games::DARKTIDE) == game_id)
                .find(|record| record.folder == name)
                .and_then(|record| record.nexus_mod_id)
                .ok_or_else(|| "That mod has no Nexus page.".to_string())?;
            open_files_page(app, game_id, id, &saved.games)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let targets: Vec<(String, u64, String)> = saved
        .mods
        .iter()
        .filter(|record| record.game.as_deref().unwrap_or(games::DARKTIDE) == game_id)
        .filter(|record| name.is_empty() || record.folder == name)
        .filter_map(|record| {
            let id = record.nexus_mod_id?;
            let version = record.version.clone().filter(|item| !item.is_empty())?;
            Some((record.folder.clone(), id, version))
        })
        .collect();
    if from_row && targets.is_empty() {
        let id = mod_id.ok_or_else(|| "That mod has no Nexus page.".to_string())?;
        open_files_page(app, game_id, id, &saved.games)?;
        return Ok(true);
    }
    if targets.is_empty() {
        return Ok(false);
    }
    let client = nexus_client()?;
    let mut opened = false;
    for (folder, id, stored) in targets {
        if !name.is_empty() && folder != name {
            continue;
        }
        let url = format!(
            "https://api.nexusmods.com{}",
            nexus::files_api_path_for_games(game_id, id, &saved.games)
        );
        let response = match nexus_send(&client, &url, &key).await {
            Ok(response) => response,
            Err(_) if name.is_empty() => continue,
            Err(err) => return Err(err),
        };
        if !response.status().is_success() {
            if name.is_empty() {
                continue;
            }
            return Err("Could not reach Nexus.".into());
        }
        let body = response
            .text()
            .await
            .map_err(|_| "Could not reach Nexus.".to_string())?;
        if nexus::remote_is_newer(&stored, &body) {
            open_files_page(app, game_id, id, &saved.games)?;
            opened = true;
        }
    }
    Ok(opened)
}

#[tauri::command]
async fn api_key_stored(app: tauri::AppHandle) -> bool {
    run_blocking_or(false, move || {
        config_dir(&app).is_ok_and(|dir| api_key_is_stored(&dir))
    })
    .await
}

#[tauri::command]
async fn download_link_notice(app: tauri::AppHandle) -> Option<String> {
    run_blocking_or(None, move || {
        if app.deep_link().is_registered(SCHEME).unwrap_or(false) {
            return None;
        }
        if !other_app_has_scheme() {
            return None;
        }
        let dir = config_dir(&app).ok()?;
        if said_path(&dir).is_file() {
            return None;
        }
        let notice = notice_path(&dir);
        if !notice.is_file() {
            note_other_owner(&app);
        }
        if notice.is_file() {
            let _ = std::fs::rename(&notice, said_path(&dir));
            return Some(DOWNLOAD_LINK_NOTICE.into());
        }
        None
    })
    .await
}

#[tauri::command]
fn confirm_download_link(app: tauri::AppHandle) -> Result<(), String> {
    register_scheme(&app)?;
    if let Ok(dir) = config_dir(&app) {
        let _ = std::fs::remove_file(notice_path(&dir));
        let _ = std::fs::remove_file(said_path(&dir));
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            focus_main(&app);
            for arg in argv {
                if is_download_link(&arg) {
                    spawn_link(app.clone(), arg);
                }
            }
        }));
    }
    builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            app.manage(DownloadWatch(Mutex::new(None)));
            watch_downloads(app.handle());
            let link_handle = app.handle().clone();
            std::thread::spawn(move || {
                prepare_download_link(&link_handle);
            });
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls {
                    spawn_link(app.handle().clone(), url.to_string());
                }
            }
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                focus_main(&handle);
                for url in event.urls() {
                    spawn_link(handle.clone(), url.to_string());
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_mods,
            set_enabled,
            reorder,
            remove_mod,
            incoming,
            confirm_install,
            skip_incoming,
            patch_status,
            enable_patch,
            disable_patch,
            launch_game,
            get_settings,
            set_game_dir,
            add_game,
            select_game,
            remove_game,
            save_custom_game,
            set_downloads_dir,
            set_api_key,
            handle_nxm,
            game_dirs,
            open_update,
            api_key_stored,
            download_link_notice,
            confirm_download_link,
            auto_find_game,
            set_pack,
            export_pack,
            import_pack,
            set_theme,
            ron_status,
            clear_ron_mod_io,
            migrate_ron_root_paks,
            open_mods_folder,
            rename_mod
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tauri_config_pins_identity() {
        let conf = include_str!("../tauri.conf.json");
        assert!(conf.contains("Mod Manager"));
        assert!(conf.contains("com.modmanager.app"));
        assert!(conf.contains("mod-manager"));
        assert!(!conf.contains("darktide-mods"));
    }

    #[test]
    fn migrates_legacy_darktide_mods_settings_once() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join("com.darktide.mods");
        let current = root.path().join("com.modmanager.app");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("settings.json"), r#"{"active_game":"darktide"}"#).unwrap();

        migrate_legacy_config(&current);
        assert_eq!(
            std::fs::read_to_string(current.join("settings.json")).unwrap(),
            r#"{"active_game":"darktide"}"#
        );

        std::fs::write(legacy.join("settings.json"), r#"{"active_game":"ready_or_not"}"#).unwrap();
        migrate_legacy_config(&current);
        assert_eq!(
            std::fs::read_to_string(current.join("settings.json")).unwrap(),
            r#"{"active_game":"darktide"}"#
        );
    }

    #[test]
    fn deep_link_scheme_is_nxm() {
        let conf = include_str!("../tauri.conf.json");
        assert!(conf.contains("nxm"));
        assert!(!conf.contains("vortex"));
    }

    #[test]
    fn capabilities_allow_the_commands_and_opener() {
        let caps = include_str!("../capabilities/default.json");
        for name in [
            "opener",
            "allow-list-mods",
            "allow-set-enabled",
            "allow-reorder",
            "allow-remove-mod",
            "allow-incoming",
            "allow-confirm-install",
            "allow-skip-incoming",
            "allow-patch-status",
            "allow-enable-patch",
            "allow-disable-patch",
            "allow-launch-game",
            "allow-get-settings",
            "allow-set-game-dir",
            "allow-add-game",
            "allow-select-game",
            "allow-set-downloads-dir",
            "allow-set-api-key",
            "allow-handle-nxm",
        ] {
            assert!(caps.contains(name), "{name}");
        }
    }

    #[test]
    fn running_game_blocks_the_patch_and_an_enabled_patch_is_not_spawned() {
        assert_eq!(patch_action(true, PatchState::Off, true), Err(CLOSE_GAME));
        assert_eq!(patch_action(false, PatchState::On, true), Ok(false));
        assert_eq!(patch_action(false, PatchState::Off, true), Ok(true));
        assert_eq!(
            patch_action(false, PatchState::RemovedByUpdate, true),
            Ok(true)
        );
        assert_eq!(patch_action(false, PatchState::Unknown, true), Ok(false));
        assert_eq!(patch_action(true, PatchState::On, false), Err(CLOSE_GAME));
        assert_eq!(patch_action(false, PatchState::On, false), Ok(true));
        assert_eq!(patch_action(false, PatchState::Off, false), Ok(false));
    }

    #[test]
    fn user_text_names_the_link_and_not_the_scheme() {
        for err in [
            nexus::NxmError::NotDarktide,
            nexus::NxmError::WrongUser,
            nexus::NxmError::Malformed,
        ] {
            let text = link_error(err);
            assert!(text.contains("Nexus download link"), "{text}");
            assert!(!text.contains("nxm"), "{text}");
            assert!(!text.contains("bundle"), "{text}");
        }
        assert_eq!(
            LOADER_MISMATCH,
            "the loader may not match this game version; download a new one from Nexus"
        );
        assert!(!LOADER_MISMATCH.contains("bundle"));
        assert!(!LOADER_MISMATCH.contains("nxm"));
        assert!(DOWNLOAD_LINK_NOTICE.contains("Nexus download link"));
        assert!(!DOWNLOAD_LINK_NOTICE.contains("nxm"));
        assert!(!DOWNLOAD_LINK_NOTICE.contains("bundle"));
        assert_eq!(patch_word(PatchState::On), "on");
        assert_eq!(patch_word(PatchState::Off), "off");
        assert_eq!(patch_word(PatchState::RemovedByUpdate), "removed");
        assert_eq!(patch_word(PatchState::Unknown), "unknown");
    }

    #[test]
    fn several_game_dirs_are_all_listed_when_none_is_saved() {
        let found = vec![
            PathBuf::from(r"D:\Steam\steamapps\common\Warhammer 40,000 DARKTIDE"),
            PathBuf::from(r"E:\Games\Warhammer 40,000 DARKTIDE"),
        ];
        let choices = game_dir_choices(None, &found);
        assert_eq!(choices.len(), 2);
        assert!(choices.iter().any(|path| path.contains(r"D:\Steam")));
        assert!(choices.iter().any(|path| path.contains(r"E:\Games")));
        let saved = game_dir_choices(Some(Path::new(r"D:\chosen")), &found);
        assert_eq!(saved, vec![r"D:\chosen".to_string()]);
    }

    #[test]
    fn launch_opens_only_the_steam_run_url() {
        assert_eq!(launch_url(), "steam://run/1361210");
        assert!(!launch_url().contains("Darktide.exe"));
        assert!(!launch_url().contains("nxm"));
    }

    #[test]
    fn update_action_opens_the_files_page() {
        let url = update_target(games::DARKTIDE, 12);
        assert_eq!(
            url,
            "https://www.nexusmods.com/warhammer40kdarktide/mods/12?tab=files"
        );
        assert!(!url.contains("download_link"));
        assert!(!url.contains("nxm"));
    }

    #[test]
    fn incoming_id_cannot_delete_outside_the_cache() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside.json");
        std::fs::write(&outside, b"stay").unwrap();
        let cache = root.path().join("cache");
        let absolute = outside
            .to_string_lossy()
            .trim_end_matches(".json")
            .to_string();
        remove_cached_row(&cache, &absolute);
        remove_cached_row(&cache, r"..\..\outside");
        assert_eq!(std::fs::read(&outside).unwrap(), b"stay");
        assert!(checked_id(&"ab".repeat(32)).is_ok());
        assert!(checked_id("mod.zip").is_ok());
        assert!(checked_id(r"C:\Windows\evil").is_err());
    }

    #[test]
    fn locate_download_does_not_read_every_file() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("downloads");
        std::fs::create_dir_all(downloads.join("not-a-file")).unwrap();
        std::fs::write(downloads.join("mod.zip"), b"zip-bytes").unwrap();
        let found = locate_download(root.path(), Some(&downloads), "mod.zip").unwrap();
        assert_eq!(found, downloads.join("mod.zip"));
        let hash = sha256_hex(b"zip-bytes");
        let hashed = locate_download(root.path(), Some(&downloads), &hash).unwrap();
        assert_eq!(hashed, downloads.join("mod.zip"));
        assert!(locate_download(root.path(), Some(&downloads), &"ab".repeat(32)).is_err());
    }

    #[test]
    fn failed_download_and_second_rate_limit_are_not_success() {
        assert!(!download_response_ok(403));
        assert!(!download_response_ok(404));
        assert!(download_response_ok(200));
        assert!(after_rate_limit_retry(429).is_err());
        assert!(after_rate_limit_retry(200).is_ok());
        let mut written = DOWNLOAD_CAP;
        assert!(accept_download_bytes(&mut written, 1, DOWNLOAD_CAP).is_err());
        written = 0;
        accept_download_bytes(&mut written, 4, DOWNLOAD_CAP).unwrap();
        assert_eq!(written, 4);
    }

    #[test]
    fn missing_account_does_not_reject_a_link_user_id() {
        let url = "nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=1&user_id=99";
        let accepted = accept_download_link(url, None, &[]).unwrap();
        assert_eq!(accepted.user_id, Some(99));
        assert_eq!(accepted.mod_id, 12);
        assert_eq!(
            accept_download_link(url, Some(100), &[]).unwrap_err(),
            nexus::NxmError::WrongUser
        );
    }

    #[test]
    fn ready_or_not_pack_round_trips_and_custom_folder_game_installs() {
        let root = tempfile::tempdir().unwrap();
        let ron_src = root.path().join("ron-src");
        let ron_paks = ron_src
            .join("ReadyOrNot")
            .join("Content")
            .join("Paks")
            .join("~mods");
        std::fs::create_dir_all(&ron_paks).unwrap();
        std::fs::write(ron_paks.join("pakchunk99-BetterSWAT.pak"), b"swat").unwrap();
        std::fs::write(ron_paks.join("pakchunk99-Audio.pak.disabled"), b"audio").unwrap();

        let ron_adapter = games::builtin_adapter(games::READY_OR_NOT).unwrap();
        let zip_path = root.path().join("ron-pack.zip");
        pack::write_pack_for_adapter(
            &ron_src,
            &ron_adapter,
            &zip_path,
            &["pakchunk99-BetterSWAT".into(), "pakchunk99-Audio".into()],
        )
        .unwrap();

        let ron_dest = root.path().join("ron-dest");
        let archive_files = read_archive(&zip_path).unwrap();
        let refs: Vec<(&str, &[u8])> = archive_files
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        install_archive_for_adapter(&ron_adapter, &ron_dest, &refs, false, None).unwrap();
        assert!(
            ron_dest
                .join("ReadyOrNot/Content/Paks/~mods/pakchunk99-BetterSWAT.pak")
                .is_file()
        );
        assert!(
            ron_dest
                .join("ReadyOrNot/Content/Paks/~mods/pakchunk99-Audio.pak")
                .is_file()
        );

        let custom_game = root.path().join("custom-game");
        std::fs::create_dir_all(&custom_game).unwrap();
        let custom_profile = games::GameProfile {
            id: "valheim".into(),
            title: "Valheim".into(),
            path: custom_game.clone(),
            format: Some(games::ModFormat::FolderMods),
            mods_dir: Some("BepInEx/plugins".into()),
            steam_app_id: Some(892970),
            steam_dir_name: Some("Valheim".into()),
            nexus_domain: Some("valheim".into()),
            executable: Some("valheim.exe".into()),
        };
        let custom_adapter =
            games::resolve_adapter("valheim", std::slice::from_ref(&custom_profile)).unwrap();
        install_archive_for_adapter(
            &custom_adapter,
            &custom_game,
            &[
                ("BetterUI/BetterUI.dll", b"dll"),
                ("BetterUI/manifest.json", br#"{"version":"2.1.0","author":"Ada"}"#),
            ],
            false,
            None,
        )
        .unwrap();
        let mut saved = empty_settings();
        saved.games.push(custom_profile);
        saved.active_game = Some("valheim".into());
        saved.game_dir = Some(custom_game.clone());
        let listed = list_mod_rows(&custom_game, &saved);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "BetterUI");
        assert!(listed[0].enabled);
        assert_eq!(listed[0].version.as_deref(), Some("2.1.0"));
        assert_eq!(listed[0].author.as_deref(), Some("Ada"));
    }

    #[test]
    fn ready_or_not_iostore_fmod_banks_mod_io_and_root_migration() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("ReadyOrNot");
        let paks = games::pak_folder(&game);
        let mods = paks.join("~mods");
        let fmod = games::ron_fmod_desktop_dir(&game);
        let mod_io = games::ron_mod_io_dir(&game);
        let win64 = games::ron_win64_dir(&game);
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::create_dir_all(&fmod).unwrap();
        std::fs::create_dir_all(&mod_io).unwrap();
        std::fs::create_dir_all(win64.join("ue4ss")).unwrap();
        std::fs::write(win64.join("dwmapi.dll"), b"ue4ss").unwrap();

        // 1. Vanilla files & conflicting mod.io + loose root mod pak
        std::fs::write(paks.join("pakchunk0-Windows.pak"), b"vanilla-base").unwrap();
        std::fs::write(paks.join("Gunfighter_P.pak"), b"loose-pak").unwrap();
        std::fs::write(paks.join("Gunfighter_P.utoc"), b"loose-utoc").unwrap();
        std::fs::write(mod_io.join("ghost.pak"), b"conflict").unwrap();
        std::fs::write(fmod.join("Weapons.bank"), b"vanilla-sound").unwrap();

        let status = inspect_ron_status(&game);
        assert_eq!(status.mod_io_files, 1);
        assert!(status.ue4ss_installed);
        assert_eq!(status.loose_paks_in_root, vec!["Gunfighter_P".to_string()]);

        // Clear mod.io and migrate loose paks without touching vanilla pakchunk0-Windows.pak
        assert_eq!(clear_ron_mod_io_in(&game).unwrap(), 1);
        assert!(!mod_io.exists());
        assert_eq!(migrate_ron_root_paks_in(&game).unwrap(), 1);
        assert!(paks.join("pakchunk0-Windows.pak").is_file());
        assert!(mods.join("Gunfighter_P.pak").is_file());
        assert!(mods.join("Gunfighter_P.utoc").is_file());

        // 2. UE5 IoStore install + toggle + remove keeps .utoc/.ucas in lockstep
        let adapter = games::builtin_adapter(games::READY_OR_NOT).unwrap();
        install_archive_for_adapter(
            &adapter,
            &game,
            &[
                ("Visceral_P.pak", b"pak"),
                ("Visceral_P.utoc", b"utoc"),
                ("Visceral_P.ucas", b"ucas"),
            ],
            false,
            None,
        )
        .unwrap();
        let mut saved = empty_settings();
        saved.active_game = Some(games::READY_OR_NOT.into());
        saved.game_dir = Some(game.clone());
        let rows = list_mod_rows(&game, &saved);
        let visceral = rows.iter().find(|r| r.name == "Visceral_P").unwrap();
        assert!(visceral.enabled);
        assert_eq!(visceral.kind.as_deref(), Some("iostore"));

        toggle_pak_mod(&mods, "Visceral_P", false).unwrap();
        assert!(mods.join("Visceral_P.pak.disabled").is_file());
        assert!(mods.join("Visceral_P.utoc.disabled").is_file());
        assert!(mods.join("Visceral_P.ucas.disabled").is_file());
        assert!(!mods.join("Visceral_P.utoc").exists());

        toggle_pak_mod(&mods, "Visceral_P", true).unwrap();
        assert!(mods.join("Visceral_P.pak").is_file());
        assert!(mods.join("Visceral_P.utoc").is_file());
        assert!(mods.join("Visceral_P.ucas").is_file());

        remove_pak_mod_files(&mods, "Visceral_P").unwrap();
        assert!(!mods.join("Visceral_P.pak").exists());
        assert!(!mods.join("Visceral_P.utoc").exists());
        assert!(!mods.join("Visceral_P.ucas").exists());

        // 3. FMOD .bank audio mod install -> disable restores vanilla -> enable -> remove restores vanilla
        install_archive_for_adapter(
            &adapter,
            &game,
            &[("AudioMod/Weapons.bank", b"modded-sound")],
            false,
            None,
        )
        .unwrap();
        assert_eq!(std::fs::read(fmod.join("Weapons.bank")).unwrap(), b"modded-sound");
        let rows = list_mod_rows(&game, &saved);
        let bank_row = rows.iter().find(|r| r.name == "Weapons.bank").unwrap();
        assert!(bank_row.enabled);
        assert_eq!(bank_row.kind.as_deref(), Some("fmod_bank"));

        toggle_ron_bank_mod(&game, "Weapons.bank", false).unwrap();
        assert_eq!(std::fs::read(fmod.join("Weapons.bank")).unwrap(), b"vanilla-sound");

        toggle_ron_bank_mod(&game, "Weapons.bank", true).unwrap();
        assert_eq!(std::fs::read(fmod.join("Weapons.bank")).unwrap(), b"modded-sound");

        remove_ron_bank_mod(&game, "Weapons.bank").unwrap();
        assert_eq!(std::fs::read(fmod.join("Weapons.bank")).unwrap(), b"vanilla-sound");
        assert!(!fmod.join(".modmanager-backup").join("Weapons.bank").exists());
    }

    #[test]
    fn installed_hash_stays_hidden_until_the_file_changes() {
        let mut skipped = Vec::new();
        note_skipped(&mut skipped, "abc");
        assert!(!settings::should_offer(1, "abc", &skipped));
        assert!(settings::should_offer(1, "abd", &skipped));
        note_skipped(&mut skipped, "abc");
        note_skipped(&mut skipped, "");
        assert_eq!(skipped, vec!["abc".to_string()]);
    }

    #[test]
    fn confirm_reads_a_zip_and_rejects_an_unreadable_7z() {
        let root = tempfile::tempdir().unwrap();
        let zip_path = root.path().join("Fresh.zip");
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("Fresh/Fresh.mod", zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut writer, b"return {}").unwrap();
        writer.finish().unwrap();
        let files = read_archive(&zip_path).unwrap();
        assert!(
            files
                .iter()
                .any(|(name, bytes)| { name == "Fresh/Fresh.mod" && bytes == b"return {}" })
        );

        let seven = root.path().join("pack.7z");
        std::fs::write(&seven, b"not-a-zip").unwrap();
        assert!(read_archive(&seven).is_err());
    }

    #[test]
    fn cached_download_is_offered_until_it_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path();
        let zip = cache.join("nexus").join("12-34.zip");
        std::fs::create_dir_all(zip.parent().unwrap()).unwrap();
        std::fs::write(&zip, b"zip").unwrap();
        let id = "ab".repeat(32);
        write_cached_row(
            cache,
            &CachedDownload {
                id: id.clone(),
                label: "NumericUI".into(),
                kind: "mod".into(),
                installable: true,
                path: zip.display().to_string(),
                game: games::DARKTIDE.into(),
                nexus_mod_id: Some(12),
                nexus_file_id: Some(34),
                hint_name: None,
            },
        )
        .unwrap();
        let rows = cached_incoming(cache, &[], games::DARKTIDE);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "NumericUI");
        assert!(rows[0].installable);
        assert!(cached_incoming(cache, &[id], games::DARKTIDE).is_empty());
    }

    #[test]
    fn confirm_refuses_while_the_game_flag_is_set() {
        let game = tempfile::tempdir().unwrap();
        let err = install_archive(
            game.path(),
            &[("NumericUI/NumericUI.mod", b"return {}")],
            true,
        )
        .unwrap_err();
        assert_eq!(err, CLOSE_GAME);
        assert!(!game.path().join("mods").exists());
    }

    #[test]
    fn confirm_installs_a_mod_and_keeps_an_existing_loader_order() {
        let game = tempfile::tempdir().unwrap();
        install_archive(
            game.path(),
            &[
                ("NumericUI/NumericUI.mod", &b"return {}"[..]),
                ("NumericUI/scripts/ui.lua", b"ui"),
            ],
            false,
        )
        .unwrap();
        assert!(
            game.path()
                .join("mods")
                .join("NumericUI")
                .join("NumericUI.mod")
                .is_file()
        );
        assert_eq!(
            std::fs::read_to_string(game.path().join("mods").join("mod_load_order.txt")).unwrap(),
            "NumericUI\n"
        );

        let order = game.path().join("mods").join("mod_load_order.txt");
        std::fs::write(&order, "NumericUI\n").unwrap();
        install_archive(
            game.path(),
            &[
                ("toggle_darktide_mods.bat", b"@echo off"),
                ("mods/mod_load_order.txt", b"dmf\n"),
            ],
            false,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&order).unwrap(), "NumericUI\n");
        assert!(game.path().join("toggle_darktide_mods.bat").is_file());
    }

    #[test]
    fn settings_round_trip_still_omits_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut saved = empty_settings();
        saved.nexus_user_id = Some(99);
        saved.game_dir = Some(PathBuf::from(r"D:\Games"));
        save_settings_to(dir.path(), &saved).unwrap();
        let text = std::fs::read_to_string(settings_file(dir.path())).unwrap();
        assert!(!text.contains("api_key"));
        assert!(!text.contains("apikey"));
        let loaded = load_settings_from(dir.path()).unwrap();
        assert_eq!(loaded.nexus_user_id, Some(99));
        assert_eq!(loaded.game_dir, Some(PathBuf::from(r"D:\Games")));
    }

    #[cfg(windows)]
    #[test]
    fn windows_enable_uses_patch_not_toggle() {
        let game = PathBuf::from(r"D:\Games\Warhammer 40,000 DARKTIDE");
        let spawn = enable_spawn(&game, Path::new("unused")).unwrap();
        assert_eq!(
            spawn.args,
            vec!["--patch".to_string(), r".\bundle".to_string()]
        );
        assert!(!spawn.args.iter().any(|arg| arg == "--toggle"));
        assert_eq!(spawn.cwd, game);
        let off = disable_spawn(&game, Path::new("unused")).unwrap();
        assert_eq!(
            off.args,
            vec!["--unpatch".to_string(), r".\bundle".to_string()]
        );
        assert!(!off.args.iter().any(|arg| arg == "--toggle"));
    }

    #[test]
    fn dotdot_outside_a_mod_root_writes_nothing() {
        let game = tempfile::tempdir().unwrap();
        let err = install_archive(
            game.path(),
            &[
                ("NumericUI/NumericUI.mod", b"return {}"),
                ("../evil.txt", b"no"),
            ],
            false,
        )
        .unwrap_err();
        assert!(err.contains("outside"), "{err}");
        assert!(!game.path().join("mods").exists());
        assert!(std::fs::read_dir(game.path()).unwrap().next().is_none());
    }

    #[test]
    fn ui_load_order_write_keeps_the_file_when_the_temp_path_is_blocked() {
        let game = tempfile::tempdir().unwrap();
        let order = game.path().join("mods").join("mod_load_order.txt");
        std::fs::create_dir_all(order.parent().unwrap()).unwrap();
        std::fs::write(&order, "scoreboard\n").unwrap();
        std::fs::create_dir(order.with_extension("txt.installing")).unwrap();
        let parsed = load_order::parse("scoreboard\nNumericUI\n");
        let err = write_order(game.path(), &parsed).unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(std::fs::read_to_string(&order).unwrap(), "scoreboard\n");
    }

    #[test]
    fn install_one_row_does_not_install_the_other_mod() {
        let game = tempfile::tempdir().unwrap();
        install_archive_only(
            game.path(),
            &[("One/One.mod", b"one"), ("Two/Two.mod", b"two")],
            false,
            Some("One"),
        )
        .unwrap();
        assert!(
            game.path()
                .join("mods")
                .join("One")
                .join("One.mod")
                .is_file()
        );
        assert!(!game.path().join("mods").join("Two").exists());

        install_archive_only(
            game.path(),
            &[("One/One.mod", b"one"), ("Two/Two.mod", b"two")],
            false,
            None,
        )
        .unwrap();
        assert!(
            game.path()
                .join("mods")
                .join("Two")
                .join("Two.mod")
                .is_file()
        );
    }

    #[test]
    fn patch_failure_appends_tool_output() {
        let output = if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", "echo patch failed& echo mismatch 1>&2& exit 1"])
                .output()
                .unwrap()
        } else {
            std::process::Command::new("sh")
                .args(["-c", "echo patch failed; echo mismatch >&2; exit 1"])
                .output()
                .unwrap()
        };
        assert!(!output.status.success());
        let text = patch_failure_message(&output);
        assert!(text.starts_with(LOADER_MISMATCH), "{text}");
        assert!(text.contains("mismatch"), "{text}");
        assert!(text.contains("patch failed"), "{text}");
    }

    #[test]
    fn saved_download_keeps_a_7z_extension() {
        assert_eq!(
            extension_from_url("https://files.example/mod.7z?md5=abc"),
            Some("7z")
        );
        assert_eq!(
            extension_from_disposition("attachment; filename=\"Framework.7z\""),
            Some("7z")
        );
        assert_eq!(extension_from_magic(b"7z\xBC\xAF\x27\x1Crest"), Some("7z"));
        assert_eq!(extension_from_magic(b"PK\x03\x04rest"), Some("zip"));
        let root = tempfile::tempdir().unwrap();
        let misnamed = root.path().join("12-34.zip");
        std::fs::write(&misnamed, b"7z\xBC\xAF\x27\x1Cnot-a-zip").unwrap();
        let aligned = align_archive_extension(&misnamed).unwrap();
        assert_eq!(aligned.extension().and_then(|ext| ext.to_str()), Some("7z"));
    }

    #[test]
    fn api_key_file_is_user_only_and_not_settings() {
        let dir = tempfile::tempdir().unwrap();
        write_key_file(dir.path(), "test-key-value").unwrap();
        assert_eq!(read_key_file(dir.path()), "test-key-value");
        let mut saved = empty_settings();
        saved.nexus_user_id = Some(1);
        save_settings_to(dir.path(), &saved).unwrap();
        let text = std::fs::read_to_string(settings_file(dir.path())).unwrap();
        assert!(!text.contains("test-key-value"));
        assert!(!text.contains("api_key"));
        assert!(key_path(dir.path()).is_file());
        assert!(key_file_is_user_only(&key_path(dir.path())));
    }

    #[test]
    fn downloads_dir_defaults_to_the_fallback_folder() {
        let root = tempfile::tempdir().unwrap();
        let fallback = root.path().join("Downloads");
        std::fs::create_dir(&fallback).unwrap();
        let chosen = choose_downloads_dir(None, Some(&fallback)).unwrap();
        assert_eq!(chosen, fallback);
        assert!(choose_downloads_dir(None, Some(root.path().join("missing").as_path())).is_none());
        let saved = root.path().join("custom");
        assert_eq!(
            choose_downloads_dir(Some(&saved), Some(&fallback)).unwrap(),
            saved
        );
    }

    #[test]
    fn deadlock_vpk_install_list_and_pack_round_trip() {
        let game = tempfile::tempdir().unwrap();
        let citadel = game.path().join("game").join("citadel");
        std::fs::create_dir_all(&citadel).unwrap();

        let mut saved = empty_settings();
        upsert_game(&mut saved, games::DEADLOCK, game.path().to_path_buf()).unwrap();
        assert_eq!(saved.active_game.as_deref(), Some(games::DEADLOCK));

        let adapter = active_adapter(&saved);
        assert_eq!(adapter.format, games::ModFormat::Source2Vpk);

        install_archive_for_adapter(
            &adapter,
            game.path(),
            &[
                ("HazeSkin/pak01_dir.vpk", b"haze-dir"),
                ("HazeSkin/pak01_000.vpk", b"haze-chunk0"),
                ("CustomCrosshair.vpk", b"crosshair-dir"),
            ],
            false,
            None,
        )
        .unwrap();

        let rows = list_mod_rows(game.path(), &saved);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "HazeSkin");
        assert_eq!(rows[0].kind.as_deref(), Some("vpk:pak01"));
        assert_eq!(rows[1].name, "CustomCrosshair");
        assert_eq!(rows[1].kind.as_deref(), Some("vpk:pak02"));

        deadlock::reorder_vpk_mods(
            game.path(),
            &["CustomCrosshair".to_string(), "HazeSkin".to_string()],
        )
        .unwrap();
        let reordered = list_mod_rows(game.path(), &saved);
        assert_eq!(reordered[0].name, "CustomCrosshair");
        assert_eq!(reordered[0].kind.as_deref(), Some("vpk:pak01"));
        assert_eq!(reordered[1].name, "HazeSkin");
        assert_eq!(reordered[1].kind.as_deref(), Some("vpk:pak02"));

        let pack_dir = tempfile::tempdir().unwrap();
        let pack_zip = pack_dir.path().join("deadlock-pack.zip");
        pack::write_pack_for_adapter(
            game.path(),
            &adapter,
            &pack_zip,
            &["HazeSkin".to_string()],
        )
        .unwrap();

        let target_game = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(target_game.path().join("game").join("citadel")).unwrap();
        let owned = read_archive(&pack_zip).unwrap();
        let refs: Vec<(&str, &[u8])> = owned
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        install_archive_for_adapter(&adapter, target_game.path(), &refs, false, None).unwrap();

        let target_rows = list_mod_rows(target_game.path(), &saved);
        assert_eq!(target_rows.len(), 1);
        assert_eq!(target_rows[0].name, "HazeSkin");

        // Archive hint names a root-level generic `pak01_dir.vpk` after the archive/Nexus title.
        install_archive_for_adapter_with_hint(
            &adapter,
            target_game.path(),
            &[("citadel/addons/pak01_dir.vpk", b"skin-dir")],
            false,
            None,
            Some("Cyberpunk_Haze-42-1-0-1725123456.zip"),
        )
        .unwrap();
        let after_hint = list_mod_rows(target_game.path(), &saved);
        assert!(after_hint.iter().any(|r| r.name == "Cyberpunk_Haze"));
        assert_eq!(
            std::fs::read(
                target_game
                    .path()
                    .join("game")
                    .join("citadel")
                    .join("addons")
                    .join("pak01_dir.vpk")
            )
            .unwrap(),
            b"haze-dir"
        );
        assert_eq!(
            std::fs::read(
                target_game
                    .path()
                    .join("game")
                    .join("citadel")
                    .join("addons")
                    .join("pak01_000.vpk")
            )
            .unwrap(),
            b"haze-chunk0"
        );
    }
}

#[cfg(all(test, windows))]
fn key_file_is_user_only(path: &Path) -> bool {
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$acl = Get-Acl -LiteralPath $env:KEYFILE; $names = @($acl.Access | ForEach-Object { $_.IdentityReference.Value }); if ($names.Count -ne 1) { exit 2 }; $user = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name; if ($names[0] -ne $user) { exit 3 }; exit 0",
        ])
        .env("KEYFILE", path)
        .status();
    output.is_ok_and(|status| status.success())
}

#[cfg(all(test, not(windows)))]
fn key_file_is_user_only(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o077 == 0)
        .unwrap_or(false)
}
