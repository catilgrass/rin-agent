//! Local persistence of frontend window state on this device.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rin_core::{UI_STATE_FILE, UiState};

/// Loads UI state saved on this device, or the defaults when absent.
#[must_use]
pub fn load() -> UiState {
    let Some(path) = state_path() else {
        eprintln!("rin: cannot determine the config directory for UI state");
        return UiState::default();
    };
    load_at(&path).unwrap_or_else(|error| {
        eprintln!("rin: cannot load UI state: {error}");
        UiState::default()
    })
}

/// Saves UI state for this device, replacing the previous file atomically.
pub fn save(state: &UiState) {
    let Some(path) = state_path() else {
        eprintln!("rin: cannot determine the config directory for UI state");
        return;
    };
    if let Err(error) = save_at(&path, state) {
        eprintln!("rin: cannot save UI state: {error}");
    }
}

fn state_path() -> Option<PathBuf> {
    rin_core::config_dir().map(|directory| directory.join(UI_STATE_FILE))
}

/// Writes one attachment preview into this device's preview cache.
///
/// # Errors
///
/// Returns a message when the config directory is unknown or writing fails.
pub fn save_preview(backend_path: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let directory = rin_core::config_dir()
        .ok_or_else(|| "Cannot determine the config directory".to_string())?
        .join("previews");
    write_preview_in(&directory, backend_path, bytes)
}

fn write_preview_in(directory: &Path, backend_path: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(directory).map_err(|error| {
        format!(
            "cannot create preview cache directory `{}`: {error}",
            directory.display()
        )
    })?;
    let path = directory.join(preview_file_name(backend_path));
    fs::write(&path, bytes)
        .map_err(|error| format!("cannot write preview `{}`: {error}", path.display()))?;
    Ok(path)
}

fn preview_file_name(backend_path: &str) -> String {
    let name = backend_path.rsplit(['/', '\\']).next().unwrap_or_default();
    let sanitized: String = name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
        .take(96)
        .collect();
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        "preview".to_string()
    } else {
        sanitized
    }
}

fn load_at(path: &Path) -> Result<UiState, String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(UiState::default()),
        Ok(text) => {
            let state: UiState = serde_yaml::from_str(&text)
                .map_err(|error| format!("invalid UI state at `{}`: {error}", path.display()))?;
            Ok(state.normalized())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(UiState::default()),
        Err(error) => Err(format!(
            "cannot read UI state at `{}`: {error}",
            path.display()
        )),
    }
}

fn save_at(path: &Path, state: &UiState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "cannot create config directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    let text = serde_yaml::to_string(&state.normalized())
        .map_err(|error| format!("cannot encode UI state: {error}"))?;
    let name: &OsStr = path
        .file_name()
        .ok_or_else(|| format!("`{}` has no file name", path.display()))?;
    let mut temporary_name = name.to_os_string();
    temporary_name.push(".rin-writing");
    let temporary = path.with_file_name(temporary_name);
    fs::write(&temporary, text.as_bytes()).map_err(|error| {
        format!(
            "cannot write UI state at `{}`: {error}",
            temporary.display()
        )
    })?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(format!(
            "cannot replace UI state at `{}`: {error}",
            path.display()
        ));
    }
    Ok(())
}

/// Returns whether this process should show the install prompt in a new window.
#[must_use]
pub fn take_install_prompt() -> bool {
    static SHOWN: AtomicBool = AtomicBool::new(false);
    if SHOWN.load(Ordering::Acquire) || !install_prompt_needed() {
        return false;
    }
    SHOWN
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Returns whether the GUI should show the install prompt for this executable.
#[must_use]
pub fn install_prompt_needed() -> bool {
    let Some(marker) = rin_core::install_marker_path() else {
        return false;
    };
    let Ok(current) = std::env::current_exe() else {
        return false;
    };
    let text = fs::read_to_string(&marker).ok();
    install_prompt_needed_for(text.as_deref(), &current)
}

/// Records that the user asked not to see the install prompt again.
pub fn dismiss_install_prompt() {
    let Some(path) = rin_core::install_marker_path() else {
        eprintln!("rin: cannot determine the install marker directory");
        return;
    };
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        eprintln!("rin: cannot create install marker directory: {error}");
        return;
    }
    if let Err(error) = fs::write(&path, format!("{}\n", rin_core::INSTALL_DISMISSED)) {
        eprintln!("rin: cannot write install marker: {error}");
    }
}

