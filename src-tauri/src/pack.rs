use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::games::{GameAdapter, ModFormat};

pub fn write_pack_for_adapter(
    game_dir: &Path,
    adapter: &GameAdapter,
    dest: &Path,
    names: &[String],
) -> Result<(), String> {
    if names.is_empty() {
        return Err("Add a mod to the pack first.".into());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|_| "Could not save the pack.".to_string())?;
    }
    let file = File::create(dest).map_err(|_| "Could not save the pack.".to_string())?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mods_root = adapter.mod_root(game_dir);
    let mut wrote = false;

    for name in names {
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err("Could not save the pack.".into());
        }
        match adapter.format {
            ModFormat::UnrealPak => {
                if adapter.id == crate::games::READY_OR_NOT
                    && name.to_ascii_lowercase().ends_with(".bank")
                {
                    let desktop = crate::games::ron_fmod_desktop_dir(game_dir);
                    let active = desktop.join(name);
                    let disabled = desktop.join(".modmanager-disabled").join(name);
                    let src = if active.is_file() {
                        active
                    } else if disabled.is_file() {
                        disabled
                    } else {
                        continue;
                    };
                    let bytes =
                        std::fs::read(&src).map_err(|_| "Could not save the pack.".to_string())?;
                    zip.start_file(name, options)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                    zip.write_all(&bytes)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                    wrote = true;
                    continue;
                }
                let enabled = mods_root.join(format!("{name}.pak"));
                let disabled = mods_root.join(format!("{name}.pak.disabled"));
                let (src, is_disabled) = if enabled.is_file() {
                    (enabled, false)
                } else if disabled.is_file() {
                    (disabled, true)
                } else {
                    continue;
                };
                let bytes =
                    std::fs::read(&src).map_err(|_| "Could not save the pack.".to_string())?;
                zip.start_file(format!("{name}.pak"), options)
                    .map_err(|_| "Could not save the pack.".to_string())?;
                zip.write_all(&bytes)
                    .map_err(|_| "Could not save the pack.".to_string())?;
                wrote = true;
                for ext in crate::archive::PAK_COMPANION_EXTS {
                    let companion = if is_disabled {
                        mods_root.join(format!("{name}.{ext}.disabled"))
                    } else {
                        mods_root.join(format!("{name}.{ext}"))
                    };
                    let fallback = if is_disabled {
                        mods_root.join(format!("{name}.{ext}"))
                    } else {
                        mods_root.join(format!("{name}.{ext}.disabled"))
                    };
                    let comp_src = if companion.is_file() {
                        companion
                    } else if fallback.is_file() {
                        fallback
                    } else {
                        continue;
                    };
                    let comp_bytes = std::fs::read(&comp_src)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                    zip.start_file(format!("{name}.{ext}"), options)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                    zip.write_all(&comp_bytes)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                }
            }
            ModFormat::Source2Vpk => {
                let Some((dir_bytes, chunks)) =
                    crate::deadlock::read_vpk_for_pack(game_dir, name)?
                else {
                    continue;
                };
                if chunks.is_empty() {
                    zip.start_file(format!("{name}.vpk"), options)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                    zip.write_all(&dir_bytes)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                } else {
                    zip.start_file(format!("{name}/{name}_dir.vpk"), options)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                    zip.write_all(&dir_bytes)
                        .map_err(|_| "Could not save the pack.".to_string())?;
                    for (c, bytes) in chunks.iter().enumerate() {
                        zip.start_file(format!("{name}/{name}_{c:03}.vpk"), options)
                            .map_err(|_| "Could not save the pack.".to_string())?;
                        zip.write_all(bytes)
                            .map_err(|_| "Could not save the pack.".to_string())?;
                    }
                }
                wrote = true;
            }
            ModFormat::DarktideLua | ModFormat::FolderMods => {
                let enabled = mods_root.join(name);
                let disabled = mods_root.join(format!("{name}.disabled"));
                let folder = if enabled.is_dir() {
                    enabled
                } else if adapter.format == ModFormat::FolderMods && disabled.is_dir() {
                    disabled
                } else {
                    continue;
                };
                wrote |= add_tree(&mut zip, &folder, name, options)?;
            }
        }
    }

    if !wrote {
        let _ = std::fs::remove_file(dest);
        return Err("Add a mod to the pack first.".into());
    }
    zip.finish()
        .map_err(|_| "Could not save the pack.".to_string())?;
    Ok(())
}

