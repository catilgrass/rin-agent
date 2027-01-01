//! Backend-owned application state: the authoritative session, configurations and view data.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use rin_core::is_ssh_directory;
use rin_core::models::{
    self, BuiltInConfig, CustomModel, CustomProvider, FetchedModel, ModelProtocol,
};
use rin_core::{
    Attachment, CommandBody, ConfirmView, Element, ElementKind, EventBody, ForkInfo, FrontMatter,
    InputLock, MCP_LOADED_HINT_PREFIX, MCP_UNLOADED_HINT_PREFIX, McpConfig, McpRef, McpStatus,
    McpView, ModelSelection, ModelsConfig, ModelsView, PROJECT_LOADED_HINT_PREFIX,
    PROJECT_UNLOADED_HINT_PREFIX, Permission, RetryView, RuntimeView, Session, SessionChange,
    SessionMemory, SessionNode, Skill, SkillSummary, Snapshot, UsageView, hint_body,
    referenced_attachment_ids,
};

use crate::agent::StreamControl;
use crate::mcp;
use crate::models as model_store;
use crate::storage::Storage;
use crate::storage::attachments::{
    attach_file, attach_image_bytes, attach_text as text_attachment,
    attach_upload as upload_attachment,
};
use crate::storage::directories::{self, add as add_pinned_directory};
use crate::storage::opening::{build_opening, build_project_opening, list_skills};
use crate::storage::session_state;
use crate::storage::sessions::{
    archive_session, delete_session, fork_session_path, list_sessions, load_session, move_session,
    new_session_draft_path, new_session_path, rename_session, save_session,
};
use crate::tools::TerminalControl;
use crate::usage::{self, UsageCache, UsageTail};

/// Automatic retry state for one session.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetryState {
    pub active: bool,
    pub tried: u32,
    pub limit: u32,
    pub generation: u64,
}

impl RetryState {
    pub const fn new(limit: u32) -> Self {
        Self {
            active: true,
            tried: 0,
            limit,
            generation: 0,
        }
    }

    pub const fn can_retry(&self) -> bool {
        self.active && self.tried < self.limit
    }

    pub const fn view(&self) -> RetryView {
        RetryView {
            active: self.active,
            tried: self.tried,
            limit: self.limit,
        }
    }
}

/// Backend runtime state for one session.
#[derive(Default)]
pub struct RuntimeState {
    pub live: bool,
    pub preparing: Option<String>,
    pub pending_confirm: Option<ConfirmView>,
    pub pending_question: Option<usize>,
    pub compacting: bool,
    pub error: Option<String>,
    pub retry: Option<RetryState>,
    pub thinking_index: Option<usize>,
    pub assistant_index: Option<usize>,
    pub terminal_index: Option<usize>,
    pub terminal_control: Option<Arc<TerminalControl>>,
    pub pending_compaction: Option<String>,
    pub control: Option<Arc<StreamControl>>,
    pub started: Option<Instant>,
}

impl RuntimeState {
    pub fn is_active(&self) -> bool {
        self.live
            || self.compacting
            || self.pending_confirm.is_some()
            || self.pending_question.is_some()
            || self.error.is_some()
            || self.retry.is_some_and(|retry| retry.active)
    }

    pub fn view(&self, path: Option<PathBuf>) -> RuntimeView {
        RuntimeView {
            path,
            live: self.live,
            preparing: self.preparing.clone(),
            pending_confirm: self.pending_confirm.clone(),
            pending_question: self.pending_question,
            compacting: self.compacting,
            error: self.error.clone(),
            retry: self.retry.map(|retry| retry.view()),
            thinking_index: self.thinking_index,
            assistant_index: self.assistant_index,
            terminal_index: self.terminal_index,
        }
    }
}

/// Session kept running in the background while another session is active.
pub struct BackgroundTask {
    pub session: Session,
    pub usage: UsageCache,
    pub runtime: RuntimeState,
}

/// Mutable slot for a session identified by path.
pub struct SessionSlot<'a> {
    pub session: &'a mut Session,
    pub usage: &'a mut UsageCache,
    pub runtime: &'a mut RuntimeState,
}

/// Backend-owned authoritative state shared by every frontend connection.
pub struct AppState {
    /// Storage roots for sessions, config, attachments and UI state.
    pub storage: Storage,
    /// Current session file path, when the session lives at a path.
    pub session_path: Option<PathBuf>,
    /// Current session document.
    pub session: Session,
    /// Session library tree.
    pub tree: Vec<SessionNode>,
    /// User model configuration.
    pub models: ModelsConfig,
    /// Effective model selection.
    pub selection: ModelSelection,
    /// Model configuration load error, when loading failed.
    pub models_error: Option<String>,
    /// Configured MCP servers.
    pub mcp_configs: Vec<McpConfig>,
    /// Observed MCP status by server name.
    pub mcp_status: BTreeMap<String, McpStatus>,
    /// Pinned project directories.
    pub pinned_dirs: Vec<String>,
    /// Installed skills available to the current session.
    pub skills: Vec<Skill>,
    /// Pending attachments for the next message.
    pub pending_attachments: Vec<Attachment>,
    /// Attachments known to the session, used to resolve `@id` references back
    /// to their files after a chip or text edit removes them from the row.
    pub(crate) attachment_registry: Vec<Attachment>,
    /// Last session selected on the backend, remembered across restarts.
    pub session_memory: SessionMemory,
    /// Runtime state of the current session.
    pub runtime: RuntimeState,
    /// Context usage estimate of the current session.
    pub usage: UsageCache,
    /// Sessions still running in the background.
    pub tasks: BTreeMap<PathBuf, BackgroundTask>,
}

impl Default for AppState {
    fn default() -> Self {
        let models = ModelsConfig::default();
        let selection = models::current_selection(&models);
        Self {
            storage: Storage::default(),
            session_path: None,
            session: Session::default(),
            tree: Vec::new(),
            models,
            selection,
            models_error: None,
            mcp_configs: Vec::new(),
            mcp_status: BTreeMap::new(),
            pinned_dirs: Vec::new(),
            skills: Vec::new(),
            pending_attachments: Vec::new(),
            attachment_registry: Vec::new(),
            session_memory: SessionMemory::default(),
            runtime: RuntimeState::default(),
            usage: UsageCache::default(),
            tasks: BTreeMap::new(),
        }
    }
}

impl AppState {
    /// Loads the session, configurations, skill list and session memory from the environment.
    pub fn load() -> Self {
        Self::load_with(Storage::from_environment())
    }

