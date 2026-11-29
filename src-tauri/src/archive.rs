use crate::games::ModFormat;

pub const PAK_COMPANION_EXTS: [&str; 3] = ["utoc", "ucas", "sig"];

#[derive(Debug, PartialEq, Eq)]
pub enum Detected {
    Mod {
        name: String,
        root: String,
    },
    Pak {
        name: String,
        path: String,
        companions: Vec<String>,
    },
    Bank {
        name: String,
        path: String,
    },
    Vpk {
        name: String,
        path: String,
        chunks: Vec<String>,
    },
    Folder {
        name: String,
        root: String,
    },
    Loader,
    Unknown,
}

#[cfg(test)]
pub fn classify_for_format(entries: &[String], format: ModFormat) -> Vec<Detected> {
    classify_for_format_with_options(entries, format, false)
}

pub fn classify_for_format_with_options(
    entries: &[String],
    format: ModFormat,
    allow_fmod_banks: bool,
) -> Vec<Detected> {
    classify_for_format_with_hint(entries, format, allow_fmod_banks, None)
}

pub fn classify_for_format_with_hint(
    entries: &[String],
    format: ModFormat,
    allow_fmod_banks: bool,
    archive_hint: Option<&str>,
) -> Vec<Detected> {
    match format {
        ModFormat::DarktideLua => classify(entries),
        ModFormat::UnrealPak => classify_paks(entries, allow_fmod_banks),
        ModFormat::Source2Vpk => classify_vpks(entries, archive_hint),
        ModFormat::FolderMods => classify_folders(entries),
    }
}

pub fn clean_archive_hint(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let stem = match base.rsplit_once('.') {
        Some((s, ext))
            if matches!(
                ext.to_ascii_lowercase().as_str(),
                "zip" | "7z" | "vpk" | "pak" | "rar"
            ) =>
        {
            s
        }
        _ => base,
    };
    let stem = strip_nexus_filename_suffix(stem);
    let stem = stem
        .strip_suffix("_dir")
        .or_else(|| stem.strip_suffix("_DIR"))
        .unwrap_or(stem)
        .trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '_' | '-'));
    if stem.is_empty()
        || is_generic_pak_slot_stem(stem)
        || is_generated_cache_stem(stem)
    {
        return None;
    }
    let clean = safe_entry_name(stem);
    if clean.is_empty() || is_generic_pak_slot_stem(&clean) {
        None
    } else {
        Some(clean)
    }
}

fn strip_nexus_filename_suffix(stem: &str) -> &str {
    // Nexus CDN filenames often end in `-<modId>-<ver...>-<10-digit-unix-timestamp>`
    let parts: Vec<&str> = stem.split('-').collect();
    if parts.len() < 3 {
        return stem;
    }
    let last = parts[parts.len() - 1];
    let looks_like_timestamp =
        (9..=12).contains(&last.len()) && last.bytes().all(|b| b.is_ascii_digit());
    if !looks_like_timestamp {
        return stem;
    }
    let mut keep = parts.len() - 1;
    while keep > 1 {
        let seg = parts[keep - 1];
        let is_ver_token = !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'v' | b'V'));
        if is_ver_token {
            keep -= 1;
        } else {
            break;
        }
    }
    let prefix_len: usize = parts[..keep].iter().map(|p| p.len()).sum::<usize>() + (keep - 1);
    &stem[..prefix_len]
}

fn is_generated_cache_stem(stem: &str) -> bool {
    // Ignore internal cache fallback names like `deadlock-123-456`
    let mut parts = stem.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(second) = parts.next() else {
        return false;
    };
    let Some(third) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && first.eq_ignore_ascii_case("deadlock")
        && second.bytes().all(|b| b.is_ascii_digit())
        && third.bytes().all(|b| b.is_ascii_digit())
}

fn is_vpk_chunk_stem(stem: &str) -> Option<&str> {
    let (prefix, tail) = stem.rsplit_once('_')?;
    if tail.len() == 3 && tail.bytes().all(|b| b.is_ascii_digit()) && !prefix.is_empty() {
        Some(prefix)
    } else {
        None
    }
}

fn is_generic_pak_slot_stem(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("pak") else {
        return false;
    };
    let rest = rest.strip_suffix("_dir").unwrap_or(rest);
    rest.len() == 2 && rest.bytes().all(|b| b.is_ascii_digit())
}

fn is_generic_vpk_parent(dir_name: &str) -> bool {
    matches!(
        dir_name.to_ascii_lowercase().as_str(),
        "addons" | "citadel" | "game" | "deadlock" | "mods" | "vpk" | "content"
    )
}

