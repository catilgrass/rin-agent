//! The main window view: top bar, context document and the input queue.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::net::{IpAddr, TcpStream};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, ClickEvent, ClipboardEntry,
    ClipboardItem, Context, CursorStyle, Decorations, DispatchPhase, Div, ElementId, Entity,
    ExternalPaths, FocusHandle, Focusable as _, FollowMode, FontStyle, FontWeight, HighlightStyle,
    HitboxBehavior, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, KeystrokeEvent,
    ListAlignment, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement as _, PathPromptOptions, Pixels, Render, ScrollDelta, ScrollEvent, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, StyledImage as _, StyledText,
    Subscription, Svg, TimedTransformation, Transformation, UnderlineStyle, Window,
    WindowControlArea, canvas, div, ease_out_quint, img, prelude::FluentBuilder as _, px, relative,
    rgb, svg,
};
use gpui_component::InteractiveElementExt as _;
use gpui_component::Sizable as _;
use gpui_component::input::{
    InlineToken, InlineTokenContext, InlineTokenError, InputContent, InputEvent, Textarea,
    TextareaState,
};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::text::TextView;
use gpui_component::tooltip::Tooltip;
use rin_core::models::{
    self, BuiltInConfig, CustomModel, CustomProvider, ModelEntry, ModelProtocol, ModelSelection,
    ModelsConfig, ReasoningEffort,
};
use rin_core::{
    AnsiAttributes, AnsiSpan, Attachment, COMPACTED_CONTEXT_TITLE, ChatMessage, ChatRequest,
    CompactRequest, CompleteRequest, ConfirmReply, DeltaKind, Element, ElementKind, FileStamp,
    FinishReason, ForkInfo, FrontMatter, IndexReport, InputLock, McpConfig, McpRef, McpStatus,
    Message, Permission, ProjectIndexReport, ProjectIndexState, READ_BEFORE_WRITE_HINT,
    ReindexRequest, Session, SessionFile, SessionNode, Skill, Stop, TEXT_WIDTH_MAX, TEXT_WIDTH_MIN,
    ThemePreference, Timing, UiState, WindowStyle, ZOOM_MAX, ZOOM_MIN, add_pinned_directory,
    archive_session, attach_file, attach_image_bytes, build_chat_messages, build_opening,
    build_project_opening, create_config, delete_config, delete_session, fork_session_path,
    format_duration_ms, format_since_ms, hint_body, home_dir, internal_mcps,
    is_read_before_write_failure, is_ssh_directory, list_sessions, list_skills,
    load_pinned_directories, mcp, move_session, new_session_draft_path, new_session_path, now_ms,
    parse_ansi, rename_session, save_pinned_directories, save_ui_state, session_relative_path,
    sessions_dir, should_auto_send, split_hint_body, strip_ansi, strip_dsml_markup, take_lead,
    tool_result_body, update_config, write_message,
};

use crate::client::{self, BackendEvent};
use crate::content::{self, QueueTokenKind};
use crate::icons;
use crate::sample;
use crate::theme;
use crate::theme::tone;

mod compact;
mod context;
mod elements;
mod input;
mod mcp_config;
mod model;
mod overlays;
mod sessions;
mod stream;
#[cfg(test)]
mod tests;
mod top_bar;
mod window;

use self::context::{ContextRow, context_list_for, context_rows_for};
use self::input::{load_skills, queue_content};
use self::sessions::pinned_directories_or_error;
#[cfg(debug_assertions)]
use self::window::take_debug_resume;
use self::window::{initial_window_state, normalized_zoom, window_metrics};

