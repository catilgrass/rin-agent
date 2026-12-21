//! Window size and interface scale stored in the config directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::config_dir;

/// File name of the persisted UI state inside the config directory.
pub const UI_STATE_FILE: &str = "ui.yaml";
/// Default window width in logical pixels.
pub const WINDOW_DEFAULT_WIDTH: f32 = 400.;
/// Default window height in logical pixels.
pub const WINDOW_DEFAULT_HEIGHT: f32 = 400.;
/// Smallest accepted window width in logical pixels.
pub const WINDOW_MIN_WIDTH: f32 = 360.;
/// Smallest accepted window height in logical pixels.
pub const WINDOW_MIN_HEIGHT: f32 = 320.;
/// Default interface scale.
pub const ZOOM_DEFAULT: f32 = 1.;
/// Smallest accepted interface scale.
pub const ZOOM_MIN: f32 = 0.5;
/// Largest accepted interface scale.
pub const ZOOM_MAX: f32 = 3.;

/// Last window size and interface scale persisted across restarts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    /// Window width in logical pixels.
    pub width: f32,
    /// Window height in logical pixels.
    pub height: f32,
    /// Interface scale factor.
    pub zoom: f32,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            width: WINDOW_DEFAULT_WIDTH,
            height: WINDOW_DEFAULT_HEIGHT,
            zoom: ZOOM_DEFAULT,
        }
    }
}

impl UiState {
    /// Clamps invalid or out-of-range values to usable bounds.
    #[must_use]
    pub fn normalized(self) -> Self {
        Self {
            width: finite_positive(self.width, WINDOW_DEFAULT_WIDTH).max(WINDOW_MIN_WIDTH),
            height: finite_positive(self.height, WINDOW_DEFAULT_HEIGHT).max(WINDOW_MIN_HEIGHT),
            zoom: finite_positive(self.zoom, ZOOM_DEFAULT).clamp(ZOOM_MIN, ZOOM_MAX),
        }
    }
}

/// Returns the persisted UI state path inside the config directory.
#[must_use]
pub fn ui_state_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(UI_STATE_FILE))
}

/// Loads the persisted window size and zoom.
///
/// A missing config directory or file yields the default state.
///
/// # Errors
///
/// Returns an error message when the file exists but cannot be read or the
/// YAML is invalid.
pub fn load_ui_state() -> Result<UiState, String> {
    let Some(path) = ui_state_path() else {
        return Ok(UiState::default());
    };
    load_ui_state_at(&path)
}

/// Saves the window size and zoom.
///
/// # Errors
///
/// Returns an error message when the config directory is unknown, the state
/// cannot be encoded or the file cannot be written.
pub fn save_ui_state(state: &UiState) -> Result<(), String> {
    let Some(path) = ui_state_path() else {
        return Err("Cannot determine the config directory".to_string());
    };
    save_ui_state_at(&path, state)
}

fn finite_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0. {
        value
    } else {
        fallback
    }
}

fn load_ui_state_at(path: &Path) -> Result<UiState, String> {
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

fn save_ui_state_at(path: &Path, state: &UiState) -> Result<(), String> {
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
    fs::write(path, text)
        .map_err(|error| format!("cannot write UI state at `{}`: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{UiState, load_ui_state_at, save_ui_state_at};
    use tempfile::tempdir;

    #[test]
    fn round_trips_the_ui_state() {
        let root = tempdir().expect("temp dir");
        let path = root.path().join("rin").join("ui.yaml");
        let state = UiState {
            width: 1280.,
            height: 720.,
            zoom: 1.25,
        };
        save_ui_state_at(&path, &state).expect("saves state");
        assert_eq!(load_ui_state_at(&path).expect("loads state"), state);
        assert_eq!(
            load_ui_state_at(&root.path().join("missing.yaml")).expect("loads missing"),
            UiState::default()
        );
    }

    #[test]
    fn normalizes_invalid_values() {
        let state = UiState {
            width: f32::NAN,
            height: 0.,
            zoom: 99.,
        }
        .normalized();
        assert_eq!(
            state,
            UiState {
                width: 400.,
                height: 400.,
                zoom: 3.,
            }
        );
        let state = UiState {
            width: 100.,
            height: 100.,
            zoom: -1.,
        }
        .normalized();
        assert_eq!(
            state,
            UiState {
                width: 360.,
                height: 320.,
                zoom: 1.,
            }
        );
    }
}
