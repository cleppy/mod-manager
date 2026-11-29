use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::games;
use crate::patch::PatchState;

const MANIFEST_FILE: &str = ".modmanager-vpk.json";
const DISABLED_DIR: &str = ".disabled";
const GAMEINFO_BACKUP: &str = "gameinfo.gi.modmanager-orig";
const ADDONS_TOKEN: &str = "citadel/addons";
const VPK_SIGNATURE: u32 = 0x55AA_1234;
const MAX_VPK_TREE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct VpkEntry {
    name: String,
    enabled: bool,
    slot: Option<u32>,
    #[serde(default)]
    chunks: usize,
    #[serde(default)]
    custom_name: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpkModInfo {
    pub name: String,
    pub enabled: bool,
    pub slot: Option<u32>,
    pub contents: Vec<String>,
}

pub fn patch_state(game_dir: &Path) -> PatchState {
    let gi = games::deadlock_gameinfo(game_dir);
    let Ok(text) = std::fs::read_to_string(&gi) else {
        return PatchState::Unknown;
    };
    if gameinfo_has_addons(&text) {
        return PatchState::On;
    }
    let backup = games::deadlock_citadel_dir(game_dir).join(GAMEINFO_BACKUP);
    if backup.is_file() {
        PatchState::RemovedByUpdate
    } else {
        PatchState::Off
    }
}

pub fn enable_patch(game_dir: &Path) -> Result<(), String> {
    let gi = games::deadlock_gameinfo(game_dir);
    let text = std::fs::read_to_string(&gi)
        .map_err(|_| "Could not read Deadlock gameinfo.gi. Verify the game folder.".to_string())?;
    if gameinfo_has_addons(&text) {
        return Ok(());
    }
    let backup = games::deadlock_citadel_dir(game_dir).join(GAMEINFO_BACKUP);
    if !backup.is_file() {
        let _ = std::fs::write(&backup, &text);
    }
    let patched = patch_gameinfo_text(&text)?;
    write_atomic(&gi, patched.as_bytes())?;
    let _ = std::fs::create_dir_all(addons_dir(game_dir));
    Ok(())
}

pub fn disable_patch(game_dir: &Path) -> Result<(), String> {
    let gi = games::deadlock_gameinfo(game_dir);
    let text = std::fs::read_to_string(&gi)
        .map_err(|_| "Could not read Deadlock gameinfo.gi.".to_string())?;
    let unpatched = unpatch_gameinfo_text(&text);
    write_atomic(&gi, unpatched.as_bytes())?;
    let backup = games::deadlock_citadel_dir(game_dir).join(GAMEINFO_BACKUP);
    let _ = std::fs::remove_file(backup);
    Ok(())
}

fn gameinfo_has_addons(text: &str) -> bool {
    let Some((start, end)) = find_search_paths_span(text) else {
        return false;
    };
    let block = &text[start..end];
    block.lines().any(|line| {
        let trimmed = strip_line_comment(line).trim();
        let Some((key, val)) = split_kv(trimmed) else {
            return false;
        };
        key.eq_ignore_ascii_case("game") && val.eq_ignore_ascii_case(ADDONS_TOKEN)
    })
}

fn patch_gameinfo_text(text: &str) -> Result<String, String> {
    if gameinfo_has_addons(text) {
        return Ok(text.to_string());
    }
    let (start, end) = find_search_paths_span(text)
        .ok_or_else(|| "Could not find SearchPaths in Deadlock gameinfo.gi.".to_string())?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let block = &text[start..end];

    let has_mod_key = block.lines().any(|line| {
        split_kv(strip_line_comment(line).trim())
            .is_some_and(|(k, _)| k.eq_ignore_ascii_case("mod"))
    });
    let has_write_key = block.lines().any(|line| {
        split_kv(strip_line_comment(line).trim())
            .is_some_and(|(k, _)| k.eq_ignore_ascii_case("write"))
    });

    // Find the `Game "citadel"` line inside SearchPaths so language/LV lines remain ahead if present,
    // and citadel/addons overrides citadel while Mod/Write stay pinned to citadel.
    let mut insert_at = None;
    let mut indent = "\t\t\t".to_string();
    let mut offset = start;
    for segment in block.split_inclusive('\n') {
        let trimmed = strip_line_comment(segment).trim();
        if let Some((key, val)) = split_kv(trimmed) {
            if key.eq_ignore_ascii_case("game") && val.eq_ignore_ascii_case("citadel") {
                insert_at = Some(offset);
                let ws_len = segment.len() - segment.trim_start_matches([' ', '\t']).len();
                indent = segment[..ws_len].to_string();
                break;
            }
        }
        offset += segment.len();
    }

    let mut injection = String::new();
    injection.push_str(&format!("{indent}Game \"{ADDONS_TOKEN}\"{eol}"));
    if !has_mod_key {
        injection.push_str(&format!("{indent}Mod \"citadel\"{eol}"));
    }
    if !has_write_key {
        injection.push_str(&format!("{indent}Write \"citadel\"{eol}"));
    }

    let at = insert_at.unwrap_or(end);
    let mut out = String::with_capacity(text.len() + injection.len());
    out.push_str(&text[..at]);
    out.push_str(&injection);
    out.push_str(&text[at..]);
    Ok(out)
}

fn unpatch_gameinfo_text(text: &str) -> String {
    let Some((start, end)) = find_search_paths_span(text) else {
        return text.to_string();
    };
    let mut rebuilt = String::with_capacity(end - start);
    for segment in text[start..end].split_inclusive('\n') {
        let trimmed = strip_line_comment(segment).trim();
        let drop_line = match split_kv(trimmed) {
            Some((key, val)) if key.eq_ignore_ascii_case("game") && val.eq_ignore_ascii_case(ADDONS_TOKEN) => true,
            Some((key, val)) if key.eq_ignore_ascii_case("mod") && val.eq_ignore_ascii_case("citadel") => true,
            Some((key, val)) if key.eq_ignore_ascii_case("write") && val.eq_ignore_ascii_case("citadel") => true,
            _ => false,
        };
        if !drop_line {
            rebuilt.push_str(segment);
        }
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..start]);
    out.push_str(&rebuilt);
    out.push_str(&text[end..]);
    out
}

