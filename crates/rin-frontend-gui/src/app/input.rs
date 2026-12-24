//! Queue input, editor, slash completion and attachment submission.

use super::context::time_gap_hint;
use super::*;

pub(super) fn load_skills(projects: &[String]) -> Vec<Skill> {
    let home = home_dir();
    let skills = match list_skills(projects, home.as_deref()) {
        Ok(skills) => skills,
        Err(error) => {
            eprintln!("rin: cannot list skills: {error}");
            return Vec::new();
        }
    };
    let mut by_name = BTreeMap::new();
    for skill in skills {
        by_name.insert(skill.name.to_lowercase(), skill);
    }
    by_name.into_values().collect()
}

pub(super) fn slash_candidates(skills: &[Skill], query: &str) -> Vec<SlashCandidate> {
    let query = query.to_lowercase();
    let matches_query = |name: &str| name.to_lowercase().starts_with(&query);
    let mut candidates = Vec::new();
    if matches_query("keep") {
        candidates.push(SlashCandidate {
            label: "/keep".to_string(),
            detail: "Keep the segment in the queue after sending".to_string(),
        });
    }
    for skill in skills {
        let name = skill.name.trim();
        if name.is_empty()
            || name.eq_ignore_ascii_case("keep")
            || name.eq_ignore_ascii_case("compact")
            || !matches_query(name)
        {
            continue;
        }
        let detail = skill.description.trim();
        candidates.push(SlashCandidate {
            label: format!("/{name}"),
            detail: if detail.is_empty() {
                "Inject this skill".to_string()
            } else {
                detail.to_string()
            },
        });
    }
    if matches_query("compact") {
        candidates.push(SlashCandidate {
            label: "/compact".to_string(),
            detail: "Compact the conversation into a new session".to_string(),
        });
    }
    candidates
}

pub(super) fn skill_context_body(skill: &Skill, content: &str) -> String {
    format!(
        "Skill: `{}`\nPath: `{}`\n\n{}",
        skill.name,
        skill.path.display(),
        content.trim()
    )
    .trim()
    .to_string()
}

pub(super) fn queue_content(text: &str) -> InputContent {
    match build_queue_content(text) {
        Ok(content) => content,
        Err(error) => {
            eprintln!("rin: queue token scan failed: {error}");
            InputContent::new(text)
        }
    }
}

pub(super) fn build_queue_content(text: &str) -> Result<InputContent, InlineTokenError> {
    let mut content = InputContent::new(text);
    for token in content::queue_tokens(text) {
        let id = match token.kind {
            QueueTokenKind::Breakpoint => "breakpoint",
            QueueTokenKind::Keep => "keep",
        };
        content = content.with_token(token.range, InlineToken::new(id, token.text))?;
    }
    Ok(content)
}

pub(super) fn token_chip(context: &InlineTokenContext, cx: &App, s: Scale) -> AnyElement {
    let mono = theme::mono(cx);
    let keep = context.token().id().as_ref() == "keep";
    let selected = context.is_selected();
    let (fg, bg): (Hsla, Hsla) = if keep {
        (
            rgb(theme::amber()).into(),
            tone(theme::amber(), if selected { 0.22 } else { 0.1 }),
        )
    } else {
        (
            rgb(theme::accent()).into(),
            tone(theme::accent(), if selected { 0.3 } else { 0.13 }),
        )
    };
    let chip = div()
        .id("queue-token")
        .flex()
        .flex_none()
        .items_center()
        .h(context.line_height())
        .max_w(context.available_width())
        .px(s.px(3.))
        .rounded(s.px(3.))
        .bg(bg)
        .font_family(mono)
        .text_size(s.px(10.5))
        .text_color(fg)
        .when(keep, |chip| {
            chip.border_1().border_color(tone(theme::amber(), 0.35))
        })
        .child(context.token().label().clone());
    chip.into_any_element()
}

