//! Sessions overlay rows, stable selection targets and session and MCP forms.
//!
//! Rows are rebuilt from backend state on every draw, so selection is stored as
//! a logical target instead of a row index that shifts when the tree changes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rin_core::{
    InternalMcpSummary, McpConfig, McpStatus, SessionNode, session_relative_path, validate_config,
};

use crate::input::TextInput;

/// Stable identity of a selectable Sessions overlay row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTarget {
    /// Pinned directory by index.
    Pinned(usize),
    /// Current session project by index.
    Project(usize),
    /// Configured or embedded MCP server by name.
    Mcp(String),
    /// Session tree folder by path.
    Folder(PathBuf),
    /// Session file by path.
    Session(PathBuf),
}

/// Visual content of one Sessions overlay row.
#[derive(Debug, Clone)]
pub enum SessionRowKind {
    /// Section heading.
    Header(&'static str),
    /// Pinned directory row.
    Pinned {
        /// Index in the pinned directory list.
        index: usize,
        /// Raw path or SSH address.
        path: String,
    },
    /// Current session project row.
    Project {
        /// Index in the session front matter project list.
        index: usize,
        /// Project directory path or SSH address.
        path: String,
    },
    /// MCP server row.
    Mcp {
        /// Server name.
        name: String,
        /// Observed status, always connected for embedded servers.
        status: McpStatus,
        /// Whether the server is embedded in Rin.
        internal: bool,
    },
    /// Session tree folder row.
    Folder {
        /// Folder path.
        path: PathBuf,
        /// Display name.
        name: String,
        /// Tree depth.
        depth: usize,
        /// Whether the folder's children are hidden.
        collapsed: bool,
    },
    /// Session file row.
    Session {
        /// File path.
        path: PathBuf,
        /// Display name.
        name: String,
        /// Tree depth.
        depth: usize,
        /// Whether this is the active session.
        current: bool,
        /// Whether multi-select is checked.
        checked: bool,
    },
}

/// One flattened row of the Sessions overlay.
#[derive(Debug, Clone)]
pub struct SessionRow {
    /// Selectable target, absent for section headers.
    pub target: Option<SessionTarget>,
    /// Row display data.
    pub kind: SessionRowKind,
}

/// Borrowed backend state needed to flatten Sessions rows.
pub struct SessionsInput<'a> {
    /// Pinned directories.
    pub pinned_dirs: &'a [String],
    /// Current session projects.
    pub projects: &'a [String],
    /// Configured MCP servers.
    pub mcp_configs: &'a [McpConfig],
    /// Embedded MCP servers.
    pub mcp_internal: &'a [InternalMcpSummary],
    /// Observed MCP statuses.
    pub mcp_status: &'a BTreeMap<String, McpStatus>,
    /// Session library tree.
    pub tree: &'a [SessionNode],
    /// Collapsed folder paths.
    pub collapsed: &'a BTreeSet<PathBuf>,
    /// Checked session paths.
    pub checked: &'a BTreeSet<PathBuf>,
    /// Active session path.
    pub current_session: Option<&'a Path>,
}

/// Selection movement action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMove {
    /// Previous selectable row.
    Up,
    /// Next selectable row.
    Down,
    /// One page up.
    PageUp,
    /// One page down.
    PageDown,
    /// First selectable row.
    Home,
    /// Last selectable row.
    End,
}

/// Mutable Sessions overlay state.
#[derive(Debug)]
pub struct SessionsState {
    /// Selected stable target.
    pub selected: Option<SessionTarget>,
    /// Collapsed session folders.
    pub collapsed: BTreeSet<PathBuf>,
    /// Checked session files for bulk deletion.
    pub checked: BTreeSet<PathBuf>,
    /// Open form modal, if any.
    pub form: Option<SessionsForm>,
}

impl SessionsState {
    /// Creates the overlay state with the current session or first row selected.
    #[must_use]
    pub fn new(rows: &[SessionRow]) -> Self {
        Self {
            selected: initial_target(rows),
            collapsed: BTreeSet::new(),
            checked: BTreeSet::new(),
            form: None,
        }
    }

