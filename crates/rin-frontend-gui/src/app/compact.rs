//! Session titles, context compaction and session forks.

use super::*;

pub(super) fn compacted_session(
    session: &Session,
    summary: &str,
    name: String,
    parent: String,
    input: String,
) -> Session {
    let round = session
        .elements
        .iter()
        .filter_map(|element| element.round)
        .max()
        .unwrap_or(0);
    let opening: Vec<Element> = session
        .elements
        .iter()
        .take_while(|element| {
            matches!(
                element.kind,
                ElementKind::System | ElementKind::Skills | ElementKind::Mcp
            )
        })
        .cloned()
        .collect();
    let mut compacted = Session::new(session.front.clone());
    compacted.input = input;
    compacted.front.desc = Some(name);
    compacted.front.fork = Some(ForkInfo { parent, round });
    compacted.elements = opening;
    compacted.push(
        ElementKind::Hint,
        Some(1),
        hint_body(COMPACTED_CONTEXT_TITLE, summary),
    );
    compacted
}

pub(super) fn collect_session_paths(nodes: &[SessionNode]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for node in nodes {
        match node {
            SessionNode::Session(file) => paths.push(file.path.clone()),
            SessionNode::Folder(folder) => paths.extend(collect_session_paths(&folder.children)),
        }
    }
    paths
}

pub(super) fn conversation_excerpt(session: &Session) -> String {
    let mut excerpt = String::new();
    let mut length = 0_usize;
    for element in &session.elements {
        let label = match element.kind {
            ElementKind::User => "User",
            ElementKind::Assistant => "Assistant",
            _ => continue,
        };
        let body = strip_ansi(element.body.trim());
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        if !excerpt.is_empty() {
            excerpt.push_str("\n\n");
        }
        excerpt.push_str(label);
        excerpt.push_str(": ");
        excerpt.push_str(body);
        length += label.len() + 2 + body.chars().count();
        if length >= TITLE_EXCERPT_CHARS {
            break;
        }
    }
    excerpt.chars().take(TITLE_EXCERPT_CHARS).collect()
}

pub(super) fn clean_title(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut text = line.trim_matches(|c: char| matches!(c, '#' | '*' | ' '));
    for prefix in ["Title:", "title:", "TITLE:"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim();
            break;
        }
    }
    let text = text.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '`' | '“' | '”' | '‘' | '’' | '*' | '#' | ' '
        )
    });
    let mut cleaned = String::new();
    let mut last_space = false;
    for ch in text.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            ' '
        } else {
            ch
        };
        if ch.is_whitespace() {
            if !last_space && !cleaned.is_empty() {
                cleaned.push(' ');
                last_space = true;
            }
        } else {
            cleaned.push(ch);
            last_space = false;
        }
    }
    let cleaned: String = cleaned
        .trim_matches(|c: char| c == '.' || c == ' ')
        .chars()
        .take(TITLE_MAX_CHARS)
        .collect();
    let cleaned = cleaned
        .trim_matches(|c: char| c == '.' || c == ' ')
        .to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

impl RinView {
    pub(super) fn is_draft_session(&self) -> bool {
        let Some(root) = sessions_dir() else {
            return false;
        };
        let draft = new_session_draft_path(&root);
        self.current_session.as_deref() == Some(draft.as_path())
    }

