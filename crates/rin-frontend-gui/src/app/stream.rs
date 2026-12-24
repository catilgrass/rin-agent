//! Request streaming, backend and live events, background tasks and retries.

use super::compact::{compacted_session, conversation_excerpt};
use super::context::{
    last_terminal_command_ms, stamp_element_timing, task_time_hint, time_gap_hint,
};
use super::input::{queue_content, skill_context_body};
use super::*;

impl SessionTask {
    pub(super) const fn is_active(&self) -> bool {
        self.live.is_some()
            || self.pending_confirm.is_some()
            || self.pending_question.is_some()
            || self.resume
            || self.error.is_some()
            || self.retry.is_some()
    }

    pub(super) fn live_matches(&self, stream_id: u32) -> bool {
        self.live.as_ref().is_some_and(|live| live.id == stream_id)
    }

    pub(super) fn next_round(&mut self) -> Option<u32> {
        if self.live.as_ref()?.round_pending {
            let round = self.session.next_round();
            if let Some(live) = self.live.as_mut() {
                live.round = round;
                live.round_pending = false;
            }
        }
        self.live.as_ref().map(|live| live.round)
    }

    pub(super) fn ensure_live_element(&mut self, kind: DeltaKind) -> Option<usize> {
        let existing = {
            let live = self.live.as_ref()?;
            match kind {
                DeltaKind::Thinking => live.thinking_index,
                DeltaKind::Text => live.assistant_index,
            }
        };
        if let Some(index) = existing {
            return Some(index);
        }
        let round = self.next_round()?;
        let element_kind = match kind {
            DeltaKind::Thinking => ElementKind::Thinking,
            DeltaKind::Text => ElementKind::Assistant,
        };
        let index = self.append_element(element_kind, Some(round), String::new());
        if let Some(live) = self.live.as_mut() {
            match kind {
                DeltaKind::Thinking => live.thinking_index = Some(index),
                DeltaKind::Text => live.assistant_index = Some(index),
            }
        }
        Some(index)
    }

    pub(super) fn append_element(
        &mut self,
        kind: ElementKind,
        round: Option<u32>,
        body: impl Into<String>,
    ) -> usize {
        let index = self.session.elements.len();
        let mut element = Element::new(kind, round, body);
        stamp_element_timing(&self.session.elements, &mut element);
        self.session.elements.push(element);
        index
    }

    pub(super) fn replace_body(&mut self, index: usize, body: String) {
        if let Some(element) = self.session.elements.get_mut(index) {
            element.body = body;
        }
    }

    pub(super) fn append_text(&mut self, index: usize, text: &str) {
        if let Some(element) = self.session.elements.get_mut(index) {
            element.body.push_str(text);
        }
    }

    pub(super) fn on_delta(&mut self, stream_id: u32, kind: DeltaKind, text: &str) {
        if self.live_matches(stream_id)
            && !text.is_empty()
            && let Some(index) = self.ensure_live_element(kind)
        {
            self.append_text(index, text);
        }
    }

    pub(super) fn on_round(&mut self, stream_id: u32) {
        if !self.live_matches(stream_id) {
            return;
        }
        if let Some(live) = self.live.as_mut() {
            live.round_pending = true;
            live.thinking_index = None;
            live.assistant_index = None;
            live.streamed_result = None;
            live.preparing = None;
        }
    }

    pub(super) fn on_preparing(&mut self, stream_id: u32, tool: &str) {
        if !self.live_matches(stream_id) {
            return;
        }
        if let Some(live) = self.live.as_mut() {
            live.preparing = Some(tool.to_string());
        }
    }