/// Scale multiplier applied per whole wheel step.
const ZOOM_STEP: f32 = 1.1;
/// Pixel scroll delta that counts as one wheel step before clamping.
const ZOOM_WHEEL_PIXELS: f32 = 40.;
/// System prompt sent to generate a title for an untitled session.
const TITLE_SYSTEM_PROMPT: &str = "You name chat sessions. Reply with a short plain-text title of at most six words. No quotes, no trailing punctuation, no explanation.";
/// Longest title kept from a model reply.
const TITLE_MAX_CHARS: usize = 48;
/// Longest conversation excerpt sent with a title request.
const TITLE_EXCERPT_CHARS: usize = 4000;
/// Number of lines shown by a half-folded element preview.
const PREVIEW_COUNT: u16 = 3;
/// Lines shown by a half-folded element preview.
const PREVIEW_LINES: usize = PREVIEW_COUNT as usize;
/// Longest character count of a half-folded element preview.
const PREVIEW_CHARS: usize = 200;
/// Text size of a half-folded element preview.
const PREVIEW_TEXT_SIZE: f32 = 12.5;
/// Line height of a half-folded element preview, matching the default
/// golden-ratio line height of GPUI text.
const PREVIEW_LINE_HEIGHT: f32 = PREVIEW_TEXT_SIZE * std::f32::consts::GOLDEN_RATIO;
/// Fixed height of a half-folded preview that already fills its lines.
const PREVIEW_HEIGHT: f32 = PREVIEW_LINE_HEIGHT * PREVIEW_COUNT as f32;
/// Width of the three element row action buttons and their gaps.
const ROW_ACTIONS_WIDTH: f32 = 52.;
/// Automatic retries after a request ends with an error instead of a stop.
const AUTO_RETRIES: u32 = 3;
/// Retries granted by one click of the error bar retry button.
const RETRY_ADD: u32 = 3;
/// Task duration above which a Time hint is recorded.
const TASK_TIME_HINT_MS: u64 = 30_000;
/// Idle gap above which a Time hint precedes a new user message.
const IDLE_TIME_HINT_MS: u64 = 300_000;
/// Delay before an automatic retry starts.
const RETRY_DELAY: Duration = Duration::from_secs(1);
/// How often the Sessions sheet probes configured MCP servers for reachability.
const MCP_STATUS_POLL: Duration = Duration::from_secs(2);
/// How often the open project index popover refreshes while a build runs.
const INDEX_POLL_BUILDING: Duration = Duration::from_millis(250);
/// How often the open project index popover refreshes when no build is running.
const INDEX_POLL_IDLE: Duration = Duration::from_secs(2);
/// Delay after the last window bounds change before saving UI state.
const UI_STATE_SAVE_DEBOUNCE: Duration = Duration::from_millis(250);
/// Animation period of the index progress bar sweep.
const INDEX_BAR_TRAVEL: Duration = Duration::from_millis(1100);
/// Largest number of indexed paths fed into one rendered tree.
const INDEX_TREE_FILES_MAX: usize = 300;
/// Largest number of tree rows rendered for one project.
const INDEX_TREE_ROWS_MAX: usize = 420;
/// Fixed rows after the context elements: tail, error, confirm, input and assistant settings.
const CONTEXT_TRAILING_ITEMS: usize = 5;
/// Item offsets of the fixed rows after the context elements.
const CONTEXT_TAIL_ITEM: usize = 0;
const CONTEXT_ERROR_ITEM: usize = 1;
const CONTEXT_CONFIRM_ITEM: usize = 2;
const CONTEXT_INPUT_ITEM: usize = 3;
const CONTEXT_ASSISTANT_ITEM: usize = 4;
/// Extra pixels rendered around the viewport by the context list.
const CONTEXT_OVERDRAW: f32 = 600.;
/// Width of a text column resize handle in logical pixels.
const RESIZE_HANDLE_WIDTH: f32 = 4.;
/// Distance from a handle center, in logical pixels, within which the handle shows.
const RESIZE_REVEAL_DISTANCE: f32 = 14.;
/// How long a resize handle takes to fade in or out.
const RESIZE_FADE: Duration = Duration::from_millis(150);
/// How long a menu, popover or drawer takes to fade in when it opens.
const SURFACE_FADE: Duration = Duration::from_millis(120);
/// How far a popover travels up while it fades in, in logical pixels.
const SURFACE_RISE: f32 = 4.;
/// Time constant of the eased wheel scroll in the context list.
const SMOOTH_SCROLL_TAU: f32 = 0.06;
/// Remaining distance that snaps to the wheel scroll target to stop animating.
const SMOOTH_SCROLL_SNAP: f32 = 0.5;
/// Largest distance one eased wheel frame moves so list items stay measured ahead.
const SMOOTH_SCROLL_MAX_STEP: f32 = 300.;
/// Upward step that clears the list's one-pixel tail re-engagement threshold.
const SMOOTH_SCROLL_TAIL_GUARD: f32 = 1.5;
/// Exposed input box distance below which the follow share stops scrolling.
const FOLLOW_SHARE_SLACK: f32 = 0.5;
/// Interval between eased wheel scroll updates, kept near one 60 Hz frame so
/// the timer does not wake the executor at twice the display rate.
const SMOOTH_SCROLL_TICK: Duration = Duration::from_millis(16);
/// One turn of the preparing spinner.
const PREPARING_SPIN: Duration = Duration::from_millis(900);
/// One sweep of the metallic sheen across the preparing text.
const PREPARING_SHEEN: Duration = Duration::from_millis(1800);
/// Width of the metallic sheen band as a fraction of the preparing text.
const PREPARING_SHEEN_WIDTH: f32 = 0.3;
/// One cycle of the preparing trailing dots.
const PREPARING_DOTS: Duration = Duration::from_millis(1600);
/// Longest preparing status text kept before clipping.
const PREPARING_CHARS_MAX: usize = 48;

/// Identifies one question option: element index, question index, option index.
type OptionKey = (usize, usize, usize);

/// Plain text of one terminal output line with its highlight ranges.
type HighlightedLine = (String, Vec<(Range<usize>, HighlightStyle)>);