pub(super) fn clipboard_paths(text: &str) -> Option<Vec<PathBuf>> {
    let mut tokens = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim();
        while !rest.is_empty() {
            let quote = rest.chars().next().filter(|ch| matches!(ch, '"' | '\''));
            if let Some(quote) = quote {
                let after = rest.get(quote.len_utf8()..)?;
                let end = after.find(quote)?;
                let token = after.get(..end)?;
                if token.is_empty() {
                    return None;
                }
                tokens.push(token.to_string());
                rest = after.get(end + quote.len_utf8()..)?.trim_start();
            } else {
                tokens.push(rest.to_string());
                rest = "";
            }
        }
    }
    if tokens.is_empty() {
        return None;
    }
    let mut paths = Vec::with_capacity(tokens.len());
    for token in tokens {
        let path = clipboard_path(&token)?;
        paths.push(path);
    }
    Some(paths)
}

pub(super) fn clipboard_path(token: &str) -> Option<PathBuf> {
    let raw = token.strip_prefix("file://").map_or_else(
        || token.to_string(),
        |uri| file_uri_path(uri.strip_prefix("localhost").unwrap_or(uri)),
    );
    let path = PathBuf::from(raw);
    (path.is_absolute() && path.is_file()).then_some(path)
}

pub(super) fn file_uri_path(uri: &str) -> String {
    let decoded = percent_decode(uri);
    #[cfg(windows)]
    if let Some(rest) = decoded.strip_prefix('/') {
        return rest.to_string();
    }
    decoded
}

pub(super) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let high = bytes.get(index + 1).copied().and_then(hex_digit);
            let low = bytes.get(index + 2).copied().and_then(hex_digit);
            if let (Some(high), Some(low)) = (high, low) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) const fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(super) fn option_id((element, question, option): OptionKey) -> SharedString {
    SharedString::from(format!("opt-{element}-{question}-{option}"))
}

