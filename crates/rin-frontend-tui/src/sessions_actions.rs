//! Sessions overlay actions, session and MCP forms, and directory picker flow.
//!
//! Backend commands use the same shapes as the GUI. Directory listings are
//! requested with an application-level identifier so stale replies are ignored.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rin_core::{CommandBody, McpConfig};

use crate::app::{App, Overlay};
use crate::interactions::edit_single_line;
use crate::picker::{self, PickerPurpose, PickerState};
use crate::sessions::{
    self, SelectionMove, SessionRow, SessionRowKind, SessionsForm, SessionsFormKind, SessionsInput,
    SessionsState,
};
use crate::state;

/// How often the open Sessions overlay probes MCP reachability.
const MCP_POLL: Duration = Duration::from_secs(2);

/// Validated action produced by a Sessions form.
enum FormSubmission {
    /// Create a session, empty names create the draft.
    CreateSession(String),
    /// Add one pinned directory.
    AddPinnedDirectory(String),
    /// Rename one session file.
    RenameSession(PathBuf, String),
    /// Move one session file into an absolute directory.
    MoveSession(PathBuf, PathBuf),
    /// Save an MCP config with its previous name when editing.
    SaveMcp {
        previous: Option<String>,
        config: McpConfig,
    },
}

impl App {
    /// Builds Sessions overlay rows from the current backend view.
    #[must_use]
    pub(crate) fn sessions_rows(&self) -> Vec<SessionRow> {
        sessions::build_rows(&SessionsInput {
            pinned_dirs: &self.pinned_dirs,
            projects: &self.session.front.projects,
            mcp_configs: &self.mcp_configs,
            mcp_internal: &self.mcp_internal,
            mcp_status: &self.mcp_status,
            tree: &self.tree,
            collapsed: match &self.overlay {
                Overlay::Sessions(state) => &state.collapsed,
                _ => &EMPTY_PATHS,
            },
            checked: match &self.overlay {
                Overlay::Sessions(state) => &state.checked,
                _ => &EMPTY_PATHS,
            },
            current_session: self.current_session.as_deref(),
        })
    }

    /// Returns whether the open Sessions workflow needs its periodic MCP probe.
    pub(crate) fn poll_sessions_mcp(&mut self) -> bool {
        let active = matches!(self.overlay, Overlay::Sessions(_) | Overlay::Picker(_));
        if !active {
            self.next_mcp_probe = None;
            return false;
        }
        let now = Instant::now();
        let due = self.next_mcp_probe.is_some_and(|next| now >= next);
        if self.next_mcp_probe.is_none() {
            self.next_mcp_probe = Some(now + MCP_POLL);
            return false;
        }
        if due {
            self.next_mcp_probe = Some(now + MCP_POLL);
            self.send_command(CommandBody::ProbeMcpStatus);
            return true;
        }
        false
    }

    /// Opens the Sessions overlay and refreshes its tree and MCP statuses.
    pub(crate) fn open_sessions(&mut self) {
        let rows = self.sessions_rows();
        self.overlay = Overlay::Sessions(SessionsState::new(&rows));
        self.sessions_return = None;
        self.next_mcp_probe = Some(Instant::now() + MCP_POLL);
        self.send_command(CommandBody::RefreshTree);
        self.send_command(CommandBody::ProbeMcpStatus);
    }

