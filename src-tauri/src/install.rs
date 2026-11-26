use std::path::{Path, PathBuf};

use crate::archive;
use crate::load_order;

#[derive(Debug, PartialEq, Eq)]
pub enum InstallError {
    GameRunning,
    ZipSlip,
    Unknown,
}

impl From<std::io::Error> for InstallError {
    fn from(_: std::io::Error) -> Self {
        InstallError::Unknown
    }
}

pub fn install_mod(
    game_dir: &Path,
    name: &str,
    files: &[(&str, &[u8])],
    game_running: bool,
) -> Result<(), InstallError> {
    if game_running {
        return Err(InstallError::GameRunning);
    }
    let dest = mod_dir(game_dir, name)?;
    refuse_slip(files)?;
    let order_text = next_load_order(game_dir, name)?;
    let staging = Staging::create(game_dir)?;
    write_tree(&staging.path, files)?;
    commit_mod(&staging.path, &dest, game_dir, &order_text)
}

pub fn install_folder_mod(
    game_dir: &Path,
    mods_root: &Path,
    name: &str,
    files: &[(&str, &[u8])],
    game_running: bool,
) -> Result<(), InstallError> {
    if game_running {
        return Err(InstallError::GameRunning);
    }
    if !is_plain_mod_name(name) {
        return Err(InstallError::ZipSlip);
    }
    refuse_slip(files)?;
    std::fs::create_dir_all(mods_root)?;
    let enabled = mods_root.join(name);
    let disabled = mods_root.join(format!("{name}.disabled"));
    let dest = if disabled.is_dir() && !enabled.exists() {
        disabled
    } else {
        enabled
    };
    if !lexically_under(mods_root, &dest) {
        return Err(InstallError::ZipSlip);
    }
    let staging = Staging::create(game_dir)?;
    write_tree(&staging.path, files)?;
    if let Some(backup) = replace_dir(&staging.path, &dest)? {
        let _ = std::fs::remove_dir_all(backup);
    }
    Ok(())
}

pub fn install_loader(
    game_dir: &Path,
    files: &[(&str, &[u8])],
    game_running: bool,
) -> Result<(), InstallError> {
    if game_running {
        return Err(InstallError::GameRunning);
    }
    refuse_slip(files)?;
    // Skip an existing mods/mod_load_order.txt, including aliases that write that file.
    let keep_existing_order = load_order_path(game_dir).is_file();
    let staging = Staging::create(game_dir)?;
    let staged: Vec<(&str, &[u8])> = files
        .iter()
        .copied()
        .filter(|(path, _)| !(keep_existing_order && is_load_order_entry(game_dir, path)))
        .collect();
    write_tree(&staging.path, &staged)?;
    place_tree(&staging.path, game_dir)
}

pub fn strip_mod_root(root: &str, archive_path: &str) -> Option<String> {
    let root = normalize(root);
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return None;
    }
    let path = normalize(archive_path);
    let rest = path.strip_prefix(root)?;
    let rest = rest.strip_prefix('/')?;
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

pub fn missing_required(required: &[String], installed: &[String]) -> Vec<String> {
    required
        .iter()
        .filter(|name| !installed.iter().any(|have| have == *name))
        .cloned()
        .collect()
}

fn mod_dir(game_dir: &Path, name: &str) -> Result<PathBuf, InstallError> {
    if !is_plain_mod_name(name) {
        return Err(InstallError::ZipSlip);
    }
    let dest = game_dir.join("mods").join(name);
    if !lexically_under(&game_dir.join("mods"), &dest) {
        return Err(InstallError::ZipSlip);
    }
    Ok(dest)
}

fn is_plain_mod_name(name: &str) -> bool {
    if archive::is_zip_slip(name) || name.contains('/') || name.contains('\\') {
        return false;
    }
    if name != name.trim_matches(|c| c == '.' || c == ' ') {
        return false;
    }
    if name == "." || name == ".." {
        return false;
    }
    !is_win32_device_name(name)
}

fn is_win32_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn planned_file_is_safe(relative: &str) -> bool {
    relative_parts(relative).is_ok()
}

fn refuse_slip(files: &[(&str, &[u8])]) -> Result<(), InstallError> {
    for (path, _) in files {
        relative_parts(path)?;
    }
    Ok(())
}

