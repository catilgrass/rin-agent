//! Application state, backend event handling and the terminal event loop.
//!
//! The backend remains the source of truth. The app mirrors snapshots and
//! incremental events into local fields and sends user commands over the same
//! persistent connection the GUI uses.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event};
use rin_core::{
    Attachment, CommandBody, ElementKind, EventBody, InternalMcpSummary, McpConfig, McpStatus,
    ModelSelection, ModelsConfig, RuntimeView, Session, SessionChange, SessionNode, SkillSummary,
    Snapshot, UsageView, find_model,
};

use crate::client::{self, BackendClient, ConnectionEvent};
use crate::help::HelpState;
use crate::index_view::IndexState;
use crate::input::TextInput;
use crate::models_view::ModelsState;
use crate::permissions::PermissionsState;
use crate::picker::PickerState;
use crate::preview::PreviewCache;
use crate::question::QuestionState;
use crate::sessions::{SessionsForm, SessionsState};
use crate::transcript::FoldState;
use crate::ui;

/// Delay between idle terminal polls.
const EVENT_POLL: Duration = Duration::from_millis(50);
/// Redraw interval while a model stream or retry animation is active.
const SPINNER_TICK: Duration = Duration::from_millis(100);

/// Modal input state for editing one context element.
#[derive(Debug)]
pub struct ElementEditState {
    /// Element index being edited.
    pub(crate) index: usize,
    /// Multiline replacement body.
    pub(crate) input: TextInput,
}

/// State of the pending attachment list overlay.
#[derive(Debug)]
pub struct AttachmentsState {
    /// Selected pending attachment index.
    pub(crate) selected: Option<usize>,
    /// Path input form when attaching a local file.
    pub(crate) form: Option<TextInput>,
}

impl AttachmentsState {
    /// Creates the overlay state focused on the first attachment when present.
    #[must_use]
    pub fn new(count: usize) -> Self {
        Self {
            selected: (count > 0).then_some(0),
            form: None,
        }
    }
}

/// Which modal or overlay is open over the main interface.
#[derive(Debug)]
pub enum Overlay {
    /// Main transcript and input only.
    None,
    /// Backend confirmation request, blocking until answered.
    Confirm,
    /// Backend blocking question, blocking until answered or stopped.
    Question(QuestionState),
    /// Multiline editor for one context element.
    ElementEditor(ElementEditState),
    /// Pending attachment list and path form.
    Attachments(AttachmentsState),
    /// Local confirmation before deleting a context element.
    DeleteElement(usize),
    /// Sessions overlay with pinned dirs, projects, MCP servers and session tree.
    Sessions(SessionsState),
    /// Backend-backed directory picker opened from Sessions.
    Picker(PickerState),
    /// Models overlay with provider models and forms.
    Models(ModelsState),
    /// Permission chooser overlay.
    Permissions(PermissionsState),
    /// Context usage overlay.
    Usage,
    /// Project index overlay with report details.
    Index(IndexState),
    /// Key binding reference overlay.
    Help(HelpState),
}

/// Local mirror of backend state plus terminal editing state.
pub struct App {
    pub(crate) host: IpAddr,
    pub(crate) backend: BackendClient,
    pub(crate) events: mpsc::Receiver<ConnectionEvent>,
    pub(crate) session: Session,
    pub(crate) sessions_root: Option<PathBuf>,
    pub(crate) current_session: Option<PathBuf>,
    pub(crate) tree: Vec<SessionNode>,
    pub(crate) pinned_dirs: Vec<String>,
    pub(crate) mcp_configs: Vec<McpConfig>,
    pub(crate) mcp_internal: Vec<InternalMcpSummary>,
    pub(crate) mcp_status: BTreeMap<String, McpStatus>,
    pub(crate) models: ModelsConfig,
    pub(crate) selection: ModelSelection,
    pub(crate) skills: Vec<SkillSummary>,
    pub(crate) pending_attachments: Vec<Attachment>,
    pub(crate) runtime: RuntimeView,
    pub(crate) usage: UsageView,
    pub(crate) error: Option<String>,
    pub(crate) input: TextInput,
    pub(crate) folds: HashMap<usize, FoldState>,
    pub(crate) scroll_from_bottom: usize,
    pub(crate) selected_element: Option<usize>,
    pub(crate) overlay: Overlay,
    pub(crate) slash_selected: usize,
    pub(crate) slash_dismissed: bool,
    pub(crate) confirm_replied: Option<u32>,
    pub(crate) question_submitted: Option<usize>,
    pub(crate) connection_error: Option<String>,
    pub(crate) last_width: usize,
    pub(crate) max_scroll: usize,
    pub(crate) viewport_height: usize,
    pub(crate) should_quit: bool,
    pub(crate) started: Instant,
    pub(crate) next_request: u32,
    pub(crate) sessions_return: Option<SessionsState>,
    pub(crate) next_mcp_probe: Option<Instant>,
    pub(crate) next_index_poll: Option<Instant>,
    pub(crate) index_report: Option<rin_core::IndexReport>,
    pub(crate) preview: PreviewCache,
}

