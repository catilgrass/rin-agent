//! On-disk session library: tree operations, naming and document files.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rin_core::document::Session;
pub use rin_core::sessions::{
    SESSION_EXTENSION, SessionFile, SessionFolder, SessionNode, session_relative_path,
};

use super::atomic::write_atomic;

/// Hidden file name of the untitled draft session before its first title.
const DRAFT_SESSION_FILE: &str = ".new_session.md";

/// Loads and parses a session file, rewriting repaired metadata comments in place.
pub fn load_session(path: &Path) -> Result<Session, String> {
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let (session, repaired) =
        Session::parse_with_repair(&text).map_err(|error| error.to_string())?;
    if repaired {
        // Rewriting the canonical single-line comments fixes the file and
        // leaves element bodies byte-identical, so provider prompt
        // prefixes and their cache hits stay the same.
        if let Err(error) = write_atomic(path, session.render().as_bytes()) {
            eprintln!(
                "rin: cannot rewrite repaired session `{}`: {error}",
                path.display()
            );
        }
    }
    Ok(session)
}

/// Renders and writes a session file atomically.
pub fn save_session(session: &Session, path: &Path) -> Result<(), String> {
    write_atomic(path, session.render().as_bytes()).map_err(|error| error.to_string())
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
/// `name` may contain `/` folder separators, so `parser/fix` points at
/// `parser/fix.md` under `root`. The caller creates missing folders when the
/// session is saved. Duplicate names receive a numeric suffix such as
/// `name-2.md`.
///
/// # Errors
///
/// Returns an error message when the name is empty or contains an empty, `.`
/// or `..` component.
pub fn new_session_path(root: &Path, name: &str) -> Result<PathBuf, String> {
    let (folders, leaf) = parse_session_name(name)?;
    let dir = folders_dir(root, &folders);
    Ok(unique_session_path(&dir, &leaf))
}

/// Returns a non-existing sibling path for a fork of the session at `path`.
///
/// The fork stays in the folder of `path` and receives a `_fork1`, `_fork2`,
/// and so on suffix on its file stem when a fork already exists.
///
/// # Errors
///
/// Returns an error message when the session has no parent folder or file
/// stem.
pub fn fork_session_path(path: &Path) -> Result<PathBuf, String> {
    let (dir, stem) = session_dir_and_stem(path)?;
    let mut index = 1_u32;
    loop {
        let candidate = dir.join(format!("{stem}_fork{index}.{SESSION_EXTENSION}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
        index = index.saturating_add(1);
    }
}

/// Moves the session at `path` into an `Archived` folder beside it.
///
/// The archived file keeps the session stem and receives a `_1`, `_2`, and so
/// on suffix when that name is already taken. Returns the archived path.
///
/// # Errors
///
/// Returns an error message when the session has no parent folder or file
/// stem or when creating the folder or moving the file fails.
pub fn archive_session(path: &Path) -> Result<PathBuf, String> {
    let (dir, stem) = session_dir_and_stem(path)?;
    let archive_dir = dir.join("Archived");
    fs::create_dir_all(&archive_dir).map_err(|error| {
        format!(
            "Cannot create archive folder `{}`: {error}",
            archive_dir.display()
        )
    })?;
    let mut index = 0_u32;
    let target = loop {
        let name = if index == 0 {
            stem.clone()
        } else {
            format!("{stem}_{index}")
        };
        let candidate = archive_dir.join(format!("{name}.{SESSION_EXTENSION}"));
        if !candidate.exists() {
            break candidate;
        }
        index = index.saturating_add(1);
    };
    fs::rename(path, &target).map_err(|error| {
        format!(
            "Cannot archive session `{}` to `{}`: {error}",
            path.display(),
            target.display()
        )
    })?;
    Ok(target)
}

/// Returns the hidden draft session path under `root`.
///
/// The leading dot keeps the empty draft out of the session tree until the
/// first message gives it a title.
#[must_use]
pub fn new_session_draft_path(root: &Path) -> PathBuf {
    root.join(DRAFT_SESSION_FILE)
}

/// Renames or moves a session file to `name`, relative to `root`.
///
/// `name` may contain `/` folder separators, so `parser/fix` moves the session
/// into the `parser` folder and renames it to `fix`. Missing folders are
/// created. Duplicate names receive a numeric suffix such as `name-2.md`.
/// Empty folders under `root` are removed after the move. Naming the session
/// after its current path returns the original path unchanged.
///
/// # Errors
///
/// Returns an error message when the name is invalid or the move fails.
pub fn rename_session(root: &Path, path: &Path, name: &str) -> Result<PathBuf, String> {
    let (folders, leaf) = parse_session_name(name)?;
    let dir = folders_dir(root, &folders);
    move_session_to(root, path, &dir, &leaf)
}

/// Moves a session file into `dir`, keeping its file name.
///
/// Duplicate names receive a numeric suffix such as `name-2.md`. Empty folders
/// under `root` are removed after the move. Moving a session into its current
/// directory returns the original path unchanged.
///
/// # Errors
///
/// Returns an error message when the session has no file name or the move
/// fails.
pub fn move_session(root: &Path, path: &Path, dir: &Path) -> Result<PathBuf, String> {
    let Some(leaf) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return Err(format!(
            "Session path `{}` has no file name",
            path.display()
        ));
    };
    move_session_to(root, path, dir, leaf)
}

/// Deletes a session file, treating a missing file as already deleted, and
/// removes empty folders under `root`.
///
/// # Errors
///
/// Returns an error message when the file exists but cannot be removed.
pub fn delete_session(root: &Path, path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "Cannot delete session `{}`: {error}",
                path.display()
            ));
        }
    }
    prune_empty_folders(root);
    Ok(())
}