#[cfg(test)]
pub fn write_pack(game_dir: &Path, dest: &Path, names: &[String]) -> Result<(), String> {
    let adapter = crate::games::builtin_adapter(crate::games::DARKTIDE).expect("darktide adapter");
    write_pack_for_adapter(game_dir, &adapter, dest, names)
}

fn add_tree(
    zip: &mut ZipWriter<File>,
    dir: &Path,
    prefix: &str,
    options: SimpleFileOptions,
) -> Result<bool, String> {
    let mut wrote = false;
    let entries = std::fs::read_dir(dir).map_err(|_| "Could not save the pack.".to_string())?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(file_name) = name.to_str() else {
            continue;
        };
        if file_name.contains("..") {
            continue;
        }
        let path = entry.path();
        let inside = format!("{prefix}/{file_name}");
        if path.is_dir() {
            wrote |= add_tree(zip, &path, &inside, options)?;
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|_| "Could not save the pack.".to_string())?;
        zip.start_file(inside, options)
            .map_err(|_| "Could not save the pack.".to_string())?;
        zip.write_all(&bytes)
            .map_err(|_| "Could not save the pack.".to_string())?;
        wrote = true;
    }
    Ok(wrote)
}

pub fn pack_dest(downloads: &Path, taken: &[PathBuf]) -> PathBuf {
    let stem = "mod-manager-pack";
    let first = downloads.join(format!("{stem}.zip"));
    if !taken.iter().any(|path| path == &first) && !first.exists() {
        return first;
    }
    for index in 2..1000 {
        let next = downloads.join(format!("{stem}-{index}.zip"));
        if !taken.iter().any(|path| path == &next) && !next.exists() {
            return next;
        }
    }
    downloads.join(format!("{stem}-extra.zip"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_contains_each_named_mod() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("game");
        let mods = game.join("mods");
        std::fs::create_dir_all(mods.join("Alpha")).unwrap();
        std::fs::write(mods.join("Alpha").join("Alpha.mod"), b"alpha").unwrap();
        std::fs::create_dir_all(mods.join("Beta").join("scripts")).unwrap();
        std::fs::write(mods.join("Beta").join("scripts").join("b.lua"), b"beta").unwrap();
        let dest = root.path().join("out").join("mod-manager-pack.zip");
        write_pack(
            &game,
            &dest,
            &["Alpha".into(), "Beta".into(), "Missing".into()],
        )
        .unwrap();
        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect();
        assert!(names.iter().any(|name| name == "Alpha/Alpha.mod"));
        assert!(names.iter().any(|name| name == "Beta/scripts/b.lua"));
        assert!(!names.iter().any(|name| name.contains("Missing")));
    }

    #[test]
    fn ready_or_not_pack_exports_enabled_and_disabled_paks_with_iostore_companions() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("ron");
        let paks = game
            .join("ReadyOrNot")
            .join("Content")
            .join("Paks")
            .join("~mods");
        std::fs::create_dir_all(&paks).unwrap();
        std::fs::write(paks.join("pakchunk99-AI.pak"), b"ai-bytes").unwrap();
        std::fs::write(paks.join("pakchunk99-AI.utoc"), b"ai-utoc").unwrap();
        std::fs::write(paks.join("pakchunk99-AI.ucas"), b"ai-ucas").unwrap();
        std::fs::write(paks.join("pakchunk99-Audio.pak.disabled"), b"audio-bytes").unwrap();
        std::fs::write(paks.join("pakchunk99-Audio.utoc.disabled"), b"audio-utoc").unwrap();

        let adapter = crate::games::builtin_adapter(crate::games::READY_OR_NOT).unwrap();
        let dest = root.path().join("out").join("ron-pack.zip");
        write_pack_for_adapter(
            &game,
            &adapter,
            &dest,
            &["pakchunk99-AI".into(), "pakchunk99-Audio".into()],
        )
        .unwrap();

        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "pakchunk99-AI.pak",
                "pakchunk99-AI.utoc",
                "pakchunk99-AI.ucas",
                "pakchunk99-Audio.pak",
                "pakchunk99-Audio.utoc",
            ]
        );
    }
}
