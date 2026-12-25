//! Actions for Models, Permissions, Usage, Index, Help and remote previews.

use std::path::Path;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rin_core::models;
use rin_core::{AttachmentPreview, CommandBody, ModelProtocol};

use crate::app::{App, Overlay};
use crate::help::{HELP_LINES, HelpState};
use crate::index_view::{self, IndexState, MAX_INDEX_FILES};
use crate::interactions::edit_single_line;
use crate::models_view::{
    ModelRow, ModelTarget, ModelsForm, ModelsFormKind, ModelsInput, ModelsState,
};
use crate::permissions::{PERMISSIONS, PermissionsState};
use crate::sessions::SelectionMove;
use crate::state;

/// How often the open Index overlay refreshes its report.
const INDEX_POLL: Duration = Duration::from_secs(2);

/// Validated model form submission.
enum ModelsSubmission {
    Create {
        name: String,
        protocol: ModelProtocol,
        base_url: String,
        api_key: Option<String>,
    },
    Builtin {
        provider: &'static str,
        api_key: Option<String>,
    },
}

impl App {
    /// Builds Models overlay rows from current configuration and selection.
    #[must_use]
    pub(crate) fn models_rows(&self) -> Vec<ModelRow> {
        let refreshing = match &self.overlay {
            Overlay::Models(state) => state.refreshing.as_deref(),
            _ => None,
        };
        crate::models_view::build_rows(&ModelsInput {
            config: &self.models,
            selection: &self.selection,
            refreshing,
        })
    }

    /// Opens the Models overlay focused on the current model.
    pub(crate) fn open_models(&mut self) {
        let rows = self.models_rows();
        self.overlay = Overlay::Models(ModelsState::new(&rows));
    }

    /// Handles keys while the Models overlay is active.
    pub(crate) fn handle_models_key(&mut self, key: KeyEvent) {
        let form_open = matches!(&self.overlay, Overlay::Models(state) if state.form.is_some());
        if form_open {
            self.handle_models_form_key(key);
            return;
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if matches!(key.code, KeyCode::BackTab) || (matches!(key.code, KeyCode::Tab) && shift) {
            self.cycle_effort();
            return;
        }
        if control || alt {
            return;
        }
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => self.move_models_selection(SelectionMove::Up),
            KeyCode::Down => self.move_models_selection(SelectionMove::Down),
            KeyCode::PageUp => self.move_models_selection(SelectionMove::PageUp),
            KeyCode::PageDown => self.move_models_selection(SelectionMove::PageDown),
            KeyCode::Home => self.move_models_selection(SelectionMove::Home),
            KeyCode::End => self.move_models_selection(SelectionMove::End),
            KeyCode::Enter => self.activate_models_row(),
            KeyCode::Char('e') => self.edit_models_builtin(),
            KeyCode::Char('r') => self.refresh_models_custom(),
            KeyCode::Char('d') => self.remove_models_custom(),
            _ => {}
        }
    }

    /// Moves Models selection across selectable rows.
    fn move_models_selection(&mut self, action: SelectionMove) {
        let rows = self.models_rows();
        let page = self.viewport_height.max(1);
        if let Overlay::Models(state) = &mut self.overlay {
            state.move_selection(&rows, action, page);
        }
    }

    /// Returns the selected Models row as an owned copy.
    fn selected_model_row(&self) -> Option<ModelRow> {
        let rows = self.models_rows();
        let Overlay::Models(state) = &self.overlay else {
            return None;
        };
        state.selected_row(&rows).map(|(_, row)| row.clone())
    }

    /// Activates the selected Add or model row.
    fn activate_models_row(&mut self) {
        let Some(row) = self.selected_model_row() else {
            return;
        };
        match row.target {
            Some(ModelTarget::Add(kind)) => {
                if let Overlay::Models(state) = &mut self.overlay {
                    state.form = Some(ModelsForm::create_custom(kind));
                }
            }
            Some(ModelTarget::Model { provider, model }) => {
                self.select_model(provider, model);
            }
            _ => {}
        }
    }