/// Splits a session name such as `parser/fix` into folder names and the leaf
/// session name.
fn parse_session_name(name: &str) -> Result<(Vec<String>, String), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Session name is empty".to_string());
    }
    let mut parts: Vec<String> = Vec::new();
    for part in name.split(['/', '\\']) {
        let part = part.trim();
        if part.is_empty() {
            return Err("Session path has an empty name".to_string());
        }
        if part == "." || part == ".." {
            return Err("Session path cannot contain `.` or `..`".to_string());
        }
        parts.push(part.to_string());
    }
    let Some(leaf) = parts.pop() else {
        return Err("Session name is empty".to_string());
    };
    Ok((parts, leaf))
}

fn session_dir_and_stem(path: &Path) -> Result<(PathBuf, String), String> {
    let Some(dir) = path.parent() else {
        return Err(format!("Session path `{}` has no folder", path.display()));
    };
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return Err(format!(
            "Session path `{}` has no file name",
            path.display()
        ));
    };
    Ok((dir.to_path_buf(), stem.to_string()))
}

fn folders_dir(root: &Path, folders: &[String]) -> PathBuf {
    folders
        .iter()
        .fold(root.to_path_buf(), |dir, folder| dir.join(folder))
}

fn move_session_to(root: &Path, path: &Path, dir: &Path, leaf: &str) -> Result<PathBuf, String> {
    if path.parent() == Some(dir) && path.file_stem().and_then(|stem| stem.to_str()) == Some(leaf) {
        return Ok(path.to_path_buf());
    }
    fs::create_dir_all(dir)
        .map_err(|error| format!("Cannot create session folder `{}`: {error}", dir.display()))?;
    let target = unique_session_path(dir, leaf);
    if let Err(error) = fs::rename(path, &target) {
        prune_empty_folders(root);
        return Err(format!(
            "Cannot move session `{}` to `{}`: {error}",
            path.display(),
            target.display()
        ));
    }
    prune_empty_folders(root);
    Ok(target)
}

