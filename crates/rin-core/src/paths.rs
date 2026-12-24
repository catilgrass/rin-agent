//! Standard directory locations shared by the backend and the frontends.

use std::path::{Path, PathBuf};

/// Resolved directories for one Rin home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryLayout {
    /// User home directory.
    pub home: PathBuf,
    /// Rin configuration directory.
    pub config: PathBuf,
    /// Session library directory.
    pub sessions: PathBuf,
    /// Attachment content-addressed storage directory.
    pub cas: PathBuf,
}

impl DirectoryLayout {
    /// Computes all Rin directories below `home` for the current platform.
    #[must_use]
    pub fn from_home(home: PathBuf) -> Self {
        Self {
            config: config_root(&home),
            sessions: sessions_root(&home),
            cas: cas_root(&home),
            home,
        }
    }

    /// Computes all Rin directories from the environment.
    #[must_use]
    pub fn from_environment() -> Option<Self> {
        home_dir().map(Self::from_home)
    }
}

/// Returns the user's home directory from the environment.
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Returns the Rin configuration directory.
///
/// Uses `<home>/.rin` on Windows and `<home>/.config/rin` elsewhere.
#[must_use]
pub fn config_dir() -> Option<PathBuf> {
    DirectoryLayout::from_environment().map(|layout| layout.config)
}

/// Returns the directory holding session folders and Markdown session files.
///
/// Uses `<home>/.rin/sessions` on Windows and
/// `<home>/.local/share/rin/sessions` elsewhere.
#[must_use]
pub fn sessions_dir() -> Option<PathBuf> {
    DirectoryLayout::from_environment().map(|layout| layout.sessions)
}

/// Returns the directory holding content-addressed copies of small attachments.
///
/// Uses `<home>/.rin/cas` on Windows and `<home>/.local/share/rin/cas`
/// elsewhere.
#[must_use]
pub fn cas_dir() -> Option<PathBuf> {
    DirectoryLayout::from_environment().map(|layout| layout.cas)
}

#[cfg(windows)]
pub(crate) fn config_root(home: &Path) -> PathBuf {
    home.join(".rin")
}

#[cfg(not(windows))]
pub(crate) fn config_root(home: &Path) -> PathBuf {
    home.join(".config").join("rin")
}

#[cfg(windows)]
fn sessions_root(home: &Path) -> PathBuf {
    config_root(home).join("sessions")
}

#[cfg(not(windows))]
fn sessions_root(home: &Path) -> PathBuf {
    home.join(".local")
        .join("share")
        .join("rin")
        .join("sessions")
}

#[cfg(windows)]
fn cas_root(home: &Path) -> PathBuf {
    config_root(home).join("cas")
}

#[cfg(not(windows))]
fn cas_root(home: &Path) -> PathBuf {
    home.join(".local").join("share").join("rin").join("cas")
}

#[cfg(test)]
mod tests {
    use super::{cas_root, config_root, sessions_root};
    use std::path::{Path, PathBuf};

    #[test]
    fn uses_the_platform_config_root() {
        let home = Path::new("home");
        #[cfg(windows)]
        assert_eq!(config_root(home), PathBuf::from("home").join(".rin"));
        #[cfg(not(windows))]
        assert_eq!(
            config_root(home),
            PathBuf::from("home").join(".config").join("rin")
        );
    }

    #[test]
    fn uses_the_platform_sessions_root() {
        let home = Path::new("home");
        #[cfg(windows)]
        assert_eq!(
            sessions_root(home),
            PathBuf::from("home").join(".rin").join("sessions")
        );
        #[cfg(not(windows))]
        assert_eq!(
            sessions_root(home),
            PathBuf::from("home")
                .join(".local")
                .join("share")
                .join("rin")
                .join("sessions")
        );
    }

    #[test]
    fn uses_the_platform_cas_root() {
        let home = Path::new("home");
        #[cfg(windows)]
        assert_eq!(
            cas_root(home),
            PathBuf::from("home").join(".rin").join("cas")
        );
        #[cfg(not(windows))]
        assert_eq!(
            cas_root(home),
            PathBuf::from("home")
                .join(".local")
                .join("share")
                .join("rin")
                .join("cas")
        );
    }
}
