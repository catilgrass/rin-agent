//! Window frame style selection shared by the command line and the GUI.

/// How the window frame draws its own controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStyle {
    /// Three buttons at the top right: minimize, maximize and close.
    Windows,
    /// Three colored lights at the top left: close, minimize and zoom.
    Mac,
    /// No window controls; the window manager owns the frame.
    TilingWm,
}

impl WindowStyle {
    /// Reads a style name without regard to case.
    ///
    /// The accepted names are `windows`, `mac` and `tilingwm`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "windows" => Some(Self::Windows),
            "mac" => Some(Self::Mac),
            "tilingwm" => Some(Self::TilingWm),
            _ => None,
        }
    }

    /// Detects the style of the machine this process runs on.
    ///
    /// Windows and macOS answer for themselves. Other systems are checked for
    /// the socket variables and session names of known tiling window managers,
    /// falling back to the Windows frame when none is recognized.
    #[must_use]
    pub fn here() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else if is_tiling(|name| std::env::var(name).ok()) {
            Self::TilingWm
        } else {
            Self::Windows
        }
    }
}

/// Whether the environment belongs to one of the known tiling window managers.
fn is_tiling(value: impl Fn(&str) -> Option<String>) -> bool {
    if SOCKETS
        .iter()
        .any(|socket| value(socket).is_some_and(|held| !held.is_empty()))
    {
        return true;
    }
    SESSIONS.iter().any(|session| {
        value(session).is_some_and(|named| {
            MANAGERS
                .iter()
                .any(|manager| named.to_ascii_lowercase().contains(manager))
        })
    })
}

/// The variables tiling window managers publish their own socket under.
const SOCKETS: [&str; 4] = [
    "SWAYSOCK",
    "I3SOCK",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "NIRI_SOCKET",
];

/// The variables a session uses to name the desktop it runs in.
const SESSIONS: [&str; 3] = [
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "DESKTOP_SESSION",
];

/// The names those window managers use in a session string.
const MANAGERS: [&str; 4] = ["sway", "i3", "hyprland", "niri"];

#[cfg(test)]
mod tests {
    use super::{WindowStyle, is_tiling};

    #[test]
    fn reads_style_names_without_regard_to_case() {
        assert_eq!(WindowStyle::named("windows"), Some(WindowStyle::Windows));
        assert_eq!(WindowStyle::named("mac"), Some(WindowStyle::Mac));
        assert_eq!(WindowStyle::named("tilingwm"), Some(WindowStyle::TilingWm));
        assert_eq!(WindowStyle::named("TilingWM"), Some(WindowStyle::TilingWm));
        assert_eq!(WindowStyle::named("MAC"), Some(WindowStyle::Mac));
        assert_eq!(WindowStyle::named(""), None);
        assert_eq!(WindowStyle::named("gnome"), None);
        assert_eq!(WindowStyle::named("tiling"), None);
    }

    #[test]
    fn detects_tiling_window_managers() {
        assert!(is_tiling(|name| match name {
            "SWAYSOCK" => Some("/run/user/1000/sway-ipc.sock".to_string()),
            _ => None,
        }));
        assert!(is_tiling(|name| match name {
            "HYPRLAND_INSTANCE_SIGNATURE" => Some("abc".to_string()),
            _ => None,
        }));
        assert!(is_tiling(|name| match name {
            "XDG_CURRENT_DESKTOP" => Some("Hyprland".to_string()),
            _ => None,
        }));
        assert!(is_tiling(|name| match name {
            "DESKTOP_SESSION" => Some("i3".to_string()),
            _ => None,
        }));
        assert!(!is_tiling(|name| match name {
            "SWAYSOCK" => Some(String::new()),
            "XDG_CURRENT_DESKTOP" => Some("GNOME".to_string()),
            _ => None,
        }));
        assert!(!is_tiling(|_| None));
    }
}
