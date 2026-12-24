//! Session tree domain types and display path rules.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// File extension of session documents.
pub const SESSION_EXTENSION: &str = "md";

/// A session file in the on-disk tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFile {
    /// Display name, the file stem.
    pub name: String,
    /// Session file path on disk.
    pub path: std::path::PathBuf,
}

/// A folder containing nested session tree nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFolder {
    /// Display name.
    pub name: String,
    /// Folder path on disk.
    pub path: std::path::PathBuf,
    /// Folders and sessions inside this folder.
    pub children: Vec<SessionNode>,
}

/// One node in the session tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionNode {
    /// A folder of sessions.
    Folder(SessionFolder),
    /// A session Markdown file.
    Session(SessionFile),
}

/// Returns the session path shown in the sessions sheet: the path relative to
/// `root`, without the file extension and with `/` separators.
///
/// Returns `None` when `path` is outside `root` or has a component that is not
/// valid UTF-8.
#[must_use]
pub fn session_relative_path(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let leaf = relative.file_stem()?.to_str()?;
    let mut parts: Vec<&str> = relative
        .parent()
        .into_iter()
        .flat_map(Path::iter)
        .map(|part| part.to_str())
        .collect::<Option<Vec<_>>>()?;
    parts.push(leaf);
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::session_relative_path;
    use std::path::Path;

    #[test]
    fn formats_relative_session_names() {
        let root = Path::new("sessions");
        assert_eq!(
            session_relative_path(root, &root.join("parser").join("fix.md")).as_deref(),
            Some("parser/fix")
        );
        assert_eq!(
            session_relative_path(root, &root.join("alpha.md")).as_deref(),
            Some("alpha")
        );
        assert_eq!(session_relative_path(root, Path::new("other/a.md")), None);
    }
}
