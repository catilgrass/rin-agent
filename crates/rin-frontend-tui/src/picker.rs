//! Read-only directory picker state backed by backend directory listings.
//!
//! Files stay visible but never selectable. Enter confirms a normal directory,
//! while parent and link entries navigate immediately.

use std::path::{Component, Path, PathBuf};

use rin_core::{DirectoryEntry, DirectoryEntryKind, DirectoryView};

/// Name of the synthetic parent-directory entry.
pub const PARENT_ENTRY: &str = "..";

/// Why the directory picker is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerPurpose {
    /// Confirm runs `AddPinnedDirectory` and clears any directory form.
    AddPinnedDirectory,
    /// Confirm fills the active `MoveSession` form field with the chosen path.
    MoveDirectory,
}

/// Mutable state of the directory picker overlay.
#[derive(Debug)]
pub struct PickerState {
    /// What confirming a directory does.
    pub purpose: PickerPurpose,
    /// Latest request identifier.
    pub pending: u32,
    /// Current directory on the backend.
    pub current: Option<PathBuf>,
    /// Parent of the current directory, absent at a filesystem root.
    pub parent: Option<PathBuf>,
    /// Entries including the synthetic parent entry.
    pub entries: Vec<DirectoryEntry>,
    /// Selected entry index.
    pub selected: Option<usize>,
    /// Last directory read error shown above the retained listing.
    pub error: Option<String>,
    /// Whether a listing request is in flight.
    pub loading: bool,
}

impl PickerState {
    /// Creates an empty picker state for a purpose.
    #[must_use]
    pub const fn new(purpose: PickerPurpose) -> Self {
        Self {
            purpose,
            pending: 0,
            current: None,
            parent: None,
            entries: Vec::new(),
            selected: None,
            error: None,
            loading: false,
        }
    }

    /// Applies a directory listing when it answers the latest request.
    ///
    /// Returns `false` for stale responses. Errors keep the previous listing
    /// visible so the user still sees where they are.
    pub fn apply_directory(&mut self, request: u32, result: Result<DirectoryView, String>) -> bool {
        if request != self.pending {
            return false;
        }
        self.loading = false;
        match result {
            Ok(mut view) => {
                prepend_parent_entry(&mut view.entries, view.parent.as_deref());
                self.current = Some(view.path);
                self.parent = view.parent;
                self.entries = view.entries;
                self.selected = None;
                self.error = None;
            }
            Err(message) => {
                self.error = Some(message);
            }
        }
        true
    }

    /// Moves selection across directory entries only, clamping at both ends.
    pub fn move_selection(&mut self, down: bool) {
        self.selected = step_selection(&self.entries, self.selected, down);
    }

    /// Returns the currently selected directory entry.
    #[must_use]
    pub fn selected_directory(&self) -> Option<&DirectoryEntry> {
        selected_directory(&self.entries, self.selected)
    }

    /// Clears the error when ascending from the filesystem root is refused.
    pub fn set_root_error(&mut self) {
        self.error = Some("Cannot go up: already at the filesystem root.".to_string());
    }
}

/// Adds the synthetic parent entry at the top of a listing.
pub fn prepend_parent_entry(entries: &mut Vec<DirectoryEntry>, parent: Option<&Path>) {
    if let Some(parent) = parent {
        entries.insert(
            0,
            DirectoryEntry {
                name: PARENT_ENTRY.to_string(),
                path: parent.to_path_buf(),
                kind: DirectoryEntryKind::Dir,
                is_link: false,
            },
        );
    }
}

/// Returns the selected entry when it is a selectable directory.
#[must_use]
pub fn selected_directory(
    entries: &[DirectoryEntry],
    selected: Option<usize>,
) -> Option<&DirectoryEntry> {
    let entry = entries.get(selected?)?;
    (entry.kind == DirectoryEntryKind::Dir).then_some(entry)
}

/// Moves selection across directories only, clamping at both ends.
#[must_use]
pub fn step_selection(
    entries: &[DirectoryEntry],
    selected: Option<usize>,
    down: bool,
) -> Option<usize> {
    let directories: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| (entry.kind == DirectoryEntryKind::Dir).then_some(index))
        .collect();
    let first = directories.first().copied();
    let last = directories.last().copied();
    let position = selected.and_then(|index| directories.iter().position(|&dir| dir == index));
    if down {
        return position.map_or(first, |position| {
            directories
                .get(position + 1)
                .copied()
                .or_else(|| directories.get(position).copied())
        });
    }
    position.map_or(last, |position| {
        directories.get(position.saturating_sub(1)).copied()
    })
}

/// Whether an entry navigates immediately instead of confirming.
#[must_use]
pub fn enters_immediately(entry: &DirectoryEntry) -> bool {
    entry.name == PARENT_ENTRY || (entry.kind == DirectoryEntryKind::Dir && entry.is_link)
}

