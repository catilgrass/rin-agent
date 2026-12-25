//! Local device state owned by the terminal frontend.
//!
//! The backend owns sessions and configuration. Only cached attachment previews
//! and opening a local path in the platform file manager belong to the terminal
//! process.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Writes one attachment preview into this device's preview cache.
///
/// # Errors
///
/// Returns a message when the config directory is unknown or writing fails.
pub fn save_preview(backend_path: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let directory = rin_core::config_dir()
        .ok_or_else(|| "Cannot determine the config directory".to_string())?
        .join("previews");
    save_preview_at(&directory, backend_path, bytes)
}

/// Writes one preview into `directory`, using a sanitized leaf file name.
///
/// # Errors
///
/// Returns a message when the directory cannot be created or the file cannot
/// be written.
pub fn save_preview_at(
    directory: &Path,
    backend_path: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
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

/// Names a cached preview after the leaf of the backend path.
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

/// Opens a local file or directory with the platform file manager.
///
/// # Errors
///
/// Returns the spawn error or [`io::ErrorKind::Unsupported`] on platforms
/// without a configured opener.
pub fn open_path(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let spawned = Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let spawned = Command::new("xdg-open").arg(path).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let spawned: io::Result<std::process::Child> = Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "opening a path is not supported on this platform",
    ));
    spawned.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::{preview_file_name, save_preview_at};
    use std::fs;

    #[test]
    fn sanitizes_preview_file_names() {
        assert_eq!(preview_file_name("cas/ab/item.PNG"), "item.PNG");
        assert_eq!(preview_file_name("C:\\tmp\\a b?.png"), "ab.png");
        assert_eq!(preview_file_name(".."), "preview");
        assert_eq!(preview_file_name(""), "preview");
        let long = "x".repeat(120);
        assert_eq!(preview_file_name(&long).len(), 96);
    }

    #[test]
    fn writes_preview_into_target_directory() {
        let directory = tempfile::tempdir().expect("temporary preview directory");
        let written = save_preview_at(directory.path(), "cache/image.png", b"data")
            .expect("preview is written");
        assert_eq!(written, directory.path().join("image.png"));
        assert_eq!(fs::read(&written).expect("preview bytes"), b"data");
    }
}
