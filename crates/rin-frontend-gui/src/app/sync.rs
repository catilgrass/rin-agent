//! Applying backend events and snapshots to the local view model.

use super::*;

/// Maps wire skill summaries into the slash-completion view model.
pub(super) fn skills_from_summaries(skills: impl IntoIterator<Item = SkillSummary>) -> Vec<Skill> {
    skills
        .into_iter()
        .map(|skill| Skill {
            name: skill.name,
            description: skill.description,
            path: skill.path,
        })
        .collect()
}

impl RinView {
    pub(super) fn send_command(&mut self, body: CommandBody, cx: &mut Context<'_, Self>) {
        if !matches!(body, CommandBody::SelectSession { .. })
            && let Some(path) = self.current_session.clone()
            && self.shared.backend_session().as_deref() != Some(path.as_path())
        {
            self.shared.set_backend_session(Some(path.clone()));
            if let Err(error) = self
                .backend
                .send(CommandBody::SelectSession { path })
            {
                self.show_error(error, cx);
                return;
            }
        }
        if let Err(error) = self.backend.send(body) {
            self.show_error(error, cx);
        }
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn on_connection_event(
        &mut self,
        event: client::ConnectionEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            client::ConnectionEvent::Event(EventBody::Snapshot(snapshot)) => {
                self.shared
                    .set_backend_session(snapshot.session_path.clone());
                if snapshot.session_path != self.current_session {
                    if let Some(path) = self.current_session.clone() {
                        self.shared.set_backend_session(Some(path.clone()));
                        self.send_command(CommandBody::SelectSession { path }, cx);
                    }
                    return;
                }
                let changed = self.backend_snapshot.as_ref() != Some(snapshot.as_ref());
                self.backend_snapshot = Some((*snapshot).clone());
                if changed {
                    self.apply_snapshot(*snapshot, window, cx);
                }
            }
            client::ConnectionEvent::Event(EventBody::Ack { .. }) => {}
            client::ConnectionEvent::Event(EventBody::Error { id, message }) => {
                self.accept_new_session = false;
                eprintln!("rin: backend event error ({id:?}): {message}");
                self.apply_command_error(&message, cx);
            }
            client::ConnectionEvent::Event(EventBody::Session { path, change }) => {
                let is_current = path.as_deref() == self.current_session.as_deref();
                if is_current {
                    if let SessionChange::Replace(ref session) = change
                        && *session == self.session
                    {
                        return;
                    }
                    self.apply_session_change(change, window, cx);
                } else if self.accept_new_session
                    && matches!(change, SessionChange::Replace(_))
                {
                    self.accept_new_session = false;
                    self.current_session.clone_from(&path);
                    self.shared
                        .set_session(self.window_id, path.clone(), true);
                    self.shared.notify_except(self.window_id, cx);
                    self.apply_session_change(change, window, cx);
                }
            }
            client::ConnectionEvent::Event(EventBody::Tree { nodes }) => {
                self.session_tree = nodes;
                cx.notify();
            }
            client::ConnectionEvent::Event(EventBody::Models(view)) => {
                self.apply_models_view(view, cx);
            }
            client::ConnectionEvent::Event(EventBody::Mcp(view)) => {
                self.mcp_configs = view.configs;
                self.mcp_internal = view.internal;
                self.mcp_status = view.status.into_iter().collect();
                cx.notify();
            }
            client::ConnectionEvent::Event(EventBody::PinnedDirs(dirs)) => {
                self.pinned_dirs = dirs;
                cx.notify();
            }
            client::ConnectionEvent::Event(EventBody::Skills(skills)) => {
                if self.shared.backend_session() == self.current_session {
                    self.apply_skills(skills);
                    cx.notify();
                }
            }
            client::ConnectionEvent::Event(EventBody::Directory { request, result }) => {
                if let Some(picker) = self.picker.as_ref().and_then(gpui::WeakEntity::upgrade) {
                    picker.update(cx, |picker, cx| picker.on_directory(request, result, cx));
                }
            }
            client::ConnectionEvent::Event(EventBody::Index(report)) => {
                self.index_error = None;
                self.index_report = Some(report);
                cx.notify();
            }
            client::ConnectionEvent::Event(EventBody::Attachments(items)) => {
                if self.shared.backend_session() != self.current_session {
                    return;
                }
                let referenced = rin_core::referenced_attachment_ids(&self.session.input);
                let added: Vec<String> = items
                    .iter()
                    .filter(|item| {
                        !self.pending_attachments.iter().any(|old| old.id == item.id)
                            && !referenced.contains(&item.id)
                    })
                    .map(|item| item.id.clone())
                    .collect();
                self.pending_attachments = items;
                self.insert_attachment_refs(&added, window, cx);
                self.request_missing_previews(cx);
                self.refresh_tail_item(CONTEXT_INPUT_ITEM);
                self.follow_tail();
                cx.notify();
            }
            client::ConnectionEvent::Event(EventBody::AttachmentPreview {
                path, result, ..
            }) => {
                self.apply_attachment_preview(path, result, cx);
            }
            client::ConnectionEvent::Event(EventBody::Runtime { path, view }) => {
                if path.as_deref() == self.current_session.as_deref() || path.is_none() {
                    self.apply_runtime_view(*view, window, cx);
                }
            }
            client::ConnectionEvent::Event(EventBody::Terminal { path, index, view }) => {
                if path.as_deref() == self.current_session.as_deref() || path.is_none() {
                    self.apply_terminal_view(index, view, cx);
                }
            }
            client::ConnectionEvent::Event(EventBody::Usage(usage)) => {
                if self.shared.backend_session() == self.current_session {
                    self.usage_view = usage;
                    cx.notify();
                }
            }
            client::ConnectionEvent::Event(EventBody::Quit) => {
                window.remove_window();
            }
            client::ConnectionEvent::Event(EventBody::InstallResult { result }) => {
                self.on_install_result(result, cx);
            }
            client::ConnectionEvent::Closed(message) => {
                eprintln!("rin: backend event connection: {message}");
            }
        }
    }

