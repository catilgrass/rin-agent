//! Pinned directory list stored in the config directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::atomic::write_atomic;
use crate::paths::{config_dir, home_dir};

/// File name of the pinned directory list inside the config directory.
pub const DIRECTORIES_FILE: &str = "directories.yaml";

/// Prefix that marks a pinned directory as a remote SSH address.
const SSH_PREFIX: &str = "ssh://";

/// Returns the pinned directory list path inside the config directory.
#[must_use]
pub fn directories_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(DIRECTORIES_FILE))
}

/// Returns whether a pinned directory entry is an SSH address.
#[must_use]
pub fn is_ssh_directory(entry: &str) -> bool {
    entry.starts_with(SSH_PREFIX)
}

/// Loads the pinned directory list.
///
/// A missing config directory or file yields an empty list.
///
/// # Errors
///
/// Returns an error message when the file exists but cannot be read or the
/// YAML list is invalid.
pub fn load_pinned_directories() -> Result<Vec<String>, String> {
    let Some(path) = directories_path() else {
        return Ok(Vec::new());
    };
    load_pinned_directories_at(&path)
}

/// Saves the pinned directory list.
///
/// # Errors
///
/// Returns an error message when the config directory is unknown, the list
/// cannot be encoded or the file cannot be written.
pub fn save_pinned_directories(entries: &[String]) -> Result<(), String> {
    let Some(path) = directories_path() else {
        return Err("Cannot determine the config directory".to_string());
    };
    save_pinned_directories_at(&path, entries)
}

/// Adds a directory entry to a pinned list, creating local directories on disk.
///
/// `ssh://` entries are stored as written. Local paths must be absolute after
/// expanding a leading `~`, and duplicate entries are ignored.
///
/// # Errors
///
/// Returns an error message when the input is empty, a local path is relative
/// or the directory cannot be created.
pub fn add_pinned_directory(entries: &mut Vec<String>, raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Directory path is empty".to_string());
    }
    let entry = if is_ssh_directory(raw) {
        raw.to_string()
    } else {
        let path = expand_home(raw);
        if !path.is_absolute() {
            return Err("Local directory must be an absolute path".to_string());
        }
        fs::create_dir_all(&path)
            .map_err(|error| format!("Cannot create directory `{}`: {error}", path.display()))?;
        path.display().to_string()
    };
    if !entries.iter().any(|existing| existing == &entry) {
        entries.push(entry.clone());
    }
    Ok(entry)
}

fn load_pinned_directories_at(path: &Path) -> Result<Vec<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(Vec::new()),
        Ok(text) => {
            let entries: Vec<String> = serde_yaml::from_str(&text).map_err(|error| {
                format!(
                    "invalid pinned directory list at `{}`: {error}",
                    path.display()
                )
            })?;
            Ok(entries
                .into_iter()
                .map(|entry| entry.trim().to_string())
                .filter(|entry| !entry.is_empty())
                .collect())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!(
            "cannot read pinned directory list at `{}`: {error}",
            path.display()
        )),
    }
}

fn save_pinned_directories_at(path: &Path, entries: &[String]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "cannot create config directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    let text = serde_yaml::to_string(entries)
        .map_err(|error| format!("cannot encode pinned directory list: {error}"))?;
    write_atomic(path, text.as_bytes()).map_err(|error| {
        format!(
            "cannot write pinned directory list at `{}`: {error}",
            path.display()
        )
    })
}

fn expand_home(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    let rest = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"));
    if let Some(rest) = rest
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

#[cfg(test)]
mod tests {
    use super::{
        add_pinned_directory, is_ssh_directory, load_pinned_directories_at,
        save_pinned_directories_at,
    };
    use tempfile::tempdir;

    #[test]
    fn creates_local_directories_and_ignores_duplicates() {
        let root = tempdir().expect("temp dir");
        let target = root.path().join("nested").join("project");
        let raw = target.display().to_string();
        let mut entries = Vec::new();
        let added = add_pinned_directory(&mut entries, &raw).expect("adds local directory");
        assert_eq!(added, raw);
        assert!(target.is_dir());
        add_pinned_directory(&mut entries, &raw).expect("adds duplicate");
        assert_eq!(entries, vec![raw]);
    }

    #[test]
    fn stores_ssh_addresses_and_rejects_relative_paths() {
        let mut entries = Vec::new();
        let added = add_pinned_directory(&mut entries, " ssh://catil@box/var/rin ")
            .expect("adds ssh address");
        assert_eq!(added, "ssh://catil@box/var/rin");
        assert!(is_ssh_directory(&added));
        assert!(add_pinned_directory(&mut entries, "relative/path").is_err());
        assert!(add_pinned_directory(&mut entries, "   ").is_err());
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn round_trips_the_yaml_list() {
        let root = tempdir().expect("temp dir");
        let path = root.path().join("rin").join("directories.yaml");
        let entries = vec![r"D:\rin".to_string(), "ssh://catil@box/var/rin".to_string()];
        save_pinned_directories_at(&path, &entries).expect("saves list");
        assert_eq!(
            load_pinned_directories_at(&path).expect("loads list"),
            entries
        );
        assert_eq!(
            load_pinned_directories_at(&root.path().join("missing.yaml")).expect("loads missing"),
            Vec::<String>::new()
        );
    }
}
