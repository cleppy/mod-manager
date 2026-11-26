pub const APPLICATION_NAME: &str = "mod-manager";

#[derive(Debug, PartialEq, Eq)]
pub struct NxmLink {
    pub game: String,
    pub mod_id: u64,
    pub file_id: u64,
    pub key: String,
    pub expires: u64,
    pub user_id: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NxmError {
    NotDarktide,
    WrongUser,
    Malformed,
}

#[cfg(test)]
pub fn parse_nxm(input: &str) -> Result<NxmLink, NxmError> {
    parse_nxm_for_games(input, &[])
}

pub fn parse_nxm_for_games(
    input: &str,
    games: &[crate::games::GameProfile],
) -> Result<NxmLink, NxmError> {
    let rest = input.strip_prefix("nxm://").ok_or(NxmError::Malformed)?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut parts = path.split('/');
    let game = parts
        .next()
        .filter(|part| !part.is_empty())
        .ok_or(NxmError::Malformed)?;
    if crate::games::from_nexus_domain(game, games).is_none() {
        return Err(NxmError::NotDarktide);
    }
    let mod_label = parts.next();
    let mod_id = parts.next();
    let file_label = parts.next();
    let file_id = parts.next();
    if mod_label != Some("mods") || file_label != Some("files") || parts.next().is_some() {
        return Err(NxmError::Malformed);
    }
    let mod_id = mod_id
        .ok_or(NxmError::Malformed)?
        .parse()
        .map_err(|_| NxmError::Malformed)?;
    let file_id = file_id
        .ok_or(NxmError::Malformed)?
        .parse()
        .map_err(|_| NxmError::Malformed)?;
    let key = query_value(query, "key")
        .filter(|value| !value.is_empty())
        .ok_or(NxmError::Malformed)?
        .to_string();
    let expires = query_value(query, "expires")
        .filter(|value| !value.is_empty())
        .ok_or(NxmError::Malformed)?
        .parse()
        .map_err(|_| NxmError::Malformed)?;
    let user_id = match query_value(query, "user_id") {
        Some(raw) => Some(raw.parse().map_err(|_| NxmError::Malformed)?),
        None => None,
    };
    Ok(NxmLink {
        game: game.to_string(),
        mod_id,
        file_id,
        key,
        expires,
        user_id,
    })
}

pub fn check_user(link: &NxmLink, account_user_id: u64) -> Result<(), NxmError> {
    match link.user_id {
        Some(id) if id != account_user_id => Err(NxmError::WrongUser),
        _ => Ok(()),
    }
}

#[cfg(test)]
pub fn decide_nxm(input: &str, account_user_id: u64) -> Result<NxmLink, NxmError> {
    decide_nxm_for_games(input, account_user_id, &[])
}

pub fn decide_nxm_for_games(
    input: &str,
    account_user_id: u64,
    games: &[crate::games::GameProfile],
) -> Result<NxmLink, NxmError> {
    let link = parse_nxm_for_games(input, games)?;
    check_user(&link, account_user_id)?;
    Ok(link)
}

pub fn download_link_path(link: &NxmLink) -> String {
    format!(
        "/v1/games/{}/mods/{}/files/{}/download_link.json?key={}&expires={}",
        link.game, link.mod_id, link.file_id, link.key, link.expires
    )
}

pub fn nexus_headers(version: &str) -> Vec<(String, String)> {
    vec![
        ("Application-Name".into(), APPLICATION_NAME.into()),
        ("Application-Version".into(), version.into()),
    ]
}

pub fn update_page_url(game: &str, mod_id: u64) -> String {
    update_page_url_for_games(game, mod_id, &[])
}

pub fn update_page_url_for_games(
    game: &str,
    mod_id: u64,
    games: &[crate::games::GameProfile],
) -> String {
    let domain =
        crate::games::nexus_domain(game, games).unwrap_or_else(|| "warhammer40kdarktide".into());
    format!("https://www.nexusmods.com/{domain}/mods/{mod_id}?tab=files")
}

#[cfg(test)]
pub fn files_api_path(game: &str, mod_id: u64) -> String {
    files_api_path_for_games(game, mod_id, &[])
}

pub fn files_api_path_for_games(
    game: &str,
    mod_id: u64,
    games: &[crate::games::GameProfile],
) -> String {
    let domain =
        crate::games::nexus_domain(game, games).unwrap_or_else(|| "warhammer40kdarktide".into());
    format!("/v1/games/{domain}/mods/{mod_id}/files.json")
}

pub fn remote_is_newer(stored: &str, files_json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(files_json) else {
        return false;
    };
    let Some(files) = value.get("files").and_then(|item| item.as_array()) else {
        return false;
    };
    let remote = primary_version(files).or_else(|| newest_version(files));
    remote.is_some_and(|remote| version_is_newer(stored, &remote))
}

pub fn version_is_newer(stored: &str, remote: &str) -> bool {
    let stored_parts = version_parts(stored);
    let remote_parts = version_parts(remote);
    if stored_parts.is_empty() || remote_parts.is_empty() {
        return false;
    }
    let len = stored_parts.len().max(remote_parts.len());
    for index in 0..len {
        let left = stored_parts.get(index).copied().unwrap_or(0);
        let right = remote_parts.get(index).copied().unwrap_or(0);
        if right > left {
            return true;
        }
        if right < left {
            return false;
        }
    }
    false
}

fn file_version(file: &serde_json::Value) -> Option<String> {
    for key in ["mod_version", "version"] {
        if let Some(text) = file.get(key).and_then(|item| item.as_str()) {
            if !text.trim().is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn primary_version(files: &[serde_json::Value]) -> Option<String> {
    files
        .iter()
        .find(|file| file.get("is_primary").and_then(|item| item.as_bool()) == Some(true))
        .and_then(file_version)
}

fn newest_version(files: &[serde_json::Value]) -> Option<String> {
    let mut best: Option<(Vec<u64>, String)> = None;
    for file in files {
        let Some(version) = file_version(file) else {
            continue;
        };
        let parts = version_parts(&version);
        let replace = match &best {
            None => true,
            Some((have, _)) => version_rank(&parts, have) == std::cmp::Ordering::Greater,
        };
        if replace {
            best = Some((parts, version));
        }
    }
    best.map(|(_, version)| version)
}

fn version_rank(parts: &[u64], other: &[u64]) -> std::cmp::Ordering {
    let len = parts.len().max(other.len());
    for index in 0..len {
        let left = parts.get(index).copied().unwrap_or(0);
        let right = other.get(index).copied().unwrap_or(0);
        if left != right {
            return left.cmp(&right);
        }
    }
    std::cmp::Ordering::Equal
}

fn version_parts(text: &str) -> Vec<u64> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let mut parts = Vec::new();
    let mut current = None;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            let slot = current.get_or_insert(0u64);
            *slot = slot
                .saturating_mul(10)
                .saturating_add(u64::from(ch as u8 - b'0'));
        } else if current.is_some() {
            parts.push(current.take().unwrap_or(0));
        } else if !parts.is_empty() && ch != '.' && ch != '-' && ch != '_' {
            break;
        }
    }
    if let Some(last) = current {
        parts.push(last);
    }
    parts
}

pub fn backoff_after_429(status: u16) -> bool {
    status == 429
}

// shortcut: query values are not percent-decoded, upgrade if a real key contains %xx
fn query_value<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_other_game_and_other_user() {
        let link = parse_nxm(
            "nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=1700000000&user_id=99",
        )
        .unwrap();
        assert_eq!(link.mod_id, 12);
        assert_eq!(link.file_id, 34);
        assert!(parse_nxm("nxm://skyrimspecialedition/mods/1/files/2?key=a&expires=1").is_err());
        assert_eq!(check_user(&link, 100).unwrap_err(), NxmError::WrongUser);
        assert!(check_user(&link, 99).is_ok());
        assert!(download_link_path(&link).contains("key=abc"));
        assert!(download_link_path(&link).contains("expires=1700000000"));
        assert!(!download_link_path(&link).contains("api_key"));
        let headers = nexus_headers("0.1.0");
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "Application-Name" && v == "mod-manager")
        );
        assert_eq!(
            update_page_url(crate::games::DARKTIDE, 12),
            "https://www.nexusmods.com/warhammer40kdarktide/mods/12?tab=files"
        );
        assert!(backoff_after_429(429));
        assert!(!backoff_after_429(403));
        assert_eq!(
            decide_nxm(
                "nxm://skyrimspecialedition/mods/1/files/2?key=a&expires=1",
                99
            )
            .unwrap_err(),
            NxmError::NotDarktide
        );
    }

    #[test]
    fn missing_key_or_expires_is_malformed() {
        assert_eq!(
            parse_nxm("nxm://warhammer40kdarktide/mods/12/files/34?expires=1").unwrap_err(),
            NxmError::Malformed
        );
        assert_eq!(
            parse_nxm("nxm://warhammer40kdarktide/mods/12/files/34?key=abc").unwrap_err(),
            NxmError::Malformed
        );
        assert_eq!(
            parse_nxm("nxm://warhammer40kdarktide/mods/12/files/34").unwrap_err(),
            NxmError::Malformed
        );
        assert_eq!(
            parse_nxm("nxm://warhammer40kdarktide/mods/12/files/34?key=&expires=1").unwrap_err(),
            NxmError::Malformed
        );
        assert_eq!(
            parse_nxm("nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=soon")
                .unwrap_err(),
            NxmError::Malformed
        );
        assert_eq!(
            parse_nxm("nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=1&user_id=nope")
                .unwrap_err(),
            NxmError::Malformed
        );
        assert_eq!(parse_nxm("not a link").unwrap_err(), NxmError::Malformed);
        assert_eq!(
            parse_nxm("nxm://skyrimspecialedition/mods/1/files/2?key=a&expires=1").unwrap_err(),
            NxmError::NotDarktide
        );
    }

    #[test]
    fn check_user_allows_missing_user_id() {
        let link =
            parse_nxm("nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=1").unwrap();
        assert_eq!(link.user_id, None);
        assert!(check_user(&link, 99).is_ok());
        assert!(
            decide_nxm(
                "nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=1",
                99
            )
            .is_ok()
        );
    }

    #[test]
    fn decide_nxm_checks_user_after_parse() {
        assert_eq!(
            decide_nxm(
                "nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=1&user_id=99",
                100
            )
            .unwrap_err(),
            NxmError::WrongUser
        );
        let link = decide_nxm(
            "nxm://warhammer40kdarktide/mods/7/files/8?expires=42&user_id=5&key=zz",
            5,
        )
        .unwrap();
        assert_eq!(link.game, "warhammer40kdarktide");
        assert_eq!(link.mod_id, 7);
        assert_eq!(link.file_id, 8);
        assert_eq!(link.key, "zz");
        assert_eq!(link.expires, 42);
        assert_eq!(link.user_id, Some(5));
    }

    #[test]
    fn download_link_path_is_the_files_endpoint() {
        let link = parse_nxm(
            "nxm://warhammer40kdarktide/mods/12/files/34?key=abc&expires=1700000000&user_id=99",
        )
        .unwrap();
        assert_eq!(
            download_link_path(&link),
            "/v1/games/warhammer40kdarktide/mods/12/files/34/download_link.json?key=abc&expires=1700000000"
        );
    }

    #[test]
    fn headers_include_name_and_passed_version() {
        let headers = nexus_headers("0.1.0");
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "Application-Name" && v == APPLICATION_NAME)
        );
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "Application-Version" && v == "0.1.0")
        );
        assert!(
            !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("apikey"))
        );
    }

    #[test]
    fn files_api_compares_versions_and_does_not_download() {
        let path = files_api_path(crate::games::DARKTIDE, 8);
        assert_eq!(path, "/v1/games/warhammer40kdarktide/mods/8/files.json");
        assert!(!path.contains("download"));
        let body = r#"{"files":[{"is_primary":true,"mod_version":"1.4.0","version":"1.4.0","uri":"https://example.invalid/file.zip"}]}"#;
        assert!(remote_is_newer("1.3.0", body));
        assert!(!remote_is_newer("1.4.0", body));
        assert!(!remote_is_newer("1.5.0", body));
        assert!(version_is_newer("1.9", "1.10"));
        assert!(!remote_is_newer("1.0", r#"{"files":[]}"#));
    }

    #[test]
    fn backoff_is_only_429() {
        assert!(backoff_after_429(429));
        assert!(!backoff_after_429(500));
        assert!(!backoff_after_429(200));
        assert!(!backoff_after_429(0));
    }
}
