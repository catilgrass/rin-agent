//! The main window view: top bar, context document and the input queue.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::ops::Range;
use std::path::{Path, PathBuf};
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
    WindowControlArea, WindowId, canvas, div, ease_out_quint, img, prelude::FluentBuilder as _, px,
    relative, rgb, svg,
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
    self, CustomProvider, ModelEntry, ModelProtocol, ModelSelection, ModelsConfig, ReasoningEffort,
};
use rin_core::{
    AnsiAttributes, AnsiSpan, Attachment, AttachmentPreview, CommandBody, Element, ElementKind,
    EventBody, IndexReport, InputLock, InternalMcpSummary, McpConfig, McpStatus, ModelsView,
    Permission, ProjectIndexReport, ProjectIndexState, RuntimeView, Session, SessionChange,
    SessionFile, SessionNode, Skill, SkillSummary, Snapshot, TEXT_WIDTH_MAX, TEXT_WIDTH_MIN,
    TerminalView, ThemeColor, ThemePreference, UiState, UsageView, WindowStyle, ZOOM_MAX, ZOOM_MIN,
    format_since_ms, parse_ansi, session_relative_path, split_hint_body, validate_config,
};

use crate::client;
use crate::content::{self, QueueTokenKind};
use crate::icons;
use crate::sample;
use crate::theme;
use crate::theme::tone;
use crate::windows::WindowRegistry;

mod background;
mod compact;
mod context;
mod elements;
mod input;
mod install;
mod mcp_config;
mod model;
mod overlays;
mod sessions;
mod settings;
mod stream;
mod sync;
#[cfg(test)]
mod tests;
mod top_bar;
mod window;

use self::context::{ContextRow, context_list_for, context_rows_for};
use self::input::update_input_text;
use self::install::InstallPrompt;
#[cfg(debug_assertions)]
use self::window::take_debug_resume;
use self::window::{initial_window_state, normalized_zoom, window_metrics};

/// Scale multiplier applied per whole wheel step.
const ZOOM_STEP: f32 = 1.1;
/// Pixel scroll delta that counts as one wheel step before clamping.
const ZOOM_WHEEL_PIXELS: f32 = 40.;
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
/// Height of the interactive title bar before zoom scaling.
const TITLE_BAR_HEIGHT: f32 = 36.;
/// Height of the title gradient, two title bars, so its lower half fades over content.
const TITLE_GRADIENT_HEIGHT: f32 = TITLE_BAR_HEIGHT * 2.;
/// Spring stiffness for showing and hiding the title layer.
const TITLE_SPRING_STIFFNESS: f32 = 460.;
/// Spring damping for showing and hiding the title layer.
const TITLE_SPRING_DAMPING: f32 = 42.;
/// Width of the centered session management overlay.
const SESSIONS_OVERLAY_WIDTH: f32 = 640.;
/// Height of the centered session management overlay.
const SESSIONS_OVERLAY_HEIGHT: f32 = 560.;
/// Distance the session overlay travels down while fading in.
const SESSIONS_OVERLAY_TRAVEL: f32 = 24.;
/// Fade and slide duration of the session overlay.
const SESSIONS_OVERLAY_FADE: Duration = Duration::from_millis(140);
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
/// Viewport clearance kept beside the input caret line when a cursor move reveals it.
const INPUT_CARET_MARGIN: f32 = 8.;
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

