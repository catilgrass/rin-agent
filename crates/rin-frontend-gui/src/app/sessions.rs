//! Session management, pinned directories and the sessions sheet.

use super::compact::collect_session_paths;
use super::input::queue_content;
use super::mcp_config::{mcp_status_icon, mcp_status_tip};
use super::*;

/// Loads the pinned directories, turning a load failure into a header message.
pub(super) fn pinned_directories_or_error() -> (Vec<String>, Option<String>) {
    match load_pinned_directories() {
        Ok(entries) => (entries, None),
        Err(error) => (
            Vec::new(),
            Some(format!("Cannot load pinned directories: {error}")),
        ),
    }
}

/// Opens a directory in the platform file manager.
pub(super) fn open_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let spawned = Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let spawned = Command::new("xdg-open").arg(path).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let spawned: std::io::Result<std::process::Child> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "opening a directory is not supported on this platform",
    ));
    spawned.map(|_| ())
}

impl RinView {
    pub(super) fn persist_session(&mut self, cx: &mut Context<'_, Self>, report: bool) {
        let Some(path) = self.current_session.clone() else {
            return;
        };
        let queue = self.input.read(cx).value();
        self.session.input = queue.to_string();
        if let Err(error) = self.session.save(&path) {
            if report {
                self.show_error(
                    format!("Cannot save session `{}`: {error}", path.display()),
                    cx,
                );
            } else {
                eprintln!("rin: cannot save session `{}`: {error}", path.display());
            }
        }
    }

    pub(super) fn save_current_session(&mut self, cx: &mut Context<'_, Self>) {
        self.persist_session(cx, true);
    }

    pub(super) fn refresh_sessions(&mut self, cx: &mut Context<'_, Self>) {
        let Some(root) = sessions_dir() else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        match list_sessions(&root) {
            Ok(nodes) => self.session_tree = nodes,
            Err(error) => self.show_error(
                format!(
                    "Cannot read sessions directory `{}`: {error}",
                    root.display()
                ),
                cx,
            ),
        }
    }

    pub(super) fn open_session(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.current_session.as_deref() == Some(path.as_path()) {
            self.overlay = Overlay::None;
            self.sheet_form = None;
            self.mcp_form = None;
            cx.notify();
            return;
        }
        self.commit_edit(cx);
        if self.is_draft_session() && self.conversation_len() > 0 {
            self.reveal_draft_session(cx);
        }
        self.cancel_compact_stream();
        self.persist_session(cx, true);
        let restored = self.tasks.remove(&path);
        let loaded = if restored.is_some() {
            None
        } else {
            let mut session = match Session::load(&path) {
                Ok(session) => session,
                Err(error) => {
                    self.show_error(
                        format!("Cannot load session `{}`: {error}", path.display()),
                        cx,
                    );
                    return;
                }
            };
            ensure_loaded_opening(&mut session);
            Some(session)
        };
        self.stash_current_task();
        let task = if let Some(task) = restored {
            task
        } else {
            let Some(session) = loaded else {
                return;
            };
            SessionTask {
                session,
                live: None,
                pending_confirm: None,
                pending_question: None,
                pending_compaction: None,
                resume: false,
                error: None,
                retry: None,
            }
        };
        let queue = task.session.input.clone();
        self.input.update(cx, |state, cx| {
            state.set_value(queue_content(&queue), window, cx);
            state.focus(window, cx);
        });
        self.set_session(task.session);
        self.current_session = Some(path);
        self.persist_ui_state();
        self.editing = None;
        self.folds.clear();
        self.selected_options.clear();
        self.sheet_form = None;
        self.mcp_form = None;
        self.delete_confirm = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        self.overlay = Overlay::None;
        self.follow_share = Some(1.0);
        self.live = task.live;
        self.pending_confirm = task.pending_confirm;
        self.pending_question = task.pending_question;
        self.pending_compaction = task.pending_compaction;
        if let Some(pending) = self.pending_question.as_ref() {
            self.folds.insert(pending.element, FoldState::Expanded);
        }
        self.resume = task.resume;
        self.error = task.error;
        self.retry = task.retry;
        if self.pending_confirm.is_some() {
            self.refresh_tail_item(CONTEXT_CONFIRM_ITEM);
        }
        if self.error.is_some() {
            self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        }
        if let Some(live) = self.live.as_ref()
            && let Some(result) = live.streamed_result.as_ref()
        {
            let index = result.index;
            self.start_terminal_clock(index, cx);
        }
        self.context_list.scroll_to_end();
        self.request_reindex();
        cx.on_next_frame(window, |this, _window, cx| {
            if this.context_list.is_following_tail() {
                this.context_list.scroll_to_end();
                cx.notify();
            }
        });
        cx.notify();
    }

    pub(super) fn on_toggle_folder(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if !self.collapsed_folders.remove(&path) {
            self.collapsed_folders.insert(path);
        }
        cx.notify();
    }