    /// Handles keys while the Sessions overlay is active.
    pub(crate) fn handle_sessions_key(&mut self, key: KeyEvent) {
        let form_open = matches!(&self.overlay, Overlay::Sessions(state) if state.form.is_some());
        if form_open {
            self.handle_sessions_form_key(key);
            return;
        }
        if !key.modifiers.is_empty() && !matches!(key.code, KeyCode::F(_)) {
            return;
        }
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => self.move_sessions_selection(SelectionMove::Up),
            KeyCode::Down => self.move_sessions_selection(SelectionMove::Down),
            KeyCode::PageUp => self.move_sessions_selection(SelectionMove::PageUp),
            KeyCode::PageDown => self.move_sessions_selection(SelectionMove::PageDown),
            KeyCode::Home => self.move_sessions_selection(SelectionMove::Home),
            KeyCode::End => self.move_sessions_selection(SelectionMove::End),
            KeyCode::Enter => self.activate_sessions_row(),
            KeyCode::Char('n') => self.open_sessions_form(SessionsForm::new_session()),
            KeyCode::Char('a') => self.open_sessions_form(SessionsForm::new_directory()),
            KeyCode::Char('b') => self.open_picker(PickerPurpose::AddPinnedDirectory),
            KeyCode::Char('c') => self.open_sessions_form(SessionsForm::mcp(None, None)),
            KeyCode::Char('e') => self.edit_sessions_row(),
            KeyCode::Char('m') => self.move_selected_session(),
            KeyCode::Char(' ') => self.toggle_session_check(),
            KeyCode::Char('d') => self.delete_sessions_row(),
            KeyCode::Char('s') => self.stop_selected_mcp(),
            KeyCode::Char('f') => self.fork_current_session(),
            KeyCode::Char('o') => self.open_session_folder(),
            KeyCode::F(5) => self.refresh_sessions(),
            _ => {}
        }
    }

    /// Moves Sessions selection and keeps stable targets instead of row indices.
    fn move_sessions_selection(&mut self, action: SelectionMove) {
        let rows = self.sessions_rows();
        let page = self.viewport_height.max(1);
        if let Overlay::Sessions(state) = &mut self.overlay {
            state.move_selection(&rows, action, page);
        }
    }

    /// Returns the selected Sessions row as an owned copy.
    fn selected_sessions_row(&self) -> Option<SessionRow> {
        let rows = self.sessions_rows();
        let Overlay::Sessions(state) = &self.overlay else {
            return None;
        };
        state.selected_row(&rows).map(|(_, row)| row.clone())
    }

    /// Opens one Sessions form in the active overlay.
    fn open_sessions_form(&mut self, form: SessionsForm) {
        if let Overlay::Sessions(state) = &mut self.overlay {
            state.form = Some(form);
        }
    }

    /// Activates the selected Sessions row according to its kind.
    fn activate_sessions_row(&mut self) {
        let Some(row) = self.selected_sessions_row() else {
            return;
        };
        match row.kind {
            SessionRowKind::Pinned { path, .. } => {
                self.send_command(CommandBody::AddProject { path });
                self.overlay = Overlay::None;
            }
            SessionRowKind::Project { index, .. } => self.open_index_at(index),
            SessionRowKind::Mcp { name, .. } => {
                self.send_command(CommandBody::AddMcpUsage { name });
            }
            SessionRowKind::Folder {
                path, collapsed, ..
            } => {
                if let Overlay::Sessions(state) = &mut self.overlay {
                    if collapsed {
                        state.collapsed.remove(&path);
                    } else {
                        state.collapsed.insert(path);
                    }
                }
            }
            SessionRowKind::Session { path, .. } => {
                self.send_command(CommandBody::SelectSession { path });
                self.overlay = Overlay::None;
            }
            SessionRowKind::Header(_) => {}
        }
    }

    /// Opens the MCP or rename form for the selected row.
    fn edit_sessions_row(&mut self) {
        let Some(row) = self.selected_sessions_row() else {
            return;
        };
        match row.kind {
            SessionRowKind::Mcp {
                name,
                internal: false,
                ..
            } => {
                let Some(config) = self
                    .mcp_configs
                    .iter()
                    .find(|config| config.name == name)
                    .cloned()
                else {
                    return;
                };
                self.open_sessions_form(SessionsForm::mcp(Some(name), Some(&config)));
            }
            SessionRowKind::Session { path, .. } => {
                let default = sessions::rename_default(self.sessions_root.as_deref(), &path);
                self.open_sessions_form(SessionsForm::rename_session(path, &default));
            }
            _ => {}
        }
    }

    /// Opens the move form for the selected session, falling back to the active session.
    fn move_selected_session(&mut self) {
        let selected = self.selected_sessions_row().and_then(|row| match row.kind {
            SessionRowKind::Session { path, .. } => Some(path),
            _ => None,
        });
        let Some(path) = selected.or_else(|| self.current_session.clone()) else {
            return;
        };
        let default = self
            .sessions_root
            .as_deref()
            .map_or_else(String::new, |root| {
                path.parent().map_or_else(String::new, |parent| {
                    sessions::relative_directory(root, parent)
                })
            });
        self.open_sessions_form(SessionsForm::move_session(path, &default));
    }

    /// Toggles bulk deletion checkbox for the selected session row.
    fn toggle_session_check(&mut self) {
        let Some(SessionRowKind::Session { path, .. }) =
            self.selected_sessions_row().map(|row| row.kind)
        else {
            return;
        };
        if let Overlay::Sessions(state) = &mut self.overlay
            && !state.checked.remove(&path)
        {
            state.checked.insert(path);
        }
    }

    /// Deletes checked sessions or the selected pinned, project, MCP or session row.
    fn delete_sessions_row(&mut self) {
        let checked: Vec<PathBuf> = match &self.overlay {
            Overlay::Sessions(state) => state.checked.iter().cloned().collect(),
            _ => Vec::new(),
        };
        if !checked.is_empty() {
            self.delete_session_paths(&checked);
            return;
        }
        let Some(row) = self.selected_sessions_row() else {
            return;
        };
        match row.kind {
            SessionRowKind::Pinned { index, .. } => {
                self.send_command(CommandBody::RemovePinnedDirectory { index });
            }
            SessionRowKind::Project { index, .. } => {
                self.send_command(CommandBody::RemoveProject { index });
            }
            SessionRowKind::Mcp {
                name,
                internal: false,
                ..
            } => {
                self.send_command(CommandBody::DeleteMcpConfig { name });
            }
            SessionRowKind::Session { path, .. } => self.delete_session_paths(&[path]),
            SessionRowKind::Header(_)
            | SessionRowKind::Mcp { internal: true, .. }
            | SessionRowKind::Folder { .. } => {}
        }
    }

    /// Stops and deletes the current session first when active, then sends `DeleteSessions`.
    fn delete_session_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let deleting_current = self
            .current_session
            .as_ref()
            .is_some_and(|current| paths.iter().any(|path| path == current));
        if deleting_current && (self.runtime.live || self.runtime.compacting) {
            self.runtime.pending_confirm = None;
            self.send_command(CommandBody::Stop);
        }
        self.send_command(CommandBody::DeleteSessions {
            paths: paths.to_vec(),
        });
        if let Overlay::Sessions(state) = &mut self.overlay {
            state.checked.clear();
        }
    }

    /// Stops the selected configured MCP server when it has a process name.
    fn stop_selected_mcp(&mut self) {
        let Some(SessionRowKind::Mcp {
            name,
            internal: false,
            ..
        }) = self.selected_sessions_row().map(|row| row.kind)
        else {
            return;
        };
        let can_stop = self
            .mcp_configs
            .iter()
            .find(|config| config.name == name)
            .is_some_and(|config| {
                config
                    .process
                    .as_deref()
                    .is_some_and(|process| !process.trim().is_empty())
            });
        if can_stop {
            self.send_command(CommandBody::StopMcpServer { name });
        }
    }

    /// Forks the whole current session and closes the overlay.
    fn fork_current_session(&mut self) {
        if self.runtime.live || self.runtime.compacting {
            return;
        }
        self.send_command(CommandBody::ForkSession { index: None });
        self.overlay = Overlay::None;
    }

    /// Opens the active session folder, or the sessions root, in the file manager.
    fn open_session_folder(&mut self) {
        let directory = self
            .current_session
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.sessions_root.clone());
        let Some(directory) = directory else {
            self.show_error("Cannot determine the sessions directory".to_string());
            return;
        };
        if let Err(error) = state::open_path(&directory) {
            self.show_error(format!("Cannot open `{}`: {error}", directory.display()));
        }
    }

    /// Refreshes the session tree and probes MCP servers immediately.
    fn refresh_sessions(&mut self) {
        self.next_mcp_probe = Some(Instant::now() + MCP_POLL);
        self.send_command(CommandBody::RefreshTree);
        self.send_command(CommandBody::ProbeMcpStatus);
    }

    /// Handles keys while a Sessions form modal is active.
    fn handle_sessions_form_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let directory_form = match &self.overlay {
            Overlay::Sessions(state) => state
                .form
                .as_ref()
                .is_some_and(SessionsForm::is_directory_form),
            _ => false,
        };
        if control && matches!(key.code, KeyCode::Char('b' | 'B')) && directory_form {
            self.open_directory_picker_from_form();
            return;
        }
        if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.close_sessions_form();
            return;
        }
        if alt {
            return;
        }
        match key.code {
            KeyCode::Esc => self.close_sessions_form(),
            KeyCode::Tab | KeyCode::BackTab => {
                let forward = matches!(key.code, KeyCode::Tab)
                    && !key.modifiers.contains(KeyModifiers::SHIFT);
                if let Overlay::Sessions(state) = &mut self.overlay
                    && let Some(form) = &mut state.form
                {
                    form.next_field(forward);
                }
            }
            KeyCode::Enter => self.submit_sessions_form(),
            _ if !control => {
                if let Overlay::Sessions(state) = &mut self.overlay
                    && let Some(form) = &mut state.form
                {
                    if let Some(input) = form.active_input_mut() {
                        edit_single_line(input, key);
                    }
                    form.error = None;
                }
            }
            _ => {}
        }
    }

    /// Opens the picker from a directory-capable form.
    fn open_directory_picker_from_form(&mut self) {
        let purpose = match &self.overlay {
            Overlay::Sessions(state) => match state.form.as_ref().map(|form| &form.kind) {
                Some(SessionsFormKind::MoveSession(_)) => PickerPurpose::MoveDirectory,
                _ => PickerPurpose::AddPinnedDirectory,
            },
            _ => return,
        };
        self.open_picker(purpose);
    }

    /// Closes the open Sessions form.
    fn close_sessions_form(&mut self) {
        if let Overlay::Sessions(state) = &mut self.overlay {
            state.form = None;
        }
    }

    /// Builds and validates the active Sessions form submission.
    fn build_form_submission(&self) -> Result<FormSubmission, String> {
        let Overlay::Sessions(state) = &self.overlay else {
            return Err("No form is open".to_string());
        };
        let Some(form) = &state.form else {
            return Err("No form is open".to_string());
        };
        match &form.kind {
            SessionsFormKind::NewSession => Ok(FormSubmission::CreateSession(form.value(0))),
            SessionsFormKind::NewDirectory => {
                let path = form.value(0);
                if path.is_empty() {
                    Err("Directory path is required".to_string())
                } else {
                    Ok(FormSubmission::AddPinnedDirectory(path))
                }
            }
            SessionsFormKind::RenameSession(path) => {
                let name = form.value(0);
                if name.is_empty() {
                    Err("Session name is required".to_string())
                } else {
                    Ok(FormSubmission::RenameSession(path.clone(), name))
                }
            }
            SessionsFormKind::MoveSession(path) => {
                let directory = sessions::resolve_move_directory(
                    self.sessions_root.as_deref(),
                    &form.value(0),
                )?;
                Ok(FormSubmission::MoveSession(path.clone(), directory))
            }
            SessionsFormKind::Mcp { .. } => form
                .mcp_config()
                .map(|(previous, config)| FormSubmission::SaveMcp { previous, config })
                .map_err(|errors| errors.join("; ")),
        }
    }

    /// Submits or validates the active Sessions form.
    fn submit_sessions_form(&mut self) {
        let submission = match self.build_form_submission() {
            Ok(submission) => submission,
            Err(error) => {
                if let Overlay::Sessions(state) = &mut self.overlay
                    && let Some(form) = &mut state.form
                {
                    form.error = Some(error);
                }
                return;
            }
        };
        match submission {
            FormSubmission::CreateSession(name) => {
                self.send_command(CommandBody::CreateSession { name });
                self.close_sessions_form();
            }
            FormSubmission::AddPinnedDirectory(path) => {
                self.send_command(CommandBody::AddPinnedDirectory { path });
                self.close_sessions_form();
            }
            FormSubmission::RenameSession(path, name) => {
                self.send_command(CommandBody::RenameSession { path, name });
                self.close_sessions_form();
            }
            FormSubmission::MoveSession(path, directory) => {
                self.send_command(CommandBody::MoveSession { path, directory });
                self.close_sessions_form();
            }
            FormSubmission::SaveMcp { previous, config } => {
                if let Overlay::Sessions(state) = &mut self.overlay
                    && let Some(form) = &mut state.form
                {
                    form.fetching = true;
                    form.error = None;
                }
                if let Err(error) = self
                    .backend
                    .send(CommandBody::SaveMcpConfig { previous, config })
                {
                    if let Overlay::Sessions(state) = &mut self.overlay
                        && let Some(form) = &mut state.form
                    {
                        form.fetching = false;
                        form.error = Some(error.clone());
                    }
                    self.show_error(error);
                }
            }
        }
    }

    /// Opens the backend directory picker while preserving Sessions state.
    fn open_picker(&mut self, purpose: PickerPurpose) {
        let previous = std::mem::replace(&mut self.overlay, Overlay::None);
        if let Overlay::Sessions(state) = previous {
            self.sessions_return = Some(state);
        } else {
            self.sessions_return = None;
        }
        let request = self.next_request_id();
        let mut picker = PickerState::new(purpose);
        picker.pending = request;
        picker.loading = true;
        self.overlay = Overlay::Picker(picker);
        self.next_mcp_probe = Some(Instant::now() + MCP_POLL);
        self.request_directory(request, None);
    }

    /// Returns the next nonzero request identifier for unicast backend replies.
    pub(crate) fn next_request_id(&mut self) -> u32 {
        self.next_request = self.next_request.wrapping_add(1).max(1);
        self.next_request
    }

    /// Sends one `ListDirectory` request and stores failure on the picker.
    fn request_directory(&mut self, request: u32, path: Option<PathBuf>) {
        let result = self
            .backend
            .send(CommandBody::ListDirectory { request, path });
        if let Err(error) = result {
            if let Overlay::Picker(state) = &mut self.overlay {
                state.loading = false;
                state.error = Some(error.clone());
            }
            self.show_error(error);
        }
    }

    /// Loads one directory path into the open picker.
    fn load_picker_path(&mut self, path: Option<PathBuf>) {
        let request = self.next_request_id();
        let result = self
            .backend
            .send(CommandBody::ListDirectory { request, path });
        let mut failure = None;
        if let Overlay::Picker(state) = &mut self.overlay {
            state.pending = request;
            state.loading = true;
            state.error = None;
            if let Err(error) = result {
                state.loading = false;
                state.error = Some(error.clone());
                failure = Some(error);
            }
        }
        if let Some(error) = failure {
            self.show_error(error);
        }
    }

    /// Handles keys while the directory picker overlay is active.
    pub(crate) fn handle_picker_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if control || alt {
            if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
                self.return_to_sessions();
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.return_to_sessions(),
            KeyCode::Up => {
                if let Overlay::Picker(state) = &mut self.overlay {
                    state.move_selection(false);
                }
            }
            KeyCode::Down => {
                if let Overlay::Picker(state) = &mut self.overlay {
                    state.move_selection(true);
                }
            }
            KeyCode::Left => self.picker_go_parent(),
            KeyCode::Right => self.picker_enter_selected(),
            KeyCode::Enter => self.picker_confirm_or_enter(),
            _ => {}
        }
    }

    /// Moves the picker to its parent or records the root error.
    fn picker_go_parent(&mut self) {
        let parent = match &self.overlay {
            Overlay::Picker(state) => state.parent.clone(),
            _ => None,
        };
        if let Some(parent) = parent {
            self.load_picker_path(Some(parent));
        } else if let Overlay::Picker(state) = &mut self.overlay {
            state.set_root_error();
        }
    }

    /// Enters the selected directory in the picker.
    fn picker_enter_selected(&mut self) {
        let entry = match &self.overlay {
            Overlay::Picker(state) => state.selected_directory().cloned(),
            _ => None,
        };
        if let Some(entry) = entry {
            self.load_picker_path(Some(entry.path));
        }
    }

    /// Confirms a normal directory or enters a link or parent entry.
    fn picker_confirm_or_enter(&mut self) {
        let entry = match &self.overlay {
            Overlay::Picker(state) => state.selected_directory().cloned(),
            _ => None,
        };
        let Some(entry) = entry else {
            return;
        };
        if picker::enters_immediately(&entry) {
            self.load_picker_path(Some(entry.path));
        } else {
            self.confirm_picker_path(&entry.path);
        }
    }

    /// Returns from the picker to Sessions, preserving the prior overlay state.
    fn return_to_sessions(&mut self) {
        let state = self
            .sessions_return
            .take()
            .unwrap_or_else(|| SessionsState::new(&EMPTY_ROWS));
        self.overlay = Overlay::Sessions(state);
        if self.next_mcp_probe.is_none() {
            self.next_mcp_probe = Some(Instant::now() + MCP_POLL);
        }
    }

    /// Applies a confirmed picker directory to its pending purpose.
    fn confirm_picker_path(&mut self, path: &Path) {
        let purpose = match &self.overlay {
            Overlay::Picker(state) => state.purpose,
            _ => return,
        };
        match purpose {
            PickerPurpose::AddPinnedDirectory => {
                let raw = path.display().to_string();
                self.send_command(CommandBody::AddPinnedDirectory { path: raw });
                self.return_to_sessions();
                self.close_sessions_form();
            }
            PickerPurpose::MoveDirectory => {
                self.return_to_sessions();
                let raw = path.display().to_string();
                if let Overlay::Sessions(state) = &mut self.overlay
                    && let Some(form) = &mut state.form
                    && matches!(form.kind, SessionsFormKind::MoveSession(_))
                {
                    if let Some(field) = form.fields.first_mut() {
                        field.input.set_text(&raw);
                    }
                    form.error = None;
                }
            }
        }
    }
}

