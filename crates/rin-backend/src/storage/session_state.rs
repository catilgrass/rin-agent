//! Persisted last-session memory in the backend config directory.

use std::fs;
use std::io;
use std::path::Path;

use rin_core::ui_state::{SESSION_STATE_FILE, SessionMemory, UI_STATE_FILE};

use super::Storage;
use super::atomic::write_atomic;

/// Loads the remembered last session from backend storage.
///
/// Older configs kept `last_session` beside the frontend window state in
/// `ui.yaml`; that file is read once as a fallback when `session.yaml` does
/// not exist yet.
///
/// # Errors
///
/// Returns a message when the config directory is unknown or a state file
/// exists but cannot be read or parsed.
pub fn load(storage: &Storage) -> Result<SessionMemory, String> {
    let Some(directory) = storage.config_dir() else {
        return Ok(SessionMemory::default());
    };
    let path = directory.join(SESSION_STATE_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => parse_at(&path, &text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let memory = legacy_load_at(&directory.join(UI_STATE_FILE))?;
            if memory.last_session.is_some()
                && let Err(error) = save_at(&path, &memory)
            {
                eprintln!("rin: backend: cannot migrate session state: {error}");
            }
            Ok(memory)
        }
        Err(error) => Err(format!(
            "cannot read session state at `{}`: {error}",
            path.display()
        )),
    }
}

/// Saves the remembered last session to backend storage.
///
/// # Errors
///
/// Returns a message when the config directory is unknown or writing fails.
pub fn save(storage: &Storage, memory: &SessionMemory) -> Result<(), String> {
    let Some(path) = storage.config_dir().map(|dir| dir.join(SESSION_STATE_FILE)) else {
        return Err("Cannot determine the config directory".to_string());
    };
    save_at(&path, memory)
}

fn parse_at(path: &Path, text: &str) -> Result<SessionMemory, String> {
    if text.trim().is_empty() {
        return Ok(SessionMemory::default());
    }
    let memory: SessionMemory = serde_yaml::from_str(text)
        .map_err(|error| format!("invalid session state at `{}`: {error}", path.display()))?;
    Ok(memory.normalized())
}

fn legacy_load_at(path: &Path) -> Result<SessionMemory, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse_at(path, &text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(SessionMemory::default()),
        Err(error) => Err(format!(
            "cannot read legacy session state at `{}`: {error}",
            path.display()
        )),
    }
}

fn save_at(path: &Path, memory: &SessionMemory) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "cannot create config directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    let text = serde_yaml::to_string(&memory.normalized())
        .map_err(|error| format!("cannot encode session state: {error}"))?;
    write_atomic(path, text.as_bytes()).map_err(|error| {
        format!(
            "cannot write session state at `{}`: {error}",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{SESSION_STATE_FILE, UI_STATE_FILE, load, save};
    use crate::storage::Storage;
    use rin_core::SessionMemory;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn round_trips_the_remembered_session() {
        let root = tempdir().expect("temp dir");
        let storage = Storage::from_home(root.path().to_path_buf());
        let path = PathBuf::from("sessions").join("sample.md");
        let memory = SessionMemory {
            last_session: Some(path),
        };
        save(&storage, &memory).expect("saves session memory");
        assert_eq!(load(&storage).expect("loads session memory"), memory);
        let config = storage.config_dir().expect("config dir");
        assert!(config.join(SESSION_STATE_FILE).is_file());
    }

    #[test]
    fn reads_last_session_from_the_legacy_ui_file() {
        let root = tempdir().expect("temp dir");
        let storage = Storage::from_home(root.path().to_path_buf());
        let config = storage.config_dir().expect("config dir");
        fs::create_dir_all(config).expect("creates config dir");
        let legacy = PathBuf::from("sessions").join("old.md");
        fs::write(
            config.join(UI_STATE_FILE),
            format!(
                "width: 900.0\nheight: 600.0\nzoom: 1.0\nlast_session: {}\n",
                legacy.display()
            ),
        )
        .expect("writes legacy file");
        assert_eq!(
            load(&storage).expect("loads legacy memory").last_session,
            Some(legacy)
        );
        assert!(config.join(SESSION_STATE_FILE).is_file());
    }

    #[test]
    fn prefers_session_file_and_defaults_when_missing() {
        let root = tempdir().expect("temp dir");
        let storage = Storage::from_home(root.path().to_path_buf());
        assert_eq!(
            load(&storage).expect("loads missing memory"),
            SessionMemory::default()
        );
        let config = storage.config_dir().expect("config dir");
        fs::create_dir_all(config).expect("creates config dir");
        fs::write(
            config.join(UI_STATE_FILE),
            "last_session: sessions/legacy.md\n",
        )
        .expect("writes legacy file");
        save(
            &storage,
            &SessionMemory {
                last_session: Some(PathBuf::from("sessions/current.md")),
            },
        )
        .expect("saves current memory");
        assert_eq!(
            load(&storage).expect("loads current memory").last_session,
            Some(PathBuf::from("sessions/current.md"))
        );
    }
}
