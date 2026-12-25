//! Key handling, slash completion, attachments and element actions.
//!
//! Modal priority is explicit here: backend confirmation, blocking question,
//! element editor, other overlays, slash menu, then the main input.

use std::path::{Path, PathBuf};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rin_core::{CommandBody, InputLock, ReasoningEffort};

use crate::app::{App, AttachmentsState, ElementEditState, Overlay};
use crate::content;
use crate::input::TextInput;
use crate::slash::{self, SlashMenu};
use crate::transcript;

impl App {
    /// Computes the leading slash completion menu for the current input.
    #[must_use]
    pub(crate) fn slash_menu(&self) -> Option<SlashMenu> {
        if !matches!(self.overlay, Overlay::None)
            || self.runtime.pending_confirm.is_some()
            || self.runtime.pending_question.is_some()
        {
            return None;
        }
        let text = self.input.value();
        slash::menu_for(
            &self.skills,
            &text,
            self.input.byte_cursor(),
            self.slash_selected,
            self.slash_dismissed,
        )
    }

    /// Handles one terminal key press using the global modal priority.
    pub(crate) fn on_key(&mut self, key: KeyEvent) {
        if self.runtime.pending_confirm.is_some() {
            self.handle_confirm_key(key);
            return;
        }
        match &self.overlay {
            Overlay::Question(_) => {
                self.handle_question_key(key);
                return;
            }
            Overlay::ElementEditor(_) => {
                self.handle_editor_key(key);
                return;
            }
            Overlay::Attachments(_) => {
                self.handle_attachments_key(key);
                return;
            }
            Overlay::DeleteElement(_) => {
                self.handle_delete_key(key);
                return;
            }
            Overlay::Sessions(_) => {
                self.handle_sessions_key(key);
                return;
            }
            Overlay::Picker(_) => {
                self.handle_picker_key(key);
                return;
            }
            Overlay::Index(_) => {
                self.handle_index_key(key);
                return;
            }
            Overlay::Models(_) => {
                self.handle_models_key(key);
                return;
            }
            Overlay::Permissions(_) => {
                self.handle_permissions_key(key);
                return;
            }
            Overlay::Usage => {
                self.handle_usage_key(key);
                return;
            }
            Overlay::Help(_) => {
                self.handle_help_key(key);
                return;
            }
            Overlay::Confirm => return,
            Overlay::None => {}
        }
        if self.handle_slash_key(key) {
            return;
        }
        self.handle_main_key(key);
    }

    /// Accepts a slash menu key when its menu is visible.
    fn handle_slash_key(&mut self, key: KeyEvent) -> bool {
        if !key.modifiers.is_empty() {
            return false;
        }
        let Some(menu) = self.slash_menu() else {
            return false;
        };
        let count = menu.candidates.len();
        match key.code {
            KeyCode::Up => {
                self.slash_selected = (menu.selected + count - 1) % count;
                true
            }
            KeyCode::Down => {
                self.slash_selected = (menu.selected + 1) % count;
                true
            }
            KeyCode::Esc => {
                self.slash_dismissed = true;
                true
            }
            KeyCode::Tab => {
                self.accept_slash(&menu, menu.selected);
                true
            }
            KeyCode::Enter => {
                let text = self.input.value();
                if slash::is_exact_match(&menu, &text) {
                    self.slash_dismissed = true;
                    false
                } else {
                    self.accept_slash(&menu, menu.selected);
                    true
                }
            }
            _ => false,
        }
    }

    /// Replaces the slash token with one candidate.
    fn accept_slash(&mut self, menu: &SlashMenu, index: usize) {
        let Some(candidate) = menu.candidates.get(index) else {
            return;
        };
        let text = self.input.value();
        let (updated, cursor_byte) = slash::accept_candidate(&text, &menu.range, &candidate.label);
        self.input.replace_mapped(&updated);
        let cursor = self.input.char_index_from_byte(cursor_byte);
        self.input.set_cursor(cursor);
        self.sync_queue();
        self.slash_selected = 0;
        self.slash_dismissed = true;
    }

