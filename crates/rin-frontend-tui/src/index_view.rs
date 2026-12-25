//! Project index presentation helpers and overlay state.

use std::collections::{BTreeMap, BTreeSet};

use rin_core::{ProjectIndexReport, ProjectIndexState};

/// Largest number of indexed file paths expanded for one project.
pub const MAX_INDEX_FILES: usize = 300;

/// Mutable state of the Index overlay.
#[derive(Debug)]
pub struct IndexState {
    /// Selected project index in the report.
    pub selected: usize,
    /// Expanded project paths.
    pub expanded: BTreeSet<String>,
    /// First visible file-tree row of the selected expanded project.
    pub file_scroll: usize,
}

impl IndexState {
    /// Creates overlay state selected at one project index.
    #[must_use]
    pub const fn new(selected: usize) -> Self {
        Self {
            selected,
            expanded: BTreeSet::new(),
            file_scroll: 0,
        }
    }

    /// Toggles expansion of one project path and resets file scrolling.
    pub fn toggle_expanded(&mut self, path: &str) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_string());
        }
        self.file_scroll = 0;
    }

    /// Returns whether a project path is expanded.
    #[must_use]
    pub fn is_expanded(&self, path: &str) -> bool {
        self.expanded.contains(path)
    }
}

/// One rendered row of an indexed file tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTreeRow {
    /// Nesting depth.
    pub depth: usize,
    /// Directory or file name.
    pub name: String,
    /// Whether the row is a directory.
    pub is_dir: bool,
}

#[derive(Default)]
struct Tree {
    directories: BTreeMap<String, Self>,
    files: Vec<String>,
}

/// Builds a prefix tree of indexed files, capped at `max_files` paths.
///
/// Returns the flattened rows and how many additional paths were omitted.
#[must_use]
pub fn file_tree_rows(files: &[String], max_files: usize) -> (Vec<FileTreeRow>, usize) {
    let mut root = Tree::default();
    for file in files.iter().take(max_files) {
        let mut parts = file.split('/').filter(|part| !part.is_empty()).peekable();
        let mut node = &mut root;
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                node = node.directories.entry(part.to_string()).or_default();
            } else {
                node.files.push(part.to_string());
            }
        }
    }
    let mut rows = Vec::new();
    push_tree(&root, 0, &mut rows);
    let remaining = files.len().saturating_sub(max_files);
    (rows, remaining)
}

/// Appends prefix-tree rows with directories before files at each level.
fn push_tree(node: &Tree, depth: usize, rows: &mut Vec<FileTreeRow>) {
    for (name, child) in &node.directories {
        rows.push(FileTreeRow {
            depth,
            name: name.clone(),
            is_dir: true,
        });
        push_tree(child, depth + 1, rows);
    }
    for name in &node.files {
        rows.push(FileTreeRow {
            depth,
            name: name.clone(),
            is_dir: false,
        });
    }
}

/// Returns the status label shown by the Index overlay.
#[must_use]
pub const fn status_label(state: ProjectIndexState) -> &'static str {
    match state {
        ProjectIndexState::Missing => "Not built",
        ProjectIndexState::Building => "Indexing",
        ProjectIndexState::Ready => "Ready",
        ProjectIndexState::Partial => "Partial",
        ProjectIndexState::Remote => "Remote",
    }
}

/// Returns the status detail line shown under one project path.
#[must_use]
pub fn status_detail(report: &ProjectIndexReport) -> String {
    match report.state {
        ProjectIndexState::Ready => format!(
            "{} indexed, {}",
            report.indexed_files,
            format_bytes(report.indexed_bytes)
        ),
        ProjectIndexState::Partial => format!(
            "{} of {} indexed, {}",
            report.indexed_files,
            report.scanned_files,
            format_bytes(report.indexed_bytes)
        ),
        ProjectIndexState::Remote => "Remote project, not indexed locally".to_string(),
        ProjectIndexState::Missing => "Index has not been built yet".to_string(),
        ProjectIndexState::Building => format!("Scanning {} files...", report.scanned_files),
    }
}

/// Formats a byte count with one decimal place above each binary unit.
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{}.{} KB", bytes / KB, bytes % KB * 10 / KB)
    } else if bytes < GB {
        format!("{}.{} MB", bytes / MB, bytes % MB * 10 / MB)
    } else {
        format!("{}.{} GB", bytes / GB, bytes % GB * 10 / GB)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        IndexState, MAX_INDEX_FILES, file_tree_rows, format_bytes, status_detail, status_label,
    };
    use rin_core::{ProjectIndexReport, ProjectIndexState};

    #[test]
    fn builds_directory_tree_rows_and_caps_files() {
        let files = vec![
            "src/main.rs".to_string(),
            "src/lib.rs".to_string(),
            "README.md".to_string(),
        ];
        let (rows, remaining) = file_tree_rows(&files, 10);
        assert_eq!(remaining, 0);
        assert_eq!(
            rows.iter()
                .map(|row| (row.depth, row.name.as_str(), row.is_dir))
                .collect::<Vec<_>>(),
            vec![
                (0, "src", true),
                (1, "main.rs", false),
                (1, "lib.rs", false),
                (0, "README.md", false),
            ]
        );
        let many: Vec<String> = (0..301).map(|index| format!("f{index}.rs")).collect();
        let (rows, remaining) = file_tree_rows(&many, MAX_INDEX_FILES);
        assert_eq!(rows.len(), MAX_INDEX_FILES);
        assert_eq!(remaining, 1);
    }

    #[test]
    fn formats_status_and_bytes() {
        let report = ProjectIndexReport {
            path: "/project".to_string(),
            state: ProjectIndexState::Partial,
            scanned_files: 10,
            indexed_files: 7,
            indexed_bytes: 1536,
            files: Vec::new(),
        };
        assert_eq!(status_label(report.state), "Partial");
        assert_eq!(status_detail(&report), "7 of 10 indexed, 1.5 KB");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        let mut state = IndexState::new(1);
        state.toggle_expanded("/project");
        assert!(state.is_expanded("/project"));
        state.file_scroll = 4;
        state.toggle_expanded("/project");
        assert!(!state.is_expanded("/project"));
        assert_eq!(state.file_scroll, 0);
    }
}
