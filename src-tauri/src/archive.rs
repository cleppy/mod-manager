use crate::games::ModFormat;

#[derive(Debug, PartialEq, Eq)]
pub enum Detected {
    Mod { name: String, root: String },
    Pak { name: String, path: String },
    Folder { name: String, root: String },
    Loader,
    Unknown,
}

pub fn classify_for_format(entries: &[String], format: ModFormat) -> Vec<Detected> {
    match format {
        ModFormat::DarktideLua => classify(entries),
        ModFormat::UnrealPak => classify_paks(entries),
        ModFormat::FolderMods => classify_folders(entries),
    }
}

fn classify_paks(entries: &[String]) -> Vec<Detected> {
    let candidates: Vec<(String, String)> = entries
        .iter()
        .map(|entry| normalize(entry))
        .filter_map(|path| {
            let file = path.rsplit('/').next()?;
            let (stem, extension) = file.rsplit_once('.')?;
            if stem.is_empty() || !extension.eq_ignore_ascii_case("pak") {
                return None;
            }
            Some((stem.to_string(), path))
        })
        .collect::<Vec<_>>();
    let paks = candidates
        .iter()
        .filter_map(|(stem, path)| {
            let duplicate = candidates
                .iter()
                .filter(|(other, _)| other.eq_ignore_ascii_case(stem))
                .count()
                > 1;
            let raw = if duplicate {
                path.rsplit_once('.').map(|(name, _)| name).unwrap_or(stem)
            } else {
                stem
            };
            let name = safe_entry_name(raw);
            (!name.is_empty()).then(|| Detected::Pak {
                name,
                path: path.clone(),
            })
        })
        .collect::<Vec<_>>();
    if paks.is_empty() {
        vec![Detected::Unknown]
    } else {
        paks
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
        if clean.is_empty() || seen.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&clean)) {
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
    fn classifies_paks_and_folder_mods() {
        let paks = classify_for_format(
            &["pakchunk99-BetterAI.pak".into(), "readme.txt".into()],
            ModFormat::UnrealPak,
        );
        assert_eq!(
            paks,
            vec![Detected::Pak {
                name: "pakchunk99-BetterAI".into(),
                path: "pakchunk99-BetterAI.pak".into(),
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