    /// Handles keys while the main input is focused.
    fn handle_main_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Char('q' | 'Q') if control => self.should_quit = true,
            KeyCode::Char('c' | 'C') if control => self.cancel_or_clear(),
            KeyCode::Char('j' | 'J') if control => {
                self.input.insert_newline();
                self.sync_queue();
            }
            KeyCode::BackTab => self.cycle_effort(),
            KeyCode::Tab if shift => self.cycle_effort(),
            KeyCode::Char('k' | 'K') if control => self.cycle_input_lock(),
            KeyCode::Char('s' | 'S') if control => self.open_sessions(),
            KeyCode::Char('l' | 'L') if control => self.open_models(),
            KeyCode::Char('p' | 'P') if control => self.open_permissions(),
            KeyCode::Char('u' | 'U') if control => self.open_usage(),
            KeyCode::Char('i' | 'I') if control => self.open_index(),
            KeyCode::F(1) if !control && !alt => self.open_help(),
            KeyCode::Char('a' | 'A') if control => self.open_attachments(),
            KeyCode::Char('t' | 'T') if control => self.cycle_fold_selected(),
            KeyCode::Char('e' | 'E') if control => self.open_element_editor(),
            KeyCode::Char('d' | 'D') if control => self.request_delete_element(),
            KeyCode::Char('f' | 'F') if control => self.fork_session(),
            KeyCode::Char('a') if !control && !alt && !shift && self.input.is_empty() => {
                // Error shortcuts only fire while the queue is empty so ordinary typing is never hijacked.
                if self.runtime.retry.is_some() {
                    self.send_command(CommandBody::AddRetries);
                } else {
                    self.input.insert_char('a');
                    self.sync_queue();
                }
            }
            KeyCode::Char('x') if !control && !alt && !shift && self.input.is_empty() => {
                // The companion dismissal shortcut shares the empty-input guard with AddRetries.
                if self.error.is_some() {
                    self.clear_error();
                } else {
                    self.input.insert_char('x');
                    self.sync_queue();
                }
            }
            KeyCode::Esc if !control && !alt => {
                self.clear_error();
                self.selected_element = None;
            }
            KeyCode::Enter if !alt && !shift && !control => self.toggle_play(),
            KeyCode::Enter if alt || shift => {
                self.input.insert_newline();
                self.sync_queue();
            }
            KeyCode::Up if alt || control => self.select_element(true),
            KeyCode::Down if alt || control => self.select_element(false),
            KeyCode::Up if !alt && !control => self.input.up(),
            KeyCode::Down if !alt && !control => self.input.down(),
            KeyCode::Home if !control && !alt => self.input.home(),
            KeyCode::End if control => self.scroll_from_bottom = 0,
            KeyCode::End if !alt => {
                if self.input.is_empty() {
                    self.scroll_from_bottom = 0;
                } else {
                    self.input.end();
                }
            }
            KeyCode::PageUp => self.scroll_page(true),
            KeyCode::PageDown => self.scroll_page(false),
            KeyCode::Backspace => {
                self.input.backspace();
                self.sync_queue();
            }
            KeyCode::Delete => {
                self.input.delete();
                self.sync_queue();
            }
            KeyCode::Left if control || alt => self.input.word_left(),
            KeyCode::Right if control || alt => self.input.word_right(),
            KeyCode::Left => self.input.left(),
            KeyCode::Right => self.input.right(),
            KeyCode::Char(ch) if (!control && !alt) || (control && alt) => {
                self.input.insert_char(ch);
                self.sync_queue();
            }
            _ => {}
        }
    }

    /// Handles pasted text in the currently focused control.
    pub(crate) fn on_paste(&mut self, text: &str) {
        if self.runtime.pending_confirm.is_some() {
            return;
        }
        match &mut self.overlay {
            Overlay::ElementEditor(state) => {
                state.input.insert_str(text);
                return;
            }
            Overlay::Attachments(state) => {
                if let Some(form) = &mut state.form {
                    form.insert_str(text);
                }
                return;
            }
            Overlay::Question(state) => {
                if let Some(question) = state.editing_other()
                    && let Some(input) = state.other_input_mut(question)
                {
                    input.insert_str(text);
                }
                return;
            }
            Overlay::Sessions(state) => {
                if let Some(form) = &mut state.form {
                    if let Some(input) = form.active_input_mut() {
                        input.insert_str(text);
                    }
                    form.error = None;
                }
                return;
            }
            Overlay::Models(state) => {
                if let Some(form) = &mut state.form {
                    if let Some(input) = form.active_input_mut() {
                        input.insert_str(text);
                    }
                    form.error = None;
                }
                return;
            }
            Overlay::Confirm
            | Overlay::DeleteElement(_)
            | Overlay::Picker(_)
            | Overlay::Permissions(_)
            | Overlay::Usage
            | Overlay::Index(_)
            | Overlay::Help(_) => {
                return;
            }
            Overlay::None => {}
        }
        if self.runtime.pending_question.is_some() {
            return;
        }
        if let Some(paths) = content::clipboard_paths(text) {
            self.attach_paths(&paths);
            return;
        }
        self.input.insert_str(text);
        self.sync_queue();
    }

    /// Sends the queue text after an editor change and resets slash completion.
    fn sync_queue(&mut self) {
        let text = self.input.value();
        self.session.input.clone_from(&text);
        self.slash_selected = 0;
        self.slash_dismissed = false;
        self.send_command(CommandBody::SetQueue { text });
    }

    /// Executes the same primary action as the GUI play and send button.
    pub(crate) fn toggle_play(&mut self) {
        if self.runtime.compacting {
            self.send_command(CommandBody::Stop);
            return;
        }
        if self.runtime.live {
            if self.runtime.pending_confirm.is_some() {
                let _ = self.reply_confirm(true);
            } else {
                self.send_command(CommandBody::Stop);
            }
            return;
        }
        if self
            .runtime
            .retry
            .as_ref()
            .is_some_and(|retry| retry.active)
        {
            self.cancel_retry();
            return;
        }
        if self.runtime.pending_question.is_some() {
            return;
        }
        self.clear_error();
        let queue = self.input.value().trim().to_string();
        if !self.pending_attachments.is_empty() || !queue.is_empty() {
            self.send_command(CommandBody::Send);
        } else if self.runtime.resume && self.conversation_len() > 0 {
            self.send_command(CommandBody::Resume);
        }
    }

    /// Stops active work, cancels retry, clears text, and otherwise leaves the app open.
    fn cancel_or_clear(&mut self) {
        if self.runtime.compacting || self.runtime.live {
            self.runtime.pending_confirm = None;
            self.send_command(CommandBody::Stop);
            return;
        }
        if self
            .runtime
            .retry
            .as_ref()
            .is_some_and(|retry| retry.active)
        {
            self.cancel_retry();
            return;
        }
        if !self.input.is_empty() {
            self.input.set_text("");
            self.sync_queue();
        }
    }

    /// Cancels automatic retries and dismisses the current error.
    fn cancel_retry(&mut self) {
        self.error = None;
        self.runtime.retry = None;
        self.send_command(CommandBody::ClearError);
    }

    /// Scrolls the transcript by one page from its current offset.
    fn scroll_page(&mut self, up: bool) {
        let page = self.viewport_height.saturating_sub(1).max(1);
        if up {
            self.scroll_from_bottom = (self.scroll_from_bottom + page).min(self.max_scroll);
        } else {
            self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(page);
        }
    }

    /// Handles keys while the backend confirmation modal is active.
    fn handle_confirm_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                let _ = self.reply_confirm(true);
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                let _ = self.reply_confirm(false);
            }
            _ => {}
        }
    }

    /// Sends one confirmation reply once per confirmation identifier.
    fn reply_confirm(&mut self, allow: bool) -> bool {
        let Some(confirm) = self.runtime.pending_confirm.clone() else {
            return false;
        };
        if self.confirm_replied == Some(confirm.id) {
            return false;
        }
        self.confirm_replied = Some(confirm.id);
        self.send_command(CommandBody::ConfirmReply {
            id: confirm.id,
            allow,
        });
        true
    }

    /// Handles keys while the blocking question modal is active.
    fn handle_question_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.send_command(CommandBody::Stop);
            return;
        }
        if control
            && (matches!(key.code, KeyCode::Char('s' | 'S')) || matches!(key.code, KeyCode::Enter))
        {
            self.submit_question();
            return;
        }
        let editing = match &self.overlay {
            Overlay::Question(state) => state.editing_other(),
            _ => None,
        };
        if let Some(question) = editing {
            if key.modifiers.is_empty() && matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
                if let Overlay::Question(state) = &mut self.overlay {
                    state.stop_editing_other();
                }
                return;
            }
            if !control
                && !alt
                && let Overlay::Question(state) = &mut self.overlay
                && let Some(input) = state.other_input_mut(question)
            {
                edit_single_line(input, key);
            }
            return;
        }
        if self.question_submitted.is_some() || control || alt {
            return;
        }
        let Overlay::Question(state) = &mut self.overlay else {
            return;
        };
        match key.code {
            KeyCode::Up => state.move_up(),
            KeyCode::Down => state.move_down(),
            KeyCode::Char(' ') | KeyCode::Enter => state.activate_current(),
            _ => {}
        }
    }

    /// Submits the current question answer when at least one item is answered.
    fn submit_question(&mut self) {
        let Some(element) = self.runtime.pending_question else {
            return;
        };
        if self.question_submitted == Some(element) {
            return;
        }
        let body = match &self.overlay {
            Overlay::Question(state) => state.answer_text(),
            _ => None,
        };
        let Some(body) = body else {
            return;
        };
        self.clear_error();
        match self.backend.send(CommandBody::AnswerQuestion { body }) {
            Ok(_) => self.question_submitted = Some(element),
            Err(error) => self.show_error(error),
        }
    }

    /// Opens the multiline editor for the selected or last element.
    fn open_element_editor(&mut self) {
        if self.runtime.live || self.runtime.compacting {
            return;
        }
        let Some(index) = self.target_element() else {
            return;
        };
        let Some(body) = self
            .session
            .elements
            .get(index)
            .map(|element| element.body.clone())
        else {
            return;
        };
        let mut input = TextInput::new(true);
        input.set_text(&body);
        self.overlay = Overlay::ElementEditor(ElementEditState { index, input });
    }

    /// Handles keys while the element editor modal is active.
    fn handle_editor_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if control && matches!(key.code, KeyCode::Char('s' | 'S')) {
            self.save_element_editor();
            return;
        }
        if matches!(key.code, KeyCode::Esc) && key.modifiers.is_empty() {
            self.overlay = Overlay::None;
            return;
        }
        if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.overlay = Overlay::None;
            return;
        }
        if matches!(key.code, KeyCode::Enter) && !control && !alt {
            if let Overlay::ElementEditor(state) = &mut self.overlay {
                state.input.insert_newline();
            }
            return;
        }
        if !control && let Overlay::ElementEditor(state) = &mut self.overlay {
            edit_multiline(&mut state.input, key);
        }
    }

    /// Saves the edited element body and sends it to the backend.
    fn save_element_editor(&mut self) {
        let Overlay::ElementEditor(state) = &self.overlay else {
            return;
        };
        let index = state.index;
        let body = state.input.value();
        if let Some(element) = self.session.elements.get_mut(index) {
            element.body.clone_from(&body);
        }
        self.send_command(CommandBody::SetElementBody { index, body });
        self.overlay = Overlay::None;
    }

    /// Opens the delete confirmation modal for the selected or last element.
    fn request_delete_element(&mut self) {
        if self.runtime.live || self.runtime.compacting {
            return;
        }
        if let Some(index) = self.target_element() {
            self.overlay = Overlay::DeleteElement(index);
        }
    }

    /// Handles keys while the local element deletion confirmation is active.
    fn handle_delete_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        let target = match &self.overlay {
            Overlay::DeleteElement(index) => *index,
            _ => return,
        };
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                self.send_command(CommandBody::DeleteElement { index: target });
                self.overlay = Overlay::None;
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.overlay = Overlay::None,
            _ => {}
        }
    }

    /// Forks at the selected element, or the whole session when none is selected.
    fn fork_session(&mut self) {
        if self.runtime.live || self.runtime.compacting {
            return;
        }
        let index = self.selected_element;
        self.send_command(CommandBody::ForkSession { index });
        self.selected_element = None;
    }

    /// Selects the element to edit or delete, defaulting to the last one.
    fn target_element(&self) -> Option<usize> {
        let len = self.session.elements.len();
        if len == 0 {
            return None;
        }
        Some(
            self.selected_element
                .filter(|index| *index < len)
                .unwrap_or(len - 1),
        )
    }

    /// Moves the element selection up or down and scrolls it into view.
    fn select_element(&mut self, up: bool) {
        let len = self.session.elements.len();
        if len == 0 {
            self.selected_element = None;
            return;
        }
        let next = match (self.selected_element, up) {
            (None, true) => len - 1,
            (None, false) => 0,
            (Some(index), true) => index.saturating_sub(1).min(len - 1),
            (Some(index), false) => (index + 1).min(len - 1),
        };
        self.selected_element = Some(next);
        self.ensure_element_visible(next);
    }

    /// Adjusts the transcript scroll so one element's rendered lines are visible.
    fn ensure_element_visible(&mut self, index: usize) {
        let width = self.last_width.max(1);
        let rendered =
            transcript::render_transcript(&self.session, &self.folds, self.selected_element, width);
        let Some(Some((start, end))) = rendered.element_ranges.get(index).copied() else {
            return;
        };
        let total = rendered.lines.len();
        let view_height = self.viewport_height.max(1);
        let max_scroll = total.saturating_sub(view_height);
        self.max_scroll = max_scroll;
        if self.scroll_from_bottom > max_scroll {
            self.scroll_from_bottom = max_scroll;
        }
        let offset = max_scroll.saturating_sub(self.scroll_from_bottom);
        let end_exclusive = end.max(start.saturating_add(1));
        let desired = if start < offset {
            Some(start)
        } else if end_exclusive > offset.saturating_add(view_height) {
            Some(end_exclusive.saturating_sub(view_height))
        } else {
            None
        };
        if let Some(target) = desired {
            self.scroll_from_bottom = max_scroll.saturating_sub(target.min(max_scroll));
        }
    }

    /// Cycles the selected or last element's fold state.
    fn cycle_fold_selected(&mut self) {
        let Some(index) = self.target_element() else {
            return;
        };
        let default = transcript::default_fold(&self.session.elements[index]);
        let current = self.folds.get(&index).copied().unwrap_or(default);
        self.folds.insert(index, current.next());
        if self.selected_element.is_some() {
            self.ensure_element_visible(index);
        }
    }

    /// Cycles the session input lock and persists it through the backend.
    fn cycle_input_lock(&mut self) {
        let input_lock = match self.session.front.input_lock {
            InputLock::Open => InputLock::HalfOpen,
            InputLock::HalfOpen => InputLock::Closed,
            InputLock::Closed => InputLock::Open,
        };
        self.session.front.input_lock = input_lock;
        self.send_command(CommandBody::SetInputLock { input_lock });
    }

    /// Cycles reasoning effort and persists the selected model configuration.
    pub(crate) fn cycle_effort(&mut self) {
        let efforts = ReasoningEffort::ALL;
        let position = efforts
            .iter()
            .position(|effort| *effort == self.selection.effort)
            .unwrap_or(2);
        self.selection.effort = efforts[(position + 1) % efforts.len()];
        let selection = self.selection.clone();
        self.send_command(CommandBody::SetModelSelection { selection });
    }

    /// Opens the pending attachment list overlay.
    fn open_attachments(&mut self) {
        self.overlay = Overlay::Attachments(AttachmentsState::new(self.pending_attachments.len()));
        self.request_missing_previews();
    }

    /// Handles keys while the pending attachment overlay is active.
    fn handle_attachments_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let form_open =
            matches!(&self.overlay, Overlay::Attachments(state) if state.form.is_some());
        if form_open {
            self.handle_attachment_form_key(key);
            return;
        }
        if control || alt {
            if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
                self.overlay = Overlay::None;
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => self.move_attachment_selection(true),
            KeyCode::Down => self.move_attachment_selection(false),
            KeyCode::Char('a' | 'n') => {
                if let Overlay::Attachments(state) = &mut self.overlay {
                    state.form = Some(TextInput::new(false));
                }
            }
            KeyCode::Char('d') | KeyCode::Enter => self.remove_selected_attachment(),
            KeyCode::Char('o') => self.open_selected_attachment(),
            _ => {}
        }
    }

    /// Handles keys while the attachment path form is open.
    fn handle_attachment_form_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
            if let Overlay::Attachments(state) = &mut self.overlay {
                state.form = None;
            }
            return;
        }
        if matches!(key.code, KeyCode::Esc) && key.modifiers.is_empty() {
            if let Overlay::Attachments(state) = &mut self.overlay {
                state.form = None;
            }
            return;
        }
        if matches!(key.code, KeyCode::Enter) && key.modifiers.is_empty() {
            let raw = match &self.overlay {
                Overlay::Attachments(state) => state.form.as_ref().map(TextInput::value),
                _ => None,
            };
            let Some(raw) = raw else {
                return;
            };
            if self.attach_path(&raw)
                && let Overlay::Attachments(state) = &mut self.overlay
            {
                state.form = None;
            }
            return;
        }
        if !control
            && !key.modifiers.contains(KeyModifiers::ALT)
            && let Overlay::Attachments(state) = &mut self.overlay
            && let Some(form) = &mut state.form
        {
            edit_single_line(form, key);
        }
    }

    /// Moves the pending attachment selection.
    fn move_attachment_selection(&mut self, up: bool) {
        let len = self.pending_attachments.len();
        if let Overlay::Attachments(state) = &mut self.overlay {
            if len == 0 {
                state.selected = None;
                return;
            }
            let current = state.selected.unwrap_or(0);
            let next = if up {
                current.saturating_sub(1)
            } else {
                (current + 1).min(len - 1)
            };
            state.selected = Some(next);
        }
    }

    /// Removes the selected pending attachment.
    fn remove_selected_attachment(&mut self) {
        let selected = match &self.overlay {
            Overlay::Attachments(state) => state.selected,
            _ => None,
        };
        if let Some(index) = selected
            && index < self.pending_attachments.len()
        {
            self.send_command(CommandBody::RemoveAttachment { index });
        }
    }

    /// Sends or uploads one local path as an attachment.
    fn attach_local_or_upload(&mut self, path: &Path) -> bool {
        if self.is_local_backend() {
            if let Err(error) = self.backend.send(CommandBody::AttachFile {
                path: path.to_path_buf(),
            }) {
                self.show_error(error);
                return false;
            }
            return true;
        }
        match std::fs::read(path) {
            Ok(bytes) => {
                let name = path.file_name().map_or_else(
                    || "upload".to_string(),
                    |name| name.to_string_lossy().into_owned(),
                );
                if let Err(error) = self.backend.send(CommandBody::AttachBytes { name, bytes }) {
                    self.show_error(error);
                    return false;
                }
                true
            }
            Err(error) => {
                self.show_error(format!("Cannot read `{}`: {error}", path.display()));
                false
            }
        }
    }

    /// Attaches each pasted path, reporting read or connection failures.
    fn attach_paths(&mut self, paths: &[PathBuf]) {
        for path in paths {
            let _ = self.attach_local_or_upload(path);
        }
    }

    /// Validates and attaches one path form submission.
    fn attach_path(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.show_error("File path is empty".to_string());
            return false;
        }
        self.attach_local_or_upload(Path::new(trimmed))
    }
}

