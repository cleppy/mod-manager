use std::path::{Path, PathBuf};

#[cfg(test)]
pub const DARKTIDE_APP_ID: u32 = 1_361_210;
#[cfg(test)]
pub const DARKTIDE_DIR_NAME: &str = "Warhammer 40,000 DARKTIDE";

pub struct Library {
    pub path: PathBuf,
    #[allow(dead_code)]
    pub apps: Vec<u32>,
}

#[cfg(any(not(windows), test))]
pub enum Platform {
    #[cfg_attr(not(test), allow(dead_code))]
    Windows,
    Linux,
}

// shortcut: new libraryfolders.vdf only (path + apps), upgrade if a library has no apps block
pub fn parse_library_folders(vdf: &str) -> Vec<Library> {
    let tokens = tokenize(vdf);
    let mut i = 0;
    if matches!(tokens.first(), Some(Token::Str(_))) {
        i = 1;
    }
    let Some(Node::Map(entries)) = parse_node(&tokens, &mut i) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter_map(|(_, node)| library_from_node(node))
        .collect()
}

#[cfg(test)]
pub fn darktide_dirs(libraries: &[Library]) -> Vec<PathBuf> {
    dirs_for_folder(libraries, DARKTIDE_DIR_NAME)
}

pub fn dirs_for_folder(libraries: &[Library], folder: &str) -> Vec<PathBuf> {
    libraries
        .iter()
        .filter_map(|lib| resolve_game_dir(&lib.path, folder))
        .filter(|path| path.is_dir())
        .collect()
}

#[cfg(test)]
pub fn resolve_darktide_dir(library_path: &Path) -> Option<PathBuf> {
    resolve_game_dir(library_path, DARKTIDE_DIR_NAME)
}

pub fn resolve_game_dir(library_path: &Path, folder: &str) -> Option<PathBuf> {
    let common = library_path.join("steamapps").join("common");
    for entry in std::fs::read_dir(common).ok()?.flatten() {
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_dir && entry.file_name().eq_ignore_ascii_case(folder) {
            return Some(entry.path());
        }
    }
    None
}

#[cfg(any(not(windows), test))]
pub fn steam_roots_from_home(home: &Path, platform: Platform) -> Vec<PathBuf> {
    match platform {
        Platform::Linux => vec![
            home.join(".steam").join("steam"),
            home.join(".local").join("share").join("Steam"),
            home.join(".var")
                .join("app")
                .join("com.valvesoftware.Steam")
                .join("data")
                .join("Steam"),
            home.join(".var")
                .join("app")
                .join("com.valvesoftware.Steam")
                .join(".local")
                .join("share")
                .join("Steam"),
        ],
        Platform::Windows => Vec::new(),
    }
}

#[cfg(any(windows, test))]
pub fn steam_roots_windows(registry_steam_path: Option<&Path>) -> Vec<PathBuf> {
    registry_steam_path
        .into_iter()
        .map(Path::to_path_buf)
        .collect()
}

enum Token {
    Str(String),
    LBrace,
    RBrace,
}

enum Node {
    Str(String),
    Map(Vec<(String, Node)>),
}

fn tokenize(vdf: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = vdf;
    while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            rest = &rest[c.len_utf8()..];
            continue;
        }
        match c {
            '{' => {
                tokens.push(Token::LBrace);
                rest = &rest[1..];
            }
            '}' => {
                tokens.push(Token::RBrace);
                rest = &rest[1..];
            }
            '"' => {
                rest = &rest[1..];
                let mut value = String::new();
                while let Some(ch) = rest.chars().next() {
                    rest = &rest[ch.len_utf8()..];
                    if ch == '\\' {
                        if let Some(escaped) = rest.chars().next() {
                            rest = &rest[escaped.len_utf8()..];
                            value.push(escaped);
                        }
                    } else if ch == '"' {
                        break;
                    } else {
                        value.push(ch);
                    }
                }
                tokens.push(Token::Str(value));
            }
            _ => rest = &rest[c.len_utf8()..],
        }
    }
    tokens
}

fn parse_node(tokens: &[Token], i: &mut usize) -> Option<Node> {
    match tokens.get(*i)? {
        Token::Str(value) => {
            let value = value.clone();
            *i += 1;
            Some(Node::Str(value))
        }
        Token::LBrace => {
            *i += 1;
            let mut fields = Vec::new();
            while *i < tokens.len() && !matches!(tokens[*i], Token::RBrace) {
                let Token::Str(key) = &tokens[*i] else {
                    break;
                };
                let key = key.clone();
                *i += 1;
                let value = parse_node(tokens, i)?;
                fields.push((key, value));
            }
            if *i < tokens.len() && matches!(tokens[*i], Token::RBrace) {
                *i += 1;
            }
            Some(Node::Map(fields))
        }
        Token::RBrace => None,
    }
}