fn next_load_order(game_dir: &Path, name: &str) -> Result<String, InstallError> {
    let path = load_order_path(game_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    let mut order = load_order::parse(&text);
    load_order::add(&mut order, name);
    Ok(load_order::to_text(&order))
}

fn commit_mod(
    staging: &Path,
    dest: &Path,
    game_dir: &Path,
    order_text: &str,
) -> Result<(), InstallError> {
    let backup = replace_dir(staging, dest)?;
    if let Err(err) = write_load_order(game_dir, order_text) {
        let _ = std::fs::remove_dir_all(dest);
        if let Some(backup) = backup {
            let _ = std::fs::rename(backup, dest);
        }
        return Err(err);
    }
    if let Some(backup) = backup {
        let _ = std::fs::remove_dir_all(backup);
    }
    Ok(())
}

pub(crate) fn write_load_order(game_dir: &Path, text: &str) -> Result<(), InstallError> {
    let path = load_order_path(game_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("txt.installing");
    std::fs::write(&tmp, text)?;
    if let Err(err) = replace_file(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn load_order_path(game_dir: &Path) -> PathBuf {
    game_dir.join("mods").join("mod_load_order.txt")
}

fn is_load_order_entry(game_dir: &Path, archive_path: &str) -> bool {
    let Ok(written) = staged_file(game_dir, archive_path) else {
        return false;
    };
    same_path(&written, &load_order_path(game_dir))
}

fn same_path(left: &Path, right: &Path) -> bool {
    if !cfg!(windows) {
        return left == right;
    }
    let fold = |path: &Path| {
        path.components()
            .map(|component| component.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect::<Vec<_>>()
    };
    fold(left) == fold(right)
}

fn write_tree(staging: &Path, files: &[(&str, &[u8])]) -> Result<(), InstallError> {
    for (path, bytes) in files {
        let dest = staged_file(staging, path)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest, bytes)?;
    }
    Ok(())
}

fn staged_file(staging: &Path, relative: &str) -> Result<PathBuf, InstallError> {
    let mut dest = staging.to_path_buf();
    for part in relative_parts(relative)? {
        dest.push(part);
    }
    if !lexically_under(staging, &dest) {
        return Err(InstallError::ZipSlip);
    }
    Ok(dest)
}

fn relative_parts(relative: &str) -> Result<Vec<String>, InstallError> {
    if archive::is_zip_slip(relative) {
        return Err(InstallError::ZipSlip);
    }
    let mut parts = Vec::new();
    for part in normalize(relative).split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || has_trailing_dot_or_space(part) {
            return Err(InstallError::ZipSlip);
        }
        parts.push(part.to_string());
    }
    if parts.is_empty() {
        return Err(InstallError::ZipSlip);
    }
    Ok(parts)
}

fn has_trailing_dot_or_space(part: &str) -> bool {
    part.ends_with('.') || part.ends_with(' ')
}

fn lexically_under(base: &Path, candidate: &Path) -> bool {
    let Ok(rel) = candidate.strip_prefix(base) else {
        return false;
    };
    let mut depth = 0i32;
    for component in rel.components() {
        match component {
            std::path::Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text == ".." || has_trailing_dot_or_space(&text) {
                    return false;
                }
                depth += 1;
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    depth > 0
}

fn place_tree(staging: &Path, game_dir: &Path) -> Result<(), InstallError> {
    let mut dirs = vec![staging.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let children = std::fs::read_dir(&dir)?.collect::<Result<Vec<_>, _>>()?;
        for entry in children {
            let src = entry.path();
            let rel = src
                .strip_prefix(staging)
                .map_err(|_| InstallError::Unknown)?;
            let dest = game_dir.join(rel);
            if !lexically_under(game_dir, &dest) {
                return Err(InstallError::ZipSlip);
            }
            if entry.file_type()?.is_dir() {
                std::fs::create_dir_all(&dest)?;
                dirs.push(src);
            } else {
                replace_file(&src, &dest)?;
            }
        }
    }
    Ok(())
}

fn replace_dir(src: &Path, dest: &Path) -> Result<Option<PathBuf>, InstallError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !dest.exists() {
        std::fs::rename(src, dest)?;
        return Ok(None);
    }
    let backup = backup_path(dest);
    std::fs::rename(dest, &backup)?;
    if let Err(err) = std::fs::rename(src, dest) {
        let _ = std::fs::rename(&backup, dest);
        return Err(err.into());
    }
    Ok(Some(backup))
}

fn replace_file(src: &Path, dest: &Path) -> Result<(), InstallError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !dest.exists() {
        std::fs::rename(src, dest)?;
        return Ok(());
    }
    let backup = backup_path(dest);
    std::fs::rename(dest, &backup)?;
    if let Err(err) = std::fs::rename(src, dest) {
        let _ = std::fs::rename(&backup, dest);
        return Err(err.into());
    }
    let _ = std::fs::remove_file(backup);
    Ok(())
}

fn backup_path(dest: &Path) -> PathBuf {
    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("item");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dest.with_file_name(format!(".{name}.install-old-{stamp}"))
}

fn normalize(path: &str) -> String {
    path.replace('\\', "/")
}

struct Staging {
    path: PathBuf,
}

impl Staging {
    fn create(game_dir: &Path) -> Result<Self, InstallError> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = game_dir.join(format!(".install-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&path)?;
        Ok(Self { path })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let name = self.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with(".install-") {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_keeps_load_order_and_running_game_blocks() {
        let game = tempfile::tempdir().unwrap();
        let mods = game.path().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("mod_load_order.txt"), "scoreboard\n").unwrap();

        install_loader(
            game.path(),
            &[
                ("toggle_darktide_mods.bat", b"@echo off"),
                ("mods/mod_load_order.txt", b"dmf\n"),
                ("tools/dtkit-patch.exe", b"bin"),
            ],
            false,
        )
        .unwrap();
        let order = std::fs::read_to_string(mods.join("mod_load_order.txt")).unwrap();
        assert_eq!(order, "scoreboard\n");
        assert!(game.path().join("toggle_darktide_mods.bat").is_file());

        let err = install_mod(
            game.path(),
            "NumericUI",
            &[("NumericUI.mod", b"return {}")],
            true,
        )
        .unwrap_err();
        assert_eq!(err, InstallError::GameRunning);
        assert!(!game.path().join("mods/NumericUI").exists());
        assert_eq!(
            std::fs::read_to_string(mods.join("mod_load_order.txt")).unwrap(),
            "scoreboard\n"
        );
        assert!(staging_leftovers(game.path()).is_empty());
    }

    #[test]
    fn install_mod_appends_numeric_ui_when_the_game_is_stopped() {
        let game = tempfile::tempdir().unwrap();
        let mods = game.path().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("mod_load_order.txt"), "scoreboard\n").unwrap();

        install_mod(
            game.path(),
            "NumericUI",
            &[("NumericUI.mod", b"return {}"), (r"scripts\ui.lua", b"ui")],
            false,
        )
        .unwrap();

        assert!(mods.join("NumericUI").join("NumericUI.mod").is_file());
        assert_eq!(
            std::fs::read(mods.join("NumericUI").join("NumericUI.mod")).unwrap(),
            b"return {}"
        );
        assert_eq!(
            std::fs::read(mods.join("NumericUI").join("scripts").join("ui.lua")).unwrap(),
            b"ui"
        );
        let order = std::fs::read_to_string(mods.join("mod_load_order.txt")).unwrap();
        assert_eq!(order, "scoreboard\nNumericUI\n");
        assert!(order.ends_with("NumericUI\n"));
        assert!(staging_leftovers(game.path()).is_empty());
    }

    #[test]
    fn install_mod_puts_dmf_on_the_first_mod_line() {
        let game = tempfile::tempdir().unwrap();
        let mods = game.path().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("mod_load_order.txt"), "-- section\nscoreboard\n").unwrap();

        install_mod(game.path(), "dmf", &[("dmf.mod", b"framework")], false).unwrap();

        assert!(mods.join("dmf").join("dmf.mod").is_file());
        let order = std::fs::read_to_string(mods.join("mod_load_order.txt")).unwrap();
        assert_eq!(order, "-- section\ndmf\nscoreboard\n");
        let first_mod = order
            .lines()
            .find(|line| !line.is_empty() && !line.starts_with("--"));
        assert_eq!(first_mod, Some("dmf"));
    }

    #[test]
    fn strip_mod_root_and_zip_slip_writes_nothing() {
        assert_eq!(
            strip_mod_root(
                "Readme/PreviewCosmetics",
                "Readme/PreviewCosmetics/scripts/a.lua"
            ),
            Some("scripts/a.lua".to_string())
        );
        assert_eq!(
            strip_mod_root(
                "Readme/PreviewCosmetics",
                "Readme/PreviewCosmetics/PreviewCosmetics.mod"
            ),
            Some("PreviewCosmetics.mod".to_string())
        );
        assert_eq!(
            strip_mod_root(
                r"Readme\PreviewCosmetics",
                r"Readme\PreviewCosmetics\scripts\a.lua"
            ),
            Some("scripts/a.lua".to_string())
        );
        assert_eq!(
            strip_mod_root("Readme/Preview", "Readme/PreviewCosmetics/scripts/a.lua"),
            None
        );

        let game = tempfile::tempdir().unwrap();
        let outside = game.path().join("..").join("Evil");
        let outside_before = outside.exists();
        let err = install_mod(
            game.path(),
            "Evil",
            &[("NumericUI.mod", b"return {}"), ("../Evil/x", b"no")],
            false,
        )
        .unwrap_err();
        assert_eq!(err, InstallError::ZipSlip);
        assert!(!game.path().join("mods/Evil").exists());
        if !outside_before {
            assert!(!outside.exists());
        }
        assert!(std::fs::read_dir(game.path()).unwrap().next().is_none());
    }

    #[test]
    fn missing_required_reports_mods_that_are_not_installed() {
        assert_eq!(
            missing_required(&["dmf".into()], &[]),
            vec!["dmf".to_string()]
        );
        assert_eq!(
            missing_required(&["dmf".into(), "scoreboard".into()], &["dmf".into()]),
            vec!["scoreboard".to_string()]
        );
        assert!(missing_required(&["dmf".into()], &["dmf".into()]).is_empty());
    }

    #[test]
    fn loader_writes_missing_load_order_and_nested_files() {
        let game = tempfile::tempdir().unwrap();
        install_loader(
            game.path(),
            &[
                ("toggle_darktide_mods.bat", b"@echo off"),
                ("mods/mod_load_order.txt", b"dmf\n"),
                ("tools/dtkit-patch.exe", b"bin"),
            ],
            false,
        )
        .unwrap();

        assert_eq!(
            std::fs::read(game.path().join("toggle_darktide_mods.bat")).unwrap(),
            b"@echo off"
        );
        assert_eq!(
            std::fs::read(game.path().join("tools").join("dtkit-patch.exe")).unwrap(),
            b"bin"
        );
        assert_eq!(
            std::fs::read_to_string(game.path().join("mods").join("mod_load_order.txt")).unwrap(),
            "dmf\n"
        );
        assert!(staging_leftovers(game.path()).is_empty());
    }

    #[test]
    fn loader_skips_windows_load_order_path_when_the_file_exists() {
        let game = tempfile::tempdir().unwrap();
        let order = game.path().join("mods").join("mod_load_order.txt");
        std::fs::create_dir_all(order.parent().unwrap()).unwrap();
        std::fs::write(&order, "scoreboard\n").unwrap();

        install_loader(
            game.path(),
            &[(r"mods\mod_load_order.txt", b"dmf\n")],
            false,
        )
        .unwrap();

        assert_eq!(std::fs::read_to_string(&order).unwrap(), "scoreboard\n");
        assert!(staging_leftovers(game.path()).is_empty());
    }

    #[test]
    fn loader_merges_into_mods_and_keeps_installed_files() {
        let game = tempfile::tempdir().unwrap();
        let mods = game.path().join("mods");
        std::fs::create_dir_all(mods.join("NumericUI")).unwrap();
        std::fs::write(mods.join("NumericUI").join("NumericUI.mod"), b"keep").unwrap();
        std::fs::write(mods.join("mod_load_order.txt"), "NumericUI\n").unwrap();

        install_loader(
            game.path(),
            &[
                ("toggle_darktide_mods.bat", b"@echo off"),
                ("mods/dmf/dmf.mod", b"framework"),
                ("mods/mod_load_order.txt", b"dmf\n"),
            ],
            false,
        )
        .unwrap();

        assert_eq!(
            std::fs::read(mods.join("NumericUI").join("NumericUI.mod")).unwrap(),
            b"keep"
        );
        assert_eq!(
            std::fs::read(mods.join("dmf").join("dmf.mod")).unwrap(),
            b"framework"
        );
        assert_eq!(
            std::fs::read_to_string(mods.join("mod_load_order.txt")).unwrap(),
            "NumericUI\n"
        );
    }

    #[test]
    fn install_mod_replaces_the_directory_and_keeps_its_list_place() {
        let game = tempfile::tempdir().unwrap();
        let mods = game.path().join("mods");
        let old = mods.join("NumericUI").join("old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("stale.lua"), b"stale").unwrap();
        std::fs::write(
            mods.join("mod_load_order.txt"),
            "scoreboard\nNumericUI\naudio\n",
        )
        .unwrap();

        install_mod(
            game.path(),
            "NumericUI",
            &[("NumericUI.mod", b"updated")],
            false,
        )
        .unwrap();

        assert_eq!(
            std::fs::read(mods.join("NumericUI").join("NumericUI.mod")).unwrap(),
            b"updated"
        );
        assert!(!mods.join("NumericUI").join("old").exists());
        assert_eq!(
            std::fs::read_to_string(mods.join("mod_load_order.txt")).unwrap(),
            "scoreboard\nNumericUI\naudio\n"
        );
        assert!(staging_leftovers(mods.as_path()).is_empty());
    }

    #[test]
    fn install_mod_creates_mods_and_load_order_when_absent() {
        let game = tempfile::tempdir().unwrap();
        install_mod(
            game.path(),
            "NumericUI",
            &[("NumericUI.mod", b"return {}")],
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
    }

    #[test]
    fn loader_refuses_while_the_game_is_running() {
        let game = tempfile::tempdir().unwrap();
        std::fs::write(game.path().join("keep.txt"), b"stay").unwrap();

        let err = install_loader(
            game.path(),
            &[("toggle_darktide_mods.bat", b"@echo off")],
            true,
        )
        .unwrap_err();

        assert_eq!(err, InstallError::GameRunning);
        assert!(!game.path().join("toggle_darktide_mods.bat").exists());
        assert_eq!(
            std::fs::read(game.path().join("keep.txt")).unwrap(),
            b"stay"
        );
        assert!(staging_leftovers(game.path()).is_empty());
    }

    #[test]
    fn trailing_dot_name_and_entry_are_zip_slip() {
        let game = tempfile::tempdir().unwrap();
        std::fs::write(game.path().join("keep.txt"), b"stay").unwrap();

        let err = install_mod(game.path(), ".. ", &[("x.mod", b"no")], false).unwrap_err();
        assert_eq!(err, InstallError::ZipSlip);
        assert_eq!(
            std::fs::read(game.path().join("keep.txt")).unwrap(),
            b"stay"
        );
        assert!(!game.path().join("mods").exists());
        assert!(staging_leftovers(game.path()).is_empty());

        let err = install_mod(game.path(), "NumericUI", &[(".. /x", b"no")], false).unwrap_err();
        assert_eq!(err, InstallError::ZipSlip);
        assert_eq!(
            std::fs::read(game.path().join("keep.txt")).unwrap(),
            b"stay"
        );
        assert!(!game.path().join("mods").exists());
        assert!(staging_leftovers(game.path()).is_empty());

        let err = install_mod(
            game.path(),
            "NumericUI",
            &[("scripts/a.lua.", b"no")],
            false,
        )
        .unwrap_err();
        assert_eq!(err, InstallError::ZipSlip);
        assert!(!game.path().join("mods").exists());

        let err = install_mod(game.path(), "CON", &[("CON.mod", b"no")], false).unwrap_err();
        assert_eq!(err, InstallError::ZipSlip);
        assert!(!game.path().join("mods").exists());
    }

    #[test]
    fn loader_skips_load_order_aliases_when_the_file_exists() {
        let game = tempfile::tempdir().unwrap();
        let order = game.path().join("mods").join("mod_load_order.txt");
        std::fs::create_dir_all(order.parent().unwrap()).unwrap();
        std::fs::write(&order, "scoreboard\n").unwrap();

        install_loader(
            game.path(),
            &[
                ("./mods/mod_load_order.txt", b"dmf\n"),
                ("mods/./mod_load_order.txt", b"dmf\n"),
                ("mods//mod_load_order.txt", b"dmf\n"),
                ("Mods/mod_load_order.txt", b"dmf\n"),
                ("toggle_darktide_mods.bat", b"@echo off"),
            ],
            false,
        )
        .unwrap();

        assert_eq!(std::fs::read_to_string(&order).unwrap(), "scoreboard\n");
        assert_eq!(
            std::fs::read(game.path().join("toggle_darktide_mods.bat")).unwrap(),
            b"@echo off"
        );
    }

    #[test]
    fn loader_zip_slip_leaves_the_game_directory_unchanged() {
        let game = tempfile::tempdir().unwrap();
        std::fs::write(game.path().join("keep.txt"), b"stay").unwrap();
        let outside = game.path().join("..").join("Evil");
        let outside_before = outside.exists();

        let err = install_loader(game.path(), &[("../Evil/x", b"no")], false).unwrap_err();

        assert_eq!(err, InstallError::ZipSlip);
        assert_eq!(
            std::fs::read(game.path().join("keep.txt")).unwrap(),
            b"stay"
        );
        if !outside_before {
            assert!(!outside.exists());
        }
        assert!(staging_leftovers(game.path()).is_empty());
    }

    fn staging_leftovers(dir: &Path) -> Vec<String> {
        let mut names = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return names;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".install-") || name.contains(".install-old-") {
                names.push(name);
            }
        }
        names
    }
}