fn classify_vpks(entries: &[String], archive_hint: Option<&str>) -> Vec<Detected> {
    let hint_name = archive_hint.and_then(clean_archive_hint);
    let normalized: Vec<String> = entries
        .iter()
        .filter(|e| !is_zip_slip(e))
        .map(|entry| normalize(entry))
        .collect();

    let all_vpks: Vec<(String, String, String)> = normalized
        .iter()
        .filter_map(|path| {
            let (dir, stem, ext) = split_dir_stem_ext(path)?;
            if !ext.eq_ignore_ascii_case("vpk") {
                return None;
            }
            Some((dir.to_string(), stem.to_string(), path.clone()))
        })
        .collect();

    // Primary VPKs are either *_dir.vpk or single-file .vpk (excluding numbered _000/_001 chunks).
    let primaries: Vec<(String, String, String)> = all_vpks
        .iter()
        .filter(|(_, stem, _)| is_vpk_chunk_stem(stem).is_none())
        .cloned()
        .collect();

    let mut seen = Vec::new();
    let mut out = Vec::new();
    for (dir, stem, path) in &primaries {
        let base_prefix = stem
            .strip_suffix("_dir")
            .or_else(|| stem.strip_suffix("_DIR"))
            .unwrap_or(stem);

        let mut chunks: Vec<(u32, String)> = all_vpks
            .iter()
            .filter_map(|(c_dir, c_stem, c_path)| {
                if !c_dir.eq_ignore_ascii_case(dir) {
                    return None;
                }
                let prefix = is_vpk_chunk_stem(c_stem)?;
                if !prefix.eq_ignore_ascii_case(base_prefix) {
                    return None;
                }
                let num = c_stem.rsplit_once('_')?.1.parse::<u32>().ok()?;
                Some((num, c_path.clone()))
            })
            .collect();
        chunks.sort_by_key(|(num, _)| *num);
        let chunk_paths: Vec<String> = chunks.into_iter().map(|(_, p)| p).collect();

        // Prefer descriptive subfolder name, then archive/Nexus name hint, before falling back to `pak01`.
        let preferred_raw: String = if is_generic_pak_slot_stem(stem) {
            let folder_candidate = dir
                .rsplit('/')
                .find(|segment| !segment.is_empty() && !is_generic_vpk_parent(segment));
            if let Some(folder) = folder_candidate {
                folder.to_string()
            } else if let Some(hint) = &hint_name {
                hint.clone()
            } else {
                base_prefix.to_string()
            }
        } else {
            base_prefix.to_string()
        };
        let mut name = safe_entry_name(&preferred_raw);
        if name.is_empty() {
            continue;
        }
        if seen.iter().any(|s: &String| s.eq_ignore_ascii_case(&name)) {
            let mut idx = 2;
            while seen
                .iter()
                .any(|s: &String| s.eq_ignore_ascii_case(&format!("{name}_{idx}")))
            {
                idx += 1;
            }
            name = format!("{name}_{idx}");
        }
        seen.push(name.clone());
        out.push(Detected::Vpk {
            name,
            path: path.clone(),
            chunks: chunk_paths,
        });
    }

    if out.is_empty() {
        vec![Detected::Unknown]
    } else {
        out
    }
}

fn split_dir_stem_ext(normalized: &str) -> Option<(&str, &str, &str)> {
    let (dir, file) = match normalized.rsplit_once('/') {
        Some((dir, file)) => (dir, file),
        None => ("", normalized),
    };
    let (stem, ext) = file.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    Some((dir, stem, ext))
}

