use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use crate::IncomingRow;
use crate::archive;
use crate::games::ModFormat;
use crate::settings;

const MAX_SCAN_FILE_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone)]
struct CachedScanEntry {
    len: u64,
    modified_nanos: u128,
    names: Vec<String>,
    hash: String,
}

static DOWNLOAD_SCAN_CACHE: Mutex<Option<HashMap<PathBuf, CachedScanEntry>>> = Mutex::new(None);

#[cfg(test)]
pub fn collect_incoming(
    entries_by_file: &[(String, Vec<String>, u64, String)],
    skipped: &[String],
) -> Vec<IncomingRow> {
    collect_incoming_for_game(entries_by_file, skipped, ModFormat::DarktideLua, false)
}

pub fn collect_incoming_for_game(
    entries_by_file: &[(String, Vec<String>, u64, String)],
    skipped: &[String],
    format: ModFormat,
    allow_fmod_banks: bool,
) -> Vec<IncomingRow> {
    offer_files(
        entries_by_file,
        skipped,
        seven_zip_on_path(),
        format,
        allow_fmod_banks,
    )
}

fn offer_files(
    entries_by_file: &[(String, Vec<String>, u64, String)],
    skipped: &[String],
    seven_zip: bool,
    format: ModFormat,
    allow_fmod_banks: bool,
) -> Vec<IncomingRow> {
    let mut rows = Vec::new();
    for (filename, entries, age_days, hash) in entries_by_file {
        if !settings::should_offer(*age_days, hash, skipped) {
            continue;
        }
        if is_pak(filename) && format != ModFormat::UnrealPak {
            continue;
        }
        if is_vpk(filename) && format != ModFormat::Source2Vpk {
            continue;
        }
        if is_seven_zip(filename) && !seven_zip {
            rows.push(IncomingRow {
                id: hash.to_string(),
                label: "need a zip".into(),
                kind: "unknown".into(),
                installable: false,
            });
            continue;
        }
        let mut found = rows_for(
            filename,
            hash,
            &archive::classify_for_format_with_hint(
                entries,
                format,
                allow_fmod_banks,
                Some(filename),
            ),
        );
        found.retain(|row| !skipped.iter().any(|item| item == &row.id));
        rows.extend(found);
    }
    rows
}

pub(crate) fn mod_row_id(hash: &str, name: &str) -> String {
    format!("{hash}--{name}")
}

pub(crate) fn split_row_id(id: &str) -> Option<(&str, &str)> {
    if id.len() < 67 {
        return None;
    }
    let (hash, rest) = id.split_at(64);
    let name = rest.strip_prefix("--")?;
    if name.is_empty() || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some((hash, name))
}

pub fn seven_zip_on_path() -> bool {
    command_on_path("7z")
}

fn command_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        dir.join(name).is_file()
            || dir.join(format!("{name}.exe")).is_file()
            || dir.join(format!("{name}.cmd")).is_file()
    })
}

pub fn download_entries(dir: &Path) -> Vec<(String, Vec<String>, u64, String)> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = read.flatten().collect();
    files.sort_by_key(|entry| entry.file_name());
    let mut found = Vec::new();
    let mut seen_paths = Vec::new();
    for entry in files {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let filename = entry.file_name().to_string_lossy().into_owned();
        if !is_zip(&filename) && !is_seven_zip(&filename) && !is_pak(&filename) && !is_vpk(&filename) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_SCAN_FILE_BYTES {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .map(|e| e.as_secs() / 86_400)
            .unwrap_or(0);
        if age > settings::SCAN_DAYS {
            continue;
        }
        let modified_nanos = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let len = meta.len();
        seen_paths.push(path.clone());

        let cached = DOWNLOAD_SCAN_CACHE
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .and_then(|map| map.get(&path))
                    .filter(|item| item.len == len && item.modified_nanos == modified_nanos)
                    .cloned()
            });

        let (names, hash) = if let Some(hit) = cached {
            (hit.names, hit.hash)
        } else {
            let names = archive_names(&path, &filename);
            let hash = file_hash(&path);
            if let Ok(mut guard) = DOWNLOAD_SCAN_CACHE.lock() {
                let map = guard.get_or_insert_with(HashMap::new);
                map.insert(
                    path,
                    CachedScanEntry {
                        len,
                        modified_nanos,
                        names: names.clone(),
                        hash: hash.clone(),
                    },
                );
            }
            (names, hash)
        };

        found.push((filename, names, age, hash));
    }
    if let Ok(mut guard) = DOWNLOAD_SCAN_CACHE.lock() {
        if let Some(map) = guard.as_mut() {
            map.retain(|path, _| !path.starts_with(dir) || seen_paths.contains(path));
        }
    }
    found
}