/// Local cache of backend attachment previews for remote backends.
#[derive(Default)]
struct PreviewCache {
    paths: HashMap<String, PathBuf>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    next: u32,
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

/// Auto-hide and pin state of the title layer.
#[derive(Default)]
struct TitleBarState {
    hidden: bool,
    hovered: bool,
    pinned: bool,
    last_offset: Option<Pixels>,
}

impl TitleBarState {
    /// Whether the title layer is slid out of view.
    const fn collapsed(&self) -> bool {
        !self.pinned && self.hidden && !self.hovered
    }
}

/// Which popover or drawer is open, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    Permissions,
    Projects,
    Settings,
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
    kind: ProviderFormKind,
    name: Entity<TextareaState>,
    base_url: Entity<TextareaState>,
    api_key: Entity<TextareaState>,
    fetching: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// Values captured for one provider creation attempt.
/// Inline editor for one built-in provider's API key.
struct BuiltInEditor {
    provider: &'static str,
    api_key: Entity<TextareaState>,
    fetching: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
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

/// One expandable root of the session management tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SessionsSection {
    Directory,
    Mcp,
    Session,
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

/// Active backend stream bound to one context round.
struct LiveStream {
    thinking_index: Option<usize>,
    assistant_index: Option<usize>,
    streamed_result: Option<StreamedResult>,
    /// Tool name the model is composing before execution starts.
    preparing: Option<String>,
}

/// Provisional tool result element filled by live terminal output.
struct StreamedResult {
    index: usize,
    /// Start instant used to show the elapsed run time in the terminal header.
    started: Instant,
}

/// Latest live terminal screen received from the backend.
struct TerminalScreen {
    index: usize,
    view: TerminalView,
    /// Last size sent to the backend for this terminal run.
    requested: Option<(u16, u16)>,
}

/// Retry cycle for a request that ended with an error.
struct RequestRetry {
    /// Retries allowed in this cycle.
    limit: u32,
    /// Retries started in this cycle.
    tried: u32,
    /// Whether automatic retries still run; false once exhausted or cancelled.
    active: bool,
}

/// Active compaction stream producing a summary for a forked session.
struct CompactStream;

/// Blocking confirmation request waiting for a reply.
struct PendingConfirm {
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
    suppress_click: bool,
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

/// Persisted appearance and theme options for this window.
#[derive(Clone)]
struct Appearance {
    theme: ThemePreference,
    theme_color: ThemeColor,
    background_image: Option<PathBuf>,
    background_opacity: f32,
    background_blur: f32,
    custom_light_bg: u32,
    custom_dark_bg: u32,
    custom_primary: u32,
    background_accent: Option<theme::BackgroundAccent>,
    dark: bool,
}

impl Appearance {
    fn from_ui_state(state: &UiState, system_dark: bool) -> Self {
        Self {
            theme: state.theme,
            theme_color: state.theme_color,
            background_image: state.background_image.clone(),
            background_opacity: state.background_opacity,
            background_blur: state.background_blur,
            custom_light_bg: state.custom_light_bg,
            custom_dark_bg: state.custom_dark_bg,
            custom_primary: state.custom_primary,
            background_accent: None,
            dark: state.theme.resolve(system_dark),
        }
    }

