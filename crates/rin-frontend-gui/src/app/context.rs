//! Context list rendering, fold state, preparing row and context mutations.

use super::input::SKILL_DETAILS_PREFIX;
use super::window::text_column_inset;
use super::*;

/// Most Markdown source bytes one chunk row holds before a block boundary splits it.
const CHUNK_TARGET_BYTES: usize = 4_000;
/// Most Markdown source lines one chunk row holds before a block boundary splits it.
const CHUNK_TARGET_LINES: usize = 80;

pub(super) fn context_list_for(row_count: usize) -> ListState {
    let list = ListState::new(row_count, ListAlignment::Bottom, px(CONTEXT_OVERDRAW));
    list.set_follow_mode(FollowMode::Tail);
    list
}

/// What one item of the virtualized context list renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContextRow {
    /// A whole element row with its gutter, fold title and body.
    Element(usize),
    /// The first row of an element whose expanded Markdown body is split.
    SplitHead(usize),
    /// A later Markdown chunk of a split element, aligned under its body.
    SplitBody { index: usize, chunk: usize },
    /// One of the fixed rows below the elements, by trailing slot.
    Trailing(usize),
}

impl ContextRow {
    const fn element_index(self) -> Option<usize> {
        match self {
            Self::Element(index) | Self::SplitHead(index) | Self::SplitBody { index, .. } => {
                Some(index)
            }
            Self::Trailing(_) => None,
        }
    }
}

/// Markdown source an expanded element renders in body rows.
///
/// Tool traces, questions, answers and user messages with attachments keep
/// their own row layout; everything else renders a plain Markdown body.
pub(super) fn markdown_source(element: &Element) -> Option<&str> {
    match element.kind {
        ElementKind::System
        | ElementKind::Skills
        | ElementKind::Mcp
        | ElementKind::Assistant
        | ElementKind::Thinking => Some(element.body.as_str()),
        ElementKind::User if element.attachments.is_empty() => Some(element.body.as_str()),
        ElementKind::Hint => Some(split_hint_body(&element.body).1),
        ElementKind::User
        | ElementKind::ToolCall
        | ElementKind::ToolResult
        | ElementKind::Question
        | ElementKind::Answer => None,
    }
}

/// Byte ranges of the independently rendered Markdown chunks of `source`.
///
/// A long body splits at blank lines outside fenced code blocks so every chunk
/// holds whole blocks and only the chunk rows near the viewport lay out each
/// frame. A body that fits one chunk keeps a single range.
pub(super) fn markdown_chunk_ranges(source: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    let mut lines = 0;
    let mut fence: Option<(char, usize)> = None;
    let mut pos = 0;
    for line in source.split_inclusive('\n') {
        let line_start = pos;
        pos += line.len();
        let trimmed = line.trim_start();
        if let Some((marker, length)) = fence {
            let rest = trimmed.trim_start_matches(marker);
            if trimmed.len() - rest.len() >= length && rest.trim().is_empty() {
                fence = None;
            }
        } else if let Some(open) = fence_open(trimmed) {
            fence = Some(open);
        }
        let blank = line.trim().is_empty();
        if blank
            && fence.is_none()
            && bytes > 0
            && (bytes >= CHUNK_TARGET_BYTES || lines >= CHUNK_TARGET_LINES)
        {
            ranges.push(start..line_start);
            start = pos;
            bytes = 0;
            lines = 0;
            continue;
        }
        bytes += line.len();
        lines += 1;
    }
    if start < source.len() {
        ranges.push(start..source.len());
    }
    if ranges.is_empty() {
        ranges.push(0..0);
    }
    ranges
}

/// Opening fence marker and run length when a line starts a fenced code block.
fn fence_open(trimmed: &str) -> Option<(char, usize)> {
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let length = trimmed.chars().take_while(|&ch| ch == marker).count();
    (length >= 3).then_some((marker, length))
}

/// Rows an element occupies for the given fold state and editor target.
fn rows_for(element: &Element, fold: FoldState) -> usize {
    if fold != FoldState::Expanded {
        return 1;
    }
    markdown_source(element).map_or(1, |source| markdown_chunk_ranges(source).len())
}

/// Virtualized list rows for a session and its fold and editing state.
pub(super) fn context_rows_for(
    session: &Session,
    folds: &HashMap<usize, FoldState>,
    editing: Option<usize>,
) -> Vec<ContextRow> {
    let mut rows = Vec::new();
    for (index, element) in session.elements.iter().enumerate() {
        let fold = folds
            .get(&index)
            .copied()
            .unwrap_or_else(|| default_fold(element));
        let count = if editing == Some(index) {
            1
        } else {
            rows_for(element, fold)
        };
        if count <= 1 {
            rows.push(ContextRow::Element(index));
        } else {
            rows.push(ContextRow::SplitHead(index));
            rows.extend((1..count).map(|chunk| ContextRow::SplitBody { index, chunk }));
        }
    }
    rows.extend((0..CONTEXT_TRAILING_ITEMS).map(ContextRow::Trailing));
    rows
}

/// Whether a skills element holds one loaded skill body rather than a skill index.
pub(super) fn is_skill_details(element: &Element) -> bool {
    element.kind == ElementKind::Skills && element.body.starts_with(SKILL_DETAILS_PREFIX)
}

pub(super) fn default_fold(element: &Element) -> FoldState {
    match element.kind {
        ElementKind::User | ElementKind::Assistant | ElementKind::Question => FoldState::Expanded,
        ElementKind::Thinking => FoldState::Half,
        ElementKind::ToolCall | ElementKind::ToolResult => {
            let (summary, _) = content::split_tool_body(&element.body);
            let name = summary.split_whitespace().next().unwrap_or_default();
            let terminal_result = name == "terminal" && element.kind == ElementKind::ToolResult;
            let expanded = terminal_result
                || summary.contains("FAILED")
                || summary.contains("cancelled")
                || summary.contains("denied");
            if expanded {
                FoldState::Expanded
            } else {
                FoldState::Collapsed
            }
        }
        _ => FoldState::Collapsed,
    }
}

pub(super) const fn preview_edge(kind: ElementKind) -> content::PreviewEnd {
    match kind {
        ElementKind::Thinking => content::PreviewEnd::Tail,
        _ => content::PreviewEnd::Head,
    }
}