fn find_search_paths_span(text: &str) -> Option<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("searchpaths")?;
    let brace_rel = text[idx..].find('{')?;
    let open = idx + brace_rel + 1;
    let mut depth = 1i32;
    let bytes = text.as_bytes();
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open, i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn strip_line_comment(line: &str) -> &str {
    match line.find("//") {
        Some(pos) => &line[..pos],
        None => line,
    }
}

fn split_kv(trimmed: &str) -> Option<(&str, &str)> {
    let mut parts = trimmed.split_whitespace();
    let key = parts.next()?.trim_matches('"');
    let val = parts.next()?.trim_matches('"');
    if key.is_empty() || val.is_empty() {
        return None;
    }
    Some((key, val))
}

fn addons_dir(game_dir: &Path) -> PathBuf {
    games::deadlock_citadel_dir(game_dir).join("addons")
}

fn disabled_dir(game_dir: &Path) -> PathBuf {
    addons_dir(game_dir).join(DISABLED_DIR)
}

fn manifest_path(game_dir: &Path) -> PathBuf {
    addons_dir(game_dir).join(MANIFEST_FILE)
}

fn slot_dir_filename(slot: u32) -> String {
    format!("pak{slot:02}_dir.vpk")
}

fn slot_chunk_filename(slot: u32, chunk: usize) -> String {
    format!("pak{slot:02}_{chunk:03}.vpk")
}

fn disabled_dir_filename(name: &str) -> String {
    format!("{name}.vpk")
}

fn disabled_chunk_filename(name: &str, chunk: usize) -> String {
    format!("{name}.chunk{chunk:03}.vpk")
}

fn parse_pak_dir_slot(filename: &str) -> Option<u32> {
    let lower = filename.to_ascii_lowercase();
    let rest = lower.strip_prefix("pak")?;
    let digits = rest.strip_suffix("_dir.vpk")?;
    if digits.len() != 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok().filter(|s| (1..=99).contains(s))
}

fn count_slot_chunks(addons: &Path, slot: u32) -> usize {
    let mut count = 0;
    while addons.join(slot_chunk_filename(slot, count)).is_file() {
        count += 1;
    }
    count
}

fn count_disabled_chunks(disabled: &Path, name: &str) -> usize {
    let mut count = 0;
    while disabled.join(disabled_chunk_filename(name, count)).is_file() {
        count += 1;
    }
    count
}