    fn apply_snapshot(
        &mut self,
        snapshot: Snapshot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.current_session = snapshot.session_path;
        self.sessions_root = snapshot.sessions_root;
        self.session_tree = snapshot.tree;
        self.pinned_dirs = snapshot.pinned_dirs;
        self.models = snapshot.models.config;
        self.selection = snapshot.models.selection;
        if let Some(error) = snapshot.models.error {
            self.error = Some(error);
        }
        self.mcp_configs = snapshot.mcp.configs;
        self.mcp_internal = snapshot.mcp.internal;
        self.mcp_status = snapshot.mcp.status.into_iter().collect();
        self.apply_skills(snapshot.skills);
        self.pending_attachments = snapshot.pending_attachments;
        self.usage_view = snapshot.usage;
        self.apply_session_document(snapshot.session, window, cx);
        self.apply_runtime_view(snapshot.runtime, window, cx);
        self.request_missing_previews(cx);
    }

    fn apply_attachment_preview(
        &mut self,
        path: String,
        result: Result<AttachmentPreview, String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.preview.pending.remove(&path);
        match result {
            Ok(preview) => match crate::state::save_preview(&path, &preview.bytes) {
                Ok(local) => {
                    self.preview.paths.insert(path, local);
                    cx.notify();
                }
                Err(error) => {
                    eprintln!("rin: cannot cache attachment preview: {error}");
                    self.preview.failed.insert(path);
                }
            },
            Err(error) => {
                eprintln!("rin: cannot preview attachment: {error}");
                self.preview.failed.insert(path);
            }
        }
    }

    fn apply_skills(&mut self, skills: Vec<SkillSummary>) {
        self.slash.skills = skills_from_summaries(skills);
        self.slash.selected = 0;
    }

    fn apply_models_view(&mut self, view: ModelsView, cx: &mut Context<'_, Self>) {
        self.models = view.config;
        self.selection = view.selection;
        if let Some(error) = view.error {
            self.error = Some(error);
        }
        if self
            .provider_form
            .as_ref()
            .is_some_and(|form| form.fetching)
        {
            self.provider_form = None;
        }
        if self
            .provider_editor
            .as_ref()
            .is_some_and(|editor| editor.fetching)
        {
            self.provider_editor = None;
        }
        if self
            .provider_refresh
            .as_ref()
            .is_some_and(|refresh| refresh.fetching)
        {
            self.provider_refresh = None;
        }
        self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
        cx.notify();
    }

    fn apply_command_error(&mut self, message: &str, cx: &mut Context<'_, Self>) {
        if let Some(form) = self.provider_form.as_mut()
            && form.fetching
        {
            form.fetching = false;
            form.error = Some(message.to_string());
        }
        if let Some(editor) = self.provider_editor.as_mut()
            && editor.fetching
        {
            editor.fetching = false;
            editor.error = Some(message.to_string());
        }
        if let Some(refresh) = self.provider_refresh.as_mut()
            && refresh.fetching
        {
            refresh.fetching = false;
            refresh.error = Some(message.to_string());
        }
        self.show_error(message.to_string(), cx);
    }

    fn apply_session_document(
        &mut self,
        session: Session,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let queue = session.input.clone();
        self.input.update(cx, |state, cx| {
            update_input_text(state, &queue, window, cx);
        });
        self.editing = None;
        self.folds.clear();
        self.selected_options.clear();
        self.delete_confirm = None;
        self.follow_share = Some(1.0);
        self.terminal = None;
        self.set_session(session);
        cx.notify();
    }

    fn apply_terminal_view(
        &mut self,
        index: usize,
        view: TerminalView,
        cx: &mut Context<'_, Self>,
    ) {
        let requested = self
            .terminal
            .as_ref()
            .filter(|screen| screen.index == index)
            .and_then(|screen| screen.requested);
        self.terminal = Some(TerminalScreen {
            index,
            view,
            requested,
        });
        self.refresh_context_item(index);
        cx.notify();
    }