    pub(super) fn on_add_project(&mut self, path: &str, cx: &mut Context<'_, Self>) {
        if !self
            .session
            .front
            .projects
            .iter()
            .any(|project| project == path)
        {
            self.session.front.projects.push(path.to_string());
            self.refresh_skills();
            self.insert_project_opening(path, cx);
            self.refresh_usage_tail();
            self.save_current_session(cx);
            self.request_reindex();
        }
        self.overlay = Overlay::None;
        self.sheet_form = None;
        self.mcp_form = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        cx.notify();
    }

    pub(super) fn insert_project_opening(&mut self, path: &str, cx: &mut Context<'_, Self>) {
        if is_ssh_directory(path) {
            return;
        }
        let elements = match build_project_opening(Path::new(path)) {
            Ok(elements) => elements,
            Err(error) => {
                self.show_error(format!("Cannot load opening for `{path}`: {error}"), cx);
                return;
            }
        };
        if elements.is_empty() {
            return;
        }
        self.commit_edit(cx);
        let mut system_index = self
            .session
            .elements
            .iter()
            .take_while(|element| element.kind == ElementKind::System)
            .count();
        let mut skill_index = self
            .session
            .elements
            .iter()
            .position(|element| !matches!(element.kind, ElementKind::System | ElementKind::Skills))
            .unwrap_or(self.session.elements.len());
        for element in elements {
            match element.kind {
                ElementKind::System => {
                    self.insert_context_element(system_index, element);
                    system_index += 1;
                    skill_index += 1;
                }
                ElementKind::Skills => {
                    self.insert_context_element(skill_index, element);
                    skill_index += 1;
                }
                _ => {}
            }
        }
        self.folds.clear();
        self.selected_options.clear();
    }

    pub(super) fn on_remove_project(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.session.front.projects.len() {
            return;
        }
        self.commit_edit(cx);
        let path = self.session.front.projects.remove(index);
        self.refresh_skills();
        if !is_ssh_directory(&path) {
            match build_project_opening(Path::new(&path)) {
                Ok(elements) => {
                    for element in elements {
                        if let Some(position) = self.session.elements.iter().position(|candidate| {
                            candidate.kind == element.kind && candidate.body == element.body
                        }) {
                            let _removed = self.remove_context_element(position);
                        }
                    }
                }
                Err(error) => {
                    eprintln!("rin: cannot read opening of `{path}`: {error}");
                }
            }
        }
        self.folds.clear();
        self.selected_options.clear();
        self.refresh_usage_tail();
        self.save_current_session(cx);
        self.request_reindex();
        cx.notify();
    }