impl App {
    /// Builds the app from the first snapshot and starts its command client.
    pub(crate) fn new(
        host: IpAddr,
        backend: BackendClient,
        events: mpsc::Receiver<ConnectionEvent>,
        snapshot: Snapshot,
    ) -> Self {
        let mut app = Self {
            host,
            backend,
            events,
            session: Session::default(),
            sessions_root: None,
            current_session: None,
            tree: Vec::new(),
            pinned_dirs: Vec::new(),
            mcp_configs: Vec::new(),
            mcp_internal: Vec::new(),
            mcp_status: BTreeMap::new(),
            models: ModelsConfig::default(),
            selection: rin_core::default_selection(),
            skills: Vec::new(),
            pending_attachments: Vec::new(),
            runtime: RuntimeView::default(),
            usage: UsageView::default(),
            error: None,
            input: TextInput::new(true),
            folds: HashMap::new(),
            scroll_from_bottom: 0,
            selected_element: None,
            overlay: Overlay::None,
            slash_selected: 0,
            slash_dismissed: false,
            confirm_replied: None,
            question_submitted: None,
            connection_error: None,
            last_width: 80,
            max_scroll: 0,
            viewport_height: 0,
            should_quit: false,
            started: Instant::now(),
            next_request: 0,
            sessions_return: None,
            next_mcp_probe: None,
            next_index_poll: None,
            index_report: None,
            preview: PreviewCache::default(),
        };
        app.apply_snapshot(snapshot);
        app
    }

    /// Returns whether the connected backend runs on this machine.
    pub(crate) fn is_local_backend(&self) -> bool {
        self.host == IpAddr::from([127, 0, 0, 1])
    }

    /// Returns whether the main input owns the cursor and normal keys.
    pub(crate) const fn main_input_focused(&self) -> bool {
        matches!(self.overlay, Overlay::None)
            && self.runtime.pending_confirm.is_none()
            && self.runtime.pending_question.is_none()
    }

    /// Adopts the pending attachment table and inserts an `@id ` inline for
    /// each newly attached attachment at the input cursor.
    fn apply_attachments(&mut self, items: Vec<Attachment>) {
        let text = self.input.value();
        let referenced = rin_core::referenced_attachment_ids(&text);
        let added: Vec<String> = items
            .iter()
            .filter(|item| {
                !self.pending_attachments.iter().any(|old| old.id == item.id)
                    && !referenced.contains(&item.id)
            })
            .map(|item| item.id.clone())
            .collect();
        self.pending_attachments = items;
        if !added.is_empty() {
            for id in added {
                self.input.insert_str(&format!("@{id} "));
            }
            self.sync_queue();
        }
        self.clamp_attachment_selection();
        self.request_missing_previews();
    }