fn load_and_sync_manifest(game_dir: &Path) -> Vec<VpkEntry> {
    let addons = addons_dir(game_dir);
    let disabled = disabled_dir(game_dir);
    let mut entries: Vec<VpkEntry> = std::fs::read_to_string(manifest_path(game_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();

    // Keep entries whose files still exist on disk.
    entries.retain_mut(|entry| {
        if entry.enabled {
            if let Some(slot) = entry.slot {
                if addons.join(slot_dir_filename(slot)).is_file() {
                    entry.chunks = count_slot_chunks(&addons, slot);
                    return true;
                }
            }
            if disabled.join(disabled_dir_filename(&entry.name)).is_file() {
                entry.enabled = false;
                entry.slot = None;
                entry.chunks = count_disabled_chunks(&disabled, &entry.name);
                return true;
            }
            false
        } else if disabled.join(disabled_dir_filename(&entry.name)).is_file() {
            entry.chunks = count_disabled_chunks(&disabled, &entry.name);
            true
        } else {
            false
        }
    });

    // Discover pre-existing unmanaged pakXX_dir.vpk files in addons/ (e.g. manual installs).
    if let Ok(read) = std::fs::read_dir(&addons) {
        let mut untracked: Vec<u32> = read
            .flatten()
            .filter_map(|e| {
                if !e.file_type().ok()?.is_file() {
                    return None;
                }
                let fname = e.file_name().to_string_lossy().into_owned();
                let slot = parse_pak_dir_slot(&fname)?;
                if entries.iter().any(|item| item.enabled && item.slot == Some(slot)) {
                    None
                } else {
                    Some(slot)
                }
            })
            .collect();
        untracked.sort();
        for slot in untracked {
            let vpk_path = addons.join(slot_dir_filename(slot));
            let base = infer_vpk_name(&vpk_path).unwrap_or_else(|| format!("pak{slot:02}"));
            let candidate = unique_vpk_name(&entries, &base, None);
            entries.push(VpkEntry {
                name: candidate,
                enabled: true,
                slot: Some(slot),
                chunks: count_slot_chunks(&addons, slot),
                custom_name: false,
            });
        }
    }

    // Upgrade previously auto-saved generic `pakNN` names when we can infer a descriptive VPK name.
    let mut upgraded = false;
    for idx in 0..entries.len() {
        if entries[idx].custom_name || !is_generic_slot_name(&entries[idx].name) {
            continue;
        }
        let Some(vpk_path) = entry_vpk_path(game_dir, &entries[idx]) else {
            continue;
        };
        let Some(inferred) = infer_vpk_name(&vpk_path) else {
            continue;
        };
        let candidate = unique_vpk_name(&entries, &inferred, Some(idx));
        if candidate != entries[idx].name {
            if !entries[idx].enabled {
                let _ = rename_disabled_files(&disabled, &entries[idx].name, &candidate, entries[idx].chunks);
            }
            entries[idx].name = candidate;
            upgraded = true;
        }
    }
    if upgraded {
        let _ = save_manifest(game_dir, &entries);
    }

    entries
}

fn is_generic_slot_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("pak") else {
        return false;
    };
    let digits = rest.split('_').next().unwrap_or("");
    digits.len() == 2 && digits.bytes().all(|b| b.is_ascii_digit())
}

fn unique_vpk_name(entries: &[VpkEntry], base: &str, skip_idx: Option<usize>) -> String {
    let taken = |cand: &str| {
        entries.iter().enumerate().any(|(i, item)| {
            skip_idx != Some(i) && item.name.eq_ignore_ascii_case(cand)
        })
    };
    if !taken(base) {
        return base.to_string();
    }
    let mut suffix = 2;
    loop {
        let cand = format!("{base} ({suffix})");
        if !taken(&cand) {
            return cand;
        }
        suffix += 1;
    }
}

fn entry_vpk_path(game_dir: &Path, entry: &VpkEntry) -> Option<PathBuf> {
    if entry.enabled {
        let slot = entry.slot?;
        Some(addons_dir(game_dir).join(slot_dir_filename(slot)))
    } else {
        Some(disabled_dir(game_dir).join(disabled_dir_filename(&entry.name)))
    }
}

fn rename_disabled_files(
    disabled: &Path,
    old_name: &str,
    new_name: &str,
    chunks: usize,
) -> Result<(), String> {
    let old_dir = disabled.join(disabled_dir_filename(old_name));
    let new_dir = disabled.join(disabled_dir_filename(new_name));
    if old_dir.is_file() {
        std::fs::rename(&old_dir, &new_dir)
            .map_err(|_| "Could not rename disabled VPK mod.".to_string())?;
    }
    for c in 0..chunks {
        let old_chunk = disabled.join(disabled_chunk_filename(old_name, c));
        let new_chunk = disabled.join(disabled_chunk_filename(new_name, c));
        if old_chunk.is_file() {
            let _ = std::fs::rename(&old_chunk, &new_chunk);
        }
    }
    Ok(())
}

pub fn read_vpk_internal_paths(vpk_path: &Path, limit: usize) -> Vec<String> {
    let Ok(mut file) = std::fs::File::open(vpk_path) else {
        return Vec::new();
    };
    let mut header = [0u8; 28];
    if file.read_exact(&mut header[..12]).is_err() {
        return Vec::new();
    }
    let sig = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    if sig != VPK_SIGNATURE {
        return Vec::new();
    }
    let version = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let tree_size = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
    if tree_size == 0 || tree_size > MAX_VPK_TREE_BYTES {
        return Vec::new();
    }
    match version {
        1 => {}
        2 => {
            if file.read_exact(&mut header[12..28]).is_err() {
                return Vec::new();
            }
        }
        _ => return Vec::new(),
    }
    let mut tree = vec![0u8; tree_size];
    if file.read_exact(&mut tree).is_err() {
        return Vec::new();
    }
    parse_vpk_tree(&tree, limit)
}

fn read_cstr<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a str> {
    let start = *pos;
    if start >= buf.len() {
        return None;
    }
    let rel_end = buf[start..].iter().position(|&b| b == 0)?;
    *pos = start + rel_end + 1;
    std::str::from_utf8(&buf[start..start + rel_end]).ok()
}

fn parse_vpk_tree(tree: &[u8], limit: usize) -> Vec<String> {
    let mut paths = Vec::new();
    let mut pos = 0usize;
    while let Some(ext) = read_cstr(tree, &mut pos) {
        if ext.is_empty() {
            break;
        }
        while let Some(dir) = read_cstr(tree, &mut pos) {
            if dir.is_empty() {
                break;
            }
            while let Some(file) = read_cstr(tree, &mut pos) {
                if file.is_empty() {
                    break;
                }
                if pos + 18 > tree.len() {
                    return paths;
                }
                let preload = u16::from_le_bytes([tree[pos + 4], tree[pos + 5]]) as usize;
                pos += 18;
                if pos + preload > tree.len() {
                    return paths;
                }
                pos += preload;
                let full = if dir == " " || dir.is_empty() {
                    format!("{file}.{ext}")
                } else {
                    format!("{dir}/{file}.{ext}")
                };
                paths.push(full);
                if paths.len() >= limit {
                    return paths;
                }
            }
        }
    }
    paths
}

fn map_deadlock_hero(token: &str) -> Option<&'static str> {
    match token.to_ascii_lowercase().as_str() {
        "atlas" | "abrams" => Some("Abrams"),
        "bebop" => Some("Bebop"),
        "billy" | "punkgoat" => Some("Billy"),
        "nano" | "calico" => Some("Calico"),
        "doorman" => Some("Doorman"),
        "drifter" => Some("Drifter"),
        "sumo" | "dynamo" => Some("Dynamo"),
        "slork" | "fathom" => Some("Fathom"),
        "orion" | "archer" | "grey_talon" | "greytalon" => Some("Grey Talon"),
        "haze" => Some("Haze"),
        "astro" | "holliday" => Some("Holliday"),
        "inferno" | "infernus" => Some("Infernus"),
        "tengu" | "ivy" => Some("Ivy"),
        "kelvin" => Some("Kelvin"),
        "ghost" | "geist" | "lady_geist" => Some("Lady Geist"),
        "lash" => Some("Lash"),
        "forge" | "mcginnis" => Some("McGinnis"),
        "mina" | "vampirebat" => Some("Mina"),
        "mirage" => Some("Mirage"),
        "digger" | "krill" | "mo_and_krill" => Some("Mo & Krill"),
        "paige" | "bookworm" => Some("Paige"),
        "chrono" | "paradox" => Some("Paradox"),
        "synth" | "pocket" => Some("Pocket"),
        "gigawatt" | "seven" => Some("Seven"),
        "shiv" => Some("Shiv"),
        "magician" | "sinclair" => Some("Sinclair"),
        "trapper" => Some("Trapper"),
        "victor" | "frank" => Some("Victor"),
        "hornet" | "vindicta" => Some("Vindicta"),
        "viscous" => Some("Viscous"),
        "kali" | "viper" | "vyper" => Some("Vyper"),
        "warden" => Some("Warden"),
        "wraith" => Some("Wraith"),
        "wrecker" => Some("Wrecker"),
        "yamato" => Some("Yamato"),
        _ => None,
    }
}