/// Empty path set used when the Sessions overlay is not open.
static EMPTY_PATHS: std::collections::BTreeSet<PathBuf> = std::collections::BTreeSet::new();
/// Empty row slice used when no Sessions state exists to restore.
static EMPTY_ROWS: Vec<SessionRow> = Vec::new();

#[cfg(test)]
mod tests {
    use super::{App, KeyCode, KeyEvent, KeyModifiers, Overlay, PickerPurpose, SessionsForm};
    use crate::client::{self, BackendClient, ConnectionEvent};
    use crate::sessions::{SessionTarget, SessionsState};
    use rin_core::{DirectoryEntry, DirectoryEntryKind, DirectoryView, EventBody};
    use std::net::IpAddr;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;

    fn test_app() -> App {
        let (_sender, receiver) = mpsc::channel();
        App::new(
            IpAddr::from([127, 0, 0, 1]),
            BackendClient::new(),
            receiver,
            client::empty_snapshot(),
        )
    }

    #[test]
    fn opens_sessions_with_stable_selection_and_forms() {
        let mut app = test_app();
        app.pinned_dirs.push("/home".to_string());
        app.open_sessions();
        let Overlay::Sessions(state) = &app.overlay else {
            panic!("sessions overlay");
        };
        assert_eq!(state.selected, Some(SessionTarget::Pinned(0)));
        if let Overlay::Sessions(state) = &mut app.overlay {
            state.form = Some(SessionsForm::new_directory());
        }
        assert!(matches!(&app.overlay, Overlay::Sessions(state) if state.form.is_some()));
    }