fn is_zip(filename: &str) -> bool {
    extension_is(filename, "zip")
}

fn is_seven_zip(filename: &str) -> bool {
    extension_is(filename, "7z")
}

fn is_pak(filename: &str) -> bool {
    extension_is(filename, "pak")
}

fn is_vpk(filename: &str) -> bool {
    extension_is(filename, "vpk")
}

fn archive_names(path: &Path, filename: &str) -> Vec<String> {
    if is_pak(filename) || is_vpk(filename) {
        vec![filename.to_string()]
    } else if is_seven_zip(filename) {
        if seven_zip_on_path() {
            seven_zip_names(path)
        } else {
            Vec::new()
        }
    } else {
        zip_names(path)
    }
}

fn zip_names(path: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        if !entry.is_dir() {
            names.push(entry.name().to_string());
        }
    }
    names
}

pub fn read_seven_zip(path: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let names = seven_zip_names(path);
    if names.is_empty() {
        return Err("Could not read that download.".into());
    }
    if names.iter().any(|name| archive::is_zip_slip(name)) {
        return Err("That archive tried to write outside the game folder.".into());
    }
    let mut files = Vec::new();
    for name in names {
        files.push((name.clone(), seven_zip_bytes(path, &name)?));
    }
    Ok(files)
}

fn seven_zip_bytes(path: &Path, name: &str) -> Result<Vec<u8>, String> {
    let output = std::process::Command::new("7z")
        .args(["e", "-so", "-bso0", "-bsp0", "-y", "--"])
        .arg(path)
        .arg(name)
        .output()
        .map_err(|_| "Could not read that download.".to_string())?;
    if !output.status.success() {
        return Err("Could not read that download.".into());
    }
    Ok(output.stdout)
}

fn seven_zip_names(path: &Path) -> Vec<String> {
    let Ok(output) = std::process::Command::new("7z")
        .args(["l", "-ba", "-slt", "--"])
        .arg(path)
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let archive_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    seven_zip_entry_names(&String::from_utf8_lossy(&output.stdout), archive_name)
}

fn seven_zip_entry_names(text: &str, archive_name: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = None;
    let mut directory = false;
    let flush = |names: &mut Vec<String>, current: &mut Option<String>, directory: bool| {
        if let Some(name) = current.take() {
            if !directory && !name.is_empty() && name != archive_name {
                names.push(name);
            }
        }
    };
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Path = ") {
            flush(&mut names, &mut current, directory);
            current = Some(value.to_string());
            directory = false;
        } else if line == "Folder = +"
            || line
                .strip_prefix("Attributes = ")
                .is_some_and(|flags| flags.contains('D'))
        {
            directory = true;
        } else if line == "Folder = -" {
            directory = false;
        }
    }
    flush(&mut names, &mut current, directory);
    names
}

fn file_hash(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut buf = [0u8; 64 * 1024];
    loop {
        match std::io::Read::read(&mut file, &mut buf) {
            Ok(0) => break,
            Ok(read) => hasher.update(&buf[..read]),
            Err(_) => return String::new(),
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn watch_dir(
    dir: &Path,
    on_change: impl Fn() + Send + 'static,
) -> Option<notify::RecommendedWatcher> {
    use notify::Watcher;
    if !dir.is_dir() {
        return None;
    }
    let mut watcher = notify::recommended_watcher(
        move |result: std::result::Result<notify::Event, notify::Error>| {
            if archive_event(&result) {
                on_change();
            }
        },
    )
    .ok()?;
    watcher
        .watch(dir, notify::RecursiveMode::NonRecursive)
        .ok()?;
    Some(watcher)
}

fn archive_event(result: &std::result::Result<notify::Event, notify::Error>) -> bool {
    let Ok(event) = result else {
        return false;
    };
    if event.paths.is_empty() {
        return true;
    }
    event.paths.iter().any(|path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("zip")
                    || ext.eq_ignore_ascii_case("7z")
                    || ext.eq_ignore_ascii_case("pak")
                    || ext.eq_ignore_ascii_case("vpk")
            })
    })
}