fn infer_vpk_name(vpk_path: &Path) -> Option<String> {
    let paths = read_vpk_internal_paths(vpk_path, 256);
    infer_vpk_name_from_paths(&paths)
}

fn infer_vpk_name_from_paths(paths: &[String]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let mut hero: Option<&'static str> = None;
    let mut has_models = false;
    let mut has_sounds = false;
    let mut has_panorama = false;
    let mut has_particles = false;
    let mut has_maps = false;
    let mut has_materials = false;
    let mut has_scripts = false;

    for path in paths {
        let lower = path.to_ascii_lowercase();
        if lower.starts_with("models/") {
            has_models = true;
        } else if lower.starts_with("sounds/") || lower.starts_with("soundevents/") {
            has_sounds = true;
        } else if lower.starts_with("panorama/") {
            has_panorama = true;
        } else if lower.starts_with("particles/") {
            has_particles = true;
        } else if lower.starts_with("maps/") {
            has_maps = true;
        } else if lower.starts_with("materials/") {
            has_materials = true;
        } else if lower.starts_with("scripts/") {
            has_scripts = true;
        }
        if hero.is_none() {
            for seg in lower.split(['/', '_', '.']) {
                if let Some(found) = map_deadlock_hero(seg) {
                    hero = Some(found);
                    break;
                }
            }
        }
    }

    let category = if has_models {
        "Skin"
    } else if has_sounds {
        "Audio"
    } else if has_panorama {
        "HUD"
    } else if has_particles {
        "VFX"
    } else if has_maps {
        "Map"
    } else if has_materials {
        "Textures"
    } else if has_scripts {
        "Config"
    } else {
        ""
    };

    if let Some(hero_name) = hero {
        if category.is_empty() {
            return Some(format!("{hero_name} Mod"));
        }
        return Some(format!("{hero_name} {category}"));
    }

    // No specific hero: pick the most informative subfolder or stem from the first path.
    let hint = paths.iter().find_map(|p| {
        let segs: Vec<&str> = p.split('/').collect();
        if segs.len() >= 3 {
            let sub = segs[segs.len() - 2];
            if !matches!(
                sub.to_ascii_lowercase().as_str(),
                "models" | "materials" | "sounds" | "panorama" | "images" | "hud" | "scripts" | "heroes" | "heroes_staging"
            ) {
                return Some(sub.to_string());
            }
        }
        segs.last()
            .and_then(|file| file.split('.').next())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });

    match (category.is_empty(), hint) {
        (false, Some(h)) => {
            let clean = crate::archive::safe_entry_name(&h);
            if clean.is_empty() {
                Some(format!("{category} Mod"))
            } else {
                Some(format!("{category} - {clean}"))
            }
        }
        (false, None) => Some(format!("{category} Mod")),
        (true, Some(h)) => {
            let clean = crate::archive::safe_entry_name(&h);
            if clean.is_empty() { None } else { Some(clean) }
        }
        (true, None) => None,
    }
}