/// Text of the error bar, including how many retries ran for a failed request.
pub(super) fn error_display(message: &str, retry: Option<&RequestRetry>) -> String {
    match retry {
        Some(retry) if retry.active => format!(
            "{message} (retrying {} of {})",
            retry.tried.saturating_add(1).min(retry.limit),
            retry.limit
        ),
        Some(retry) => format!("{message} (retried {} of {})", retry.tried, retry.limit),
        None => message.to_string(),
    }
}

/// Whether a half-folded preview holds enough text to fill its lines.
///
/// Locking the height once it fills keeps streaming text from resizing the
/// row as the tail window slides across line breaks.
pub(super) fn preview_fills_area(body: &str, text: &str) -> bool {
    let lines = body.lines().filter(|line| !line.trim().is_empty()).count();
    lines >= PREVIEW_LINES || text.chars().count() > PREVIEW_CHARS
}

pub(super) fn hint_title(body: &str) -> &str {
    let (title, _) = split_hint_body(body);
    if title.is_empty() { "Hint" } else { title }
}

/// Element index of the pinned header shown for the row at the viewport top.
pub(super) fn pinned_element_index(
    rows: &[ContextRow],
    item_ix: usize,
    offset_in_item: Pixels,
    header_pad: Pixels,
) -> Option<usize> {
    match *rows.get(item_ix)? {
        ContextRow::Element(index) | ContextRow::SplitHead(index) => {
            (offset_in_item > header_pad).then_some(index)
        }
        ContextRow::SplitBody { index, .. } => Some(index),
        ContextRow::Trailing(_) => None,
    }
}

pub(super) fn preparing_label(tool: &str) -> Option<String> {
    match tool {
        "edit_file" | "write_file" => Some("Preparing edit".to_string()),
        "terminal" => Some("Preparing command".to_string()),
        "read_file" => Some("Preparing read".to_string()),
        "search" => Some("Preparing search".to_string()),
        "queue_read" | "queue_write" => Some("Preparing queue update".to_string()),
        "question" => None,
        other => Some(format!("Preparing {other}")),
    }
}

pub(super) fn smooth_scroll_step(remaining: Pixels, elapsed: Duration) -> Pixels {
    if remaining == px(0.) || elapsed.is_zero() {
        return px(0.);
    }
    if remaining.abs() < px(SMOOTH_SCROLL_SNAP) {
        return remaining;
    }
    let seconds = elapsed.as_secs_f32().min(0.05);
    let decayed = remaining.as_f32() * (1.0 - (-seconds / SMOOTH_SCROLL_TAU).exp());
    px(decayed)
        .min(px(SMOOTH_SCROLL_MAX_STEP))
        .max(px(-SMOOTH_SCROLL_MAX_STEP))
}

/// Visible share of the input box inside the viewport.
pub(super) fn exposed_share(viewport: gpui::Bounds<Pixels>, input: gpui::Bounds<Pixels>) -> f32 {
    let height = input.size.height;
    if height <= px(0.) {
        return 0.;
    }
    let visible =
        (input.bottom().min(viewport.bottom()) - input.top().max(viewport.top())).max(px(0.));
    (visible / height).clamp(0., 1.)
}

/// Scroll distance that restores `share` of the input box in the viewport.
///
/// Positive values scroll toward the end of the list. A zero value means the
/// input box already shows that share. With a full share the list only scrolls
/// down, so an input box fully visible above the bottom edge stays put.
///
/// A partial share locates the visible part only while one of the box's edges
/// sits inside the viewport: the visible strip then runs from the box's top to
/// the viewport bottom, or from the viewport top to the box's bottom. A box
/// taller than the viewport covers it completely, and the viewport height caps
/// the visible share without saying where the box sits, so restoring that
/// share would yank the box to its top edge.
pub(super) fn share_scroll(
    viewport: gpui::Bounds<Pixels>,
    input: gpui::Bounds<Pixels>,
    share: f32,
) -> Pixels {
    let height = input.size.height;
    if height <= px(0.) {
        return px(0.);
    }
    let scroll = if share >= 1.0 {
        (input.bottom() - viewport.bottom()).max(px(0.))
    } else if input.top() >= viewport.top() {
        let visible = viewport.bottom() - input.top();
        share * height - visible
    } else if input.bottom() <= viewport.bottom() {
        let visible = input.bottom() - viewport.top();
        visible - share * height
    } else {
        return px(0.);
    };
    if scroll.abs() < px(FOLLOW_SHARE_SLACK) {
        px(0.)
    } else {
        scroll
    }
}

/// Scroll distance that brings the input caret line back into the viewport.
///
/// The caret bounds cover one line's glyphs; the line itself spans
/// `line_height` around them, and `margin` keeps the line clear of the
/// viewport edge. Positive values scroll toward the end of the list, zero
/// means the caret line is already in view.
pub(super) fn caret_scroll(
    viewport: gpui::Bounds<Pixels>,
    caret: gpui::Bounds<Pixels>,
    line_height: Pixels,
    margin: Pixels,
) -> Pixels {
    let padding = ((line_height - caret.size.height) / 2.).max(px(0.));
    let line_top = caret.top() - padding;
    let line_bottom = line_top + line_height;
    if line_top - margin < viewport.top() {
        line_top - margin - viewport.top()
    } else if line_bottom + margin > viewport.bottom() {
        line_bottom + margin - viewport.bottom()
    } else {
        px(0.)
    }
}