fn classify_paks(entries: &[String], allow_fmod_banks: bool) -> Vec<Detected> {
    let normalized: Vec<String> = entries.iter().map(|entry| normalize(entry)).collect();
    let candidates: Vec<(String, String, String)> = normalized
        .iter()
        .filter_map(|path| {
            let (dir, stem, ext) = split_dir_stem_ext(path)?;
            if !ext.eq_ignore_ascii_case("pak") {
                return None;
            }
            Some((dir.to_string(), stem.to_string(), path.clone()))
        })
        .collect();

    let mut items: Vec<Detected> = candidates
        .iter()
        .filter_map(|(dir, stem, path)| {
            let duplicate = candidates
                .iter()
                .filter(|(_, other, _)| other.eq_ignore_ascii_case(stem))
                .count()
                > 1;
            let raw = if duplicate {
                path.rsplit_once('.').map(|(name, _)| name).unwrap_or(stem)
            } else {
                stem
            };
            let name = safe_entry_name(raw);
            if name.is_empty() {
                return None;
            }
            let companions: Vec<String> = normalized
                .iter()
                .filter(|candidate| {
                    let Some((c_dir, c_stem, c_ext)) = split_dir_stem_ext(candidate) else {
                        return false;
                    };
                    c_dir.eq_ignore_ascii_case(dir)
                        && c_stem.eq_ignore_ascii_case(stem)
                        && PAK_COMPANION_EXTS
                            .iter()
                            .any(|ext| c_ext.eq_ignore_ascii_case(ext))
                })
                .cloned()
                .collect();
            Some(Detected::Pak {
                name,
                path: path.clone(),
                companions,
            })
        })
        .collect();

    if allow_fmod_banks && items.is_empty() {
        let mut seen_banks = Vec::new();
        for path in &normalized {
            let Some((_, stem, ext)) = split_dir_stem_ext(path) else {
                continue;
            };
            if !ext.eq_ignore_ascii_case("bank") {
                continue;
            }
            let clean = safe_entry_name(stem);
            if clean.is_empty()
                || seen_banks
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(&clean))
            {
                continue;
            }
            seen_banks.push(clean.clone());
            items.push(Detected::Bank {
                name: format!("{clean}.bank"),
                path: path.clone(),
            });
        }
    }

    if items.is_empty() {
        vec![Detected::Unknown]
    } else {
        items
    }
}

fn classify_folders(entries: &[String]) -> Vec<Detected> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for raw in entries {
        if is_zip_slip(raw) {
            continue;
        }
        let normalized = normalize(raw);
        let Some((top, rest)) = normalized.split_once('/') else {
            continue;
        };
        if top.is_empty() || rest.is_empty() {
            continue;
        }
        let clean = safe_entry_name(top);
        if clean.is_empty()
            || seen
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&clean))
        {
            continue;
        }
        seen.push(clean.clone());
        out.push(Detected::Folder {
            name: clean,
            root: top.to_string(),
        });
    }
    if out.is_empty() {
        vec![Detected::Unknown]
    } else {
        out
    }
}