fn save_manifest(game_dir: &Path, entries: &[VpkEntry]) -> Result<(), String> {
    let addons = addons_dir(game_dir);
    std::fs::create_dir_all(&addons).map_err(|_| "Could not write Deadlock addons folder.".to_string())?;
    let text = serde_json::to_string_pretty(entries)
        .map_err(|_| "Could not save Deadlock mod list.".to_string())?;
    write_atomic(&manifest_path(game_dir), text.as_bytes())
}

fn reslot_enabled(game_dir: &Path, entries: &mut [VpkEntry]) -> Result<(), String> {
    let addons = addons_dir(game_dir);
    std::fs::create_dir_all(&addons)
        .map_err(|_| "Could not create Deadlock addons folder.".to_string())?;

    let enabled_count = entries.iter().filter(|e| e.enabled).count();
    if enabled_count > 99 {
        return Err("Deadlock supports up to 99 enabled VPK mods in citadel/addons.".into());
    }

    // Check if every enabled entry already holds its exact sequential slot 1..=N.
    let mut needs_move = false;
    let mut next_slot = 1u32;
    for entry in entries.iter() {
        if entry.enabled {
            if entry.slot != Some(next_slot) {
                needs_move = true;
            }
            next_slot += 1;
        }
    }
    if !needs_move {
        return Ok(());
    }

    // Stage all currently-slotted enabled files to unique temporary names first so swaps never collide.
    let mut staged: Vec<(usize, PathBuf, Vec<PathBuf>)> = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        if !entry.enabled {
            continue;
        }
        let Some(old_slot) = entry.slot else {
            continue;
        };
        let old_dir = addons.join(slot_dir_filename(old_slot));
        let tmp_dir = addons.join(format!(".reslot-{idx}-dir.vpk"));
        if old_dir.is_file() {
            std::fs::rename(&old_dir, &tmp_dir)
                .map_err(|_| "Could not reorder Deadlock VPK mods.".to_string())?;
        }
        let mut tmp_chunks = Vec::new();
        for c in 0..entry.chunks {
            let old_chunk = addons.join(slot_chunk_filename(old_slot, c));
            let tmp_chunk = addons.join(format!(".reslot-{idx}-{c:03}.vpk"));
            if old_chunk.is_file() {
                std::fs::rename(&old_chunk, &tmp_chunk)
                    .map_err(|_| "Could not reorder Deadlock VPK chunks.".to_string())?;
                tmp_chunks.push(tmp_chunk);
            }
        }
        staged.push((idx, tmp_dir, tmp_chunks));
    }

    let mut target_slot = 1u32;
    for (idx, tmp_dir, tmp_chunks) in staged {
        let new_dir = addons.join(slot_dir_filename(target_slot));
        if tmp_dir.is_file() {
            std::fs::rename(&tmp_dir, &new_dir)
                .map_err(|_| "Could not place Deadlock VPK mod.".to_string())?;
        }
        for (c, tmp_chunk) in tmp_chunks.iter().enumerate() {
            let new_chunk = addons.join(slot_chunk_filename(target_slot, c));
            if tmp_chunk.is_file() {
                std::fs::rename(tmp_chunk, &new_chunk)
                    .map_err(|_| "Could not place Deadlock VPK chunk.".to_string())?;
            }
        }
        entries[idx].slot = Some(target_slot);
        entries[idx].chunks = tmp_chunks.len();
        target_slot += 1;
    }

    Ok(())
}

pub fn list_vpk_mods(game_dir: &Path) -> Vec<VpkModInfo> {
    load_and_sync_manifest(game_dir)
        .into_iter()
        .map(|e| {
            let contents = entry_vpk_path(game_dir, &e)
                .map(|path| read_vpk_internal_paths(&path, 8))
                .unwrap_or_default();
            VpkModInfo {
                name: e.name,
                enabled: e.enabled,
                slot: e.slot,
                contents,
            }
        })
        .collect()
}