    #[test]
    fn picker_reply_applies_by_request_and_returns_to_sessions() {
        let mut app = test_app();
        app.open_sessions();
        app.open_picker(PickerPurpose::AddPinnedDirectory);
        let pending = match &app.overlay {
            Overlay::Picker(picker) => picker.pending,
            _ => panic!("picker overlay"),
        };
        let view = DirectoryView {
            path: PathBuf::from("/work"),
            parent: Some(PathBuf::from("/")),
            entries: vec![
                DirectoryEntry {
                    name: "sub".to_string(),
                    path: PathBuf::from("/work/sub"),
                    kind: DirectoryEntryKind::Dir,
                    is_link: false,
                },
                DirectoryEntry {
                    name: "file.txt".to_string(),
                    path: PathBuf::from("/work/file.txt"),
                    kind: DirectoryEntryKind::File,
                    is_link: false,
                },
            ],
        };
        app.on_connection_event(ConnectionEvent::Event(EventBody::Directory {
            request: pending,
            result: Ok(view),
        }));
        match &app.overlay {
            Overlay::Picker(picker) => {
                assert_eq!(picker.current.as_deref(), Some(Path::new("/work")));
                assert_eq!(picker.entries.len(), 3);
                assert_eq!(picker.entries[0].name, "..");
            }
            _ => panic!("picker overlay"),
        }
        app.handle_picker_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.overlay, Overlay::Sessions(_)));
    }

    #[test]
    fn command_error_fills_fetching_mcp_form() {
        let mut app = test_app();
        app.overlay = Overlay::Sessions(SessionsState::new(&[]));
        if let Overlay::Sessions(state) = &mut app.overlay {
            let mut form = SessionsForm::mcp(None, None);
            form.fetching = true;
            state.form = Some(form);
        }
        app.apply_command_error("save failed".to_string());
        match &app.overlay {
            Overlay::Sessions(state) => {
                let form = state.form.as_ref().expect("mcp form");
                assert!(!form.fetching);
                assert_eq!(form.error.as_deref(), Some("save failed"));
            }
            _ => panic!("sessions overlay"),
        }
        assert_eq!(app.error.as_deref(), Some("save failed"));
    }

    #[test]
    fn move_picker_confirmation_fills_move_form() {
        let mut app = test_app();
        app.overlay = Overlay::Sessions(SessionsState::new(&[]));
        if let Overlay::Sessions(state) = &mut app.overlay {
            state.form = Some(SessionsForm::move_session(
                PathBuf::from("/sessions/task.md"),
                "",
            ));
        }
        app.open_picker(PickerPurpose::MoveDirectory);
        app.confirm_picker_path(Path::new("/sessions/work"));
        match &app.overlay {
            Overlay::Sessions(state) => {
                let form = state.form.as_ref().expect("move form");
                assert_eq!(form.fields[0].input.value(), "/sessions/work");
            }
            _ => panic!("sessions overlay"),
        }
    }
}