    /// Returns the selected row index and row, falling back when a target vanished.
    #[must_use]
    pub fn selected_row<'a>(&self, rows: &'a [SessionRow]) -> Option<(usize, &'a SessionRow)> {
        let index = resolve_selection(rows, self.selected.as_ref())?;
        Some((index, &rows[index]))
    }

    /// Moves selection across selectable rows, skipping section headers.
    pub fn move_selection(&mut self, rows: &[SessionRow], action: SelectionMove, page: usize) {
        let selectable: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.target.as_ref().map(|_| index))
            .collect();
        if selectable.is_empty() {
            self.selected = None;
            return;
        }
        let current_row = resolve_selection(rows, self.selected.as_ref());
        let position = current_row
            .and_then(|row_index| selectable.iter().position(|&index| index == row_index))
            .unwrap_or(0);
        let last = selectable.len().saturating_sub(1);
        let page = page.max(1);
        let next = match action {
            SelectionMove::Up => position.saturating_sub(1),
            SelectionMove::Down => position.saturating_add(1).min(last),
            SelectionMove::PageUp => position.saturating_sub(page),
            SelectionMove::PageDown => position.saturating_add(page).min(last),
            SelectionMove::Home => 0,
            SelectionMove::End => last,
        };
        self.selected.clone_from(&rows[selectable[next]].target);
    }
}

/// Flattens backend state into sectioned Sessions overlay rows.
#[must_use]
pub fn build_rows(input: &SessionsInput<'_>) -> Vec<SessionRow> {
    let mut rows = Vec::new();
    rows.push(header("Pinned directories"));
    for (index, path) in input.pinned_dirs.iter().enumerate() {
        rows.push(SessionRow {
            target: Some(SessionTarget::Pinned(index)),
            kind: SessionRowKind::Pinned {
                index,
                path: path.clone(),
            },
        });
    }
    rows.push(header("Projects"));
    for (index, path) in input.projects.iter().enumerate() {
        rows.push(SessionRow {
            target: Some(SessionTarget::Project(index)),
            kind: SessionRowKind::Project {
                index,
                path: path.clone(),
            },
        });
    }
    rows.push(header("MCP servers"));
    for internal in input.mcp_internal {
        rows.push(SessionRow {
            target: Some(SessionTarget::Mcp(internal.name.clone())),
            kind: SessionRowKind::Mcp {
                name: internal.name.clone(),
                status: McpStatus::Connected,
                internal: true,
            },
        });
    }
    for config in input.mcp_configs {
        rows.push(SessionRow {
            target: Some(SessionTarget::Mcp(config.name.clone())),
            kind: SessionRowKind::Mcp {
                name: config.name.clone(),
                status: input
                    .mcp_status
                    .get(&config.name)
                    .copied()
                    .unwrap_or(McpStatus::Stopped),
                internal: false,
            },
        });
    }
    rows.push(header("Sessions"));
    flatten_nodes(input.tree, 0, input, &mut rows);
    rows
}

/// Builds a section header row.
const fn header(title: &'static str) -> SessionRow {
    SessionRow {
        target: None,
        kind: SessionRowKind::Header(title),
    }
}

/// Appends flattened session tree rows, skipping children of collapsed folders.
fn flatten_nodes(
    nodes: &[SessionNode],
    depth: usize,
    input: &SessionsInput<'_>,
    rows: &mut Vec<SessionRow>,
) {
    for node in nodes {
        match node {
            SessionNode::Folder(folder) => {
                let collapsed = input.collapsed.contains(&folder.path);
                rows.push(SessionRow {
                    target: Some(SessionTarget::Folder(folder.path.clone())),
                    kind: SessionRowKind::Folder {
                        path: folder.path.clone(),
                        name: folder.name.clone(),
                        depth,
                        collapsed,
                    },
                });
                if !collapsed {
                    flatten_nodes(&folder.children, depth + 1, input, rows);
                }
            }
            SessionNode::Session(file) => {
                let path = file.path.clone();
                let current = input.current_session.is_some_and(|active| active == path);
                let checked = input.checked.contains(&path);
                rows.push(SessionRow {
                    target: Some(SessionTarget::Session(path.clone())),
                    kind: SessionRowKind::Session {
                        path,
                        name: file.name.clone(),
                        depth,
                        current,
                        checked,
                    },
                });
            }
        }
    }
}