/// Applies editing keys to a single-line modal input.
pub fn edit_single_line(input: &mut TextInput, key: KeyEvent) {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Backspace if !control || alt => input.backspace(),
        KeyCode::Delete if !control || alt => input.delete(),
        KeyCode::Left if control || alt => input.word_left(),
        KeyCode::Right if control || alt => input.word_right(),
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Home if !control && !alt => input.home(),
        KeyCode::End if !control && !alt => input.end(),
        KeyCode::Char(ch) if (!control && !alt) || (control && alt) => input.insert_char(ch),
        _ => {}
    }
}

/// Applies editing keys to the multiline element editor.
fn edit_multiline(input: &mut TextInput, key: KeyEvent) {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Backspace if !control || alt => input.backspace(),
        KeyCode::Delete if !control || alt => input.delete(),
        KeyCode::Left if control || alt => input.word_left(),
        KeyCode::Right if control || alt => input.word_right(),
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Up => input.up(),
        KeyCode::Down => input.down(),
        KeyCode::Home if !control && !alt => input.home(),
        KeyCode::End if !control && !alt => input.end(),
        KeyCode::Char(ch) if (!control && !alt) || (control && alt) => input.insert_char(ch),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::Overlay;
    use crate::app::App;
    use crate::client::{self, BackendClient};
    use crate::transcript::FoldState;
    use rin_core::{ConfirmView, ElementKind, SkillSummary};
    use std::net::IpAddr;
    use std::path::PathBuf;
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
    fn accepts_slash_candidate_and_sends_queue() {
        let mut app = test_app();
        app.skills.push(SkillSummary {
            name: "bsc".to_string(),
            description: "BSC compiler".to_string(),
            path: PathBuf::from("bsc/SKILL.md"),
        });
        app.input.set_text("/com");
        app.slash_dismissed = false;
        let menu = app.slash_menu().expect("slash menu");
        assert_eq!(menu.candidates[0].label, "/compact");
        app.accept_slash(&menu, 0);
        assert_eq!(app.input.value(), "/compact ");
        assert!(app.slash_dismissed);
    }

    #[test]
    fn cycles_fold_with_selected_or_last_element() {
        let mut app = test_app();
        app.session.push(ElementKind::User, None, "first");
        app.cycle_fold_selected();
        assert_eq!(app.folds.get(&0), Some(&FoldState::Half));
        app.selected_element = Some(0);
        app.cycle_fold_selected();
        assert_eq!(app.folds.get(&0), Some(&FoldState::Collapsed));
    }

    #[test]
    fn select_element_moves_and_clamps() {
        let mut app = test_app();
        app.session.push(ElementKind::User, None, "first");
        app.session.push(ElementKind::Assistant, None, "second");
        app.select_element(false);
        assert_eq!(app.selected_element, Some(0));
        app.select_element(true);
        assert_eq!(app.selected_element, Some(0));
        app.select_element(false);
        assert_eq!(app.selected_element, Some(1));
        app.select_element(false);
        assert_eq!(app.selected_element, Some(1));
    }

    #[test]
    fn confirmation_reply_is_sent_once_per_id() {
        let mut app = test_app();
        app.runtime.pending_confirm = Some(ConfirmView {
            id: 12,
            title: "Allow?".to_string(),
            detail: "run".to_string(),
        });
        app.overlay = Overlay::Confirm;
        assert!(app.reply_confirm(true));
        assert!(!app.reply_confirm(true));
        assert_eq!(app.confirm_replied, Some(12));
    }

    #[test]
    fn paste_path_attachment_uses_clipboard_parser() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let file = directory.path().join("note.txt");
        std::fs::write(&file, "hello").expect("writes file");
        let parsed = crate::content::clipboard_paths(&file.display().to_string());
        assert_eq!(parsed, Some(vec![file]));
    }

    #[test]
    fn effort_cycle_wraps_and_persists_selection() {
        let mut app = test_app();
        app.selection.effort = rin_core::ReasoningEffort::Max;
        app.cycle_effort();
        assert_eq!(app.selection.effort, rin_core::ReasoningEffort::Off);
        app.selection.effort = rin_core::ReasoningEffort::Off;
        app.cycle_effort();
        assert_eq!(app.selection.effort, rin_core::ReasoningEffort::Low);
    }
}