fn library_from_node(node: Node) -> Option<Library> {
    let Node::Map(fields) = node else {
        return None;
    };
    let mut path = None;
    let mut apps = Vec::new();
    for (key, value) in fields {
        match (key.as_str(), value) {
            ("path", Node::Str(folder)) => path = Some(PathBuf::from(folder.replace('\\', "/"))),
            ("apps", Node::Map(app_fields)) => {
                for (app_id, _) in app_fields {
                    if let Ok(id) = app_id.parse() {
                        apps.push(id);
                    }
                }
            }
            _ => {}
        }
    }
    path.map(|path| Library { path, apps })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_darktide_library_and_linux_roots() {
        let vdf = r#"
"libraryfolders"
{
  "0"
  {
    "path" "D:\\Steam"
    "apps" { "1361210" "100" "730" "1" }
  }
  "1"
  {
    "path" "/mnt/data/SteamLibrary"
    "apps" { "570" "1" }
  }
}
"#;
        let libs = parse_library_folders(vdf);
        let library = libs[0].path.to_string_lossy();
        assert!(
            !library.contains('\\') && library.split('/').any(|part| part == "Steam"),
            "VDF backslash must be a separator, got {library}"
        );
        assert!(
            darktide_dirs(&libs).is_empty(),
            "a joined path that is not a directory is not a game folder"
        );

        let home = PathBuf::from("/home/ada");
        let roots = steam_roots_from_home(&home, Platform::Linux);
        assert!(roots.iter().any(|p| p.ends_with(".steam/steam") || p.ends_with(".steam\\steam")));
        assert!(roots.iter().any(|p| p.ends_with(".local/share/Steam") || p.ends_with(".local\\share\\Steam")));
        assert!(roots.iter().any(|p| p.ends_with(".var/app/com.valvesoftware.Steam/data/Steam")
            || p.ends_with(r".var\app\com.valvesoftware.Steam\data\Steam")));
        assert!(roots.iter().any(|p| p.ends_with(".var/app/com.valvesoftware.Steam/.local/share/Steam")
            || p.ends_with(r".var\app\com.valvesoftware.Steam\.local\share\Steam")));
        assert_eq!(DARKTIDE_APP_ID, 1_361_210);
        assert_eq!(DARKTIDE_DIR_NAME, "Warhammer 40,000 DARKTIDE");
    }

    #[test]
    fn resolve_darktide_dir_finds_lowercase_folder() {
        let root = std::env::temp_dir().join(format!(
            "darktide-steam-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let game = root
            .join("steamapps")
            .join("common")
            .join("warhammer 40,000 darktide");
        std::fs::create_dir_all(&game).unwrap();
        let _cleanup = RemoveOnDrop(&root);

        let found = resolve_darktide_dir(&root).expect("lowercase Darktide folder");
        assert_eq!(found, game);

        let file_lib = root.join("file-lib");
        let file_common = file_lib.join("steamapps").join("common");
        std::fs::create_dir_all(&file_common).unwrap();
        std::fs::write(
            file_common.join(DARKTIDE_DIR_NAME),
            b"not a directory",
        )
        .unwrap();
        let libs = vec![
            Library {
                path: root.clone(),
                apps: vec![DARKTIDE_APP_ID],
            },
            Library {
                path: file_lib,
                apps: vec![DARKTIDE_APP_ID],
            },
            Library {
                path: PathBuf::from("Z:/no-such-steam"),
                apps: vec![DARKTIDE_APP_ID],
            },
        ];
        assert_eq!(darktide_dirs(&libs), vec![game]);
    }

    #[test]
    fn windows_home_has_no_linux_steam_roots() {
        let roots = steam_roots_from_home(Path::new(r"C:\Users\ada"), Platform::Windows);
        assert!(roots.is_empty());
    }

    #[test]
    fn steam_roots_windows_returns_registry_path() {
        let registry = Path::new(r"D:\Steam");
        assert_eq!(
            steam_roots_windows(Some(registry)),
            vec![PathBuf::from(r"D:\Steam")]
        );
        assert!(steam_roots_windows(None).is_empty());
    }

    struct RemoveOnDrop<'a>(&'a Path);
    impl Drop for RemoveOnDrop<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0);
        }
    }
}