pub fn install_vpk_mod(
    game_dir: &Path,
    name: &str,
    dir_bytes: &[u8],
    chunk_bytes: &[&[u8]],
) -> Result<(), String> {
    let addons = addons_dir(game_dir);
    let disabled = disabled_dir(game_dir);
    std::fs::create_dir_all(&addons)
        .map_err(|_| "Could not create Deadlock addons folder.".to_string())?;

    let mut entries = load_and_sync_manifest(game_dir);
    if let Some(existing) = entries
        .iter_mut()
        .find(|e| e.name.eq_ignore_ascii_case(name))
    {
        if existing.enabled {
            let slot = existing.slot.unwrap_or(1);
            write_atomic(&addons.join(slot_dir_filename(slot)), dir_bytes)?;
            for (c, bytes) in chunk_bytes.iter().enumerate() {
                write_atomic(&addons.join(slot_chunk_filename(slot, c)), bytes)?;
            }
            for stale in chunk_bytes.len()..existing.chunks {
                let _ = std::fs::remove_file(addons.join(slot_chunk_filename(slot, stale)));
            }
            existing.chunks = chunk_bytes.len();
        } else {
            std::fs::create_dir_all(&disabled)
                .map_err(|_| "Could not write disabled VPK folder.".to_string())?;
            write_atomic(&disabled.join(disabled_dir_filename(&existing.name)), dir_bytes)?;
            for (c, bytes) in chunk_bytes.iter().enumerate() {
                write_atomic(
                    &disabled.join(disabled_chunk_filename(&existing.name, c)),
                    bytes,
                )?;
            }
            for stale in chunk_bytes.len()..existing.chunks {
                let _ = std::fs::remove_file(
                    disabled.join(disabled_chunk_filename(&existing.name, stale)),
                );
            }
            existing.chunks = chunk_bytes.len();
        }
        return save_manifest(game_dir, &entries);
    }

    let used_slots: Vec<u32> = entries
        .iter()
        .filter(|e| e.enabled)
        .filter_map(|e| e.slot)
        .collect();
    let free_slot = (1u32..=99)
        .find(|s| !used_slots.contains(s))
        .ok_or_else(|| "Deadlock supports up to 99 enabled VPK mods in citadel/addons.".to_string())?;

    write_atomic(&addons.join(slot_dir_filename(free_slot)), dir_bytes)?;
    for (c, bytes) in chunk_bytes.iter().enumerate() {
        write_atomic(&addons.join(slot_chunk_filename(free_slot, c)), bytes)?;
    }

    entries.push(VpkEntry {
        name: name.to_string(),
        enabled: true,
        slot: Some(free_slot),
        chunks: chunk_bytes.len(),
        custom_name: !is_generic_slot_name(name),
    });
    reslot_enabled(game_dir, &mut entries)?;
    save_manifest(game_dir, &entries)
}

pub fn rename_vpk_mod(game_dir: &Path, old_name: &str, new_name: &str) -> Result<String, String> {
    let clean = new_name.trim();
    if clean.is_empty()
        || clean == "."
        || clean == ".."
        || clean.contains('/')
        || clean.contains('\\')
        || clean.contains('\0')
    {
        return Err("Enter a valid mod name.".into());
    }
    let disabled = disabled_dir(game_dir);
    let mut entries = load_and_sync_manifest(game_dir);
    let idx = entries
        .iter()
        .position(|e| e.name == old_name)
        .ok_or_else(|| "Mod not found.".to_string())?;
    if entries
        .iter()
        .enumerate()
        .any(|(i, e)| i != idx && e.name.eq_ignore_ascii_case(clean))
    {
        return Err("Another mod already uses that name.".into());
    }
    if !entries[idx].enabled && entries[idx].name != clean {
        rename_disabled_files(&disabled, &entries[idx].name, clean, entries[idx].chunks)?;
    }
    entries[idx].name = clean.to_string();
    entries[idx].custom_name = true;
    save_manifest(game_dir, &entries)?;
    Ok(clean.to_string())
}

pub fn set_vpk_enabled(game_dir: &Path, name: &str, enabled: bool) -> Result<(), String> {
    let addons = addons_dir(game_dir);
    let disabled = disabled_dir(game_dir);
    let mut entries = load_and_sync_manifest(game_dir);
    let idx = entries
        .iter()
        .position(|e| e.name == name)
        .ok_or_else(|| "Mod not found.".to_string())?;

    if entries[idx].enabled == enabled {
        return Ok(());
    }

    if enabled {
        let used_slots: Vec<u32> = entries
            .iter()
            .filter(|e| e.enabled)
            .filter_map(|e| e.slot)
            .collect();
        let free_slot = (1u32..=99)
            .find(|s| !used_slots.contains(s))
            .ok_or_else(|| "Deadlock supports up to 99 enabled VPK mods.".to_string())?;
        let src = disabled.join(disabled_dir_filename(name));
        let dst = addons.join(slot_dir_filename(free_slot));
        std::fs::rename(&src, &dst).map_err(|_| "Could not enable that mod.".to_string())?;
        for c in 0..entries[idx].chunks {
            let c_src = disabled.join(disabled_chunk_filename(name, c));
            let c_dst = addons.join(slot_chunk_filename(free_slot, c));
            if c_src.is_file() {
                std::fs::rename(&c_src, &c_dst)
                    .map_err(|_| "Could not enable VPK chunks.".to_string())?;
            }
        }
        entries[idx].enabled = true;
        entries[idx].slot = Some(free_slot);
    } else {
        let Some(old_slot) = entries[idx].slot else {
            return Err("Could not locate that VPK slot.".into());
        };
        std::fs::create_dir_all(&disabled)
            .map_err(|_| "Could not create disabled VPK folder.".to_string())?;
        let src = addons.join(slot_dir_filename(old_slot));
        let dst = disabled.join(disabled_dir_filename(name));
        std::fs::rename(&src, &dst).map_err(|_| "Could not disable that mod.".to_string())?;
        for c in 0..entries[idx].chunks {
            let c_src = addons.join(slot_chunk_filename(old_slot, c));
            let c_dst = disabled.join(disabled_chunk_filename(name, c));
            if c_src.is_file() {
                std::fs::rename(&c_src, &c_dst)
                    .map_err(|_| "Could not disable VPK chunks.".to_string())?;
            }
        }
        entries[idx].enabled = false;
        entries[idx].slot = None;
    }

    reslot_enabled(game_dir, &mut entries)?;
    save_manifest(game_dir, &entries)
}