fn install_prompt_needed_for(marker: Option<&str>, current_exe: &Path) -> bool {
    let Some(text) = marker else {
        return true;
    };
    let text = text.trim();
    if text == rin_core::INSTALL_DISMISSED {
        return false;
    }
    !same_executable_path(Path::new(text), current_exe)
}

fn same_executable_path(first: &Path, second: &Path) -> bool {
    let first = fs::canonicalize(first).unwrap_or_else(|_| first.to_path_buf());
    let second = fs::canonicalize(second).unwrap_or_else(|_| second.to_path_buf());
    normalize_path(&first) == normalize_path(&second)
}

#[cfg(windows)]
fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

#[cfg(not(windows))]
fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::{install_prompt_needed_for, load_at, preview_file_name, save_at, write_preview_in};
    use rin_core::{ThemePreference, UiState};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn prompts_until_the_marker_names_this_executable_or_is_dismissed() {
        let current = std::path::Path::new("/usr/bin/rin");
        assert!(install_prompt_needed_for(None, current));
        assert!(!install_prompt_needed_for(Some("/usr/bin/rin\n"), current));
        assert!(install_prompt_needed_for(Some("/tmp/rin"), current));
        assert!(!install_prompt_needed_for(
            Some("don-not-remind-me-again\n"),
            current
        ));
    }

    #[test]
    fn round_trips_local_ui_state() {
        let root = tempdir().expect("temp dir");
        let path = root.path().join("rin").join("ui.yaml");
        let state = UiState {
            width: 1280.,
            height: 720.,
            window_x: Some(12.5),
            window_y: Some(-8.),
            window_display: Some("display-uuid".to_string()),
            window_maximized: true,
            window_minimized: false,
            zoom: 1.25,
            text_width_percent: 72.,
            title_bar_pinned: true,
            theme: ThemePreference::Light,
            ..UiState::default()
        };
        save_at(&path, &state).expect("saves state");
        assert_eq!(load_at(&path).expect("loads state"), state);
    }

    #[test]
    fn loads_missing_or_empty_files_as_defaults() {
        let root = tempdir().expect("temp dir");
        assert_eq!(
            load_at(&root.path().join("missing.yaml")).expect("loads missing"),
            UiState::default()
        );
        let empty = root.path().join("empty.yaml");
        fs::write(&empty, "  \n").expect("writes empty");
        assert_eq!(load_at(&empty).expect("loads empty"), UiState::default());
    }

    #[test]
    fn rejects_invalid_ui_state_instead_of_overwriting_it_silently() {
        let root = tempdir().expect("temp dir");
        let path = root.path().join("broken.yaml");
        fs::write(&path, "width: not-a-number\n").expect("writes broken");
        assert!(load_at(&path).is_err());
    }

    #[test]
    fn caches_attachment_previews_under_sanitized_names() {
        let root = tempdir().expect("temp dir");
        let directory = root.path().join("previews");
        let cached = write_preview_in(&directory, "D:\\rin\\.rin\\cas\\ab\\digest.png", b"img")
            .expect("caches preview");
        assert_eq!(cached, directory.join("digest.png"));
        assert_eq!(fs::read(&cached).expect("reads preview"), b"img");
        assert_eq!(preview_file_name(".."), "preview");
        assert_eq!(preview_file_name("cache/photo 1.PNG"), "photo1.PNG");
    }
}