/// Finds the row matching a stable target.
#[must_use]
pub fn resolve_selection(rows: &[SessionRow], selected: Option<&SessionTarget>) -> Option<usize> {
    if let Some(target) = selected
        && let Some(index) = rows
            .iter()
            .position(|row| row.target.as_ref() == Some(target))
    {
        return Some(index);
    }
    rows.iter().position(|row| row.target.is_some())
}

/// Chooses the current session row, or the first selectable row.
#[must_use]
pub fn initial_target(rows: &[SessionRow]) -> Option<SessionTarget> {
    rows.iter()
        .find(|row| matches!(row.kind, SessionRowKind::Session { current: true, .. }))
        .and_then(|row| row.target.clone())
        .or_else(|| rows.iter().find_map(|row| row.target.clone()))
}

/// Reads one form field value.
fn field_value(form: &SessionsForm, index: usize) -> String {
    form.fields
        .get(index)
        .map_or_else(String::new, |field| field.input.value().trim().to_string())
}

/// Kind of inline Sessions form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionsFormKind {
    /// New session name form.
    NewSession,
    /// New pinned directory path form.
    NewDirectory,
    /// Rename an existing session file.
    RenameSession(PathBuf),
    /// Move an existing session file into a session folder.
    MoveSession(PathBuf),
    /// Create or edit one MCP server config.
    Mcp {
        /// Previous config name when editing.
        editing: Option<String>,
        /// Existing headers preserved across edits.
        headers: BTreeMap<String, String>,
    },
}

/// One labeled form input.
#[derive(Debug)]
pub struct FormField {
    /// Field label.
    pub label: &'static str,
    /// Single-line input state.
    pub input: TextInput,
}

/// Sessions or MCP form modal state.
#[derive(Debug)]
pub struct SessionsForm {
    /// What the form submits.
    pub kind: SessionsFormKind,
    /// Fields in Tab order.
    pub fields: Vec<FormField>,
    /// Active field index.
    pub active: usize,
    /// Validation or backend command error shown at the bottom.
    pub error: Option<String>,
    /// Whether the MCP form is waiting for the backend event.
    pub fetching: bool,
}

impl SessionsForm {
    /// Creates a new session form.
    #[must_use]
    pub fn new_session() -> Self {
        Self::single(
            SessionsFormKind::NewSession,
            "Session name or folder/name (optional)",
            "",
        )
    }

    /// Creates a new pinned directory form.
    #[must_use]
    pub fn new_directory() -> Self {
        Self::single(SessionsFormKind::NewDirectory, "Directory path", "")
    }

    /// Creates a session rename form with the default relative name prefilled.
    #[must_use]
    pub fn rename_session(path: PathBuf, default_name: &str) -> Self {
        Self::single(
            SessionsFormKind::RenameSession(path),
            "Session name",
            default_name,
        )
    }

    /// Creates a move form with the current relative parent prefilled.
    #[must_use]
    pub fn move_session(path: PathBuf, default_directory: &str) -> Self {
        Self::single(
            SessionsFormKind::MoveSession(path),
            "Destination folder under sessions root",
            default_directory,
        )
    }

    /// Creates an MCP form from an existing config or empty defaults.
    #[must_use]
    pub fn mcp(editing: Option<String>, config: Option<&McpConfig>) -> Self {
        let headers = config.map_or_else(BTreeMap::new, |entry| entry.headers.clone());
        let name = config.map_or("", |entry| entry.name.as_str());
        let url = config.map_or("", |entry| entry.url.as_str());
        let start = config
            .and_then(|entry| entry.start.as_deref())
            .unwrap_or_default();
        let stop = config
            .and_then(|entry| entry.stop.as_deref())
            .unwrap_or_default();
        let process = config
            .and_then(|entry| entry.process.as_deref())
            .unwrap_or_default();
        let cwd = config.map_or("project", |entry| entry.cwd.as_str());
        Self {
            kind: SessionsFormKind::Mcp { editing, headers },
            fields: vec![
                field("Name", name),
                field("HTTP address", url),
                field("Start command", start),
                field("Stop command", stop),
                field("Process name", process),
                field("Working directory", cwd),
            ],
            active: 0,
            error: None,
            fetching: false,
        }
    }