    /// Loads the session, configurations, skill list and session memory from `storage`.
    pub fn load_with(storage: Storage) -> Self {
        let session_memory = match session_state::load(&storage) {
            Ok(memory) => memory.normalized(),
            Err(error) => {
                eprintln!("rin: backend: cannot load session memory: {error}");
                SessionMemory::default()
            }
        };
        let root = storage.sessions_dir().map(Path::to_path_buf);
        let mut tree = Vec::new();
        if let Some(root) = root.as_deref() {
            if let Err(error) = fs::create_dir_all(root) {
                eprintln!(
                    "rin: backend: cannot create sessions directory `{}`: {error}",
                    root.display()
                );
            }
            match list_sessions(root) {
                Ok(nodes) => tree = nodes,
                Err(error) => eprintln!(
                    "rin: backend: cannot read sessions directory `{}`: {error}",
                    root.display()
                ),
            }
        }
        let remembered = session_memory
            .last_session
            .as_deref()
            .filter(|path| {
                root.as_deref().is_some_and(|root| path.starts_with(root)) && path.is_file()
            })
            .map(Path::to_path_buf);
        let path = remembered
            .or_else(|| first_session_path(&tree))
            .or_else(|| {
                let draft = new_session_draft_path(root.as_deref()?);
                draft.is_file().then_some(draft)
            });
        let (session, session_path) = path.map_or_else(
            || new_draft_session(&storage, root.as_deref(), &mut tree),
            |path| match load_session(&path) {
                Ok(mut session) => {
                    ensure_loaded_opening(&storage, &mut session);
                    (session, Some(path))
                }
                Err(error) => {
                    eprintln!(
                        "rin: backend: cannot load session `{}`: {error}",
                        path.display()
                    );
                    (Session::default(), None)
                }
            },
        );
        let (models, models_error) = match model_store::load_config(&storage) {
            Ok(config) => (config, None),
            Err(error) => {
                eprintln!("rin: backend: cannot load model config: {error}");
                (ModelsConfig::default(), Some(error))
            }
        };
        let selection = models::current_selection(&models);
        let mcp_configs = mcp::load_configs(&storage);
        let mcp_status = mcp_configs
            .iter()
            .map(|config| (config.name.clone(), McpStatus::Stopped))
            .collect();
        let pinned_dirs = match directories::load(&storage) {
            Ok(dirs) => dirs,
            Err(error) => {
                eprintln!("rin: backend: cannot load pinned directories: {error}");
                Vec::new()
            }
        };
        let skills = load_skills_for(&storage, &session.front.projects);
        let mut usage = UsageCache::new(&session);
        usage.set_tail(session_tail(&storage, &session));
        let mut state = Self {
            storage,
            session_path,
            session,
            tree,
            models,
            selection,
            models_error,
            mcp_configs,
            mcp_status,
            pinned_dirs,
            skills,
            pending_attachments: Vec::new(),
            attachment_registry: Vec::new(),
            session_memory,
            runtime: RuntimeState::default(),
            usage,
            tasks: BTreeMap::new(),
        };
        state.seed_attachment_registry();
        state.pending_attachments = state.referenced_attachments(&state.session.input);
        state
    }

