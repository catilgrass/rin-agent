//! Window size, interface scale, text column width, theme preference and backend session memory.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// File name of the frontend UI state persisted on the local device.
pub const UI_STATE_FILE: &str = "ui.yaml";
/// File name of the last session remembered by the backend.
pub const SESSION_STATE_FILE: &str = "session.yaml";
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

/// Last window size, position, display, maximized/minimized state, interface scale, text column width and theme persisted on the local device.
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
}

/// Last session selected on the backend, persisted across restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionMemory {
    /// Session file the backend selected last, when any.
    pub last_session: Option<PathBuf>,
}

impl SessionMemory {
    /// Clears an empty session path so the file round-trips canonically.
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            last_session: self
                .last_session
                .clone()
                .filter(|path| !path.as_os_str().is_empty()),
        }
    }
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
        }
    }
}

fn finite_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0. {
        value
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionMemory, ThemePreference, UiState};
    use std::path::PathBuf;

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
            }
        );
        let state = UiState {
            width: 100.,
            height: 100.,
            zoom: -1.,
            text_width_percent: 10.,
            theme: ThemePreference::System,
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
                ..UiState::default()
            }
        );
    }

    #[test]
    fn session_memory_drops_empty_paths() {
        assert_eq!(
            SessionMemory {
                last_session: Some(PathBuf::new()),
            }
            .normalized(),
            SessionMemory::default()
        );
        let path = Some(PathBuf::from("sessions").join("sample.md"));
        assert_eq!(
            SessionMemory {
                last_session: path.clone(),
            }
            .normalized()
            .last_session,
            path
        );
    }
}