/// Which side of the text column is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResizeSide {
    Left,
    Right,
}

impl ResizeSide {
    /// Slot of this side in the per-side handle state.
    const fn slot(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }
}

/// Active text column resize drag.
#[derive(Clone, Copy, Debug)]
struct ResizeDrag {
    side: ResizeSide,
    start_x: f32,
    start_percent: f32,
}

/// Reveal state of one text column resize handle.
#[derive(Clone, Copy, Debug)]
struct HandleReveal {
    /// Whether the pointer is close enough for the handle to show.
    near: bool,
    /// Whether the handle has shown before, which separates the first paint from a
    /// fade out.
    shown: bool,
    /// Fade generation; a new value restarts the running fade.
    epoch: u64,
    /// When the running fade started.
    since: Instant,
    /// Opacity the running fade started from, so a reversed fade continues from what
    /// is on screen instead of jumping to the other end.
    from: f32,
}

impl Default for HandleReveal {
    fn default() -> Self {
        Self {
            near: false,
            shown: false,
            epoch: 0,
            since: Instant::now(),
            from: 0.,
        }
    }
}

impl HandleReveal {
    /// Opacity this handle shows at `now`, following the running fade.
    fn opacity_at(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.since).as_secs_f32();
        let progress = (elapsed / RESIZE_FADE.as_secs_f32()).clamp(0., 1.);
        let eased = ease_out_quint()(progress);
        if self.near { eased } else { 1. - eased }
    }
}

/// Eased wheel scrolling state for the context list.
struct SmoothScroll {
    remaining: Pixels,
    last_tick: Option<Instant>,
    running: bool,
}

impl Default for SmoothScroll {
    fn default() -> Self {
        Self {
            remaining: px(0.),
            last_tick: None,
            running: false,
        }
    }
}

/// Which popover or drawer is open, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    Permissions,
    Index,
    Usage,
    Sessions,
    Models,
}

/// Open state of a popup menu.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum MenuState {
    #[default]
    Closed,
    Open,
}

impl MenuState {
    const fn toggle(self) -> Self {
        match self {
            Self::Closed => Self::Open,
            Self::Open => Self::Closed,
        }
    }

    const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }
}

/// How much of an element body is visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FoldState {
    Collapsed,
    Half,
    Expanded,
}

impl FoldState {
    const fn next(self) -> Self {
        match self {
            Self::Half => Self::Collapsed,
            Self::Collapsed => Self::Expanded,
            Self::Expanded => Self::Half,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Collapsed => "collapsed",
            Self::Half => "half",
            Self::Expanded => "expanded",
        }
    }
}

/// What the inline editor is changing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EditTarget {
    Element(usize),
}

/// Live inline editor for one context element.
struct ElementEditor {
    target: EditTarget,
    input: Entity<TextareaState>,
    _subscription: Subscription,
}

/// Wire protocol a new provider form creates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProviderFormKind {
    Anthropic,
    OpenAi,
}

impl ProviderFormKind {
    const fn protocol(self) -> ModelProtocol {
        match self {
            Self::Anthropic => ModelProtocol::AnthropicCompatible,
            Self::OpenAi => ModelProtocol::OpenAiCompatible,
        }
    }

    const fn icon_key(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
        }
    }

    const fn default_name(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic",
            Self::OpenAi => "OpenAI",
        }
    }

    const fn default_base_url(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::OpenAi => "https://api.openai.com/v1",
        }
    }

    const fn button_label(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic API",
            Self::OpenAi => "OpenAI API",
        }
    }
}

/// Provider creation form shown inside the model settings sheet.
struct ProviderForm {
    id: u32,
    kind: ProviderFormKind,
    name: Entity<TextareaState>,
    base_url: Entity<TextareaState>,
    api_key: Entity<TextareaState>,
    fetching: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Values captured for one provider creation attempt.
struct ProviderDraft {
    id: u32,
    name: String,
    kind: ProviderFormKind,
    base_url: String,
    api_key: Option<String>,
}

/// Inline editor for one built-in provider's API key.
struct BuiltInEditor {
    id: u32,
    provider: &'static str,
    api_key: Entity<TextareaState>,
    fetching: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Values captured for one built-in provider fetch attempt.
struct BuiltInDraft {
    id: u32,
    provider: &'static str,
    api_key: Option<String>,
}

/// State of a custom provider model refresh.
struct ProviderRefresh {
    provider: String,
    fetching: bool,
    error: Option<String>,
}

/// Which context block the delete popup targets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeleteTarget {
    Element(usize),
}

/// Which inline sessions-sheet form is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SheetFormKind {
    NewSession,
    NewDirectory,
    NewMcp,
    RenameSession,
}

/// Inline form in the sessions sheet for a session name or directory path.
struct SheetForm {
    kind: SheetFormKind,
    target: Option<PathBuf>,
    input: Entity<TextareaState>,
    error: Option<String>,
    _subscription: Subscription,
}