pub(crate) fn safe_entry_name(raw: &str) -> String {
    let name = raw
        .split('/')
        .map(|part| {
            part.chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '.' | '_' | '-') {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect::<String>()
                .trim_matches(|ch| ch == '.' || ch == ' ')
                .to_string()
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("__");
    let upper = name.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or(&upper);
    let device_name = matches!(stem, "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if device_name || name.ends_with('.') || name.ends_with(' ') {
        String::new()
    } else {
        name
    }
}

pub fn classify(entries: &[String]) -> Vec<Detected> {
    let normalized: Vec<String> = entries.iter().map(|entry| normalize(entry)).collect();
    if normalized.iter().any(|entry| is_loader_entry(entry)) {
        return vec![Detected::Loader];
    }
    let mods: Vec<Detected> = normalized
        .iter()
        .filter_map(|entry| detect_mod(entry))
        .collect();
    if mods.is_empty() {
        vec![Detected::Unknown]
    } else {
        mods
    }
}

pub fn is_zip_slip(entry: &str) -> bool {
    if entry.is_empty() {
        return true;
    }
    let normalized = normalize(entry);
    if normalized.starts_with('/') || has_drive_prefix(&normalized) {
        return true;
    }
    normalized.split('/').any(|part| part == "..")
}

fn is_loader_entry(entry: &str) -> bool {
    entry == "toggle_darktide_mods.bat" || entry.ends_with("/toggle_darktide_mods.bat")
}

fn normalize(entry: &str) -> String {
    entry.replace('\\', "/")
}

fn has_drive_prefix(entry: &str) -> bool {
    let mut chars = entry.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic()
    )
}

fn detect_mod(entry: &str) -> Option<Detected> {
    let (root, file) = entry.rsplit_once('/')?;
    let name = file.strip_suffix(".mod")?;
    if name.is_empty() {
        return None;
    }
    let dir = match root.rsplit_once('/') {
        Some((_, dir)) => dir,
        None => root,
    };
    if dir != name {
        return None;
    }
    Some(Detected::Mod {
        name: name.to_string(),
        root: root.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_mod_loader_and_slip() {
        let nested = classify(&["Readme/PreviewCosmetics/PreviewCosmetics.mod".into()]);
        assert_eq!(
            nested,
            vec![Detected::Mod {
                name: "PreviewCosmetics".into(),
                root: "Readme/PreviewCosmetics".into(),
            }]
        );
        let loader = classify(&["toggle_darktide_mods.bat".into(), "mods/dmf/dmf.mod".into()]);
        assert_eq!(loader, vec![Detected::Loader]);
        assert!(is_zip_slip("../mods/evil.mod"));
        assert!(is_zip_slip("/etc/passwd"));
        assert!(is_zip_slip(r"C:\Windows\evil"));
        assert!(!is_zip_slip("PreviewCosmetics/PreviewCosmetics.mod"));
    }

    #[test]
    fn classifies_paks_iostore_companions_fmod_banks_and_folders() {
        let paks = classify_for_format(
            &[
                "ModDir/Gunfighter_P.pak".into(),
                "ModDir/Gunfighter_P.utoc".into(),
                "ModDir/Gunfighter_P.ucas".into(),
                "readme.txt".into(),
            ],
            ModFormat::UnrealPak,
        );
        assert_eq!(
            paks,
            vec![Detected::Pak {
                name: "Gunfighter_P".into(),
                path: "ModDir/Gunfighter_P.pak".into(),
                companions: vec![
                    "ModDir/Gunfighter_P.utoc".into(),
                    "ModDir/Gunfighter_P.ucas".into(),
                ],
            }]
        );

        let banks = classify_for_format_with_options(
            &["Desktop/Weapons.bank".into(), "readme.txt".into()],
            ModFormat::UnrealPak,
            true,
        );
        assert_eq!(
            banks,
            vec![Detected::Bank {
                name: "Weapons.bank".into(),
                path: "Desktop/Weapons.bank".into(),
            }]
        );

        let folders = classify_for_format(
            &[
                "CoolPlugin/plugin.dll".into(),
                "CoolPlugin/config.ini".into(),
                "SecondMod/data.json".into(),
            ],
            ModFormat::FolderMods,
        );
        assert_eq!(
            folders,
            vec![
                Detected::Folder {
                    name: "CoolPlugin".into(),
                    root: "CoolPlugin".into(),
                },
                Detected::Folder {
                    name: "SecondMod".into(),
                    root: "SecondMod".into(),
                },
            ]
        );
    }

    #[test]
    fn unknown_backslash_loader_prefix_and_empty_slip() {
        assert_eq!(classify(&["readme.txt".into()]), vec![Detected::Unknown]);
        assert_eq!(classify(&[]), vec![Detected::Unknown]);

        let windows = classify(&[r"Readme\PreviewCosmetics\PreviewCosmetics.mod".into()]);
        assert_eq!(
            windows,
            vec![Detected::Mod {
                name: "PreviewCosmetics".into(),
                root: "Readme/PreviewCosmetics".into(),
            }]
        );

        let top = classify(&["PreviewCosmetics/PreviewCosmetics.mod".into()]);
        assert_eq!(
            top,
            vec![Detected::Mod {
                name: "PreviewCosmetics".into(),
                root: "PreviewCosmetics".into(),
            }]
        );

        let many = classify(&[
            "a/One/One.mod".into(),
            "notes.txt".into(),
            "b/Two/Two.mod".into(),
            "NotAMod/other.mod".into(),
        ]);
        assert_eq!(
            many,
            vec![
                Detected::Mod {
                    name: "One".into(),
                    root: "a/One".into(),
                },
                Detected::Mod {
                    name: "Two".into(),
                    root: "b/Two".into(),
                },
            ]
        );

        let nested_loader = classify(&[
            r"tools\toggle_darktide_mods.bat".into(),
            "mods/dmf/dmf.mod".into(),
        ]);
        assert_eq!(nested_loader, vec![Detected::Loader]);

        assert_eq!(
            classify(&["not_toggle_darktide_mods.bat".into()]),
            vec![Detected::Unknown]
        );
        assert_eq!(
            classify(&[
                "prefix_toggle_darktide_mods.bat".into(),
                "Mod/Mod.mod".into()
            ]),
            vec![Detected::Mod {
                name: "Mod".into(),
                root: "Mod".into(),
            }]
        );
        assert_eq!(
            classify(&["tools/not_toggle_darktide_mods.bat".into()]),
            vec![Detected::Unknown]
        );
        assert_eq!(
            classify(&["toggle_darktide_mods.bat".into()]),
            vec![Detected::Loader]
        );

        assert!(is_zip_slip(""));
        assert!(is_zip_slip(r"mods\..\evil.mod"));
        assert!(is_zip_slip("ok/../../etc/passwd"));
        assert!(is_zip_slip("C:relative"));
        assert!(!is_zip_slip(r"PreviewCosmetics\PreviewCosmetics.mod"));
        assert!(!is_zip_slip("dots/..not/file.mod"));
    }
}