    pub(super) fn on_tool_call(
        &mut self,
        stream_id: u32,
        name: &str,
        summary: &str,
        arguments: &str,
    ) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        let round = self.next_round();
        let summary = summary.trim();
        let head = if summary.is_empty() {
            name.to_string()
        } else {
            format!("{name} {summary}")
        };
        let body = if arguments.trim().is_empty() {
            head.clone()
        } else {
            format!("{head}\n{}", arguments.trim_end())
        };
        self.append_element(ElementKind::ToolCall, round, body);
        if let Some(live) = self.live.as_mut() {
            live.thinking_index = None;
            live.assistant_index = None;
            live.streamed_result = None;
            live.preparing = None;
        }
        if name == "terminal" {
            let running = format!("{head}, running");
            let result_index = self.append_element(ElementKind::ToolResult, round, running.clone());
            if let Some(live) = self.live.as_mut() {
                live.streamed_result = Some(StreamedResult {
                    index: result_index,
                    summary: running,
                    output: String::new(),
                    started: Instant::now(),
                });
            }
        }
        true
    }

    pub(super) fn on_tool_output(&mut self, stream_id: u32, text: &str) {
        if !self.live_matches(stream_id) || text.is_empty() {
            return;
        }
        let round = self.next_round();
        let existing = self
            .live
            .as_ref()
            .and_then(|live| live.streamed_result.as_ref().map(|result| result.index));
        let index = if let Some(index) = existing {
            index
        } else {
            let summary = self.session.elements.last().map_or_else(
                || "terminal, running".to_string(),
                |element| {
                    let head = element.body.lines().next().unwrap_or("terminal").trim();
                    format!("{head}, running")
                },
            );
            let index = self.append_element(ElementKind::ToolResult, round, summary.clone());
            if let Some(live) = self.live.as_mut() {
                live.streamed_result = Some(StreamedResult {
                    index,
                    summary,
                    output: String::new(),
                    started: Instant::now(),
                });
            }
            index
        };
        let body = {
            let Some(result) = self
                .live
                .as_mut()
                .and_then(|live| live.streamed_result.as_mut())
            else {
                return;
            };
            result.output.clear();
            result.output.push_str(text);
            tool_result_body(&result.summary, &result.output)
        };
        self.replace_body(index, body);
    }

    pub(super) fn on_tool_result(&mut self, stream_id: u32, result: &LiveToolResult<'_>) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        let file = result.file.cloned();
        let timing = result.timing;
        let read_hint = !result.ok && is_read_before_write_failure(result.name, result.output);
        let body = if read_hint {
            hint_body(READ_BEFORE_WRITE_HINT, &strip_ansi(result.output))
        } else {
            tool_result_body(result.summary, result.output)
        };
        if let Some(live) = self.live.as_mut() {
            live.preparing = None;
        }
        let streamed = self.live.as_mut().and_then(|live| {
            live.thinking_index = None;
            live.assistant_index = None;
            live.streamed_result.take()
        });
        if let Some(result) = streamed {
            self.replace_body(result.index, body);
            if let Some(stamp) = file
                && let Some(element) = self.session.elements.get_mut(result.index)
            {
                element.file = Some(stamp);
            }
            if let Some(timing) = timing
                && let Some(element) = self.session.elements.get_mut(result.index)
            {
                element.timing = Some(timing);
            }
        } else {
            let round = self.next_round();
            let kind = if read_hint {
                ElementKind::Hint
            } else {
                ElementKind::ToolResult
            };
            let mut element = Element::new(kind, round, body);
            if let Some(stamp) = file {
                element.file = Some(stamp);
            }
            if let Some(timing) = timing {
                element.timing = Some(timing);
            }
            stamp_element_timing(&self.session.elements, &mut element);
            self.session.elements.push(element);
        }
        true
    }

    pub(super) fn on_queue(&mut self, stream_id: u32, content: String) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        self.session.input = content;
        true
    }

    pub(super) fn on_hint(&mut self, stream_id: u32, body: &str) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        let mut element = Element::new(ElementKind::Hint, None, body);
        stamp_element_timing(&self.session.elements, &mut element);
        self.session.elements.push(element);
        true
    }

    pub(super) fn on_compacted(&mut self, stream_id: u32, summary: String) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        self.pending_compaction = Some(summary);
        true
    }

    pub(super) fn on_confirm(&mut self, stream_id: u32, id: u32, title: String, detail: String) {
        if !self.live_matches(stream_id) {
            return;
        }
        self.pending_confirm = Some(PendingConfirm {
            stream_id,
            id,
            title,
            detail,
        });
    }

    pub(super) fn on_done(&mut self, stream_id: u32) -> (bool, Option<String>) {
        if !self.live_matches(stream_id) {
            return (false, None);
        }
        let time_hint = self
            .live
            .as_ref()
            .and_then(|live| task_time_hint(live.started));
        self.live = None;
        if let Some(body) = time_hint {
            let mut element = Element::new(ElementKind::Hint, None, body);
            stamp_element_timing(&self.session.elements, &mut element);
            self.session.elements.push(element);
        }
        self.pending_confirm = None;
        self.resume = false;
        self.retry = None;
        let excerpt = if self.session.front.desc.as_deref() == Some("untitled") {
            let excerpt = conversation_excerpt(&self.session);
            (!excerpt.is_empty()).then_some(excerpt)
        } else {
            None
        };
        (true, excerpt)
    }

    pub(super) fn on_error(&mut self, stream_id: Option<u32>, message: String) -> bool {
        if stream_id.is_some_and(|id| !self.live_matches(id)) {
            return false;
        }
        let result = self
            .live
            .as_mut()
            .and_then(|live| live.streamed_result.take());
        if let Some(result) = result {
            let body = interrupted_terminal_text(&result);
            self.replace_body(result.index, body);
        }
        self.live = None;
        self.pending_confirm = None;
        self.pending_compaction = None;
        self.resume = false;
        self.error = Some(message);
        self.retry = None;
        true
    }
}

pub(super) fn apply_background_event(
    path: &Path,
    task: &mut SessionTask,
    event: BackendEvent,
) -> (bool, Option<String>) {
    let mut title_excerpt = None;
    let save = match event {
        BackendEvent::Delta {
            stream_id,
            kind,
            text,
        } => {
            task.on_delta(stream_id, kind, &text);
            false
        }
        BackendEvent::Round { stream_id } => {
            task.on_round(stream_id);
            false
        }
        BackendEvent::Preparing { stream_id, tool } => {
            task.on_preparing(stream_id, &tool);
            false
        }
        BackendEvent::ToolCall {
            stream_id,
            name,
            summary,
            arguments,
        } => task.on_tool_call(stream_id, &name, &summary, &arguments),
        BackendEvent::ToolOutput { stream_id, text } => {
            task.on_tool_output(stream_id, &text);
            false
        }
        BackendEvent::ToolResult {
            stream_id,
            name,
            ok,
            summary,
            output,
            file,
            timing,
        } => task.on_tool_result(
            stream_id,
            &LiveToolResult {
                name: &name,
                ok,
                summary: &summary,
                output: &output,
                file: file.as_ref(),
                timing,
            },
        ),
        BackendEvent::Queue { stream_id, content } => task.on_queue(stream_id, content),
        BackendEvent::Hint { stream_id, body } => {
            task.on_hint(stream_id, &body);
            false
        }
        BackendEvent::Compacted { stream_id, summary } => {
            task.on_compacted(stream_id, summary);
            false
        }
        BackendEvent::Confirm {
            stream_id,
            id,
            title,
            detail,
        } => {
            task.on_confirm(stream_id, id, title, detail);
            false
        }
        BackendEvent::Done { stream_id, .. } => {
            let (saved, excerpt) = task.on_done(stream_id);
            title_excerpt = excerpt;
            apply_background_compaction(path, task, saved)
        }
        BackendEvent::Error { stream_id, message } => task.on_error(stream_id, message),
        BackendEvent::Closed { stream_id, message } => task.on_error(Some(stream_id), message),
        BackendEvent::Question { .. } => false,
    };
    if save && let Err(error) = task.session.save(path) {
        eprintln!(
            "rin: cannot save background session `{}`: {error}",
            path.display()
        );
    }
    (save, title_excerpt)
}