/// Inline MCP server config form in the sessions sheet.
struct McpForm {
    editing: Option<String>,
    headers: BTreeMap<String, String>,
    name: Entity<TextareaState>,
    url: Entity<TextareaState>,
    start: Entity<TextareaState>,
    stop: Entity<TextareaState>,
    process: Entity<TextareaState>,
    cwd: Entity<TextareaState>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Header text and action for one sessions-sheet section.
struct SheetSection {
    icon: Svg,
    name: &'static str,
    hint: Option<&'static str>,
    new_tip: &'static str,
    kind: SheetFormKind,
    multi: bool,
}

/// Session state loaded when the view starts.
struct StartupSession {
    session: Session,
    path: Option<PathBuf>,
    tree: Vec<SessionNode>,
    error: Option<String>,
}

/// Active backend stream bound to one context round.
struct LiveStream {
    id: u32,
    round: u32,
    round_pending: bool,
    /// When the task behind this stream began, for the Time hint.
    started: Instant,
    stop_stream: TcpStream,
    thinking_index: Option<usize>,
    assistant_index: Option<usize>,
    streamed_result: Option<StreamedResult>,
    /// Tool name the model is composing before execution starts.
    preparing: Option<String>,
}

/// Provisional tool result element filled by live terminal output.
struct StreamedResult {
    index: usize,
    summary: String,
    output: String,
    /// Start instant used to show the elapsed run time in the terminal header.
    started: Instant,
}

/// Retry cycle for a request that ended with an error.
struct RequestRetry {
    /// Retries allowed in this cycle.
    limit: u32,
    /// Retries started in this cycle.
    tried: u32,
    /// Whether automatic retries still run; false once exhausted or cancelled.
    active: bool,
    /// Bumped on each schedule so a stale timer does nothing.
    generation: u64,
}

impl RequestRetry {
    const fn new() -> Self {
        Self {
            limit: AUTO_RETRIES,
            tried: 0,
            active: true,
            generation: 0,
        }
    }

    const fn can_retry(&self) -> bool {
        self.active && self.tried < self.limit
    }

    const fn start_attempt(&mut self) -> bool {
        if !self.can_retry() {
            return false;
        }
        self.tried = self.tried.saturating_add(1);
        true
    }

    const fn add(&mut self, extra: u32) {
        self.limit = self.limit.saturating_add(extra);
        self.active = true;
    }
}

/// Active title-generation stream for a session still named `untitled`.
struct TitleStream {
    id: u32,
    session: PathBuf,
    buffer: String,
    stop_stream: TcpStream,
}

/// Active compaction stream producing a summary for a forked session.
struct CompactStream {
    id: u32,
    stop_stream: TcpStream,
    buffer: String,
    continue_after: bool,
}

/// Blocking confirmation request waiting for a reply.
struct PendingConfirm {
    stream_id: u32,
    id: u32,
    title: String,
    detail: String,
}

/// Question waiting for an answer before play continues.
struct PendingQuestion {
    element: usize,
    others: Vec<(usize, Entity<TextareaState>)>,
    _subscriptions: Vec<Subscription>,
}

/// Background state kept while a session runs outside the active view.
struct SessionTask {
    session: Session,
    live: Option<LiveStream>,
    pending_confirm: Option<PendingConfirm>,
    pending_question: Option<PendingQuestion>,
    pending_compaction: Option<String>,
    resume: bool,
    error: Option<String>,
    retry: Option<RequestRetry>,
}

/// One slash-command completion candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlashCandidate {
    /// Display label including the leading slash.
    label: String,
    /// Short description shown beside the label.
    detail: String,
}

/// The active leading slash-command menu.
struct SlashMenu {
    /// Byte range of the typed command token, including the leading slash.
    range: Range<usize>,
    /// Matching candidates in display order.
    candidates: Vec<SlashCandidate>,
    /// Highlighted candidate index.
    selected: usize,
}

/// Slash-command completion state for the input.
struct SlashCompletion {
    /// Skills visible to the slash menu.
    skills: Vec<Skill>,
    /// Highlighted candidate index.
    selected: usize,
    /// Whether the menu was dismissed for the current command token.
    dismissed: bool,
}

impl SlashCompletion {
    const fn new(skills: Vec<Skill>) -> Self {
        Self {
            skills,
            selected: 0,
            dismissed: false,
        }
    }
}

/// Tracks a press on the title bar before it becomes a window move.
#[derive(Default)]
struct WindowDrag {
    should_move: bool,
}

/// One action of a self-drawn window control.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowAction {
    Minimize,
    Maximize,
    Close,
}

/// Persisted window bounds, display and display state.
#[derive(Clone, PartialEq)]
struct WindowState {
    width: f32,
    height: f32,
    x: Option<f32>,
    y: Option<f32>,
    display: Option<String>,
    maximized: bool,
    minimized: bool,
}