    /// Builds the complete state view sent to a frontend.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            session_path: self.session_path.clone(),
            sessions_root: self.storage.sessions_dir().map(Path::to_path_buf),
            session: self.session.clone(),
            tree: self.tree.clone(),
            models: self.models_view(),
            mcp: self.mcp_view(),
            pinned_dirs: self.pinned_dirs.clone(),
            skills: self.skills_view(),
            pending_attachments: self.pending_attachments.clone(),
            runtime: self.runtime.view(self.session_path.clone()),
            usage: self.usage_view(),
        }
    }

    pub fn window_tokens(&self) -> u64 {
        models::find_model(
            &self.models,
            &self.selection.provider,
            &self.selection.model,
        )
        .map_or_else(
            || u64::from(models::DEFAULT_CONTEXT_WINDOW),
            |entry| u64::from(entry.context_window),
        )
    }

    pub fn usage_view(&self) -> UsageView {
        self.usage.view(self.window_tokens())
    }

    pub fn runtime_event(path: Option<PathBuf>, view: &RuntimeState) -> EventBody {
        EventBody::Runtime {
            view: Box::new(view.view(path.clone())),
            path,
        }
    }

    pub fn sync_usage(&mut self) {
        let tail = cached_session_tail(&self.mcp_configs, &self.session);
        self.usage.reset(&self.session);
        self.usage.set_tail(tail);
    }

    pub fn slot_mut(&mut self, path: &Path) -> Option<SessionSlot<'_>> {
        if self.session_path.as_deref() == Some(path) {
            Some(SessionSlot {
                session: &mut self.session,
                usage: &mut self.usage,
                runtime: &mut self.runtime,
            })
        } else {
            self.tasks.get_mut(path).map(|task| SessionSlot {
                session: &mut task.session,
                usage: &mut task.usage,
                runtime: &mut task.runtime,
            })
        }
    }

    pub fn stash_current(&mut self) {
        let Some(path) = self.session_path.clone() else {
            return;
        };
        if self.runtime.is_active() {
            let session = std::mem::take(&mut self.session);
            let usage = std::mem::take(&mut self.usage);
            let runtime = std::mem::take(&mut self.runtime);
            self.tasks.insert(
                path,
                BackgroundTask {
                    session,
                    usage,
                    runtime,
                },
            );
        }
        self.sync_usage();
    }

    fn models_view(&self) -> ModelsView {
        ModelsView {
            config: self.models.clone(),
            selection: self.selection.clone(),
            error: self.models_error.clone(),
        }
    }

    fn mcp_view(&self) -> McpView {
        McpView {
            configs: self.mcp_configs.clone(),
            status: self.mcp_status.clone(),
            internal: mcp::internal_summaries(),
        }
    }

    fn skills_view(&self) -> Vec<SkillSummary> {
        self.skills
            .iter()
            .map(|skill| SkillSummary {
                name: skill.name.clone(),
                description: skill.description.clone(),
                path: skill.path.clone(),
            })
            .collect()
    }

    fn session_event(&self, change: SessionChange) -> EventBody {
        EventBody::Session {
            path: self.session_path.clone(),
            change,
        }
    }

    fn models_event(&self) -> EventBody {
        EventBody::Models(self.models_view())
    }

    fn mcp_event(&self) -> EventBody {
        EventBody::Mcp(self.mcp_view())
    }

    fn attachments_event(&self) -> EventBody {
        EventBody::Attachments(self.pending_attachments.clone())
    }

    fn refresh_skills(&mut self) -> EventBody {
        self.skills = load_skills_for(&self.storage, &self.session.front.projects);
        EventBody::Skills(self.skills_view())
    }

    fn reload_tree(&mut self) -> Result<EventBody, String> {
        let root = self
            .storage
            .sessions_dir()
            .map(Path::to_path_buf)
            .ok_or_else(|| "Cannot determine the sessions directory".to_string())?;
        let nodes = list_sessions(&root).map_err(|error| {
            format!(
                "Cannot read sessions directory `{}`: {error}",
                root.display()
            )
        })?;
        self.tree.clone_from(&nodes);
        Ok(EventBody::Tree { nodes })
    }

    fn save_session(&self) -> Result<(), String> {
        let Some(path) = self.session_path.as_deref() else {
            return Ok(());
        };
        save_session(&self.session, path)
            .map_err(|error| format!("Cannot save session `{}`: {error}", path.display()))
    }

    fn sync_last_session(&mut self) {
        self.session_memory
            .last_session
            .clone_from(&self.session_path);
        if let Err(error) = session_state::save(&self.storage, &self.session_memory) {
            eprintln!("rin: backend: cannot save session state: {error}");
        }
    }

    fn save_models(&mut self) -> Result<(), String> {
        self.models.selected = Some(self.selection.clone());
        model_store::save_config(&self.storage, &self.models)
    }

    /// Runs one synchronous command against the authoritative state.
    ///
    /// # Errors
    ///
    /// Returns a message when validation, disk access or lookup fails.
    pub fn apply(&mut self, body: CommandBody) -> Result<Vec<EventBody>, String> {
        let mut events = self.apply_inner(body)?;
        self.sync_usage();
        events.push(EventBody::Usage(self.usage_view()));
        Ok(events)
    }

    fn apply_inner(&mut self, body: CommandBody) -> Result<Vec<EventBody>, String> {
        match body {
            CommandBody::RefreshSnapshot => {
                Ok(vec![EventBody::Snapshot(Box::new(self.snapshot()))])
            }
            CommandBody::RefreshTree => Ok(vec![self.reload_tree()?]),
            CommandBody::SelectSession { path } => self.select_session(&path),
            CommandBody::CreateSession { name } => self.create_session(&name),
            CommandBody::RenameSession { path, name } => self.rename_session(&path, &name),
            CommandBody::MoveSession { path, directory } => self.move_session(&path, &directory),
            CommandBody::DeleteSessions { paths } => self.delete_sessions(&paths),
            CommandBody::ForkSession { index } => self.fork_session(index),
            CommandBody::ArchiveSession { path } => self.archive_session_cmd(&path),
            CommandBody::AddProject { path } => self.add_project(&path),
            CommandBody::RemoveProject { index } => self.remove_project(index),
            CommandBody::SetElementBody { index, body } => self.set_element_body(index, body),
            CommandBody::DeleteElement { index } => self.delete_element(index),
            CommandBody::SetQueue { text } => self.set_queue(text),
            CommandBody::SetPermission { permission } => self.set_permission(permission),
            CommandBody::SetInputLock { input_lock } => self.set_input_lock(input_lock),
            CommandBody::AttachFile { path } => self.attach_file_path(&path),
            CommandBody::AttachImage { bytes } => self.attach_image(&bytes),
            CommandBody::AttachBytes { name, bytes } => self.attach_upload(&name, &bytes),
            CommandBody::AttachText { text } => self.attach_text(&text),
            CommandBody::RemoveAttachment { index } => self.remove_attachment(index),
            CommandBody::RefreshSkills => Ok(vec![self.refresh_skills()]),
            CommandBody::SetModelSelection { selection } => self.set_model_selection(selection),
            CommandBody::RemoveCustomProvider { id } => self.remove_custom_provider(&id),
            CommandBody::SaveMcpConfig { previous, config } => {
                self.save_mcp_config(previous.as_deref(), &config)
            }
            CommandBody::DeleteMcpConfig { name } => self.delete_mcp_config(&name),
            CommandBody::AddPinnedDirectory { path } => self.add_pinned(&path),
            CommandBody::RemovePinnedDirectory { index } => self.remove_pinned(index),
            CommandBody::ReindexProjects { projects } => {
                crate::index::rebuild(&projects);
                Ok(vec![EventBody::Index(crate::index::status(&projects))])
            }
            CommandBody::RequestIndexStatus { projects } => {
                Ok(vec![EventBody::Index(crate::index::status(&projects))])
            }
            CommandBody::ProbeMcpStatus
            | CommandBody::ListDirectory { .. }
            | CommandBody::RequestAttachmentPreview { .. }
            | CommandBody::StopMcpServer { .. }
            | CommandBody::AddMcpUsage { .. }
            | CommandBody::CreateCustomProvider { .. }
            | CommandBody::RefreshCustomProvider { .. }
            | CommandBody::SaveBuiltinProvider { .. }
            | CommandBody::Send
            | CommandBody::Continue
            | CommandBody::Stop
            | CommandBody::Retry
            | CommandBody::AddRetries
            | CommandBody::ConfirmReply { .. }
            | CommandBody::AnswerQuestion { .. }
            | CommandBody::CompactNow
            | CommandBody::ClearError
            | CommandBody::TerminalInput { .. }
            | CommandBody::TerminalResize { .. }
            | CommandBody::InstallRin => Err("command must run on a worker".to_string()),
        }
    }

    fn select_session(&mut self, path: &Path) -> Result<Vec<EventBody>, String> {
        self.stash_current();
        if let Some(task) = self.tasks.remove(path) {
            self.session = task.session;
            self.runtime = task.runtime;
        } else {
            let mut session = load_session(path)
                .map_err(|error| format!("Cannot load session `{}`: {error}", path.display()))?;
            ensure_loaded_opening(&self.storage, &mut session);
            self.session = session;
            self.runtime = RuntimeState::default();
        }
        self.session_path = Some(path.to_path_buf());
        self.seed_attachment_registry();
        self.pending_attachments = self.referenced_attachments(&self.session.input);
        self.sync_usage();
        let skills = self.refresh_skills();
        self.sync_last_session();
        let mut events = vec![self.session_event(SessionChange::Replace(self.session.clone()))];
        events.push(skills);
        events.push(self.attachments_event());
        events.push(Self::runtime_event(Some(path.to_path_buf()), &self.runtime));
        events.push(EventBody::Usage(self.usage_view()));
        Ok(events)
    }

    fn create_session(&mut self, name: &str) -> Result<Vec<EventBody>, String> {
        self.stash_current();
        let root = self
            .storage
            .sessions_dir()
            .map(Path::to_path_buf)
            .ok_or_else(|| "Cannot determine the sessions directory".to_string())?;
        fs::create_dir_all(&root).map_err(|error| {
            format!(
                "Cannot create sessions directory `{}`: {error}",
                root.display()
            )
        })?;
        let name = name.trim();
        let (path, leaf) = if name.is_empty() {
            (new_session_draft_path(&root), "untitled".to_string())
        } else {
            let path = new_session_path(&root, name)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    format!(
                        "Cannot create session folder `{}`: {error}",
                        parent.display()
                    )
                })?;
            }
            let leaf = path.file_stem().map_or_else(
                || name.to_string(),
                |stem| stem.to_string_lossy().into_owned(),
            );
            (path, leaf)
        };
        let session = new_session_document(&self.storage, &leaf)?;
        save_session(&session, &path)
            .map_err(|error| format!("Cannot save session `{}`: {error}", path.display()))?;
        self.session = session;
        self.session_path = Some(path);
        self.runtime = RuntimeState::default();
        self.attachment_registry.clear();
        self.pending_attachments.clear();
        self.sync_usage();
        let tree = self.reload_tree()?;
        let skills = self.refresh_skills();
        self.sync_last_session();
        let mut events = vec![self.session_event(SessionChange::Replace(self.session.clone()))];
        events.push(tree);
        events.push(skills);
        events.push(self.attachments_event());
        events.push(Self::runtime_event(
            self.session_path.clone(),
            &self.runtime,
        ));
        Ok(events)
    }

    fn rename_session(&mut self, path: &Path, name: &str) -> Result<Vec<EventBody>, String> {
        let root = self
            .storage
            .sessions_dir()
            .map(Path::to_path_buf)
            .ok_or_else(|| "Cannot determine the sessions directory".to_string())?;
        let renamed = rename_session(&root, path, name)?;
        let stem = renamed.file_stem().map_or_else(
            || name.trim().to_string(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        let is_current = self.session_path.as_deref() == Some(path);
        if is_current {
            self.session.front.desc = Some(stem);
            self.session_path = Some(renamed);
            self.save_session()?;
        } else {
            match load_session(&renamed) {
                Ok(mut session) => {
                    session.front.desc = Some(stem);
                    save_session(&session, &renamed).map_err(|error| {
                        format!("Cannot save session `{}`: {error}", renamed.display())
                    })?;
                }
                Err(error) => {
                    return Err(format!(
                        "Cannot load session `{}`: {error}",
                        renamed.display()
                    ));
                }
            }
        }
        let mut events = Vec::new();
        if is_current {
            events.push(self.session_event(SessionChange::Replace(self.session.clone())));
            self.sync_last_session();
        }
        events.push(self.reload_tree()?);
        Ok(events)
    }

    fn move_session(&mut self, path: &Path, directory: &Path) -> Result<Vec<EventBody>, String> {
        let root = self
            .storage
            .sessions_dir()
            .map(Path::to_path_buf)
            .ok_or_else(|| "Cannot determine the sessions directory".to_string())?;
        let moved = move_session(&root, path, directory)?;
        if moved.as_path() == path {
            return Ok(Vec::new());
        }
        let mut events = Vec::new();
        if self.session_path.as_deref() == Some(path) {
            self.session_path = Some(moved);
            self.save_session()?;
            events.push(self.session_event(SessionChange::Replace(self.session.clone())));
            self.sync_last_session();
        }
        events.push(self.reload_tree()?);
        Ok(events)
    }

    fn delete_sessions(&mut self, paths: &[PathBuf]) -> Result<Vec<EventBody>, String> {
        let root = self
            .storage
            .sessions_dir()
            .map(Path::to_path_buf)
            .ok_or_else(|| "Cannot determine the sessions directory".to_string())?;
        let current = self.session_path.clone();
        let deleting_current = current
            .as_ref()
            .is_some_and(|current| paths.iter().any(|path| path == current));
        let mut first_error = None;
        let mut deleted_any = false;
        for path in paths {
            match delete_session(&root, path) {
                Ok(()) => {
                    if current.as_deref() == Some(path.as_path()) {
                        deleted_any = true;
                    }
                }
                Err(message) => {
                    first_error.get_or_insert(message);
                }
            }
        }
        let mut events = Vec::new();
        if deleting_current && deleted_any {
            if let Some(control) = self.runtime.control.take() {
                control.cancel();
            }
            self.session = Session::default();
            self.session_path = None;
            self.runtime = RuntimeState::default();
            self.attachment_registry.clear();
            self.pending_attachments.clear();
            self.sync_usage();
            let tree = self.reload_tree()?;
            events.push(tree);
            if let Some(next) = first_session_path(&self.tree) {
                events.extend(self.select_session(&next)?);
            } else {
                events.extend(self.create_session("")?);
            }
        } else {
            events.push(self.reload_tree()?);
        }
        if let Some(message) = first_error {
            events.push(EventBody::Error { id: None, message });
        }
        Ok(events)
    }

    fn fork_session(&mut self, index: Option<usize>) -> Result<Vec<EventBody>, String> {
        let Some(current) = self.session_path.clone() else {
            return Err("Cannot determine the current session".to_string());
        };
        if let Some(index) = index
            && index >= self.session.elements.len()
        {
            return Err("Element index out of range".to_string());
        }
        self.save_session()?;
        let parent = current.file_stem().map_or_else(
            || {
                self.session
                    .front
                    .desc
                    .clone()
                    .unwrap_or_else(|| "rin".to_string())
            },
            |stem| stem.to_string_lossy().into_owned(),
        );
        let path = fork_session_path(&current)?;
        let name = path.file_stem().map_or_else(
            || parent.clone(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        let mut fork = self.session.clone();
        if let Some(index) = index {
            fork.elements.truncate(index + 1);
        }
        let round = fork
            .elements
            .iter()
            .filter_map(|element| element.round)
            .max()
            .unwrap_or(0);
        fork.front.desc = Some(name);
        fork.front.fork = Some(ForkInfo { parent, round });
        save_session(&fork, &path)
            .map_err(|error| format!("Cannot save session `{}`: {error}", path.display()))?;
        self.session = fork;
        self.session_path = Some(path);
        self.runtime = RuntimeState::default();
        self.seed_attachment_registry();
        self.pending_attachments = self.referenced_attachments(&self.session.input);
        self.sync_usage();
        let tree = self.reload_tree()?;
        self.sync_last_session();
        let mut events = vec![self.session_event(SessionChange::Replace(self.session.clone()))];
        events.push(tree);
        events.push(self.attachments_event());
        events.push(Self::runtime_event(
            self.session_path.clone(),
            &self.runtime,
        ));
        Ok(events)
    }

    fn archive_session_cmd(&mut self, path: &Path) -> Result<Vec<EventBody>, String> {
        let archived = archive_session(path)?;
        let mut events = Vec::new();
        if self.session_path.as_deref() == Some(path) {
            self.session_path = Some(archived);
            self.sync_last_session();
        }
        events.push(self.reload_tree()?);
        Ok(events)
    }

    fn add_project(&mut self, path: &str) -> Result<Vec<EventBody>, String> {
        if !self
            .session
            .front
            .projects
            .iter()
            .any(|project| project == path)
        {
            self.session.front.projects.push(path.to_string());
            self.append_project_loaded_hint(path);
            self.save_session()?;
            let skills = self.refresh_skills();
            let projects = self.session.front.projects.clone();
            crate::index::rebuild(&projects);
            return Ok(vec![
                self.session_event(SessionChange::Replace(self.session.clone())),
                skills,
                EventBody::Index(crate::index::status(&projects)),
            ]);
        }
        Ok(Vec::new())
    }

    fn append_project_loaded_hint(&mut self, path: &str) {
        let detail = if is_ssh_directory(path) {
            String::new()
        } else {
            match build_project_opening(Path::new(path)) {
                Ok(elements) => elements
                    .into_iter()
                    .map(|element| element.body)
                    .filter(|body| !body.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                Err(error) => {
                    eprintln!("rin: backend: cannot read opening of `{path}`: {error}");
                    String::new()
                }
            }
        };
        let title = format!("{PROJECT_LOADED_HINT_PREFIX} {path}");
        let element = Element::new(ElementKind::Hint, None, hint_body(&title, &detail));
        self.session.elements.push(element);
    }

    fn append_project_unloaded_hint(&mut self, path: &str) {
        let title = format!("{PROJECT_UNLOADED_HINT_PREFIX} {path}");
        let detail = format!(
            "Project `{path}` has been unloaded from this session. Do not operate in this project directory again."
        );
        let element = Element::new(ElementKind::Hint, None, hint_body(&title, &detail));
        self.session.elements.push(element);
    }

    fn remove_project(&mut self, index: usize) -> Result<Vec<EventBody>, String> {
        if index >= self.session.front.projects.len() {
            return Err("Project index out of range".to_string());
        }
        let path = self.session.front.projects.remove(index);
        self.append_project_unloaded_hint(&path);
        self.save_session()?;
        let skills = self.refresh_skills();
        let projects = self.session.front.projects.clone();
        crate::index::rebuild(&projects);
        Ok(vec![
            self.session_event(SessionChange::Replace(self.session.clone())),
            skills,
            EventBody::Index(crate::index::status(&projects)),
        ])
    }

    fn set_element_body(&mut self, index: usize, body: String) -> Result<Vec<EventBody>, String> {
        let Some(element) = self.session.elements.get_mut(index) else {
            return Err("Element index out of range".to_string());
        };
        element.body = body;
        let element = element.clone();
        self.save_session()?;
        Ok(vec![self.session_event(SessionChange::UpdateElement {
            index,
            element,
        })])
    }

    fn delete_element(&mut self, index: usize) -> Result<Vec<EventBody>, String> {
        if index >= self.session.elements.len() {
            return Err("Element index out of range".to_string());
        }
        let removed = self.session.elements.remove(index);
        let mut events = vec![self.session_event(SessionChange::RemoveElement { index })];
        if let Some(reference) = removed.mcp {
            let hint = mcp_unloaded_hint(&reference.server);
            let hint_index = self.session.elements.len();
            self.session.elements.push(hint.clone());
            events.push(self.session_event(SessionChange::InsertElement {
                index: hint_index,
                element: hint,
            }));
        }
        self.save_session()?;
        Ok(events)
    }

    fn set_queue(&mut self, text: String) -> Result<Vec<EventBody>, String> {
        self.session.input.clone_from(&text);
        self.save_session()?;
        let mut events = vec![self.session_event(SessionChange::SetInput { text })];
        self.refresh_pending_attachments(&mut events);
        Ok(events)
    }

    fn set_permission(&mut self, permission: Permission) -> Result<Vec<EventBody>, String> {
        self.session.front.permission = permission;
        self.save_session()?;
        Ok(vec![self.session_event(SessionChange::SetFrontMatter {
            front: self.session.front.clone(),
        })])
    }

    fn set_input_lock(&mut self, input_lock: InputLock) -> Result<Vec<EventBody>, String> {
        self.session.front.input_lock = input_lock;
        self.save_session()?;
        Ok(vec![self.session_event(SessionChange::SetFrontMatter {
            front: self.session.front.clone(),
        })])
    }

    fn attach_file_path(&mut self, path: &Path) -> Result<Vec<EventBody>, String> {
        let attachment = attach_file(&self.storage, path)?;
        self.push_attachment(attachment);
        Ok(vec![self.attachments_event()])
    }

    fn attach_image(&mut self, bytes: &[u8]) -> Result<Vec<EventBody>, String> {
        let attachment = attach_image_bytes(&self.storage, bytes)?;
        self.push_attachment(attachment);
        Ok(vec![self.attachments_event()])
    }

    fn attach_upload(&mut self, name: &str, bytes: &[u8]) -> Result<Vec<EventBody>, String> {
        let attachment = upload_attachment(&self.storage, name, bytes)?;
        self.push_attachment(attachment);
        Ok(vec![self.attachments_event()])
    }

    fn attach_text(&mut self, text: &str) -> Result<Vec<EventBody>, String> {
        let attachment = text_attachment(&self.storage, text)?;
        self.push_attachment(attachment);
        Ok(vec![self.attachments_event()])
    }

    fn push_attachment(&mut self, attachment: Attachment) {
        self.remember_attachment(attachment.clone());
        if !self
            .pending_attachments
            .iter()
            .any(|existing| existing.id == attachment.id)
        {
            self.pending_attachments.push(attachment);
        }
    }

    fn remember_attachment(&mut self, attachment: Attachment) {
        if !self
            .attachment_registry
            .iter()
            .any(|known| known.id == attachment.id)
        {
            self.attachment_registry.push(attachment);
        }
    }

    fn seed_attachment_registry(&mut self) {
        self.attachment_registry.clear();
        let known: Vec<Attachment> = self
            .session
            .elements
            .iter()
            .flat_map(|element| element.attachments.iter().cloned())
            .collect();
        for attachment in known {
            self.remember_attachment(attachment);
        }
    }

    /// Resolves the `@id` references in `text` against attachments known to the session.
    pub fn referenced_attachments(&self, text: &str) -> Vec<Attachment> {
        referenced_attachment_ids(text)
            .into_iter()
            .filter_map(|id| {
                self.attachment_registry
                    .iter()
                    .find(|attachment| attachment.id == id)
                    .cloned()
            })
            .collect()
    }

    fn refresh_pending_attachments(&mut self, events: &mut Vec<EventBody>) {
        let pending = self.referenced_attachments(&self.session.input);
        if pending != self.pending_attachments {
            self.pending_attachments = pending;
            events.push(self.attachments_event());
        }
    }

    fn remove_attachment(&mut self, index: usize) -> Result<Vec<EventBody>, String> {
        let Some(attachment) = self.pending_attachments.get(index).cloned() else {
            return Err("Attachment index out of range".to_string());
        };
        let mut updated = String::with_capacity(self.session.input.len());
        let mut cursor = 0;
        for reference in rin_core::attachment_refs(&self.session.input) {
            if reference.id != attachment.id {
                continue;
            }
            updated.push_str(&self.session.input[cursor..reference.range.start]);
            cursor = reference.range.end;
            // Swallow one separating space so the remaining text stays readable.
            if self.session.input[cursor..].starts_with(' ') {
                cursor += 1;
            }
        }
        updated.push_str(&self.session.input[cursor..]);
        self.session.input.clone_from(&updated);
        self.save_session()?;
        let mut events = vec![self.session_event(SessionChange::SetInput {
            text: self.session.input.clone(),
        })];
        self.refresh_pending_attachments(&mut events);
        Ok(events)
    }

    fn set_model_selection(&mut self, selection: ModelSelection) -> Result<Vec<EventBody>, String> {
        self.selection = selection;
        self.save_models()?;
        Ok(vec![self.models_event()])
    }

    fn remove_custom_provider(&mut self, id: &str) -> Result<Vec<EventBody>, String> {
        let before = self.models.providers.len();
        self.models.providers.retain(|provider| provider.id != id);
        if self.models.providers.len() == before {
            return Ok(Vec::new());
        }
        if self.selection.provider == id {
            let fallback = models::default_selection();
            self.selection = ModelSelection {
                provider: fallback.provider,
                model: fallback.model,
                effort: self.selection.effort,
            };
        }
        self.save_models()?;
        Ok(vec![self.models_event()])
    }

    fn save_mcp_config(
        &mut self,
        previous: Option<&str>,
        config: &McpConfig,
    ) -> Result<Vec<EventBody>, String> {
        rin_core::validate_config(config).map_err(|errors| errors.join("; "))?;
        let result = previous.map_or_else(
            || mcp::create_config(&self.storage, config),
            |previous| mcp::update_config(&self.storage, previous, config),
        );
        result?;
        self.reload_mcps();
        self.mcp_status
            .insert(config.name.clone(), McpStatus::Starting);
        Ok(vec![self.mcp_event()])
    }

    fn delete_mcp_config(&mut self, name: &str) -> Result<Vec<EventBody>, String> {
        mcp::delete_config(&self.storage, name)?;
        self.reload_mcps();
        let mut events = vec![self.mcp_event()];
        if self
            .session
            .mcp_servers()
            .iter()
            .any(|server| server == name)
        {
            let hint = mcp_unloaded_hint(name);
            let index = self.session.elements.len();
            self.session.elements.push(hint.clone());
            self.save_session()?;
            events.push(self.session_event(SessionChange::InsertElement {
                index,
                element: hint,
            }));
        }
        Ok(events)
    }

    fn reload_mcps(&mut self) {
        self.mcp_configs = mcp::load_configs(&self.storage);
        let names: std::collections::BTreeSet<String> = self
            .mcp_configs
            .iter()
            .map(|config| config.name.clone())
            .collect();
        self.mcp_status.retain(|name, _| names.contains(name));
    }

    fn add_pinned(&mut self, raw: &str) -> Result<Vec<EventBody>, String> {
        let mut entries = self.pinned_dirs.clone();
        add_pinned_directory(&mut entries, raw, self.storage.home())?;
        directories::save(&self.storage, &entries)?;
        self.pinned_dirs = entries;
        Ok(vec![EventBody::PinnedDirs(self.pinned_dirs.clone())])
    }

    fn remove_pinned(&mut self, index: usize) -> Result<Vec<EventBody>, String> {
        if index >= self.pinned_dirs.len() {
            return Err("Pinned directory index out of range".to_string());
        }
        let mut entries = self.pinned_dirs.clone();
        entries.remove(index);
        directories::save(&self.storage, &entries)?;
        self.pinned_dirs = entries;
        Ok(vec![EventBody::PinnedDirs(self.pinned_dirs.clone())])
    }

    /// Applies probed MCP statuses and reports whether the view changed.
    pub fn apply_mcp_probe(&mut self, statuses: BTreeMap<String, McpStatus>) -> Vec<EventBody> {
        let next: BTreeMap<String, McpStatus> = statuses
            .into_iter()
            .filter(|(name, _)| self.mcp_configs.iter().any(|config| &config.name == name))
            .collect();
        if next == self.mcp_status {
            return Vec::new();
        }
        self.mcp_status = next;
        vec![self.mcp_event()]
    }

    /// Marks one configured MCP server status.
    pub fn apply_mcp_status(&mut self, name: &str, status: McpStatus) -> Vec<EventBody> {
        if !self.mcp_configs.iter().any(|config| config.name == name) {
            return Vec::new();
        }
        if self.mcp_status.get(name) == Some(&status) {
            return Vec::new();
        }
        self.mcp_status.insert(name.to_string(), status);
        vec![self.mcp_event()]
    }

    /// Adds a custom provider after its models were fetched.
    pub fn apply_custom_provider(
        &mut self,
        name: String,
        protocol: ModelProtocol,
        base_url: String,
        api_key: Option<String>,
        fetched: Vec<FetchedModel>,
    ) -> Result<Vec<EventBody>, String> {
        if fetched.is_empty() {
            return Err("The endpoint returned no models".to_string());
        }
        let id = models::unique_provider_id(&name, &self.models);
        let provider = CustomProvider {
            id: id.clone(),
            name,
            protocol,
            base_url,
            api_key,
            models: custom_models_from_fetched(fetched),
        };
        let first_model = provider.models.first().map(|model| model.id.clone());
        self.models.providers.push(provider);
        if let Some(model) = first_model {
            self.selection = ModelSelection {
                provider: id,
                model,
                effort: self.selection.effort,
            };
        }
        self.save_models()?;
        Ok(vec![self.models_event()])
    }

    /// Returns one custom provider for a backend refresh.
    pub fn custom_provider(&self, id: &str) -> Result<CustomProvider, String> {
        self.models
            .providers
            .iter()
            .find(|provider| provider.id == id)
            .cloned()
            .ok_or_else(|| format!("Provider `{id}` does not exist"))
    }

    /// Applies fetched models to an existing custom provider.
    pub fn apply_custom_refresh(
        &mut self,
        id: &str,
        fetched: Vec<FetchedModel>,
    ) -> Result<Vec<EventBody>, String> {
        if fetched.is_empty() {
            return Err("The endpoint returned no models".to_string());
        }
        let new_models = custom_models_from_fetched(fetched);
        let first_model = new_models.first().map(|model| model.id.clone());
        let Some(provider) = self
            .models
            .providers
            .iter_mut()
            .find(|provider| provider.id == id)
        else {
            return Ok(Vec::new());
        };
        provider.models = new_models;
        let missing_selection = self.selection.provider == id
            && models::find_model(
                &self.models,
                &self.selection.provider,
                &self.selection.model,
            )
            .is_none();
        if missing_selection && let Some(model) = first_model {
            self.selection.model = model;
        }
        self.save_models()?;
        Ok(vec![self.models_event()])
    }

    /// Saves a built-in provider key and returns what a backend fetch needs.
    pub fn prepare_builtin(
        &mut self,
        provider_id: &str,
        api_key: Option<String>,
    ) -> Result<(ModelProtocol, String, Option<String>), String> {
        let provider = models::builtin_provider(provider_id)
            .ok_or_else(|| format!("Provider `{provider_id}` does not exist"))?;
        if let Some(settings) = self.models.builtin.get_mut(provider.id) {
            settings.api_key.clone_from(&api_key);
        } else if api_key.is_some() {
            self.models.builtin.insert(
                provider.id.to_string(),
                BuiltInConfig {
                    api_key: api_key.clone(),
                    models: Vec::new(),
                },
            );
        }
        if self
            .models
            .builtin
            .get(provider.id)
            .is_some_and(|settings| settings.api_key.is_none() && settings.models.is_empty())
        {
            self.models.builtin.remove(provider.id);
        }
        self.save_models()?;
        let request_key = api_key.or_else(|| models::builtin_env_key(provider));
        Ok((
            provider.protocol,
            provider.base_url.to_string(),
            request_key,
        ))
    }

    /// Merges fetched models into a built-in provider.
    pub fn apply_builtin_models(
        &mut self,
        provider_id: &str,
        api_key: Option<&String>,
        fetched: Vec<FetchedModel>,
    ) -> Result<Vec<EventBody>, String> {
        if fetched.is_empty() {
            return Err("The endpoint returned no models".to_string());
        }
        let Some(provider) = models::builtin_provider(provider_id) else {
            return Ok(Vec::new());
        };
        let merged = models::merge_builtin_models(provider, fetched);
        let entry = self
            .models
            .builtin
            .entry(provider.id.to_string())
            .or_default();
        entry.api_key = api_key.cloned();
        entry.models = merged;
        let missing_selection = self.selection.provider == provider.id
            && models::find_model(
                &self.models,
                &self.selection.provider,
                &self.selection.model,
            )
            .is_none();
        if missing_selection
            && let Some(model) = models::provider_models(&self.models, provider)
                .into_iter()
                .next()
        {
            self.selection.model = model.model;
        }
        self.save_models()?;
        Ok(vec![self.models_event()])
    }

    /// Appends an MCP load hint into the current session.
    pub fn apply_mcp_usage(&mut self, name: &str, body: &str) -> Result<Vec<EventBody>, String> {
        if self.session_path.is_none() {
            return Err("Cannot determine the current session".to_string());
        }
        let element = mcp_loaded_hint(name, body);
        let index = self.session.elements.len();
        self.session.elements.push(element.clone());
        self.save_session()?;
        let mut events = vec![self.session_event(SessionChange::InsertElement { index, element })];
        events.extend(self.apply_mcp_status(name, McpStatus::Connected));
        Ok(events)
    }
}

/// Builds the tail hint that announces one loaded MCP server.
fn mcp_loaded_hint(name: &str, body: &str) -> Element {
    let title = format!("{MCP_LOADED_HINT_PREFIX} {name}");
    Element::new(ElementKind::Hint, None, hint_body(&title, body)).with_mcp(McpRef {
        server: name.to_string(),
    })
}

/// Builds the tail hint that announces one unloaded MCP server.
fn mcp_unloaded_hint(name: &str) -> Element {
    let title = format!("{MCP_UNLOADED_HINT_PREFIX} {name}");
    let detail = format!(
        "MCP server `{name}` has been unloaded from this session. Its tools are no longer available. Do not call its tools or operate on it again."
    );
    Element::new(ElementKind::Hint, None, hint_body(&title, &detail)).with_mcp(McpRef {
        server: name.to_string(),
    })
}

/// Estimates request-only token additions without network access.
///
/// Uses configured server metadata and cached MCP tool lists so commands on the
/// shared state never wait on MCP I/O.
#[must_use]
pub fn cached_session_tail(configs: &[McpConfig], session: &Session) -> UsageTail {
    let bindings = mcp::bindings_from_configs_cached(configs, &session.mcp_servers());
    usage::tail_usage(session.front.permission, &session.front.projects, &bindings)
}

pub fn session_tail(storage: &Storage, session: &Session) -> UsageTail {
    let bindings = mcp::bindings_for(storage, &session.mcp_servers());
    usage::tail_usage(session.front.permission, &session.front.projects, &bindings)
}

fn custom_models_from_fetched(fetched: Vec<FetchedModel>) -> Vec<CustomModel> {
    fetched
        .into_iter()
        .map(|model| CustomModel {
            id: model.id,
            name: model.name,
            context_window: model.context_window,
        })
        .collect()
}

fn first_session_path(nodes: &[SessionNode]) -> Option<PathBuf> {
    nodes.iter().find_map(|node| match node {
        SessionNode::Session(file) => Some(file.path.clone()),
        SessionNode::Folder(folder) => first_session_path(&folder.children),
    })
}

fn ensure_loaded_opening(storage: &Storage, session: &mut Session) {
    if !session.elements.is_empty() {
        return;
    }
    match build_opening(&session.front.projects, storage.home()) {
        Ok(elements) => session.elements = elements,
        Err(error) => eprintln!("rin: backend: cannot load opening context: {error}"),
    }
}

fn new_session_document(storage: &Storage, name: &str) -> Result<Session, String> {
    let elements = build_opening(&[], storage.home())
        .map_err(|error| format!("Cannot load opening context: {error}"))?;
    let mut session = Session::new(FrontMatter {
        desc: Some(name.to_string()),
        permission: Permission::AskTerminal,
        input_lock: InputLock::HalfOpen,
        ..FrontMatter::default()
    });
    session.elements = elements;
    Ok(session)
}

fn new_draft_session(
    storage: &Storage,
    root: Option<&Path>,
    tree: &mut Vec<SessionNode>,
) -> (Session, Option<PathBuf>) {
    let session = match new_session_document(storage, "untitled") {
        Ok(session) => session,
        Err(message) => {
            eprintln!("rin: backend: {message}");
            Session::default()
        }
    };
    let Some(root) = root else {
        return (session, None);
    };
    let path = new_session_draft_path(root);
    match save_session(&session, &path) {
        Ok(()) => {
            if let Ok(nodes) = list_sessions(root) {
                *tree = nodes;
            }
            (session, Some(path))
        }
        Err(error) => {
            eprintln!(
                "rin: backend: cannot save session `{}`: {error}",
                path.display()
            );
            (session, None)
        }
    }
}

fn load_skills_for(storage: &Storage, projects: &[String]) -> Vec<Skill> {
    let skills = match list_skills(projects, storage.home()) {
        Ok(skills) => skills,
        Err(error) => {
            eprintln!("rin: backend: cannot list skills: {error}");
            return Vec::new();
        }
    };
    let mut by_name = BTreeMap::new();
    for skill in skills {
        by_name.insert(skill.name.to_lowercase(), skill);
    }
    by_name.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::AppState;
    use crate::storage::Storage;
    use rin_core::{
        CommandBody, ElementKind, EventBody, MCP_LOADED_HINT_PREFIX, MCP_UNLOADED_HINT_PREFIX,
        McpConfig, McpStatus, ModelSelection, PROJECT_LOADED_HINT_PREFIX,
        PROJECT_UNLOADED_HINT_PREFIX, Permission, SessionChange, Skill, SkillSummary,
    };
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn snapshot_copies_authoritative_state() {
        let mut state = AppState {
            session_path: Some(PathBuf::from("a.md")),
            models_error: Some("bad config".to_string()),
            ..AppState::default()
        };
        state.session.push(ElementKind::User, None, "hello");
        state
            .mcp_status
            .insert("server".to_string(), McpStatus::Connected);
        state.skills.push(Skill {
            name: "bsc".to_string(),
            description: "BSC compiler".to_string(),
            path: PathBuf::from("bsc/SKILL.md"),
        });
        let snapshot = state.snapshot();
        assert_eq!(snapshot.session_path, Some(PathBuf::from("a.md")));
        assert_eq!(snapshot.session.elements.len(), 1);
        assert_eq!(snapshot.models.error.as_deref(), Some("bad config"));
        assert_eq!(
            snapshot.mcp.status.get("server"),
            Some(&McpStatus::Connected)
        );
        assert_eq!(
            snapshot.skills,
            vec![SkillSummary {
                name: "bsc".to_string(),
                description: "BSC compiler".to_string(),
                path: PathBuf::from("bsc/SKILL.md"),
            }]
        );
    }

    #[test]
    fn remembers_the_last_session_on_the_backend() {
        let home = tempdir().expect("temp home");
        let mut state = AppState {
            storage: Storage::from_home(home.path().to_path_buf()),
            ..AppState::default()
        };
        let path = home.path().join("sessions").join("sample.md");
        state.session_path = Some(path.clone());
        state.sync_last_session();
        let stored = crate::storage::session_state::load(&state.storage).expect("loads state");
        assert_eq!(stored.last_session, Some(path));
    }

    #[test]
    fn apply_updates_selection_and_queue() {
        let home = tempdir().expect("temp home");
        let mut state = AppState {
            storage: Storage::from_home(home.path().to_path_buf()),
            ..AppState::default()
        };
        state.session.input = "old".to_string();
        let events = state
            .apply(CommandBody::SetQueue {
                text: "next".to_string(),
            })
            .expect("sets queue");
        assert_eq!(state.session.input, "next");
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::SetInput { text },
                ..
            } if text == "next"
        )));
        let selection = ModelSelection {
            provider: "deepseek".to_string(),
            model: "deepseek-flash".to_string(),
            effort: rin_core::ReasoningEffort::Low,
        };
        let events = state
            .apply(CommandBody::SetModelSelection {
                selection: selection.clone(),
            })
            .expect("sets selection");
        assert_eq!(state.selection, selection);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, EventBody::Models(_)))
        );
        let events = state
            .apply(CommandBody::SetPermission {
                permission: Permission::Allow,
            })
            .expect("sets permission");
        assert_eq!(state.session.front.permission, Permission::Allow);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::SetFrontMatter { front },
                ..
            } if front.permission == Permission::Allow
        )));
        assert!(
            state
                .apply(CommandBody::DeleteElement { index: 0 })
                .is_err()
        );
    }

    #[test]
    fn apply_adds_and_removes_pending_attachments() {
        let mut state = AppState::default();
        state.pending_attachments.push(rin_core::Attachment {
            id: "a1b2c3d".to_string(),
            kind: rin_core::AttachmentKind::File,
            name: "notes.txt".to_string(),
            path: "/cas/a.txt".to_string(),
            media_type: None,
        });
        let events = state
            .apply(CommandBody::RemoveAttachment { index: 0 })
            .expect("removes attachment");
        assert_eq!(state.pending_attachments, Vec::new());
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Attachments(items) if items.is_empty()
        )));
    }

    #[test]
    fn derives_pending_attachments_from_input_references() {
        let mut state = AppState::default();
        let first = rin_core::Attachment {
            id: "a1b2c3d".to_string(),
            kind: rin_core::AttachmentKind::File,
            name: "notes.txt".to_string(),
            path: "/cas/a.txt".to_string(),
            media_type: None,
        };
        let second = rin_core::Attachment {
            id: "0123456".to_string(),
            kind: rin_core::AttachmentKind::File,
            name: "other.txt".to_string(),
            path: "/cas/b.txt".to_string(),
            media_type: None,
        };
        state.push_attachment(first.clone());
        state.push_attachment(second.clone());

        let events = state
            .apply(CommandBody::SetQueue {
                text: "use @a1b2c3d now".to_string(),
            })
            .expect("sets queue");
        assert_eq!(state.pending_attachments, vec![first.clone()]);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Attachments(items)
                if items.len() == 1 && items[0].id == "a1b2c3d"
        )));

        let events = state
            .apply(CommandBody::SetQueue {
                text: "use it now".to_string(),
            })
            .expect("sets queue");
        assert_eq!(state.pending_attachments, Vec::new());
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Attachments(items) if items.is_empty()
        )));

        state
            .apply(CommandBody::SetQueue {
                text: "use @a1b2c3d now".to_string(),
            })
            .expect("sets queue");
        assert_eq!(state.pending_attachments, vec![first.clone()]);

        let events = state
            .apply(CommandBody::RemoveAttachment { index: 0 })
            .expect("removes attachment");
        assert_eq!(state.session.input, "use now");
        assert_eq!(state.pending_attachments, Vec::new());
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::SetInput { text },
                ..
            } if text == "use now"
        )));
        assert_eq!(state.referenced_attachments("@a1b2c3d"), vec![first]);
        assert_eq!(state.referenced_attachments("@0123456"), vec![second]);
    }

    fn state_with_session(home: &std::path::Path) -> AppState {
        fs::create_dir_all(home.join("sessions")).expect("sessions dir");
        let mut state = AppState {
            storage: Storage::from_home(home.to_path_buf()),
            session_path: Some(home.join("sessions").join("test.md")),
            ..AppState::default()
        };
        state
            .session
            .elements
            .push(rin_core::Element::new(ElementKind::System, None, "opening"));
        state
    }

    #[test]
    fn project_add_and_remove_append_tail_hints() {
        let home = tempdir().expect("temp home");
        let project = home.path().join("project");
        let skill_dir = project.join(".agents").join("skills").join("demo");
        fs::create_dir_all(&skill_dir).expect("project dirs");
        fs::write(project.join("AGENTS.md"), "project rules\n").expect("agents");
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo\ndescription: Demo skill\n---\n\n# demo\n",
        )
        .expect("skill");
        let mut state = state_with_session(home.path());
        fs::create_dir_all(home.path().join("sessions")).expect("sessions dir");
        let path = project.display().to_string();
        state
            .apply(CommandBody::AddProject { path: path.clone() })
            .expect("adds project");
        assert_eq!(state.session.front.projects, vec![path]);
        assert_eq!(state.session.elements[0].body, "opening");
        let loaded = state.session.elements.last().expect("loaded hint");
        assert_eq!(loaded.kind, ElementKind::Hint);
        assert!(loaded.body.starts_with(PROJECT_LOADED_HINT_PREFIX));
        assert!(loaded.body.contains("project rules"));
        assert!(loaded.body.contains("demo"));
        let count = state.session.elements.len();
        state
            .apply(CommandBody::RemoveProject { index: 0 })
            .expect("removes project");
        assert_eq!(state.session.front.projects, Vec::<String>::new());
        assert_eq!(state.session.elements.len(), count + 1);
        assert_eq!(state.session.elements[0].body, "opening");
        let unloaded = state.session.elements.last().expect("unloaded hint");
        assert_eq!(unloaded.kind, ElementKind::Hint);
        assert!(unloaded.body.starts_with(PROJECT_UNLOADED_HINT_PREFIX));
        assert!(unloaded.body.contains("Do not operate"));
    }

    #[test]
    fn mcp_usage_and_deletion_append_tail_hints() {
        let home = tempdir().expect("temp home");
        let mut state = state_with_session(home.path());
        let events = state
            .apply_mcp_usage("demo", "MCP server demo usage")
            .expect("adds mcp usage");
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::InsertElement { index: 1, element },
                ..
            } if element.kind == ElementKind::Hint && element.mcp.is_some()
        )));
        assert_eq!(state.session.mcp_servers(), vec!["demo".to_string()]);
        let loaded = state.session.elements.last().expect("loaded hint");
        assert!(loaded.body.starts_with(MCP_LOADED_HINT_PREFIX));
        assert!(loaded.body.contains("MCP server demo usage"));
        state
            .apply(CommandBody::DeleteElement { index: 1 })
            .expect("deletes mcp hint");
        assert_eq!(state.session.mcp_servers(), Vec::<String>::new());
        let unloaded = state.session.elements.last().expect("unloaded hint");
        assert_eq!(unloaded.kind, ElementKind::Hint);
        assert!(unloaded.body.starts_with(MCP_UNLOADED_HINT_PREFIX));
        assert!(unloaded.body.contains("Do not call"));
        state
            .apply_mcp_usage("demo", "MCP server demo usage")
            .expect("reloads mcp usage");
        assert_eq!(state.session.mcp_servers(), vec!["demo".to_string()]);
    }

    #[test]
    fn deleting_active_mcp_config_appends_unload_hint() {
        let home = tempdir().expect("temp home");
        let mut state = state_with_session(home.path());
        let config = McpConfig {
            name: "demo".to_string(),
            url: "http://127.0.0.1:9000/mcp".to_string(),
            headers: BTreeMap::new(),
            start: None,
            stop: None,
            process: None,
            cwd: "project".to_string(),
        };
        crate::mcp::create_config(&state.storage, &config).expect("creates mcp config");
        state.reload_mcps();
        state
            .apply_mcp_usage("demo", "MCP server demo usage")
            .expect("adds mcp usage");
        let events = state
            .apply(CommandBody::DeleteMcpConfig {
                name: "demo".to_string(),
            })
            .expect("deletes mcp config");
        assert_eq!(state.session.mcp_servers(), Vec::<String>::new());
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::InsertElement { element, .. },
                ..
            } if element.body.starts_with(MCP_UNLOADED_HINT_PREFIX)
        )));
    }
}
