//! On-disk session library: directory tree listing and session naming.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// File extension of session documents.
pub const SESSION_EXTENSION: &str = "md";

/// A session file in the on-disk tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
    /// Display name, the file stem.
    pub name: String,
    /// Session file path on disk.
    pub path: PathBuf,
}

/// A folder containing nested session tree nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFolder {
    /// Display name.
    pub name: String,
    /// Folder path on disk.
    pub path: PathBuf,
    /// Folders and sessions inside this folder.
    pub children: Vec<SessionNode>,
}

/// One node in the session tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionNode {
    /// A folder of sessions.
    Folder(SessionFolder),
    /// A session Markdown file.
    Session(SessionFile),
}

/// Lists the session tree under `root`.
///
/// Folders sort before sessions at each level and both sort by lowercase name.
/// Hidden entries and files without the `.md` extension are skipped. A missing
/// `root` yields an empty tree.
///
/// # Errors
///
/// Returns an I/O error when a directory cannot be read.
pub fn list_sessions(root: &Path) -> io::Result<Vec<SessionNode>> {
    match fs::read_dir(root) {
        Ok(entries) => read_nodes(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Returns a non-existing session file path for `name` under `root`.
///
/// Duplicate names receive a numeric suffix such as `name-2.md`.
///
/// # Errors
///
/// Returns an error message when the name is empty or contains path
/// separators.
pub fn new_session_path(root: &Path, name: &str) -> Result<PathBuf, String> {
    let name = validate_session_name(name)?;
    Ok(unique_session_path(root, &name))
}

/// Renames a session file to `name` beside the existing file.
///
/// Duplicate names receive a numeric suffix such as `name-2.md`. Renaming to
/// the current file stem returns the original path unchanged.
///
/// # Errors
///
/// Returns an error message when the name is invalid, the path has no parent
/// directory or the rename fails.
pub fn rename_session(path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = validate_session_name(name)?;
    let parent = path
        .parent()
        .ok_or_else(|| "Session path has no parent directory".to_string())?;
    if path.file_stem().and_then(|stem| stem.to_str()) == Some(name.as_str()) {
        return Ok(path.to_path_buf());
    }
    let target = unique_session_path(parent, &name);
    fs::rename(path, &target).map_err(|error| {
        format!(
            "Cannot rename session `{}` to `{}`: {error}",
            path.display(),
            target.display()
        )
    })?;
    Ok(target)
}

/// Deletes a session file, treating a missing file as already deleted.
///
/// # Errors
///
/// Returns an error message when the file exists but cannot be removed.
pub fn delete_session(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "Cannot delete session `{}`: {error}",
            path.display()
        )),
    }
}

fn validate_session_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Session name is empty".to_string());
    }
    if name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err("Session name cannot contain path separators".to_string());
    }
    Ok(name.to_string())
}

fn unique_session_path(root: &Path, name: &str) -> PathBuf {
    let mut candidate = root.join(format!("{name}.{SESSION_EXTENSION}"));
    let mut suffix = 2_u32;
    while candidate.exists() {
        candidate = root.join(format!("{name}-{suffix}.{SESSION_EXTENSION}"));
        suffix = suffix.saturating_add(1);
    }
    candidate
}

fn read_nodes(entries: fs::ReadDir) -> io::Result<Vec<SessionNode>> {
    let mut folders: Vec<SessionFolder> = Vec::new();
    let mut sessions: Vec<SessionFile> = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            let children = list_sessions(&path)?;
            folders.push(SessionFolder {
                name: name.into_owned(),
                path,
                children,
            });
        } else if file_type.is_file() && is_session_file(&path) {
            let Some(stem) = path.file_stem() else {
                continue;
            };
            let name = stem.to_string_lossy().into_owned();
            if name.is_empty() {
                continue;
            }
            sessions.push(SessionFile { name, path });
        }
    }
    folders.sort_by_key(|folder| folder.name.to_lowercase());
    sessions.sort_by_key(|session| session.name.to_lowercase());
    let mut nodes: Vec<SessionNode> = folders.into_iter().map(SessionNode::Folder).collect();
    nodes.extend(sessions.into_iter().map(SessionNode::Session));
    Ok(nodes)
}