    /// Applies one connection event to the local view state.
    pub(crate) fn on_connection_event(&mut self, event: ConnectionEvent) {
        match event {
            ConnectionEvent::Event(EventBody::Snapshot(snapshot)) => {
                self.apply_snapshot(*snapshot);
            }
            ConnectionEvent::Event(EventBody::Ack { .. } | EventBody::Terminal { .. }) => {}
            ConnectionEvent::Event(EventBody::AttachmentPreview {
                request,
                path,
                result,
            }) => {
                self.handle_attachment_preview(request, &path, result);
            }
            ConnectionEvent::Event(EventBody::Index(report)) => {
                self.index_report = Some(report);
            }
            ConnectionEvent::Event(EventBody::Directory { request, result }) => {
                if let Overlay::Picker(state) = &mut self.overlay {
                    state.apply_directory(request, result);
                }
            }
            ConnectionEvent::Event(EventBody::Error { id: _, message }) => {
                self.apply_command_error(message);
            }
            ConnectionEvent::Event(EventBody::Session { path, change }) => {
                let is_current = path.as_deref() == self.current_session.as_deref();
                if is_current || matches!(change, SessionChange::Replace(_)) {
                    self.current_session = path;
                    self.apply_session_change(change);
                }
            }
            ConnectionEvent::Event(EventBody::Tree { nodes }) => {
                self.tree = nodes;
            }
            ConnectionEvent::Event(EventBody::Models(view)) => {
                self.models = view.config;
                self.selection = view.selection;
                if let Some(error) = view.error {
                    self.error = Some(error);
                }
                if let Overlay::Models(state) = &mut self.overlay {
                    if state.form.as_ref().is_some_and(|form| form.fetching) {
                        state.form = None;
                    }
                    state.refreshing = None;
                }
            }
            ConnectionEvent::Event(EventBody::Mcp(view)) => {
                self.mcp_configs = view.configs;
                self.mcp_internal = view.internal;
                self.mcp_status = view.status;
                if let Overlay::Sessions(state) = &mut self.overlay
                    && state
                        .form
                        .as_ref()
                        .is_some_and(SessionsForm::is_fetching_mcp)
                {
                    state.form = None;
                }
            }
            ConnectionEvent::Event(EventBody::PinnedDirs(dirs)) => {
                self.pinned_dirs = dirs;
            }
            ConnectionEvent::Event(EventBody::Skills(skills)) => {
                self.skills = skills;
            }
            ConnectionEvent::Event(EventBody::Attachments(items)) => {
                self.apply_attachments(items);
            }
            ConnectionEvent::Event(EventBody::Runtime { path, view }) => {
                if path.as_deref() == self.current_session.as_deref() || path.is_none() {
                    self.runtime = *view;
                    self.error = self.runtime.error.clone();
                    self.sync_runtime_overlay();
                }
            }
            ConnectionEvent::Event(EventBody::Usage(usage)) => {
                self.usage = usage;
            }
            ConnectionEvent::Event(EventBody::Quit) => {
                self.should_quit = true;
            }
            ConnectionEvent::Event(EventBody::InstallResult { result }) => {
                if let Err(message) = result {
                    self.error = Some(message);
                }
            }
            ConnectionEvent::Closed(message) => {
                self.connection_error = Some(message);
            }
        }
    }