    pub(super) fn reveal_draft_session(&mut self, cx: &mut Context<'_, Self>) {
        let Some(path) = self.current_session.clone() else {
            return;
        };
        let Some(root) = sessions_dir() else {
            return;
        };
        if path != new_session_draft_path(&root) {
            return;
        }
        let target = match new_session_path(&root, "untitled") {
            Ok(target) => target,
            Err(error) => {
                eprintln!("rin: cannot reveal the new session: {error}");
                return;
            }
        };
        if let Err(error) = fs::rename(&path, &target) {
            eprintln!(
                "rin: cannot reveal the new session `{}`: {error}",
                path.display()
            );
            return;
        }
        let stem = target.file_stem().map_or_else(
            || "untitled".to_string(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        self.rekey_title_stream(&path, &target);
        self.current_session = Some(target);
        self.persist_ui_state();
        self.session.front.desc = Some(stem);
        self.save_current_session(cx);
        self.refresh_sessions(cx);
        cx.notify();
    }

    pub(super) fn needs_ai_title(&self) -> bool {
        self.session_title() == "untitled"
    }

    pub(super) fn rekey_title_stream(&mut self, old: &Path, new: &Path) {
        if let Some(title) = self.title_stream.as_mut()
            && title.session.as_path() == old
        {
            title.session = new.to_path_buf();
        }
    }

    pub(super) fn reveal_draft_if_current(&mut self, path: &Path, cx: &mut Context<'_, Self>) {
        if self.current_session.as_deref() == Some(path) {
            self.reveal_draft_session(cx);
        }
    }

    pub(super) fn maybe_start_title_stream(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if !self.needs_ai_title() || self.title_stream.is_some() {
            return;
        }
        let Some(session_path) = self.current_session.clone() else {
            return;
        };
        let excerpt = conversation_excerpt(&self.session);
        if excerpt.is_empty() {
            self.reveal_draft_session(cx);
            return;
        }
        self.start_title_stream(&session_path, &excerpt, window, cx);
    }

    pub(super) fn start_title_stream(
        &mut self,
        session_path: &Path,
        excerpt: &str,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.title_stream.is_some() {
            return;
        }
        let mut stream = match client::connect(self.host, self.port) {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("rin: cannot start title stream: {error}");
                self.reveal_draft_if_current(session_path, cx);
                return;
            }
        };
        let stream_id = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.wrapping_add(1);
        let request = Message::Complete(CompleteRequest {
            stream_id,
            messages: vec![
                ChatMessage::system(TITLE_SYSTEM_PROMPT),
                ChatMessage::user(&format!("Name this conversation:\n\n{excerpt}"), &[]),
            ],
            model: self
                .models
                .selected
                .as_ref()
                .map(|_| self.selection.model.clone()),
            provider: self
                .models
                .selected
                .as_ref()
                .map(|_| self.selection.provider.clone()),
            reasoning_effort: self.models.selected.as_ref().map(|_| self.selection.effort),
        });
        if let Err(error) = write_message(&mut stream, &request) {
            eprintln!("rin: cannot send title request: {error}");
            self.reveal_draft_if_current(session_path, cx);
            return;
        }
        let read_stream = match stream.try_clone() {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("rin: cannot clone title stream: {error}");
                self.reveal_draft_if_current(session_path, cx);
                return;
            }
        };
        let (sender, receiver) = async_channel::unbounded();
        client::spawn_reader(read_stream, stream_id, sender);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                let terminal = event.is_terminal();
                if this
                    .update_in(cx, |view, window, cx| {
                        view.on_title_event(event, window, cx);
                    })
                    .is_err()
                {
                    break;
                }
                if terminal {
                    break;
                }
            }
        })
        .detach();
        self.title_stream = Some(TitleStream {
            id: stream_id,
            session: session_path.to_path_buf(),
            buffer: String::new(),
            stop_stream: stream,
        });
    }

    pub(super) fn on_title_event(
        &mut self,
        event: BackendEvent,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(active) = self.title_stream.as_ref().map(|title| title.id) else {
            return;
        };
        match event {
            BackendEvent::Delta {
                stream_id,
                kind: DeltaKind::Text,
                text,
            } if stream_id == active => {
                if let Some(title) = self.title_stream.as_mut() {
                    title.buffer.push_str(&text);
                }
            }
            BackendEvent::Done { stream_id, .. } if stream_id == active => {
                let Some(title) = self.title_stream.take() else {
                    return;
                };
                self.apply_ai_title(&title.session, &title.buffer, cx);
                self.start_next_title_stream(window, cx, &title.session);
            }
            BackendEvent::Error { stream_id, message }
                if stream_id == Some(active) || stream_id.is_none() =>
            {
                let failed = self.title_stream.take().map(|title| title.session);
                eprintln!("rin: title stream failed: {message}");
                if let Some(path) = failed {
                    self.reveal_draft_if_current(&path, cx);
                }
            }
            BackendEvent::Closed { stream_id, message } if stream_id == active => {
                let failed = self.title_stream.take().map(|title| title.session);
                eprintln!("rin: title stream closed: {message}");
                if let Some(path) = failed {
                    self.reveal_draft_if_current(&path, cx);
                }
            }
            BackendEvent::Delta { .. }
            | BackendEvent::Done { .. }
            | BackendEvent::Error { .. }
            | BackendEvent::Closed { .. }
            | BackendEvent::ToolCall { .. }
            | BackendEvent::ToolResult { .. }
            | BackendEvent::ToolOutput { .. }
            | BackendEvent::Question { .. }
            | BackendEvent::Round { .. }
            | BackendEvent::Preparing { .. }
            | BackendEvent::Queue { .. }
            | BackendEvent::Confirm { .. }
            | BackendEvent::Hint { .. }
            | BackendEvent::Compacted { .. } => {}
        }
    }

    pub(super) fn start_next_title_stream(
        &mut self,
        window: &Window,
        cx: &mut Context<'_, Self>,
        exclude: &Path,
    ) {
        if self.title_stream.is_some() {
            return;
        }
        if self.current_session.as_deref() != Some(exclude) {
            self.maybe_start_title_stream(window, cx);
            if self.title_stream.is_some() {
                return;
            }
        }
        let next = self.tasks.iter().find_map(|(path, task)| {
            if path.as_path() == exclude || task.session.front.desc.as_deref() != Some("untitled") {
                return None;
            }
            let excerpt = conversation_excerpt(&task.session);
            if excerpt.is_empty() {
                return None;
            }
            Some((path.clone(), excerpt))
        });
        if let Some((path, excerpt)) = next {
            self.start_title_stream(&path, &excerpt, window, cx);
        }
    }

    pub(super) fn conversation_len(&self) -> usize {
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

    pub(super) fn compact_now(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if self.live.is_some() || self.compact_stream.is_some() {
            return;
        }
        self.commit_edit(cx);
        if self.conversation_len() == 0 {
            return;
        }
        self.overlay = Overlay::None;
        self.persist_session(cx, true);
        self.start_compact(false, window, cx);
    }

    pub(super) fn start_compact(
        &mut self,
        continue_after: bool,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.compact_stream.is_some() {
            return;
        }
        let messages = build_chat_messages(&self.session);
        let mut stream = match client::connect(self.host, self.port) {
            Ok(stream) => stream,
            Err(error) => {
                self.show_error(error, cx);
                return;
            }
        };
        let stream_id = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.wrapping_add(1);
        let request = Message::Compact(CompactRequest {
            stream_id,
            messages,
            model: self
                .models
                .selected
                .as_ref()
                .map(|_| self.selection.model.clone()),
            provider: self
                .models
                .selected
                .as_ref()
                .map(|_| self.selection.provider.clone()),
            reasoning_effort: self.models.selected.as_ref().map(|_| self.selection.effort),
        });
        if let Err(error) = write_message(&mut stream, &request) {
            self.show_error(format!("Cannot send the compaction request: {error}"), cx);
            return;
        }
        let read_stream = match stream.try_clone() {
            Ok(stream) => stream,
            Err(error) => {
                self.show_error(format!("Cannot open the backend stream: {error}"), cx);
                return;
            }
        };
        let (sender, receiver) = async_channel::unbounded();
        client::spawn_reader(read_stream, stream_id, sender);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                let terminal = event.is_terminal();
                if this
                    .update_in(cx, |view, window, cx| {
                        view.on_compact_event(stream_id, event, window, cx);
                    })
                    .is_err()
                {
                    break;
                }
                if terminal {
                    break;
                }
            }
        })
        .detach();
        self.compact_stream = Some(CompactStream {
            id: stream_id,
            stop_stream: stream,
            buffer: String::new(),
            continue_after,
        });
        self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        cx.notify();
    }

    pub(super) fn on_compact_event(
        &mut self,
        stream_id: u32,
        event: BackendEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.compact_stream.as_ref().map(|stream| stream.id) != Some(stream_id) {
            return;
        }
        match event {
            BackendEvent::Delta {
                kind: DeltaKind::Text,
                text,
                ..
            } => {
                if let Some(stream) = self.compact_stream.as_mut() {
                    stream.buffer.push_str(&text);
                }
                cx.notify();
            }
            BackendEvent::Done { .. } => {
                let Some(stream) = self.compact_stream.take() else {
                    return;
                };
                self.refresh_tail_item(CONTEXT_TAIL_ITEM);
                self.apply_compaction(&stream, window, cx);
            }
            BackendEvent::Error { message, .. } | BackendEvent::Closed { message, .. } => {
                self.compact_stream = None;
                self.refresh_tail_item(CONTEXT_TAIL_ITEM);
                self.show_error(message, cx);
            }
            BackendEvent::Delta { .. }
            | BackendEvent::ToolCall { .. }
            | BackendEvent::ToolResult { .. }
            | BackendEvent::ToolOutput { .. }
            | BackendEvent::Question { .. }
            | BackendEvent::Round { .. }
            | BackendEvent::Preparing { .. }
            | BackendEvent::Queue { .. }
            | BackendEvent::Confirm { .. }
            | BackendEvent::Hint { .. }
            | BackendEvent::Compacted { .. } => {}
        }
    }

    pub(super) fn cancel_compact_stream(&mut self) {
        let Some(stream) = self.compact_stream.take() else {
            return;
        };
        self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        let stop = Message::Stop(Stop {
            stream_id: stream.id,
        });
        let mut writer = &stream.stop_stream;
        if let Err(error) = write_message(&mut writer, &stop) {
            eprintln!("rin: cannot stop compaction stream: {error}");
        }
    }

    pub(super) fn apply_compaction(
        &mut self,
        stream: &CompactStream,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_compaction_summary(&stream.buffer, stream.continue_after, window, cx);
    }

    pub(super) fn apply_compaction_summary(
        &mut self,
        raw_summary: &str,
        continue_after: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let cleaned = strip_dsml_markup(raw_summary.trim());
        let summary = cleaned.trim();
        if summary.is_empty() {
            self.show_error("Compaction returned an empty summary".to_string(), cx);
            return;
        }
        let Some(path) = self.current_session.clone() else {
            self.show_error("Cannot determine the current session".to_string(), cx);
            return;
        };
        let Some(name) = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
        else {
            self.show_error(
                format!("Session path `{}` has no file name", path.display()),
                cx,
            );
            return;
        };
        let parent = self.parent_session_name();
        let input = self.input.read(cx).value().to_string();
        let compacted = compacted_session(&self.session, summary, name, parent, input);
        let archived = match archive_session(&path) {
            Ok(archived) => archived,
            Err(message) => {
                self.show_error(message, cx);
                return;
            }
        };
        if let Err(error) = compacted.save(&path) {
            if let Err(restore) = fs::rename(&archived, &path) {
                eprintln!(
                    "rin: cannot restore session `{}`: {restore}",
                    path.display()
                );
            }
            self.show_error(
                format!("Cannot save session `{}`: {error}", path.display()),
                cx,
            );
            return;
        }
        self.refresh_sessions(cx);
        self.set_session(compacted);
        self.editing = None;
        self.folds.clear();
        self.selected_options.clear();
        self.pending_question = None;
        self.pending_confirm = None;
        self.pending_compaction = None;
        self.resume = false;
        self.sheet_form = None;
        self.delete_confirm = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        self.overlay = Overlay::None;
        self.follow_share = Some(1.0);
        self.input.update(cx, |state, cx| state.focus(window, cx));
        self.context_list.scroll_to_end();
        self.request_reindex();
        cx.notify();
        if continue_after {
            let queue = self.input.read(cx).value().to_string();
            if should_auto_send(&queue) {
                self.toggle_play(window, cx);
            }
        }
    }

    pub(super) fn fork_session(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.fork_session_at(None, window, cx);
    }

    pub(super) fn fork_session_at(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.is_some() || self.compact_stream.is_some() {
            return;
        }
        if let Some(index) = index
            && index >= self.session.elements.len()
        {
            return;
        }
        self.commit_edit(cx);
        self.persist_session(cx, true);
        let Some(current) = self.current_session.clone() else {
            self.show_error("Cannot determine the current session".to_string(), cx);
            return;
        };
        let parent = self.parent_session_name();
        let path = match fork_session_path(&current) {
            Ok(path) => path,
            Err(message) => {
                self.show_error(message, cx);
                return;
            }
        };
        let name = path.file_stem().map_or_else(
            || self.session_title(),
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
        fork.input = self.input.read(cx).value().to_string();
        fork.front.desc = Some(name);
        fork.front.fork = Some(ForkInfo { parent, round });
        if let Err(error) = fork.save(&path) {
            self.show_error(
                format!("Cannot save session `{}`: {error}", path.display()),
                cx,
            );
            return;
        }
        self.refresh_sessions(cx);
        self.overlay = Overlay::None;
        self.open_session(path, window, cx);
    }

    pub(super) fn apply_ai_title(&mut self, path: &Path, raw: &str, cx: &mut Context<'_, Self>) {
        let is_current = self.current_session.as_deref() == Some(path);
        let needs_title = if is_current {
            self.needs_ai_title()
        } else if let Some(task) = self.tasks.get(path) {
            task.session.front.desc.as_deref() == Some("untitled")
        } else {
            Session::load(path)
                .is_ok_and(|session| session.front.desc.as_deref() == Some("untitled"))
        };
        if !needs_title {
            return;
        }
        let Some(name) = clean_title(raw) else {
            self.reveal_draft_if_current(path, cx);
            return;
        };
        let Some(root) = sessions_dir() else {
            eprintln!("rin: cannot rename session: no sessions directory");
            self.reveal_draft_if_current(path, cx);
            return;
        };
        let target = session_relative_path(&root, path)
            .and_then(|relative| {
                relative
                    .rsplit_once('/')
                    .map(|(dir, _)| format!("{dir}/{name}"))
            })
            .unwrap_or_else(|| name.clone());
        match rename_session(&root, path, &target) {
            Ok(new_path) => {
                let stem = new_path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or(name);
                if is_current {
                    self.current_session = Some(new_path);
                    self.persist_ui_state();
                    self.session.front.desc = Some(stem);
                    self.save_current_session(cx);
                } else if let Some(mut task) = self.tasks.remove(path) {
                    task.session.front.desc = Some(stem);
                    if let Err(error) = task.session.save(&new_path) {
                        eprintln!(
                            "rin: cannot save titled background session `{}`: {error}",
                            new_path.display()
                        );
                    }
                    self.tasks.insert(new_path, task);
                } else {
                    match Session::load(&new_path) {
                        Ok(mut session) => {
                            session.front.desc = Some(stem);
                            if let Err(error) = session.save(&new_path) {
                                eprintln!(
                                    "rin: cannot save titled session `{}`: {error}",
                                    new_path.display()
                                );
                            }
                        }
                        Err(error) => eprintln!(
                            "rin: cannot reload titled session `{}`: {error}",
                            new_path.display()
                        ),
                    }
                }
                self.refresh_sessions(cx);
                cx.notify();
            }
            Err(error) => {
                eprintln!("rin: cannot rename session: {error}");
                self.reveal_draft_if_current(path, cx);
            }
        }
    }

    pub(super) fn cancel_title_stream(&mut self) {
        let Some(title) = self.title_stream.take() else {
            return;
        };
        let stop = Message::Stop(Stop {
            stream_id: title.id,
        });
        let mut stream = &title.stop_stream;
        if let Err(error) = write_message(&mut stream, &stop) {
            eprintln!("rin: cannot stop title stream: {error}");
        }
    }
}