impl RinView {
    pub(super) fn on_input_event(
        &mut self,
        input: &Entity<TextareaState>,
        window: &mut Window,
        event: &InputEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.slash.selected = 0;
                self.slash.dismissed = false;
                let text = input.read(cx).value();
                self.session.input = text.to_string();
                let content = queue_content(&text);
                if let Err(error) = input.update(cx, |state, cx| state.set_tokens(content, cx)) {
                    eprintln!("rin: queue token sync skipped: {error}");
                }
                self.refresh_tail_item(CONTEXT_INPUT_ITEM);
                if self.stick {
                    self.context_list.scroll_to_end();
                }
                cx.notify();
            }
            InputEvent::PressEnter { secondary, shift } => {
                if !secondary && !shift {
                    self.toggle_play(window, cx);
                } else {
                    cx.notify();
                }
            }
            InputEvent::Blur => {
                self.slash.dismissed = true;
                self.save_current_session(cx);
                cx.notify();
            }
            InputEvent::Focus => {
                self.slash.dismissed = false;
                cx.notify();
            }
        }
    }

    pub(super) fn on_completion_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if !self.input.read(cx).focus_handle(cx).is_focused(window)
            || event.keystroke.modifiers.modified()
        {
            return false;
        }
        let key = event.keystroke.key.to_lowercase();
        if !matches!(key.as_str(), "up" | "down" | "tab" | "enter" | "escape") {
            return false;
        }
        let Some(menu) = self.slash_menu(cx) else {
            return false;
        };
        if key == "enter" {
            let text = self.input.read(cx).value();
            let typed = text
                .get(menu.range.clone())
                .unwrap_or_default()
                .strip_prefix('/')
                .unwrap_or_default();
            let exact = !typed.is_empty()
                && menu.candidates.iter().any(|candidate| {
                    candidate
                        .label
                        .strip_prefix('/')
                        .is_some_and(|name| name.eq_ignore_ascii_case(typed))
                });
            if exact {
                self.slash.dismissed = true;
                cx.notify();
                return false;
            }
        }
        match key.as_str() {
            "up" => {
                let count = menu.candidates.len();
                self.slash.selected = (menu.selected + count - 1) % count;
                cx.notify();
                true
            }
            "down" => {
                let count = menu.candidates.len();
                self.slash.selected = (menu.selected + 1) % count;
                cx.notify();
                true
            }
            "escape" => {
                self.slash.dismissed = true;
                cx.notify();
                true
            }
            "tab" | "enter" => {
                self.accept_slash_candidate(menu.selected, window, cx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn slash_menu(&self, cx: &Context<'_, Self>) -> Option<SlashMenu> {
        if self.slash.dismissed || self.overlay != Overlay::None {
            return None;
        }
        self.raw_slash_menu(cx)
    }

    pub(super) fn raw_slash_menu(&self, cx: &Context<'_, Self>) -> Option<SlashMenu> {
        let input = self.input.read(cx);
        let text = input.value();
        let query = content::slash_query(&text, input.cursor())?;
        let candidates = slash_candidates(&self.slash.skills, &query.query);
        if candidates.is_empty() {
            return None;
        }
        let selected = self.slash.selected.min(candidates.len() - 1);
        Some(SlashMenu {
            range: query.range,
            candidates,
            selected,
        })
    }

    pub(super) fn accept_slash_candidate(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(menu) = self.raw_slash_menu(cx) else {
            return;
        };
        let Some(candidate) = menu.candidates.get(index) else {
            return;
        };
        let text = self.input.read(cx).value().to_string();
        let mut end = menu.range.end;
        if let Some(rest) = text.get(end..)
            && let Some(ch) = rest.chars().next()
            && ch.is_whitespace()
        {
            end += ch.len_utf8();
        }
        let inserted = format!("{} ", candidate.label);
        let mut updated = String::with_capacity(text.len() + inserted.len());
        updated.push_str(text.get(..menu.range.start).unwrap_or_default());
        updated.push_str(&inserted);
        updated.push_str(text.get(end..).unwrap_or_default());
        let cursor = menu.range.start + inserted.len();
        self.session.input.clone_from(&updated);
        let content = queue_content(&updated);
        self.input.update(cx, |state, cx| {
            state.set_value(content, window, cx);
            state.set_selected_range(cursor..cursor, cx);
            state.focus(window, cx);
        });
        self.slash.selected = 0;
        self.slash.dismissed = true;
        self.refresh_tail_item(CONTEXT_INPUT_ITEM);
        cx.notify();
    }

    pub(super) fn replace_queue_input(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.session.input = text.to_string();
        let content = queue_content(text);
        self.input.update(cx, |state, cx| {
            state.set_value(content, window, cx);
        });
        self.slash.selected = 0;
        self.slash.dismissed = true;
        self.refresh_tail_item(CONTEXT_INPUT_ITEM);
    }

    pub(super) fn refresh_skills(&mut self) {
        self.slash.skills = load_skills(&self.session.front.projects);
        self.slash.selected = 0;
    }

    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let key = event.keystroke.key.to_lowercase();
        if self.delete_confirm.is_some() {
            if key == "enter" {
                cx.stop_propagation();
                self.confirm_delete(window, cx);
                return;
            }
            if key == "escape" {
                cx.stop_propagation();
                self.cancel_delete(window, cx);
                return;
            }
        }
        if key == "escape" && (self.model_picker.is_open() || self.effort_menu.is_open()) {
            cx.stop_propagation();
            self.model_picker = MenuState::Closed;
            self.effort_menu = MenuState::Closed;
            cx.notify();
            return;
        }
        if event.keystroke.modifiers.modified()
            || self.overlay != Overlay::Sessions
            || self.sheet_form.is_some()
        {
            return;
        }
        match key.as_str() {
            "f2" if !self.multi_select => {
                if let Some(path) = self.current_session.clone() {
                    self.start_rename(path, window, cx);
                    cx.stop_propagation();
                }
            }
            "delete" | "del" => {
                if self.multi_select {
                    let paths: Vec<PathBuf> = self.checked_sessions.iter().cloned().collect();
                    if !paths.is_empty() {
                        self.delete_sessions(&paths, window, cx);
                        cx.stop_propagation();
                    }
                } else if let Some(path) = self.current_session.clone() {
                    self.delete_sessions(&[path], window, cx);
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_cycle_lock(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.session.front.input_lock = match self.session.front.input_lock {
            InputLock::Open => InputLock::HalfOpen,
            InputLock::HalfOpen => InputLock::Closed,
            InputLock::Closed => InputLock::Open,
        };
        self.save_current_session(cx);
        cx.notify();
    }

    pub(super) fn on_request_click(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.compact_stream.is_some() {
            self.cancel_compact_stream();
            self.input.update(cx, |state, cx| state.focus(window, cx));
            return;
        }
        if self.live.is_some() {
            self.stop_stream(cx);
            self.input.update(cx, |state, cx| state.focus(window, cx));
            return;
        }
        if self.is_retrying() {
            self.cancel_retry(cx);
            self.input.update(cx, |state, cx| state.focus(window, cx));
            return;
        }
        if self.pending_question.is_some() || self.conversation_len() == 0 {
            return;
        }
        self.commit_edit(cx);
        self.clear_error();
        self.retry = None;
        let queue = self.input.read(cx).value().to_string();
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
        self.input.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn on_select_option(&mut self, key: OptionKey, cx: &mut Context<'_, Self>) {
        let (element, question, _) = key;
        let multiple = self
            .session
            .elements
            .get(element)
            .and_then(|element| {
                content::parse_questions(&element.body)
                    .get(question)
                    .cloned()
            })
            .is_some_and(|question| question.multiple);
        if multiple {
            if !self.selected_options.remove(&key) {
                self.selected_options.insert(key);
            }
        } else {
            let was_selected = self.selected_options.contains(&key);
            self.selected_options
                .retain(|&(row, q, _)| row != element || q != question);
            if !was_selected {
                self.selected_options.insert(key);
            }
        }
        cx.notify();
    }

    pub(super) fn browse_attachments(window: &Window, cx: &Context<'_, Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let receiver = match cx.update(|_window, cx| cx.prompt_for_paths(options)) {
                Ok(receiver) => receiver,
                Err(error) => {
                    eprintln!("rin: cannot open attachment picker: {error}");
                    return;
                }
            };
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    eprintln!("rin: attachment picker failed: {error}");
                    return;
                }
                Err(error) => {
                    eprintln!("rin: attachment picker dropped: {error:?}");
                    return;
                }
            };
            if this
                .update(cx, |view, cx| view.attach_paths(&paths, cx))
                .is_err()
            {
                eprintln!("rin: attachment picker result dropped: view closed");
            }
        })
        .detach();
    }

    pub(super) fn paste_clipboard(
        &mut self,
        item: &ClipboardItem,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let mut paths = Vec::new();
        let mut images = Vec::new();
        let mut texts = Vec::new();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(external) => {
                    paths.extend(external.paths().iter().cloned());
                }
                ClipboardEntry::Image(image) => images.push(image),
                ClipboardEntry::String(text) => texts.push(text.text()),
            }
        }
        if !paths.is_empty() {
            self.attach_paths(&paths, cx);
            return true;
        }
        if !images.is_empty() {
            let mut changed = false;
            for image in images {
                match attach_image_bytes(image.bytes()) {
                    Ok(attachment) => {
                        if self.push_pending_attachment(attachment) {
                            changed = true;
                        }
                    }
                    Err(error) => self.show_error(error, cx),
                }
            }
            self.finish_pending_attachment_change(changed, cx);
            return true;
        }
        for text in texts {
            if let Some(paths) = clipboard_paths(text) {
                self.attach_paths(&paths, cx);
                return true;
            }
        }
        false
    }

    pub(super) fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<'_, Self>) {
        let mut changed = false;
        for path in paths {
            match attach_file(path) {
                Ok(attachment) => {
                    if self.push_pending_attachment(attachment) {
                        changed = true;
                    }
                }
                Err(error) => self.show_error(error, cx),
            }
        }
        self.finish_pending_attachment_change(changed, cx);
    }

    pub(super) fn push_pending_attachment(&mut self, attachment: Attachment) -> bool {
        if self
            .pending_attachments
            .iter()
            .any(|existing| existing.path == attachment.path)
        {
            return false;
        }
        self.pending_attachments.push(attachment);
        true
    }

    pub(super) fn finish_pending_attachment_change(
        &self,
        changed: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if changed {
            self.refresh_tail_item(CONTEXT_INPUT_ITEM);
            if self.stick {
                self.context_list.scroll_to_end();
            }
            cx.notify();
        }
    }

    pub(super) fn remove_pending_attachment(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index < self.pending_attachments.len() {
            self.pending_attachments.remove(index);
            self.refresh_tail_item(CONTEXT_INPUT_ITEM);
            cx.notify();
        }
    }

    pub(super) fn on_begin_edit(
        &mut self,
        target: EditTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.is_some()
            || self
                .editing
                .as_ref()
                .is_some_and(|editor| editor.target == target)
        {
            return;
        }
        self.commit_edit(cx);
        let body = match target {
            EditTarget::Element(index) => {
                let Some(element) = self.session.elements.get(index) else {
                    return;
                };
                element.body.clone()
            }
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 18)
                .default_value(body)
        });
        let subscription = cx.subscribe(&input, |this, _input, event: &InputEvent, cx| {
            this.on_edit_event(event, cx);
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        self.editing = Some(ElementEditor {
            target,
            input,
            _subscription: subscription,
        });
        let EditTarget::Element(index) = target;
        self.refresh_context_item(index);
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    pub(super) fn on_edit_event(&mut self, event: &InputEvent, cx: &mut Context<'_, Self>) {
        match event {
            InputEvent::PressEnter {
                secondary: true, ..
            } => self.commit_edit(cx),
            InputEvent::Change => {
                if let Some(editor) = self.editing.as_ref() {
                    let EditTarget::Element(index) = editor.target;
                    self.refresh_context_item(index);
                }
                if self.stick {
                    self.context_list.scroll_to_end();
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn commit_edit(&mut self, cx: &mut Context<'_, Self>) {
        let Some(editor) = self.editing.take() else {
            return;
        };
        let text = editor.input.read(cx).value().to_string();
        match editor.target {
            EditTarget::Element(index) => {
                self.replace_context_body(index, text);
                self.save_current_session(cx);
            }
        }
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    pub(super) fn cancel_edit(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(editor) = self.editing.take() {
            let EditTarget::Element(index) = editor.target;
            self.refresh_context_item(index);
            if self.stick {
                self.context_list.scroll_to_end();
            }
            cx.notify();
        }
    }

    pub(super) fn submit_pending_answer(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let Some(answer) = self.answer_text(cx) else {
            return;
        };
        self.commit_edit(cx);
        self.clear_error();
        self.retry = None;
        let round = self
            .pending_question
            .as_ref()
            .and_then(|pending| self.session.elements.get(pending.element))
            .and_then(|element| element.round)
            .unwrap_or_else(|| self.session.next_round());
        let timing = self.next_user_timing();
        let gap_hint = time_gap_hint(timing);
        let answer_body = answer;
        let mut messages = build_chat_messages(&self.session);
        if let Some(hint) = &gap_hint {
            messages.push(ChatMessage::system(hint));
        }
        messages.push(ChatMessage::user(&answer_body, &[]));
        let queue = self.input.read(cx).value().to_string();
        if self.send_chat(messages, round, queue, window, cx) {
            if let Some(hint) = gap_hint {
                self.append_context_element(ElementKind::Hint, None, hint);
            }
            self.append_context_element_with(
                Element::new(ElementKind::Answer, Some(round), answer_body).with_timing(timing),
            );
            self.pending_question = None;
            self.selected_options.clear();
            self.save_current_session(cx);
            self.maybe_start_title_stream(window, cx);
        }
    }

    pub(super) fn render_slash_menu(
        &self,
        mono: &SharedString,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return None;
        }
        let menu = self.slash_menu(cx)?;
        let s = Scale(self.zoom);
        let items = menu
            .candidates
            .into_iter()
            .enumerate()
            .map(|(index, candidate)| {
                let selected = index == menu.selected;
                let label = div()
                    .flex_none()
                    .font_family(mono.clone())
                    .text_size(s.px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(candidate.label);
                let detail = div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(s.px(11.))
                    .text_color(tone(theme::fg(), 0.55))
                    .child(candidate.detail);
                div()
                    .id(("slash-candidate", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(8.))
                    .w_full()
                    .px(s.px(9.))
                    .py(s.px(5.))
                    .rounded(s.px(4.))
                    .when(selected, |row| row.bg(tone(theme::accent(), 0.16)))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                        this.accept_slash_candidate(index, window, cx);
                    }))
                    .child(label)
                    .child(detail)
            });
        Some(
            div()
                .id("slash-menu")
                .occlude()
                .absolute()
                .left(s.px(38.))
                .right(s.px(16.))
                .bottom_full()
                .max_w(s.px(360.))
                .flex()
                .flex_col()
                .gap(s.px(1.))
                .p(s.px(4.))
                .rounded(s.px(6.))
                .border_1()
                .border_color(rgb(theme::line_strong()))
                .bg(rgb(theme::bg_raised()))
                .shadow_lg()
                .children(items)
                .with_animation(
                    "slash-menu-enter",
                    Animation::new(SURFACE_FADE).with_easing(ease_out_quint()),
                    gpui::Styled::opacity,
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_editor(
        &self,
        s: Scale,
        use_mono: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(editor) = self.editing.as_ref() else {
            return div().into_any_element();
        };
        let family: SharedString = if use_mono {
            theme::mono(cx)
        } else {
            SharedString::from("Noto Sans")
        };
        let size = if use_mono { s.px(12.) } else { s.px(13.) };
        let field = Textarea::new(&editor.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(family)
            .text_size(size)
            .line_height(s.px(20.))
            .text_color(rgb(theme::fg_strong()));
        let save = with_tooltip(
            Self::small_icon_button(s, "edit-save", icons::check(), rgb(theme::accent()).into()),
            "Save (Ctrl+Enter)",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.commit_edit(cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "edit-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.cancel_edit(cx);
        }));
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .p(s.px(8.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_raised()))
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
                    .child(cancel)
                    .child(save),
            )
            .into_any_element()
    }

    pub(super) fn render_input_box(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        // The editor pads its text by 4px on each side at XSmall; negative margins cancel
        // that so the text starts and wraps exactly where a User element body does.
        let view = cx.entity().downgrade();
        let field = Textarea::new(&self.input)
            .xsmall()
            .appearance(false)
            .bordered(false)
            .w_auto()
            .h_auto()
            .ml(s.px(-4.))
            .mr(s.px(-4.))
            .font_family("Noto Sans")
            .text_size(s.px(13.))
            .line_height(relative(std::f32::consts::GOLDEN_RATIO))
            .text_color(rgb(theme::fg()))
            .on_paste(move |item, _window, cx| {
                view.update(cx, |view, cx| view.paste_clipboard(item, cx))
                    .unwrap_or(false)
            })
            .token(move |context, _window, cx| token_chip(context, cx, s));
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .w_full()
            .child(
                icons::caret_down()
                    .size(s.px(9.))
                    .text_color(tone(theme::fg(), 0.45)),
            )
            .child(
                div()
                    .text_size(s.px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tone(theme::fg(), 0.6))
                    .child("User"),
            );
        let mut column = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(header)
            .child(field);
        if !self.pending_attachments.is_empty() {
            column = column.child(Self::render_pending_attachments(
                s,
                &self.pending_attachments,
                cx,
            ));
        }
        let row = div()
            .id("input-row")
            .relative()
            .flex()
            .flex_row()
            .items_start()
            .gap(s.px(4.))
            .flex_none()
            .w_full()
            .py(s.px(8.))
            .pl(s.px(6.))
            .pr(s.px(16.))
            .hover(|style| style.bg(theme::row_hover()))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(s.px(28.))
                    .pt(s.px(3.))
                    .child(
                        icons::user()
                            .size(s.px(14.))
                            .text_color(tone(theme::fg(), 0.55)),
                    ),
            )
            .child(column)
            .child(
                div()
                    .absolute()
                    .top(s.px(6.))
                    .right(s.px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(self.attach_button(cx))
                    .child(self.lock_button(cx)),
            );
        let row = match self.render_slash_menu(&mono, window, cx) {
            Some(menu) => row.child(menu),
            None => row,
        };
        row.into_any_element()
    }

    pub(super) fn attach_button(&self, cx: &Context<'_, Self>) -> Stateful<Div> {
        let s = Scale(self.zoom);
        let button =
            Self::small_icon_button(s, "attach-btn", icons::paperclip(), tone(theme::fg(), 0.6))
                .on_click(cx.listener(|_this, _event: &ClickEvent, window, cx| {
                    Self::browse_attachments(window, cx);
                }));
        with_tooltip(button, "Attach files")
    }

    pub(super) fn lock_button(&self, cx: &Context<'_, Self>) -> Stateful<Div> {
        let s = Scale(self.zoom);
        let (icon, tip): (fn() -> Svg, &'static str) = match self.session.front.input_lock {
            InputLock::Open => (
                icons::lock_simple_open,
                "Input lock: open, the model edits the queue freely",
            ),
            InputLock::HalfOpen => (
                icons::lock_simple,
                "Input lock: half open, the model edits only /keep segments",
            ),
            InputLock::Closed => (
                icons::lock_simple_fill,
                "Input lock: locked, the model asks before editing",
            ),
        };
        let button = Self::small_icon_button(s, "lock-btn", icon(), tone(theme::fg(), 0.6))
            .on_click(cx.listener(Self::on_cycle_lock));
        with_tooltip(button, tip)
    }

    pub(super) fn request_button(&self, cx: &Context<'_, Self>) -> Stateful<Div> {
        let s = Scale(self.zoom);
        let playing = self.live.is_some() || self.compact_stream.is_some() || self.is_retrying();
        let can_request =
            !playing && self.pending_question.is_none() && self.conversation_len() > 0;
        let enabled = playing || can_request;
        let tip = if self.compact_stream.is_some() {
            "Pause compacting"
        } else if self.live.is_some() {
            "Pause the request"
        } else if self.is_retrying() {
            "Stop retrying"
        } else if can_request {
            "Start a request"
        } else {
            "Nothing to continue"
        };
        let (icon, color, background, hover): (Svg, Hsla, Option<Hsla>, Hsla) = if playing {
            (
                icons::stop_fill(),
                rgb(theme::red()).into(),
                Some(tone(theme::red(), 0.16)),
                tone(theme::red(), 0.26),
            )
        } else if can_request {
            (
                icons::play_fill(),
                rgb(theme::green()).into(),
                None,
                tone(theme::green(), 0.16),
            )
        } else {
            (
                icons::play_fill(),
                tone(theme::fg(), 0.22),
                None,
                tone(theme::fg(), 0.08),
            )
        };
        let button = div()
            .id("request-btn")
            .size(s.px(26.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(s.px(6.))
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .active(|style| style.bg(rgb(theme::bg_active())))
            })
            .on_click(cx.listener(Self::on_request_click))
            .child(icon.size(s.px(14.)).text_color(color));
        let button = match background {
            Some(background) => button.bg(background),
            None => button,
        };
        with_tooltip(button, tip)
    }
}