/// Value dragged from a pinned directory row onto the context.
#[derive(Clone)]
struct DirectoryDrag {
    path: String,
}

/// Floating chip shown while dragging a pinned directory.
struct DirectoryDragPreview {
    path: String,
}

impl Render for DirectoryDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let mono = theme::mono(cx);
        div()
            .id("drag-preview")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_lg()
            .font_family(mono)
            .text_size(px(11.))
            .text_color(rgb(theme::fg_strong()))
            .child(
                icons::folder_simple()
                    .size(px(12.))
                    .text_color(tone(theme::fg(), 0.6)),
            )
            .child(self.path.clone())
    }
}

/// Value dragged from a session row onto a folder row to move the session.
#[derive(Clone)]
struct SessionDrag {
    path: PathBuf,
}

/// Value dragged from an MCP server row onto the context.
#[derive(Clone)]
struct McpDrag {
    name: String,
}

/// Floating chip shown while dragging an MCP server row.
struct McpDragPreview {
    name: String,
}

impl Render for McpDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .id("mcp-drag-preview")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_lg()
            .text_size(px(11.))
            .text_color(rgb(theme::fg_strong()))
            .child(
                icons::hard_drives()
                    .size(px(12.))
                    .text_color(tone(theme::fg(), 0.6)),
            )
            .child(self.name.clone())
    }
}

/// Floating chip shown while dragging a session row.
struct SessionDragPreview {
    name: String,
}

impl Render for SessionDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .id("session-drag-preview")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_lg()
            .text_size(px(11.))
            .text_color(rgb(theme::fg_strong()))
            .child(
                icons::chat_dots()
                    .size(px(12.))
                    .text_color(tone(theme::fg(), 0.6)),
            )
            .child(self.name.clone())
    }
}

/// One live tool result waiting to be written into the context document.
struct LiveToolResult<'a> {
    name: &'a str,
    ok: bool,
    summary: &'a str,
    output: &'a str,
    file: Option<&'a FileStamp>,
    timing: Option<Timing>,
}

/// Permission modes listed in the permission popover, in display order.
const PERMISSIONS: [Permission; 5] = [
    Permission::Chat,
    Permission::ReadOnly,
    Permission::AskAll,
    Permission::AskTerminal,
    Permission::Allow,
];

/// Toggle states shown in the usage popover.
#[derive(Clone, Copy)]
struct Settings {
    auto_compact: bool,
}

/// Blueprint pixel lengths scaled by the current zoom factor.
#[derive(Clone, Copy)]
struct Scale(f32);

impl Scale {
    fn px(self, value: f32) -> Pixels {
        px(value * self.0)
    }
}

fn usage_tail_for(session: &Session) -> sample::UsageTail {
    let bindings = mcp::bindings_for(&session.mcp_servers());
    sample::tail_usage(session.front.permission, &session.front.projects, &bindings)
}

fn startup_session(last_session: Option<&Path>) -> StartupSession {
    let root = sessions_dir();
    let mut error = None;
    let mut tree = Vec::new();
    if let Some(root) = &root {
        if let Err(io_error) = fs::create_dir_all(root) {
            error = Some(format!(
                "Cannot create sessions directory `{}`: {io_error}",
                root.display()
            ));
        }
        match list_sessions(root) {
            Ok(nodes) => tree = nodes,
            Err(io_error) => {
                error = Some(format!(
                    "Cannot read sessions directory `{}`: {io_error}",
                    root.display()
                ));
            }
        }
    } else {
        error = Some("Cannot determine the sessions directory".to_string());
    }
    if let Some(path) = startup_session_path(root.as_deref(), &tree, last_session) {
        return match Session::load(&path) {
            Ok(mut session) => {
                ensure_loaded_opening(&mut session);
                StartupSession {
                    session,
                    path: Some(path),
                    tree,
                    error,
                }
            }
            Err(load_error) => StartupSession {
                session: Session::default(),
                path: None,
                tree,
                error: Some(format!(
                    "Cannot load session `{}`: {load_error}",
                    path.display()
                )),
            },
        };
    }
    let session = match new_session_document("untitled") {
        Ok(session) => session,
        Err(message) => {
            error.get_or_insert(message);
            Session::default()
        }
    };
    let Some(root) = root.as_deref() else {
        return StartupSession {
            session,
            path: None,
            tree,
            error,
        };
    };
    let path = new_session_draft_path(root);
    if let Err(save_error) = session.save(&path) {
        error.get_or_insert_with(|| {
            format!("Cannot save session `{}`: {save_error}", path.display())
        });
        return StartupSession {
            session,
            path: None,
            tree,
            error,
        };
    }
    match list_sessions(root) {
        Ok(nodes) => tree = nodes,
        Err(io_error) => {
            error.get_or_insert_with(|| {
                format!(
                    "Cannot read sessions directory `{}`: {io_error}",
                    root.display()
                )
            });
        }
    }
    StartupSession {
        session,
        path: Some(path),
        tree,
        error,
    }
}