    const fn theme_options(&self) -> theme::ThemeOptions {
        theme::ThemeOptions {
            color: self.theme_color,
            custom_light_bg: self.custom_light_bg,
            custom_dark_bg: self.custom_dark_bg,
            custom_primary: self.custom_primary,
            background_accent: self.background_accent,
        }
    }
}

/// One editable custom theme color in the settings popup.
#[derive(Clone, Copy)]
enum CustomColorTarget {
    LightBackground,
    DarkBackground,
    Primary,
}

/// Blueprint pixel lengths scaled by the current zoom factor.
#[derive(Clone, Copy)]
struct Scale(f32);

impl Scale {
    fn px(self, value: f32) -> Pixels {
        px(value * self.0)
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

// The view tracks independent one-shot UI flags from overlays, editing and window state.
#[allow(clippy::struct_excessive_bools)]
pub struct RinView {
    session: Session,
    sessions_root: Option<PathBuf>,
    current_session: Option<PathBuf>,
    session_tree: Vec<SessionNode>,
    pinned_dirs: Vec<String>,
    mcp_configs: Vec<McpConfig>,
    mcp_internal: Vec<InternalMcpSummary>,
    mcp_status: HashMap<String, McpStatus>,
    runtime: ViewRuntime,
    sheet_form: Option<SheetForm>,
    mcp_form: Option<McpForm>,
    delete_confirm: Option<DeleteTarget>,
    multi_select: bool,
    checked_sessions: BTreeSet<PathBuf>,
    input: Entity<TextareaState>,
    /// Byte offset of the input cursor at the last render, to notice caret moves.
    last_input_cursor: Option<usize>,
    pending_attachments: Vec<Attachment>,
    preview: PreviewCache,
    models: ModelsConfig,
    selection: ModelSelection,
    model_picker: MenuState,
    effort_menu: MenuState,
    provider_form: Option<ProviderForm>,
    provider_editor: Option<BuiltInEditor>,
    provider_refresh: Option<ProviderRefresh>,
    slash: SlashCompletion,
    editing: Option<ElementEditor>,
    context_list: ListState,
    context_rows: Vec<ContextRow>,
    backend: client::BackendClient,
    host: IpAddr,
    port: u16,
    picker: Option<gpui::WeakEntity<crate::picker::PickerView>>,
    backend_snapshot: Option<Snapshot>,
    backend_runtime: RuntimeView,
    /// Share of the input box kept in the viewport while following growth.
    /// `None` when the input box is out of view, so growth leaves the scroll alone.
    follow_share: Option<f32>,
    smooth_scroll: SmoothScroll,
    title_bar: TitleBarState,
    live: Option<LiveStream>,
    compact_stream: Option<CompactStream>,
    pending_confirm: Option<PendingConfirm>,
    pending_question: Option<PendingQuestion>,
    pending_compaction: Option<String>,
    error: Option<String>,
    retry: Option<RequestRetry>,
    window_style: WindowStyle,
    zoom: f32,
    text_width_percent: f32,
    resize_drag: Option<ResizeDrag>,
    handle_reveal: [HandleReveal; 2],
    window: WindowState,
    window_drag: WindowDrag,
    appearance: Appearance,
    background: background::BackgroundState,
    zoom_slider: Entity<SliderState>,
    opacity_slider: Entity<SliderState>,
    blur_slider: Entity<SliderState>,
    color_light_input: Entity<TextareaState>,
    color_dark_input: Entity<TextareaState>,
    color_primary_input: Entity<TextareaState>,
    usage_view: UsageView,
    index_report: Option<IndexReport>,
    index_error: Option<String>,
    overlay: Overlay,
    install_prompt: Option<InstallPrompt>,
    settings: Settings,
    threshold: Entity<SliderState>,
    threshold_percent: u8,
    sessions_search: Entity<TextareaState>,
    collapsed_sections: BTreeSet<SessionsSection>,
    sessions_closing: bool,
    expanded_folders: BTreeSet<PathBuf>,
    folds: HashMap<usize, FoldState>,
    selected_options: BTreeSet<OptionKey>,
    focus: FocusHandle,
    terminal_focus: FocusHandle,
    terminal: Option<TerminalScreen>,
    markdown: gpui_component::text::TextViewStyle,
    window_id: WindowId,
    shared: WindowRegistry,
    window_active: bool,
    accept_new_session: bool,
    _subscriptions: Vec<Subscription>,
}

impl RinView {
    /// Returns whether the connected backend runs on this machine.
    pub(super) fn is_local_backend(&self) -> bool {
        self.host == IpAddr::from([127, 0, 0, 1])
    }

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

    fn subscribe_caret_keys(cx: &mut Context<'_, Self>) -> Subscription {
        let view = cx.weak_entity();
        cx.intercept_keystrokes(move |event, window, cx| {
            if view
                .update(cx, |view, cx| view.on_caret_key(event, window, cx))
                .is_err()
            {
                eprintln!("rin: caret key update skipped: view closed");
            }
        })
    }

    fn subscribe_paste_keys(cx: &mut Context<'_, Self>) -> Subscription {
        let view = cx.weak_entity();
        cx.intercept_keystrokes(move |event, window, cx| {
            let handled = view
                .update(cx, |view, cx| view.on_paste_key(event, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        })
    }

    fn subscribe_sessions_keys(cx: &mut Context<'_, Self>) -> Subscription {
        let view = cx.weak_entity();
        cx.intercept_keystrokes(move |event, window, cx| {
            let handled = view
                .update(cx, |view, cx| view.on_sessions_key(event, window, cx))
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
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            this.on_window_activation_changed(window, cx);
        });
        (bounds, appearance, activation)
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
            update_input_text(state, initial_queue, window, cx);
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

    fn new_sessions_overlay_state(
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> (Entity<TextareaState>, Subscription) {
        let search = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Search...")
        });
        let subscription = cx.subscribe_in(
            &search,
            window,
            |_this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        (search, subscription)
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
        cx.on_app_quit(|this, _cx| {
            this.persist_ui_state();
            async {}
        })
    }

    // The constructor wires every view field and startup subscription in one place.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub fn new(
        window: &mut Window,
        host: IpAddr,
        port: u16,
        snapshot: &Snapshot,
        ui_state: &UiState,
        window_style: WindowStyle,
        shared: WindowRegistry,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let skills = self::sync::skills_from_summaries(snapshot.skills.iter().cloned());
        let zoom = normalized_zoom(ui_state.zoom);
        let text_width_percent = ui_state.text_width_percent;
        let metrics = window_metrics(window, cx);
        let start_minimized = ui_state.window_minimized && window_style != WindowStyle::TilingWm;
        let (input, subscription) = Self::new_input_state(window, &snapshot.session.input, cx);
        let slash_subscription = Self::subscribe_completion_keys(cx);
        let caret_key_subscription = Self::subscribe_caret_keys(cx);
        let paste_key_subscription = Self::subscribe_paste_keys(cx);
        let sessions_key_subscription = Self::subscribe_sessions_keys(cx);
        let (sessions_search, sessions_search_subscription) =
            Self::new_sessions_overlay_state(window, cx);
        let (threshold, threshold_subscription) = Self::new_threshold_state(cx);
        let zoom_slider = cx.new(|_| {
            SliderState::new()
                .min(ZOOM_MIN * 100.)
                .max(ZOOM_MAX * 100.)
                .step(5.)
                .default_value(zoom * 100.)
        });
        let zoom_subscription = cx.subscribe_in(
            &zoom_slider,
            window,
            |this, _state, event: &SliderEvent, window, cx| {
                this.on_zoom_slider_event(event, window, cx);
            },
        );
        let opacity_slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(ui_state.background_opacity * 100.)
        });
        let opacity_subscription =
            cx.subscribe(&opacity_slider, |this, _state, event: &SliderEvent, cx| {
                this.on_opacity_slider_event(event, cx);
            });
        let blur_slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(ui_state.background_blur * 100.)
        });
        let blur_subscription =
            cx.subscribe(&blur_slider, |this, _state, event: &SliderEvent, cx| {
                this.on_blur_slider_event(event, cx);
            });
        let color_light_input = Self::new_color_input(window, cx, ui_state.custom_light_bg);
        let color_dark_input = Self::new_color_input(window, cx, ui_state.custom_dark_bg);
        let color_primary_input = Self::new_color_input(window, cx, ui_state.custom_primary);
        let light_subscription = cx.subscribe_in(
            &color_light_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                this.on_custom_color_event(
                    CustomColorTarget::LightBackground,
                    input,
                    event,
                    window,
                    cx,
                );
            },
        );
        let dark_subscription = cx.subscribe_in(
            &color_dark_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                this.on_custom_color_event(
                    CustomColorTarget::DarkBackground,
                    input,
                    event,
                    window,
                    cx,
                );
            },
        );
        let primary_subscription = cx.subscribe_in(
            &color_primary_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                this.on_custom_color_event(CustomColorTarget::Primary, input, event, window, cx);
            },
        );
        let quit_subscription = Self::quit_subscription(cx);
        let (bounds_subscription, appearance_subscription, activation_subscription) =
            Self::window_subscriptions(window, cx);
        let focus = cx.focus_handle();
        let terminal_focus = cx.focus_handle();
        let context_rows = context_rows_for(&snapshot.session, &HashMap::new(), None);
        let context_list = context_list_for(context_rows.len());
        Self::schedule_startup(window, cx, start_minimized);
        let mut view = Self {
            session: snapshot.session.clone(),
            sessions_root: snapshot.sessions_root.clone(),
            current_session: snapshot.session_path.clone(),
            session_tree: snapshot.tree.clone(),
            pinned_dirs: snapshot.pinned_dirs.clone(),
            mcp_configs: snapshot.mcp.configs.clone(),
            mcp_internal: snapshot.mcp.internal.clone(),
            mcp_status: snapshot
                .mcp
                .status
                .iter()
                .map(|(name, status)| (name.clone(), *status))
                .collect(),
            runtime: ViewRuntime::default(),
            sheet_form: None,
            mcp_form: None,
            delete_confirm: None,
            multi_select: false,
            checked_sessions: BTreeSet::new(),
            input,
            last_input_cursor: None,
            pending_attachments: snapshot.pending_attachments.clone(),
            preview: PreviewCache::default(),
            models: snapshot.models.config.clone(),
            selection: snapshot.models.selection.clone(),
            model_picker: MenuState::Closed,
            effort_menu: MenuState::Closed,
            provider_form: None,
            provider_editor: None,
            provider_refresh: None,
            slash: SlashCompletion::new(skills),
            editing: None,
            context_list,
            context_rows,
            backend: client::BackendClient::new(),
            host,
            port,
            picker: None,
            backend_snapshot: None,
            backend_runtime: RuntimeView::default(),
            follow_share: Some(1.0),
            smooth_scroll: SmoothScroll::default(),
            title_bar: TitleBarState {
                pinned: ui_state.title_bar_pinned,
                ..TitleBarState::default()
            },
            live: None,
            terminal: None,
            terminal_focus,
            compact_stream: None,
            pending_confirm: None,
            pending_question: None,
            pending_compaction: None,
            error: snapshot.models.error.clone(),
            retry: None,
            window_style,
            zoom,
            text_width_percent,
            resize_drag: None,
            handle_reveal: [HandleReveal::default(); 2],
            window: initial_window_state(ui_state, &metrics, window_style, start_minimized),
            window_drag: WindowDrag::default(),
            appearance: Appearance::from_ui_state(
                ui_state,
                theme::appearance_is_dark(window.appearance()),
            ),
            background: background::BackgroundState::default(),
            zoom_slider,
            opacity_slider,
            blur_slider,
            color_light_input,
            color_dark_input,
            color_primary_input,
            usage_view: snapshot.usage.clone(),
            index_report: None,
            index_error: None,
            overlay: Overlay::None,
            install_prompt: crate::state::take_install_prompt().then(InstallPrompt::new),
            settings: Settings { auto_compact: true },
            threshold,
            threshold_percent: 80,
            sessions_search,
            collapsed_sections: BTreeSet::from([SessionsSection::Directory, SessionsSection::Mcp]),
            sessions_closing: false,
            expanded_folders: BTreeSet::new(),
            folds: HashMap::new(),
            selected_options: BTreeSet::new(),
            focus,
            markdown: theme::markdown_style(zoom),
            window_id: window.window_handle().window_id(),
            shared,
            window_active: window.is_window_active(),
            accept_new_session: false,
            _subscriptions: vec![
                subscription,
                threshold_subscription,
                zoom_subscription,
                opacity_subscription,
                blur_subscription,
                light_subscription,
                dark_subscription,
                primary_subscription,
                quit_subscription,
                bounds_subscription,
                appearance_subscription,
                activation_subscription,
                slash_subscription,
                caret_key_subscription,
                paste_key_subscription,
                sessions_key_subscription,
                sessions_search_subscription,
            ],
        };
        view.finish_new(host, port, window, cx);
        view
    }

