//! Pinned directory persistence in the config directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rin_core::directories::is_ssh_directory;

use super::Storage;
use super::atomic::write_atomic;

/// File name of the pinned directory list inside the config directory.
const DIRECTORIES_FILE: &str = "directories.yaml";

/// Loads the pinned directory list from backend storage.
pub fn load(storage: &Storage) -> Result<Vec<String>, String> {
    let Some(path) = directories_path(storage) else {
        return Ok(Vec::new());
    };
    load_at(&path)
}

/// Saves the pinned directory list to backend storage.
pub fn save(storage: &Storage, entries: &[String]) -> Result<(), String> {
    let Some(path) = directories_path(storage) else {
        return Err("Cannot determine the config directory".to_string());
    };
    save_at(&path, entries)
}

/// Adds a directory entry to a pinned list, creating local directories on disk.
pub fn add(entries: &mut Vec<String>, raw: &str, home: Option<&Path>) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Directory path is empty".to_string());
    }
    let entry = if is_ssh_directory(raw) {
        raw.to_string()
    } else {
        let path = expand_home(raw, home);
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

fn directories_path(storage: &Storage) -> Option<PathBuf> {
    storage.config_dir().map(|dir| dir.join(DIRECTORIES_FILE))
}

fn load_at(path: &Path) -> Result<Vec<String>, String> {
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

fn save_at(path: &Path, entries: &[String]) -> Result<(), String> {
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

fn expand_home(raw: &str, home: Option<&Path>) -> PathBuf {
    if raw == "~"
        && let Some(home) = home
    {
        return home.to_path_buf();
    }
    let rest = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"));
    if let Some(rest) = rest
        && let Some(home) = home
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

#[cfg(test)]
mod tests {
    use super::{add, is_ssh_directory, load_at, save_at};
    use tempfile::tempdir;

    #[test]
    fn creates_local_directories_and_ignores_duplicates() {
        let root = tempdir().expect("temp dir");
        let target = root.path().join("nested").join("project");
        let raw = target.display().to_string();
        let mut entries = Vec::new();
        let added = add(&mut entries, &raw, None).expect("adds local directory");
        assert_eq!(added, raw);
        assert!(target.is_dir());
        add(&mut entries, &raw, None).expect("adds duplicate");
        assert_eq!(entries, vec![raw]);
    }

    #[test]
    fn stores_ssh_addresses_and_rejects_relative_paths() {
        let mut entries = Vec::new();
        let added = add(&mut entries, " ssh://catil@box/var/rin ", None).expect("adds ssh address");
        assert_eq!(added, "ssh://catil@box/var/rin");
        assert!(is_ssh_directory(&added));
        assert!(add(&mut entries, "relative/path", None).is_err());
        assert!(add(&mut entries, "   ", None).is_err());
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn round_trips_the_yaml_list() {
        let root = tempdir().expect("temp dir");
        let path = root.path().join("rin").join("directories.yaml");
        let entries = vec![r"D:\rin".to_string(), "ssh://catil@box/var/rin".to_string()];
        save_at(&path, &entries).expect("saves list");
        assert_eq!(load_at(&path).expect("loads list"), entries);
        assert_eq!(
            load_at(&root.path().join("missing.yaml")).expect("loads missing"),
            Vec::<String>::new()
        );
    }
}