/// Picks the session to open at startup.
///
/// The remembered session wins while it still lives in the session library, so
/// a stale or hand-edited path cannot pull a foreign file into the window.
fn startup_session_path(
    root: Option<&Path>,
    tree: &[SessionNode],
    last_session: Option<&Path>,
) -> Option<PathBuf> {
    let remembered = last_session
        .filter(|path| root.is_some_and(|root| path.starts_with(root)) && path.is_file());
    remembered
        .map(Path::to_path_buf)
        .or_else(|| first_session_path(tree))
        .or_else(|| {
            let root = root?;
            let draft = new_session_draft_path(root);
            draft.is_file().then_some(draft)
        })
}

fn first_session_path(nodes: &[SessionNode]) -> Option<PathBuf> {
    nodes.iter().find_map(|node| match node {
        SessionNode::Session(file) => Some(file.path.clone()),
        SessionNode::Folder(folder) => first_session_path(&folder.children),
    })
}

fn new_session_document(name: &str) -> Result<Session, String> {
    let home = home_dir();
    let elements = build_opening(&[], home.as_deref())
        .map_err(|error| format!("Cannot load opening context: {error}"))?;
    let mut session = Session::new(FrontMatter {
        desc: Some(name.to_string()),
        permission: Permission::AskTerminal,
        input_lock: InputLock::HalfOpen,
        ..FrontMatter::default()
    });
    session.elements = elements;
    Ok(session)
}

fn ensure_loaded_opening(session: &mut Session) {
    if !session.elements.is_empty() {
        return;
    }
    let home = home_dir();
    match build_opening(&session.front.projects, home.as_deref()) {
        Ok(elements) => session.elements = elements,
        Err(error) => eprintln!("rin: cannot load opening context: {error}"),
    }
}

/// Background polling and debounced-save state for one view.
#[derive(Default)]
struct ViewRuntime {
    mcp_poll_active: bool,
    index_poll_active: bool,
    index_poll_epoch: u64,
    index_poll_burst: u8,
    ui_state_generation: u64,
    ui_state_save_running: bool,
}

pub struct RinView {
    session: Session,
    current_session: Option<PathBuf>,
    session_tree: Vec<SessionNode>,
    pinned_dirs: Vec<String>,
    mcp_configs: Vec<McpConfig>,
    mcp_status: HashMap<String, McpStatus>,
    runtime: ViewRuntime,
    sheet_form: Option<SheetForm>,
    mcp_form: Option<McpForm>,
    delete_confirm: Option<DeleteTarget>,
    multi_select: bool,
    checked_sessions: BTreeSet<PathBuf>,
    input: Entity<TextareaState>,
    pending_attachments: Vec<Attachment>,
    models: ModelsConfig,
    selection: ModelSelection,
    model_picker: MenuState,
    effort_menu: MenuState,
    provider_form: Option<ProviderForm>,
    provider_editor: Option<BuiltInEditor>,
    provider_refresh: Option<ProviderRefresh>,
    next_form_id: u32,
    slash: SlashCompletion,
    editing: Option<ElementEditor>,
    context_list: ListState,
    context_rows: Vec<ContextRow>,
    /// Share of the input box kept in the viewport while following growth.
    /// `None` when the input box is out of view, so growth leaves the scroll alone.
    follow_share: Option<f32>,
    smooth_scroll: SmoothScroll,
    live: Option<LiveStream>,
    title_stream: Option<TitleStream>,
    compact_stream: Option<CompactStream>,
    pending_confirm: Option<PendingConfirm>,
    pending_question: Option<PendingQuestion>,
    pending_compaction: Option<String>,
    tasks: HashMap<PathBuf, SessionTask>,
    resume: bool,
    next_stream_id: u32,
    error: Option<String>,
    retry: Option<RequestRetry>,
    host: IpAddr,
    port: u16,
    window_style: WindowStyle,
    zoom: f32,
    text_width_percent: f32,
    resize_drag: Option<ResizeDrag>,
    handle_reveal: [HandleReveal; 2],
    window: WindowState,
    window_drag: WindowDrag,
    theme: ThemePreference,
    usage: RefCell<sample::UsageCache>,
    index_report: Option<IndexReport>,
    index_error: Option<String>,
    overlay: Overlay,
    settings: Settings,
    threshold: Entity<SliderState>,
    threshold_percent: u8,
    collapsed_folders: BTreeSet<PathBuf>,
    folds: HashMap<usize, FoldState>,
    selected_options: BTreeSet<OptionKey>,
    focus: FocusHandle,
    markdown: gpui_component::text::TextViewStyle,
    _subscriptions: Vec<Subscription>,
}