    fn finish_new(
        &mut self,
        host: IpAddr,
        port: u16,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.install_prompt.is_some() {
            self.focus.focus(window, cx);
        } else {
            self.input.update(cx, |state, cx| state.focus(window, cx));
        }
        self.request_reindex();
        self.start_backend_events(host, port, window, cx);
        self.request_missing_previews(cx);
        if let Some(path) = self.appearance.background_image.clone() {
            self.start_background_load(path, cx);
        }
    }

    fn start_backend_events(
        &self,
        host: IpAddr,
        port: u16,
        window: &Window,
        cx: &Context<'_, Self>,
    ) {
        let (sender, receiver) = async_channel::unbounded();
        self.backend.spawn_events(host, port, sender);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = receiver.recv().await {
                if this
                    .update_in(cx, |view, window, cx| {
                        view.on_connection_event(event, window, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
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
        window: &Window,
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
            .hover(|style| style.bg(tone(theme::fg(), 0.1)))
            .active(|style| style.bg(tone(theme::fg(), 0.16)))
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
        self.track_input_cursor(window, cx);
        let s = Scale(self.zoom);
        let overlay = self.render_overlay(window, cx);
        let install_dialog = self.render_install_dialog(cx);
        let background_image = self.background.current.clone();
        let background_opacity = self.appearance.background_opacity;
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
            .when_some(background_image, |root, image| {
                root.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .child(
                            img(image)
                                .w_full()
                                .h_full()
                                .object_fit(ObjectFit::Cover)
                                .opacity(background_opacity),
                        ),
                )
            })
            .child(self.render_context(window, cx))
            .when(!self.context_list.is_following_tail(), |this| {
                this.child(Self::render_jump_button(s, cx))
            })
            .child(self.render_title_layer(window, cx))
            .when(
                !matches!(
                    self.overlay,
                    Overlay::None | Overlay::Sessions | Overlay::Models
                ),
                |this| {
                    this.child(
                        div()
                            .id("overlay-backdrop")
                            .occlude()
                            .absolute()
                            .top(s.px(TITLE_BAR_HEIGHT))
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
                },
            );
        if let Some(overlay) = overlay {
            root = root.child(overlay);
        }
        if let Some(dialog) = install_dialog {
            root = root.child(dialog);
        }
        root = root.child(self.title_hover_canvas(cx));
        root.child(Self::zoom_canvas(cx))
    }
}

/// Formats a directory path for display, shortening the Linux home prefix to `~`.
fn display_path_label(path: &str) -> String {
    #[cfg(target_os = "linux")]
    {
        shorten_home(path, rin_core::home_dir().as_deref())
    }
    #[cfg(not(target_os = "linux"))]
    {
        path.to_string()
    }
}

#[cfg(target_os = "linux")]
fn shorten_home(path: &str, home: Option<&Path>) -> String {
    let Some(home) = home.filter(|home| !home.as_os_str().is_empty()) else {
        return path.to_string();
    };
    let Ok(rest) = Path::new(path).strip_prefix(home) else {
        return path.to_string();
    };
    if rest.as_os_str().is_empty() {
        "~".to_string()
    } else {
        format!("~/{}", rest.display())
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