    /// Applies a complete authoritative snapshot.
    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        let Snapshot {
            session_path,
            sessions_root,
            session,
            tree,
            models,
            mcp,
            pinned_dirs,
            skills,
            pending_attachments,
            runtime,
            usage,
        } = snapshot;
        self.current_session = session_path;
        self.sessions_root = sessions_root;
        self.tree = tree;
        self.pinned_dirs = pinned_dirs;
        self.models = models.config;
        self.selection = models.selection;
        self.mcp_configs = mcp.configs;
        self.mcp_internal = mcp.internal;
        self.mcp_status = mcp.status;
        self.skills = skills;
        self.pending_attachments = pending_attachments;
        self.usage = usage;
        self.runtime = runtime;
        self.error = self.runtime.error.clone().or(models.error);
        self.connection_error = None;
        self.folds.clear();
        self.selected_element = None;
        self.scroll_from_bottom = 0;
        self.overlay = Overlay::None;
        self.sessions_return = None;
        self.next_mcp_probe = None;
        self.next_index_poll = None;
        self.index_report = None;
        self.preview.clear_pending();
        self.slash_selected = 0;
        self.slash_dismissed = true;
        self.confirm_replied = None;
        self.question_submitted = None;
        self.input.replace_mapped(&session.input);
        self.session = session;
        self.sync_runtime_overlay();
        self.request_missing_previews();
    }

    /// Applies one incremental session document change.
    fn apply_session_change(&mut self, change: SessionChange) {
        match change {
            SessionChange::Replace(session) => {
                self.input.replace_mapped(&session.input);
                self.session = session;
                self.folds.clear();
                self.selected_element = None;
                self.scroll_from_bottom = 0;
                if matches!(
                    self.overlay,
                    Overlay::ElementEditor(_) | Overlay::DeleteElement(_) | Overlay::Question(_)
                ) {
                    self.overlay = Overlay::None;
                }
                self.sync_runtime_overlay();
                self.request_missing_previews();
            }
            SessionChange::InsertElement { index, element } => {
                let index = index.min(self.session.elements.len());
                self.session.elements.insert(index, element);
                self.folds.clear();
                self.selected_element = self.selected_element.map(|selected| {
                    if selected >= index {
                        selected + 1
                    } else {
                        selected
                    }
                });
                self.request_missing_previews();
            }
            SessionChange::UpdateElement { index, element } => {
                if let Some(slot) = self.session.elements.get_mut(index) {
                    *slot = element;
                }
                self.request_missing_previews();
            }
            SessionChange::AppendText { index, text } => {
                if let Some(element) = self.session.elements.get_mut(index) {
                    element.body.push_str(&text);
                }
            }
            SessionChange::RemoveElement { index } => {
                if index < self.session.elements.len() {
                    self.session.elements.remove(index);
                    self.folds.clear();
                    self.selected_element = match self.selected_element {
                        Some(selected) if selected == index => None,
                        Some(selected) if selected > index => Some(selected - 1),
                        other => other,
                    };
                    self.adjust_overlays_after_remove(index);
                }
            }
            SessionChange::SetInput { text } => {
                self.session.input.clone_from(&text);
                self.input.replace_mapped(&text);
            }
            SessionChange::SetFrontMatter { front } => {
                self.session.front = front;
            }
        }
    }

    /// Keeps element-targeted overlays valid after one element disappears.
    fn adjust_overlays_after_remove(&mut self, removed: usize) {
        match &mut self.overlay {
            Overlay::ElementEditor(state) => {
                if state.index == removed {
                    self.overlay = Overlay::None;
                } else if state.index > removed {
                    state.index -= 1;
                }
            }
            Overlay::DeleteElement(target) => {
                if *target == removed {
                    self.overlay = Overlay::None;
                } else if *target > removed {
                    *target -= 1;
                }
            }
            Overlay::Question(state) if state.element() >= removed => {
                self.overlay = Overlay::None;
            }
            Overlay::None
            | Overlay::Confirm
            | Overlay::Attachments(_)
            | Overlay::Question(_)
            | Overlay::Sessions(_)
            | Overlay::Picker(_)
            | Overlay::Models(_)
            | Overlay::Permissions(_)
            | Overlay::Usage
            | Overlay::Index(_)
            | Overlay::Help(_) => {}
        }
    }

    /// Aligns the attachment overlay selection with the updated list.
    fn clamp_attachment_selection(&mut self) {
        if let Overlay::Attachments(state) = &mut self.overlay {
            let len = self.pending_attachments.len();
            state.selected = if len == 0 {
                None
            } else {
                Some(state.selected.unwrap_or(0).min(len - 1))
            };
        }
    }

    /// Shows, keeps, or closes runtime-owned blocking modals.
    pub(crate) fn sync_runtime_overlay(&mut self) {
        if let Some(confirm) = self.runtime.pending_confirm.clone() {
            if self.confirm_replied != Some(confirm.id) {
                self.confirm_replied = None;
            }
            self.overlay = Overlay::Confirm;
            return;
        }
        self.confirm_replied = None;
        if let Some(index) = self.runtime.pending_question {
            let keep = matches!(
                &self.overlay,
                Overlay::Question(state) if state.element() == index
            );
            if !keep {
                let body = self
                    .session
                    .elements
                    .get(index)
                    .map_or("", |element| element.body.as_str());
                self.overlay = Overlay::Question(QuestionState::new(index, body));
                self.question_submitted = None;
            }
            return;
        }
        self.question_submitted = None;
        if matches!(self.overlay, Overlay::Confirm | Overlay::Question(_)) {
            self.overlay = Overlay::None;
        }
    }

    /// Counts conversation elements excluding request-only indexes.
    pub(crate) fn conversation_len(&self) -> usize {
        self.session
            .elements
            .iter()
            .filter(|element| {
                !matches!(
                    element.kind,
                    ElementKind::System | ElementKind::Skills | ElementKind::Mcp
                )
            })
            .count()
    }

    /// Returns the session title shown in the header.
    pub(crate) fn session_title(&self) -> String {
        self.session
            .front
            .desc
            .clone()
            .or_else(|| {
                self.current_session
                    .as_ref()
                    .and_then(|path| path.file_stem())
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "rin".to_string())
    }

    /// Returns the selected model display name.
    pub(crate) fn model_label(&self) -> String {
        find_model(
            &self.models,
            &self.selection.provider,
            &self.selection.model,
        )
        .map_or_else(|| self.selection.model.clone(), |entry| entry.model_name)
    }

    /// Returns an active spinner message, or `None` when the app is idle.
    pub(crate) fn status_message(&self) -> Option<String> {
        if self.runtime.compacting {
            return Some("Compacting context...".to_string());
        }
        if let Some(tool) = self.runtime.preparing.as_deref() {
            return Some(format!("Preparing {tool}..."));
        }
        if self.runtime.live {
            return Some("Working...".to_string());
        }
        if let Some(retry) = self.runtime.retry.as_ref()
            && retry.active
        {
            return Some(format!(
                "Retrying {} of {}...",
                retry.tried.saturating_add(1).min(retry.limit),
                retry.limit
            ));
        }
        None
    }

    /// Returns the error text with retry progress, when an error is present.
    pub(crate) fn error_text(&self) -> Option<String> {
        let message = self.error.as_deref()?;
        Some(match self.runtime.retry.as_ref() {
            Some(retry) if retry.active => format!(
                "{message} (retrying {} of {})",
                retry.tried.saturating_add(1).min(retry.limit),
                retry.limit
            ),
            Some(retry) => format!("{message} (retried {} of {})", retry.tried, retry.limit),
            None => message.to_string(),
        })
    }

    /// Returns whether the event loop must redraw for spinner progress.
    pub(crate) fn has_spinner(&self) -> bool {
        self.status_message().is_some()
    }

    /// Dismisses the error bar and tells the backend to clear its error.
    pub(crate) fn clear_error(&mut self) {
        if self.error.take().is_some() {
            self.send_command(CommandBody::ClearError);
        }
    }

    /// Sends one command and shows any local connection error in the error bar.
    pub(crate) fn send_command(&mut self, body: CommandBody) -> bool {
        match self.backend.send(body) {
            Ok(_) => true,
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }

    /// Stores an error for the error bar.
    pub(crate) fn show_error(&mut self, message: String) {
        self.error = Some(message);
    }

    /// Applies a backend command error to any waiting form and the error bar.
    pub(crate) fn apply_command_error(&mut self, message: String) {
        if let Overlay::Sessions(state) = &mut self.overlay
            && let Some(form) = &mut state.form
            && form.fetching
        {
            form.fetching = false;
            form.error = Some(message.clone());
        }
        if let Overlay::Models(state) = &mut self.overlay {
            if let Some(form) = &mut state.form
                && form.fetching
            {
                form.fetching = false;
                form.error = Some(message.clone());
            }
            state.refreshing = None;
        }
        self.show_error(message);
    }
}

/// Runs the terminal frontend against `host:port`, returning terminal errors.
///
/// # Errors
///
/// Returns a message when the terminal cannot enter raw or alternate mode or
/// when reading or drawing terminal events fails.
pub fn run(host: IpAddr, port: u16) -> Result<(), String> {
    let snapshot = match client::fetch_snapshot(host, port) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            eprintln!("rin: cannot load initial state: {error}");
            client::empty_snapshot()
        }
    };
    let backend = BackendClient::new();
    let (sender, receiver) = mpsc::channel();
    backend.spawn_events(host, port, sender);
    let mut app = App::new(host, backend, receiver, snapshot);
    let mut screen = ui::Screen::enter()?;
    let mut redraw = true;
    let mut last_tick = Instant::now();
    loop {
        while let Ok(event) = app.events.try_recv() {
            app.on_connection_event(event);
            redraw = true;
        }
        if app.poll_sessions_mcp() {
            redraw = true;
        }
        if app.poll_index() {
            redraw = true;
        }
        if app.has_spinner() && last_tick.elapsed() >= SPINNER_TICK {
            last_tick = Instant::now();
            redraw = true;
        }
        if redraw {
            screen.draw(&mut app)?;
            redraw = false;
        }
        if app.should_quit {
            break;
        }
        if event::poll(EVENT_POLL).map_err(|error| format!("terminal poll failed: {error}"))? {
            match event::read().map_err(|error| format!("terminal read failed: {error}"))? {
                Event::Key(key) if key.kind != event::KeyEventKind::Release => {
                    app.on_key(key);
                    redraw = true;
                }
                Event::Paste(text) => {
                    app.on_paste(&text);
                    redraw = true;
                }
                Event::Resize(_, _) => redraw = true,
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{App, Overlay};
    use crate::client::{self, BackendClient, ConnectionEvent};
    use rin_core::{ConfirmView, EventBody, RuntimeView};
    use std::net::IpAddr;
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
    fn quit_event_closes_the_frontend() {
        let mut app = test_app();
        assert!(!app.should_quit);
        app.on_connection_event(ConnectionEvent::Event(EventBody::Quit));
        assert!(app.should_quit);
    }

    #[test]
    fn formats_error_with_retry_progress() {
        let mut app = test_app();
        app.error = Some("failed".to_string());
        assert_eq!(app.error_text().as_deref(), Some("failed"));
        app.runtime.retry = Some(rin_core::RetryView {
            active: true,
            tried: 1,
            limit: 4,
        });
        assert_eq!(
            app.error_text().as_deref(),
            Some("failed (retrying 2 of 4)")
        );
        app.runtime.retry = Some(rin_core::RetryView {
            active: false,
            tried: 4,
            limit: 4,
        });
        assert_eq!(app.error_text().as_deref(), Some("failed (retried 4 of 4)"));
    }

    #[test]
    fn opens_and_closes_runtime_modals() {
        let mut app = test_app();
        app.runtime.pending_confirm = Some(ConfirmView {
            id: 7,
            title: "Allow?".to_string(),
            detail: "run".to_string(),
        });
        app.sync_runtime_overlay();
        assert!(matches!(app.overlay, Overlay::Confirm));
        app.runtime.pending_confirm = None;
        app.runtime.pending_question = Some(0);
        app.session.push(
            rin_core::ElementKind::Question,
            None,
            "Question 1: ok\nA. yes",
        );
        app.sync_runtime_overlay();
        assert!(matches!(app.overlay, Overlay::Question(_)));
        app.runtime.pending_question = None;
        app.sync_runtime_overlay();
        assert!(matches!(app.overlay, Overlay::None));
    }

    #[test]
    fn local_host_detection_uses_loopback_only() {
        let app = test_app();
        assert!(app.is_local_backend());
        let mut remote = test_app();
        remote.host = IpAddr::from([0, 0, 0, 0]);
        assert!(!remote.is_local_backend());
    }

    #[test]
    fn status_reports_runtime_activity() {
        let mut app = test_app();
        app.runtime = RuntimeView {
            live: true,
            ..RuntimeView::default()
        };
        assert_eq!(app.status_message().as_deref(), Some("Working..."));
        app.runtime.live = false;
        app.runtime.compacting = true;
        assert_eq!(
            app.status_message().as_deref(),
            Some("Compacting context...")
        );
    }
}