    /// Builds a one-field form.
    fn single(kind: SessionsFormKind, label: &'static str, value: &str) -> Self {
        Self {
            kind,
            fields: vec![field(label, value)],
            active: 0,
            error: None,
            fetching: false,
        }
    }

    /// Returns the form title shown in the modal border.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        match self.kind {
            SessionsFormKind::NewSession => "New session",
            SessionsFormKind::NewDirectory => "New pinned directory",
            SessionsFormKind::RenameSession(_) => "Rename session",
            SessionsFormKind::MoveSession(_) => "Move session",
            SessionsFormKind::Mcp {
                editing: Some(_), ..
            } => "Edit MCP server",
            SessionsFormKind::Mcp { editing: None, .. } => "New MCP server",
        }
    }

    /// Returns whether Ctrl+B opens the backend directory picker from this form.
    #[must_use]
    pub const fn is_directory_form(&self) -> bool {
        matches!(
            self.kind,
            SessionsFormKind::NewDirectory | SessionsFormKind::MoveSession(_)
        )
    }

    /// Returns whether this form is an MCP config form.
    #[must_use]
    pub const fn is_mcp(&self) -> bool {
        matches!(self.kind, SessionsFormKind::Mcp { .. })
    }

    /// Returns whether this form is waiting for an MCP save event.
    #[must_use]
    pub const fn is_fetching_mcp(&self) -> bool {
        self.fetching && self.is_mcp()
    }

    /// Returns the active form input mutably.
    pub fn active_input_mut(&mut self) -> Option<&mut TextInput> {
        self.fields
            .get_mut(self.active)
            .map(|field| &mut field.input)
    }

    /// Moves focus to the next or previous field, wrapping at both ends.
    pub const fn next_field(&mut self, forward: bool) {
        let len = self.fields.len();
        if len == 0 {
            return;
        }
        self.active = if forward {
            (self.active + 1) % len
        } else {
            (self.active + len - 1) % len
        };
    }

    /// Returns the value of one field as trimmed text.
    #[must_use]
    pub fn value(&self, index: usize) -> String {
        field_value(self, index)
    }

    /// Builds and validates an MCP config from the form fields.
    ///
    /// # Errors
    ///
    /// Returns every validation message, or a message when this is not an MCP form.
    pub fn mcp_config(&self) -> Result<(Option<String>, McpConfig), Vec<String>> {
        let SessionsFormKind::Mcp { editing, headers } = &self.kind else {
            return Err(vec!["Not an MCP config form".to_string()]);
        };
        let non_empty = |value: String| (!value.is_empty()).then_some(value);
        let cwd = match self.value(5) {
            value if value.is_empty() => "project".to_string(),
            value => value,
        };
        let config = McpConfig {
            name: self.value(0),
            url: self.value(1),
            headers: headers.clone(),
            start: non_empty(self.value(2)),
            stop: non_empty(self.value(3)),
            process: non_empty(self.value(4)),
            cwd,
        };
        validate_config(&config)?;
        Ok((editing.clone(), config))
    }
}

/// Creates one single-line form field.
fn field(label: &'static str, value: &str) -> FormField {
    let mut input = TextInput::new(false);
    input.set_text(value);
    FormField { label, input }
}

/// Returns the default session name relative to the sessions root.
#[must_use]
pub fn rename_default(root: Option<&Path>, path: &Path) -> String {
    root.and_then(|root| session_relative_path(root, path))
        .or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

/// Formats a directory relative to the sessions root with forward slashes.
#[must_use]
pub fn relative_directory(root: &Path, directory: &Path) -> String {
    let Ok(relative) = directory.strip_prefix(root) else {
        return String::new();
    };
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            std::path::Component::ParentDir => Some("..".to_string()),
            _ => None,
        })
        .collect();
    parts.join("/")
}

