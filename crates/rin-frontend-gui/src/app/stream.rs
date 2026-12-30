//! Runtime commands and display adapters fed by backend runtime events.

use super::*;

impl RinView {
    /// Runs the request button's play and pause action.
    ///
    /// Playing is the continue request: it asks the model to continue from the
    /// session context and leaves the input box text and attachments for Enter.
    pub(super) fn toggle_play(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if !self.prepare_request(window, cx) {
            return;
        }
        if self.conversation_len() > 0 {
            self.send_command(CommandBody::Continue, cx);
        }
    }

    /// Sends the input box content from the Enter key.
    ///
    /// A queue lead goes as a new user message; with an empty queue this falls
    /// back to the context request.
    pub(super) fn submit_input(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if !self.prepare_request(window, cx) {
            return;
        }
        let queue = self.input.read(cx).value().trim().to_string();
        if !self.pending_attachments.is_empty() || !queue.is_empty() || self.conversation_len() > 0
        {
            self.send_command(CommandBody::Send, cx);
        }
    }

    /// Applies the preconditions both request actions share; returns whether a
    /// request should be sent or the action already ran.
    fn prepare_request(&mut self, window: &Window, cx: &mut Context<'_, Self>) -> bool {
        if self.install_prompt.is_some() {
            return false;
        }
        if self.compact_stream.is_some() {
            self.send_command(CommandBody::Stop, cx);
            return false;
        }
        if self.live.is_some() || self.is_retrying() {
            self.stop_stream(cx);
            return false;
        }
        if self.pending_question.is_some() {
            self.submit_pending_answer(window, cx);
            return false;
        }
        self.commit_edit(cx);
        self.clear_error(cx);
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
        self.send_command(
            CommandBody::ConfirmReply {
                id: confirm.id,
                allow,
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn stop_stream(&mut self, cx: &mut Context<'_, Self>) {
        self.clear_pending_confirm();
        self.pending_compaction = None;
        self.send_command(CommandBody::Stop, cx);
        self.follow_tail();
        cx.notify();
    }

    pub(super) fn live_fades(&self, index: usize) -> (bool, bool) {
        let thinking = self.live.as_ref().and_then(|live| live.thinking_index) == Some(index);
        let assistant = self.live.as_ref().and_then(|live| live.assistant_index) == Some(index);
        (thinking, assistant)
    }

    pub(super) fn show_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        self.error = Some(message);
        self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        self.follow_tail();
        cx.notify();
    }

    pub(super) fn is_retrying(&self) -> bool {
        self.retry.as_ref().is_some_and(|retry| retry.active)
    }

    pub(super) fn on_add_retries(&mut self, _window: &Window, cx: &mut Context<'_, Self>) {
        self.send_command(CommandBody::AddRetries, cx);
        cx.notify();
    }

    pub(super) fn clear_error(&mut self, cx: &mut Context<'_, Self>) {
        if self.error.take().is_some() {
            self.refresh_tail_item(CONTEXT_ERROR_ITEM);
            self.send_command(CommandBody::ClearError, cx);
            cx.notify();
        }
    }
}
