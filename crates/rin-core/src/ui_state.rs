//! Window size, interface scale, text column width and the last opened session stored in the config directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::atomic::write_atomic;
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
/// Default text column width as a percentage of the window width.
pub const TEXT_WIDTH_DEFAULT: f32 = 100.;
/// Smallest accepted text column width percentage.
pub const TEXT_WIDTH_MIN: f32 = 30.;
/// Largest accepted text column width percentage.
pub const TEXT_WIDTH_MAX: f32 = 100.;

/// Theme preference persisted in the UI state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    /// Follow the operating system light or dark appearance.
    #[default]
    System,
    /// Always use the light appearance.
    Light,
    /// Always use the dark appearance.
    Dark,
}

impl ThemePreference {
    /// Returns the next preference in the toggle cycle.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    /// Resolves this preference to dark or light for the given system appearance.
    #[must_use]
    pub const fn resolve(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

/// Last window size, position, display, maximized/minimized state, interface scale, text column width, theme and opened session persisted across restarts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    /// Window width in logical pixels.
    pub width: f32,
    /// Window height in logical pixels.
    pub height: f32,
    /// Last window horizontal position in logical pixels.
    pub window_x: Option<f32>,
    /// Last window vertical position in logical pixels.
    pub window_y: Option<f32>,
    /// Stable UUID of the display holding the window.
    pub window_display: Option<String>,
    /// Whether the window was maximized.
    pub window_maximized: bool,
    /// Whether the window was minimized.
    pub window_minimized: bool,
    /// Interface scale factor.
    pub zoom: f32,
    /// Text column width as a percentage of the window width.
    pub text_width_percent: f32,
    /// Theme preference, following the system by default.
    pub theme: ThemePreference,
    /// Session file the window showed last.
    pub last_session: Option<PathBuf>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            width: WINDOW_DEFAULT_WIDTH,
            height: WINDOW_DEFAULT_HEIGHT,
            window_x: None,
            window_y: None,
            window_display: None,
            window_maximized: false,
            window_minimized: false,
            zoom: ZOOM_DEFAULT,
            text_width_percent: TEXT_WIDTH_DEFAULT,
            theme: ThemePreference::System,
            last_session: None,
        }
    }
}

impl UiState {
    /// Clamps invalid or out-of-range values to usable bounds.
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            width: finite_positive(self.width, WINDOW_DEFAULT_WIDTH).max(WINDOW_MIN_WIDTH),
            height: finite_positive(self.height, WINDOW_DEFAULT_HEIGHT).max(WINDOW_MIN_HEIGHT),
            window_x: self.window_x.filter(|value| value.is_finite()),
            window_y: self.window_y.filter(|value| value.is_finite()),
            window_display: self
                .window_display
                .clone()
                .filter(|value| !value.is_empty()),
            window_maximized: self.window_maximized,
            window_minimized: self.window_minimized,
            zoom: finite_positive(self.zoom, ZOOM_DEFAULT).clamp(ZOOM_MIN, ZOOM_MAX),
            text_width_percent: finite_positive(self.text_width_percent, TEXT_WIDTH_DEFAULT)
                .clamp(TEXT_WIDTH_MIN, TEXT_WIDTH_MAX),
            theme: self.theme,
            // An empty path carries no session, and keeping it would make the file
            // round-trip to a value the frontend has to filter again.
            last_session: self
                .last_session
                .clone()
                .filter(|path| !path.as_os_str().is_empty()),
        }
    }
}

/// Returns the persisted UI state path inside the config directory.
#[must_use]
pub fn ui_state_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(UI_STATE_FILE))
}

/// Loads the persisted window size, zoom, text column width and last opened session.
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

/// Saves the window size, zoom, text column width and last opened session.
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
    write_atomic(path, text.as_bytes())
        .map_err(|error| format!("cannot write UI state at `{}`: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{ThemePreference, UiState, load_ui_state_at, save_ui_state_at};
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn cycles_and_resolves_theme_preferences() {
        assert_eq!(ThemePreference::default(), ThemePreference::System);
        assert_eq!(ThemePreference::System.next(), ThemePreference::Light);
        assert_eq!(ThemePreference::Light.next(), ThemePreference::Dark);
        assert_eq!(ThemePreference::Dark.next(), ThemePreference::System);
        assert!(ThemePreference::System.resolve(true));
        assert!(!ThemePreference::System.resolve(false));
        assert!(!ThemePreference::Light.resolve(true));
        assert!(ThemePreference::Dark.resolve(false));
    }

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
        save_ui_state_at(&path, &state).expect("saves state");
        assert_eq!(load_ui_state_at(&path).expect("loads state"), state);
        let windows = UiState {
            last_session: Some(PathBuf::from(r"C:\Users\rin\.rin\sessions\sample.md")),
            ..state
        };
        save_ui_state_at(&path, &windows).expect("saves state");
        assert_eq!(load_ui_state_at(&path).expect("loads state"), windows);
        assert_eq!(
            load_ui_state_at(&root.path().join("missing.yaml")).expect("loads missing"),
            UiState::default()
        );
    }

    #[test]
    fn loads_a_state_file_without_a_session() {
        let root = tempdir().expect("temp dir");
        let path = root.path().join("ui.yaml");
        std::fs::write(&path, "width: 900.0\nheight: 600.0\nzoom: 1.0\n").expect("writes file");
        assert_eq!(
            load_ui_state_at(&path).expect("loads state"),
            UiState {
                width: 900.,
                height: 600.,
                zoom: 1.,
                ..UiState::default()
            }
        );
    }

    #[test]
    fn normalizes_invalid_values() {
        let state = UiState {
            width: f32::NAN,
            height: 0.,
            window_x: Some(f32::NAN),
            window_y: Some(f32::INFINITY),
            window_display: Some(String::new()),
            window_maximized: true,
            window_minimized: true,
            zoom: 99.,
            text_width_percent: 200.,
            theme: ThemePreference::Dark,
            last_session: Some(PathBuf::new()),
        }
        .normalized();
        assert_eq!(
            state,
            UiState {
                width: 400.,
                height: 400.,
                window_x: None,
                window_y: None,
                window_display: None,
                window_maximized: true,
                window_minimized: true,
                zoom: 3.,
                text_width_percent: 100.,
                theme: ThemePreference::Dark,
                last_session: None,
            }
        );
        let state = UiState {
            width: 100.,
            height: 100.,
            zoom: -1.,
            text_width_percent: 10.,
            theme: ThemePreference::System,
            last_session: None,
            ..UiState::default()
        }
        .normalized();
        assert_eq!(
            state,
            UiState {
                width: 360.,
                height: 320.,
                zoom: 1.,
                text_width_percent: 30.,
                theme: ThemePreference::System,
                last_session: None,
                ..UiState::default()
            }
        );
    }
}
