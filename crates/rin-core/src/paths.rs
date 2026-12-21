//! Standard directory locations shared by the backend and the frontends.

use std::path::{Path, PathBuf};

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
    home_dir().as_deref().map(config_root)
}

#[cfg(windows)]
fn config_root(home: &Path) -> PathBuf {
    home.join(".rin")
}

#[cfg(not(windows))]
fn config_root(home: &Path) -> PathBuf {
    home.join(".config").join("rin")
}

#[cfg(test)]
mod tests {
    use super::config_root;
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
}