pub fn reorder_vpk_mods(game_dir: &Path, names: &[String]) -> Result<(), String> {
    let mut entries = load_and_sync_manifest(game_dir);
    let mut reordered = Vec::with_capacity(entries.len());
    for wanted in names {
        if let Some(pos) = entries.iter().position(|e| &e.name == wanted) {
            reordered.push(entries.remove(pos));
        }
    }
    reordered.extend(entries);
    reslot_enabled(game_dir, &mut reordered)?;
    save_manifest(game_dir, &reordered)
}

pub fn remove_vpk_mod(game_dir: &Path, name: &str) -> Result<(), String> {
    let addons = addons_dir(game_dir);
    let disabled = disabled_dir(game_dir);
    let mut entries = load_and_sync_manifest(game_dir);
    let Some(pos) = entries.iter().position(|e| e.name == name) else {
        return Ok(());
    };
    let removed = entries.remove(pos);
    if removed.enabled {
        if let Some(slot) = removed.slot {
            let _ = std::fs::remove_file(addons.join(slot_dir_filename(slot)));
            for c in 0..removed.chunks {
                let _ = std::fs::remove_file(addons.join(slot_chunk_filename(slot, c)));
            }
        }
    } else {
        let _ = std::fs::remove_file(disabled.join(disabled_dir_filename(&removed.name)));
        for c in 0..removed.chunks {
            let _ = std::fs::remove_file(disabled.join(disabled_chunk_filename(&removed.name, c)));
        }
    }
    reslot_enabled(game_dir, &mut entries)?;
    save_manifest(game_dir, &entries)
}