    /// Persists a changed model selection while preserving reasoning effort.
    fn select_model(&mut self, provider: String, model: String) {
        if self.selection.provider == provider && self.selection.model == model {
            return;
        }
        self.selection.provider = provider;
        self.selection.model = model;
        let selection = self.selection.clone();
        self.send_command(CommandBody::SetModelSelection { selection });
    }

    /// Opens the API key form for the selected built-in provider.
    fn edit_models_builtin(&mut self) {
        let Some(ModelTarget::Builtin(id)) = self.selected_model_row().and_then(|row| row.target)
        else {
            return;
        };
        let Some(provider) = models::builtin_provider(&id) else {
            return;
        };
        let saved = self
            .models
            .builtin
            .get(provider.id)
            .and_then(|config| config.api_key.clone());
        if let Overlay::Models(state) = &mut self.overlay {
            state.form = Some(ModelsForm::builtin(provider.id, saved.as_deref()));
        }
    }

    /// Returns the custom provider id owning the selected row, when any.
    fn selected_custom_provider(&self) -> Option<String> {
        let target = self.selected_model_row()?.target?;
        let candidate = match target {
            ModelTarget::Custom(id) => id,
            ModelTarget::Model { provider, .. } => provider,
            _ => return None,
        };
        self.models
            .providers
            .iter()
            .any(|provider| provider.id == candidate)
            .then_some(candidate)
    }

    /// Refreshes the selected custom provider's model list.
    fn refresh_models_custom(&mut self) {
        let Some(id) = self.selected_custom_provider() else {
            return;
        };
        if matches!(&self.overlay, Overlay::Models(state) if state.refreshing.is_some()) {
            return;
        }
        if let Overlay::Models(state) = &mut self.overlay {
            state.refreshing = Some(id.clone());
        }
        if !self.send_command(CommandBody::RefreshCustomProvider { id })
            && let Overlay::Models(state) = &mut self.overlay
        {
            state.refreshing = None;
        }
    }

    /// Removes the selected custom provider; built-in rows are ignored.
    fn remove_models_custom(&mut self) {
        let Some(id) = self.selected_custom_provider() else {
            return;
        };
        if let Overlay::Models(state) = &mut self.overlay
            && state.refreshing.as_deref() == Some(id.as_str())
        {
            state.refreshing = None;
        }
        self.send_command(CommandBody::RemoveCustomProvider { id });
    }

