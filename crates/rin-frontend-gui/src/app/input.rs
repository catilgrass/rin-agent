//! Queue input, editor, slash completion and attachment submission.

use super::context::{caret_scroll, exposed_share};
use super::*;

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
            || name.eq_ignore_ascii_case("quit")
            || name.eq_ignore_ascii_case("install-rin")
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
    if matches_query("quit") {
        candidates.push(SlashCandidate {
            label: "/quit".to_string(),
            detail: "Quit the frontend".to_string(),
        });
    }
    if matches_query("install-rin") {
        candidates.push(SlashCandidate {
            label: "/install-rin".to_string(),
            detail: "Install Rin for the current user".to_string(),
        });
    }
    candidates
}

/// First line prefix of an element body that injected one loaded skill.
pub(super) const SKILL_DETAILS_PREFIX: &str = "Skill: `";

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
    for reference in rin_core::attachment_refs(text) {
        let label = &text[reference.range.clone()];
        content = content.with_token(reference.range, InlineToken::new(reference.id, label))?;
    }
    Ok(content)
}

/// Replaces input text while keeping the cursor and selections attached to the same text.
///
/// `TextareaState::set_value` resets a multiline selection to the start, so this
/// interface maps every selection through the replaced region and restores scroll.
/// A cursor at the old end stays at the new end, and two texts without any shared
/// prefix or suffix place the cursor at the new end because nothing else can be inferred.
pub(super) fn update_input_text(
    state: &mut TextareaState,
    text: &str,
    window: &mut Window,
    cx: &mut Context<'_, TextareaState>,
) {
    let old = state.value().to_string();
    if old == text {
        if let Err(error) = state.set_tokens(queue_content(text), cx) {
            eprintln!("rin: queue token sync skipped: {error}");
        }
        return;
    }
    let selections = state.selections();
    let scroll = state.scroll_offset();
    let mapped: Vec<(std::ops::Range<usize>, bool)> = selections
        .into_iter()
        .map(|(range, reversed)| {
            let start = map_cursor_position(&old, text, range.start);
            let end = map_cursor_position(&old, text, range.end);
            (start.min(end)..start.max(end), reversed)
        })
        .collect();
    state.set_value(queue_content(text), window, cx);
    if mapped.is_empty() {
        state.set_selected_range(text.len()..text.len(), cx);
    } else {
        state.set_selections(mapped, cx);
    }
    state.set_scroll_offset(scroll, cx);
}

/// Maps one UTF-8 byte cursor offset from `old` text to `new` text.
pub(super) fn map_cursor_position(old: &str, new: &str, position: usize) -> usize {
    let old_len = old.len();
    let new_len = new.len();
    let position = position.min(old_len);
    if old == new {
        return position.min(new_len);
    }
    let prefix = common_prefix_bytes(old, new);
    let suffix = common_suffix_bytes(&old[prefix..], &new[prefix..]);
    if prefix == 0 && suffix == 0 && old_len > 0 && new_len > 0 {
        return new_len;
    }
    if position == old_len {
        return new_len;
    }
    let old_end = old_len - suffix;
    let new_end = new_len - suffix;
    if position <= prefix {
        return position.min(new_len);
    }
    if position >= old_end {
        return new_end + (position - old_end);
    }
    new_end.min(new_len)
}

fn common_prefix_bytes(old: &str, new: &str) -> usize {
    let mut prefix = 0;
    for (old_char, new_char) in old.chars().zip(new.chars()) {
        if old_char != new_char {
            break;
        }
        prefix += old_char.len_utf8();
    }
    prefix
}

fn common_suffix_bytes(old: &str, new: &str) -> usize {
    let mut suffix = 0;
    for (old_char, new_char) in old.chars().rev().zip(new.chars().rev()) {
        if old_char != new_char {
            break;
        }
        suffix += old_char.len_utf8();
    }
    suffix
}