impl RinView {
    pub(super) fn queue_smooth_scroll(&mut self, distance: Pixels, cx: &mut Context<'_, Self>) {
        if distance == px(0.) {
            return;
        }
        if distance > px(0.) && self.context_list.is_following_tail() {
            return;
        }
        if self.smooth_scroll.remaining == px(0.) {
            self.smooth_scroll.last_tick = Some(Instant::now());
        }
        self.smooth_scroll.remaining += distance;
        if self.smooth_scroll.remaining == px(0.) {
            self.smooth_scroll.last_tick = None;
        }
        cx.notify();
        if !self.smooth_scroll.running && self.smooth_scroll.remaining != px(0.) {
            self.smooth_scroll.running = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(SMOOTH_SCROLL_TICK).await;
                    let Ok(active) = this.update(cx, |this, cx| {
                        if this.advance_smooth_scroll() {
                            cx.notify();
                        }
                        if this.smooth_scroll_active() {
                            true
                        } else {
                            this.smooth_scroll.running = false;
                            false
                        }
                    }) else {
                        break;
                    };
                    if !active {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    pub(super) fn advance_smooth_scroll(&mut self) -> bool {
        let remaining = self.smooth_scroll.remaining;
        if remaining == px(0.) {
            self.smooth_scroll.last_tick = None;
            return false;
        }
        let now = Instant::now();
        let Some(last_tick) = self.smooth_scroll.last_tick else {
            self.smooth_scroll.last_tick = Some(now);
            return false;
        };
        let elapsed = now.saturating_duration_since(last_tick);
        self.smooth_scroll.last_tick = Some(now);
        let mut step = smooth_scroll_step(remaining, elapsed);
        if step == px(0.) {
            return false;
        }
        let before = self.context_scroll_offset();
        let max = self.context_list.max_offset_for_scrollbar().y;
        // The list re-engages tail following within one pixel of the bottom, so a
        // smaller upward step would simply snap back.
        if step < px(0.) && before + max < px(1.0) && step > px(-SMOOTH_SCROLL_TAIL_GUARD) {
            step = px(-SMOOTH_SCROLL_TAIL_GUARD);
        }
        self.context_list
            .set_offset_from_scrollbar(gpui::point(px(0.), before - step));
        let after = self.context_scroll_offset();
        if after < before {
            self.title_bar.hidden = false;
        } else if after > before {
            self.title_bar.hidden = true;
        }
        self.title_bar.last_offset = Some(after);
        let moved = after != before;
        let reached_edge = after == before
            || (step < px(0.) && after >= px(0.))
            || (step > px(0.) && after + max <= px(0.));
        if reached_edge {
            self.smooth_scroll.remaining = px(0.);
            self.smooth_scroll.last_tick = None;
            return moved;
        }
        self.smooth_scroll.remaining -= step;
        if (step < px(0.) && self.smooth_scroll.remaining > px(0.))
            || (step > px(0.) && self.smooth_scroll.remaining < px(0.))
        {
            self.smooth_scroll.remaining = px(0.);
        }
        if self.smooth_scroll.remaining.abs() < px(SMOOTH_SCROLL_SNAP) {
            self.smooth_scroll.remaining = px(0.);
            self.smooth_scroll.last_tick = None;
        }
        moved
    }

    /// Pixel offset of the viewport top from the content start.
    ///
    /// A bottom-aligned list pinned to the tail reports the item count as its
    /// logical top, so that sentinel resolves through the maximum offset
    /// instead of the content height.
    pub(super) fn context_scroll_offset(&self) -> Pixels {
        let logical = self.context_list.logical_scroll_top();
        if logical.item_ix >= self.context_list.item_count() {
            px(0.) - self.context_list.max_offset_for_scrollbar().y
        } else {
            self.context_list.scroll_px_offset_for_scrollbar().y
        }
    }

    pub(super) fn smooth_scroll_active(&self) -> bool {
        self.smooth_scroll.remaining != px(0.)
    }

    /// Pins the tail to the bottom after a change while the tail is followed.
    pub(super) fn follow_tail(&self) {
        if self.context_list.is_following_tail() {
            self.context_list.scroll_to_end();
        }
    }

    /// Keeps the follow share in sync with the last layout.
    ///
    /// While following is partial, the frame after this one restores the share
    /// of the input box after content growth, so growth scrolls the view down
    /// instead of pushing the input box out of view.
    pub(super) fn sync_follow_state(&mut self, window: &mut Window, cx: &Context<'_, Self>) {
        if self.context_list.is_following_tail() {
            self.follow_share = Some(1.0);
            return;
        }
        if self.follow_share.is_some()
            || self.smooth_scroll_active()
            || self.context_list.is_scrollbar_dragging()
        {
            cx.on_next_frame(window, |this, _window, cx| this.sync_follow_share(cx));
        }
    }

    /// Records the share the user scrolled to, or restores the recorded share
    /// after content growth.
    pub(super) fn sync_follow_share(&mut self, cx: &mut Context<'_, Self>) {
        if self.context_list.is_scrollbar_dragging() {
            let offset = self.context_scroll_offset();
            if let Some(previous) = self.title_bar.last_offset {
                let was_hidden = self.title_bar.hidden;
                if offset < previous - px(0.5) {
                    self.title_bar.hidden = false;
                } else if offset > previous + px(0.5) {
                    self.title_bar.hidden = true;
                }
                if was_hidden != self.title_bar.hidden {
                    cx.notify();
                }
            }
            self.title_bar.last_offset = Some(offset);
        }
        if self.context_list.is_following_tail() {
            self.follow_share = Some(1.0);
            return;
        }
        let Some((viewport, input)) = self.input_box_bounds() else {
            return;
        };
        if self.smooth_scroll_active() || self.context_list.is_scrollbar_dragging() {
            let share = exposed_share(viewport, input);
            self.follow_share = (share > 0.).then_some(share);
            return;
        }
        let Some(share) = self.follow_share else {
            return;
        };
        let delta = share_scroll(viewport, input, share);
        if delta == px(0.) {
            return;
        }
        let offset = self.context_scroll_offset() - delta;
        self.context_list
            .set_offset_from_scrollbar(gpui::point(px(0.), offset));
        cx.notify();
    }

    pub(super) fn input_box_bounds(&self) -> Option<(gpui::Bounds<Pixels>, gpui::Bounds<Pixels>)> {
        let viewport = self.context_list.viewport_bounds();
        if viewport.size.width <= px(0.) || viewport.size.height <= px(0.) {
            return None;
        }
        let index = self.element_rows_before(self.session.elements.len()) + CONTEXT_INPUT_ITEM;
        let input = self.context_list.bounds_for_item(index)?;
        Some((viewport, input))
    }

    pub(super) fn smooth_scroll_canvas(cx: &Context<'_, Self>) -> AnyElement {
        let view = cx.entity();
        canvas(
            |bounds, window, _cx| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
            move |_, hitbox_id, window, _cx| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || event.modifiers.control {
                        return;
                    }
                    if !hitbox_id.should_handle_scroll(window) {
                        return;
                    }
                    let delta = event.delta.pixel_delta(px(20.));
                    if delta.y == px(0.) {
                        return;
                    }
                    view.update(cx, |this, cx| {
                        this.queue_smooth_scroll(px(0.) - delta.y, cx);
                    });
                    cx.stop_propagation();
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .into_any_element()
    }

    pub(super) fn render_context(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let inset = text_column_inset(
            window.viewport_size().width.as_f32(),
            self.text_width_percent,
        );
        let left_handle =
            self.render_resize_handle("width-handle-left", ResizeSide::Left, inset, cx);
        let right_handle =
            self.render_resize_handle("width-handle-right", ResizeSide::Right, inset, cx);
        let hidden = self.title_bar.collapsed();
        let title_margin = if hidden {
            px(0.)
        } else {
            s.px(TITLE_BAR_HEIGHT)
        };
        let pinned = self.render_pinned_header(window, &mono, inset, title_margin, cx);
        let container = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(Self::smooth_scroll_canvas(cx))
            .child(
                div()
                    .id("context")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pl(inset)
                    .pr(inset)
                    .on_drop(cx.listener(|this, drag: &DirectoryDrag, _window, cx| {
                        this.on_add_project(&drag.path, cx);
                    }))
                    .drag_over::<DirectoryDrag>(|style, _drag, _window, _cx| {
                        style.bg(tone(theme::accent(), 0.04))
                    })
                    .on_drop(cx.listener(|this, drag: &McpDrag, _window, cx| {
                        this.on_add_mcp(&drag.name, cx);
                    }))
                    .drag_over::<McpDrag>(|style, _drag, _window, _cx| {
                        style.bg(tone(theme::accent(), 0.04))
                    })
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(
                                gpui::list(
                                    self.context_list.clone(),
                                    cx.processor(Self::render_context_item),
                                )
                                .flex_1()
                                .min_h_0()
                                .w_full(),
                            ),
                    )
                    .vertical_scrollbar(&self.context_list),
            )
            .when_some(pinned, gpui::ParentElement::child)
            .child(left_handle)
            .child(right_handle)
            .child(Self::resize_drag_canvas(cx, inset, self.zoom));
        container
            .with_spring(
                "context-title-margin",
                gpui::SpringAnimation::new(gpui::SpringConfig::new(
                    TITLE_SPRING_STIFFNESS,
                    TITLE_SPRING_DAMPING,
                    1.0,
                ))
                .to(title_margin),
                move |this, margin: Pixels| this.mt(margin),
            )
            .into_any_element()
    }

    pub(super) fn on_jump_click(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.follow_share = Some(1.0);
        self.context_list.scroll_to_end();
        cx.notify();
    }

    pub(super) fn on_request_delete(
        &mut self,
        target: DeleteTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.live.is_some() {
            return;
        }
        self.commit_edit(cx);
        self.delete_confirm = Some(target);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn cancel_delete(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.delete_confirm.take().is_some() {
            self.input.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }
    }

    pub(super) fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(target) = self.delete_confirm.take() else {
            return;
        };
        match target {
            DeleteTarget::Element(index) => {
                if index >= self.session.elements.len() {
                    return;
                }
                if self
                    .pending_question
                    .as_ref()
                    .is_some_and(|pending| index <= pending.element)
                {
                    self.pending_question = None;
                    self.selected_options.clear();
                }
                self.send_command(CommandBody::DeleteElement { index }, cx);
            }
        }
        self.editing = None;
        self.input.update(cx, |state, cx| state.focus(window, cx));
        self.follow_tail();
        cx.notify();
    }

    /// Element index the inline editor targets, when it edits a context element.
    fn editing_element(&self) -> Option<usize> {
        self.editing.as_ref().map(|editor| match editor.target {
            EditTarget::Element(index) => index,
        })
    }

    /// Rows matching the current session, folds and editor state.
    pub(super) fn context_rows(&self) -> Vec<ContextRow> {
        context_rows_for(&self.session, &self.folds, self.editing_element())
    }

    /// Rows of the elements before `end`, excluding the trailing controls.
    fn element_rows_before(&self, end: usize) -> usize {
        let editing = self.editing_element();
        self.session
            .elements
            .iter()
            .take(end)
            .enumerate()
            .map(|(index, element)| {
                if editing == Some(index) {
                    1
                } else {
                    rows_for(element, self.fold_state(index, element))
                }
            })
            .sum()
    }

    /// Rows the element at `index` occupies, or zero when it is absent.
    fn element_rows_for_index(&self, index: usize) -> usize {
        let Some(element) = self.session.elements.get(index) else {
            return 0;
        };
        if self.editing_element() == Some(index) {
            return 1;
        }
        rows_for(element, self.fold_state(index, element))
    }

    /// Splices the list rows to match the current element row counts.
    ///
    /// Elements are matched by index so a fold, editor or body change only
    /// replaces that element's rows; a changed element count resets the element
    /// range as a fallback.
    pub(super) fn sync_context_rows(&mut self) {
        let rows = self.context_rows();
        if rows == self.context_rows {
            return;
        }
        let old = std::mem::replace(&mut self.context_rows, rows);
        let old_elements = old
            .iter()
            .filter_map(|row| row.element_index())
            .max()
            .map_or(0, |index| index + 1);
        if old_elements != self.session.elements.len() {
            let old_count = old
                .len()
                .saturating_sub(CONTEXT_TRAILING_ITEMS)
                .min(self.context_list.item_count());
            let new_count = self
                .context_rows
                .len()
                .saturating_sub(CONTEXT_TRAILING_ITEMS);
            self.context_list.splice(0..old_count, new_count);
            return;
        }
        let mut old_cursor = 0;
        let mut new_cursor = 0;
        let mut list_cursor = 0;
        for index in 0..self.session.elements.len() {
            let old_count = old[old_cursor..]
                .iter()
                .take_while(|row| row.element_index() == Some(index))
                .count();
            let new_count = self.context_rows[new_cursor..]
                .iter()
                .take_while(|row| row.element_index() == Some(index))
                .count();
            if old_count != new_count {
                self.context_list
                    .splice(list_cursor..list_cursor + old_count, new_count);
            }
            old_cursor += old_count;
            new_cursor += new_count;
            list_cursor += new_count;
        }
    }

    pub(super) fn set_session(&mut self, session: Session) {
        self.session = session;
        self.model_picker = MenuState::Closed;
        self.effort_menu = MenuState::Closed;
        self.slash.dismissed = false;
        let rows = self.context_rows();
        self.context_list.reset(rows.len());
        self.context_rows = rows;
        self.context_list.set_follow_mode(FollowMode::Tail);
    }

    pub(super) fn refresh_context_item(&self, index: usize) {
        let start = self.element_rows_before(index);
        let end = start + self.element_rows_for_index(index);
        self.refresh_context_rows(start..end);
    }

    pub(super) fn refresh_tail_item(&self, slot: usize) {
        let row = self.element_rows_before(self.session.elements.len()) + slot;
        self.refresh_context_rows(row..row + 1);
    }

    fn refresh_context_rows(&self, range: Range<usize>) {
        let end = range.end.min(self.context_list.item_count());
        if range.start < end {
            self.context_list.remeasure_items(range.start..end);
        }
    }

    pub(super) fn insert_context_element(&mut self, index: usize, element: Element) {
        let index = index.min(self.session.elements.len());
        let row = self.element_rows_before(index);
        let count = rows_for(&element, default_fold(&element));
        self.session.elements.insert(index, element);
        self.context_list.splice(row..row, count);
        self.context_rows = self.context_rows();
    }

    pub(super) fn remove_context_element(&mut self, index: usize) -> Option<Element> {
        if index >= self.session.elements.len() {
            return None;
        }
        let row = self.element_rows_before(index);
        let count = self.element_rows_for_index(index);
        self.context_list.splice(row..row + count, 0);
        let removed = self.session.elements.remove(index);
        self.context_rows = self.context_rows();
        Some(removed)
    }

    pub(super) fn replace_context_body(&mut self, index: usize, body: String) {
        let Some(element) = self.session.elements.get_mut(index) else {
            return;
        };
        element.body = body;
        self.sync_context_rows();
        self.refresh_context_item(index);
    }

    pub(super) fn clear_pending_confirm(&mut self) {
        if self.pending_confirm.take().is_some() {
            self.refresh_tail_item(CONTEXT_CONFIRM_ITEM);
        }
    }

    pub(super) fn fold_state(&self, index: usize, element: &Element) -> FoldState {
        self.folds
            .get(&index)
            .copied()
            .unwrap_or_else(|| default_fold(element))
    }

    pub(super) fn cycle_fold(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(element) = self.session.elements.get(index) else {
            return;
        };
        let next = self.fold_state(index, element).next();
        self.folds.insert(index, next);
        self.sync_context_rows();
        self.refresh_context_item(index);
        self.follow_tail();
        cx.notify();
    }

    /// Text of the transient preparing hint shown above the tail divider.
    pub(super) fn preparing_status(&self) -> Option<String> {
        if self.compact_stream.is_some() {
            return Some("Compacting context".to_string());
        }
        let tool = self.live.as_ref()?.preparing.as_deref()?;
        preparing_label(tool)
    }

    pub(super) fn render_context_item(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let Some(row) = self.context_rows.get(index).copied() else {
            return div().into_any_element();
        };
        match row {
            ContextRow::Element(element_index) => {
                self.session.elements.get(element_index).map_or_else(
                    || div().into_any_element(),
                    |element| self.render_element(&mono, element_index, element, None, cx),
                )
            }
            ContextRow::SplitHead(element_index) => {
                self.session.elements.get(element_index).map_or_else(
                    || div().into_any_element(),
                    |element| self.render_element(&mono, element_index, element, Some(0), cx),
                )
            }
            ContextRow::SplitBody { index, chunk } => self.render_element_chunk(index, chunk),
            ContextRow::Trailing(slot) => match slot {
                CONTEXT_TAIL_ITEM => Self::request_tail(Scale(self.zoom), self.preparing_status()),
                CONTEXT_ERROR_ITEM => self.render_error(cx),
                CONTEXT_CONFIRM_ITEM => self.render_confirm_bar(&mono, cx),
                CONTEXT_INPUT_ITEM => self.render_input_box(window, cx),
                CONTEXT_ASSISTANT_ITEM => self.render_assistant_config(cx),
                _ => div().into_any_element(),
            },
        }
    }

    pub(super) fn render_pinned_header(
        &self,
        window: &Window,
        mono: &SharedString,
        inset: Pixels,
        title_margin: Pixels,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let s = Scale(self.zoom);
        let offset = self.context_list.logical_scroll_top();
        let index = pinned_element_index(
            &self.context_rows,
            offset.item_ix,
            offset.offset_in_item,
            s.px(8.),
        )?;
        let element = self.session.elements.get(index)?;
        let editing = self
            .editing
            .as_ref()
            .is_some_and(|editor| editor.target == EditTarget::Element(index));
        if editing {
            return None;
        }
        let fold = self.fold_state(index, element);
        let is_tool = matches!(
            element.kind,
            ElementKind::ToolCall | ElementKind::ToolResult
        );
        let content = if is_tool {
            self.tool_header(mono, index, element, fold, ("pinned-fold", index), cx)
        } else {
            let label = Self::element_title(element);
            Self::fold_title(
                s,
                index,
                &label,
                fold,
                element.timing.and_then(|timing| timing.since_ms),
                ("pinned-fold-head", index),
                cx,
            )
        };
        let viewport = window.viewport_size();
        let mut header = div()
            .id("pinned-header")
            .absolute()
            .top_0()
            .left(inset)
            .right(inset)
            .flex()
            .flex_col()
            .py(s.px(6.))
            .pl(s.px(38.))
            .pr(s.px(16.))
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(theme::line()))
            .block_mouse_except_scroll();
        if let Some(image) = self.background.current.clone() {
            header = header.child(
                div()
                    .absolute()
                    .top(px(0.) - title_margin)
                    .left(px(0.) - inset)
                    .w(viewport.width)
                    .h(viewport.height)
                    .bg(rgb(theme::bg_editor()))
                    .child(
                        img(image)
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Cover)
                            .opacity(self.appearance.background_opacity),
                    ),
            );
        } else {
            header = header.bg(rgb(theme::bg_editor()));
        }
        Some(header.child(content).into_any_element())
    }

    pub(super) fn render_element(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        chunk: Option<usize>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let row_id = view_id("el", index, 0);
        let editing = self
            .editing
            .as_ref()
            .is_some_and(|editor| editor.target == EditTarget::Element(index));
        let icon = Self::element_icon(element.kind);
        let label = Self::element_title(element);
        let fold = self.fold_state(index, element);
        let is_tool = matches!(
            element.kind,
            ElementKind::ToolCall | ElementKind::ToolResult
        );
        let body = match chunk {
            Some(chunk) => self.markdown_chunk_body(s, index, element, &label, chunk, cx),
            None if editing => self.render_editor(s, is_tool, cx),
            None if is_tool => self.element_body(mono, index, element, fold, cx),
            None => self.folded_body(mono, index, element, &label, fold, cx),
        };
        let target = DeleteTarget::Element(index);
        let tip = SharedString::from(format!("{label}: {}. Click to fold.", fold.name()));
        let gutter = Self::gutter_icon(s, ("gutter", index), icon, tip)
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.cycle_fold(index, cx);
            }))
            .into_any_element();
        let actions = if self.live.is_none() {
            vec![
                Self::fork_action_button(s, view_id("fork", index, 0), row_id.clone(), index, cx),
                Self::edit_action_button(
                    s,
                    view_id("edit", index, 0),
                    row_id.clone(),
                    EditTarget::Element(index),
                    editing,
                    cx,
                ),
                Self::delete_action_button(
                    s,
                    view_id("delete", index, 0),
                    row_id.clone(),
                    target,
                    self.delete_confirm == Some(target),
                    cx,
                ),
            ]
        } else {
            Vec::new()
        };
        let popup = (self.delete_confirm == Some(target)).then(|| Self::delete_popup(s, cx));
        Self::element_row(s, row_id, gutter, actions, body, None, popup)
    }

    /// Source slice and live-stream fade of one Markdown chunk of an element.
    fn chunk_text<'a>(&self, index: usize, element: &'a Element, chunk: usize) -> (&'a str, bool) {
        let Some(source) = markdown_source(element) else {
            return ("", false);
        };
        let ranges = markdown_chunk_ranges(source);
        let Some(range) = ranges.get(chunk) else {
            return ("", false);
        };
        let (thinking_fade, assistant_fade) = self.live_fades(index);
        let fade = chunk + 1 == ranges.len()
            && match element.kind {
                ElementKind::Thinking => thinking_fade,
                ElementKind::Assistant => assistant_fade,
                _ => false,
            };
        (&source[range.clone()], fade)
    }

    /// Body of a split element's head row: fold title and first Markdown chunk.
    fn markdown_chunk_body(
        &self,
        s: Scale,
        index: usize,
        element: &Element,
        label: &str,
        chunk: usize,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let title = Self::fold_title(
            s,
            index,
            label,
            FoldState::Expanded,
            element.timing.and_then(|timing| timing.since_ms),
            ("fold-head", index),
            cx,
        );
        let (text, fade) = self.chunk_text(index, element, chunk);
        let md = self.markdown(view_id("md", index, chunk), text, fade);
        let body = match element.kind {
            ElementKind::Thinking => div().opacity(0.78).italic().child(md).into_any_element(),
            _ => md,
        };
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(title)
            .child(body)
            .into_any_element()
    }

    /// Continuation row of a split element, aligned under the body column.
    pub(super) fn render_element_chunk(&self, index: usize, chunk: usize) -> AnyElement {
        let s = Scale(self.zoom);
        let Some(element) = self.session.elements.get(index) else {
            return div().into_any_element();
        };
        let (text, fade) = self.chunk_text(index, element, chunk);
        let md = self.markdown(view_id("md", index, chunk), text, fade);
        let body = match element.kind {
            ElementKind::Thinking => div().opacity(0.78).italic().child(md).into_any_element(),
            _ => md,
        };
        let row = div()
            .flex()
            .flex_row()
            .items_start()
            .gap(s.px(4.))
            .flex_none()
            .w_full()
            .pb(s.px(8.))
            .pl(s.px(6.))
            .pr(s.px(16.))
            .hover(|style| style.bg(theme::row_hover()))
            .child(div().flex_none().w(s.px(28.)))
            .child(div().flex().flex_col().flex_1().min_w_0().child(body));
        row.when(self.live.is_none(), |row| {
            row.child(div().flex_none().w(s.px(ROW_ACTIONS_WIDTH)).pt(s.px(1.)))
        })
        .into_any_element()
    }

    pub(super) fn element_body(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        fold: FoldState,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let (thinking_fade, assistant_fade) = self.live_fades(index);
        let md = |slot: usize, text: &str, fade: bool| {
            self.markdown(view_id("md", index, slot), text, fade)
        };
        match element.kind {
            ElementKind::System | ElementKind::Skills | ElementKind::Mcp => {
                md(0, &element.body, false)
            }
            ElementKind::User => {
                let mut body = vec![md(0, &element.body, false)];
                if !element.attachments.is_empty() {
                    body.push(self.attachment_row(s, index, &element.attachments, cx));
                }
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .children(body)
                    .into_any_element()
            }
            ElementKind::Thinking => div()
                .opacity(0.78)
                .italic()
                .child(md(0, &element.body, thinking_fade))
                .into_any_element(),
            ElementKind::Hint => {
                let (_, detail) = split_hint_body(&element.body);
                md(0, detail, false)
            }
            ElementKind::Assistant => md(0, &element.body, assistant_fade),
            ElementKind::ToolCall | ElementKind::ToolResult => {
                self.tool_body(mono, index, element, fold, cx)
            }
            ElementKind::Question => self.question_body(index, &element.body, cx),
            ElementKind::Answer => {
                let mut body = vec![Self::answer_body(s, &element.body)];
                if !element.attachments.is_empty() {
                    body.push(self.attachment_row(s, index, &element.attachments, cx));
                }
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .children(body)
                    .into_any_element()
            }
        }
    }

    pub(super) fn folded_body(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        label: &str,
        fold: FoldState,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let title = Self::fold_title(
            s,
            index,
            label,
            fold,
            element.timing.and_then(|timing| timing.since_ms),
            ("fold-head", index),
            cx,
        );
        let mut container = div().flex().flex_col().w_full().child(title);
        match fold {
            FoldState::Collapsed => {}
            FoldState::Half => {
                let preview_body = if element.kind == ElementKind::Hint {
                    split_hint_body(&element.body).1
                } else {
                    element.body.as_str()
                };
                let text = content::preview(
                    preview_body,
                    preview_edge(element.kind),
                    PREVIEW_LINES,
                    PREVIEW_CHARS,
                );
                if !text.is_empty() {
                    let preview = div()
                        .mt(s.px(4.))
                        .w_full()
                        .overflow_hidden()
                        .line_clamp(PREVIEW_LINES)
                        .text_ellipsis()
                        .text_size(s.px(PREVIEW_TEXT_SIZE))
                        .line_height(s.px(PREVIEW_LINE_HEIGHT))
                        .text_color(tone(theme::fg(), 0.58));
                    // A filled preview keeps a fixed height so streaming text
                    // reflow does not resize the row on every delta.
                    let preview = if preview_fills_area(preview_body, &text) {
                        preview.h(s.px(PREVIEW_HEIGHT))
                    } else {
                        preview
                    };
                    container = container.child(preview.child(text));
                }
            }
            FoldState::Expanded => {
                container = container.child(self.element_body(mono, index, element, fold, cx));
            }
        }
        container.into_any_element()
    }

    pub(super) fn fold_title(
        s: Scale,
        index: usize,
        label: &str,
        fold: FoldState,
        since_ms: Option<u64>,
        id: impl Into<ElementId>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let caret = if fold == FoldState::Collapsed {
            icons::caret_right()
        } else {
            icons::caret_down()
        };
        let mono = theme::mono(cx);
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .w_full()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.cycle_fold(index, cx);
            }))
            .child(caret.size(s.px(9.)).text_color(tone(theme::fg(), 0.45)))
            .child(
                div()
                    .text_size(s.px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tone(theme::fg(), 0.6))
                    .child(label.to_owned()),
            )
            .when_some(since_ms, |row, since_ms| {
                row.child(div().flex_1())
                    .child(Self::timing_label(s, &mono, since_ms))
            })
            .into_any_element()
    }

    pub(super) fn timing_label(s: Scale, mono: &SharedString, since_ms: u64) -> AnyElement {
        div()
            .flex_none()
            .font_family(mono.clone())
            .text_size(s.px(10.5))
            .text_color(tone(theme::fg(), 0.5))
            .child(format_since_ms(since_ms))
            .into_any_element()
    }

    pub(super) fn element_icon(kind: ElementKind) -> Svg {
        match kind {
            ElementKind::System => icons::gear_six(),
            ElementKind::Skills => icons::books(),
            ElementKind::Mcp => icons::hard_drives(),
            ElementKind::User => icons::user(),
            ElementKind::Assistant => icons::sparkle(),
            ElementKind::Thinking => icons::brain(),
            ElementKind::ToolCall => icons::wrench(),
            ElementKind::ToolResult => icons::file_text(),
            ElementKind::Question => icons::question(),
            ElementKind::Answer => icons::check_square(),
            ElementKind::Hint => icons::info(),
        }
    }

    /// Title shown on an element row and its pinned header.
    pub(super) fn element_title(element: &Element) -> String {
        if element.kind == ElementKind::Hint {
            hint_title(&element.body).to_owned()
        } else {
            Self::element_label(element).to_owned()
        }
    }

    /// Label of an element row, naming a loaded skill body apart from the index.
    pub(super) fn element_label(element: &Element) -> &'static str {
        if is_skill_details(element) {
            return "Skill details";
        }
        Self::kind_label(element.kind)
    }

    const fn kind_label(kind: ElementKind) -> &'static str {
        match kind {
            ElementKind::System => "System prompt",
            ElementKind::Skills => "Skill index",
            ElementKind::Mcp => "MCP usage",
            ElementKind::User => "User",
            ElementKind::Assistant => "Assistant",
            ElementKind::Thinking => "Thinking",
            ElementKind::ToolCall => "Tool call",
            ElementKind::ToolResult => "Tool result",
            ElementKind::Question => "Question",
            ElementKind::Answer => "Answer",
            ElementKind::Hint => "Hint",
        }
    }

    pub(super) fn request_tail(s: Scale, status: Option<String>) -> AnyElement {
        let divider = div()
            .group("req-tail")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .w_full()
            .child(div().flex_1().h(px(1.)).bg(rgb(theme::line())))
            .child(
                icons::plugs_connected()
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.4))
                    .group_hover("req-tail", |style| style.text_color(tone(theme::fg(), 0.9))),
            )
            .child(div().flex_1().h(px(1.)).bg(rgb(theme::line())))
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom_full()
                    .mb(s.px(2.))
                    .p(s.px(6.))
                    .px(s.px(8.))
                    .rounded(s.px(4.))
                    .bg(rgb(theme::bg_raised()))
                    .border_1()
                    .border_color(rgb(theme::line_strong()))
                    .shadow_lg()
                    .text_size(s.px(11.5))
                    .text_color(rgb(theme::fg_dim()))
                    .opacity(0.)
                    .group_hover("req-tail", |style| style.opacity(1.))
                    .child(sample::TAIL_NOTE),
            );
        div()
            .id("req-tail")
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .pt(s.px(10.))
            .pb(s.px(6.))
            .pl(s.px(6.))
            .pr(s.px(16.))
            .when_some(status, |tail, text| {
                tail.child(div().mb(s.px(6.)).child(Self::preparing_row(s, &text)))
            })
            .child(divider)
            .into_any_element()
    }

    /// Builds the collapsed-row preparing hint shown above the tail divider.
    pub(super) fn preparing_row(s: Scale, text: &str) -> AnyElement {
        let spinner = icons::circle_notch()
            .size(s.px(14.))
            .text_color(rgb(theme::accent()))
            .with_timed_transformation(
                TimedTransformation::rotation(PREPARING_SPIN, Transformation::default())
                    .with_max_fps(30.),
            );
        let chevron = icons::caret_right()
            .size(s.px(9.))
            .text_color(tone(theme::fg(), 0.45));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .w_full()
            .min_w_0()
            .h(s.px(18.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(s.px(28.))
                    .child(spinner),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(chevron)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .min_w_0()
                            .overflow_hidden()
                            .child(Self::preparing_text(s, text))
                            .child(Self::preparing_dots(s)),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn preparing_text(s: Scale, text: &str) -> AnyElement {
        let chars: Vec<char> = text.chars().take(PREPARING_CHARS_MAX).collect();
        let count = f32::from(u16::try_from(chars.len().max(1)).unwrap_or(u16::MAX));
        let base = tone(theme::fg(), 0.55);
        let highlight = Hsla::from(rgb(theme::fg_strong()));
        let animation = Animation::new(PREPARING_SHEEN)
            .repeat_synced()
            .with_max_fps(30.);
        let glyphs = chars.into_iter().enumerate().map(move |(index, ch)| {
            let offset = f32::from(u16::try_from(index).unwrap_or(u16::MAX)) / count;
            let text = if ch == ' ' {
                "\u{a0}".to_string()
            } else {
                ch.to_string()
            };
            let glyph = div()
                .flex_none()
                .text_size(s.px(11.5))
                .line_height(s.px(16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(base)
                .child(text);
            glyph.with_animation(
                ("preparing-glyph", index),
                animation.clone(),
                move |glyph, value| {
                    let phase = (value - offset).rem_euclid(1.0);
                    let glow = if phase < PREPARING_SHEEN_WIDTH {
                        (std::f32::consts::PI * phase / PREPARING_SHEEN_WIDTH).sin()
                    } else {
                        0.0
                    };
                    glyph.text_color(base.blend(highlight.opacity(glow * 0.85)))
                },
            )
        });
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .children(glyphs)
            .into_any_element()
    }

    pub(super) fn preparing_dots(s: Scale) -> AnyElement {
        let base = tone(theme::fg(), 0.55);
        let animation = Animation::new(PREPARING_DOTS).repeat_synced().with_steps(4);
        let dot = |index: usize, threshold: f32| {
            let dot = div()
                .flex_none()
                .text_size(s.px(11.5))
                .line_height(s.px(16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(base)
                .child(".");
            if index == 0 {
                return dot.into_any_element();
            }
            dot.with_animation(
                ("preparing-dot", index),
                animation.clone(),
                move |dot, value| dot.opacity(if value + 0.01 >= threshold { 1.0 } else { 0.0 }),
            )
            .into_any_element()
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .child(dot(0, 0.0))
            .child(dot(1, 0.25))
            .child(dot(2, 0.5))
            .into_any_element()
    }

    pub(super) fn render_error(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let Some(message) = self.error.as_deref() else {
            return div().into_any_element();
        };
        let text = error_display(message, self.retry.as_ref());
        let dismiss = with_tooltip(
            Self::small_icon_button(s, "error-dismiss", icons::x(), tone(theme::fg(), 0.6)),
            "Dismiss",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.clear_error(cx);
            cx.notify();
        }));
        let add_retries = with_tooltip(
            Self::small_icon_button(
                s,
                "error-add-retries",
                icons::arrow_clockwise(),
                tone(theme::fg(), 0.7),
            ),
            "Add 3 retries",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.on_add_retries(window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(s.px(6.))
            .flex_none()
            .w_full()
            .px(s.px(14.))
            .py(s.px(6.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .bg(tone(theme::red(), 0.06))
            .child(
                icons::warning()
                    .size(s.px(13.))
                    .flex_none()
                    .mt(s.px(1.))
                    .text_color(tone(theme::red(), 0.9)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(s.px(11.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(text),
            )
            .when(self.retry.is_some(), |row| row.child(add_retries))
            .child(dismiss)
            .into_any_element()
    }

    pub(super) fn fork_action_button(
        s: Scale,
        id: SharedString,
        group: SharedString,
        index: usize,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let button = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(s.px(16.))
            .rounded(s.px(3.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .opacity(0.)
            .group_hover(group, |style| style.opacity(1.))
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.fork_session_at(Some(index), window, cx);
            }))
            .child(
                icons::git_fork()
                    .size(s.px(11.))
                    .text_color(tone(theme::fg(), 0.55)),
            );
        with_tooltip(button, "Fork from this element").into_any_element()
    }

    pub(super) fn delete_action_button(
        s: Scale,
        id: SharedString,
        group: SharedString,
        target: DeleteTarget,
        active: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let color: Hsla = if active {
            rgb(theme::red()).into()
        } else {
            tone(theme::fg(), 0.55)
        };
        let button = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(s.px(16.))
            .rounded(s.px(3.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .when(!active, |button| {
                button
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.))
            })
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.on_request_delete(target, window, cx);
            }))
            .child(icons::trash().size(s.px(11.)).text_color(color));
        with_tooltip(button, "Delete block").into_any_element()
    }

    pub(super) fn delete_popup(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let cancel = with_tooltip(
            Self::small_icon_button(s, "delete-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel (Esc)",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.cancel_delete(window, cx);
        }));
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "delete-confirm",
                icons::trash(),
                rgb(theme::red()).into(),
            ),
            "Delete (Enter)",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.confirm_delete(window, cx);
        }));
        div()
            .occlude()
            .absolute()
            // Sit just left of the row actions so the delete button stays visible.
            .right(s.px(72.))
            .top(s.px(4.))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .p(s.px(2.))
            .rounded(s.px(5.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_lg()
            .child(cancel)
            .child(confirm)
            .into_any_element()
    }

    pub(super) fn edit_action_button(
        s: Scale,
        id: SharedString,
        group: SharedString,
        target: EditTarget,
        active: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let color: Hsla = if active {
            rgb(theme::accent()).into()
        } else {
            tone(theme::fg(), 0.55)
        };
        let tip = "Edit element";
        let button = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(s.px(16.))
            .rounded(s.px(3.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .when(!active, |button| {
                button
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.))
            })
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                this.on_begin_edit(target, window, cx);
            }))
            .child(icons::pencil_simple().size(s.px(11.)).text_color(color));
        with_tooltip(button, tip).into_any_element()
    }

    pub(super) fn render_jump_button(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let button = div()
            .id("jump-btn")
            .absolute()
            .right(s.px(14.))
            .bottom(s.px(14.))
            .size(s.px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(s.px(14.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_lg()
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .active(|style| style.bg(rgb(theme::bg_active())))
            .on_click(cx.listener(Self::on_jump_click))
            .child(
                icons::arrow_down()
                    .size(s.px(14.))
                    .text_color(tone(theme::fg(), 0.65)),
            );
        with_tooltip(button, "Jump to bottom").into_any_element()
    }

    pub(super) fn element_row(
        s: Scale,
        group: SharedString,
        gutter: AnyElement,
        actions: Vec<AnyElement>,
        body: AnyElement,
        opacity: Option<f32>,
        popup: Option<AnyElement>,
    ) -> AnyElement {
        let row = div()
            .id(group.clone())
            .group(group)
            .relative()
            .flex()
            .flex_row()
            .items_start()
            .gap(s.px(4.))
            .flex_none()
            .w_full()
            .py(s.px(8.))
            .pl(s.px(6.))
            .pr(s.px(16.));
        let row = match opacity {
            Some(opacity) => row.opacity(opacity),
            None => row,
        };
        row.hover(|style| style.bg(theme::row_hover()))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(s.px(28.))
                    .pt(s.px(3.))
                    .child(gutter),
            )
            .child(div().flex().flex_col().flex_1().min_w_0().child(body))
            .when(!actions.is_empty(), |row| {
                row.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(s.px(2.))
                        .flex_none()
                        .w(s.px(ROW_ACTIONS_WIDTH))
                        .pt(s.px(1.))
                        .children(actions),
                )
            })
            .when_some(popup, gpui::ParentElement::child)
            .into_any_element()
    }

    pub(super) fn gutter_icon(
        s: Scale,
        id: impl Into<ElementId>,
        icon: Svg,
        tip: SharedString,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .rounded(s.px(3.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .child(icon.size(s.px(14.)).text_color(tone(theme::fg(), 0.55)))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
    }
}