    pub(super) fn on_toggle_sheet_form(
        &mut self,
        kind: SheetFormKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if kind == SheetFormKind::NewMcp {
            if self.mcp_form.is_some() {
                self.mcp_form = None;
            } else {
                self.open_mcp_form(None, window, cx);
            }
            cx.notify();
            return;
        }
        if self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == kind)
        {
            self.sheet_form = None;
            cx.notify();
            return;
        }
        self.mcp_form = None;
        let placeholder = match kind {
            SheetFormKind::NewSession => "Session name or folder/name (optional)",
            SheetFormKind::NewDirectory => "Absolute path or ssh:// address",
            SheetFormKind::NewMcp => "",
            SheetFormKind::RenameSession => "Session path",
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder(placeholder)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                this.on_sheet_form_event(event, window, cx);
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = Some(SheetForm {
            kind,
            target: None,
            input,
            error: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn on_sheet_form_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_sheet_form(window, cx),
            InputEvent::Change => {
                if let Some(form) = self.sheet_form.as_mut() {
                    form.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    pub(super) fn submit_sheet_form(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(form) = self.sheet_form.as_ref() else {
            return;
        };
        let kind = form.kind;
        let text = form.input.read(cx).value().trim().to_string();
        match kind {
            SheetFormKind::NewSession => self.create_named_session(&text, window, cx),
            SheetFormKind::NewDirectory => self.create_pinned_directory(&text, cx),
            SheetFormKind::NewMcp => self.submit_mcp_form(cx),
            SheetFormKind::RenameSession => self.rename_session_to(&text, window, cx),
        }
    }

    pub(super) fn create_named_session(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let name = name.trim();
        let Some(root) = sessions_dir() else {
            self.set_form_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        if let Err(error) = fs::create_dir_all(&root) {
            self.set_form_error(
                format!(
                    "Cannot create sessions directory `{}`: {error}",
                    root.display()
                ),
                cx,
            );
            return;
        }
        let (path, leaf) = if name.is_empty() {
            (new_session_draft_path(&root), "untitled".to_string())
        } else {
            let path = match new_session_path(&root, name) {
                Ok(path) => path,
                Err(message) => {
                    self.set_form_error(message, cx);
                    return;
                }
            };
            if let Some(parent) = path.parent()
                && let Err(error) = fs::create_dir_all(parent)
            {
                self.set_form_error(
                    format!(
                        "Cannot create session folder `{}`: {error}",
                        parent.display()
                    ),
                    cx,
                );
                return;
            }
            let leaf = path.file_stem().map_or_else(
                || name.to_string(),
                |stem| stem.to_string_lossy().into_owned(),
            );
            (path, leaf)
        };
        let session = match new_session_document(&leaf) {
            Ok(session) => session,
            Err(message) => {
                self.set_form_error(message, cx);
                return;
            }
        };
        self.commit_edit(cx);
        if self.is_draft_session() && self.conversation_len() > 0 {
            self.reveal_draft_session(cx);
        }
        self.cancel_compact_stream();
        if self.current_session.as_deref() != Some(path.as_path()) {
            self.persist_session(cx, true);
        }
        if let Err(error) = session.save(&path) {
            self.set_form_error(
                format!("Cannot save session `{}`: {error}", path.display()),
                cx,
            );
            return;
        }
        self.stash_current_task();
        let queue = session.input.clone();
        self.input.update(cx, |state, cx| {
            state.set_value(queue_content(&queue), window, cx);
            state.focus(window, cx);
        });
        self.set_session(session);
        self.current_session = Some(path);
        self.persist_ui_state();
        self.editing = None;
        self.folds.clear();
        self.selected_options.clear();
        self.sheet_form = None;
        self.delete_confirm = None;
        self.overlay = Overlay::None;
        self.multi_select = false;
        self.checked_sessions.clear();
        self.refresh_sessions(cx);
        self.request_reindex();
        self.follow_share = Some(1.0);
        self.context_list.scroll_to_end();
        cx.notify();
    }

    pub(super) fn create_pinned_directory(&mut self, raw: &str, cx: &mut Context<'_, Self>) {
        let mut entries = self.pinned_dirs.clone();
        if let Err(message) = add_pinned_directory(&mut entries, raw) {
            self.set_form_error(message, cx);
            return;
        }
        if let Err(error) = save_pinned_directories(&entries) {
            self.set_form_error(format!("Cannot save pinned directories: {error}"), cx);
            return;
        }
        self.pinned_dirs = entries;
        self.sheet_form = None;
        self.mcp_form = None;
        cx.notify();
    }

    pub(super) fn on_remove_pinned(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.pinned_dirs.len() {
            return;
        }
        let mut entries = self.pinned_dirs.clone();
        entries.remove(index);
        if let Err(error) = save_pinned_directories(&entries) {
            self.show_error(format!("Cannot save pinned directories: {error}"), cx);
            return;
        }
        self.pinned_dirs = entries;
        cx.notify();
    }

    pub(super) fn browse_directory(window: &Window, cx: &Context<'_, Self>) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select directory".into()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let receiver = match cx.update(|_window, cx| cx.prompt_for_paths(options)) {
                Ok(receiver) => receiver,
                Err(error) => {
                    eprintln!("rin: cannot open directory picker: {error}");
                    return;
                }
            };
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    eprintln!("rin: directory picker failed: {error}");
                    return;
                }
                Err(error) => {
                    eprintln!("rin: directory picker dropped: {error:?}");
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let raw = path.display().to_string();
            if this
                .update(cx, |view, cx| view.create_pinned_directory(&raw, cx))
                .is_err()
            {
                eprintln!("rin: directory picker result dropped: view closed");
            }
        })
        .detach();
    }

    pub(super) fn start_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let name = sessions_dir()
            .as_deref()
            .and_then(|root| session_relative_path(root, &path))
            .or_else(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            });
        let Some(name) = name else {
            return;
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .default_value(name)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                this.on_sheet_form_event(event, window, cx);
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = Some(SheetForm {
            kind: SheetFormKind::RenameSession,
            target: Some(path),
            input,
            error: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn rename_session_to(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(path) = self
            .sheet_form
            .as_ref()
            .and_then(|form| form.target.clone())
        else {
            return;
        };
        let Some(root) = sessions_dir() else {
            self.set_form_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        let renamed = match rename_session(&root, &path, name) {
            Ok(renamed) => renamed,
            Err(message) => {
                self.set_form_error(message, cx);
                return;
            }
        };
        let stem = renamed.file_stem().map_or_else(
            || name.trim().to_string(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        self.rekey_title_stream(&path, &renamed);
        if self.current_session.as_deref() == Some(path.as_path()) {
            self.current_session = Some(renamed);
            self.persist_ui_state();
            self.session.front.desc = Some(stem);
            self.save_current_session(cx);
        } else if let Some(mut task) = self.tasks.remove(&path) {
            task.session.front.desc = Some(stem);
            if let Err(error) = task.session.save(&renamed) {
                eprintln!(
                    "rin: cannot save renamed background session `{}`: {error}",
                    renamed.display()
                );
            }
            self.tasks.insert(renamed, task);
        } else {
            match Session::load(&renamed) {
                Ok(mut session) => {
                    session.front.desc = Some(stem);
                    if let Err(error) = session.save(&renamed) {
                        self.show_error(
                            format!("Cannot save session `{}`: {error}", renamed.display()),
                            cx,
                        );
                    }
                }
                Err(error) => self.show_error(
                    format!("Cannot load session `{}`: {error}", renamed.display()),
                    cx,
                ),
            }
        }
        self.sheet_form = None;
        self.refresh_sessions(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn on_move_session(&mut self, path: &Path, dir: &Path, cx: &mut Context<'_, Self>) {
        let Some(root) = sessions_dir() else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        let moved = match move_session(&root, path, dir) {
            Ok(moved) => moved,
            Err(message) => {
                self.show_error(message, cx);
                return;
            }
        };
        if moved.as_path() == path {
            return;
        }
        self.rekey_title_stream(path, &moved);
        if self.current_session.as_deref() == Some(path) {
            self.current_session = Some(moved.clone());
            self.persist_ui_state();
        }
        if let Some(task) = self.tasks.remove(path) {
            if let Err(error) = task.session.save(&moved) {
                eprintln!(
                    "rin: cannot save moved background session `{}`: {error}",
                    moved.display()
                );
            }
            self.tasks.insert(moved, task);
        }
        self.checked_sessions.clear();
        self.refresh_sessions(cx);
        cx.notify();
    }

    /// Opens the folder of the active session, falling back to the sessions
    /// root when no session is active.
    pub(super) fn open_session_folder(&mut self, cx: &mut Context<'_, Self>) {
        let dir = self
            .current_session
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(sessions_dir);
        let Some(dir) = dir else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        if let Err(error) = open_directory(&dir) {
            self.show_error(format!("Cannot open `{}`: {error}", dir.display()), cx);
        }
    }

    pub(super) fn delete_sessions(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let Some(root) = sessions_dir() else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        let current = self.current_session.clone();
        let deleting_current = current
            .as_ref()
            .is_some_and(|current| paths.iter().any(|path| path == current));
        if deleting_current {
            self.commit_edit(cx);
            if self.live.is_some() {
                self.stop_stream(cx);
            }
            self.cancel_title_stream();
            self.cancel_compact_stream();
        } else if self
            .title_stream
            .as_ref()
            .is_some_and(|title| paths.iter().any(|path| path == &title.session))
        {
            self.cancel_title_stream();
        }
        for path in paths {
            if current.as_deref() == Some(path.as_path()) {
                self.tasks.remove(path);
            } else {
                self.stop_background_task(path);
            }
        }
        let mut error_message = None;
        let mut removed_current = false;
        for path in paths {
            match delete_session(&root, path) {
                Ok(()) => {
                    if current.as_deref() == Some(path.as_path()) {
                        removed_current = true;
                    }
                    self.checked_sessions.remove(path);
                }
                Err(message) => {
                    error_message.get_or_insert(message);
                }
            }
        }
        if let Some(message) = error_message {
            self.show_error(message, cx);
        }
        if removed_current {
            self.current_session = None;
            self.set_session(Session::default());
            self.editing = None;
            self.folds.clear();
            self.selected_options.clear();
            self.pending_question = None;
            self.pending_confirm = None;
            self.resume = false;
            self.live = None;
            self.error = None;
            self.retry = None;
            self.refresh_sessions(cx);
            if let Some(next) = first_session_path(&self.session_tree) {
                self.open_session(next, window, cx);
            } else {
                self.create_named_session("", window, cx);
            }
            return;
        }
        self.refresh_sessions(cx);
        cx.notify();
    }

    pub(super) fn on_toggle_multi_select(&mut self, cx: &mut Context<'_, Self>) {
        self.multi_select = !self.multi_select;
        if self.multi_select {
            self.sheet_form = None;
        } else {
            self.checked_sessions.clear();
        }
        cx.notify();
    }

    pub(super) fn on_toggle_checked(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if !self.checked_sessions.remove(&path) {
            self.checked_sessions.insert(path);
        }
        cx.notify();
    }

    pub(super) fn on_select_all_sessions(&mut self, cx: &mut Context<'_, Self>) {
        self.checked_sessions = collect_session_paths(&self.session_tree)
            .into_iter()
            .collect();
        cx.notify();
    }

    pub(super) fn on_deselect_all_sessions(&mut self, cx: &mut Context<'_, Self>) {
        self.checked_sessions.clear();
        cx.notify();
    }

    pub(super) fn set_form_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(form) = self.sheet_form.as_mut() {
            form.error = Some(message);
        }
        cx.notify();
    }

    pub(super) fn render_sessions_sheet(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let directory_form = self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == SheetFormKind::NewDirectory);
        let session_form = self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == SheetFormKind::NewSession);
        let mut body = div().flex().flex_col().child(self.section_head(
            s,
            SheetSection {
                icon: icons::star(),
                name: "Pinned directories",
                hint: Some("Drag a row into the context to associate it as a project"),
                new_tip: "New directory",
                kind: SheetFormKind::NewDirectory,
                multi: false,
            },
            cx,
        ));
        if directory_form {
            body = body.child(self.render_sheet_form(s, cx));
        }
        body = body
            .child(self.render_pinned_dirs(s, cx))
            .child(self.section_head(
                s,
                SheetSection {
                    icon: icons::hard_drives(),
                    name: "MCP servers",
                    hint: Some("Drag a row into the context to add its MCP usage"),
                    new_tip: "New MCP server",
                    kind: SheetFormKind::NewMcp,
                    multi: false,
                },
                cx,
            ));
        if self.mcp_form.is_some() {
            body = body.child(self.render_mcp_form(s, cx));
        }
        body = body
            .child(self.render_mcp_servers(s, cx))
            .child(self.section_head(
                s,
                SheetSection {
                    icon: icons::chat_dots(),
                    name: "Sessions",
                    hint: None,
                    new_tip: "New session",
                    kind: SheetFormKind::NewSession,
                    multi: true,
                },
                cx,
            ));
        if session_form {
            body = body.child(self.render_sheet_form(s, cx));
        }
        let body = body
            .child(self.render_session_tree(s, cx))
            .into_any_element();
        let footer = Some(self.render_sessions_footer(s, cx));
        Self::sheet_frame(
            s,
            s.px(248.),
            icons::tree_structure(),
            "Sessions",
            body,
            footer,
            cx,
        )
    }

    pub(super) fn section_head(
        &self,
        s: Scale,
        section: SheetSection,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active = match section.kind {
            SheetFormKind::NewMcp => self.mcp_form.is_some(),
            kind => self
                .sheet_form
                .as_ref()
                .is_some_and(|form| form.kind == kind),
        };
        let kind = section.kind;
        let new_button = with_tooltip(
            div()
                .id(SharedString::from(format!("sec-new-{}", section.name)))
                .size(s.px(20.))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .rounded(s.px(4.))
                .cursor_pointer()
                .when(active, |button| button.bg(rgb(theme::bg_hover())))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                    this.on_toggle_sheet_form(kind, window, cx);
                }))
                .child(
                    icons::plus()
                        .size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.55)),
                ),
            section.new_tip,
        );
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .pt(s.px(4.))
            .pb(s.px(3.))
            .pl(s.px(8.))
            .pr(s.px(6.))
            .text_color(rgb(theme::fg_dim()))
            .child(
                section
                    .icon
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.55)),
            )
            .child(div().flex_1().text_size(s.px(10.5)).child(section.name));
        if let Some(hint) = section.hint {
            row = row.child(with_tooltip(
                div()
                    .id(SharedString::from(format!("sec-hint-{}", section.name)))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(
                        icons::info()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.5)),
                    ),
                hint,
            ));
        }
        if section.multi {
            let color: Hsla = if self.multi_select {
                rgb(theme::accent()).into()
            } else {
                tone(theme::fg(), 0.55)
            };
            let toggle = with_tooltip(
                Self::small_icon_button(s, "sessions-multi", icons::list_checks(), color)
                    .when(self.multi_select, |button| {
                        button.bg(rgb(theme::bg_hover()))
                    }),
                "Select multiple sessions",
            )
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.on_toggle_multi_select(cx);
            }));
            row = row.child(toggle);
        }
        row.child(new_button).into_any_element()
    }

    pub(super) fn render_sheet_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.sheet_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let field = Textarea::new(&form.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(mono)
            .text_size(s.px(11.))
            .line_height(s.px(20.))
            .text_color(rgb(theme::fg_strong()));
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "sheet-form-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Create",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.submit_sheet_form(window, cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "sheet-form-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.sheet_form = None;
            cx.notify();
        }));
        let browse = with_tooltip(
            Self::small_icon_button(
                s,
                "sheet-form-browse",
                icons::folder_open(),
                tone(theme::fg(), 0.6),
            ),
            "Choose folder",
        )
        .on_click(cx.listener(|_this, _event: &ClickEvent, window, cx| {
            Self::browse_directory(window, cx);
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .mx(s.px(4.))
            .mb(s.px(4.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(field)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .when(form.kind == SheetFormKind::NewDirectory, |row| {
                        row.child(browse)
                    })
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn render_mcp_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.mcp_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let labeled = |label: &'static str, input: &Entity<TextareaState>| {
            div()
                .flex()
                .flex_col()
                .gap(s.px(1.))
                .child(
                    div()
                        .text_size(s.px(9.5))
                        .text_color(tone(theme::fg(), 0.5))
                        .child(label),
                )
                .child(
                    Textarea::new(input)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .font_family(mono.clone())
                        .text_size(s.px(11.))
                        .line_height(s.px(18.))
                        .text_color(rgb(theme::fg_strong())),
                )
        };
        let save_tip = if form.editing.is_some() {
            "Save"
        } else {
            "Create"
        };
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "mcp-form-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            save_tip,
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.submit_mcp_form(cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "mcp-form-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.mcp_form = None;
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .mx(s.px(4.))
            .mb(s.px(4.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(labeled("Name", &form.name))
            .child(labeled("Address", &form.url))
            .child(labeled("Start command", &form.start))
            .child(labeled("Stop command", &form.stop))
            .child(labeled("Process name", &form.process))
            .child(labeled("Working directory", &form.cwd))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn render_mcp_servers(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = internal_mcps()
            .iter()
            .enumerate()
            .map(|(index, server)| Self::render_internal_mcp_row(s, index, server, cx))
            .collect();
        rows.extend(self.mcp_configs.iter().enumerate().map(|(index, config)| {
            let status = self
                .mcp_status
                .get(&config.name)
                .copied()
                .unwrap_or(McpStatus::Starting);
            Self::render_mcp_config_row(s, index, config, status, cx)
        }));
        div().flex().flex_col().children(rows).into_any_element()
    }

    pub(super) fn render_internal_mcp_row(
        s: Scale,
        index: usize,
        server: &rin_core::InternalMcp,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let group = SharedString::from(format!("mcp-internal-{index}"));
        let row = div()
            .id(view_id("mcp-internal", index, 0))
            .group(group)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .py(s.px(4.))
            .h(s.px(30.))
            .rounded(s.px(4.))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .child(
                icons::dots_six_vertical()
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.35)),
            )
            .child(mcp_status_icon(
                s,
                icons::hard_drives(),
                McpStatus::Connected,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(server.name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(s.px(3.))
                            .py(px(0.))
                            .rounded(s.px(2.))
                            .border_1()
                            .border_color(tone(theme::fg(), 0.16))
                            .font_family(mono)
                            .text_size(s.px(7.))
                            .line_height(s.px(9.))
                            .text_color(tone(theme::fg(), 0.5))
                            .child("INTERNAL"),
                    ),
            );
        let name = server.name.to_string();
        let row = row.on_drag(McpDrag { name }, |drag, _offset, _window, cx| {
            let name = drag.name.clone();
            cx.new(move |_| McpDragPreview { name })
        });
        with_tooltip(
            row,
            "Built-in MCP server, connected. Drag into the context to add its MCP usage",
        )
        .into_any_element()
    }

    pub(super) fn render_mcp_config_row(
        s: Scale,
        index: usize,
        config: &McpConfig,
        status: McpStatus,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let group = SharedString::from(format!("mcp-server-{index}"));
        let edit_name = config.name.clone();
        let delete_name = config.name.clone();
        let edit = Self::small_icon_button(
            s,
            view_id("mcp-edit", index, 0),
            icons::pencil_simple(),
            tone(theme::fg(), 0.55),
        )
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            this.on_edit_mcp(&edit_name, window, cx);
        }));
        let remove = Self::small_icon_button(
            s,
            view_id("mcp-remove", index, 0),
            icons::x(),
            tone(theme::fg(), 0.4),
        )
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
        .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
            this.on_delete_mcp(&delete_name, cx);
        }));
        let stop = config
            .process
            .as_deref()
            .is_some_and(|process| !process.trim().is_empty())
            .then(|| {
                let stop_name = config.name.clone();
                let button = Self::small_icon_button(
                    s,
                    view_id("mcp-stop", index, 0),
                    icons::power(),
                    tone(theme::red(), 0.8),
                )
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .on_click(cx.listener(
                    move |_this, _event: &ClickEvent, _window, cx| {
                        Self::on_stop_mcp(&stop_name, cx);
                    },
                ));
                with_tooltip(button, "Stop process")
            });
        let row = div()
            .id(view_id("mcp-server", index, 0))
            .group(group)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .py(s.px(4.))
            .h(s.px(30.))
            .rounded(s.px(4.))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(
                        icons::dots_six_vertical()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.35)),
                    )
                    .child(mcp_status_icon(s, icons::hard_drives(), status))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono)
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(config.name.clone()),
                    ),
            )
            .child(edit)
            .child(remove)
            .when_some(stop, gpui::ParentElement::child);
        let drag_name = config.name.clone();
        let row = row.on_drag(McpDrag { name: drag_name }, |drag, _offset, _window, cx| {
            let name = drag.name.clone();
            cx.new(move |_| McpDragPreview { name })
        });
        with_tooltip(row, mcp_status_tip(status)).into_any_element()
    }

    pub(super) fn render_pinned_dirs(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        if self.pinned_dirs.is_empty() {
            return div()
                .px(s.px(14.))
                .py(s.px(6.))
                .text_size(s.px(10.5))
                .text_color(rgb(theme::fg_faint()))
                .child("No pinned directories")
                .into_any_element();
        }
        let mono = theme::mono(cx);
        let rows = self.pinned_dirs.iter().enumerate().map(|(index, path)| {
            let icon = if is_ssh_directory(path) {
                icons::globe()
            } else {
                icons::desktop()
            };
            let row_group = SharedString::from(format!("pinned-dir-{index}"));
            let click_area = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(6.))
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .child(
                    icons::dots_six_vertical()
                        .size(s.px(10.))
                        .text_color(tone(theme::fg(), 0.35)),
                )
                .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono.clone())
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::fg_dim()))
                        .child(path.clone()),
                );
            let remove = Self::small_icon_button(
                s,
                view_id("pinned-remove", index, 0),
                icons::x(),
                tone(theme::fg(), 0.4),
            )
            .opacity(0.)
            .group_hover(row_group.clone(), |style| style.opacity(1.))
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.on_remove_pinned(index, cx);
            }));
            let row = div()
                .id(("pinned-dir", index))
                .group(row_group)
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(2.))
                .pl(s.px(4.))
                .pr(s.px(2.))
                .py(s.px(4.))
                .rounded(s.px(4.))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .child(click_area)
                .child(remove);
            let row = row.on_drag(
                DirectoryDrag { path: path.clone() },
                |drag, _offset, _window, cx| {
                    let path = drag.path.clone();
                    cx.new(move |_| DirectoryDragPreview { path })
                },
            );
            with_tooltip(row, "Drag into the context to associate as a project").into_any_element()
        });
        div().flex().flex_col().children(rows).into_any_element()
    }

    pub(super) fn render_session_tree(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        if self.session_tree.is_empty() {
            return div()
                .px(s.px(14.))
                .py(s.px(6.))
                .text_size(s.px(10.5))
                .text_color(rgb(theme::fg_faint()))
                .child("No sessions")
                .into_any_element();
        }
        let Some(root) = sessions_dir() else {
            return self.render_session_nodes(s, &self.session_tree, cx);
        };
        div()
            .id("session-tree-drop")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                this.on_move_session(&drag.path, &root, cx);
            }))
            .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                style.bg(tone(theme::accent(), 0.04))
            })
            .child(self.render_session_nodes(s, &self.session_tree, cx))
            .into_any_element()
    }

    pub(super) fn render_session_nodes(
        &self,
        s: Scale,
        nodes: &[SessionNode],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let items = nodes.iter().map(|node| match node {
            SessionNode::Session(file) => self.session_row(s, file, cx),
            SessionNode::Folder(folder) => {
                let collapsed = self.collapsed_folders.contains(&folder.path);
                let caret = if collapsed {
                    icons::caret_right()
                } else {
                    icons::caret_down()
                };
                let path = folder.path.clone();
                let folder_row = div()
                    .id(SharedString::from(format!(
                        "tree-folder-{}",
                        folder.path.display()
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .h(s.px(30.))
                    .pl(s.px(4.))
                    .pr(s.px(4.))
                    .rounded(s.px(4.))
                    .cursor_pointer()
                    .font_family(theme::mono(cx))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.on_toggle_folder(path.clone(), cx);
                    }))
                    .child(caret.size(s.px(10.)).text_color(tone(theme::fg(), 0.55)))
                    .child(
                        icons::folder_simple()
                            .size(s.px(12.))
                            .text_color(tone(theme::fg(), 0.55)),
                    )
                    .child(div().min_w_0().truncate().child(folder.name.clone()));
                let drop_dir = folder.path.clone();
                let folder_row = folder_row
                    .on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                        this.on_move_session(&drag.path, &drop_dir, cx);
                    }))
                    .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                        style.bg(tone(theme::accent(), 0.16))
                    });
                let mut branch = div().flex().flex_col().child(folder_row);
                if !collapsed {
                    branch = branch.child(div().pl(s.px(14.)).child(self.render_session_nodes(
                        s,
                        &folder.children,
                        cx,
                    )));
                }
                branch.into_any_element()
            }
        });
        div().flex().flex_col().children(items).into_any_element()
    }

    pub(super) fn render_sessions_footer(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let has_checked = !self.checked_sessions.is_empty();
        let delete = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-delete",
                icons::trash(),
                if has_checked {
                    tone(theme::red(), 0.9)
                } else {
                    tone(theme::fg(), 0.3)
                },
            ),
            "Delete selected",
        );
        let delete = if has_checked {
            delete.on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                let paths: Vec<PathBuf> = this.checked_sessions.iter().cloned().collect();
                this.delete_sessions(&paths, window, cx);
            }))
        } else {
            delete
        };
        let select_all = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-select-all",
                icons::checks(),
                tone(theme::fg(), 0.6),
            ),
            "Select all",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.on_select_all_sessions(cx);
        }));
        let select_none = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-select-none",
                icons::square(),
                tone(theme::fg(), 0.6),
            ),
            "Deselect all",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.on_deselect_all_sessions(cx);
        }));
        let open_folder = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-open-folder",
                icons::folder_open(),
                tone(theme::fg(), 0.6),
            ),
            "Open session folder",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.open_session_folder(cx);
        }));
        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .child(open_folder)
            .when(self.multi_select, |row| row.child(delete));
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .when(self.multi_select, |row| {
                row.child(select_all).child(select_none)
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .flex_none()
            .h(s.px(32.))
            .px(s.px(8.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(left)
            .child(right)
            .into_any_element()
    }

    pub(super) fn session_row(
        &self,
        s: Scale,
        file: &SessionFile,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let renaming = self.sheet_form.as_ref().is_some_and(|form| {
            form.kind == SheetFormKind::RenameSession
                && form.target.as_deref() == Some(file.path.as_path())
        });
        if renaming {
            return self.render_rename_row(s, cx);
        }
        let active = self.current_session.as_deref() == Some(file.path.as_path());
        let checked = self.checked_sessions.contains(&file.path);
        let path = file.path.clone();
        let open_path = file.path.clone();
        let group = SharedString::from(format!("session-row-{}", file.path.display()));
        let row = div()
            .id(SharedString::from(format!(
                "session-{}",
                file.path.display()
            )))
            .group(group.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(30.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .rounded(s.px(4.))
            .cursor_pointer()
            .font_family(theme::mono(cx))
            .text_size(s.px(10.5))
            .text_color(rgb(theme::fg_dim()))
            .when(self.multi_select && checked, |row| {
                row.bg(tone(theme::accent(), 0.16))
            })
            .when(!self.multi_select && active, |row| {
                row.bg(tone(theme::accent(), 0.13))
            })
            .when(!(active || (self.multi_select && checked)), |row| {
                row.hover(|style| style.bg(rgb(theme::bg_hover())))
            })
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                if this.multi_select {
                    this.on_toggle_checked(path.clone(), cx);
                } else {
                    this.open_session(open_path.clone(), window, cx);
                }
            }));
        if self.multi_select {
            let icon = if checked {
                icons::check_square_fill()
            } else {
                icons::square()
            };
            return row
                .child(icon.size(s.px(13.)).text_color(if checked {
                    rgb(theme::accent()).into()
                } else {
                    tone(theme::fg(), 0.55)
                }))
                .child(div().min_w_0().truncate().child(file.name.clone()))
                .into_any_element();
        }
        let actions = Self::session_row_actions(s, file, group, cx);
        let leading = self.session_row_leading(s, file, cx);
        let drop_dir = file.path.parent().map(Path::to_path_buf);
        let row = row
            .on_drag(
                SessionDrag {
                    path: file.path.clone(),
                },
                |drag, _offset, _window, cx| {
                    let name = drag
                        .path
                        .file_stem()
                        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
                    cx.new(move |_| SessionDragPreview { name })
                },
            )
            .when_some(drop_dir, |row, dir| {
                row.on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                    this.on_move_session(&drag.path, &dir, cx);
                }))
                .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                    style.bg(tone(theme::accent(), 0.12))
                })
            });
        row.child(leading)
            .child(div().flex_1().min_w_0().truncate().child(file.name.clone()))
            .child(actions)
            .into_any_element()
    }

    pub(super) fn session_row_leading(
        &self,
        s: Scale,
        file: &SessionFile,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        if self.session_is_running(&file.path) {
            let pause_path = file.path.clone();
            return with_tooltip(
                div()
                    .id(SharedString::from(format!(
                        "session-pause-{}",
                        file.path.display()
                    )))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        this.pause_session(&pause_path, cx);
                    }))
                    .child(
                        icons::pause_fill()
                            .size(s.px(12.))
                            .text_color(rgb(theme::red())),
                    ),
                "Pause session",
            )
            .into_any_element();
        }
        icons::chat_dots()
            .size(s.px(12.))
            .text_color(tone(theme::fg(), 0.55))
            .into_any_element()
    }

    pub(super) fn session_row_actions(
        s: Scale,
        file: &SessionFile,
        group: SharedString,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let rename_path = file.path.clone();
        let delete_path = file.path.clone();
        let rename = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("session-rename-{}", file.path.display())),
                icons::pencil_simple(),
                tone(theme::fg(), 0.5),
            )
            .size(s.px(18.))
            .opacity(0.)
            .group_hover(group.clone(), |style| style.opacity(1.)),
            "Rename (F2)",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.start_rename(rename_path.clone(), window, cx);
        }));
        let delete = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("session-delete-{}", file.path.display())),
                icons::trash(),
                tone(theme::fg(), 0.5),
            )
            .size(s.px(18.))
            .opacity(0.)
            .group_hover(group, |style| style.opacity(1.)),
            "Delete (Del)",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.delete_sessions(std::slice::from_ref(&delete_path), window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(1.))
            .child(rename)
            .child(delete)
            .into_any_element()
    }

    pub(super) fn render_rename_row(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.sheet_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let field = Textarea::new(&form.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(mono)
            .text_size(s.px(11.))
            .line_height(s.px(20.))
            .text_color(rgb(theme::fg_strong()));
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "rename-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Rename",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.submit_sheet_form(window, cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "rename-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.sheet_form = None;
            this.focus.focus(window, cx);
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .mx(s.px(4.))
            .my(s.px(1.))
            .p(s.px(4.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(div().flex_1().min_w_0().child(field))
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn sheet_frame(
        s: Scale,
        width: Pixels,
        icon: Svg,
        title: &'static str,
        body: AnyElement,
        footer: Option<AnyElement>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let close = with_tooltip(
            Self::small_icon_button(s, "sheet-left-close", icons::x(), tone(theme::fg(), 0.6)),
            "Close",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.close_overlay(window, cx);
        }));
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(36.))
            .flex_none()
            .pl(s.px(10.))
            .pr(s.px(6.))
            .border_b_1()
            .border_color(rgb(theme::line()))
            .child(icon.size(s.px(15.)).text_color(tone(theme::fg(), 0.6)))
            .child(
                div()
                    .flex_1()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(title),
            )
            .child(close);
        let frame = div()
            .id("sheet-left")
            .occlude()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(width)
            .max_w(relative(0.74))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_chrome()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_2xl();
        let frame = frame.child(head).child(
            div()
                .id("sheet-body")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pt(s.px(6.))
                .pb(s.px(10.))
                .px(s.px(4.))
                .child(body),
        );
        let frame = match footer {
            Some(footer) => frame.child(footer),
            None => frame,
        };
        // The sheet fades in while sliding out of the left edge, so opening reads as a
        // surface arriving instead of the layout snapping.
        frame
            .with_animation(
                "sheet-left-enter",
                Animation::new(SURFACE_FADE).with_easing(ease_out_quint()),
                move |this, delta| this.opacity(delta).left(s.px(SURFACE_RISE) * (delta - 1.)),
            )
            .into_any_element()
    }
}
