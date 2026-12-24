//! Persisted UI state storage in the config directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rin_core::ui_state::{UI_STATE_FILE, UiState};

use super::Storage;
use super::atomic::write_atomic;

/// Loads the persisted UI state from backend storage.
pub fn load(storage: &Storage) -> Result<UiState, String> {
    let Some(path) = ui_state_path(storage) else {
        return Ok(UiState::default());
    };
    load_at(&path)
}

/// Saves the persisted UI state to backend storage.
pub fn save(storage: &Storage, state: &UiState) -> Result<(), String> {
    let Some(path) = ui_state_path(storage) else {
        return Err("Cannot determine the config directory".to_string());
    };
    save_at(&path, state)
}

fn ui_state_path(storage: &Storage) -> Option<PathBuf> {
    storage.config_dir().map(|dir| dir.join(UI_STATE_FILE))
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
    write_atomic(path, text.as_bytes())
        .map_err(|error| format!("cannot write UI state at `{}`: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{load_at, save_at};
    use rin_core::ui_state::{ThemePreference, UiState};
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn round_trips_the_ui_state() {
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
            theme: ThemePreference::Light,
            last_session: Some(PathBuf::from("sessions").join("sample.md")),
        };
        save_at(&path, &state).expect("saves state");
        assert_eq!(load_at(&path).expect("loads state"), state);
        let windows = UiState {
            last_session: Some(PathBuf::from(r"C:\Users\rin\.rin\sessions\sample.md")),
            ..state
        };
        save_at(&path, &windows).expect("saves state");
        assert_eq!(load_at(&path).expect("loads state"), windows);
        assert_eq!(
            load_at(&root.path().join("missing.yaml")).expect("loads missing"),
            UiState::default()
        );
    }

    #[test]
    fn loads_a_state_file_without_a_session() {
        let root = tempdir().expect("temp dir");
        let path = root.path().join("ui.yaml");
        std::fs::write(&path, "width: 900.0\nheight: 600.0\nzoom: 1.0\n").expect("writes file");
        assert_eq!(
            load_at(&path).expect("loads state"),
            UiState {
                width: 900.,
                height: 600.,
                zoom: 1.,
                ..UiState::default()
            }
        );
    }
}