fn is_session_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(SESSION_EXTENSION))
}

#[cfg(test)]
mod tests {
    use super::{SessionNode, delete_session, list_sessions, new_session_path, rename_session};
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn lists_folders_before_sessions_and_skips_other_entries() {
        let root = tempdir().expect("temp dir");
        fs::create_dir_all(root.path().join("parser")).expect("creates folder");
        fs::create_dir_all(root.path().join(".git")).expect("creates hidden folder");
        fs::write(root.path().join("parser").join("fix-parser.md"), "").expect("writes session");
        fs::write(root.path().join("parser").join("notes.txt"), "").expect("writes other file");
        fs::write(root.path().join("zeta.md"), "").expect("writes session");
        fs::write(root.path().join("alpha.md"), "").expect("writes session");
        fs::write(root.path().join(".hidden.md"), "").expect("writes hidden session");

        let nodes = list_sessions(root.path()).expect("lists tree");
        assert_eq!(nodes.len(), 3);
        assert!(matches!(&nodes[0], SessionNode::Folder(folder) if folder.name == "parser"));
        assert!(matches!(&nodes[1], SessionNode::Session(file) if file.name == "alpha"));
        assert!(matches!(&nodes[2], SessionNode::Session(file) if file.name == "zeta"));
        let SessionNode::Folder(parser) = &nodes[0] else {
            panic!("expected a folder first");
        };
        assert_eq!(parser.children.len(), 1);
        assert!(
            matches!(&parser.children[0], SessionNode::Session(file) if file.name == "fix-parser")
        );
    }

    #[test]
    fn treats_a_missing_root_as_empty() {
        let root = tempdir().expect("temp dir");
        let missing = root.path().join("missing");
        assert_eq!(list_sessions(&missing).expect("lists missing"), Vec::new());
    }

    #[test]
    fn picks_unique_session_paths_and_rejects_bad_names() {
        let root = tempdir().expect("temp dir");
        assert_eq!(
            new_session_path(root.path(), "fix-parser").expect("builds path"),
            root.path().join("fix-parser.md")
        );
        fs::write(root.path().join("fix-parser.md"), "").expect("creates existing session");
        assert_eq!(
            new_session_path(root.path(), "fix-parser").expect("builds unique path"),
            root.path().join("fix-parser-2.md")
        );
        assert!(new_session_path(root.path(), "  ").is_err());
        assert!(new_session_path(root.path(), "a/b").is_err());
        assert!(new_session_path(root.path(), "..").is_err());
        assert_eq!(
            new_session_path(&PathBuf::from("root"), "name").expect("builds relative root path"),
            PathBuf::from("root").join("name.md")
        );
    }

    #[test]
    fn renames_and_deletes_session_files() {
        let root = tempdir().expect("temp dir");
        let first = root.path().join("untitled.md");
        fs::write(&first, "first").expect("writes first session");
        fs::write(root.path().join("taken.md"), "taken").expect("writes taken session");

        assert_eq!(
            rename_session(&first, "untitled").expect("keeps the same name"),
            first
        );
        let renamed = rename_session(&first, "fix-parser").expect("renames");
        assert_eq!(renamed, root.path().join("fix-parser.md"));
        assert!(!first.exists());
        assert_eq!(
            fs::read_to_string(&renamed).expect("reads renamed"),
            "first"
        );

        fs::write(&first, "second").expect("writes second session");
        let suffixed = rename_session(&first, "taken").expect("renames with suffix");
        assert_eq!(suffixed, root.path().join("taken-2.md"));
        assert!(rename_session(&suffixed, "  ").is_err());
        assert!(rename_session(&suffixed, "a/b").is_err());

        delete_session(&suffixed).expect("deletes");
        assert!(!suffixed.exists());
        delete_session(&suffixed).expect("ignores a missing file");
    }
}
