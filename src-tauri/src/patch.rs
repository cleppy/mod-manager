#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

pub const PATCH_REL: &str = "bundle/9ba626afa44a3aa3.patch_999";
pub const PATCH_MARKER: &str = "9ba626afa44a3aa3.patch_999";

#[derive(Debug, PartialEq, Eq)]
pub enum PatchState {
    On,
    Off,
    RemovedByUpdate,
    Unknown,
}

pub fn patch_state(file_exists: bool, db_has_marker: Option<bool>) -> PatchState {
    match (file_exists, db_has_marker) {
        (_, None) | (false, Some(true)) => PatchState::Unknown,
        (true, Some(true)) => PatchState::On,
        (false, Some(false)) => PatchState::Off,
        (true, Some(false)) => PatchState::RemovedByUpdate,
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
pub struct PatchCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

#[cfg(any(windows, test))]
pub fn windows_enable_command(game_dir: &Path) -> PatchCommand {
    PatchCommand {
        program: game_dir.join("tools").join("dtkit-patch.exe"),
        args: vec!["--patch".to_string(), r".\bundle".to_string()],
        cwd: game_dir.to_path_buf(),
    }
}

#[cfg(any(windows, test))]
pub fn windows_disable_command(game_dir: &Path) -> PatchCommand {
    PatchCommand {
        program: game_dir.join("tools").join("dtkit-patch.exe"),
        args: vec!["--unpatch".to_string(), r".\bundle".to_string()],
        cwd: game_dir.to_path_buf(),
    }
}

pub fn should_enable(state: PatchState) -> bool {
    matches!(state, PatchState::Off | PatchState::RemovedByUpdate)
}

pub fn should_disable(state: PatchState) -> bool {
    matches!(state, PatchState::On)
}

#[cfg(any(not(windows), test))]
#[derive(Debug, PartialEq, Eq)]
pub struct PinnedBinary {
    pub url: &'static str,
    pub sha256: &'static str,
}

#[cfg(any(not(windows), test))]
pub fn linux_patcher() -> PinnedBinary {
    PinnedBinary {
        url: "https://github.com/manshanko/dtkit-patch/releases/download/0.1.8/dtkit-patch-0.1.8-x86_64-unknown-linux-musl.tar.gz",
        sha256: "19a9443b09dc6009a3c3241c0cbc23ad2e84fa8a177406ccbe7980f606247b98",
    }
}

pub fn database_has_marker(bytes: &[u8]) -> bool {
    let marker = PATCH_MARKER.as_bytes();
    bytes.windows(marker.len()).any(|window| window == marker)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn unknown_database_is_not_on() {
        assert_eq!(patch_state(true, None), PatchState::Unknown);
        assert_eq!(patch_state(false, Some(false)), PatchState::Off);
        assert_eq!(patch_state(true, Some(true)), PatchState::On);
        assert_eq!(patch_state(true, Some(false)), PatchState::RemovedByUpdate);
        assert!(!should_enable(PatchState::Unknown));
        assert!(!should_enable(PatchState::On));
        assert!(should_enable(PatchState::Off));
        assert!(should_enable(PatchState::RemovedByUpdate));
        let game = PathBuf::from(r"D:\Games\Warhammer 40,000 DARKTIDE");
        let cmd = windows_enable_command(&game);
        assert_eq!(cmd.program, game.join("tools").join("dtkit-patch.exe"));
        assert_eq!(cmd.args, vec!["--patch".to_string(), r".\bundle".to_string()]);
        assert!(!cmd.args.iter().any(|arg| arg == "--toggle"));
        assert_eq!(cmd.cwd, game);
        let off = windows_disable_command(&game);
        assert_eq!(
            off.args,
            vec!["--unpatch".to_string(), r".\bundle".to_string()]
        );
        assert!(!off.args.iter().any(|arg| arg == "--toggle"));
        let pinned = linux_patcher();
        assert!(pinned.url.contains("dtkit-patch") && pinned.url.contains("linux"));
        assert_eq!(pinned.sha256.len(), 64);
    }

    #[test]
    fn disable_only_when_on() {
        assert!(should_disable(PatchState::On));
        assert!(!should_disable(PatchState::Off));
        assert!(!should_disable(PatchState::RemovedByUpdate));
        assert!(!should_disable(PatchState::Unknown));
    }

    #[test]
    fn unreadable_database_is_unknown_even_without_the_file() {
        assert_eq!(patch_state(false, None), PatchState::Unknown);
    }

    #[test]
    fn marker_without_file_is_not_on() {
        assert_eq!(patch_state(false, Some(true)), PatchState::Unknown);
    }

    #[test]
    fn marker_is_a_byte_search() {
        assert!(database_has_marker(PATCH_MARKER.as_bytes()));
        let mut wrapped = b"prefix-".to_vec();
        wrapped.extend_from_slice(PATCH_MARKER.as_bytes());
        wrapped.extend_from_slice(b"-suffix");
        assert!(database_has_marker(&wrapped));
        assert!(!database_has_marker(b""));
        assert!(!database_has_marker(b"9ba626afa44a3aa3.patch_99"));
        assert!(!database_has_marker(b"no marker here"));
    }

    #[test]
    fn linux_patcher_pins_the_musl_release() {
        let pinned = linux_patcher();
        assert_eq!(
            pinned.url,
            "https://github.com/manshanko/dtkit-patch/releases/download/0.1.8/dtkit-patch-0.1.8-x86_64-unknown-linux-musl.tar.gz"
        );
        assert_eq!(
            pinned.sha256,
            "19a9443b09dc6009a3c3241c0cbc23ad2e84fa8a177406ccbe7980f606247b98"
        );
        assert!(pinned.sha256.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