    /// Handles keys while a Models form modal is active.
    fn handle_models_form_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.close_models_form();
            return;
        }
        if alt {
            return;
        }
        match key.code {
            KeyCode::Esc => self.close_models_form(),
            KeyCode::Tab | KeyCode::BackTab => {
                let forward = matches!(key.code, KeyCode::Tab)
                    && !key.modifiers.contains(KeyModifiers::SHIFT);
                if let Overlay::Models(state) = &mut self.overlay
                    && let Some(form) = &mut state.form
                {
                    form.next_field(forward);
                }
            }
            KeyCode::Enter => self.submit_models_form(),
            _ if !control => {
                if let Overlay::Models(state) = &mut self.overlay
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

    /// Closes the active Models form.
    fn close_models_form(&mut self) {
        if let Overlay::Models(state) = &mut self.overlay {
            state.form = None;
        }
    }

    /// Validates and sends the active Models form.
    fn submit_models_form(&mut self) {
        let outcome = {
            let Overlay::Models(state) = &self.overlay else {
                return;
            };
            let Some(form) = &state.form else {
                return;
            };
            if form.fetching {
                return;
            }
            match form.kind {
                ModelsFormKind::CreateCustom { .. } => {
                    form.create_submission()
                        .map(
                            |(name, protocol, base_url, api_key)| ModelsSubmission::Create {
                                name,
                                protocol,
                                base_url,
                                api_key,
                            },
                        )
                }
                ModelsFormKind::Builtin { .. } => form
                    .builtin_submission()
                    .map(|(provider, api_key)| ModelsSubmission::Builtin { provider, api_key }),
            }
        };
        let submission = match outcome {
            Ok(submission) => submission,
            Err(error) => {
                if let Overlay::Models(state) = &mut self.overlay
                    && let Some(form) = &mut state.form
                {
                    form.error = Some(error);
                }
                return;
            }
        };
        if let Overlay::Models(state) = &mut self.overlay
            && let Some(form) = &mut state.form
        {
            form.fetching = true;
            form.error = None;
        }
        let command = match submission {
            ModelsSubmission::Create {
                name,
                protocol,
                base_url,
                api_key,
            } => CommandBody::CreateCustomProvider {
                name,
                protocol,
                base_url,
                api_key,
            },
            ModelsSubmission::Builtin { provider, api_key } => CommandBody::SaveBuiltinProvider {
                provider: provider.to_string(),
                api_key,
            },
        };
        if let Err(error) = self.backend.send(command) {
            if let Overlay::Models(state) = &mut self.overlay
                && let Some(form) = &mut state.form
            {
                form.fetching = false;
                form.error = Some(error.clone());
            }
            self.show_error(error);
        }
    }

    /// Opens the permission chooser at the session's current permission.
    pub(crate) fn open_permissions(&mut self) {
        self.overlay = Overlay::Permissions(PermissionsState::new(self.session.front.permission));
    }

    /// Handles keys while the Permissions overlay is active.
    pub(crate) fn handle_permissions_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => {
                if let Overlay::Permissions(state) = &mut self.overlay {
                    state.selected = state.selected.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                if let Overlay::Permissions(state) = &mut self.overlay {
                    state.selected = state.selected.saturating_add(1).min(PERMISSIONS.len() - 1);
                }
            }
            KeyCode::Enter => {
                let permission = match &self.overlay {
                    Overlay::Permissions(state) => {
                        PERMISSIONS[state.selected.min(PERMISSIONS.len() - 1)]
                    }
                    _ => return,
                };
                self.session.front.permission = permission;
                self.send_command(CommandBody::SetPermission { permission });
                self.overlay = Overlay::None;
            }
            _ => {}
        }
    }

    /// Opens the context usage overlay.
    pub(crate) fn open_usage(&mut self) {
        self.overlay = Overlay::Usage;
    }

    /// Handles keys while the Usage overlay is active.
    pub(crate) fn handle_usage_key(&mut self, key: KeyEvent) {
        if !key.modifiers.is_empty() {
            return;
        }
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Char('c') => self.compact_from_usage(),
            KeyCode::Char('f') => self.fork_from_usage(),
            _ => {}
        }
    }

    /// Compacts the current conversation when idle and non-empty.
    fn compact_from_usage(&mut self) {
        if self.runtime.live || self.runtime.compacting || self.conversation_len() == 0 {
            return;
        }
        self.send_command(CommandBody::CompactNow);
        self.overlay = Overlay::None;
    }

    /// Forks the whole current session when idle.
    fn fork_from_usage(&mut self) {
        if self.runtime.live || self.runtime.compacting {
            return;
        }
        self.send_command(CommandBody::ForkSession { index: None });
        self.overlay = Overlay::None;
    }

    /// Opens the Index overlay at the first project and requests status.
    pub(crate) fn open_index(&mut self) {
        self.open_index_at(0);
    }

    /// Opens the Index overlay selected at one project index.
    pub(crate) fn open_index_at(&mut self, selected: usize) {
        self.overlay = Overlay::Index(IndexState::new(selected));
        self.next_index_poll = Some(Instant::now() + INDEX_POLL);
        let projects = self.session.front.projects.clone();
        self.send_command(CommandBody::RequestIndexStatus { projects });
    }

    /// Polls index status every two seconds while the Index overlay is open.
    pub(crate) fn poll_index(&mut self) -> bool {
        if !matches!(self.overlay, Overlay::Index(_)) {
            self.next_index_poll = None;
            return false;
        }
        let now = Instant::now();
        if self.next_index_poll.is_none() {
            self.next_index_poll = Some(now + INDEX_POLL);
            return false;
        }
        if self.next_index_poll.is_some_and(|next| now >= next) {
            self.next_index_poll = Some(now + INDEX_POLL);
            let projects = self.session.front.projects.clone();
            self.send_command(CommandBody::RequestIndexStatus { projects });
            return true;
        }
        false
    }

    /// Handles keys while the Index overlay is active.
    pub(crate) fn handle_index_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => self.index_move_project(true),
            KeyCode::Down => self.index_move_project(false),
            KeyCode::Enter | KeyCode::Char(' ') => self.index_toggle_project(),
            KeyCode::PageUp => self.index_scroll_files(true),
            KeyCode::PageDown => self.index_scroll_files(false),
            KeyCode::Char('r') => {
                let projects = self.session.front.projects.clone();
                self.send_command(CommandBody::ReindexProjects { projects });
                self.next_index_poll = Some(Instant::now() + INDEX_POLL);
            }
            _ => {}
        }
    }

    /// Returns how many project rows the Index overlay currently shows.
    fn index_project_count(&self) -> usize {
        self.index_report
            .as_ref()
            .map_or(self.session.front.projects.len(), |report| {
                report.projects.len()
            })
    }

    /// Moves the selected index project and resets file scrolling.
    fn index_move_project(&mut self, up: bool) {
        let count = self.index_project_count();
        if count == 0 {
            return;
        }
        if let Overlay::Index(state) = &mut self.overlay {
            let current = state.selected.min(count - 1);
            let next = if up {
                current.saturating_sub(1)
            } else {
                current.saturating_add(1).min(count - 1)
            };
            if next != current {
                state.selected = next;
                state.file_scroll = 0;
            }
        }
    }

    /// Returns the selected project path and whether it is expanded.
    fn selected_index_project(&self) -> Option<(String, bool)> {
        let Overlay::Index(state) = &self.overlay else {
            return None;
        };
        let path = self.index_report.as_ref().map_or_else(
            || self.session.front.projects.get(state.selected).cloned(),
            |report| {
                report
                    .projects
                    .get(state.selected)
                    .map(|project| project.path.clone())
            },
        )?;
        let expanded = state.is_expanded(&path);
        Some((path, expanded))
    }

    /// Toggles expansion of the selected index project.
    fn index_toggle_project(&mut self) {
        let Some((path, _)) = self.selected_index_project() else {
            return;
        };
        if let Overlay::Index(state) = &mut self.overlay {
            state.toggle_expanded(&path);
        }
    }

    /// Scrolls the expanded selected project's file tree by one page.
    fn index_scroll_files(&mut self, up: bool) {
        let Some((path, expanded)) = self.selected_index_project() else {
            return;
        };
        if !expanded {
            return;
        }
        let Some(report) = &self.index_report else {
            return;
        };
        let Some(project) = report.projects.iter().find(|project| project.path == path) else {
            return;
        };
        let rows = index_view::file_tree_rows(&project.files, MAX_INDEX_FILES)
            .0
            .len();
        let page = self.viewport_height.saturating_sub(8).max(4);
        let max_scroll = rows.saturating_sub(page);
        if let Overlay::Index(state) = &mut self.overlay {
            if up {
                state.file_scroll = state.file_scroll.saturating_sub(page);
            } else {
                state.file_scroll = state.file_scroll.saturating_add(page).min(max_scroll);
            }
        }
    }

    /// Opens the key binding reference overlay.
    pub(crate) fn open_help(&mut self) {
        self.overlay = Overlay::Help(HelpState::default());
    }

    /// Handles keys while the Help overlay is active.
    pub(crate) fn handle_help_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        if matches!(key.code, KeyCode::Esc) {
            self.overlay = Overlay::None;
            return;
        }
        let page = self.viewport_height.saturating_sub(4).max(5);
        let last = HELP_LINES.len().saturating_sub(1);
        if let Overlay::Help(state) = &mut self.overlay {
            match key.code {
                KeyCode::Up => state.scroll = state.scroll.saturating_sub(1),
                KeyCode::Down => state.scroll = state.scroll.saturating_add(1).min(last),
                KeyCode::PageUp => state.scroll = state.scroll.saturating_sub(page),
                KeyCode::PageDown => {
                    state.scroll = state.scroll.saturating_add(page).min(last);
                }
                KeyCode::Home => state.scroll = 0,
                KeyCode::End => state.scroll = last,
                _ => {}
            }
        }
    }

    /// Requests missing image previews when connected to a remote backend.
    pub(crate) fn request_missing_previews(&mut self) {
        if self.is_local_backend() {
            return;
        }
        let mut wanted: Vec<String> = Vec::new();
        let attachments = self.pending_attachments.iter().chain(
            self.session
                .elements
                .iter()
                .flat_map(|element| element.attachments.iter()),
        );
        for attachment in attachments {
            if attachment.is_image()
                && self.preview.wants(&attachment.path)
                && !wanted.contains(&attachment.path)
            {
                wanted.push(attachment.path.clone());
            }
        }
        for path in wanted {
            if !self.start_preview_request(&path, false) {
                break;
            }
        }
    }

    /// Starts one preview request and optionally remembers to open it on success.
    fn start_preview_request(&mut self, path: &str, open: bool) -> bool {
        if open {
            self.preview.request_open(path);
        }
        let request = self.next_request_id();
        self.preview.start_request(request, path);
        if let Err(error) = self.backend.send(CommandBody::RequestAttachmentPreview {
            request,
            path: path.to_string(),
        }) {
            self.preview.cancel_request(request);
            if open {
                self.preview.take_open_ready(path);
            }
            self.show_error(error);
            return false;
        }
        true
    }

    /// Applies one preview reply, saving bytes into the local preview cache.
    pub(crate) fn handle_attachment_preview(
        &mut self,
        request: u32,
        path: &str,
        result: Result<AttachmentPreview, String>,
    ) {
        if !self.preview.matches_request(request, path) {
            return;
        }
        match result {
            Ok(preview) => match state::save_preview(path, &preview.bytes) {
                Ok(local) => {
                    self.preview.finish_ok(request, path, local.clone());
                    if self.preview.take_open_ready(path) {
                        self.open_local_path(&local);
                    }
                }
                Err(error) => {
                    self.preview.finish_failed(request, path);
                    self.show_error(format!("Cannot cache preview for `{path}`: {error}"));
                }
            },
            Err(error) => {
                self.preview.finish_failed(request, path);
                self.show_error(format!("Cannot preview `{path}`: {error}"));
            }
        }
    }

    /// Opens the selected pending attachment locally or fetches a remote preview.
    pub(crate) fn open_selected_attachment(&mut self) {
        let attachment = match &self.overlay {
            Overlay::Attachments(state) => state
                .selected
                .and_then(|index| self.pending_attachments.get(index))
                .cloned(),
            _ => None,
        };
        let Some(attachment) = attachment else {
            return;
        };
        if self.is_local_backend() {
            self.open_local_path(Path::new(&attachment.path));
            return;
        }
        if let Some(local) = self.preview.local_path(&attachment.path).cloned() {
            self.open_local_path(&local);
            return;
        }
        if self.preview.is_failed(&attachment.path) {
            self.show_error(format!("Preview unavailable for `{}`", attachment.path));
            return;
        }
        self.preview.request_open(&attachment.path);
        if !self.preview.is_pending(&attachment.path) {
            self.start_preview_request(&attachment.path, true);
        }
    }

    /// Opens one local file with the platform opener and records failures.
    fn open_local_path(&mut self, path: &Path) {
        if let Err(error) = state::open_path(path) {
            self.show_error(format!("Cannot open `{}`: {error}", path.display()));
        }
    }
}