    /// Sends the rendered terminal grid size to the backend when it changes.
    pub(super) fn report_terminal_size(
        &mut self,
        index: usize,
        columns: u16,
        rows: u16,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(screen) = self.terminal.as_mut() else {
            return;
        };
        if screen.index != index || screen.requested == Some((columns, rows)) {
            return;
        }
        screen.requested = Some((columns, rows));
        self.send_command(CommandBody::TerminalResize { columns, rows }, cx);
    }

    fn apply_session_change(
        &mut self,
        change: SessionChange,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match change {
            SessionChange::Replace(session) => {
                self.apply_session_document(session, window, cx);
            }
            SessionChange::InsertElement { index, element } => {
                self.insert_context_element(index, element);
                self.folds.clear();
                self.selected_options.clear();
                self.follow_tail();
                cx.notify();
            }
            SessionChange::UpdateElement { index, element } => {
                if let Some(slot) = self.session.elements.get_mut(index) {
                    *slot = element;
                    self.sync_context_rows();
                    self.refresh_context_item(index);
                    cx.notify();
                }
            }
            SessionChange::AppendText { index, text } => {
                if let Some(element) = self.session.elements.get_mut(index) {
                    element.body.push_str(&text);
                    self.sync_context_rows();
                    self.refresh_context_item(index);
                    cx.notify();
                }
            }
            SessionChange::RemoveElement { index } => {
                self.terminal = None;
                if self.remove_context_element(index).is_some() {
                    self.folds.clear();
                    cx.notify();
                }
            }
            SessionChange::SetInput { text } => {
                self.session.input.clone_from(&text);
                self.input.update(cx, |state, cx| {
                    update_input_text(state, &text, window, cx);
                });
                self.refresh_tail_item(CONTEXT_INPUT_ITEM);
                cx.notify();
            }
            SessionChange::SetFrontMatter { front } => {
                self.session.front = front;
                self.refresh_tail_item(CONTEXT_INPUT_ITEM);
                cx.notify();
            }
        }
        self.request_missing_previews(cx);
    }

    fn apply_runtime_view(
        &mut self,
        view: RuntimeView,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let was_compacting = self.compact_stream.is_some();
        self.backend_runtime = view.clone();
        if view.live {
            let live = self.live.get_or_insert(LiveStream {
                thinking_index: None,
                assistant_index: None,
                streamed_result: None,
                preparing: None,
            });
            live.preparing.clone_from(&view.preparing);
            live.thinking_index = view.thinking_index;
            live.assistant_index = view.assistant_index;
            if let Some(index) = view.terminal_index {
                if live
                    .streamed_result
                    .as_ref()
                    .is_none_or(|result| result.index != index)
                {
                    live.streamed_result = Some(StreamedResult {
                        index,
                        started: Instant::now(),
                    });
                }
            } else {
                live.streamed_result = None;
            }
        } else {
            self.live = None;
        }
        self.pending_confirm = view.pending_confirm.map(|confirm| PendingConfirm {
            id: confirm.id,
            title: confirm.title,
            detail: confirm.detail,
        });
        if let Some(index) = view.pending_question {
            let same = self
                .pending_question
                .as_ref()
                .is_some_and(|pending| pending.element == index);
            if !same {
                self.pending_question = self.create_pending_question(index, window, cx);
                self.selected_options.clear();
            }
        } else {
            self.pending_question = None;
        }
        if view.compacting && self.compact_stream.is_none() {
            self.compact_stream = Some(CompactStream);
        } else if !view.compacting {
            self.compact_stream = None;
        }
        self.error = view.error;
        self.retry = view.retry.map(|retry| RequestRetry {
            limit: retry.limit,
            tried: retry.tried,
            active: retry.active,
        });
        self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        self.refresh_tail_item(CONTEXT_CONFIRM_ITEM);
        if was_compacting != view.compacting || view.preparing.is_some() {
            self.follow_tail();
        }
        cx.notify();
    }

    fn create_pending_question(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<PendingQuestion> {
        let element = self.session.elements.get(index)?;
        let parsed = content::parse_questions(&element.body);
        let mut others = Vec::new();
        let mut subscriptions = Vec::new();
        for (question_index, question) in parsed.iter().enumerate() {
            if let Some(initial) = &question.other {
                let initial = initial.clone();
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 4)
                        .placeholder("Other")
                        .default_value(initial)
                });
                let subscription =
                    cx.subscribe(&input, move |this, _input, event: &InputEvent, cx| {
                        if matches!(
                            event,
                            InputEvent::Change | InputEvent::Focus | InputEvent::Blur
                        ) {
                            this.refresh_context_item(index);
                            cx.notify();
                        }
                    });
                others.push((question_index, input));
                subscriptions.push(subscription);
            }
        }
        Some(PendingQuestion {
            element: index,
            others,
            _subscriptions: subscriptions,
        })
    }
}