fn extension_is(filename: &str, ext: &str) -> bool {
    Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(ext))
}

fn rows_for(filename: &str, hash: &str, detected: &[archive::Detected]) -> Vec<IncomingRow> {
    detected
        .iter()
        .map(|item| match item {
            archive::Detected::Mod { name, .. }
            | archive::Detected::Pak { name, .. }
            | archive::Detected::Bank { name, .. }
            | archive::Detected::Vpk { name, .. }
            | archive::Detected::Folder { name, .. } => IncomingRow {
                id: mod_row_id(hash, name),
                label: name.clone(),
                kind: "mod".into(),
                installable: true,
            },
            archive::Detected::Loader => IncomingRow {
                id: hash.to_string(),
                label: "loader".into(),
                kind: "loader".into(),
                installable: true,
            },
            archive::Detected::Unknown => IncomingRow {
                id: hash.to_string(),
                label: filename.to_string(),
                kind: "unknown".into(),
                installable: false,
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_zip_is_offered_once() {
        let items = collect_incoming(
            &[
                (
                    "PreviewCosmetics-1.zip".into(),
                    vec!["Readme/PreviewCosmetics/PreviewCosmetics.mod".into()],
                    1,
                    "h1".into(),
                ),
                (
                    "old.zip".into(),
                    vec!["Other/Other.mod".into()],
                    15,
                    "h2".into(),
                ),
                (
                    "notes.zip".into(),
                    vec!["readme.txt".into()],
                    1,
                    "h3".into(),
                ),
                (
                    "loader.zip".into(),
                    vec!["toggle_darktide_mods.bat".into(), "mods/dmf/dmf.mod".into()],
                    1,
                    "h4".into(),
                ),
            ],
            &[],
        );
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label, "PreviewCosmetics");
        assert!(items[0].installable);
        assert_eq!(items[1].kind, "unknown");
        assert!(!items[1].installable);
        assert_eq!(items[2].kind, "loader");
        assert_eq!(items.iter().filter(|i| i.kind == "loader").count(), 1);
    }

    #[test]
    fn two_mods_in_one_zip_have_distinct_row_ids() {
        let hash = "ab".repeat(32);
        let items = collect_incoming(
            &[(
                "pack.zip".into(),
                vec!["One/One.mod".into(), "Two/Two.mod".into()],
                1,
                hash.clone(),
            )],
            &[],
        );
        assert_eq!(items.len(), 2);
        assert_ne!(items[0].id, items[1].id);
        assert_eq!(items[0].id, mod_row_id(&hash, "One"));
        assert_eq!(items[1].id, mod_row_id(&hash, "Two"));
        assert_eq!(split_row_id(&items[0].id), Some((hash.as_str(), "One")));

        let left = collect_incoming(
            &[(
                "pack.zip".into(),
                vec!["One/One.mod".into(), "Two/Two.mod".into()],
                1,
                hash,
            )],
            &[items[0].id.clone()],
        );
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].label, "Two");
    }

    #[test]
    fn fourteen_days_is_offered_and_a_skipped_hash_is_not() {
        let items = collect_incoming(
            &[
                (
                    "Fresh.zip".into(),
                    vec!["Fresh/Fresh.mod".into()],
                    14,
                    "h14".into(),
                ),
                (
                    "Skipped.zip".into(),
                    vec!["Skip/Skip.mod".into()],
                    1,
                    "gone".into(),
                ),
            ],
            &["gone".into()],
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Fresh");
        assert!(items[0].installable);
    }

    #[test]
    fn seven_zip_needs_a_zip_when_the_tool_is_missing() {
        let items = offer_files(
            &[("pack.7z".into(), vec!["Mod/Mod.mod".into()], 1, "h7".into())],
            &[],
            false,
            ModFormat::DarktideLua,
            false,
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "need a zip");
        assert_eq!(items[0].kind, "unknown");
        assert!(!items[0].installable);
    }

    #[test]
    fn seven_zip_with_the_tool_is_one_installable_mod() {
        let items = offer_files(
            &[("pack.7z".into(), vec!["Mod/Mod.mod".into()], 1, "h7".into())],
            &[],
            true,
            ModFormat::DarktideLua,
            false,
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Mod");
        assert_eq!(items[0].kind, "mod");
        assert!(items[0].installable);

        let blocked = offer_files(
            &[("pack.7z".into(), vec!["Mod/Mod.mod".into()], 1, "h7".into())],
            &[],
            false,
            ModFormat::DarktideLua,
            false,
        );
        assert_eq!(blocked[0].label, "need a zip");
        assert!(!blocked[0].installable);
    }

    #[test]
    fn loose_pak_is_offered_for_unreal_games_only() {
        let entries = vec![(
            "Gunfighter_P.pak".into(),
            vec!["Gunfighter_P.pak".into()],
            1,
            "hpak".into(),
        )];
        let ron = offer_files(&entries, &[], false, ModFormat::UnrealPak, true);
        assert_eq!(ron.len(), 1);
        assert_eq!(ron[0].label, "Gunfighter_P");
        assert!(ron[0].installable);

        let dt = offer_files(&entries, &[], false, ModFormat::DarktideLua, false);
        assert!(dt.is_empty());
    }

    #[test]
    fn scan_offers_a_recent_zip_and_not_a_fifteen_day_file() {
        let root = tempfile::tempdir().unwrap();
        write_zip(&root.path().join("Fresh.zip"), "Fresh/Fresh.mod");
        let old_path = root.path().join("old.zip");
        write_zip(&old_path, "Old/Old.mod");
        let old =
            std::time::SystemTime::now() - std::time::Duration::from_secs(15 * 24 * 60 * 60 + 3600);
        std::fs::File::options()
            .write(true)
            .open(&old_path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let edge = root.path().join("Edge.zip");
        write_zip(&edge, "Edge/Edge.mod");
        let boundary =
            std::time::SystemTime::now() - std::time::Duration::from_secs(14 * 24 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(&edge)
            .unwrap()
            .set_modified(boundary)
            .unwrap();
        std::fs::write(root.path().join("notes.txt"), b"no").unwrap();
        std::fs::write(root.path().join("pack.7z"), b"not-a-zip").unwrap();

        let entries = download_entries(root.path());
        assert!(entries.iter().all(|(name, _, _, _)| name != "old.zip"));
        let items = offer_files(&entries, &[], false, ModFormat::DarktideLua, false);
        assert_eq!(items.len(), 3);
        assert!(
            items
                .iter()
                .any(|row| row.label == "Fresh" && row.installable)
        );
        assert!(
            items
                .iter()
                .any(|row| row.label == "Edge" && row.installable)
        );
        assert!(
            items
                .iter()
                .any(|row| row.label == "need a zip" && row.kind == "unknown" && !row.installable)
        );
        assert!(items.iter().all(|row| row.label != "Old"));
    }

    #[test]
    fn seven_zip_listing_keeps_files_and_drops_directories() {
        let current = "\
Path = pack.7z
Type = 7z
Path = OnlyDir
Attributes = D
Path = Fresh\\Fresh.mod
Attributes = A
";
        assert_eq!(
            seven_zip_entry_names(current, "pack.7z"),
            vec!["Fresh\\Fresh.mod".to_string()]
        );
        let older = "\
Path = tools/toggle_darktide_mods.bat
Folder = -
Path = mods
Folder = +
";
        assert_eq!(
            seven_zip_entry_names(older, "loader.7z"),
            vec!["tools/toggle_darktide_mods.bat".to_string()]
        );
    }

    #[test]
    fn watch_is_held_by_the_caller() {
        let root = tempfile::tempdir().unwrap();
        let watcher = watch_dir(root.path(), || {});
        assert!(watcher.is_some());
    }

    fn write_zip(path: &std::path::Path, name: &str) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"return {}").unwrap();
        writer.finish().unwrap();
    }
}