/// Splits an absolute backend path into breadcrumb labels and paths.
#[must_use]
pub fn path_crumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut crumbs = Vec::new();
    let mut collected = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::ParentDir => {
                collected.push(component.as_os_str());
            }
            Component::RootDir => {
                collected.push(component.as_os_str());
                crumbs.push((collected.display().to_string(), collected.clone()));
            }
            Component::CurDir => {}
            Component::Normal(part) => {
                collected.push(part);
                crumbs.push((part.to_string_lossy().into_owned(), collected.clone()));
            }
        }
    }
    crumbs
}

#[cfg(test)]
mod tests {
    use super::{
        PARENT_ENTRY, PickerPurpose, PickerState, enters_immediately, path_crumbs,
        prepend_parent_entry, selected_directory, step_selection,
    };
    use rin_core::{DirectoryEntry, DirectoryEntryKind, DirectoryView};
    use std::path::{Path, PathBuf};

    fn entry(name: &str, kind: DirectoryEntryKind, is_link: bool) -> DirectoryEntry {
        DirectoryEntry {
            name: name.to_string(),
            path: PathBuf::from(format!("/{name}")),
            kind,
            is_link,
        }
    }

    fn entries() -> Vec<DirectoryEntry> {
        vec![
            entry("dir-a", DirectoryEntryKind::Dir, false),
            entry("file.txt", DirectoryEntryKind::File, false),
            entry("dir-b", DirectoryEntryKind::Dir, true),
            entry("file-2", DirectoryEntryKind::File, false),
        ]
    }

    #[test]
    fn selection_moves_between_directories_only() {
        let entries = entries();
        assert_eq!(
            selected_directory(&entries, None).map(|entry| entry.name.as_str()),
            None
        );
        assert_eq!(
            selected_directory(&entries, Some(1)).map(|entry| entry.name.as_str()),
            None
        );
        assert_eq!(
            selected_directory(&entries, Some(0)).map(|entry| entry.name.as_str()),
            Some("dir-a")
        );
        assert_eq!(step_selection(&entries, None, true), Some(0));
        assert_eq!(step_selection(&entries, Some(0), true), Some(2));
        assert_eq!(step_selection(&entries, Some(2), true), Some(2));
        assert_eq!(step_selection(&entries, Some(2), false), Some(0));
        assert_eq!(step_selection(&entries, Some(0), false), Some(0));
        assert_eq!(step_selection(&entries, None, false), Some(2));
    }

    #[test]
    fn prepends_parent_entry_and_detects_links() {
        let parent = PathBuf::from("/parent");
        let mut entries = entries();
        prepend_parent_entry(&mut entries, Some(&parent));
        assert_eq!(entries[0].name, PARENT_ENTRY);
        assert_eq!(entries[0].path, parent);
        assert!(enters_immediately(&entries[0]));
        assert!(!enters_immediately(&entries[1]));
        assert!(enters_immediately(&entries[3]));
        assert!(!enters_immediately(&entries[2]));
        let mut root = entries.clone();
        root.clear();
        prepend_parent_entry(&mut root, None);
        assert_eq!(root, Vec::<DirectoryEntry>::new());
    }

    #[test]
    fn error_keeps_previous_listing_and_stale_requests_are_ignored() {
        let mut picker = PickerState::new(PickerPurpose::AddPinnedDirectory);
        let mut working = entries();
        working.truncate(1);
        let view = DirectoryView {
            path: PathBuf::from("/work"),
            parent: Some(PathBuf::from("/")),
            entries: working,
        };
        picker.pending = 7;
        picker.loading = true;
        assert!(picker.apply_directory(7, Ok(view)));
        assert_eq!(picker.current.as_deref(), Some(Path::new("/work")));
        assert_eq!(picker.entries.len(), 2);
        assert_eq!(picker.entries[0].name, PARENT_ENTRY);
        let previous_len = picker.entries.len();

        picker.pending = 8;
        picker.loading = true;
        assert!(!picker.apply_directory(7, Err("stale".to_string())));
        assert!(picker.apply_directory(8, Err("denied".to_string())));
        assert_eq!(picker.error.as_deref(), Some("denied"));
        assert_eq!(picker.entries.len(), previous_len);
        assert_eq!(picker.current.as_deref(), Some(Path::new("/work")));
        assert!(!picker.loading);
    }

    #[test]
    fn builds_readable_path_crumbs() {
        let crumbs = path_crumbs(Path::new("/home/user"));
        assert!(
            crumbs.last().is_some_and(|(label, path)| {
                label == "user" && path == Path::new("/home/user")
            })
        );
        assert!(crumbs.len() >= 2);
    }
}