pub(super) fn apply_background_compaction(
    path: &Path,
    task: &mut SessionTask,
    saved: bool,
) -> bool {
    if !saved {
        task.pending_compaction = None;
        return false;
    }
    let Some(summary) = task.pending_compaction.take() else {
        return saved;
    };
    let cleaned = strip_dsml_markup(summary.trim());
    let summary = cleaned.trim();
    if summary.is_empty() {
        return saved;
    }
    let stem = path.file_stem().map_or_else(
        || task.session.front.desc.clone().unwrap_or_default(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let input = task.session.input.clone();
    match archive_session(path) {
        Ok(_archived) => {
            let compacted = compacted_session(&task.session, summary, stem.clone(), stem, input);
            task.session = compacted;
            true
        }
        Err(message) => {
            eprintln!(
                "rin: cannot archive background session `{}`: {message}",
                path.display()
            );
            saved
        }
    }
}

pub(super) fn cancelled_terminal_text(result: &StreamedResult) -> String {
    let summary = result.summary.replacen(", running", ", cancelled", 1);
    let mut output = result.output.trim_end().to_string();
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str("[cancelled by the user]");
    tool_result_body(&summary, &output)
}

pub(super) fn interrupted_terminal_text(result: &StreamedResult) -> String {
    let summary = result.summary.replacen(", running", ", interrupted", 1);
    tool_result_body(&summary, &result.output)
}

pub(super) const fn backend_event_stream_id(event: &BackendEvent) -> Option<u32> {
    match event {
        BackendEvent::Delta { stream_id, .. }
        | BackendEvent::ToolCall { stream_id, .. }
        | BackendEvent::ToolResult { stream_id, .. }
        | BackendEvent::ToolOutput { stream_id, .. }
        | BackendEvent::Question { stream_id, .. }
        | BackendEvent::Round { stream_id }
        | BackendEvent::Preparing { stream_id, .. }
        | BackendEvent::Queue { stream_id, .. }
        | BackendEvent::Confirm { stream_id, .. }
        | BackendEvent::Hint { stream_id, .. }
        | BackendEvent::Compacted { stream_id, .. }
        | BackendEvent::Done { stream_id, .. }
        | BackendEvent::Closed { stream_id, .. } => Some(*stream_id),
        BackendEvent::Error { stream_id, .. } => *stream_id,
    }
}

impl RinView {
    pub(super) fn toggle_play(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.compact_stream.is_some() {
            self.cancel_compact_stream();
            return;
        }
        if self.live.is_some() {
            if self.pending_confirm.is_some() {
                self.reply_confirm(true, cx);
            } else {
                self.stop_stream(cx);
            }
            return;
        }
        if self.is_retrying() {
            self.cancel_retry(cx);
            return;
        }
        if self.pending_question.is_some() {
            self.submit_pending_answer(window, cx);
            return;
        }
        let queue = self.input.read(cx).value().to_string();
        let Some((segment, rest)) = take_lead(&queue) else {
            if self.resume && self.conversation_len() > 0 {
                self.commit_edit(cx);
                self.clear_error();
                self.retry = None;
                let round = self
                    .session
                    .elements
                    .iter()
                    .filter_map(|element| element.round)
                    .max()
                    .unwrap_or(1);
                let messages = build_chat_messages(&self.session);
                if self.send_chat(messages, round, queue, window, cx) {
                    self.save_current_session(cx);
                }
            } else if !self.pending_attachments.is_empty() {
                self.commit_edit(cx);
                self.clear_error();
                self.retry = None;
                let round = self.session.next_round();
                let attachments = self.pending_attachments.clone();
                let timing = self.next_user_timing();
                let gap_hint = time_gap_hint(timing);
                let mut messages = build_chat_messages(&self.session);
                if let Some(hint) = &gap_hint {
                    messages.push(ChatMessage::system(hint));
                }
                messages.push(ChatMessage::user("", &attachments));
                if self.send_chat(messages, round, queue, window, cx) {
                    self.pending_attachments.clear();
                    if let Some(hint) = gap_hint {
                        self.append_context_element(ElementKind::Hint, None, hint);
                    }
                    self.append_context_element_with(
                        Element::new(ElementKind::User, Some(round), String::new())
                            .with_attachments(attachments)
                            .with_timing(timing),
                    );
                    self.save_current_session(cx);
                    self.maybe_start_title_stream(window, cx);
                }
            }
            return;
        };
        self.commit_edit(cx);
        self.clear_error();
        self.retry = None;
        if self.run_slash_command(&segment.text, &rest, window, cx) {
            return;
        }
        let round = self.session.next_round();
        let attachments = self.pending_attachments.clone();
        let timing = self.next_user_timing();
        let gap_hint = time_gap_hint(timing);
        let user_body = segment.text;
        let mut messages = build_chat_messages(&self.session);
        if let Some(hint) = &gap_hint {
            messages.push(ChatMessage::system(hint));
        }
        messages.push(ChatMessage::user(&user_body, &attachments));
        if self.send_chat(messages, round, rest.clone(), window, cx) {
            self.pending_attachments.clear();
            if let Some(hint) = gap_hint {
                self.append_context_element(ElementKind::Hint, None, hint);
            }
            self.append_context_element_with(
                Element::new(ElementKind::User, Some(round), user_body)
                    .with_attachments(attachments)
                    .with_timing(timing),
            );
            self.replace_queue_input(&rest, window, cx);
            self.save_current_session(cx);
            self.maybe_start_title_stream(window, cx);
        }
    }

    pub(super) fn run_slash_command(
        &mut self,
        text: &str,
        rest: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if text.trim() == "/compact" {
            if self.conversation_len() == 0 {
                self.show_error("Nothing to compact".to_string(), cx);
            } else {
                self.replace_queue_input(rest, window, cx);
                self.save_current_session(cx);
                let continue_after = should_auto_send(rest);
                self.start_compact(continue_after, window, cx);
            }
            return true;
        }
        let Some((name, message)) = content::split_slash_command(text) else {
            return false;
        };
        if matches!(name, "keep" | "compact") {
            return false;
        }
        let Some(skill) = self
            .slash
            .skills
            .iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(name))
            .cloned()
        else {
            return false;
        };
        self.send_skill_message(&skill, message, rest, window, cx);
        true
    }

    pub(super) fn send_skill_message(
        &mut self,
        skill: &Skill,
        message: &str,
        rest: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let content = match skill.content() {
            Ok(content) => content,
            Err(error) => {
                self.show_error(format!("Cannot read skill `{}`: {error}", skill.name), cx);
                return;
            }
        };
        let body = skill_context_body(skill, &content);
        let round = self.session.next_round();
        if message.is_empty() {
            self.replace_queue_input(rest, window, cx);
            self.append_context_element(ElementKind::Skills, Some(round), body);
            self.save_current_session(cx);
            if self.stick {
                self.context_list.scroll_to_end();
            }
            cx.notify();
            return;
        }
        let attachments = self.pending_attachments.clone();
        self.retry = None;
        let timing = self.next_user_timing();
        let gap_hint = time_gap_hint(timing);
        let mut messages = build_chat_messages(&self.session);
        messages.push(ChatMessage::system(&body));
        if let Some(hint) = &gap_hint {
            messages.push(ChatMessage::system(hint));
        }
        messages.push(ChatMessage::user(message, &attachments));
        if self.send_chat(messages, round, rest.to_string(), window, cx) {
            self.pending_attachments.clear();
            self.append_context_element(ElementKind::Skills, Some(round), body);
            if let Some(hint) = gap_hint {
                self.append_context_element(ElementKind::Hint, None, hint);
            }
            self.append_context_element_with(
                Element::new(ElementKind::User, Some(round), message)
                    .with_attachments(attachments)
                    .with_timing(timing),
            );
            self.replace_queue_input(rest, window, cx);
            self.save_current_session(cx);
            self.maybe_start_title_stream(window, cx);
        }
    }

    pub(super) fn send_chat(
        &mut self,
        messages: Vec<ChatMessage>,
        round: u32,
        queue: String,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let mut stream = match client::connect(self.host, self.port) {
            Ok(stream) => stream,
            Err(message) => {
                self.show_error(message, cx);
                return false;
            }
        };
        let stream_id = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.wrapping_add(1);
        let explicit = self.models.selected.is_some();
        self.pending_compaction = None;
        let request = Message::Chat(ChatRequest {
            stream_id,
            messages,
            model: explicit.then(|| self.selection.model.clone()),
            provider: explicit.then(|| self.selection.provider.clone()),
            reasoning_effort: explicit.then_some(self.selection.effort),
            permission: self.session.front.permission,
            input_lock: self.session.front.input_lock,
            projects: self.session.front.projects.clone(),
            queue,
            files: self.session.file_stamps(),
            mcps: self.session.mcp_servers(),
            last_command_ms: last_terminal_command_ms(&self.session),
            auto_compact: self.settings.auto_compact,
            compact_threshold: self.threshold_percent,
        });
        if let Err(error) = write_message(&mut stream, &request) {
            self.show_error(format!("Cannot send the chat request: {error}"), cx);
            return false;
        }
        let read_stream = match stream.try_clone() {
            Ok(stream) => stream,
            Err(error) => {
                self.show_error(format!("Cannot open the backend stream: {error}"), cx);
                return false;
            }
        };
        let (sender, receiver) = async_channel::unbounded();
        client::spawn_reader(read_stream, stream_id, sender);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                let terminal = event.is_terminal();
                if this
                    .update_in(cx, |view, window, cx| {
                        view.on_backend_event(event, window, cx);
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
        self.live = Some(LiveStream {
            id: stream_id,
            round,
            round_pending: false,
            started: Instant::now(),
            stop_stream: stream,
            thinking_index: None,
            assistant_index: None,
            streamed_result: None,
            preparing: None,
        });
        self.clear_pending_confirm();
        self.resume = false;
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
        true
    }

    pub(super) fn answer_text(&self, cx: &App) -> Option<String> {
        let pending = self.pending_question.as_ref()?;
        let element = self.session.elements.get(pending.element)?;
        let questions = content::parse_questions(&element.body);
        if questions.is_empty() {
            return None;
        }
        let mut answered = false;
        let mut lines = Vec::with_capacity(questions.len());
        for (question_index, question) in questions.iter().enumerate() {
            let mut selected = Vec::new();
            for (option_index, option) in question.options.iter().enumerate() {
                if self
                    .selected_options
                    .contains(&(pending.element, question_index, option_index))
                {
                    let letter = option.text.chars().next().unwrap_or('?');
                    selected.push(letter.to_string());
                }
            }
            let other = pending
                .others
                .iter()
                .find(|(index, _)| *index == question_index)
                .map_or_default(|(_, input)| input.read(cx).value().trim().to_string());
            let mut answer = selected.join(" ");
            if !other.is_empty() {
                if !answer.is_empty() {
                    answer.push_str("; ");
                }
                answer.push_str(&other);
            }
            if answer.is_empty() {
                answer = "(no answer)".to_string();
            } else {
                answered = true;
            }
            lines.push(format!("Question {}: {answer}", question_index + 1));
        }
        answered.then(|| lines.join("\n"))
    }

    pub(super) fn reply_confirm(&mut self, allow: bool, cx: &mut Context<'_, Self>) {
        let Some(confirm) = self.pending_confirm.take() else {
            return;
        };
        self.refresh_tail_item(CONTEXT_CONFIRM_ITEM);
        let Some(live) = self.live.as_ref() else {
            return;
        };
        if live.id != confirm.stream_id {
            return;
        }
        let message = Message::ConfirmReply(ConfirmReply {
            stream_id: confirm.stream_id,
            id: confirm.id,
            allow,
        });
        let mut stream = &live.stop_stream;
        if let Err(error) = write_message(&mut stream, &message) {
            eprintln!("rin: cannot send confirmation reply: {error}");
        }
        cx.notify();
    }

    pub(super) fn stop_stream(&mut self, cx: &mut Context<'_, Self>) {
        self.clear_pending_confirm();
        self.pending_compaction = None;
        let Some(live) = self.live.take() else {
            return;
        };
        self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        self.resume = true;
        self.retry = None;
        if let Some(result) = live.streamed_result.as_ref() {
            self.finish_terminal_cancelled(result);
        }
        let stop = Message::Stop(Stop { stream_id: live.id });
        let mut stream = &live.stop_stream;
        if let Err(error) = write_message(&mut stream, &stop) {
            eprintln!("rin: cannot send stop: {error}");
        }
        self.save_current_session(cx);
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    /// Marks a running terminal result as cancelled and appends a notice line
    /// telling the model and the timeline that the user paused the task.
    pub(super) fn finish_terminal_cancelled(&mut self, result: &StreamedResult) {
        let summary = result.summary.replacen(", running", ", cancelled", 1);
        let mut output = result.output.trim_end().to_string();
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str("[cancelled by the user]");
        let body = tool_result_body(&summary, &output);
        self.replace_context_body(result.index, body);
    }

    pub(super) fn on_backend_event(
        &mut self,
        event: BackendEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(stream_id) = backend_event_stream_id(&event)
            && let Some(path) = self.background_task_path(stream_id)
        {
            self.on_background_event(&path, event, window, cx);
            return;
        }
        match event {
            BackendEvent::Delta {
                stream_id,
                kind,
                text,
            } => self.on_live_delta(stream_id, kind, &text, cx),
            BackendEvent::ToolCall {
                stream_id,
                name,
                summary,
                arguments,
            } => self.on_live_tool_call(stream_id, &name, &summary, &arguments, cx),
            BackendEvent::ToolResult {
                stream_id,
                name,
                ok,
                summary,
                output,
                file,
                timing,
            } => self.on_live_tool_result(
                stream_id,
                &LiveToolResult {
                    name: &name,
                    ok,
                    summary: &summary,
                    output: &output,
                    file: file.as_ref(),
                    timing,
                },
                cx,
            ),
            BackendEvent::ToolOutput { stream_id, text } => {
                self.on_live_tool_output(stream_id, &text, cx);
            }
            BackendEvent::Question { stream_id, body } => {
                self.on_live_question(stream_id, body, window, cx);
            }
            BackendEvent::Round { stream_id } => self.on_live_round(stream_id),
            BackendEvent::Preparing { stream_id, tool } => {
                self.on_live_preparing(stream_id, tool, cx);
            }
            BackendEvent::Queue { stream_id, content } => {
                self.on_live_queue(stream_id, &content, window, cx);
            }
            BackendEvent::Confirm {
                stream_id,
                id,
                title,
                detail,
            } => self.on_live_confirm(stream_id, id, title, detail, cx),
            BackendEvent::Hint { stream_id, body } => self.on_live_hint(stream_id, &body, cx),
            BackendEvent::Compacted { stream_id, summary } => {
                self.on_live_compacted(stream_id, summary);
            }
            BackendEvent::Done { stream_id, finish } => {
                self.on_live_done(stream_id, finish, window, cx);
            }
            BackendEvent::Error { stream_id, message } => {
                self.fail_stream(stream_id, message, window, cx);
            }
            BackendEvent::Closed { stream_id, message } => {
                self.fail_stream(Some(stream_id), message, window, cx);
            }
        }
    }

    pub(super) fn background_task_path(&self, stream_id: u32) -> Option<PathBuf> {
        self.tasks
            .iter()
            .find(|(_, task)| task.live_matches(stream_id))
            .map(|(path, _)| path.clone())
    }

    pub(super) fn on_background_event(
        &mut self,
        path: &Path,
        event: BackendEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let event = match event {
            BackendEvent::Question { stream_id, body } => {
                self.on_background_question(path, stream_id, body, window, cx);
                return;
            }
            event => event,
        };
        let (save, title_excerpt) = {
            let Some(task) = self.tasks.get_mut(path) else {
                return;
            };
            apply_background_event(path, task, event)
        };
        if !self.tasks.get(path).is_some_and(SessionTask::is_active) {
            self.tasks.remove(path);
        }
        if let Some(excerpt) = title_excerpt
            && self.title_stream.is_none()
        {
            self.start_title_stream(path, &excerpt, window, cx);
        }
        if save {
            cx.notify();
        }
    }

    pub(super) fn on_background_question(
        &mut self,
        path: &Path,
        stream_id: u32,
        body: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        {
            let Some(task) = self.tasks.get_mut(path) else {
                return;
            };
            if !task.live_matches(stream_id) {
                return;
            }
            let round = task.session.next_round();
            if let Some(live) = task.live.as_mut() {
                live.round = round;
                live.round_pending = false;
                live.thinking_index = None;
                live.assistant_index = None;
                live.streamed_result = None;
                live.preparing = None;
            }
            let parsed = content::parse_questions(&body);
            let index = task.session.elements.len();
            let mut others = Vec::new();
            let mut subscriptions = Vec::new();
            for (question_index, question) in parsed.iter().enumerate() {
                if question.other.is_some() {
                    let initial = question.other.clone().unwrap_or_default();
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
                                if this
                                    .pending_question
                                    .as_ref()
                                    .is_some_and(|pending| pending.element == index)
                                {
                                    this.refresh_context_item(index);
                                }
                                cx.notify();
                            }
                        });
                    others.push((question_index, input));
                    subscriptions.push(subscription);
                }
            }
            task.append_element(ElementKind::Question, Some(round), body);
            task.pending_question = Some(PendingQuestion {
                element: index,
                others,
                _subscriptions: subscriptions,
            });
            if let Err(error) = task.session.save(path) {
                eprintln!(
                    "rin: cannot save background question session `{}`: {error}",
                    path.display()
                );
            }
        }
        cx.notify();
    }

    pub(super) const fn has_current_task_state(&self) -> bool {
        self.live.is_some()
            || self.pending_confirm.is_some()
            || self.pending_question.is_some()
            || self.resume
            || self.error.is_some()
            || self.retry.is_some()
    }

    pub(super) fn stash_current_task(&mut self) {
        if let Some(path) = self.current_session.clone()
            && self.has_current_task_state()
        {
            let session = std::mem::take(&mut self.session);
            let retry = self.retry.take().map(|mut retry| {
                retry.active = false;
                retry.generation = retry.generation.wrapping_add(1);
                retry
            });
            self.tasks.insert(
                path,
                SessionTask {
                    session,
                    live: self.live.take(),
                    pending_confirm: self.pending_confirm.take(),
                    pending_question: self.pending_question.take(),
                    pending_compaction: self.pending_compaction.take(),
                    resume: std::mem::take(&mut self.resume),
                    error: self.error.take(),
                    retry,
                },
            );
        }
        self.live = None;
        self.pending_confirm = None;
        self.pending_question = None;
        self.pending_compaction = None;
        self.resume = false;
        self.error = None;
        self.retry = None;
    }

    pub(super) fn session_is_running(&self, path: &Path) -> bool {
        if self.current_session.as_deref() == Some(path) {
            self.live.is_some() || self.compact_stream.is_some() || self.is_retrying()
        } else {
            self.tasks.get(path).is_some_and(|task| {
                task.live.is_some() || task.retry.as_ref().is_some_and(|retry| retry.active)
            })
        }
    }

    pub(super) fn pause_background_task(&mut self, path: &Path) {
        let Some(task) = self.tasks.get_mut(path) else {
            return;
        };
        if let Some(retry) = task.retry.as_mut() {
            retry.active = false;
            retry.generation = retry.generation.wrapping_add(1);
        }
        let Some(live) = task.live.take() else {
            return;
        };
        task.resume = true;
        task.retry = None;
        task.pending_confirm = None;
        task.pending_compaction = None;
        if let Some(result) = live.streamed_result.as_ref() {
            let index = result.index;
            let body = cancelled_terminal_text(result);
            task.replace_body(index, body);
        }
        let stop = Message::Stop(Stop { stream_id: live.id });
        let mut stream = &live.stop_stream;
        if let Err(error) = write_message(&mut stream, &stop) {
            eprintln!("rin: cannot send background stop: {error}");
        }
        if let Err(error) = task.session.save(path) {
            eprintln!(
                "rin: cannot save paused background session `{}`: {error}",
                path.display()
            );
        }
    }

    pub(super) fn pause_session(&mut self, path: &Path, cx: &mut Context<'_, Self>) {
        if self.current_session.as_deref() == Some(path) {
            if self.live.is_some() {
                self.stop_stream(cx);
            } else if self.compact_stream.is_some() {
                self.cancel_compact_stream();
            } else if self.is_retrying() {
                self.cancel_retry(cx);
            }
            cx.notify();
            return;
        }
        self.pause_background_task(path);
        cx.notify();
    }

    pub(super) fn stop_background_task(&mut self, path: &Path) {
        let Some(task) = self.tasks.remove(path) else {
            return;
        };
        if let Some(live) = task.live.as_ref() {
            let stop = Message::Stop(Stop { stream_id: live.id });
            let mut stream = &live.stop_stream;
            if let Err(error) = write_message(&mut stream, &stop) {
                eprintln!("rin: cannot stop deleted session stream: {error}");
            }
        }
    }

    pub(super) fn persist_background_tasks(&self) {
        for (path, task) in &self.tasks {
            if let Some(live) = task.live.as_ref() {
                let stop = Message::Stop(Stop { stream_id: live.id });
                let mut stream = &live.stop_stream;
                if let Err(error) = write_message(&mut stream, &stop) {
                    eprintln!("rin: cannot stop background stream on quit: {error}");
                }
            }
            if let Err(error) = task.session.save(path) {
                eprintln!(
                    "rin: cannot save background session `{}`: {error}",
                    path.display()
                );
            }
        }
    }

    // `Context::notify` takes `&mut self`; the lint misreads the deref call.
    #[allow(clippy::needless_pass_by_ref_mut)]
    pub(super) fn finish_live_update(&mut self, cx: &mut Context<'_, Self>) {
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    pub(super) fn on_live_delta(
        &mut self,
        stream_id: u32,
        kind: DeltaKind,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) || text.is_empty() {
            return;
        }
        let Some(index) = self.ensure_live_element(kind) else {
            return;
        };
        self.append_context_text(index, text);
        self.finish_live_update(cx);
    }

    pub(super) fn on_live_hint(&mut self, stream_id: u32, body: &str, cx: &mut Context<'_, Self>) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.append_context_element(ElementKind::Hint, None, body);
        self.finish_live_update(cx);
    }

    pub(super) fn on_live_compacted(&mut self, stream_id: u32, summary: String) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.pending_compaction = Some(summary);
    }

    pub(super) fn on_live_preparing(
        &mut self,
        stream_id: u32,
        tool: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if live.id != stream_id || live.preparing.as_deref() == Some(tool.as_str()) {
            return;
        }
        live.preparing = Some(tool);
        self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        self.finish_live_update(cx);
    }

    pub(super) fn clear_preparing(&mut self) {
        if self
            .live
            .as_mut()
            .and_then(|live| live.preparing.take())
            .is_some()
        {
            self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        }
    }

    pub(super) fn on_live_round(&mut self, stream_id: u32) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.clear_preparing();
        if let Some(live) = self.live.as_mut() {
            live.round_pending = true;
            live.thinking_index = None;
            live.assistant_index = None;
            live.streamed_result = None;
        }
    }

    pub(super) fn live_round(&mut self) -> Option<u32> {
        if self.live.as_ref()?.round_pending {
            let round = self.session.next_round();
            if let Some(live) = self.live.as_mut() {
                live.round = round;
                live.round_pending = false;
            }
        }
        self.live.as_ref().map(|live| live.round)
    }

    pub(super) fn on_live_tool_call(
        &mut self,
        stream_id: u32,
        name: &str,
        summary: &str,
        arguments: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        let round = self.live_round();
        let summary = summary.trim();
        self.clear_preparing();
        let head = if summary.is_empty() {
            name.to_string()
        } else {
            format!("{name} {summary}")
        };
        let body = if arguments.trim().is_empty() {
            head.clone()
        } else {
            format!("{head}\n{}", arguments.trim_end())
        };
        let index = self.append_context_element(ElementKind::ToolCall, round, body);
        if name == "terminal" {
            self.folds.insert(index, FoldState::Expanded);
        }
        if let Some(live) = self.live.as_mut() {
            live.thinking_index = None;
            live.assistant_index = None;
            live.streamed_result = None;
        }
        if name == "terminal" {
            // Create the running result element up front so its header shows
            // the start time and the pause control before the first output.
            let running = format!("{head}, running");
            let result_index =
                self.append_context_element(ElementKind::ToolResult, round, running.clone());
            if let Some(live) = self.live.as_mut() {
                live.streamed_result = Some(StreamedResult {
                    index: result_index,
                    summary: running,
                    output: String::new(),
                    started: Instant::now(),
                });
            }
            self.start_terminal_clock(result_index, cx);
        }
        self.finish_live_update(cx);
    }

    /// Repaints the terminal header once per second while its result is live.
    pub(super) fn start_terminal_clock(&self, index: usize, cx: &Context<'_, Self>) {
        let Some((stream_id, started)) = self.live.as_ref().and_then(|live| {
            live.streamed_result
                .as_ref()
                .map(|result| (live.id, result.started))
        }) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            loop {
                let elapsed = started.elapsed();
                let delay = Duration::from_secs(elapsed.as_secs() + 1).saturating_sub(elapsed);
                cx.background_executor().timer(delay).await;
                let alive = this
                    .update(cx, |view, cx| {
                        let live = view.live.as_ref().is_some_and(|live| {
                            live.id == stream_id
                                && live
                                    .streamed_result
                                    .as_ref()
                                    .is_some_and(|result| result.index == index)
                        });
                        if live {
                            cx.notify();
                        }
                        live
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn on_live_tool_output(
        &mut self,
        stream_id: u32,
        text: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) || text.is_empty() {
            return;
        }
        let round = self.live_round();
        let existing = self
            .live
            .as_ref()
            .and_then(|live| live.streamed_result.as_ref().map(|result| result.index));
        let index = if let Some(index) = existing {
            index
        } else {
            let summary = self.session.elements.last().map_or_else(
                || "terminal, running".to_string(),
                |element| {
                    let head = element.body.lines().next().unwrap_or("terminal").trim();
                    format!("{head}, running")
                },
            );
            let index =
                self.append_context_element(ElementKind::ToolResult, round, summary.clone());
            if let Some(live) = self.live.as_mut() {
                live.streamed_result = Some(StreamedResult {
                    index,
                    summary,
                    output: String::new(),
                    started: Instant::now(),
                });
            }
            self.start_terminal_clock(index, cx);
            index
        };
        let body = {
            let Some(result) = self
                .live
                .as_mut()
                .and_then(|live| live.streamed_result.as_mut())
            else {
                return;
            };
            result.output.clear();
            result.output.push_str(text);
            tool_result_body(&result.summary, &result.output)
        };
        self.replace_context_body(index, body);
        self.finish_live_update(cx);
    }

    pub(super) fn on_live_tool_result(
        &mut self,
        stream_id: u32,
        live_result: &LiveToolResult<'_>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.clear_preparing();
        let read_hint =
            !live_result.ok && is_read_before_write_failure(live_result.name, live_result.output);
        let body = if read_hint {
            hint_body(READ_BEFORE_WRITE_HINT, &strip_ansi(live_result.output))
        } else {
            tool_result_body(live_result.summary, live_result.output)
        };
        let streamed = self.live.as_mut().and_then(|live| {
            live.thinking_index = None;
            live.assistant_index = None;
            live.streamed_result.take()
        });
        if let Some(result) = streamed {
            self.replace_context_body(result.index, body);
            if let Some(stamp) = live_result.file
                && let Some(element) = self.session.elements.get_mut(result.index)
            {
                element.file = Some(stamp.clone());
            }
            if let Some(timing) = live_result.timing
                && let Some(element) = self.session.elements.get_mut(result.index)
            {
                element.timing = Some(timing);
            }
            self.finish_live_update(cx);
            return;
        }
        let round = self.live_round();
        let kind = if read_hint {
            ElementKind::Hint
        } else {
            ElementKind::ToolResult
        };
        let mut element = Element::new(kind, round, body);
        if let Some(stamp) = live_result.file {
            element.file = Some(stamp.clone());
        }
        if let Some(timing) = live_result.timing {
            element.timing = Some(timing);
        }
        let index = self.append_context_element_with(element);
        if !live_result.ok && !read_hint {
            self.folds.insert(index, FoldState::Expanded);
        }
        self.finish_live_update(cx);
    }

    pub(super) fn on_live_question(
        &mut self,
        stream_id: u32,
        body: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        let round = self.session.next_round();
        self.clear_preparing();
        if let Some(live) = self.live.as_mut() {
            live.round = round;
            live.round_pending = false;
            live.thinking_index = None;
            live.assistant_index = None;
            live.streamed_result = None;
        }
        let parsed = content::parse_questions(&body);
        let index = self.session.elements.len();
        let mut others = Vec::new();
        let mut subscriptions = Vec::new();
        for (question_index, question) in parsed.iter().enumerate() {
            if question.other.is_some() {
                let initial = question.other.clone().unwrap_or_default();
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
                            let element = this
                                .pending_question
                                .as_ref()
                                .map_or(index, |pending| pending.element);
                            this.refresh_context_item(element);
                            cx.notify();
                        }
                    });
                others.push((question_index, input));
                subscriptions.push(subscription);
            }
        }
        self.append_context_element(ElementKind::Question, Some(round), body);
        self.folds.insert(index, FoldState::Expanded);
        self.pending_question = Some(PendingQuestion {
            element: index,
            others,
            _subscriptions: subscriptions,
        });
        self.selected_options.clear();
        self.finish_live_update(cx);
    }

    pub(super) fn on_live_queue(
        &mut self,
        stream_id: u32,
        content: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.session.input = content.to_string();
        self.input.update(cx, |state, cx| {
            state.set_value(queue_content(content), window, cx);
        });
        self.refresh_tail_item(CONTEXT_INPUT_ITEM);
        self.save_current_session(cx);
        self.finish_live_update(cx);
    }

    pub(super) fn on_live_confirm(
        &mut self,
        stream_id: u32,
        id: u32,
        title: String,
        detail: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.set_pending_confirm(PendingConfirm {
            stream_id,
            id,
            title,
            detail,
        });
        self.finish_live_update(cx);
    }

    pub(super) fn on_live_done(
        &mut self,
        stream_id: u32,
        finish: FinishReason,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        let time_hint = self
            .live
            .as_ref()
            .and_then(|live| task_time_hint(live.started));
        let summary = self.pending_compaction.take();
        self.live = None;
        if let Some(body) = time_hint {
            self.append_context_element(ElementKind::Hint, None, body);
        }
        self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        self.clear_pending_confirm();
        self.resume = false;
        self.retry = None;
        self.save_current_session(cx);
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
        self.maybe_start_title_stream(window, cx);
        if let Some(summary) = summary {
            let next = self.input.read(cx).value();
            let continue_after = finish.allows_auto_send() && should_auto_send(&next);
            self.apply_compaction_summary(&summary, continue_after, window, cx);
            return;
        }
        if !finish.allows_auto_send() || self.pending_question.is_some() {
            return;
        }
        let next = self.input.read(cx).value();
        if should_auto_send(&next) {
            self.toggle_play(window, cx);
        }
    }

    pub(super) fn live_fades(&self, index: usize) -> (bool, bool) {
        let thinking = self.live.as_ref().and_then(|live| live.thinking_index) == Some(index);
        let assistant = self.live.as_ref().and_then(|live| live.assistant_index) == Some(index);
        (thinking, assistant)
    }

    pub(super) fn ensure_live_element(&mut self, kind: DeltaKind) -> Option<usize> {
        let existing = {
            let live = self.live.as_ref()?;
            match kind {
                DeltaKind::Thinking => live.thinking_index,
                DeltaKind::Text => live.assistant_index,
            }
        };
        if let Some(index) = existing {
            return Some(index);
        }
        let round = self.live_round()?;
        let element_kind = match kind {
            DeltaKind::Thinking => ElementKind::Thinking,
            DeltaKind::Text => ElementKind::Assistant,
        };
        let index = self.append_context_element(element_kind, Some(round), String::new());
        if let Some(live) = self.live.as_mut() {
            match kind {
                DeltaKind::Thinking => live.thinking_index = Some(index),
                DeltaKind::Text => live.assistant_index = Some(index),
            }
        }
        Some(index)
    }

    pub(super) fn fail_stream(
        &mut self,
        stream_id: Option<u32>,
        message: String,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let active = match stream_id {
            Some(id) => self.live.as_ref().is_some_and(|live| live.id == id),
            None => true,
        };
        if active {
            let streamed = self
                .live
                .as_mut()
                .and_then(|live| live.streamed_result.take());
            if let Some(result) = streamed {
                let summary = result.summary.replacen(", running", ", interrupted", 1);
                let body = tool_result_body(&summary, &result.output);
                self.replace_context_body(result.index, body);
            }
            self.live = None;
            self.refresh_tail_item(CONTEXT_TAIL_ITEM);
            self.clear_pending_confirm();
            self.pending_compaction = None;
            self.resume = false;
            self.save_current_session(cx);
            self.on_request_failed(message, window, cx);
        }
    }

    pub(super) fn show_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        self.error = Some(message);
        self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    pub(super) fn is_retrying(&self) -> bool {
        self.retry.as_ref().is_some_and(|retry| retry.active)
    }

    /// Records a failed request and starts or continues the automatic retry
    /// cycle.
    pub(super) fn on_request_failed(
        &mut self,
        message: String,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.show_error(message, cx);
        if self.retry.is_none() {
            self.retry = Some(RequestRetry::new());
        }
        let can_retry = self.retry.as_ref().is_some_and(RequestRetry::can_retry);
        if can_retry {
            self.schedule_retry(window, cx);
        } else {
            if let Some(retry) = self.retry.as_mut() {
                retry.active = false;
            }
            self.refresh_tail_item(CONTEXT_ERROR_ITEM);
            cx.notify();
        }
    }

    /// Schedules the next automatic retry after a short delay.
    pub(super) fn schedule_retry(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let Some(retry) = self.retry.as_mut() else {
            return;
        };
        retry.generation = retry.generation.wrapping_add(1);
        let generation = retry.generation;
        cx.spawn_in(window, async move |this, cx| {
            let timer = cx.update(|_window, cx| cx.background_executor().timer(RETRY_DELAY));
            if let Ok(timer) = timer {
                timer.await;
            }
            let _ = this.update_in(cx, |view, window, cx| {
                view.start_retry(generation, window, cx);
            });
        })
        .detach();
        self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        cx.notify();
    }

    /// Starts the retry attempt scheduled for `generation`.
    pub(super) fn start_retry(
        &mut self,
        generation: u64,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let scheduled = self.retry.as_ref().is_some_and(|retry| {
            retry.active && retry.generation == generation && retry.can_retry()
        });
        if !scheduled {
            return;
        }
        if self.live.is_some() || self.compact_stream.is_some() || self.pending_question.is_some() {
            // Another activity took over while the retry waited; end the cycle
            // instead of leaving the playing state stuck with no attempt running.
            if let Some(retry) = self.retry.as_mut() {
                retry.active = false;
            }
            self.refresh_tail_item(CONTEXT_ERROR_ITEM);
            cx.notify();
            return;
        }
        let Some(retry) = self.retry.as_mut() else {
            return;
        };
        if !retry.start_attempt() {
            return;
        }
        let round = self
            .session
            .elements
            .iter()
            .filter_map(|element| element.round)
            .max()
            .unwrap_or(1);
        let queue = self.input.read(cx).value().to_string();
        let messages = build_chat_messages(&self.session);
        self.clear_error();
        if !self.send_chat(messages, round, queue, window, cx) {
            let message = self
                .error
                .clone()
                .unwrap_or_else(|| "Cannot send the request".to_string());
            self.on_request_failed(message, window, cx);
            return;
        }
        self.save_current_session(cx);
        cx.notify();
    }

    /// Stops pending automatic retries and leaves the error visible.
    pub(super) fn cancel_retry(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(retry) = self.retry.as_mut() {
            retry.active = false;
            retry.generation = retry.generation.wrapping_add(1);
        }
        self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        cx.notify();
    }

    pub(super) fn on_add_retries(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let Some(retry) = self.retry.as_mut() else {
            return;
        };
        retry.add(RETRY_ADD);
        self.schedule_retry(window, cx);
    }

    pub(super) fn clear_error(&mut self) {
        if self.error.take().is_some() {
            self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        }
    }
}