/// Resolves a move form input into an absolute directory under the sessions root.
///
/// # Errors
///
/// Returns a message when a relative path is given without a known sessions root.
pub fn resolve_move_directory(root: Option<&Path>, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return root
            .map(Path::to_path_buf)
            .ok_or_else(|| "Cannot determine the sessions root".to_string());
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        return Ok(path);
    }
    let root = root.ok_or_else(|| "Cannot determine the sessions root".to_string())?;
    Ok(root.join(path))
}

#[cfg(test)]
mod tests {
    use super::{
        SelectionMove, SessionRowKind, SessionTarget, SessionsForm, SessionsInput, SessionsState,
        build_rows, initial_target, relative_directory, rename_default, resolve_move_directory,
    };
    use rin_core::{
        InternalMcpSummary, McpConfig, McpStatus, SessionFile, SessionFolder, SessionNode,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    fn mcp_config(name: &str) -> McpConfig {
        McpConfig {
            name: name.to_string(),
            url: "http://127.0.0.1:9000/mcp".to_string(),
            headers: BTreeMap::new(),
            start: None,
            stop: None,
            process: None,
            cwd: "project".to_string(),
        }
    }

    fn sample_tree() -> Vec<SessionNode> {
        vec![
            SessionNode::Session(SessionFile {
                name: "root".to_string(),
                path: PathBuf::from("/sessions/root.md"),
            }),
            SessionNode::Folder(SessionFolder {
                name: "work".to_string(),
                path: PathBuf::from("/sessions/work"),
                children: vec![SessionNode::Session(SessionFile {
                    name: "task".to_string(),
                    path: PathBuf::from("/sessions/work/task.md"),
                })],
            }),
        ]
    }

    #[test]
    fn flattens_sections_and_preserves_stable_selection() {
        let pinned = vec!["/home".to_string()];
        let projects = vec!["/project".to_string()];
        let internal = vec![InternalMcpSummary {
            name: "rin-mcp-manager".to_string(),
            description: "Manage servers".to_string(),
        }];
        let configs = vec![mcp_config("filesystem")];
        let mut status = BTreeMap::new();
        status.insert("filesystem".to_string(), McpStatus::Connected);
        let tree = sample_tree();
        let collapsed = BTreeSet::new();
        let checked = BTreeSet::new();
        let input = SessionsInput {
            pinned_dirs: &pinned,
            projects: &projects,
            mcp_configs: &configs,
            mcp_internal: &internal,
            mcp_status: &status,
            tree: &tree,
            collapsed: &collapsed,
            checked: &checked,
            current_session: Some(Path::new("/sessions/work/task.md")),
        };
        let rows = build_rows(&input);
        assert!(matches!(rows[0].kind, SessionRowKind::Header(_)));
        assert_eq!(rows[1].target, Some(SessionTarget::Pinned(0)));
        assert_eq!(rows[3].target, Some(SessionTarget::Project(0)));
        assert_eq!(
            rows[5].target,
            Some(SessionTarget::Mcp("rin-mcp-manager".to_string()))
        );
        assert_eq!(
            rows[6].target,
            Some(SessionTarget::Mcp("filesystem".to_string()))
        );
        assert_eq!(
            initial_target(&rows),
            Some(SessionTarget::Session(PathBuf::from(
                "/sessions/work/task.md"
            )))
        );
        let state = SessionsState::new(&rows);
        assert_eq!(
            state.selected_row(&rows).map(|(_, row)| row.target.clone()),
            Some(Some(SessionTarget::Session(PathBuf::from(
                "/sessions/work/task.md"
            ))))
        );
    }

    #[test]
    fn collapse_hides_children_and_navigation_skips_headers() {
        let tree = sample_tree();
        let collapsed = BTreeSet::from([PathBuf::from("/sessions/work")]);
        let pinned: Vec<String> = Vec::new();
        let projects: Vec<String> = Vec::new();
        let configs: Vec<McpConfig> = Vec::new();
        let internal: Vec<InternalMcpSummary> = Vec::new();
        let status = BTreeMap::new();
        let checked = BTreeSet::new();
        let input = SessionsInput {
            pinned_dirs: &pinned,
            projects: &projects,
            mcp_configs: &configs,
            mcp_internal: &internal,
            mcp_status: &status,
            tree: &tree,
            collapsed: &collapsed,
            checked: &checked,
            current_session: None,
        };
        let rows = build_rows(&input);
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(row.kind, SessionRowKind::Session { .. }))
                .count(),
            1
        );
        let mut state = SessionsState::new(&rows);
        state.selected = Some(SessionTarget::Session(PathBuf::from("/sessions/root.md")));
        state.move_selection(&rows, SelectionMove::Down, 10);
        assert_eq!(
            state.selected,
            Some(SessionTarget::Folder(PathBuf::from("/sessions/work")))
        );
        state.move_selection(&rows, SelectionMove::Up, 10);
        assert_eq!(
            state.selected,
            Some(SessionTarget::Session(PathBuf::from("/sessions/root.md")))
        );
        state.move_selection(&rows, SelectionMove::End, 10);
        assert_eq!(
            state.selected,
            Some(SessionTarget::Folder(PathBuf::from("/sessions/work")))
        );
    }

    #[test]
    fn resolves_move_paths_and_relative_names() {
        let root = Path::new("/sessions");
        assert_eq!(
            relative_directory(root, Path::new("/sessions/work")),
            "work"
        );
        assert_eq!(relative_directory(root, root), "");
        assert_eq!(relative_directory(Path::new("/sessions/work"), root), "");
        assert_eq!(
            resolve_move_directory(Some(root), ""),
            Ok(PathBuf::from("/sessions"))
        );
        assert_eq!(
            resolve_move_directory(Some(root), "work"),
            Ok(PathBuf::from("/sessions/work"))
        );
        let absolute = if cfg!(windows) {
            PathBuf::from("C:\\sessions\\x")
        } else {
            PathBuf::from("/abs/x")
        };
        assert_eq!(
            resolve_move_directory(Some(root), &absolute.display().to_string()),
            Ok(absolute)
        );
        assert!(resolve_move_directory(None, "work").is_err());
        assert_eq!(
            rename_default(Some(root), Path::new("/sessions/work/task.md")),
            "work/task"
        );
    }

    #[test]
    fn builds_and_validates_mcp_form() {
        let mut config = mcp_config("filesystem");
        config.headers.insert("X-Test".to_string(), "1".to_string());
        let form = SessionsForm::mcp(Some("filesystem".to_string()), Some(&config));
        assert_eq!(form.title(), "Edit MCP server");
        assert_eq!(form.fields.len(), 6);
        let (editing, built) = form.mcp_config().expect("valid config");
        assert_eq!(editing.as_deref(), Some("filesystem"));
        assert_eq!(built.headers.get("X-Test").map(String::as_str), Some("1"));
        assert_eq!(built.cwd, "project");
        let empty = SessionsForm::mcp(None, None);
        assert_eq!(empty.fields[5].input.value(), "project");
        let mut invalid = SessionsForm::mcp(None, None);
        invalid.fields[0].input.set_text("bad/name");
        assert!(invalid.mcp_config().is_err());
        let mut directory = SessionsForm::move_session(PathBuf::from("/a.md"), "work");
        assert!(directory.is_directory_form());
        directory.active = 0;
        directory.next_field(true);
        assert_eq!(directory.active, 0);
    }

    #[test]
    fn session_form_defaults_and_tab_order() {
        let mut form = SessionsForm::new_session();
        assert_eq!(form.title(), "New session");
        assert_eq!(form.fields.len(), 1);
        form.next_field(true);
        assert_eq!(form.active, 0);
        let mcp = SessionsForm::mcp(None, None);
        assert!(mcp.is_mcp());
        assert!(!mcp.is_fetching_mcp());
        let mut fetching = SessionsForm::mcp(None, None);
        fetching.fetching = true;
        assert!(fetching.is_fetching_mcp());
        let rename = SessionsForm::rename_session(PathBuf::from("/x/a.md"), "a");
        assert_eq!(rename.fields[0].input.value(), "a");
        let move_form = SessionsForm::move_session(PathBuf::from("/x/a.md"), "work");
        assert_eq!(move_form.fields[0].input.value(), "work");
    }
}