pub(super) fn token_chip(context: &InlineTokenContext, cx: &App, s: Scale) -> AnyElement {
    let mono = theme::mono(cx);
    let id = context.token().id().as_ref();
    let keep = id == "keep";
    let attachment = !keep && id != "breakpoint";
    let selected = context.is_selected();
    let (fg, bg): (Hsla, Hsla) = if keep {
        (
            rgb(theme::amber()).into(),
            tone(theme::amber(), if selected { 0.22 } else { 0.1 }),
        )
    } else if attachment {
        (
            rgb(theme::green()).into(),
            tone(theme::green(), if selected { 0.22 } else { 0.1 }),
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

/// Returns whether a keystroke is the Ctrl+Shift+V paste-as-attachment gesture.
pub(super) fn is_paste_as_attachment_key(keystroke: &gpui::Keystroke) -> bool {
    let modifiers = &keystroke.modifiers;
    modifiers.control
        && modifiers.shift
        && !modifiers.alt
        && !modifiers.platform
        && keystroke.key.eq_ignore_ascii_case("v")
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
        window: &Window,
        event: &InputEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.slash.selected = 0;
                self.slash.dismissed = false;
                let text = input.read(cx).value().to_string();
                self.session.input.clone_from(&text);
                self.send_command(CommandBody::SetQueue { text: text.clone() }, cx);
                let content = queue_content(&text);
                if let Err(error) = input.update(cx, |state, cx| state.set_tokens(content, cx)) {
                    eprintln!("rin: queue token sync skipped: {error}");
                }
                self.refresh_tail_item(CONTEXT_INPUT_ITEM);
                self.follow_tail();
                cx.notify();
            }
            InputEvent::PressEnter { secondary, shift } => {
                if !secondary && !shift {
                    self.submit_input(window, cx);
                } else {
                    cx.notify();
                }
            }
            InputEvent::Blur => {
                self.slash.dismissed = true;
                cx.notify();
            }
            InputEvent::Focus => {
                self.slash.dismissed = false;
                cx.notify();
            }
        }
    }

    /// Turns a Ctrl+Shift+V paste over the input box into a text attachment.
    ///
    /// Queue text that contains `;;` would be split into segments by a plain
    /// paste; attaching keeps the text together in one CAS file, and sending a
    /// message that references its `@id` attaches the file to the request.
    pub(super) fn on_paste_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if !is_paste_as_attachment_key(&event.keystroke) {
            return false;
        }
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let mut attached = false;
        for entry in item.entries() {
            if let ClipboardEntry::String(text) = entry
                && !text.text().is_empty()
            {
                self.send_command(
                    CommandBody::AttachText {
                        text: text.text().clone(),
                    },
                    cx,
                );
                attached = true;
            }
        }
        if attached {
            return true;
        }
        self.paste_clipboard(&item, cx)
    }

    /// Inserts an `@id ` inline for each newly attached attachment at the caret.
    ///
    /// The editor's change event carries the new queue text to the backend, so
    /// the text and the attachment tokens stay in sync.
    pub(super) fn insert_attachment_refs(
        &self,
        ids: &[String],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        self.input.update(cx, |state, cx| {
            for id in ids {
                state.insert(format!("@{id} "), window, cx);
            }
        });
    }

    /// Remembers the input cursor and reveals the caret after it moves.
    ///
    /// The caret geometry the input stashes at prepaint is one frame behind a
    /// cursor move, so the reveal waits for the frame callback after the moved
    /// caret has been laid out.
    pub(super) fn track_input_cursor(&mut self, window: &mut Window, cx: &Context<'_, Self>) {
        let cursor = self.input.read(cx).cursor();
        if self.last_input_cursor == Some(cursor) {
            return;
        }
        self.last_input_cursor = Some(cursor);
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        cx.on_next_frame(window, |this, _window, cx| this.reveal_input_cursor(cx));
    }

    /// Scrolls the context just enough to bring the input caret line back in view.
    pub(super) fn reveal_input_cursor(&mut self, cx: &mut Context<'_, Self>) {
        let Some(geometry) = self.input.read(cx).prepaint_caret_geometry() else {
            return;
        };
        let viewport = self.context_list.viewport_bounds();
        let delta = caret_scroll(
            viewport,
            geometry.cursor_bounds(),
            geometry.line_height(),
            px(INPUT_CARET_MARGIN),
        );
        if delta == px(0.) {
            return;
        }
        let offset = self.context_scroll_offset() - delta;
        self.context_list
            .set_offset_from_scrollbar(gpui::point(px(0.), offset));
        // This scroll is manual as far as the follow share goes: keep the share
        // it leaves visible so the restore after the next growth holds it.
        if self.context_list.is_following_tail() {
            self.follow_share = Some(1.0);
        } else if let Some((viewport, input)) = self.input_box_bounds() {
            let share = exposed_share(viewport, input);
            self.follow_share = (share > 0.).then_some(share);
        }
        cx.notify();
    }

    /// Redraws the window after a caret-moving keystroke in the focused input box.
    ///
    /// A bare cursor move notifies only the input state, so without a refresh a
    /// cached view subtree could keep painting the caret at its old row.
    pub(super) fn on_caret_key(
        &self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) {
        if !self.input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let key = event.keystroke.key.to_lowercase();
        if matches!(
            key.as_str(),
            "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown"
        ) {
            window.refresh();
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
        if self.slash.dismissed || self.overlay != Overlay::None || self.install_prompt.is_some() {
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
        self.send_command(
            CommandBody::SetQueue {
                text: updated.clone(),
            },
            cx,
        );
        self.input.update(cx, |state, cx| {
            update_input_text(state, &updated, window, cx);
            state.set_selected_range(cursor..cursor, cx);
            state.focus(window, cx);
        });
        self.slash.selected = 0;
        self.slash.dismissed = true;
        self.refresh_tail_item(CONTEXT_INPUT_ITEM);
        cx.notify();
    }

    pub(super) fn on_sessions_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.overlay != Overlay::Sessions
            || self.install_prompt.is_some()
            || self.delete_confirm.is_some()
            || self.model_picker.is_open()
            || self.effort_menu.is_open()
        {
            return false;
        }
        if self.sessions_closing {
            return true;
        }
        let raw_key = event.keystroke.key.as_str();
        let key = raw_key.to_lowercase();
        if key == "escape" {
            self.close_overlay(window, cx);
            return true;
        }
        if self.sheet_form.is_some() || self.mcp_form.is_some() {
            return false;
        }
        if self
            .sessions_search
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            return matches!(key.as_str(), "enter" | "return");
        }
        if event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
            || event.keystroke.modifiers.platform
        {
            return false;
        }
        let text = event
            .keystroke
            .key_char
            .as_deref()
            .filter(|text| !text.is_empty())
            .or_else(|| (raw_key.chars().count() == 1).then_some(raw_key))
            .or_else(|| (key == "space").then_some(" "))
            .filter(|text| !text.chars().any(char::is_control));
        let Some(text) = text else {
            return false;
        };
        self.sessions_search.update(cx, |state, cx| {
            state.focus(window, cx);
            state.insert(text.to_string(), window, cx);
        });
        cx.notify();
        true
    }

    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let key = event.keystroke.key.to_lowercase();
        if self.install_prompt.is_some() {
            if key == "escape" {
                cx.stop_propagation();
                self.cancel_install_prompt(cx);
            }
            return;
        }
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
        if self.overlay == Overlay::Sessions && key == "escape" {
            cx.stop_propagation();
            self.close_overlay(window, cx);
            return;
        }
        if event.keystroke.modifiers.modified()
            || self.overlay != Overlay::Sessions
            || self.sheet_form.is_some()
            || self.mcp_form.is_some()
            || self
                .sessions_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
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

    pub(super) fn on_terminal_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        if modifiers.platform {
            return;
        }
        let input = if modifiers.control {
            let lower = key.to_ascii_lowercase();
            if lower.len() == 1 {
                let byte = lower.as_bytes()[0];
                if byte.is_ascii_lowercase() {
                    Some(char::from(byte - b'a' + 1).to_string())
                } else {
                    match byte {
                        b' ' => Some("\0".to_string()),
                        b'[' => Some("\x1b".to_string()),
                        b'\\' => Some("\x1c".to_string()),
                        b']' => Some("\x1d".to_string()),
                        b'_' => Some("\x1f".to_string()),
                        _ => None,
                    }
                }
            } else {
                (lower == "space").then(|| "\0".to_string())
            }
        } else if modifiers.alt {
            None
        } else {
            let sequence = match key {
                "enter" | "return" => Some("\r"),
                "tab" => Some("\t"),
                "escape" => Some("\x1b"),
                "backspace" => Some("\u{7f}"),
                "delete" => Some("\x1b[3~"),
                "up" => Some("\x1b[A"),
                "down" => Some("\x1b[B"),
                "right" => Some("\x1b[C"),
                "left" => Some("\x1b[D"),
                "home" => Some("\x1b[H"),
                "end" => Some("\x1b[F"),
                "pageup" => Some("\x1b[5~"),
                "pagedown" => Some("\x1b[6~"),
                "space" => Some(" "),
                _ => None,
            };
            sequence.map(str::to_string).or_else(|| {
                event
                    .keystroke
                    .key_char
                    .clone()
                    .filter(|text| !text.is_empty())
            })
        };
        if let Some(input) = input {
            cx.stop_propagation();
            self.send_command(CommandBody::TerminalInput { input }, cx);
        }
    }

    pub(super) fn on_cycle_lock(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let input_lock = match self.session.front.input_lock {
            InputLock::Open => InputLock::HalfOpen,
            InputLock::HalfOpen => InputLock::Closed,
            InputLock::Closed => InputLock::Open,
        };
        self.session.front.input_lock = input_lock;
        self.send_command(CommandBody::SetInputLock { input_lock }, cx);
        cx.notify();
    }

    pub(super) fn on_request_click(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.pending_question.is_some() {
            self.stop_stream(cx);
        } else {
            self.toggle_play(window, cx);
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
            for image in images {
                self.send_command(
                    CommandBody::AttachImage {
                        bytes: image.bytes().to_vec(),
                    },
                    cx,
                );
            }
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
        if self.is_local_backend() {
            for path in paths {
                self.send_command(CommandBody::AttachFile { path: path.clone() }, cx);
            }
            return;
        }
        for path in paths {
            match std::fs::read(path) {
                Ok(bytes) => {
                    let name = path.file_name().map_or_else(
                        || "upload".to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    );
                    self.send_command(CommandBody::AttachBytes { name, bytes }, cx);
                }
                Err(error) => {
                    self.show_error(format!("Cannot read `{}`: {error}", path.display()), cx);
                }
            }
        }
    }

    /// Returns the local file used to open or preview one attachment, when available.
    pub(super) fn local_attachment_path(&self, attachment: &Attachment) -> Option<PathBuf> {
        if self.is_local_backend() {
            return Some(PathBuf::from(&attachment.path));
        }
        self.preview.paths.get(&attachment.path).cloned()
    }

    /// Asks the backend for previews of image attachments not cached on this device yet.
    pub(super) fn request_missing_previews(&mut self, cx: &mut Context<'_, Self>) {
        if self.is_local_backend() {
            return;
        }
        let mut wanted = Vec::new();
        let attachments = self.pending_attachments.iter().chain(
            self.session
                .elements
                .iter()
                .flat_map(|element| element.attachments.iter()),
        );
        for attachment in attachments {
            if attachment.is_image()
                && !self.preview.paths.contains_key(&attachment.path)
                && !self.preview.pending.contains(&attachment.path)
                && !self.preview.failed.contains(&attachment.path)
            {
                wanted.push(attachment.path.clone());
            }
        }
        for path in wanted {
            self.preview.next = self.preview.next.wrapping_add(1).max(1);
            let request = self.preview.next;
            self.preview.pending.insert(path.clone());
            self.send_command(CommandBody::RequestAttachmentPreview { request, path }, cx);
        }
    }

    pub(super) fn remove_pending_attachment(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.send_command(CommandBody::RemoveAttachment { index }, cx);
        cx.notify();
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
        self.sync_context_rows();
        self.refresh_context_item(index);
        self.follow_tail();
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
                self.follow_tail();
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
                self.replace_context_body(index, text.clone());
                self.send_command(CommandBody::SetElementBody { index, body: text }, cx);
            }
        }
        self.follow_tail();
        cx.notify();
    }

    pub(super) fn cancel_edit(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(editor) = self.editing.take() {
            let EditTarget::Element(index) = editor.target;
            self.sync_context_rows();
            self.refresh_context_item(index);
            self.follow_tail();
            cx.notify();
        }
    }

    pub(super) fn submit_pending_answer(&mut self, _window: &Window, cx: &mut Context<'_, Self>) {
        let Some(answer) = self.answer_text(cx) else {
            return;
        };
        self.commit_edit(cx);
        self.clear_error(cx);
        self.send_command(CommandBody::AnswerQuestion { body: answer }, cx);
        self.selected_options.clear();
        cx.notify();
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
            column =
                column.child(self.render_pending_attachments(s, &self.pending_attachments, cx));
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
        let waiting_question = self.pending_question.is_some();
        let playing = self.live.is_some()
            || self.compact_stream.is_some()
            || self.is_retrying()
            || waiting_question;
        let can_request = !playing && self.conversation_len() > 0;
        let enabled = playing || can_request;
        let tip = if self.compact_stream.is_some() {
            "Pause compacting"
        } else if self.live.is_some() {
            "Pause the request"
        } else if self.is_retrying() {
            "Pause retrying"
        } else if waiting_question {
            "Pause waiting for the answer"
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