/// Keeps the session tree free of visible empty folders after sessions leave
/// them, walking depth first so a nested empty chain disappears together.
/// Hidden entries stay untouched because the session tree never displays them,
/// and removal failures are ignored because they only mean a folder is still
/// in use.
fn prune_empty_folders(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        prune_empty_folders(&path);
        let _ = fs::remove_dir(&path);
    }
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
    use super::{
        SessionNode, archive_session, delete_session, fork_session_path, list_sessions,
        load_session, move_session, new_session_draft_path, new_session_path, rename_session,
        save_session, session_relative_path,
    };
    use rin_core::{Element, ElementKind, FileStamp, Session};
    use std::fs;
    use std::path::{Path, PathBuf};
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
        assert_eq!(
            new_session_path(root.path(), "parser/fix").expect("builds nested path"),
            root.path().join("parser").join("fix.md")
        );
        assert!(new_session_path(root.path(), "  ").is_err());
        assert!(new_session_path(root.path(), "a//b").is_err());
        assert!(new_session_path(root.path(), "/b").is_err());
        assert!(new_session_path(root.path(), "a/..").is_err());
        assert!(new_session_path(root.path(), "..").is_err());
        assert_eq!(
            new_session_path(&PathBuf::from("root"), "name").expect("builds relative root path"),
            PathBuf::from("root").join("name.md")
        );
    }

    #[test]
    fn pins_forks_beside_the_session_with_rolling_numbers() {
        let root = tempdir().expect("temp dir");
        let folder = root.path().join("parser");
        fs::create_dir_all(&folder).expect("creates folder");
        let session = folder.join("fix.md");
        fs::write(&session, "body").expect("writes session");

        assert_eq!(
            fork_session_path(&session).expect("builds first fork path"),
            folder.join("fix_fork1.md")
        );
        fs::write(folder.join("fix_fork1.md"), "fork").expect("writes first fork");
        assert_eq!(
            fork_session_path(&session).expect("builds second fork path"),
            folder.join("fix_fork2.md")
        );
        fs::write(folder.join("fix_fork2.md"), "fork").expect("writes second fork");
        assert_eq!(
            fork_session_path(&session).expect("builds third fork path"),
            folder.join("fix_fork3.md")
        );
    }

    #[test]
    fn archives_sessions_beside_them_with_rolling_numbers() {
        let root = tempdir().expect("temp dir");
        let folder = root.path().join("parser");
        fs::create_dir_all(&folder).expect("creates folder");
        let session = folder.join("fix.md");
        fs::write(&session, "original").expect("writes session");

        let first = archive_session(&session).expect("archives first copy");
        assert_eq!(first, folder.join("Archived").join("fix.md"));
        assert!(!session.exists());
        assert_eq!(
            fs::read_to_string(&first).expect("reads archive"),
            "original"
        );

        fs::write(&session, "second").expect("writes second session");
        let second = archive_session(&session).expect("archives second copy");
        assert_eq!(second, folder.join("Archived").join("fix_1.md"));
        assert_eq!(
            fs::read_to_string(&second).expect("reads archive"),
            "second"
        );

        fs::write(&session, "third").expect("writes third session");
        let third = archive_session(&session).expect("archives third copy");
        assert_eq!(third, folder.join("Archived").join("fix_2.md"));
        assert_eq!(fs::read_to_string(&third).expect("reads archive"), "third");

        let broken = root.path().join("missing").join("gone.md");
        assert!(archive_session(&broken).is_err());
    }

    #[test]
    fn renames_and_deletes_session_files() {
        let root = tempdir().expect("temp dir");
        let first = root.path().join("untitled.md");
        fs::write(&first, "first").expect("writes first session");
        fs::write(root.path().join("taken.md"), "taken").expect("writes taken session");

        assert_eq!(
            rename_session(root.path(), &first, "untitled").expect("keeps the same name"),
            first
        );
        let renamed = rename_session(root.path(), &first, "fix-parser").expect("renames");
        assert_eq!(renamed, root.path().join("fix-parser.md"));
        assert!(!first.exists());
        assert_eq!(
            fs::read_to_string(&renamed).expect("reads renamed"),
            "first"
        );

        fs::write(&first, "second").expect("writes second session");
        let suffixed = rename_session(root.path(), &first, "taken").expect("renames with suffix");
        assert_eq!(suffixed, root.path().join("taken-2.md"));
        assert!(rename_session(root.path(), &suffixed, "  ").is_err());
        assert!(rename_session(root.path(), &suffixed, "a/../b").is_err());

        delete_session(root.path(), &suffixed).expect("deletes");
        assert!(!suffixed.exists());
        delete_session(root.path(), &suffixed).expect("ignores a missing file");
    }

    #[test]
    fn deletes_sessions_and_prunes_empty_folders_under_root() {
        let root = tempdir().expect("temp dir");
        let nested = root.path().join("parser").join("deep");
        fs::create_dir_all(&nested).expect("creates nested folders");
        let session = nested.join("fix.md");
        fs::write(&session, "body").expect("writes session");
        let empty = root.path().join("empty").join("deeper");
        fs::create_dir_all(&empty).expect("creates empty nested folders");
        let occupied = root.path().join("occupied");
        fs::create_dir_all(&occupied).expect("creates occupied folder");
        fs::write(occupied.join("notes.txt"), "notes").expect("writes other file");
        let hidden = root.path().join(".hidden");
        fs::create_dir_all(&hidden).expect("creates hidden folder");
        let kept = root.path().join("keep.md");
        fs::write(&kept, "keep").expect("writes kept session");

        delete_session(root.path(), &session).expect("deletes session");
        assert!(!session.exists());
        assert!(!root.path().join("parser").exists());
        assert!(!root.path().join("empty").exists());
        assert!(occupied.join("notes.txt").exists());
        assert!(hidden.exists());
        assert!(kept.exists());
    }

    #[test]
    fn moves_sessions_with_rename_and_prunes_empty_folders() {
        let root = tempdir().expect("temp dir");
        let folder = root.path().join("parser");
        fs::create_dir_all(&folder).expect("creates folder");
        let stale = root.path().join("stale").join("deeper");
        fs::create_dir_all(&stale).expect("creates stale folders");
        let session = folder.join("fix.md");
        fs::write(&session, "body").expect("writes session");

        let moved =
            rename_session(root.path(), &session, "notes/fix").expect("moves into new folder");
        assert_eq!(moved, root.path().join("notes").join("fix.md"));
        assert!(!folder.exists());
        assert!(!root.path().join("stale").exists());
        assert_eq!(fs::read_to_string(&moved).expect("reads moved"), "body");

        let moved = rename_session(root.path(), &moved, "fix").expect("moves back to root");
        assert_eq!(moved, root.path().join("fix.md"));
        assert!(!root.path().join("notes").exists());
    }

    #[test]
    fn moves_sessions_into_folders_and_suffixes_duplicates() {
        let root = tempdir().expect("temp dir");
        let dir = root.path().join("parser");
        fs::create_dir_all(&dir).expect("creates folder");
        fs::write(dir.join("fix.md"), "existing").expect("writes existing");
        let session = root.path().join("fix.md");
        fs::write(&session, "incoming").expect("writes session");

        let moved = move_session(root.path(), &session, &dir).expect("moves into folder");
        assert_eq!(moved, dir.join("fix-2.md"));
        assert!(!session.exists());
        assert_eq!(
            move_session(root.path(), &moved, &dir).expect("keeps the same folder"),
            moved
        );

        let missing = root.path().join("missing").join("gone.md");
        let target = root.path().join("target");
        assert!(move_session(root.path(), &missing, &target).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn hides_the_new_session_draft_until_it_gets_a_title() {
        let root = tempdir().expect("temp dir");
        let draft = new_session_draft_path(root.path());
        assert_eq!(draft, root.path().join(".new_session.md"));
        fs::write(&draft, "body").expect("writes draft");
        assert_eq!(list_sessions(root.path()).expect("lists tree"), Vec::new());
        assert_eq!(
            session_relative_path(root.path(), &draft),
            Some(".new_session".to_string())
        );

        let renamed = rename_session(root.path(), &draft, "Fix parser").expect("renames draft");
        assert_eq!(renamed, root.path().join("Fix parser.md"));
        assert!(!draft.exists());
        let tree = list_sessions(root.path()).expect("lists tree");
        assert!(matches!(&tree[0], SessionNode::Session(file) if file.name == "Fix parser"));
    }

    #[test]
    fn repairs_wrapped_comments_when_loading_a_session() {
        let dir = tempdir().expect("temp dir");
        let path = dir.path().join("session.md");
        let canonical = Session {
            elements: vec![
                Element::new(ElementKind::ToolResult, Some(1), "read").with_file(FileStamp {
                    path: "D:\\a.txt".to_string(),
                    hash: "abc".to_string(),
                }),
            ],
            ..Session::default()
        }
        .render();
        let wrapped = canonical.replace("} -->", "} \n-->");
        fs::write(&path, &wrapped).expect("writes session");
        let session = load_session(&path).expect("loads repaired session");
        assert_eq!(session.elements[0].body, "read");
        assert_eq!(session.render(), canonical);
        assert_eq!(
            fs::read_to_string(&path).expect("reads repaired"),
            canonical
        );
    }

    #[test]
    fn escapes_comment_like_body_lines_when_loading_a_session() {
        let dir = tempdir().expect("temp dir");
        let path = dir.path().join("session.md");
        let legacy = "<!-- rin:thinking 1 -->\n\nfirst\n<!-- rin-file {...} -->\nlast\n";
        fs::write(&path, legacy).expect("writes session");
        let session = load_session(&path).expect("loads");
        assert_eq!(
            session.elements[0].body,
            "first\n<!-- rin-file {...} -->\nlast"
        );
        let text = fs::read_to_string(&path).expect("reads repaired");
        assert!(text.contains("\\<!-- rin-file {...} -->"));
        let reparsed = Session::parse(&text).expect("parses repaired");
        assert_eq!(reparsed, session);
    }

    #[test]
    fn writes_and_reads_session_files() {
        let dir = tempdir().expect("temp dir");
        let path = dir.path().join("session.md");
        let session = Session {
            elements: vec![Element::new(ElementKind::User, Some(1), "hello")],
            ..Session::default()
        };
        save_session(&session, &path).expect("saves");
        assert_eq!(load_session(&path).expect("loads"), session);
    }

    #[test]
    fn shows_session_paths_relative_to_the_root() {
        let root = tempdir().expect("temp dir");
        assert_eq!(
            session_relative_path(root.path(), &root.path().join("alpha.md")),
            Some("alpha".to_string())
        );
        assert_eq!(
            session_relative_path(root.path(), &root.path().join("parser").join("fix.md")),
            Some("parser/fix".to_string())
        );
        assert_eq!(
            session_relative_path(
                root.path(),
                Path::new("elsewhere").join("other.md").as_path()
            ),
            None
        );
    }
}