impl RinView {
    fn subscribe_completion_keys(cx: &mut Context<'_, Self>) -> Subscription {
        let view = cx.weak_entity();
        cx.intercept_keystrokes(move |event, window, cx| {
            let handled = view
                .update(cx, |view, cx| view.on_completion_key(event, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        })
    }

    fn window_subscriptions(
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> (Subscription, Subscription, Subscription) {
        let bounds = cx.observe_window_bounds(window, |this, window, cx| {
            this.on_window_bounds_changed(window, cx);
        });
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.on_window_appearance_changed(window, cx);
        });
        let activation = cx.observe_window_activation(window, |this, window, _cx| {
            this.on_window_activation_changed(window);
        });
        (bounds, appearance, activation)
    }

    fn new_model_state() -> (ModelsConfig, ModelSelection, Option<String>) {
        let (config, error) = match models::load_models_config() {
            Ok(config) => (config, None),
            Err(error) => {
                eprintln!("rin: cannot load model config: {error}");
                (ModelsConfig::default(), Some(error))
            }
        };
        let selection = models::current_selection(&config);
        (config, selection, error)
    }

    fn new_input_state(
        window: &mut Window,
        initial_queue: &str,
        cx: &mut Context<'_, Self>,
    ) -> (Entity<TextareaState>, Subscription) {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Messages...")
                .submit_on_enter(true)
                .auto_grow(1, usize::MAX)
        });
        input.update(cx, |state, cx| {
            state.set_value(queue_content(initial_queue), window, cx);
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                this.on_input_event(input, window, event, cx);
            },
        );
        (input, subscription)
    }

    fn new_threshold_state(cx: &mut Context<'_, Self>) -> (Entity<SliderState>, Subscription) {
        let threshold = cx.new(|_| {
            SliderState::new()
                .min(50.)
                .max(95.)
                .step(1.)
                .default_value(80.)
        });
        let subscription = cx.subscribe(&threshold, |this, _state, event: &SliderEvent, cx| {
            this.on_threshold_event(event, cx);
        });
        (threshold, subscription)
    }

    fn quit_subscription(cx: &Context<'_, Self>) -> Subscription {
        cx.on_app_quit(|this, cx| {
            this.persist_session(cx, false);
            this.persist_ui_state();
            this.persist_background_tasks();
            async {}
        })
    }

    pub fn new(
        window: &mut Window,
        host: IpAddr,
        port: u16,
        ui_state: &UiState,
        window_style: WindowStyle,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let startup = startup_session(ui_state.last_session.as_deref());
        let skills = load_skills(&startup.session.front.projects);
        let (models_config, selection, models_error) = Self::new_model_state();
        let zoom = normalized_zoom(ui_state.zoom);
        let text_width_percent = ui_state.text_width_percent;
        let metrics = window_metrics(window, cx);
        let start_minimized = ui_state.window_minimized && window_style != WindowStyle::TilingWm;
        let initial_queue = startup.session.input.clone();
        let (input, subscription) = Self::new_input_state(window, &initial_queue, cx);
        let slash_subscription = Self::subscribe_completion_keys(cx);
        let (threshold, threshold_subscription) = Self::new_threshold_state(cx);
        let quit_subscription = Self::quit_subscription(cx);
        let (bounds_subscription, appearance_subscription, activation_subscription) =
            Self::window_subscriptions(window, cx);
        let (pinned_dirs, pinned_error) = pinned_directories_or_error();
        let mcp_configs = mcp::load_configs();
        input.update(cx, |state, cx| state.focus(window, cx));
        let focus = cx.focus_handle();
        let context_rows = context_rows_for(&startup.session, &HashMap::new(), None);
        let context_list = context_list_for(context_rows.len());
        let mut usage = sample::UsageCache::new(&startup.session);
        usage.set_tail(usage_tail_for(&startup.session));
        Self::schedule_startup(window, cx, start_minimized);
        let mut view = Self {
            session: startup.session,
            current_session: startup.path,
            session_tree: startup.tree,
            pinned_dirs,
            mcp_configs,
            mcp_status: HashMap::new(),
            runtime: ViewRuntime::default(),
            sheet_form: None,
            mcp_form: None,
            delete_confirm: None,
            multi_select: false,
            checked_sessions: BTreeSet::new(),
            input,
            pending_attachments: Vec::new(),
            models: models_config,
            selection,
            model_picker: MenuState::Closed,
            effort_menu: MenuState::Closed,
            provider_form: None,
            provider_editor: None,
            provider_refresh: None,
            next_form_id: 1,
            slash: SlashCompletion::new(skills),
            editing: None,
            context_list,
            context_rows,
            follow_share: Some(1.0),
            smooth_scroll: SmoothScroll::default(),
            live: None,
            title_stream: None,
            compact_stream: None,
            pending_confirm: None,
            pending_question: None,
            pending_compaction: None,
            tasks: HashMap::new(),
            resume: false,
            next_stream_id: 1,
            error: startup.error.or(pinned_error).or(models_error),
            retry: None,
            host,
            port,
            window_style,
            zoom,
            text_width_percent,
            resize_drag: None,
            handle_reveal: [HandleReveal::default(); 2],
            window: initial_window_state(ui_state, &metrics, window_style, start_minimized),
            window_drag: WindowDrag::default(),
            theme: ui_state.theme,
            usage: RefCell::new(usage),
            index_report: None,
            index_error: None,
            overlay: Overlay::None,
            settings: Settings { auto_compact: true },
            threshold,
            threshold_percent: 80,
            collapsed_folders: BTreeSet::new(),
            folds: HashMap::new(),
            selected_options: BTreeSet::new(),
            focus,
            markdown: theme::markdown_style(zoom),
            _subscriptions: vec![
                subscription,
                threshold_subscription,
                quit_subscription,
                bounds_subscription,
                appearance_subscription,
                activation_subscription,
                slash_subscription,
            ],
        };
        view.request_reindex();
        if view.is_draft_session() && view.conversation_len() > 0 {
            view.maybe_start_title_stream(window, cx);
        }
        view
    }

    fn schedule_startup(window: &mut Window, cx: &Context<'_, Self>, start_minimized: bool) {
        // The first frame measures Markdown after the initial scroll request, so one follow-up
        // pass keeps the bottom pinned once the real content height is known.
        cx.on_next_frame(window, move |this, window, cx| {
            this.finish_startup(window, cx, start_minimized);
        });
    }

    fn finish_startup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        start_minimized: bool,
    ) {
        if self.sync_window_state(window, cx) {
            self.persist_ui_state();
        }
        if start_minimized {
            self.window.minimized = true;
            self.persist_ui_state();
            window.minimize_window();
        }
        if self.context_list.is_following_tail() {
            self.context_list.scroll_to_end();
            cx.notify();
        }
        #[cfg(debug_assertions)]
        {
            Self::start_debug_reload_poll(cx);
            if take_debug_resume() && self.conversation_len() > 0 {
                self.resume = true;
                self.toggle_play(window, cx);
            }
        }
    }

    fn icon_button(s: Scale, id: &'static str, icon: Svg, color: Hsla) -> Stateful<Div> {
        div()
            .id(id)
            .size(s.px(26.))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .rounded(s.px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .active(|style| style.bg(rgb(theme::bg_active())))
            .child(icon.size(s.px(15.)).text_color(color))
    }

    fn small_icon_button(
        s: Scale,
        id: impl Into<ElementId>,
        icon: Svg,
        color: Hsla,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .size(s.px(22.))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .rounded(s.px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .active(|style| style.bg(rgb(theme::bg_active())))
            .child(icon.size(s.px(12.)).text_color(color))
    }
}

impl Render for RinView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.sync_context_rows();
        self.sync_follow_state(window, cx);
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let overlay = self.render_overlay(window, cx);
        let mut root = div()
            .id("root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                this.attach_paths(paths.paths(), cx);
            }))
            .drag_over::<ExternalPaths>(|style, _drag, _window, _cx| {
                style.bg(tone(theme::accent(), 0.04))
            })
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme::bg_editor()))
            .text_color(rgb(theme::fg()))
            .font_family("Noto Sans")
            .text_size(s.px(13.))
            .child(self.render_top_bar(window, cx))
            .child(self.render_meta(&mono, cx))
            .child(self.render_context(window, cx))
            .when(!self.context_list.is_following_tail(), |this| {
                this.child(Self::render_jump_button(s, cx))
            })
            .when(self.overlay != Overlay::None, |this| {
                this.child(
                    div()
                        .id("overlay-backdrop")
                        .occlude()
                        .absolute()
                        .top(s.px(36.))
                        .left_0()
                        .right_0()
                        .bottom_0()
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
                        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                            this.close_overlay(window, cx);
                        })),
                )
            });
        if let Some(overlay) = overlay {
            root = root.child(overlay);
        }
        root.child(Self::zoom_canvas(cx))
    }
}

/// Formats an elapsed duration as `M:SS`, or `H:MM:SS` from one hour.
fn format_elapsed(elapsed: Duration) -> String {
    let total = elapsed.as_secs();
    let seconds = total % 60;
    let minutes = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn view_id(prefix: &'static str, index: usize, slot: usize) -> SharedString {
    SharedString::from(format!("{prefix}-{index}-{slot}"))
}

struct WindowMetrics {
    width: f32,
    height: f32,
    x: Option<f32>,
    y: Option<f32>,
    display: Option<String>,
    maximized: bool,
}

fn with_tooltip(button: Stateful<Div>, text: &'static str) -> Stateful<Div> {
    button.tooltip(move |window, cx| Tooltip::new(text).build(window, cx))
}

/// Nested directory tree built from relative index paths.
#[derive(Default)]
struct IndexTree {
    directories: BTreeMap<String, Self>,
    files: Vec<String>,
}