pub fn read_vpk_for_pack(
    game_dir: &Path,
    name: &str,
) -> Result<Option<(Vec<u8>, Vec<Vec<u8>>)>, String> {
    let addons = addons_dir(game_dir);
    let disabled = disabled_dir(game_dir);
    let entries = load_and_sync_manifest(game_dir);
    let Some(entry) = entries.into_iter().find(|e| e.name == name) else {
        return Ok(None);
    };
    let (dir_path, chunk_paths): (PathBuf, Vec<PathBuf>) = if entry.enabled {
        let Some(slot) = entry.slot else {
            return Ok(None);
        };
        (
            addons.join(slot_dir_filename(slot)),
            (0..entry.chunks)
                .map(|c| addons.join(slot_chunk_filename(slot, c)))
                .collect(),
        )
    } else {
        (
            disabled.join(disabled_dir_filename(&entry.name)),
            (0..entry.chunks)
                .map(|c| disabled.join(disabled_chunk_filename(&entry.name, c)))
                .collect(),
        )
    };
    if !dir_path.is_file() {
        return Ok(None);
    }
    let dir_bytes =
        std::fs::read(&dir_path).map_err(|_| "Could not read VPK for pack.".to_string())?;
    let mut chunks = Vec::with_capacity(chunk_paths.len());
    for path in chunk_paths {
        if path.is_file() {
            chunks.push(
                std::fs::read(&path).map_err(|_| "Could not read VPK chunk for pack.".to_string())?,
            );
        }
    }
    Ok(Some((dir_bytes, chunks)))
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|_| "Could not write file.".to_string())?;
    }
    let fname = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = dest.with_file_name(format!(".{fname}.tmp"));
    std::fs::write(&tmp, bytes).map_err(|_| "Could not write file.".to_string())?;
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(&tmp, dest).map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        "Could not write file.".to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOCK_GI: &str = "\
GameInfo
{
    game \"citadel\"
    FileSystem
    {
        SearchPaths
        {
            Game_Language \"citadel_*LANGUAGE*\"
            Game_LowViolence \"citadel_lv\"
            Game \"citadel\"
            Game \"core\"
        }
    }
}
";

    #[test]
    fn gameinfo_patch_unpatch_and_update_removal_detection() {
        let root = tempfile::tempdir().unwrap();
        let citadel = games::deadlock_citadel_dir(root.path());
        std::fs::create_dir_all(&citadel).unwrap();
        let gi = games::deadlock_gameinfo(root.path());
        std::fs::write(&gi, STOCK_GI).unwrap();

        assert_eq!(patch_state(root.path()), PatchState::Off);
        enable_patch(root.path()).unwrap();
        assert_eq!(patch_state(root.path()), PatchState::On);
        let patched = std::fs::read_to_string(&gi).unwrap();
        assert!(patched.contains("Game \"citadel/addons\""));
        assert!(patched.contains("Mod \"citadel\""));
        assert!(patched.contains("Write \"citadel\""));
        assert!(patched.contains("Game_Language \"citadel_*LANGUAGE*\""));

        // Simulate Steam game update overwriting gameinfo.gi back to stock
        std::fs::write(&gi, STOCK_GI).unwrap();
        assert_eq!(patch_state(root.path()), PatchState::RemovedByUpdate);

        // Re-enable and then cleanly disable
        enable_patch(root.path()).unwrap();
        assert_eq!(patch_state(root.path()), PatchState::On);
        disable_patch(root.path()).unwrap();
        assert_eq!(patch_state(root.path()), PatchState::Off);
        let clean = std::fs::read_to_string(&gi).unwrap();
        assert!(!clean.contains("citadel/addons"));
        assert!(clean.contains("Game \"citadel\""));
    }

    #[test]
    fn vpk_install_reorder_toggle_pack_and_remove() {
        let root = tempfile::tempdir().unwrap();
        let addons = addons_dir(root.path());

        install_vpk_mod(root.path(), "HazeSkin", b"haze-dir", &[b"haze-chunk0"]).unwrap();
        install_vpk_mod(root.path(), "MinimalHUD", b"hud-dir", &[]).unwrap();

        let listed = list_vpk_mods(root.path());
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].name, "HazeSkin");
        assert_eq!(listed[0].slot, Some(1));
        assert_eq!(listed[1].name, "MinimalHUD");
        assert_eq!(listed[1].slot, Some(2));
        assert_eq!(std::fs::read(addons.join("pak01_dir.vpk")).unwrap(), b"haze-dir");
        assert_eq!(std::fs::read(addons.join("pak01_000.vpk")).unwrap(), b"haze-chunk0");
        assert_eq!(std::fs::read(addons.join("pak02_dir.vpk")).unwrap(), b"hud-dir");

        // Reorder swaps slots cleanly without clobbering
        reorder_vpk_mods(root.path(), &["MinimalHUD".into(), "HazeSkin".into()]).unwrap();
        assert_eq!(std::fs::read(addons.join("pak01_dir.vpk")).unwrap(), b"hud-dir");
        assert_eq!(std::fs::read(addons.join("pak02_dir.vpk")).unwrap(), b"haze-dir");
        assert_eq!(std::fs::read(addons.join("pak02_000.vpk")).unwrap(), b"haze-chunk0");

        // Disable MinimalHUD -> HazeSkin compacts down to pak01
        set_vpk_enabled(root.path(), "MinimalHUD", false).unwrap();
        assert_eq!(std::fs::read(addons.join("pak01_dir.vpk")).unwrap(), b"haze-dir");
        assert!(!addons.join("pak02_dir.vpk").exists());

        // Pack read works for disabled & enabled mods
        let (hud_bytes, hud_chunks) = read_vpk_for_pack(root.path(), "MinimalHUD")
            .unwrap()
            .unwrap();
        assert_eq!(hud_bytes, b"hud-dir");
        assert!(hud_chunks.is_empty());

        // Re-enable MinimalHUD and remove HazeSkin
        set_vpk_enabled(root.path(), "MinimalHUD", true).unwrap();
        remove_vpk_mod(root.path(), "HazeSkin").unwrap();
        let after = list_vpk_mods(root.path());
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "MinimalHUD");
        assert_eq!(after[0].slot, Some(1));
        assert_eq!(std::fs::read(addons.join("pak01_dir.vpk")).unwrap(), b"hud-dir");
    }

    fn build_minimal_vpk_v2(entries: &[(&str, &str, &str)]) -> Vec<u8> {
        let mut tree = Vec::new();
        for (ext, dir, file) in entries {
            tree.extend_from_slice(ext.as_bytes());
            tree.push(0);
            tree.extend_from_slice(dir.as_bytes());
            tree.push(0);
            tree.extend_from_slice(file.as_bytes());
            tree.push(0);
            tree.extend_from_slice(&[0u8; 16]);
            tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
            tree.push(0); // end of files in dir
            tree.push(0); // end of dirs in ext
        }
        tree.push(0); // end of tree

        let mut buf = Vec::new();
        buf.extend_from_slice(&VPK_SIGNATURE.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        buf.extend_from_slice(&[0u8; 16]); // v2 extended header
        buf.extend_from_slice(&tree);
        buf
    }

    #[test]
    fn vpk_tree_infers_hero_name_and_supports_rename() {
        let root = tempfile::tempdir().unwrap();
        let addons = addons_dir(root.path());
        std::fs::create_dir_all(&addons).unwrap();

        let vpk_bytes = build_minimal_vpk_v2(&[(
            "vmdl_c",
            "models/heroes_staging/hornet",
            "hornet_body",
        )]);
        std::fs::write(addons.join("pak01_dir.vpk"), &vpk_bytes).unwrap();

        let listed = list_vpk_mods(root.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Vindicta Skin");
        assert_eq!(listed[0].slot, Some(1));
        assert_eq!(
            listed[0].contents,
            vec!["models/heroes_staging/hornet/hornet_body.vmdl_c".to_string()]
        );

        let renamed = rename_vpk_mod(root.path(), "Vindicta Skin", "Cyberpunk Vindicta").unwrap();
        assert_eq!(renamed, "Cyberpunk Vindicta");
        assert_eq!(list_vpk_mods(root.path())[0].name, "Cyberpunk Vindicta");

        // Disable and rename again -> disabled file should follow the new name
        set_vpk_enabled(root.path(), "Cyberpunk Vindicta", false).unwrap();
        rename_vpk_mod(root.path(), "Cyberpunk Vindicta", "Neon Vindicta").unwrap();
        assert!(disabled_dir(root.path()).join("Neon Vindicta.vpk").is_file());
        set_vpk_enabled(root.path(), "Neon Vindicta", true).unwrap();
        assert_eq!(list_vpk_mods(root.path())[0].name, "Neon Vindicta");
    }
}
