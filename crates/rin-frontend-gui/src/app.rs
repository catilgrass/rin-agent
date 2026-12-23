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
    Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, KeystrokeEvent, ListAlignment,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement as _, PathPromptOptions, Pixels, Render, ScrollDelta, ScrollEvent, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    StyledText, Subscription, Svg, TimedTransformation, Transformation, UnderlineStyle, Window,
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
/// How often the sidebar probes configured MCP servers for reachability.
const MCP_STATUS_POLL: Duration = Duration::from_secs(2);
/// How often the open project index popover refreshes its snapshot.
const INDEX_POLL: Duration = Duration::from_millis(250);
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

/// Which popover or drawer is open, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    Permissions,
    Index,
    Usage,
    Sessions,
    Models,
    Help,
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

/// Direction of a keyboard page or smooth scroll step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollDirection {
    Up,
    Down,
}

/// Three keyboard scrolling speeds selected with Shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollSpeed {
    Slow,
    Medium,
    Fast,
}

impl ScrollSpeed {
    const fn next(self) -> Self {
        match self {
            Self::Slow => Self::Medium,
            Self::Medium => Self::Fast,
            Self::Fast => Self::Slow,
        }
    }

    const fn smooth_px(self) -> f32 {
        match self {
            Self::Slow => 24.,
            Self::Medium => 48.,
            Self::Fast => 96.,
        }
    }
}

/// Keyboard scroll and transient element action state in the session scrollview.
struct ContextViewState {
    selected: Option<usize>,
    speed: ScrollSpeed,
    last_jump: Option<(ScrollDirection, Instant)>,
    delete_pending: Option<usize>,
    fork_pending: Option<(usize, Instant)>,
}

impl Default for ContextViewState {
    fn default() -> Self {
        Self {
            selected: None,
            speed: ScrollSpeed::Medium,
            last_jump: None,
            delete_pending: None,
            fork_pending: None,
        }
    }
}

impl ContextViewState {
    fn for_elements(count: usize) -> Self {
        let mut state = Self::default();
        state.reset_for_elements(count);
        state
    }

    const fn reset_for_elements(&mut self, count: usize) {
        self.selected = count.checked_sub(1);
        self.last_jump = None;
        self.delete_pending = None;
        self.fork_pending = None;
    }

    const fn inserted(&mut self, index: usize) {
        if let Some(selected) = self.selected
            && selected >= index
        {
            self.selected = Some(selected + 1);
            self.delete_pending = None;
            self.fork_pending = None;
        }
    }

    fn removed(&mut self, index: usize, remaining: usize) {
        self.selected = match self.selected {
            Some(selected) if selected == index => {
                remaining.checked_sub(1).map(|last| index.min(last))
            }
            Some(selected) if selected > index => Some(selected - 1),
            other => other,
        };
        if let Some(selected) = self.selected
            && selected >= remaining
        {
            self.selected = remaining.checked_sub(1);
        }
        self.last_jump = None;
        self.delete_pending = None;
        self.fork_pending = None;
    }
}

fn is_context_double_press(
    last: Option<(ScrollDirection, Instant)>,
    direction: ScrollDirection,
    now: Instant,
) -> bool {
    last.is_some_and(|(last_direction, at)| {
        last_direction == direction && now.saturating_duration_since(at) <= CONTEXT_DOUBLE_PRESS
    })
}

fn is_context_fork_second(last: Option<(usize, Instant)>, index: usize, now: Instant) -> bool {
    last.is_some_and(|(last_index, at)| {
        last_index == index && now.saturating_duration_since(at) <= CONTEXT_FORK_PRESS
    })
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

/// How long two up/down presses count as a jump to the top or bottom.
const CONTEXT_DOUBLE_PRESS: Duration = Duration::from_millis(600);
/// How long two f presses count as a fork key sequence.
const CONTEXT_FORK_PRESS: Duration = Duration::from_millis(600);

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

/// One keyboard-navigable region in the sessions management sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManagementRegion {
    Directories,
    Mcp,
    Sessions,
}

impl ManagementRegion {
    const ALL: [Self; 3] = [Self::Directories, Self::Mcp, Self::Sessions];

    const fn index(self) -> usize {
        self as usize
    }

    /// Moves to the neighboring region, wrapping at both ends.
    const fn step(self, delta: isize) -> Self {
        if delta < 0 {
            match self {
                Self::Directories => Self::Sessions,
                Self::Mcp => Self::Directories,
                Self::Sessions => Self::Mcp,
            }
        } else {
            match self {
                Self::Directories => Self::Mcp,
                Self::Mcp => Self::Sessions,
                Self::Sessions => Self::Directories,
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ManagementItem {
    Directory(String),
    InternalMcp(String),
    McpConfig(String),
    SessionFolder(PathBuf),
    Session(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManagementCommand {
    Up,
    Down,
    Activate,
    Delete,
    Create,
    Edit,
    Pause,
    CancelDelete,
    ToggleMultiSelect,
}

fn management_command(key: &str) -> Option<ManagementCommand> {
    match key {
        "up" => Some(ManagementCommand::Up),
        "down" => Some(ManagementCommand::Down),
        "enter" => Some(ManagementCommand::Activate),
        "d" | "delete" | "del" => Some(ManagementCommand::Delete),
        "a" => Some(ManagementCommand::Create),
        "i" | "f2" => Some(ManagementCommand::Edit),
        "g" => Some(ManagementCommand::ToggleMultiSelect),
        "space" => Some(ManagementCommand::Pause),
        "escape" => Some(ManagementCommand::CancelDelete),
        _ => None,
    }
}

const fn management_item_deletable(item: &ManagementItem) -> bool {
    matches!(
        item,
        ManagementItem::Directory(_) | ManagementItem::McpConfig(_) | ManagementItem::Session(_)
    )
}

const fn management_item_editable(item: &ManagementItem) -> bool {
    matches!(
        item,
        ManagementItem::McpConfig(_) | ManagementItem::Session(_)
    )
}

fn arm_or_confirm_delete<T: Clone + PartialEq>(pending: &mut Option<T>, selected: T) -> Option<T> {
    if pending.as_ref() == Some(&selected) {
        *pending = None;
        Some(selected)
    } else {
        *pending = Some(selected);
        None
    }
}

fn delete_pending_matches_item(
    pending: Option<&ManagementDeletePending>,
    item: &ManagementItem,
) -> bool {
    match pending {
        Some(ManagementDeletePending::Item(pending)) => pending == item,
        Some(ManagementDeletePending::Sessions(paths)) => match item {
            ManagementItem::Session(path) => paths.contains(path),
            _ => false,
        },
        None => false,
    }
}

const fn cycle_index(current: usize, len: usize, delta: isize) -> usize {
    if delta < 0 {
        (current + len - 1) % len
    } else {
        (current + 1) % len
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ManagementDeletePending {
    Item(ManagementItem),
    Sessions(Vec<PathBuf>),
}

struct ManagementState {
    region: ManagementRegion,
    indices: [usize; 3],
    input_mode: ManagementInputMode,
    scroll: ScrollHandle,
    scroll_pending: bool,
    delete_pending: Option<ManagementDeletePending>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManagementInputMode {
    Keyboard,
    Mouse,
}

impl ManagementState {
    fn use_mouse(&mut self) -> bool {
        let changed =
            self.input_mode != ManagementInputMode::Mouse || self.delete_pending.is_some();
        self.input_mode = ManagementInputMode::Mouse;
        self.scroll_pending = false;
        self.delete_pending = None;
        changed
    }

    fn use_keyboard(&mut self) -> bool {
        let changed = self.input_mode != ManagementInputMode::Keyboard;
        self.input_mode = ManagementInputMode::Keyboard;
        if changed {
            self.scroll_pending = true;
        }
        changed
    }
}

impl Default for ManagementState {
    fn default() -> Self {
        Self {
            region: ManagementRegion::Directories,
            indices: [0; 3],
            input_mode: ManagementInputMode::Keyboard,
            scroll: ScrollHandle::new(),
            scroll_pending: false,
            delete_pending: None,
        }
    }
}

fn step_management_selection(
    counts: [usize; 3],
    region: ManagementRegion,
    mut indices: [usize; 3],
    delta: isize,
) -> Option<(ManagementRegion, [usize; 3])> {
    let total: usize = counts.iter().sum();
    if total == 0 || delta == 0 {
        return None;
    }
    let current_region = region.index();
    let current = if counts[current_region] > 0 {
        let index = indices[current_region].min(counts[current_region] - 1);
        Some(counts[..current_region].iter().sum::<usize>() + index)
    } else {
        None
    };
    let next = if let Some(position) = current {
        let next = if delta < 0 {
            position.saturating_sub(delta.unsigned_abs())
        } else {
            position
                .saturating_add(usize::try_from(delta).unwrap_or(usize::MAX))
                .min(total - 1)
        };
        if next == position {
            return None;
        }
        next
    } else if delta > 0 {
        let next_region = (current_region + 1..counts.len()).find(|&r| counts[r] > 0)?;
        counts[..next_region].iter().sum::<usize>()
    } else {
        let next_region = (0..current_region).rev().find(|&r| counts[r] > 0)?;
        counts[..next_region].iter().sum::<usize>() + counts[next_region] - 1
    };
    let mut remaining = next;
    for (index, &count) in counts.iter().enumerate() {
        if remaining < count {
            indices[index] = remaining;
            return Some((ManagementRegion::ALL[index], indices));
        }
        remaining -= count;
    }
    None
}

fn visible_session_node_count(nodes: &[SessionNode], collapsed: &BTreeSet<PathBuf>) -> usize {
    nodes
        .iter()
        .map(|node| match node {
            SessionNode::Session(_) => 1,
            SessionNode::Folder(folder) => {
                1 + if collapsed.contains(&folder.path) {
                    0
                } else {
                    visible_session_node_count(&folder.children, collapsed)
                }
            }
        })
        .sum()
}

fn visible_session_items(
    nodes: &[SessionNode],
    collapsed: &BTreeSet<PathBuf>,
) -> Vec<ManagementItem> {
    let mut items = Vec::new();
    push_visible_session_items(nodes, collapsed, &mut items);
    items
}

fn push_visible_session_items(
    nodes: &[SessionNode],
    collapsed: &BTreeSet<PathBuf>,
    items: &mut Vec<ManagementItem>,
) {
    for node in nodes {
        match node {
            SessionNode::Session(file) => items.push(ManagementItem::Session(file.path.clone())),
            SessionNode::Folder(folder) => {
                items.push(ManagementItem::SessionFolder(folder.path.clone()));
                if !collapsed.contains(&folder.path) {
                    push_visible_session_items(&folder.children, collapsed, items);
                }
            }
        }
    }
}

/// Inline form in the sessions sheet for a session name or directory path.
struct SheetForm {
    kind: SheetFormKind,
    target: Option<PathBuf>,
    input: Entity<TextareaState>,
    path_candidates: Vec<String>,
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
    region: ManagementRegion,
    hint: Option<&'static str>,
    new_tip: &'static str,
    kind: SheetFormKind,
    multi: bool,
}

struct SheetChrome {
    width: Pixels,
    icon: Svg,
    title: &'static str,
    footer: Option<AnyElement>,
    scroll_handle: Option<ScrollHandle>,
    session_drop_root: Option<PathBuf>,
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

impl SessionTask {
    const fn is_active(&self) -> bool {
        self.live.is_some()
            || self.pending_confirm.is_some()
            || self.pending_question.is_some()
            || self.resume
            || self.error.is_some()
            || self.retry.is_some()
    }

    fn live_matches(&self, stream_id: u32) -> bool {
        self.live.as_ref().is_some_and(|live| live.id == stream_id)
    }

    fn next_round(&mut self) -> Option<u32> {
        if self.live.as_ref()?.round_pending {
            let round = self.session.next_round();
            if let Some(live) = self.live.as_mut() {
                live.round = round;
                live.round_pending = false;
            }
        }
        self.live.as_ref().map(|live| live.round)
    }

    fn ensure_live_element(&mut self, kind: DeltaKind) -> Option<usize> {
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

    fn append_element(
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

    fn replace_body(&mut self, index: usize, body: String) {
        if let Some(element) = self.session.elements.get_mut(index) {
            element.body = body;
        }
    }

    fn append_text(&mut self, index: usize, text: &str) {
        if let Some(element) = self.session.elements.get_mut(index) {
            element.body.push_str(text);
        }
    }

    fn on_delta(&mut self, stream_id: u32, kind: DeltaKind, text: &str) {
        if self.live_matches(stream_id)
            && !text.is_empty()
            && let Some(index) = self.ensure_live_element(kind)
        {
            self.append_text(index, text);
        }
    }

    fn on_round(&mut self, stream_id: u32) {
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

    fn on_preparing(&mut self, stream_id: u32, tool: &str) {
        if !self.live_matches(stream_id) {
            return;
        }
        if let Some(live) = self.live.as_mut() {
            live.preparing = Some(tool.to_string());
        }
    }

    fn on_tool_call(&mut self, stream_id: u32, name: &str, summary: &str, arguments: &str) -> bool {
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

    fn on_tool_output(&mut self, stream_id: u32, text: &str) {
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

    fn on_tool_result(&mut self, stream_id: u32, result: &LiveToolResult<'_>) -> bool {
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

    fn on_queue(&mut self, stream_id: u32, content: String) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        self.session.input = content;
        true
    }

    fn on_hint(&mut self, stream_id: u32, body: &str) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        let mut element = Element::new(ElementKind::Hint, None, body);
        stamp_element_timing(&self.session.elements, &mut element);
        self.session.elements.push(element);
        true
    }

    fn on_compacted(&mut self, stream_id: u32, summary: String) -> bool {
        if !self.live_matches(stream_id) {
            return false;
        }
        self.pending_compaction = Some(summary);
        true
    }

    fn on_confirm(&mut self, stream_id: u32, id: u32, title: String, detail: String) {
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

    fn on_done(&mut self, stream_id: u32) -> (bool, Option<String>) {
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

    fn on_error(&mut self, stream_id: Option<u32>, message: String) -> bool {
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

fn apply_background_event(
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

fn apply_background_compaction(path: &Path, task: &mut SessionTask, saved: bool) -> bool {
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

fn cancelled_terminal_text(result: &StreamedResult) -> String {
    let summary = result.summary.replacen(", running", ", cancelled", 1);
    let mut output = result.output.trim_end().to_string();
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str("[cancelled by the user]");
    tool_result_body(&summary, &output)
}

fn interrupted_terminal_text(result: &StreamedResult) -> String {
    let summary = result.summary.replacen(", running", ", interrupted", 1);
    tool_result_body(&summary, &result.output)
}

const fn backend_event_stream_id(event: &BackendEvent) -> Option<u32> {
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

/// One executable colon-command action.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CommandAction {
    Help,
    Compact,
    Think(ReasoningEffort),
    Model { provider: String, model: String },
    Theme { dark: bool },
    AutoCompactToggle,
    AutoCompact { enabled: bool },
    AutoCompactThreshold(u8),
}

/// One candidate shown by the colon command bar.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CommandCandidate {
    label: String,
    detail: String,
    action: CommandAction,
}

/// Model metadata needed to build `:model` candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CommandModel {
    provider: String,
    model: String,
    provider_name: String,
    model_name: String,
}

/// Active bottom-docked command bar state.
struct CommandLine {
    input: Entity<TextareaState>,
    _subscription: Subscription,
    selected: usize,
    error: Option<String>,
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

pub struct RinView {
    session: Session,
    current_session: Option<PathBuf>,
    session_tree: Vec<SessionNode>,
    pinned_dirs: Vec<String>,
    mcp_configs: Vec<McpConfig>,
    mcp_status: HashMap<String, McpStatus>,
    sheet_form: Option<SheetForm>,
    mcp_form: Option<McpForm>,
    delete_confirm: Option<DeleteTarget>,
    multi_select: bool,
    checked_sessions: BTreeSet<PathBuf>,
    input: Entity<TextareaState>,
    command_line: Option<CommandLine>,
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
    context_view: ContextViewState,
    stick: bool,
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
    management: ManagementState,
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
    fn subscribe_window_keys(cx: &mut Context<'_, Self>) -> Subscription {
        let view = cx.weak_entity();
        cx.intercept_keystrokes(move |event, window, cx| {
            let handled = view
                .update(cx, |view, cx| {
                    view.on_completion_key(event, window, cx)
                        || view.on_navigation_key(event, window, cx)
                })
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
                .placeholder("Queue. Enter sends, Shift+Enter adds a newline.")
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
        let slash_subscription = Self::subscribe_window_keys(cx);
        let (threshold, threshold_subscription) = Self::new_threshold_state(cx);
        let quit_subscription = Self::quit_subscription(cx);
        let (bounds_subscription, appearance_subscription, activation_subscription) =
            Self::window_subscriptions(window, cx);
        let (pinned_dirs, pinned_error) = pinned_directories_or_error();
        let mcp_configs = mcp::load_configs();
        let focus = cx.focus_handle();
        let context_list = context_list_for(&startup.session);
        let mut usage = sample::UsageCache::new(&startup.session);
        usage.set_tail(usage_tail_for(&startup.session));
        // The first frame measures Markdown after the initial scroll request, so one follow-up pass keeps the bottom pinned.
        cx.on_next_frame(window, move |this, window, cx| {
            this.finish_startup(window, cx, start_minimized);
        });
        let mut view = Self {
            context_view: ContextViewState::for_elements(startup.session.elements.len()),
            session: startup.session,
            current_session: startup.path,
            session_tree: startup.tree,
            pinned_dirs,
            mcp_configs,
            mcp_status: HashMap::new(),
            sheet_form: None,
            mcp_form: None,
            delete_confirm: None,
            multi_select: false,
            checked_sessions: BTreeSet::new(),
            input,
            command_line: None,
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
            stick: true,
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
            management: ManagementState::default(),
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

    fn finish_startup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        start_minimized: bool,
    ) {
        Self::start_mcp_status_poll(cx);
        Self::start_index_status_poll(cx);
        self.focus.focus(window, cx);
        self.sync_window_state(window, cx);
        if start_minimized {
            self.window.minimized = true;
            self.persist_ui_state();
            window.minimize_window();
        }
        if self.stick {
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

    fn on_window_bounds_changed(&mut self, window: &Window, cx: &App) {
        self.sync_window_state(window, cx);
    }

    fn on_window_activation_changed(&mut self, window: &Window) {
        if window.is_window_active() && self.window.minimized {
            self.window.minimized = false;
            self.persist_ui_state();
        }
    }

    fn sync_window_state(&mut self, window: &Window, cx: &App) {
        let metrics = window_metrics(window, cx);
        let tiling = self.window_style == WindowStyle::TilingWm;
        let changed = (metrics.width - self.window.width).abs() >= f32::EPSILON
            || (metrics.height - self.window.height).abs() >= f32::EPSILON
            || (!tiling
                && (self.window.x != metrics.x
                    || self.window.y != metrics.y
                    || self.window.display != metrics.display
                    || self.window.maximized != metrics.maximized));
        if !changed {
            return;
        }
        self.window.width = metrics.width;
        self.window.height = metrics.height;
        if !tiling {
            self.window.x = metrics.x;
            self.window.y = metrics.y;
            self.window.display = metrics.display;
            self.window.maximized = metrics.maximized;
        }
        self.persist_ui_state();
    }

    fn on_window_appearance_changed(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if self.theme != ThemePreference::System {
            return;
        }
        let dark = theme::appearance_is_dark(window.appearance());
        self.apply_theme(dark, cx);
    }

    fn apply_theme(&mut self, dark: bool, cx: &mut Context<'_, Self>) {
        theme::apply(cx, dark);
        self.markdown = theme::markdown_style(self.zoom);
        cx.notify();
    }

    fn on_cycle_theme(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        self.theme = self.theme.next();
        let dark = self
            .theme
            .resolve(theme::appearance_is_dark(window.appearance()));
        self.apply_theme(dark, cx);
        self.persist_ui_state();
    }

    #[cfg(debug_assertions)]
    fn start_debug_reload_poll(cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DEBUG_RELOAD_POLL).await;
                let Some(trigger) = debug_reload_path() else {
                    continue;
                };
                if !trigger.exists() {
                    continue;
                }
                let _ = fs::remove_file(&trigger);
                if let Some(ack) = debug_reload_ack_path(&trigger) {
                    let _ = fs::write(ack, b"reload");
                }
                let updated = this.update(cx, |view, cx| {
                    view.prepare_debug_reload(cx);
                    cx.quit();
                });
                if updated.is_err() {
                    break;
                }
                break;
            }
        })
        .detach();
    }

    #[cfg(debug_assertions)]
    fn prepare_debug_reload(&mut self, cx: &mut Context<'_, Self>) {
        let playing = self.live.is_some() || self.is_retrying();
        if let Some(path) = debug_resume_path() {
            if playing {
                if let Some(parent) = path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(&path, b"resume");
            } else {
                let _ = fs::remove_file(&path);
            }
        }
        if self.current_session.is_some() {
            self.append_context_element(ElementKind::Hint, None, "Reloaded");
            self.persist_session(cx, false);
            if self.stick {
                self.context_list.scroll_to_end();
            }
        }
        self.persist_ui_state();
    }

    fn persist_ui_state(&self) {
        let state = UiState {
            width: self.window.width,
            height: self.window.height,
            window_x: self.window.x,
            window_y: self.window.y,
            window_display: self.window.display.clone(),
            window_maximized: self.window.maximized,
            window_minimized: self.window.minimized,
            zoom: self.zoom,
            text_width_percent: self.text_width_percent,
            theme: self.theme,
            last_session: self.current_session.clone(),
        };
        if let Err(error) = save_ui_state(&state) {
            eprintln!("rin: cannot save UI state: {error}");
        }
    }

    fn on_input_event(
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
                self.command_line = None;
                self.slash.dismissed = false;
                cx.notify();
            }
        }
    }

    fn on_completion_key(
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

    fn command_candidates(&self, cx: &Context<'_, Self>) -> Vec<CommandCandidate> {
        let text = self
            .command_line
            .as_ref()
            .map_or_else(String::new, |line| line.input.read(cx).value().to_string());
        let models: Vec<CommandModel> = models::available_models(&self.models)
            .into_iter()
            .filter(|entry| self.model_picker_shows(entry))
            .map(|entry| CommandModel {
                provider: entry.provider,
                model: entry.model,
                provider_name: entry.provider_name,
                model_name: entry.model_name,
            })
            .collect();
        filter_command_candidates(command_candidates_for(&models), &text)
    }

    fn open_command_line(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.clear_context_transient();
        self.context_view.last_jump = None;
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 4));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                this.on_command_line_event(event, window, cx);
            },
        );
        input.update(cx, |state, cx| {
            state.set_value(":", window, cx);
            state.set_selected_range(1..1, cx);
            state.focus(window, cx);
        });
        self.command_line = Some(CommandLine {
            input,
            _subscription: subscription,
            selected: 0,
            error: None,
        });
        cx.notify();
    }

    fn on_command_line_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::Change => {
                if let Some(line) = self.command_line.as_mut() {
                    line.selected = 0;
                    line.error = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => self.execute_command_line(window, cx),
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    fn on_command_line_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return false;
        }
        match key.as_str() {
            "escape" => {
                self.command_line = None;
                self.focus.focus(window, cx);
                cx.notify();
                true
            }
            "up" | "down" => {
                let count = self.command_candidates(cx).len();
                if let Some(line) = self.command_line.as_mut()
                    && count > 0
                {
                    line.selected = if key == "up" {
                        (line.selected + count - 1) % count
                    } else {
                        (line.selected + 1) % count
                    };
                    line.error = None;
                }
                cx.notify();
                true
            }
            "enter" => {
                self.execute_command_line(window, cx);
                true
            }
            "tab" => {
                self.accept_command_candidate(window, cx);
                true
            }
            _ => false,
        }
    }

    fn accept_command_candidate(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let candidates = self.command_candidates(cx);
        let selected = self.command_line.as_ref().map_or(0, |line| line.selected);
        let Some(candidate) = candidates.get(selected).cloned() else {
            return;
        };
        let label = candidate.label;
        let cursor = label.len();
        if let Some(line) = self.command_line.as_mut() {
            line.input.update(cx, |state, cx| {
                state.set_value(label, window, cx);
                state.set_selected_range(cursor..cursor, cx);
            });
            line.selected = 0;
            line.error = None;
        }
        cx.notify();
    }

    fn execute_command_line(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let typed = self
            .command_line
            .as_ref()
            .map_or_else(String::new, |line| line.input.read(cx).value().to_string());
        match parse_threshold_command(&typed) {
            Ok(ThresholdCommand::Valid(value)) => {
                self.run_command(CommandAction::AutoCompactThreshold(value), window, cx);
                return;
            }
            Err(message) => {
                if let Some(line) = self.command_line.as_mut() {
                    line.error = Some(message);
                }
                cx.notify();
                return;
            }
            Ok(ThresholdCommand::MissingArgument | ThresholdCommand::NotThreshold) => {}
        }
        let candidates = self.command_candidates(cx);
        let selected = self.command_line.as_ref().map_or(0, |line| line.selected);
        let Some(candidate) = candidates
            .get(selected.min(candidates.len().saturating_sub(1)))
            .cloned()
        else {
            if let Some(line) = self.command_line.as_mut() {
                line.error = Some("No matching command".to_string());
            }
            cx.notify();
            return;
        };
        self.run_command(candidate.action, window, cx);
    }

    fn execute_command_index(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let candidates = self.command_candidates(cx);
        if let Some(candidate) = candidates.get(index).cloned() {
            self.run_command(candidate.action, window, cx);
        }
    }

    fn run_command(
        &mut self,
        action: CommandAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.command_line = None;
        self.clear_context_transient();
        self.context_view.last_jump = None;
        self.focus.focus(window, cx);
        match action {
            CommandAction::Help => {
                self.overlay = Overlay::Help;
            }
            CommandAction::Compact => self.compact_now(window, cx),
            CommandAction::Think(effort) => self.on_effort_pick(effort, cx),
            CommandAction::Model { provider, model } => {
                self.on_model_pick(provider, model, cx);
            }
            CommandAction::Theme { dark } => {
                self.theme = if dark {
                    ThemePreference::Dark
                } else {
                    ThemePreference::Light
                };
                let dark = self
                    .theme
                    .resolve(theme::appearance_is_dark(window.appearance()));
                self.apply_theme(dark, cx);
                self.persist_ui_state();
            }
            CommandAction::AutoCompactToggle => {
                self.settings.auto_compact = !self.settings.auto_compact;
            }
            CommandAction::AutoCompact { enabled } => {
                self.settings.auto_compact = enabled;
            }
            CommandAction::AutoCompactThreshold(value) => {
                if (50..=95).contains(&value) {
                    self.threshold_percent = value;
                    let value = f32::from(value);
                    self.threshold.update(cx, |state, cx| {
                        state.set_value(value, window, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    fn on_navigation_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        if self.delete_confirm.is_some()
            || self.model_picker.is_open()
            || self.effort_menu.is_open()
        {
            return false;
        }
        if self.command_line.is_some() {
            return self.on_command_line_key(event, window, cx);
        }
        if self.overlay == Overlay::Help {
            if key == "escape" && !modifiers.modified() {
                self.overlay = Overlay::None;
                self.focus.focus(window, cx);
                cx.notify();
            }
            return true;
        }
        if self.sheet_form.is_some() {
            return self.on_sheet_form_key(&key, modifiers.modified(), window, cx);
        }
        if self.mcp_form.is_some() {
            return self.on_mcp_form_key(&key, modifiers.modified(), window, cx);
        }
        if self.provider_form.is_some() || self.provider_editor.is_some() {
            return self.on_provider_form_key(&key, modifiers.modified(), window, cx);
        }
        if self.editing.is_some() {
            if !modifiers.modified() && key == "escape" {
                self.cancel_edit(cx);
                self.focus.focus(window, cx);
                cx.notify();
                return true;
            }
            return false;
        }
        let input_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        if modifiers.alt
            && !modifiers.control
            && !modifiers.shift
            && !modifiers.platform
            && !modifiers.function
        {
            if self.overlay == Overlay::Sessions && matches!(key.as_str(), "up" | "down") {
                self.switch_management_region(if key == "up" { -1 } else { 1 }, cx);
                return true;
            }
            return false;
        }
        if self.overlay == Overlay::Sessions {
            if modifiers.control
                && !modifiers.alt
                && !modifiers.shift
                && !modifiers.platform
                && !modifiers.function
            {
                match key.as_str() {
                    "n" => {
                        self.open_management_create(window, cx);
                        return true;
                    }
                    "a" => {
                        self.enter_multi_select_all(cx);
                        return true;
                    }
                    _ => {}
                }
            }
            if !modifiers.modified() && self.handle_management_key(&key, window, cx) {
                return true;
            }
        }
        if self.overlay != Overlay::None && !modifiers.modified() && key == "escape" {
            self.dismiss_overlay(window, cx);
            return true;
        }
        if modifiers.modified() {
            return false;
        }
        match key.as_str() {
            "left" | "right" => {
                if self.overlay == Overlay::None && input_focused {
                    return false;
                }
                let target = if key == "left" {
                    Overlay::Sessions
                } else {
                    Overlay::Models
                };
                self.toggle_overlay_from_navigation(target, window, cx);
                true
            }
            "escape" if self.overlay == Overlay::None && input_focused => {
                self.focus.focus(window, cx);
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn on_sheet_form_key(
        &mut self,
        key: &str,
        modified: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if modified {
            return false;
        }
        match key {
            "escape" => {
                self.sheet_form = None;
                self.focus.focus(window, cx);
                cx.notify();
                true
            }
            "enter" => {
                self.submit_sheet_form(window, cx);
                if self.sheet_form.is_none() && self.overlay == Overlay::Sessions {
                    self.focus.focus(window, cx);
                }
                true
            }
            "tab"
                if self
                    .sheet_form
                    .as_ref()
                    .is_some_and(|form| form.kind == SheetFormKind::NewDirectory) =>
            {
                if let Some(candidate) = self
                    .sheet_form
                    .as_ref()
                    .and_then(|form| form.path_candidates.first().cloned())
                {
                    self.accept_directory_candidate(&candidate, window, cx);
                }
                true
            }
            _ => false,
        }
    }

    fn on_mcp_form_key(
        &mut self,
        key: &str,
        modified: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if modified {
            return false;
        }
        match key {
            "escape" => {
                self.mcp_form = None;
                self.focus.focus(window, cx);
                cx.notify();
                true
            }
            "enter" => {
                self.submit_mcp_form(cx);
                if self.mcp_form.is_none() && self.overlay == Overlay::Sessions {
                    self.focus.focus(window, cx);
                }
                true
            }
            "up" => {
                self.move_mcp_form_focus(-1, window, cx);
                true
            }
            "down" => {
                self.move_mcp_form_focus(1, window, cx);
                true
            }
            _ => false,
        }
    }

    fn on_provider_form_key(
        &mut self,
        key: &str,
        modified: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if modified || key != "escape" {
            return false;
        }
        self.provider_form = None;
        self.provider_editor = None;
        self.provider_refresh = None;
        self.focus.focus(window, cx);
        cx.notify();
        true
    }

    fn move_mcp_form_focus(&self, delta: isize, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(form) = self.mcp_form.as_ref() else {
            return;
        };
        let fields = [
            form.name.clone(),
            form.url.clone(),
            form.start.clone(),
            form.stop.clone(),
            form.process.clone(),
            form.cwd.clone(),
        ];
        let Some(current) = fields
            .iter()
            .position(|field| field.read(cx).focus_handle(cx).is_focused(window))
        else {
            fields[0].update(cx, |state, cx| state.focus(window, cx));
            return;
        };
        let len = fields.len();
        let next = cycle_index(current, len, delta);
        fields[next].update(cx, |state, cx| state.focus(window, cx));
    }

    fn handle_management_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(command) = management_command(key) else {
            return false;
        };
        if self.management.use_keyboard() {
            cx.notify();
        }
        match command {
            ManagementCommand::Up => self.move_management_selection(-1, cx),
            ManagementCommand::Down => self.move_management_selection(1, cx),
            ManagementCommand::Activate => {
                if self.multi_select {
                    self.toggle_management_checked(cx);
                } else {
                    self.activate_management_selected(window, cx);
                }
                true
            }
            ManagementCommand::Delete => {
                self.handle_management_delete_key(window, cx);
                true
            }
            ManagementCommand::Create => {
                self.open_management_create(window, cx);
                true
            }
            ManagementCommand::Edit => {
                if self.multi_select {
                    return false;
                }
                self.edit_management_selected(window, cx);
                true
            }
            ManagementCommand::ToggleMultiSelect => {
                self.on_toggle_multi_select(cx);
                true
            }
            ManagementCommand::Pause => {
                self.pause_management_selected(cx);
                true
            }
            ManagementCommand::CancelDelete => {
                if self.management.delete_pending.take().is_some() {
                    cx.notify();
                    true
                } else {
                    false
                }
            }
        }
    }

    fn activate_management_selected(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        let Some(item) = self.selected_management_item() else {
            return;
        };
        match item {
            ManagementItem::Directory(path) => self.on_add_project(&path, cx),
            ManagementItem::InternalMcp(name) | ManagementItem::McpConfig(name) => {
                self.on_add_mcp(&name, cx);
            }
            ManagementItem::SessionFolder(path) => self.on_toggle_folder(path, cx),
            ManagementItem::Session(path) => self.open_session(path, window, cx),
        }
    }

    fn open_management_create(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let _ = self.management.use_keyboard();
        self.management.delete_pending = None;
        let kind = match self.management.region {
            ManagementRegion::Directories => SheetFormKind::NewDirectory,
            ManagementRegion::Mcp => SheetFormKind::NewMcp,
            ManagementRegion::Sessions => SheetFormKind::NewSession,
        };
        self.on_toggle_sheet_form(kind, window, cx);
    }

    fn edit_management_selected(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        let Some(item) = self.selected_management_item() else {
            return;
        };
        if !management_item_editable(&item) {
            return;
        }
        match item {
            ManagementItem::McpConfig(name) => self.on_edit_mcp(&name, window, cx),
            ManagementItem::Session(path) => self.start_rename(path, window, cx),
            _ => {}
        }
    }

    fn pause_management_selected(&mut self, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        let Some(ManagementItem::Session(path)) = self.selected_management_item() else {
            return;
        };
        if self.session_is_running(&path) {
            self.pause_session(&path, cx);
        }
    }

    fn toggle_management_checked(&mut self, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        if let Some(ManagementItem::Session(path)) = self.selected_management_item() {
            self.on_toggle_checked(path, cx);
        } else {
            cx.notify();
        }
    }

    fn enter_multi_select_all(&mut self, cx: &mut Context<'_, Self>) {
        let _ = self.management.use_keyboard();
        self.multi_select = true;
        self.management.region = ManagementRegion::Sessions;
        self.management.scroll_pending = true;
        self.management.delete_pending = None;
        self.sheet_form = None;
        self.mcp_form = None;
        self.on_select_all_sessions(cx);
    }

    fn handle_management_delete_key(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.multi_select {
            let paths: Vec<PathBuf> = self.checked_sessions.iter().cloned().collect();
            if paths.is_empty() {
                self.management.delete_pending = None;
                cx.notify();
                return;
            }
            let selected = ManagementDeletePending::Sessions(paths);
            if let Some(ManagementDeletePending::Sessions(paths)) =
                arm_or_confirm_delete(&mut self.management.delete_pending, selected)
            {
                self.delete_sessions(&paths, window, cx);
            }
            cx.notify();
            return;
        }
        let Some(item) = self.selected_management_item() else {
            self.management.delete_pending = None;
            return;
        };
        if !management_item_deletable(&item) {
            self.management.delete_pending = None;
            cx.notify();
            return;
        }
        let selected = ManagementDeletePending::Item(item);
        if let Some(ManagementDeletePending::Item(item)) =
            arm_or_confirm_delete(&mut self.management.delete_pending, selected)
        {
            match item {
                ManagementItem::Directory(path) => {
                    if let Some(index) = self.pinned_dirs.iter().position(|entry| entry == &path) {
                        self.on_remove_pinned(index, cx);
                    }
                }
                ManagementItem::McpConfig(name) => self.on_delete_mcp(&name, cx),
                ManagementItem::Session(path) => self.delete_sessions(&[path], window, cx),
                _ => {}
            }
        }
        cx.notify();
    }

    fn selected_management_item(&self) -> Option<ManagementItem> {
        let region = self.management.region;
        let index = self.management_selection(region)?;
        self.management_item_at(region, index)
    }

    fn management_item_at(&self, region: ManagementRegion, index: usize) -> Option<ManagementItem> {
        match region {
            ManagementRegion::Directories => self
                .pinned_dirs
                .get(index)
                .cloned()
                .map(ManagementItem::Directory),
            ManagementRegion::Mcp => {
                let internal = internal_mcps();
                if index < internal.len() {
                    internal
                        .get(index)
                        .map(|server| ManagementItem::InternalMcp(server.name.to_string()))
                } else {
                    self.mcp_configs
                        .get(index - internal.len())
                        .map(|config| ManagementItem::McpConfig(config.name.clone()))
                }
            }
            ManagementRegion::Sessions => {
                visible_session_items(&self.session_tree, &self.collapsed_folders)
                    .into_iter()
                    .nth(index)
            }
        }
    }

    fn management_delete_matches(&self, item: &ManagementItem) -> bool {
        delete_pending_matches_item(self.management.delete_pending.as_ref(), item)
    }

    const fn editing_form_open(&self) -> bool {
        self.sheet_form.is_some()
            || self.mcp_form.is_some()
            || self.provider_form.is_some()
            || self.provider_editor.is_some()
    }

    fn management_count(&self, region: ManagementRegion) -> usize {
        match region {
            ManagementRegion::Directories => self.pinned_dirs.len(),
            ManagementRegion::Mcp => internal_mcps().len() + self.mcp_configs.len(),
            ManagementRegion::Sessions => {
                visible_session_node_count(&self.session_tree, &self.collapsed_folders)
            }
        }
    }

    fn management_selection(&self, region: ManagementRegion) -> Option<usize> {
        if self.overlay != Overlay::Sessions || self.management.region != region {
            return None;
        }
        let count = self.management_count(region);
        (count > 0).then(|| self.management.indices[region.index()].min(count - 1))
    }

    fn is_management_row_selected(&self, region: ManagementRegion, index: usize) -> bool {
        self.management.input_mode == ManagementInputMode::Keyboard
            && self.management_selection(region) == Some(index)
    }

    fn activate_management_region(&mut self, region: ManagementRegion, cx: &mut Context<'_, Self>) {
        if self.overlay != Overlay::Sessions {
            return;
        }
        let region_changed = self.management.region != region;
        let mode_changed = self.management.use_mouse();
        self.management.region = region;
        if region_changed || mode_changed {
            cx.notify();
        }
    }

    fn switch_management_region(&mut self, delta: isize, cx: &mut Context<'_, Self>) {
        let next = self.management.region.step(delta);
        if next != self.management.region {
            let _ = self.management.use_keyboard();
            self.management.region = next;
            self.management.scroll_pending = true;
            self.management.delete_pending = None;
            cx.notify();
        }
    }

    fn move_management_selection(&mut self, delta: isize, cx: &mut Context<'_, Self>) -> bool {
        let counts = [
            self.management_count(ManagementRegion::Directories),
            self.management_count(ManagementRegion::Mcp),
            self.management_count(ManagementRegion::Sessions),
        ];
        let Some((region, indices)) = step_management_selection(
            counts,
            self.management.region,
            self.management.indices,
            delta,
        ) else {
            return false;
        };
        let _ = self.management.use_keyboard();
        self.management.region = region;
        self.management.indices = indices;
        self.management.scroll_pending = true;
        self.management.delete_pending = None;
        cx.notify();
        true
    }

    fn note_management_mouse_activity(&mut self, cx: &mut Context<'_, Self>) {
        if self.overlay == Overlay::Sessions && self.management.use_mouse() {
            cx.notify();
        }
    }

    fn toggle_overlay_from_navigation(
        &mut self,
        overlay: Overlay,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let closing = self.overlay == overlay;
        self.toggle_overlay(overlay, window, cx);
        if self.overlay == Overlay::Sessions {
            let _ = self.management.use_keyboard();
            self.management.scroll_pending = true;
        }
        if closing && self.overlay == Overlay::None {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn slash_menu(&self, cx: &Context<'_, Self>) -> Option<SlashMenu> {
        if self.slash.dismissed || self.overlay != Overlay::None {
            return None;
        }
        self.raw_slash_menu(cx)
    }

    fn raw_slash_menu(&self, cx: &Context<'_, Self>) -> Option<SlashMenu> {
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

    fn accept_slash_candidate(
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

    fn replace_queue_input(&mut self, text: &str, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.session.input = text.to_string();
        let content = queue_content(text);
        self.input.update(cx, |state, cx| {
            state.set_value(content, window, cx);
        });
        self.slash.selected = 0;
        self.slash.dismissed = true;
        self.refresh_tail_item(CONTEXT_INPUT_ITEM);
    }

    fn refresh_skills(&mut self) {
        self.slash.skills = load_skills(&self.session.front.projects);
        self.slash.selected = 0;
    }

    fn refresh_mcps(&mut self) {
        self.mcp_configs = mcp::load_configs();
        let names: BTreeSet<String> = self
            .mcp_configs
            .iter()
            .map(|config| config.name.clone())
            .collect();
        self.mcp_status.retain(|name, _| names.contains(name));
    }

    fn start_mcp_status_poll(cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(configs) = this.update(cx, |view, _cx| view.mcp_configs.clone()) else {
                    break;
                };
                let statuses = if configs.is_empty() {
                    Vec::new()
                } else {
                    cx.background_executor()
                        .spawn(async move {
                            configs
                                .into_iter()
                                .map(|config| {
                                    let status = mcp::probe_status(&config);
                                    (config.name, status)
                                })
                                .collect::<Vec<_>>()
                        })
                        .await
                };
                let updated = this.update(cx, |view, cx| {
                    let statuses: Vec<(String, McpStatus)> = statuses
                        .into_iter()
                        .filter(|(name, _)| {
                            view.mcp_configs.iter().any(|config| &config.name == name)
                        })
                        .collect();
                    let same = view.mcp_status.len() == statuses.len()
                        && statuses
                            .iter()
                            .all(|(name, status)| view.mcp_status.get(name) == Some(status));
                    if !same {
                        view.mcp_status = statuses.into_iter().collect();
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
                cx.background_executor().timer(MCP_STATUS_POLL).await;
            }
        })
        .detach();
    }

    fn start_index_status_poll(cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let open = this.update(cx, |view, _cx| {
                    (view.overlay == Overlay::Index)
                        .then(|| (view.host, view.port, view.session.front.projects.clone()))
                });
                let Ok(Some((host, port, projects))) = open else {
                    if open.is_err() {
                        break;
                    }
                    cx.background_executor().timer(INDEX_POLL).await;
                    continue;
                };
                let report = cx
                    .background_executor()
                    .spawn(async move { client::query_index_status(host, port, &projects) })
                    .await;
                let updated = this.update(cx, |view, cx| {
                    if view.overlay != Overlay::Index {
                        return true;
                    }
                    match report {
                        Ok(report) => {
                            let same = view.index_report.as_ref() == Some(&report);
                            view.index_error = None;
                            view.index_report = Some(report);
                            if !same {
                                cx.notify();
                            }
                        }
                        Err(error) => {
                            let same = view.index_error.as_deref() == Some(error.as_str());
                            view.index_error = Some(error);
                            if !same {
                                cx.notify();
                            }
                        }
                    }
                    true
                });
                if updated.is_err() {
                    break;
                }
                cx.background_executor().timer(INDEX_POLL).await;
            }
        })
        .detach();
    }

    fn refresh_usage_tail(&self) {
        let tail = usage_tail_for(&self.session);
        self.usage.borrow_mut().set_tail(tail);
    }

    fn on_jump_click(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.stick = true;
        self.context_list.scroll_to_end();
        cx.notify();
    }

    fn on_key_down(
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
            return;
        }
        if key == "escape" && (self.model_picker.is_open() || self.effort_menu.is_open()) {
            cx.stop_propagation();
            self.model_picker = MenuState::Closed;
            self.effort_menu = MenuState::Closed;
            cx.notify();
            return;
        }
        if self.context_scroll_active(window, cx) && self.on_context_scroll_key(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        if event.keystroke.modifiers.modified()
            || self.overlay != Overlay::Sessions
            || self.editing_form_open()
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

    fn on_request_delete(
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

    fn cancel_delete(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.delete_confirm.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(target) = self.delete_confirm.take() else {
            return;
        };
        match target {
            DeleteTarget::Element(index) => {
                if self.remove_context_element(index).is_some() {
                    self.folds.clear();
                    if self
                        .pending_question
                        .as_ref()
                        .is_some_and(|pending| index <= pending.element)
                    {
                        self.pending_question = None;
                        self.selected_options.clear();
                    }
                    self.save_current_session(cx);
                }
            }
        }
        self.editing = None;
        self.focus.focus(window, cx);
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    fn on_cycle_lock(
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

    fn on_request_click(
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

    fn on_select_option(&mut self, key: OptionKey, cx: &mut Context<'_, Self>) {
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

    fn on_threshold_event(&mut self, event: &SliderEvent, cx: &mut Context<'_, Self>) {
        if let SliderEvent::Change(value) = event {
            self.threshold_percent = format!("{:.0}", value.end()).parse().unwrap_or(80);
            cx.notify();
        }
    }

    fn on_effort_pick(&mut self, effort: ReasoningEffort, cx: &mut Context<'_, Self>) {
        self.effort_menu = MenuState::Closed;
        if self.selection.effort != effort {
            self.selection.effort = effort;
            self.persist_selection(cx);
            self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
        }
        cx.notify();
    }

    fn persist_models(&mut self) -> Result<(), String> {
        self.models.selected = Some(self.selection.clone());
        models::save_models_config(&self.models)
    }

    fn persist_selection(&mut self, cx: &mut Context<'_, Self>) {
        if let Err(error) = self.persist_models() {
            self.show_error(error, cx);
        }
    }

    fn context_window_tokens(&self) -> u64 {
        models::find_model(
            &self.models,
            &self.selection.provider,
            &self.selection.model,
        )
        .map_or_else(
            || u64::from(models::DEFAULT_CONTEXT_WINDOW),
            |entry| u64::from(entry.context_window),
        )
    }

    fn model_picker_shows(&self, entry: &ModelEntry) -> bool {
        if entry.provider == self.selection.provider {
            return true;
        }
        models::builtin_provider(&entry.provider).is_none_or(|provider| {
            provider.id == "deepseek" || models::builtin_api_key(&self.models, provider).is_some()
        })
    }

    fn on_model_pick(&mut self, provider: String, model: String, cx: &mut Context<'_, Self>) {
        self.model_picker = MenuState::Closed;
        self.effort_menu = MenuState::Closed;
        if self.selection.provider == provider && self.selection.model == model {
            cx.notify();
            return;
        }
        self.selection.provider = provider;
        self.selection.model = model;
        self.persist_selection(cx);
        self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
        cx.notify();
    }

    fn on_toggle_provider_form(
        &mut self,
        kind: ProviderFormKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_form
            .as_ref()
            .is_some_and(|form| form.kind == kind)
        {
            self.provider_form = None;
            cx.notify();
            return;
        }
        let name = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Provider name")
                .default_value(kind.default_name())
        });
        let base_url = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Base URL")
                .default_value(kind.default_base_url())
        });
        let api_key = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("API key, optional for local endpoints")
        });
        let mut subscriptions = Vec::new();
        for input in [&name, &base_url, &api_key] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    this.on_provider_form_event(input, event, window, cx);
                },
            ));
        }
        api_key.update(cx, |state, cx| state.focus(window, cx));
        let id = self.next_form_id;
        self.next_form_id = self.next_form_id.wrapping_add(1).max(1);
        self.provider_form = Some(ProviderForm {
            id,
            kind,
            name,
            base_url,
            api_key,
            fetching: false,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn on_provider_form_event(
        &mut self,
        _input: &Entity<TextareaState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_provider_form(cx),
            InputEvent::Change => {
                if let Some(form) = self.provider_form.as_mut() {
                    form.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    fn submit_provider_form(&mut self, cx: &mut Context<'_, Self>) {
        let Some(form) = self.provider_form.as_ref() else {
            return;
        };
        if form.fetching {
            return;
        }
        let id = form.id;
        let kind = form.kind;
        let name = form.name.read(cx).value().trim().to_string();
        let base_url = form.base_url.read(cx).value().trim().to_string();
        let key_value = form.api_key.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.set_provider_form_error("Provider name is required".to_string(), cx);
            return;
        }
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            self.set_provider_form_error(
                "Base URL must start with http:// or https://".to_string(),
                cx,
            );
            return;
        }
        if let Some(form) = self.provider_form.as_mut() {
            form.fetching = true;
            form.error = None;
        }
        cx.notify();
        let api_key = (!key_value.is_empty()).then_some(key_value);
        let draft = ProviderDraft {
            id,
            name,
            kind,
            base_url,
            api_key,
        };
        let protocol = draft.kind.protocol();
        let request_base = draft.base_url.clone();
        let request_key = draft.api_key.clone();
        let task = cx.background_spawn(async move {
            models::fetch_models(protocol, &request_base, request_key.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_provider_form(&draft, result, cx);
            }) {
                eprintln!("rin: provider form update dropped: {error}");
            }
        })
        .detach();
    }

    fn finish_provider_form(
        &mut self,
        draft: &ProviderDraft,
        result: Result<Vec<models::FetchedModel>, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_form
            .as_ref()
            .is_none_or(|form| form.id != draft.id)
        {
            return;
        }
        match result {
            Ok(fetched) if fetched.is_empty() => {
                if let Some(form) = self.provider_form.as_mut() {
                    form.fetching = false;
                    form.error = Some("The endpoint returned no models".to_string());
                }
                cx.notify();
            }
            Ok(fetched) => {
                self.provider_form = None;
                let id = models::unique_provider_id(&draft.name, &self.models);
                let custom = CustomProvider {
                    id: id.clone(),
                    name: draft.name.clone(),
                    protocol: draft.kind.protocol(),
                    base_url: draft.base_url.clone(),
                    api_key: draft.api_key.clone(),
                    models: custom_models_from_fetched(fetched),
                };
                let first_model = custom.models.first().map(|model| model.id.clone());
                self.models.providers.push(custom);
                if let Some(model) = first_model {
                    self.selection = ModelSelection {
                        provider: id,
                        model,
                        effort: self.selection.effort,
                    };
                }
                self.persist_selection(cx);
                self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
                cx.notify();
            }
            Err(error) => {
                if let Some(form) = self.provider_form.as_mut() {
                    form.fetching = false;
                    form.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    fn set_provider_form_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(form) = self.provider_form.as_mut() {
            form.error = Some(message);
        }
        cx.notify();
    }

    fn set_provider_editor_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(editor) = self.provider_editor.as_mut() {
            editor.error = Some(message);
        }
        cx.notify();
    }

    fn on_toggle_builtin_editor(
        &mut self,
        provider: &'static models::BuiltInProvider,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_editor
            .as_ref()
            .is_some_and(|editor| editor.provider == provider.id)
        {
            self.provider_editor = None;
            cx.notify();
            return;
        }
        let saved = self
            .models
            .builtin
            .get(provider.id)
            .and_then(|settings| settings.api_key.clone())
            .unwrap_or_default();
        let api_key = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder(format!(
                    "API key or {} environment variable",
                    provider.api_key_env
                ))
                .default_value(saved)
        });
        let subscription = cx.subscribe_in(
            &api_key,
            window,
            |this, _input, event: &InputEvent, _window, cx| {
                this.on_provider_editor_event(event, cx);
            },
        );
        api_key.update(cx, |state, cx| state.focus(window, cx));
        let id = self.next_form_id;
        self.next_form_id = self.next_form_id.wrapping_add(1).max(1);
        self.provider_editor = Some(BuiltInEditor {
            id,
            provider: provider.id,
            api_key,
            fetching: false,
            error: None,
            _subscriptions: vec![subscription],
        });
        cx.notify();
    }

    fn on_provider_editor_event(&mut self, event: &InputEvent, cx: &mut Context<'_, Self>) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_builtin_editor(cx),
            InputEvent::Change => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    fn submit_builtin_editor(&mut self, cx: &mut Context<'_, Self>) {
        let Some(editor) = self.provider_editor.as_ref() else {
            return;
        };
        if editor.fetching {
            return;
        }
        let Some(provider) = models::builtin_provider(editor.provider) else {
            return;
        };
        let id = editor.id;
        let key = editor.api_key.read(cx).value().trim().to_string();
        let api_key = (!key.is_empty()).then_some(key);
        if let Some(settings) = self.models.builtin.get_mut(provider.id) {
            settings.api_key.clone_from(&api_key);
        } else if api_key.is_some() {
            self.models.builtin.insert(
                provider.id.to_string(),
                BuiltInConfig {
                    api_key: api_key.clone(),
                    models: Vec::new(),
                },
            );
        }
        if self
            .models
            .builtin
            .get(provider.id)
            .is_some_and(|settings| settings.api_key.is_none() && settings.models.is_empty())
        {
            self.models.builtin.remove(provider.id);
        }
        if let Err(error) = self.persist_models() {
            self.set_provider_editor_error(error, cx);
            return;
        }
        let request_key = api_key
            .clone()
            .or_else(|| models::builtin_env_key(provider));
        if let Some(editor) = self.provider_editor.as_mut() {
            editor.fetching = true;
            editor.error = None;
        }
        cx.notify();
        let draft = BuiltInDraft {
            id,
            provider: provider.id,
            api_key,
        };
        let task = cx.background_spawn(async move {
            models::fetch_models(provider.protocol, provider.base_url, request_key.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_builtin_fetch(&draft, result, cx);
            }) {
                eprintln!("rin: provider editor update dropped: {error}");
            }
        })
        .detach();
    }

    fn finish_builtin_fetch(
        &mut self,
        draft: &BuiltInDraft,
        result: Result<Vec<models::FetchedModel>, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_editor
            .as_ref()
            .is_none_or(|editor| editor.id != draft.id)
        {
            return;
        }
        match result {
            Ok(fetched) if fetched.is_empty() => {
                self.set_provider_editor_error("The endpoint returned no models".to_string(), cx);
            }
            Ok(fetched) => {
                let Some(provider) = models::builtin_provider(draft.provider) else {
                    return;
                };
                let merged = models::merge_builtin_models(provider, fetched);
                let entry = self
                    .models
                    .builtin
                    .entry(provider.id.to_string())
                    .or_default();
                entry.api_key.clone_from(&draft.api_key);
                entry.models = merged;
                let missing_selection = self.selection.provider == provider.id
                    && models::find_model(
                        &self.models,
                        &self.selection.provider,
                        &self.selection.model,
                    )
                    .is_none();
                let next_model = missing_selection
                    .then(|| models::provider_models(&self.models, provider))
                    .and_then(|entries| entries.into_iter().next())
                    .map(|entry| entry.model);
                let selection_changed = next_model.is_some();
                if let Some(model) = next_model {
                    self.selection.model = model;
                }
                match self.persist_models() {
                    Ok(()) => {
                        self.provider_editor = None;
                        if selection_changed {
                            self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
                        }
                        cx.notify();
                    }
                    Err(error) => self.set_provider_editor_error(error, cx),
                }
            }
            Err(error) => self.set_provider_editor_error(error, cx),
        }
    }

    fn refresh_custom_provider(&mut self, provider_id: &str, cx: &mut Context<'_, Self>) {
        let Some(provider) = self
            .models
            .providers
            .iter()
            .find(|provider| provider.id == provider_id)
        else {
            return;
        };
        if self
            .provider_refresh
            .as_ref()
            .is_some_and(|refresh| refresh.fetching)
        {
            return;
        }
        let protocol = provider.protocol;
        let base_url = provider.base_url.clone();
        let api_key = provider.api_key.clone();
        let id = provider.id.clone();
        self.provider_refresh = Some(ProviderRefresh {
            provider: id.clone(),
            fetching: true,
            error: None,
        });
        cx.notify();
        let task = cx.background_spawn(async move {
            models::fetch_models(protocol, &base_url, api_key.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_custom_refresh(&id, result, cx);
            }) {
                eprintln!("rin: provider refresh update dropped: {error}");
            }
        })
        .detach();
    }

    fn finish_custom_refresh(
        &mut self,
        provider_id: &str,
        result: Result<Vec<models::FetchedModel>, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_refresh
            .as_ref()
            .is_none_or(|refresh| refresh.provider != provider_id)
        {
            return;
        }
        match result {
            Ok(fetched) if fetched.is_empty() => {
                if let Some(refresh) = self.provider_refresh.as_mut() {
                    refresh.fetching = false;
                    refresh.error = Some("The endpoint returned no models".to_string());
                }
                cx.notify();
            }
            Ok(fetched) => {
                let new_models = custom_models_from_fetched(fetched);
                let first_model = new_models.first().map(|model| model.id.clone());
                let Some(provider) = self
                    .models
                    .providers
                    .iter_mut()
                    .find(|provider| provider.id == provider_id)
                else {
                    self.provider_refresh = None;
                    cx.notify();
                    return;
                };
                provider.models = new_models;
                let missing_selection = self.selection.provider == provider_id
                    && models::find_model(
                        &self.models,
                        &self.selection.provider,
                        &self.selection.model,
                    )
                    .is_none();
                let next_model = missing_selection.then_some(first_model).flatten();
                let selection_changed = next_model.is_some();
                if let Some(model) = next_model {
                    self.selection.model = model;
                }
                self.provider_refresh = None;
                self.persist_selection(cx);
                if selection_changed {
                    self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
                }
                cx.notify();
            }
            Err(error) => {
                if let Some(refresh) = self.provider_refresh.as_mut() {
                    refresh.fetching = false;
                    refresh.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    fn remove_custom_provider(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        let before = self.models.providers.len();
        self.models.providers.retain(|provider| provider.id != id);
        if self.models.providers.len() == before {
            return;
        }
        if self
            .provider_refresh
            .as_ref()
            .is_some_and(|refresh| refresh.provider == id)
        {
            self.provider_refresh = None;
        }
        if self.selection.provider == id {
            let fallback = models::default_selection();
            self.selection = ModelSelection {
                provider: fallback.provider,
                model: fallback.model,
                effort: self.selection.effort,
            };
        }
        self.persist_selection(cx);
        self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
        cx.notify();
    }

    fn toggle_overlay(
        &mut self,
        overlay: Overlay,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.command_line = None;
        self.overlay = if self.overlay == overlay {
            Overlay::None
        } else {
            overlay
        };
        self.management.delete_pending = None;
        self.model_picker = MenuState::Closed;
        self.effort_menu = MenuState::Closed;
        if self.overlay != Overlay::Sessions {
            self.sheet_form = None;
            self.mcp_form = None;
            self.multi_select = false;
            self.checked_sessions.clear();
        }
        if self.overlay != Overlay::Models {
            self.provider_form = None;
            self.provider_editor = None;
            self.provider_refresh = None;
        }
        if self.overlay == Overlay::Sessions {
            let _ = self.management.use_mouse();
            self.refresh_sessions(cx);
            self.refresh_mcps();
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.dismiss_overlay(window, cx);
    }

    fn dismiss_overlay(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.overlay != Overlay::None {
            self.overlay = Overlay::None;
            self.command_line = None;
            self.management.delete_pending = None;
            self.sheet_form = None;
            self.mcp_form = None;
            self.provider_form = None;
            self.provider_editor = None;
            self.provider_refresh = None;
            self.model_picker = MenuState::Closed;
            self.effort_menu = MenuState::Closed;
            self.multi_select = false;
            self.checked_sessions.clear();
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn on_select_permission(&mut self, permission: Permission, cx: &mut Context<'_, Self>) {
        self.session.front.permission = permission;
        self.refresh_usage_tail();
        self.save_current_session(cx);
        self.overlay = Overlay::None;
        cx.notify();
    }

    fn persist_session(&mut self, cx: &mut Context<'_, Self>, report: bool) {
        let Some(path) = self.current_session.clone() else {
            return;
        };
        let queue = self.input.read(cx).value();
        self.session.input = queue.to_string();
        if let Err(error) = self.session.save(&path) {
            if report {
                self.show_error(
                    format!("Cannot save session `{}`: {error}", path.display()),
                    cx,
                );
            } else {
                eprintln!("rin: cannot save session `{}`: {error}", path.display());
            }
        }
    }

    fn save_current_session(&mut self, cx: &mut Context<'_, Self>) {
        self.persist_session(cx, true);
    }

    fn refresh_sessions(&mut self, cx: &mut Context<'_, Self>) {
        let Some(root) = sessions_dir() else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        match list_sessions(&root) {
            Ok(nodes) => self.session_tree = nodes,
            Err(error) => self.show_error(
                format!(
                    "Cannot read sessions directory `{}`: {error}",
                    root.display()
                ),
                cx,
            ),
        }
    }

    fn open_session(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        if self.current_session.as_deref() == Some(path.as_path()) {
            self.overlay = Overlay::None;
            self.sheet_form = None;
            self.mcp_form = None;
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        self.commit_edit(cx);
        if self.is_draft_session() && self.conversation_len() > 0 {
            self.reveal_draft_session(cx);
        }
        self.cancel_compact_stream();
        self.persist_session(cx, true);
        let restored = self.tasks.remove(&path);
        let loaded = if restored.is_some() {
            None
        } else {
            let mut session = match Session::load(&path) {
                Ok(session) => session,
                Err(error) => {
                    self.show_error(
                        format!("Cannot load session `{}`: {error}", path.display()),
                        cx,
                    );
                    return;
                }
            };
            ensure_loaded_opening(&mut session);
            Some(session)
        };
        self.stash_current_task();
        let task = if let Some(task) = restored {
            task
        } else {
            let Some(session) = loaded else {
                return;
            };
            SessionTask {
                session,
                live: None,
                pending_confirm: None,
                pending_question: None,
                pending_compaction: None,
                resume: false,
                error: None,
                retry: None,
            }
        };
        let queue = task.session.input.clone();
        self.input.update(cx, |state, cx| {
            state.set_value(queue_content(&queue), window, cx);
        });
        self.set_session(task.session);
        self.current_session = Some(path);
        self.persist_ui_state();
        self.editing = None;
        self.folds.clear();
        self.selected_options.clear();
        self.sheet_form = None;
        self.mcp_form = None;
        self.delete_confirm = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        self.overlay = Overlay::None;
        self.stick = true;
        self.live = task.live;
        self.pending_confirm = task.pending_confirm;
        self.pending_question = task.pending_question;
        self.pending_compaction = task.pending_compaction;
        if let Some(pending) = self.pending_question.as_ref() {
            self.folds.insert(pending.element, FoldState::Expanded);
        }
        self.resume = task.resume;
        self.error = task.error;
        self.retry = task.retry;
        if self.pending_confirm.is_some() {
            self.refresh_tail_item(CONTEXT_CONFIRM_ITEM);
        }
        if self.error.is_some() {
            self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        }
        if let Some(live) = self.live.as_ref()
            && let Some(result) = live.streamed_result.as_ref()
        {
            let index = result.index;
            self.start_terminal_clock(index, cx);
        }
        self.context_list.scroll_to_end();
        self.focus.focus(window, cx);
        self.request_reindex();
        cx.on_next_frame(window, |this, _window, cx| {
            if this.stick {
                this.context_list.scroll_to_end();
                cx.notify();
            }
        });
        cx.notify();
    }

    fn on_toggle_folder(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        if !self.collapsed_folders.remove(&path) {
            self.collapsed_folders.insert(path);
        }
        cx.notify();
    }

    fn on_add_project(&mut self, path: &str, cx: &mut Context<'_, Self>) {
        if !self
            .session
            .front
            .projects
            .iter()
            .any(|project| project == path)
        {
            self.session.front.projects.push(path.to_string());
            self.refresh_skills();
            self.insert_project_opening(path, cx);
            self.refresh_usage_tail();
            self.save_current_session(cx);
            self.request_reindex();
        }
        self.overlay = Overlay::None;
        self.sheet_form = None;
        self.mcp_form = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        cx.notify();
    }

    fn insert_project_opening(&mut self, path: &str, cx: &mut Context<'_, Self>) {
        if is_ssh_directory(path) {
            return;
        }
        let elements = match build_project_opening(Path::new(path)) {
            Ok(elements) => elements,
            Err(error) => {
                self.show_error(format!("Cannot load opening for `{path}`: {error}"), cx);
                return;
            }
        };
        if elements.is_empty() {
            return;
        }
        self.commit_edit(cx);
        let mut system_index = self
            .session
            .elements
            .iter()
            .take_while(|element| element.kind == ElementKind::System)
            .count();
        let mut skill_index = self
            .session
            .elements
            .iter()
            .position(|element| !matches!(element.kind, ElementKind::System | ElementKind::Skills))
            .unwrap_or(self.session.elements.len());
        for element in elements {
            match element.kind {
                ElementKind::System => {
                    self.insert_context_element(system_index, element);
                    system_index += 1;
                    skill_index += 1;
                }
                ElementKind::Skills => {
                    self.insert_context_element(skill_index, element);
                    skill_index += 1;
                }
                _ => {}
            }
        }
        self.folds.clear();
        self.selected_options.clear();
    }

    fn on_remove_project(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index >= self.session.front.projects.len() {
            return;
        }
        self.commit_edit(cx);
        let path = self.session.front.projects.remove(index);
        self.refresh_skills();
        if !is_ssh_directory(&path) {
            match build_project_opening(Path::new(&path)) {
                Ok(elements) => {
                    for element in elements {
                        if let Some(position) = self.session.elements.iter().position(|candidate| {
                            candidate.kind == element.kind && candidate.body == element.body
                        }) {
                            let _removed = self.remove_context_element(position);
                        }
                    }
                }
                Err(error) => {
                    eprintln!("rin: cannot read opening of `{path}`: {error}");
                }
            }
        }
        self.folds.clear();
        self.selected_options.clear();
        self.refresh_usage_tail();
        self.save_current_session(cx);
        self.request_reindex();
        cx.notify();
    }

    fn on_toggle_sheet_form(
        &mut self,
        kind: SheetFormKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.management.delete_pending = None;
        if kind == SheetFormKind::NewMcp {
            if self.mcp_form.is_some() {
                self.mcp_form = None;
            } else {
                self.open_mcp_form(None, window, cx);
            }
            cx.notify();
            return;
        }
        if self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == kind)
        {
            self.sheet_form = None;
            cx.notify();
            return;
        }
        self.mcp_form = None;
        let placeholder = match kind {
            SheetFormKind::NewSession => "Session name or folder/name (optional)",
            SheetFormKind::NewDirectory => "Absolute path or ssh:// address",
            SheetFormKind::NewMcp => "",
            SheetFormKind::RenameSession => "Session path",
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder(placeholder)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                this.on_sheet_form_event(event, window, cx);
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = Some(SheetForm {
            kind,
            target: None,
            input,
            path_candidates: Vec::new(),
            error: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn on_sheet_form_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_sheet_form(window, cx),
            InputEvent::Change => {
                if let Some(form) = self.sheet_form.as_mut() {
                    form.error = None;
                    if form.kind == SheetFormKind::NewDirectory {
                        let text = form.input.read(cx).value().to_string();
                        form.path_candidates = directory_candidates(&text, home_dir().as_deref());
                    }
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    fn accept_directory_candidate(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(input) = self.sheet_form.as_ref().map(|form| form.input.clone()) else {
            return;
        };
        let cursor = path.len();
        let value = path.to_string();
        input.update(cx, |state, cx| {
            state.set_value(value, window, cx);
            state.set_selected_range(cursor..cursor, cx);
            state.focus(window, cx);
        });
        let candidates = directory_candidates(path, home_dir().as_deref());
        if let Some(form) = self.sheet_form.as_mut() {
            form.path_candidates = candidates;
            form.error = None;
        }
        cx.notify();
    }

    fn submit_sheet_form(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(form) = self.sheet_form.as_ref() else {
            return;
        };
        let kind = form.kind;
        let text = form.input.read(cx).value().trim().to_string();
        match kind {
            SheetFormKind::NewSession => self.create_named_session(&text, window, cx),
            SheetFormKind::NewDirectory => self.create_pinned_directory(&text, cx),
            SheetFormKind::NewMcp => self.submit_mcp_form(cx),
            SheetFormKind::RenameSession => self.rename_session_to(&text, window, cx),
        }
    }

    fn mcp_input(
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        placeholder: &'static str,
        value: &str,
        max_lines: usize,
    ) -> Entity<TextareaState> {
        let value = value.to_string();
        cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, max_lines)
                .placeholder(placeholder)
                .default_value(value)
        })
    }

    fn open_mcp_form(
        &mut self,
        config: Option<McpConfig>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.management.delete_pending = None;
        let (editing, headers, name, url, start, stop, process, cwd) = match config {
            Some(config) => {
                let editing = Some(config.name.clone());
                (
                    editing,
                    config.headers,
                    config.name,
                    config.url,
                    config.start.unwrap_or_default(),
                    config.stop.unwrap_or_default(),
                    config.process.unwrap_or_default(),
                    config.cwd,
                )
            }
            None => (
                None,
                BTreeMap::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                "project".to_string(),
            ),
        };
        let name = Self::mcp_input(window, cx, "Name", &name, 1);
        let url = Self::mcp_input(window, cx, "HTTP address", &url, 2);
        let start = Self::mcp_input(window, cx, "Start command (optional)", &start, 2);
        let stop = Self::mcp_input(window, cx, "Stop command (optional)", &stop, 2);
        let process = Self::mcp_input(window, cx, "Process name (optional)", &process, 1);
        let cwd = Self::mcp_input(
            window,
            cx,
            "Working directory: project or absolute path",
            &cwd,
            2,
        );
        let mut subscriptions = Vec::new();
        for input in [&name, &url, &start, &stop, &process, &cwd] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _input, event: &InputEvent, window, cx| {
                    this.on_mcp_form_event(event, window, cx);
                },
            ));
        }
        name.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = None;
        self.mcp_form = Some(McpForm {
            editing,
            headers,
            name,
            url,
            start,
            stop,
            process,
            cwd,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn on_mcp_form_event(
        &mut self,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_mcp_form(cx),
            InputEvent::Change => {
                if let Some(form) = self.mcp_form.as_mut() {
                    form.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    fn set_mcp_form_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(form) = self.mcp_form.as_mut() {
            form.error = Some(message);
        }
        cx.notify();
    }

    fn submit_mcp_form(&mut self, cx: &mut Context<'_, Self>) {
        let Some(form) = self.mcp_form.as_ref() else {
            return;
        };
        let text = |input: &Entity<TextareaState>| input.read(cx).value().trim().to_string();
        let non_empty = |value: String| (!value.is_empty()).then_some(value);
        let editing = form.editing.clone();
        let headers = form.headers.clone();
        let cwd = match text(&form.cwd) {
            value if value.is_empty() => "project".to_string(),
            value => value,
        };
        let config = McpConfig {
            name: text(&form.name),
            url: text(&form.url),
            headers,
            start: non_empty(text(&form.start)),
            stop: non_empty(text(&form.stop)),
            process: non_empty(text(&form.process)),
            cwd,
        };
        if let Err(errors) = mcp::validate_config(&config) {
            self.set_mcp_form_error(errors.join("; "), cx);
            return;
        }
        let result = editing.map_or_else(
            || create_config(&config),
            |previous| update_config(&previous, &config),
        );
        if let Err(error) = result {
            self.set_mcp_form_error(error, cx);
            return;
        }
        self.refresh_mcps();
        self.mcp_status.insert(config.name, McpStatus::Starting);
        self.mcp_form = None;
        cx.notify();
    }

    fn on_stop_mcp(name: &str, cx: &Context<'_, Self>) {
        let name = name.to_string();
        let task_name = name.clone();
        let task = cx.background_spawn(async move { mcp::stop_server(&task_name) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let updated = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.mcp_status.insert(name, McpStatus::Stopped);
                    cx.notify();
                }
                Err(error) => {
                    view.show_error(format!("Cannot stop MCP server `{name}`: {error}"), cx);
                }
            });
            if let Err(error) = updated {
                eprintln!("rin: MCP stop update dropped: {error}");
            }
        })
        .detach();
    }

    fn on_edit_mcp(&mut self, name: &str, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(config) = self
            .mcp_configs
            .iter()
            .find(|config| config.name == name)
            .cloned()
        else {
            self.show_error(format!("MCP server `{name}` does not exist"), cx);
            return;
        };
        self.open_mcp_form(Some(config), window, cx);
    }

    fn on_delete_mcp(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        if let Err(error) = delete_config(name) {
            self.show_error(error, cx);
            return;
        }
        if self
            .mcp_form
            .as_ref()
            .is_some_and(|form| form.editing.as_deref() == Some(name))
        {
            self.mcp_form = None;
        }
        self.refresh_mcps();
        cx.notify();
    }

    fn on_add_mcp(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        let name = name.to_string();
        if self.mcp_configs.iter().any(|config| config.name == name) {
            self.mcp_status.insert(name.clone(), McpStatus::Starting);
            cx.notify();
        }
        let projects = self.session.front.projects.clone();
        let session_path = self.current_session.clone();
        let task_name = name.clone();
        let task = cx.background_spawn(async move { mcp::usage_for_server(&task_name, &projects) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_add_mcp(&name, session_path.as_deref(), result, cx);
            }) {
                eprintln!("rin: MCP usage update dropped: {error}");
            }
        })
        .detach();
    }

    fn finish_add_mcp(
        &mut self,
        name: &str,
        session_path: Option<&Path>,
        result: Result<String, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.current_session.as_deref() != session_path {
            return;
        }
        let body = match result {
            Ok(body) => body,
            Err(error) => {
                self.show_error(format!("Cannot add MCP usage for `{name}`: {error}"), cx);
                return;
            }
        };
        if self.mcp_configs.iter().any(|config| config.name == name) {
            self.mcp_status
                .insert(name.to_string(), McpStatus::Connected);
        }
        self.commit_edit(cx);
        let element = Element::new(ElementKind::Mcp, None, body).with_mcp(McpRef {
            server: name.to_string(),
        });
        let index = self
            .session
            .elements
            .iter()
            .take_while(|element| {
                matches!(
                    element.kind,
                    ElementKind::System | ElementKind::Skills | ElementKind::Mcp
                )
            })
            .count();
        self.insert_context_element(index, element);
        self.folds.clear();
        self.selected_options.clear();
        self.refresh_usage_tail();
        self.save_current_session(cx);
        self.overlay = Overlay::None;
        self.sheet_form = None;
        self.mcp_form = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    fn create_named_session(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let name = name.trim();
        let Some(root) = sessions_dir() else {
            self.set_form_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        if let Err(error) = fs::create_dir_all(&root) {
            self.set_form_error(
                format!(
                    "Cannot create sessions directory `{}`: {error}",
                    root.display()
                ),
                cx,
            );
            return;
        }
        let (path, leaf) = if name.is_empty() {
            (new_session_draft_path(&root), "untitled".to_string())
        } else {
            let path = match new_session_path(&root, name) {
                Ok(path) => path,
                Err(message) => {
                    self.set_form_error(message, cx);
                    return;
                }
            };
            if let Some(parent) = path.parent()
                && let Err(error) = fs::create_dir_all(parent)
            {
                self.set_form_error(
                    format!(
                        "Cannot create session folder `{}`: {error}",
                        parent.display()
                    ),
                    cx,
                );
                return;
            }
            let leaf = path.file_stem().map_or_else(
                || name.to_string(),
                |stem| stem.to_string_lossy().into_owned(),
            );
            (path, leaf)
        };
        let session = match new_session_document(&leaf) {
            Ok(session) => session,
            Err(message) => {
                self.set_form_error(message, cx);
                return;
            }
        };
        self.commit_edit(cx);
        if self.is_draft_session() && self.conversation_len() > 0 {
            self.reveal_draft_session(cx);
        }
        self.cancel_compact_stream();
        if self.current_session.as_deref() != Some(path.as_path()) {
            self.persist_session(cx, true);
        }
        if let Err(error) = session.save(&path) {
            self.set_form_error(
                format!("Cannot save session `{}`: {error}", path.display()),
                cx,
            );
            return;
        }
        self.stash_current_task();
        let queue = session.input.clone();
        self.input.update(cx, |state, cx| {
            state.set_value(queue_content(&queue), window, cx);
        });
        self.set_session(session);
        self.current_session = Some(path);
        self.persist_ui_state();
        self.editing = None;
        self.folds.clear();
        self.selected_options.clear();
        self.sheet_form = None;
        self.delete_confirm = None;
        self.overlay = Overlay::None;
        self.multi_select = false;
        self.checked_sessions.clear();
        self.refresh_sessions(cx);
        self.request_reindex();
        self.stick = true;
        self.context_list.scroll_to_end();
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn create_pinned_directory(&mut self, raw: &str, cx: &mut Context<'_, Self>) {
        let mut entries = self.pinned_dirs.clone();
        if let Err(message) = add_pinned_directory(&mut entries, raw) {
            self.set_form_error(message, cx);
            return;
        }
        if let Err(error) = save_pinned_directories(&entries) {
            self.set_form_error(format!("Cannot save pinned directories: {error}"), cx);
            return;
        }
        self.pinned_dirs = entries;
        self.sheet_form = None;
        self.mcp_form = None;
        cx.notify();
    }

    fn on_remove_pinned(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        if index >= self.pinned_dirs.len() {
            return;
        }
        let mut entries = self.pinned_dirs.clone();
        entries.remove(index);
        if let Err(error) = save_pinned_directories(&entries) {
            self.show_error(format!("Cannot save pinned directories: {error}"), cx);
            return;
        }
        self.pinned_dirs = entries;
        cx.notify();
    }

    fn browse_directory(window: &Window, cx: &Context<'_, Self>) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select directory".into()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let receiver = match cx.update(|_window, cx| cx.prompt_for_paths(options)) {
                Ok(receiver) => receiver,
                Err(error) => {
                    eprintln!("rin: cannot open directory picker: {error}");
                    return;
                }
            };
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    eprintln!("rin: directory picker failed: {error}");
                    return;
                }
                Err(error) => {
                    eprintln!("rin: directory picker dropped: {error:?}");
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let raw = path.display().to_string();
            if this
                .update(cx, |view, cx| view.create_pinned_directory(&raw, cx))
                .is_err()
            {
                eprintln!("rin: directory picker result dropped: view closed");
            }
        })
        .detach();
    }

    fn browse_attachments(window: &Window, cx: &Context<'_, Self>) {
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

    fn paste_clipboard(&mut self, item: &ClipboardItem, cx: &mut Context<'_, Self>) -> bool {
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

    fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<'_, Self>) {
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

    fn push_pending_attachment(&mut self, attachment: Attachment) -> bool {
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

    fn finish_pending_attachment_change(&self, changed: bool, cx: &mut Context<'_, Self>) {
        if changed {
            self.refresh_tail_item(CONTEXT_INPUT_ITEM);
            if self.stick {
                self.context_list.scroll_to_end();
            }
            cx.notify();
        }
    }

    fn remove_pending_attachment(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index < self.pending_attachments.len() {
            self.pending_attachments.remove(index);
            self.refresh_tail_item(CONTEXT_INPUT_ITEM);
            cx.notify();
        }
    }

    fn start_rename(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        let name = sessions_dir()
            .as_deref()
            .and_then(|root| session_relative_path(root, &path))
            .or_else(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            });
        let Some(name) = name else {
            return;
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .default_value(name)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                this.on_sheet_form_event(event, window, cx);
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = Some(SheetForm {
            kind: SheetFormKind::RenameSession,
            target: Some(path),
            input,
            path_candidates: Vec::new(),
            error: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn rename_session_to(&mut self, name: &str, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(path) = self
            .sheet_form
            .as_ref()
            .and_then(|form| form.target.clone())
        else {
            return;
        };
        let Some(root) = sessions_dir() else {
            self.set_form_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        let renamed = match rename_session(&root, &path, name) {
            Ok(renamed) => renamed,
            Err(message) => {
                self.set_form_error(message, cx);
                return;
            }
        };
        let stem = renamed.file_stem().map_or_else(
            || name.trim().to_string(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        self.rekey_title_stream(&path, &renamed);
        if self.current_session.as_deref() == Some(path.as_path()) {
            self.current_session = Some(renamed);
            self.persist_ui_state();
            self.session.front.desc = Some(stem);
            self.save_current_session(cx);
        } else if let Some(mut task) = self.tasks.remove(&path) {
            task.session.front.desc = Some(stem);
            if let Err(error) = task.session.save(&renamed) {
                eprintln!(
                    "rin: cannot save renamed background session `{}`: {error}",
                    renamed.display()
                );
            }
            self.tasks.insert(renamed, task);
        } else {
            match Session::load(&renamed) {
                Ok(mut session) => {
                    session.front.desc = Some(stem);
                    if let Err(error) = session.save(&renamed) {
                        self.show_error(
                            format!("Cannot save session `{}`: {error}", renamed.display()),
                            cx,
                        );
                    }
                }
                Err(error) => self.show_error(
                    format!("Cannot load session `{}`: {error}", renamed.display()),
                    cx,
                ),
            }
        }
        self.sheet_form = None;
        self.refresh_sessions(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn on_move_session(&mut self, path: &Path, dir: &Path, cx: &mut Context<'_, Self>) {
        let Some(root) = sessions_dir() else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        let moved = match move_session(&root, path, dir) {
            Ok(moved) => moved,
            Err(message) => {
                self.show_error(message, cx);
                return;
            }
        };
        if moved.as_path() == path {
            return;
        }
        self.rekey_title_stream(path, &moved);
        if self.current_session.as_deref() == Some(path) {
            self.current_session = Some(moved.clone());
            self.persist_ui_state();
        }
        if let Some(task) = self.tasks.remove(path) {
            if let Err(error) = task.session.save(&moved) {
                eprintln!(
                    "rin: cannot save moved background session `{}`: {error}",
                    moved.display()
                );
            }
            self.tasks.insert(moved, task);
        }
        self.checked_sessions.clear();
        self.refresh_sessions(cx);
        cx.notify();
    }

    /// Opens the folder of the active session, falling back to the sessions
    /// root when no session is active.
    fn open_session_folder(&mut self, cx: &mut Context<'_, Self>) {
        let dir = self
            .current_session
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(sessions_dir);
        let Some(dir) = dir else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        if let Err(error) = open_directory(&dir) {
            self.show_error(format!("Cannot open `{}`: {error}", dir.display()), cx);
        }
    }

    fn delete_sessions(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.management.delete_pending = None;
        if paths.is_empty() {
            return;
        }
        let current = self.current_session.clone();
        let deleting_current = current
            .as_ref()
            .is_some_and(|current| paths.iter().any(|path| path == current));
        if deleting_current {
            self.commit_edit(cx);
            if self.live.is_some() {
                self.stop_stream(cx);
            }
            self.cancel_title_stream();
            self.cancel_compact_stream();
        } else if self
            .title_stream
            .as_ref()
            .is_some_and(|title| paths.iter().any(|path| path == &title.session))
        {
            self.cancel_title_stream();
        }
        for path in paths {
            if current.as_deref() == Some(path.as_path()) {
                self.tasks.remove(path);
            } else {
                self.stop_background_task(path);
            }
        }
        let mut error_message = None;
        let mut removed_current = false;
        for path in paths {
            match delete_session(path) {
                Ok(()) => {
                    if current.as_deref() == Some(path.as_path()) {
                        removed_current = true;
                    }
                    self.checked_sessions.remove(path);
                }
                Err(message) => {
                    error_message.get_or_insert(message);
                }
            }
        }
        if let Some(message) = error_message {
            self.show_error(message, cx);
        }
        if removed_current {
            self.current_session = None;
            self.set_session(Session::default());
            self.editing = None;
            self.folds.clear();
            self.selected_options.clear();
            self.pending_question = None;
            self.pending_confirm = None;
            self.resume = false;
            self.live = None;
            self.error = None;
            self.retry = None;
            self.refresh_sessions(cx);
            if let Some(next) = first_session_path(&self.session_tree) {
                self.open_session(next, window, cx);
            } else {
                self.create_named_session("", window, cx);
            }
            return;
        }
        self.refresh_sessions(cx);
        cx.notify();
    }

    fn on_toggle_multi_select(&mut self, cx: &mut Context<'_, Self>) {
        let keyboard = self.management.input_mode == ManagementInputMode::Keyboard;
        self.multi_select = !self.multi_select;
        self.management.delete_pending = None;
        if self.multi_select {
            self.sheet_form = None;
            self.management.region = ManagementRegion::Sessions;
            if keyboard {
                self.management.scroll_pending = true;
            }
        } else {
            self.checked_sessions.clear();
        }
        cx.notify();
    }

    fn on_toggle_checked(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        if !self.checked_sessions.remove(&path) {
            self.checked_sessions.insert(path);
        }
        cx.notify();
    }

    fn on_select_all_sessions(&mut self, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        self.checked_sessions = collect_session_paths(&self.session_tree)
            .into_iter()
            .collect();
        cx.notify();
    }

    fn on_deselect_all_sessions(&mut self, cx: &mut Context<'_, Self>) {
        self.management.delete_pending = None;
        self.checked_sessions.clear();
        cx.notify();
    }

    fn set_form_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(form) = self.sheet_form.as_mut() {
            form.error = Some(message);
        }
        cx.notify();
    }

    fn on_begin_edit(
        &mut self,
        target: EditTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.command_line = None;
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

    fn on_edit_event(&mut self, event: &InputEvent, cx: &mut Context<'_, Self>) {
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

    fn commit_edit(&mut self, cx: &mut Context<'_, Self>) {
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

    fn cancel_edit(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(editor) = self.editing.take() {
            let EditTarget::Element(index) = editor.target;
            self.refresh_context_item(index);
            if self.stick {
                self.context_list.scroll_to_end();
            }
            cx.notify();
        }
    }

    fn submit_pending_answer(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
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

    fn toggle_play(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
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

    fn run_slash_command(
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

    fn send_skill_message(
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

    fn send_chat(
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

    fn answer_text(&self, cx: &App) -> Option<String> {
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

    fn reply_confirm(&mut self, allow: bool, cx: &mut Context<'_, Self>) {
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

    fn stop_stream(&mut self, cx: &mut Context<'_, Self>) {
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
    fn finish_terminal_cancelled(&mut self, result: &StreamedResult) {
        let summary = result.summary.replacen(", running", ", cancelled", 1);
        let mut output = result.output.trim_end().to_string();
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str("[cancelled by the user]");
        let body = tool_result_body(&summary, &output);
        self.replace_context_body(result.index, body);
    }

    fn request_reindex(&self) {
        let projects = self.session.front.projects.clone();
        if projects.is_empty() {
            return;
        }
        let host = self.host;
        let port = self.port;
        std::thread::spawn(move || {
            let mut last_error = None;
            for _ in 0..10 {
                match client::connect(host, port) {
                    Ok(mut stream) => {
                        let request = Message::Reindex(ReindexRequest { projects });
                        if let Err(error) = write_message(&mut stream, &request) {
                            eprintln!("rin: cannot send reindex request: {error}");
                        }
                        return;
                    }
                    Err(error) => {
                        last_error = Some(error);
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                }
            }
            if let Some(error) = last_error {
                eprintln!("rin: cannot reach backend to reindex: {error}");
            }
        });
    }

    fn on_backend_event(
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

    fn background_task_path(&self, stream_id: u32) -> Option<PathBuf> {
        self.tasks
            .iter()
            .find(|(_, task)| task.live_matches(stream_id))
            .map(|(path, _)| path.clone())
    }

    fn on_background_event(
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

    fn on_background_question(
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

    const fn has_current_task_state(&self) -> bool {
        self.live.is_some()
            || self.pending_confirm.is_some()
            || self.pending_question.is_some()
            || self.resume
            || self.error.is_some()
            || self.retry.is_some()
    }

    fn stash_current_task(&mut self) {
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

    fn session_is_running(&self, path: &Path) -> bool {
        if self.current_session.as_deref() == Some(path) {
            self.live.is_some() || self.compact_stream.is_some() || self.is_retrying()
        } else {
            self.tasks.get(path).is_some_and(|task| {
                task.live.is_some() || task.retry.as_ref().is_some_and(|retry| retry.active)
            })
        }
    }

    fn pause_background_task(&mut self, path: &Path) {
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

    fn pause_session(&mut self, path: &Path, cx: &mut Context<'_, Self>) {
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

    fn stop_background_task(&mut self, path: &Path) {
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

    fn persist_background_tasks(&self) {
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
    fn finish_live_update(&mut self, cx: &mut Context<'_, Self>) {
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    fn on_live_delta(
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

    fn on_live_hint(&mut self, stream_id: u32, body: &str, cx: &mut Context<'_, Self>) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.append_context_element(ElementKind::Hint, None, body);
        self.finish_live_update(cx);
    }

    fn on_live_compacted(&mut self, stream_id: u32, summary: String) {
        if self.live.as_ref().is_none_or(|live| live.id != stream_id) {
            return;
        }
        self.pending_compaction = Some(summary);
    }

    fn on_live_preparing(&mut self, stream_id: u32, tool: String, cx: &mut Context<'_, Self>) {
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

    fn clear_preparing(&mut self) {
        if self
            .live
            .as_mut()
            .and_then(|live| live.preparing.take())
            .is_some()
        {
            self.refresh_tail_item(CONTEXT_TAIL_ITEM);
        }
    }

    fn on_live_round(&mut self, stream_id: u32) {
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

    fn live_round(&mut self) -> Option<u32> {
        if self.live.as_ref()?.round_pending {
            let round = self.session.next_round();
            if let Some(live) = self.live.as_mut() {
                live.round = round;
                live.round_pending = false;
            }
        }
        self.live.as_ref().map(|live| live.round)
    }

    fn on_live_tool_call(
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
    fn start_terminal_clock(&self, index: usize, cx: &Context<'_, Self>) {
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

    fn on_live_tool_output(&mut self, stream_id: u32, text: &str, cx: &mut Context<'_, Self>) {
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

    fn on_live_tool_result(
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

    fn on_live_question(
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

    fn on_live_queue(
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

    fn on_live_confirm(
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

    fn on_live_done(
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

    fn live_fades(&self, index: usize) -> (bool, bool) {
        let thinking = self.live.as_ref().and_then(|live| live.thinking_index) == Some(index);
        let assistant = self.live.as_ref().and_then(|live| live.assistant_index) == Some(index);
        (thinking, assistant)
    }

    fn ensure_live_element(&mut self, kind: DeltaKind) -> Option<usize> {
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

    fn fail_stream(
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

    fn show_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        self.error = Some(message);
        self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    fn is_retrying(&self) -> bool {
        self.retry.as_ref().is_some_and(|retry| retry.active)
    }

    /// Records a failed request and starts or continues the automatic retry
    /// cycle.
    fn on_request_failed(&mut self, message: String, window: &Window, cx: &mut Context<'_, Self>) {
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
    fn schedule_retry(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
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
    fn start_retry(&mut self, generation: u64, window: &Window, cx: &mut Context<'_, Self>) {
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
    fn cancel_retry(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(retry) = self.retry.as_mut() {
            retry.active = false;
            retry.generation = retry.generation.wrapping_add(1);
        }
        self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        cx.notify();
    }

    fn on_add_retries(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let Some(retry) = self.retry.as_mut() else {
            return;
        };
        retry.add(RETRY_ADD);
        self.schedule_retry(window, cx);
    }

    fn is_draft_session(&self) -> bool {
        let Some(root) = sessions_dir() else {
            return false;
        };
        let draft = new_session_draft_path(&root);
        self.current_session.as_deref() == Some(draft.as_path())
    }

    fn reveal_draft_session(&mut self, cx: &mut Context<'_, Self>) {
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

    fn needs_ai_title(&self) -> bool {
        self.session_title() == "untitled"
    }

    fn rekey_title_stream(&mut self, old: &Path, new: &Path) {
        if let Some(title) = self.title_stream.as_mut()
            && title.session.as_path() == old
        {
            title.session = new.to_path_buf();
        }
    }

    fn reveal_draft_if_current(&mut self, path: &Path, cx: &mut Context<'_, Self>) {
        if self.current_session.as_deref() == Some(path) {
            self.reveal_draft_session(cx);
        }
    }

    fn maybe_start_title_stream(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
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

    fn start_title_stream(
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

    fn on_title_event(&mut self, event: BackendEvent, window: &Window, cx: &mut Context<'_, Self>) {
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

    fn start_next_title_stream(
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

    fn conversation_len(&self) -> usize {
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

    fn compact_now(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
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

    fn start_compact(&mut self, continue_after: bool, window: &Window, cx: &mut Context<'_, Self>) {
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

    fn on_compact_event(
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

    fn cancel_compact_stream(&mut self) {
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

    fn apply_compaction(
        &mut self,
        stream: &CompactStream,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_compaction_summary(&stream.buffer, stream.continue_after, window, cx);
    }

    fn apply_compaction_summary(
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
        self.stick = true;
        self.focus.focus(window, cx);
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

    fn fork_session(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.fork_session_at(None, window, cx);
    }

    fn fork_session_at(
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

    fn usage_slices(&self) -> [sample::UsageSlice; 7] {
        self.usage.borrow().slices(self.context_window_tokens())
    }

    fn usage_percent(&self) -> u8 {
        sample::usage_percent(&self.usage_slices(), self.context_window_tokens())
    }

    fn apply_ai_title(&mut self, path: &Path, raw: &str, cx: &mut Context<'_, Self>) {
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

    fn cancel_title_stream(&mut self) {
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

    fn set_session(&mut self, session: Session) {
        self.session = session;
        self.context_view
            .reset_for_elements(self.session.elements.len());
        self.pending_attachments.clear();
        self.model_picker = MenuState::Closed;
        self.effort_menu = MenuState::Closed;
        self.refresh_skills();
        self.slash.dismissed = false;
        self.usage.borrow_mut().reset(&self.session);
        self.refresh_usage_tail();
        self.context_list
            .reset(self.session.elements.len() + CONTEXT_TRAILING_ITEMS);
        self.context_list.set_follow_mode(FollowMode::Tail);
    }

    fn refresh_context_item(&self, index: usize) {
        if index < self.context_list.item_count() {
            self.context_list.remeasure_items(index..index + 1);
        }
    }

    fn refresh_tail_item(&self, slot: usize) {
        self.refresh_context_item(self.session.elements.len() + slot);
    }

    fn insert_context_element(&mut self, index: usize, element: Element) {
        let index = index.min(self.session.elements.len());
        self.session.elements.insert(index, element);
        self.context_view.inserted(index);
        if let Some(inserted) = self.session.elements.get(index) {
            self.usage.borrow_mut().insert(index, inserted);
        }
        self.context_list.splice(index..index, 1);
    }

    fn append_context_element(
        &mut self,
        kind: ElementKind,
        round: Option<u32>,
        body: impl Into<String>,
    ) -> usize {
        self.append_context_element_with(Element::new(kind, round, body))
    }

    fn append_context_element_with(&mut self, mut element: Element) -> usize {
        stamp_element_timing(&self.session.elements, &mut element);
        let index = self.session.elements.len();
        self.insert_context_element(index, element);
        index
    }

    fn next_user_timing(&self) -> Timing {
        let at_ms = now_ms();
        let since_ms = self
            .session
            .elements
            .iter()
            .rev()
            .find_map(|element| element.timing)
            .map(|timing| at_ms.saturating_sub(timing.at_ms));
        Timing::at(at_ms, since_ms)
    }

    fn remove_context_element(&mut self, index: usize) -> Option<Element> {
        if index >= self.session.elements.len() {
            return None;
        }
        self.context_list.splice(index..index + 1, 0);
        let removed = self.session.elements.remove(index);
        self.context_view
            .removed(index, self.session.elements.len());
        self.usage.borrow_mut().remove(index);
        Some(removed)
    }

    fn replace_context_body(&mut self, index: usize, body: String) {
        let Some(element) = self.session.elements.get_mut(index) else {
            return;
        };
        element.body = body;
        if let Some(element) = self.session.elements.get(index) {
            self.usage.borrow_mut().replace(index, element);
        }
        self.refresh_context_item(index);
    }

    fn append_context_text(&mut self, index: usize, text: &str) {
        let Some(element) = self.session.elements.get_mut(index) else {
            return;
        };
        element.body.push_str(text);
        self.usage.borrow_mut().append(index, text);
        self.refresh_context_item(index);
    }

    fn clear_error(&mut self) {
        if self.error.take().is_some() {
            self.refresh_tail_item(CONTEXT_ERROR_ITEM);
        }
    }

    fn clear_pending_confirm(&mut self) {
        if self.pending_confirm.take().is_some() {
            self.refresh_tail_item(CONTEXT_CONFIRM_ITEM);
        }
    }

    fn set_pending_confirm(&mut self, confirm: PendingConfirm) {
        self.pending_confirm = Some(confirm);
        self.refresh_tail_item(CONTEXT_CONFIRM_ITEM);
    }

    fn fold_state(&self, index: usize, element: &Element) -> FoldState {
        self.folds
            .get(&index)
            .copied()
            .unwrap_or_else(|| default_fold(element))
    }

    fn cycle_fold(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        let Some(element) = self.session.elements.get(index) else {
            return;
        };
        let next = self.fold_state(index, element).next();
        self.folds.insert(index, next);
        self.refresh_context_item(index);
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    fn context_scroll_active(&self, window: &Window, cx: &Context<'_, Self>) -> bool {
        self.overlay == Overlay::None
            && self.command_line.is_none()
            && self.editing.is_none()
            && !self.editing_form_open()
            && !self.model_picker.is_open()
            && !self.effort_menu.is_open()
            && !self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn on_context_scroll_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        if is_context_interrupt_shortcut(
            &key,
            modifiers.control,
            modifiers.alt || modifiers.shift || modifiers.platform || modifiers.function,
        ) {
            self.interrupt_current_session(cx);
            return true;
        }
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return false;
        }
        if key == ":" || (key == ";" && modifiers.shift) {
            self.open_command_line(window, cx);
            return true;
        }
        if key == "shift" {
            self.cycle_context_scroll_speed(cx);
            return true;
        }
        if modifiers.shift {
            if matches!(key.as_str(), "up" | "down" | "pageup" | "pagedown") {
                self.cycle_context_scroll_speed(cx);
                return true;
            }
            if is_context_input_edit_shortcut(&key, true) {
                self.focus_input_editor(window, cx);
                return true;
            }
            return false;
        }
        if is_context_element_edit_key(&key) {
            self.edit_selected_context_element(window, cx);
            return true;
        }
        match key.as_str() {
            "up" => self.handle_context_direction(ScrollDirection::Up, event.is_held, cx),
            "down" => self.handle_context_direction(ScrollDirection::Down, event.is_held, cx),
            "pageup" => {
                self.page_context_scroll(ScrollDirection::Up, cx);
                true
            }
            "pagedown" => {
                self.page_context_scroll(ScrollDirection::Down, cx);
                true
            }
            "enter" => {
                self.continue_playback(window, cx);
                true
            }
            "space" => {
                self.fold_selected_context_element(cx);
                true
            }
            "d" => {
                self.handle_context_delete_key(window, cx);
                true
            }
            "f" => {
                self.handle_context_fork_key(window, cx);
                true
            }
            "escape" => self.cancel_context_pending(cx),
            _ => false,
        }
    }

    fn cycle_context_scroll_speed(&mut self, cx: &mut Context<'_, Self>) {
        self.context_view.speed = self.context_view.speed.next();
        cx.notify();
    }

    fn interrupt_current_session(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(path) = self.current_session.clone() {
            self.pause_session(&path, cx);
        } else if self.live.is_some() {
            self.stop_stream(cx);
        } else if self.compact_stream.is_some() {
            self.cancel_compact_stream();
            cx.notify();
        } else if self.is_retrying() {
            self.cancel_retry(cx);
        }
    }

    fn continue_playback(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.clear_context_transient();
        self.context_view.last_jump = None;
        if self.live.is_none() && self.compact_stream.is_none() && !self.is_retrying() {
            if self.input.read(cx).value().trim().is_empty() && self.conversation_len() > 0 {
                self.resume = true;
            }
            self.toggle_play(window, cx);
        }
    }

    fn handle_context_direction(
        &mut self,
        direction: ScrollDirection,
        held: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let now = Instant::now();
        self.clear_context_transient();
        if held {
            self.context_view.last_jump = None;
            let distance = context_smooth_distance(self.context_view.speed);
            self.scroll_context_by(direction, distance, cx);
            return true;
        }
        if is_context_double_press(self.context_view.last_jump, direction, now) {
            self.context_view.last_jump = None;
            self.jump_context_extreme(direction, cx);
        } else {
            self.context_view.last_jump = Some((direction, now));
            self.step_context_selection(direction, cx);
        }
        true
    }

    fn step_context_selection(&mut self, direction: ScrollDirection, cx: &mut Context<'_, Self>) {
        let len = self.session.elements.len();
        let Some(next) = step_context_index(self.context_view.selected, len, direction) else {
            self.set_context_selection(None);
            cx.notify();
            return;
        };
        self.set_context_selection(Some(next));
        self.context_list.scroll_to_reveal_item(next);
        cx.notify();
    }

    fn page_context_scroll(&mut self, direction: ScrollDirection, cx: &mut Context<'_, Self>) {
        self.clear_context_transient();
        self.context_view.last_jump = None;
        let viewport = self.context_list.viewport_bounds().size.height;
        let distance = context_page_distance(viewport);
        self.scroll_context_by(direction, distance, cx);
    }

    fn scroll_context_by(
        &mut self,
        direction: ScrollDirection,
        distance: Pixels,
        cx: &mut Context<'_, Self>,
    ) {
        let distance = match direction {
            ScrollDirection::Up => -distance,
            ScrollDirection::Down => distance,
        };
        self.context_list.scroll_by(distance);
        self.sync_context_selection_to_viewport();
        cx.notify();
    }

    fn jump_context_extreme(&mut self, direction: ScrollDirection, cx: &mut Context<'_, Self>) {
        let len = self.session.elements.len();
        self.clear_context_transient();
        match direction {
            ScrollDirection::Up => {
                if len > 0 {
                    self.context_list.scroll_to_reveal_item(0);
                }
                self.set_context_selection((len > 0).then_some(0));
            }
            ScrollDirection::Down => {
                self.context_list.scroll_to_end();
                self.set_context_selection(len.checked_sub(1));
            }
        }
        self.ensure_context_selection_visible();
        cx.notify();
    }

    fn set_context_selection(&mut self, selected: Option<usize>) {
        let previous = self.context_view.selected;
        if previous == selected {
            return;
        }
        self.context_view.selected = selected;
        self.context_view.delete_pending = None;
        self.context_view.fork_pending = None;
        if let Some(index) = previous {
            self.refresh_context_item(index);
        }
        if let Some(index) = selected {
            self.refresh_context_item(index);
        }
    }

    fn sync_context_selection_to_viewport(&mut self) {
        let len = self.session.elements.len();
        if len == 0 {
            self.set_context_selection(None);
            return;
        }
        let top = self.context_list.logical_scroll_top().item_ix.min(len - 1);
        self.set_context_selection(Some(top));
        self.ensure_context_selection_visible();
    }

    fn ensure_context_selection_visible(&self) {
        let Some(index) = self.context_view.selected else {
            return;
        };
        if index >= self.session.elements.len() {
            return;
        }
        let viewport = self.context_list.viewport_bounds();
        if let Some(bounds) = self.context_list.bounds_for_item(index)
            && (bounds.bottom() <= viewport.top() || bounds.top() >= viewport.bottom())
        {
            self.context_list.scroll_to_reveal_item(index);
        }
    }

    fn clear_context_transient(&mut self) {
        let had_delete = self.context_view.delete_pending.take().is_some();
        self.context_view.fork_pending = None;
        if had_delete && let Some(index) = self.context_view.selected {
            self.refresh_context_item(index);
        }
    }

    fn fold_selected_context_element(&mut self, cx: &mut Context<'_, Self>) {
        let Some(index) = self.context_view.selected else {
            return;
        };
        if index >= self.session.elements.len() {
            return;
        }
        self.clear_context_transient();
        self.context_view.last_jump = None;
        self.cycle_fold(index, cx);
        if !self.context_list.is_following_tail() {
            self.context_list.scroll_to_reveal_item(index);
        }
        cx.notify();
    }

    fn edit_selected_context_element(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.context_view.selected else {
            self.focus_input_editor(window, cx);
            return;
        };
        if index >= self.session.elements.len() {
            return;
        }
        self.clear_context_transient();
        self.context_view.last_jump = None;
        self.on_begin_edit(EditTarget::Element(index), window, cx);
    }

    fn focus_input_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.command_line = None;
        self.clear_context_transient();
        self.context_view.last_jump = None;
        self.input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn handle_context_delete_key(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.context_view.selected else {
            self.clear_context_transient();
            return;
        };
        if index >= self.session.elements.len() || self.live.is_some() {
            self.clear_context_transient();
            cx.notify();
            return;
        }
        self.context_view.fork_pending = None;
        self.context_view.last_jump = None;
        if self.context_view.delete_pending == Some(index) {
            self.context_view.delete_pending = None;
            self.delete_context_element(index, window, cx);
        } else {
            self.context_view.delete_pending = Some(index);
            self.refresh_context_item(index);
            cx.notify();
        }
    }

    fn delete_context_element(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.delete_confirm = Some(DeleteTarget::Element(index));
        self.confirm_delete(window, cx);
        self.focus.focus(window, cx);
        if let Some(selected) = self.context_view.selected {
            self.refresh_context_item(selected);
        }
        self.ensure_context_selection_visible();
        cx.notify();
    }

    fn handle_context_fork_key(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(index) = self.context_view.selected else {
            self.clear_context_transient();
            return;
        };
        if index >= self.session.elements.len() || self.live.is_some() {
            self.clear_context_transient();
            cx.notify();
            return;
        }
        if self.context_view.delete_pending.take().is_some() {
            self.refresh_context_item(index);
        }
        self.context_view.last_jump = None;
        let now = Instant::now();
        if is_context_fork_second(self.context_view.fork_pending, index, now) {
            self.context_view.fork_pending = None;
            self.fork_session_at(Some(index), window, cx);
        } else {
            self.context_view.fork_pending = Some((index, now));
            cx.notify();
        }
    }

    fn cancel_context_pending(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let selected = self.context_view.selected;
        let had_delete = self.context_view.delete_pending.take().is_some();
        let had_fork = self.context_view.fork_pending.take().is_some();
        if had_delete && let Some(index) = selected {
            self.refresh_context_item(index);
        }
        if had_delete || had_fork {
            self.context_view.last_jump = None;
            cx.notify();
            true
        } else {
            false
        }
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<'_, Self>) {
        if (zoom - self.zoom).abs() < f32::EPSILON {
            return;
        }
        self.zoom = zoom;
        self.markdown = theme::markdown_style(zoom);
        self.context_list.remeasure();
        self.persist_ui_state();
        if self.stick {
            self.context_list.scroll_to_end();
        }
        cx.notify();
    }

    fn begin_resize_drag(&mut self, side: ResizeSide, pointer_x: f32, cx: &mut Context<'_, Self>) {
        self.resize_drag = Some(ResizeDrag {
            side,
            start_x: pointer_x,
            start_percent: self.text_width_percent,
        });
        cx.notify();
    }

    fn on_resize_drag_move(&mut self, pointer_x: f32, width: f32, cx: &mut Context<'_, Self>) {
        let Some(drag) = self.resize_drag else {
            return;
        };
        if width <= 0. {
            return;
        }
        let percent = drag_text_width(drag, pointer_x, width);
        if (percent - self.text_width_percent).abs() > f32::EPSILON {
            self.text_width_percent = percent;
            if self.stick {
                self.context_list.scroll_to_end();
            }
            cx.notify();
        }
    }

    fn end_resize_drag(&mut self, cx: &mut Context<'_, Self>) {
        if self.resize_drag.take().is_some() {
            self.persist_ui_state();
            cx.notify();
        }
    }

    /// Records which resize handle the pointer is close to and restarts the fade of
    /// the sides whose state changed.
    fn set_handle_near(&mut self, near: Option<ResizeSide>, cx: &mut Context<'_, Self>) {
        // An open sheet or popover covers the column edges, so handles stay out of
        // its way until it closes.
        let near = if matches!(self.overlay, Overlay::None) {
            near
        } else {
            None
        };
        let now = Instant::now();
        let mut changed = false;
        for side in [ResizeSide::Left, ResizeSide::Right] {
            let reveal = &mut self.handle_reveal[side.slot()];
            let show = near == Some(side);
            if reveal.near == show {
                continue;
            }
            reveal.from = reveal.opacity_at(now);
            reveal.near = show;
            reveal.shown |= show;
            reveal.since = now;
            reveal.epoch += 1;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn resize_drag_canvas(cx: &Context<'_, Self>, inset: Pixels, zoom: f32) -> AnyElement {
        let view = cx.entity();
        let moves = view.clone();
        let reach = Scale(zoom).px(RESIZE_REVEAL_DISTANCE);
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if moves.read(cx).resize_drag.is_some() {
                        if event.pressed_button == Some(MouseButton::Left) {
                            let pointer_x = event.position.x.as_f32();
                            let width = window.viewport_size().width.as_f32();
                            moves.update(cx, |this, cx| {
                                this.on_resize_drag_move(pointer_x, width, cx);
                            });
                        } else {
                            moves.update(cx, Self::end_resize_drag);
                        }
                        return;
                    }
                    let near = if bounds.contains(&event.position) {
                        near_handle(
                            event.position.x - bounds.origin.x,
                            bounds.size.width,
                            inset,
                            reach,
                        )
                    } else {
                        None
                    };
                    moves.update(cx, |this, cx| this.set_handle_near(near, cx));
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                    if phase != DispatchPhase::Capture
                        || event.button != MouseButton::Left
                        || view.read(cx).resize_drag.is_none()
                    {
                        return;
                    }
                    view.update(cx, Self::end_resize_drag);
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    fn render_resize_handle(
        &self,
        id: &'static str,
        side: ResizeSide,
        inset: Pixels,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let half = s.px(RESIZE_HANDLE_WIDTH / 2.);
        let offset = (inset - half).max(px(0.));
        let active = self.resize_drag.is_some_and(|drag| drag.side == side);
        let reveal = self.handle_reveal[side.slot()];
        let visible = active || reveal.near;
        let line_color = if active {
            tone(theme::accent(), 0.9)
        } else {
            tone(theme::fg(), 0.2)
        };
        let handle = with_tooltip(
            div()
                .id(id)
                .absolute()
                .top_0()
                .bottom_0()
                .w(s.px(RESIZE_HANDLE_WIDTH))
                .when(side == ResizeSide::Left, |this| this.left(offset))
                .when(side == ResizeSide::Right, |this| this.right(offset))
                .flex()
                .items_center()
                .justify_center()
                .block_mouse_except_scroll()
                .cursor(CursorStyle::ResizeLeftRight)
                .hover(|style| style.bg(tone(theme::accent(), 0.07)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        this.begin_resize_drag(side, event.position.x.as_f32(), cx);
                    }),
                )
                .child(div().w(s.px(2.)).h_full().rounded(s.px(1.)).bg(line_color)),
            "Drag to resize the text column",
        );
        // A handle the pointer never approached stays out of the fade, so the first
        // paint does not start both handles at full opacity.
        if !reveal.shown && !visible {
            return handle.opacity(0.).into_any_element();
        }
        let from = reveal.from;
        handle
            .with_animation(
                (id, reveal.epoch),
                Animation::new(RESIZE_FADE).with_easing(ease_out_quint()),
                move |this, delta| {
                    let target = if visible { 1. } else { 0. };
                    this.opacity((target - from).mul_add(delta, from))
                },
            )
            .into_any_element()
    }

    fn zoom_canvas(cx: &Context<'_, Self>) -> AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, (), window, _cx| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, _window, cx| {
                    // Capture phase runs before any scrollable handles the wheel, so zooming
                    // never leaves the context or the textarea scrolled.
                    if phase != DispatchPhase::Capture || !event.modifiers.control {
                        return;
                    }
                    let lines = zoom_lines(&event.delta);
                    if lines.abs() < f32::EPSILON {
                        return;
                    }
                    view.update(cx, |this, cx| {
                        let zoom = zoom_after(this.zoom, lines);
                        this.set_zoom(zoom, cx);
                    });
                    cx.stop_propagation();
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    fn parent_session_name(&self) -> String {
        self.current_session
            .as_ref()
            .and_then(|path| path.file_stem())
            .map_or_else(
                || self.session_title(),
                |stem| stem.to_string_lossy().into_owned(),
            )
    }

    fn session_title(&self) -> String {
        self.session
            .front
            .desc
            .clone()
            .or_else(|| {
                self.current_session
                    .as_ref()
                    .and_then(|path| path.file_stem())
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "rin".to_string())
    }

    /// Text of the transient preparing hint shown above the tail divider.
    fn preparing_status(&self) -> Option<String> {
        if self.compact_stream.is_some() {
            return Some("Compacting context".to_string());
        }
        let tool = self.live.as_ref()?.preparing.as_deref()?;
        preparing_label(tool)
    }

    fn render_top_bar(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let title = self.session_title();
        let (perm_icon, perm_color) = permission_icon(self.session.front.permission);
        let tree = with_tooltip(
            Self::icon_button(
                s,
                "top-tree",
                icons::tree_structure(),
                tone(theme::fg(), 0.6),
            )
            .when(self.overlay == Overlay::Sessions, |button| {
                button.bg(rgb(theme::bg_hover()))
            }),
            "Sessions",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.toggle_overlay(Overlay::Sessions, window, cx);
        }));
        let perm = with_tooltip(
            Self::icon_button(s, "top-perm", perm_icon(), perm_color)
                .when(self.overlay == Overlay::Permissions, |button| {
                    button.bg(rgb(theme::bg_hover()))
                }),
            "Permissions",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.toggle_overlay(Overlay::Permissions, window, cx);
        }));
        let reindex = self.reindex_button(cx);
        let theme_button = self.theme_button(cx);
        let request = self.request_button(cx);
        let shows_frame = !cfg!(target_os = "linux")
            || matches!(window.window_decorations(), Decorations::Client { .. });
        let show_controls = self.window_style != WindowStyle::TilingWm && shows_frame;
        let drag_enabled = if cfg!(target_os = "linux") {
            self.window_style != WindowStyle::TilingWm && shows_frame
        } else {
            true
        };
        let mac = show_controls && self.window_style == WindowStyle::Mac;
        let windows = show_controls && self.window_style == WindowStyle::Windows;
        let start_controls = mac.then(|| Self::render_mac_controls(s, cx));
        let end_controls = windows.then(|| Self::render_windows_controls(s, window, cx));
        let drag = Self::render_title_drag(s, title, drag_enabled, cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(36.))
            .flex_none()
            .pl(s.px(if mac { 10. } else { 8. }))
            .when(!windows, |this| this.pr(s.px(8.)))
            .bg(rgb(theme::bg_chrome()))
            .border_b_1()
            .border_color(rgb(theme::line()))
            .when_some(start_controls, gpui::ParentElement::child)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(tree)
                    .child(drag),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(1.))
                    .flex_none()
                    .child(perm)
                    .child(reindex)
                    .child(theme_button)
                    .child(request),
            )
            .when_some(end_controls, gpui::ParentElement::child)
            .into_any_element()
    }

    fn render_title_drag(
        s: Scale,
        title: String,
        drag_enabled: bool,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        div()
            .id("top-drag")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h_full()
            .when(drag_enabled, |this| {
                this.window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_title_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_title_mouse_up))
                    .on_mouse_down_out(cx.listener(Self::on_title_mouse_down_out))
                    .on_mouse_move(cx.listener(Self::on_title_mouse_move))
                    .on_double_click(|_event: &ClickEvent, window, _cx| {
                        Self::toggle_titlebar_double_click(window);
                    })
            })
            .child(
                div()
                    .text_size(s.px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .pl(s.px(2.))
                    .truncate()
                    .child(title),
            )
    }

    fn on_title_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.window_drag.should_move = !window.default_prevented();
    }

    const fn on_title_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.window_drag.should_move = false;
    }

    const fn on_title_mouse_down_out(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.window_drag.should_move = false;
    }

    fn on_title_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.window_drag.should_move = false;
            return;
        }
        if self.window_drag.should_move {
            self.window_drag.should_move = false;
            window.start_window_move();
        }
    }

    fn toggle_titlebar_double_click(window: &Window) {
        // Windows already toggles maximize through the caption hit test.
        if cfg!(target_os = "macos") {
            window.titlebar_double_click();
        } else if !cfg!(target_os = "windows") {
            window.zoom_window();
        }
    }

    fn on_window_action(
        &mut self,
        action: WindowAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            WindowAction::Minimize => {
                if self.window_style != WindowStyle::TilingWm {
                    self.window.minimized = true;
                    self.persist_ui_state();
                }
                window.minimize_window();
            }
            WindowAction::Maximize => {
                window.zoom_window();
                cx.notify();
            }
            WindowAction::Close => window.remove_window(),
        }
    }

    fn window_control_button(
        id: &'static str,
        action: WindowAction,
        area: WindowControlArea,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        let button = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .h_full();
        if cfg!(target_os = "windows") && !matches!(action, WindowAction::Minimize) {
            button.window_control_area(area)
        } else {
            button.on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                this.on_window_action(action, window, cx);
            }))
        }
    }

    fn render_windows_controls(s: Scale, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let ink = tone(theme::fg(), 0.86);
        let maximized = window.is_maximized();
        let minimize = Self::window_control_button(
            "window-minimize",
            WindowAction::Minimize,
            WindowControlArea::Min,
            cx,
        )
        .w(s.px(46.))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .active(|style| style.bg(rgb(theme::bg_active())))
        .child(div().w(s.px(10.)).h(s.px(1.)).bg(ink));
        let maximize = Self::window_control_button(
            "window-maximize",
            WindowAction::Maximize,
            WindowControlArea::Max,
            cx,
        )
        .w(s.px(46.))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .active(|style| style.bg(rgb(theme::bg_active())))
        .child(Self::maximize_icon(s, maximized, ink));
        let close = Self::window_control_button(
            "window-close",
            WindowAction::Close,
            WindowControlArea::Close,
            cx,
        )
        .group("win-close")
        .w(s.px(46.))
        .hover(|style| style.bg(rgb(theme::WINDOW_CLOSE_HOVER)))
        .active(|style| style.bg(rgb(theme::WINDOW_CLOSE_ACTIVE)))
        .child(
            icons::x()
                .size(s.px(12.))
                .text_color(rgb(theme::fg_strong()))
                .group_hover("win-close", |style| style.text_color(rgb(0xff_ffff))),
        );
        let maximize_tip = if maximized { "Restore" } else { "Maximize" };
        div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .flex_none()
            .child(with_tooltip(minimize, "Minimize"))
            .child(with_tooltip(maximize, maximize_tip))
            .child(with_tooltip(close, "Close"))
            .into_any_element()
    }

    fn maximize_icon(s: Scale, maximized: bool, color: Hsla) -> AnyElement {
        if maximized {
            return div()
                .relative()
                .size(s.px(10.))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(s.px(7.))
                        .border_1()
                        .border_color(color),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .size(s.px(7.))
                        .border_1()
                        .border_color(color),
                )
                .into_any_element();
        }
        div()
            .size(s.px(9.))
            .border_1()
            .border_color(color)
            .into_any_element()
    }

    fn render_mac_controls(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let ink = tone(0x00_0000, 0.55);
        let light = |id: &'static str,
                     action: WindowAction,
                     area: WindowControlArea,
                     color: u32,
                     glyph: AnyElement| {
            let group = SharedString::from(format!("{id}-light"));
            let glyph = div()
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .child(glyph);
            Self::window_control_button(id, action, area, cx)
                .group(group)
                .w(s.px(20.))
                .child(
                    div()
                        .size(s.px(12.))
                        .rounded_full()
                        .bg(rgb(color))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(glyph),
                )
        };
        let close = light(
            "window-close",
            WindowAction::Close,
            WindowControlArea::Close,
            theme::WINDOW_MAC_CLOSE,
            icons::x().size(s.px(7.)).text_color(ink).into_any_element(),
        );
        let minimize = light(
            "window-minimize",
            WindowAction::Minimize,
            WindowControlArea::Min,
            theme::WINDOW_MAC_MINIMIZE,
            div().w(s.px(6.)).h(s.px(1.)).bg(ink).into_any_element(),
        );
        let maximize = light(
            "window-maximize",
            WindowAction::Maximize,
            WindowControlArea::Max,
            theme::WINDOW_MAC_ZOOM,
            icons::plus()
                .size(s.px(7.))
                .text_color(ink)
                .into_any_element(),
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .flex_none()
            .child(with_tooltip(close, "Close"))
            .child(with_tooltip(minimize, "Minimize"))
            .child(with_tooltip(maximize, "Zoom"))
            .into_any_element()
    }

    fn render_meta(&self, mono: &SharedString, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        if self.session.front.projects.is_empty() {
            return div().into_any_element();
        }
        let chips = self
            .session
            .front
            .projects
            .iter()
            .enumerate()
            .map(|(index, project)| {
                let icon = if is_ssh_directory(project) {
                    icons::globe()
                } else {
                    icons::folder_simple()
                };
                let group = SharedString::from(format!("project-chip-{index}"));
                let remove = div()
                    .id(view_id("project-remove", index, 0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(s.px(12.))
                    .rounded(s.px(2.))
                    .cursor_pointer()
                    .opacity(0.)
                    .group_hover(group.clone(), |style| style.opacity(1.))
                    .hover(|style| style.bg(rgb(theme::bg_active())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.on_remove_project(index, cx);
                    }))
                    .child(
                        icons::x()
                            .size(s.px(9.))
                            .text_color(tone(theme::fg(), 0.55)),
                    );
                div()
                    .id(("project", index))
                    .group(group)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .pl(s.px(5.))
                    .pr(s.px(5.))
                    .py(s.px(2.))
                    .border_1()
                    .border_color(rgb(theme::line()))
                    .rounded(s.px(4.))
                    .max_w(s.px(210.))
                    .font_family(mono.clone())
                    .text_size(s.px(11.))
                    .text_color(rgb(theme::fg_dim()))
                    .tooltip(|window, cx| {
                        Tooltip::new("Associated project (metadata, not in context)")
                            .build(window, cx)
                    })
                    .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
                    .child(div().min_w_0().truncate().child(project.clone()))
                    .child(remove)
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(10.))
            .flex_none()
            .px(s.px(14.))
            .py(s.px(6.))
            .bg(rgb(theme::bg_editor()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .children(chips),
            )
            .into_any_element()
    }

    fn reindex_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let button = Self::icon_button(s, "top-index", icons::database(), tone(theme::fg(), 0.55))
            .when(self.overlay == Overlay::Index, |button| {
                button.bg(rgb(theme::bg_hover()))
            });
        with_tooltip(button, "Project index")
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.toggle_overlay(Overlay::Index, window, cx);
            }))
            .into_any_element()
    }

    fn theme_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let (icon, tip) = match self.theme {
            ThemePreference::System => (icons::desktop(), "Theme: follow system, click for light"),
            ThemePreference::Light => (icons::sun(), "Theme: light, click for dark"),
            ThemePreference::Dark => (icons::moon(), "Theme: dark, click for system"),
        };
        let button = Self::icon_button(s, "top-theme", icon, tone(theme::fg(), 0.55));
        with_tooltip(button, tip)
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.on_cycle_theme(window, cx);
            }))
            .into_any_element()
    }

    fn render_context(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let inset = text_column_inset(
            window.viewport_size().width.as_f32(),
            self.text_width_percent,
        );
        let pinned = self.render_pinned_header(&mono, inset, cx);
        let left_handle =
            self.render_resize_handle("width-handle-left", ResizeSide::Left, inset, cx);
        let right_handle =
            self.render_resize_handle("width-handle-right", ResizeSide::Right, inset, cx);
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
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
                        gpui::list(
                            self.context_list.clone(),
                            cx.processor(Self::render_context_item),
                        )
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    )
                    .vertical_scrollbar(&self.context_list),
            )
            .when_some(pinned, gpui::ParentElement::child)
            .child(left_handle)
            .child(right_handle)
            .child(Self::resize_drag_canvas(cx, inset, self.zoom))
            .into_any_element()
    }

    fn render_slash_menu(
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

    fn render_context_item(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let element_count = self.session.elements.len();
        if let Some(element) = self.session.elements.get(index) {
            return self.render_element(&mono, index, element, cx);
        }
        match index - element_count {
            CONTEXT_TAIL_ITEM => Self::request_tail(Scale(self.zoom), self.preparing_status()),
            CONTEXT_ERROR_ITEM => self.render_error(cx),
            CONTEXT_CONFIRM_ITEM => self.render_confirm_bar(&mono, cx),
            CONTEXT_INPUT_ITEM => self.render_input_box(window, cx),
            CONTEXT_ASSISTANT_ITEM => self.render_assistant_config(cx),
            _ => div().into_any_element(),
        }
    }

    fn render_pinned_header(
        &self,
        mono: &SharedString,
        inset: Pixels,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let s = Scale(self.zoom);
        let offset = self.context_list.logical_scroll_top();
        let index = pinned_title_index(
            self.session.elements.len(),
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
        let header = if is_tool {
            self.tool_header(mono, index, element, fold, ("pinned-fold", index), cx)
        } else {
            let label = if element.kind == ElementKind::Hint {
                hint_title(&element.body).to_owned()
            } else {
                Self::element_label(element.kind).to_owned()
            };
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
        Some(
            div()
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
                .bg(rgb(theme::bg_editor()))
                .border_b_1()
                .border_color(rgb(theme::line()))
                .block_mouse_except_scroll()
                .child(header)
                .into_any_element(),
        )
    }

    fn render_element(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let row_id = view_id("el", index, 0);
        let editing = self
            .editing
            .as_ref()
            .is_some_and(|editor| editor.target == EditTarget::Element(index));
        let icon = Self::element_icon(element.kind);
        let label = if element.kind == ElementKind::Hint {
            hint_title(&element.body).to_owned()
        } else {
            Self::element_label(element.kind).to_owned()
        };
        let fold = self.fold_state(index, element);
        let is_tool = matches!(
            element.kind,
            ElementKind::ToolCall | ElementKind::ToolResult
        );
        let body = if editing {
            self.render_editor(s, is_tool, cx)
        } else if is_tool {
            self.element_body(mono, index, element, fold, cx)
        } else {
            self.folded_body(mono, index, element, &label, fold, cx)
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
        let selected = self.context_view.selected == Some(index);
        let deleting =
            self.context_view.delete_pending == Some(index) || self.delete_confirm == Some(target);
        let row = Self::element_row(s, row_id, gutter, actions, body, None, popup);
        if selected || deleting {
            div()
                .w_full()
                .rounded(s.px(4.))
                .when(selected, |row| row.bg(tone(theme::accent(), 0.10)))
                .when(deleting, |row| row.bg(tone(theme::red(), 0.18)))
                .child(row)
                .into_any_element()
        } else {
            row
        }
    }

    fn element_body(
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
                    body.push(Self::attachment_row(s, index, &element.attachments, cx));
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
            ElementKind::Assistant => {
                self.assistant_body(mono, index, &element.body, assistant_fade)
            }
            ElementKind::ToolCall | ElementKind::ToolResult => {
                self.tool_body(mono, index, element, fold, cx)
            }
            ElementKind::Question => self.question_body(index, &element.body, cx),
            ElementKind::Answer => {
                let mut body = vec![Self::answer_body(s, &element.body)];
                if !element.attachments.is_empty() {
                    body.push(Self::attachment_row(s, index, &element.attachments, cx));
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

    fn folded_body(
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

    fn fold_title(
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

    fn timing_label(s: Scale, mono: &SharedString, since_ms: u64) -> AnyElement {
        div()
            .flex_none()
            .font_family(mono.clone())
            .text_size(s.px(10.5))
            .text_color(tone(theme::fg(), 0.5))
            .child(format_since_ms(since_ms))
            .into_any_element()
    }

    fn element_icon(kind: ElementKind) -> Svg {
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

    const fn element_label(kind: ElementKind) -> &'static str {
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

    fn request_tail(s: Scale, status: Option<String>) -> AnyElement {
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
            .pl(s.px(8.))
            .pr(s.px(16.))
            .when_some(status, |tail, text| {
                tail.child(div().mb(s.px(6.)).child(Self::preparing_row(s, &text)))
            })
            .child(divider)
            .into_any_element()
    }

    /// Builds the collapsed-row preparing hint shown above the tail divider.
    fn preparing_row(s: Scale, text: &str) -> AnyElement {
        let spinner = icons::circle_notch()
            .size(s.px(11.))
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
            .gap(s.px(5.))
            .w_full()
            .min_w_0()
            .h(s.px(18.))
            .child(spinner)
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
            )
            .into_any_element()
    }

    fn preparing_text(s: Scale, text: &str) -> AnyElement {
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

    fn preparing_dots(s: Scale) -> AnyElement {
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

    fn render_error(&self, cx: &Context<'_, Self>) -> AnyElement {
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
            this.clear_error();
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

    fn render_editor(&self, s: Scale, use_mono: bool, cx: &Context<'_, Self>) -> AnyElement {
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

    fn fork_action_button(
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

    fn delete_action_button(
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

    fn delete_popup(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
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

    fn edit_action_button(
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

    fn render_input_box(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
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

    fn attach_button(&self, cx: &Context<'_, Self>) -> Stateful<Div> {
        let s = Scale(self.zoom);
        let button =
            Self::small_icon_button(s, "attach-btn", icons::paperclip(), tone(theme::fg(), 0.6))
                .on_click(cx.listener(|_this, _event: &ClickEvent, window, cx| {
                    Self::browse_attachments(window, cx);
                }));
        with_tooltip(button, "Attach files")
    }

    fn lock_button(&self, cx: &Context<'_, Self>) -> Stateful<Div> {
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

    fn render_assistant_config(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let body = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(8.))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap(s.px(5.))
                    .child(
                        icons::caret_right()
                            .size(s.px(9.))
                            .text_color(tone(theme::fg(), 0.45)),
                    )
                    .child(
                        div()
                            .text_size(s.px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tone(theme::fg(), 0.6))
                            .child("Assistant"),
                    ),
            )
            .child(self.render_assistant_model_row(s, cx));
        let gutter = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(s.px(28.))
            .pt(s.px(3.))
            .child(
                icons::sparkle()
                    .size(s.px(14.))
                    .text_color(tone(theme::fg(), 0.55)),
            );
        let popup = self
            .model_picker
            .is_open()
            .then(|| self.render_model_picker(s, cx));
        Self::element_row(
            s,
            SharedString::from("assistant-config"),
            gutter.into_any_element(),
            Vec::new(),
            body.into_any_element(),
            None,
            popup,
        )
    }

    fn render_assistant_model_row(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let entry = models::find_model(
            &self.models,
            &self.selection.provider,
            &self.selection.model,
        );
        let model_label = entry.as_ref().map_or_else(
            || self.selection.model.clone(),
            |entry| entry.model_name.clone(),
        );
        let icon = entry.as_ref().map_or_else(
            || provider_icon("custom"),
            |entry| provider_icon(entry.icon),
        );
        let open = self.model_picker.is_open();
        let pick = div()
            .id("model-pick")
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .px(s.px(5.))
            .py(s.px(1.))
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(if open {
                theme::line_focus()
            } else {
                theme::line()
            }))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.model_picker = this.model_picker.toggle();
                this.effort_menu = MenuState::Closed;
                cx.notify();
            }))
            .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.65)))
            .child(
                div()
                    .text_size(s.px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(model_label),
            )
            .child(
                icons::caret_down()
                    .size(s.px(9.))
                    .text_color(tone(theme::fg(), 0.5)),
            );
        let gear = with_tooltip(
            Self::small_icon_button(
                s,
                "model-config-btn",
                icons::gear_six(),
                tone(theme::fg(), 0.55),
            ),
            "Configure models",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.model_picker = MenuState::Closed;
            this.effort_menu = MenuState::Closed;
            this.toggle_overlay(Overlay::Models, window, cx);
        }));
        let usage = with_tooltip(
            Self::usage_button(s, self.usage_percent())
                .when(self.overlay == Overlay::Usage, |button| {
                    button.bg(rgb(theme::bg_hover()))
                }),
            "Context usage",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.toggle_overlay(Overlay::Usage, window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .flex_1()
            .min_w_0()
            .child(pick)
            .child(self.render_assistant_think_select(s, cx))
            .child(gear)
            .child(div().flex_1())
            .child(usage)
            .into_any_element()
    }

    fn render_assistant_think_select(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let effort = self.selection.effort;
        let open = self.effort_menu.is_open();
        let choose = div()
            .id("effort-pick")
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(3.))
            .px(s.px(5.))
            .py(s.px(1.))
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(if open {
                theme::line_focus()
            } else {
                theme::line()
            }))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.effort_menu = this.effort_menu.toggle();
                this.model_picker = MenuState::Closed;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(s.px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(effort.name()),
            )
            .child(
                icons::caret_down()
                    .size(s.px(9.))
                    .text_color(tone(theme::fg(), 0.5)),
            );
        let menu = open.then(|| self.render_effort_menu(s, cx));
        div()
            .relative()
            .child(choose)
            .when_some(menu, gpui::ParentElement::child)
            .into_any_element()
    }

    fn render_effort_menu(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let effort = self.selection.effort;
        let rows = ReasoningEffort::ALL.into_iter().map(|option| {
            let selected = option == effort;
            div()
                .id(SharedString::from(format!(
                    "effort-choice-{}",
                    option.wire()
                )))
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(5.))
                .w_full()
                .px(s.px(7.))
                .py(s.px(5.))
                .rounded(s.px(4.))
                .cursor_pointer()
                .when(selected, |row| row.bg(tone(theme::accent(), 0.16)))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.on_effort_pick(option, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(s.px(11.5))
                        .text_color(rgb(if selected {
                            theme::fg_strong()
                        } else {
                            theme::fg()
                        }))
                        .child(option.name()),
                )
                .when(selected, |row| {
                    row.child(
                        icons::check()
                            .size(s.px(11.))
                            .text_color(rgb(theme::accent())),
                    )
                })
        });
        div()
            .id("effort-menu")
            .occlude()
            .absolute()
            .bottom_full()
            .left_0()
            .mb(s.px(4.))
            .w(s.px(92.))
            .flex()
            .flex_col()
            .gap(s.px(1.))
            .p(s.px(4.))
            .rounded(s.px(6.))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .bg(rgb(theme::bg_raised()))
            .shadow_lg()
            .children(rows)
            .into_any_element()
    }

    fn render_model_picker(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let rows = models::available_models(&self.models)
            .into_iter()
            .filter(|entry| self.model_picker_shows(entry))
            .map(|entry| {
                let selected = entry.provider == self.selection.provider
                    && entry.model == self.selection.model;
                let provider = entry.provider.clone();
                let model = entry.model.clone();
                let icon = provider_icon(entry.icon);
                div()
                    .id(SharedString::from(format!(
                        "model-pick-{}-{}",
                        entry.provider, entry.model
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .w_full()
                    .px(s.px(7.))
                    .py(s.px(5.))
                    .rounded(s.px(4.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(tone(theme::accent(), 0.16)))
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.on_model_pick(provider.clone(), model.clone(), cx);
                    }))
                    .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.6)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(s.px(11.5))
                            .text_color(rgb(if selected {
                                theme::fg_strong()
                            } else {
                                theme::fg()
                            }))
                            .child(entry.model_name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(mono.clone())
                            .text_size(s.px(9.5))
                            .text_color(tone(theme::fg(), 0.4))
                            .child(entry.provider_name),
                    )
                    .when(selected, |row| {
                        row.child(
                            icons::check()
                                .size(s.px(11.))
                                .text_color(rgb(theme::accent())),
                        )
                    })
            });
        div()
            .id("model-picker")
            .occlude()
            .absolute()
            .bottom_full()
            .left(s.px(38.))
            .mb(s.px(4.))
            .w(s.px(280.))
            .max_h(s.px(280.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(s.px(1.))
            .p(s.px(4.))
            .rounded(s.px(6.))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .bg(rgb(theme::bg_raised()))
            .shadow_lg()
            .children(rows)
            .into_any_element()
    }

    fn render_models_sheet(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mut body = div().flex().flex_col().gap(s.px(3.)).px(s.px(4.)).child(
            div()
                .flex()
                .flex_row()
                .gap(s.px(4.))
                .px(s.px(4.))
                .pt(s.px(2.))
                .pb(s.px(4.))
                .child(self.provider_form_button(s, ProviderFormKind::Anthropic, cx))
                .child(self.provider_form_button(s, ProviderFormKind::OpenAi, cx)),
        );
        if self.provider_form.is_some() {
            body = body.child(self.render_provider_form(s, cx));
        }
        body = body.child(Self::provider_section_label(s, "Built-in providers"));
        for provider in models::builtin_providers() {
            body = body.child(self.render_builtin_provider(s, provider, cx));
        }
        if !self.models.providers.is_empty() {
            body = body.child(Self::provider_section_label(s, "Custom providers"));
            for provider in &self.models.providers {
                body = body.child(self.render_custom_provider(s, provider, cx));
            }
        }
        Self::sheet_frame(
            s,
            SheetChrome {
                width: s.px(340.),
                icon: icons::gear_six(),
                title: "Models",
                footer: None,
                scroll_handle: None,
                session_drop_root: None,
            },
            vec![body.into_any_element()],
            cx,
        )
    }

    fn provider_form_button(
        &self,
        s: Scale,
        kind: ProviderFormKind,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active = self
            .provider_form
            .as_ref()
            .is_some_and(|form| form.kind == kind);
        let button = div()
            .id(SharedString::from(format!(
                "new-provider-{}",
                kind.icon_key()
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .flex_1()
            .min_w_0()
            .px(s.px(6.))
            .py(s.px(4.))
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(if active {
                theme::line_focus()
            } else {
                theme::line()
            }))
            .when(active, |button| button.bg(tone(theme::accent(), 0.16)))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                this.on_toggle_provider_form(kind, window, cx);
            }))
            .child(
                provider_icon(kind.icon_key())
                    .size(s.px(12.))
                    .text_color(tone(theme::fg(), 0.7)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg()))
                    .child(kind.button_label()),
            );
        with_tooltip(
            button,
            match kind {
                ProviderFormKind::Anthropic => "Add an Anthropic-compatible provider",
                ProviderFormKind::OpenAi => "Add an OpenAI-compatible provider",
            },
        )
        .into_any_element()
    }

    fn provider_section_label(s: Scale, text: &'static str) -> AnyElement {
        div()
            .px(s.px(10.))
            .pt(s.px(6.))
            .pb(s.px(2.))
            .text_size(s.px(9.5))
            .text_color(tone(theme::fg(), 0.4))
            .child(text)
            .into_any_element()
    }

    fn render_builtin_provider(
        &self,
        s: Scale,
        provider: &'static models::BuiltInProvider,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active = self
            .provider_editor
            .as_ref()
            .is_some_and(|editor| editor.provider == provider.id);
        let configure = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("configure-provider-{}", provider.id)),
                icons::gear_six(),
                tone(theme::fg(), if active { 0.85 } else { 0.45 }),
            ),
            "API key and models",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            this.on_toggle_builtin_editor(provider, window, cx);
        }));
        let header = Self::provider_header(
            s,
            provider.icon,
            provider.name,
            provider.protocol,
            provider.base_url,
            vec![configure.into_any_element()],
            cx,
        );
        let mut block = div().flex().flex_col().pt(s.px(4.)).child(header);
        if active {
            block = block.child(self.render_builtin_editor(s, provider, cx));
        }
        let configured = models::builtin_api_key(&self.models, provider).is_some();
        let show_models = configured
            || self.selection.provider == provider.id
            || self
                .models
                .builtin
                .get(provider.id)
                .is_some_and(|settings| !settings.models.is_empty());
        if show_models {
            for entry in models::provider_models(&self.models, provider) {
                block = block.child(self.render_model_choice(s, entry, cx));
            }
        } else {
            block = block.child(
                div()
                    .px(s.px(12.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_faint()))
                    .child("Add an API key to fetch models"),
            );
        }
        block.into_any_element()
    }

    fn render_builtin_editor(
        &self,
        s: Scale,
        provider: &models::BuiltInProvider,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(editor) = self.provider_editor.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let busy = editor.fetching;
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "builtin-confirm",
                if busy { icons::clock() } else { icons::check() },
                rgb(theme::accent()).into(),
            ),
            "Save API key and fetch models",
        );
        let confirm = if busy {
            confirm
        } else {
            confirm.on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.submit_builtin_editor(cx);
            }))
        };
        let cancel = with_tooltip(
            Self::small_icon_button(s, "builtin-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.provider_editor = None;
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .mx(s.px(4.))
            .mb(s.px(6.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(format!(
                        "API key. Leave blank to use {}. Saving fetches models from the endpoint.",
                        provider.api_key_env
                    )),
            )
            .child(Self::provider_field(s, &mono, "API key", &editor.api_key))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .child(cancel)
                    .child(confirm),
            );
        if busy {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Fetching models..."),
            );
        }
        if let Some(error) = editor.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    fn render_custom_provider(
        &self,
        s: Scale,
        provider: &CustomProvider,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let provider_id = provider.id.clone();
        let refresh_id = provider.id.clone();
        let refreshing = self
            .provider_refresh
            .as_ref()
            .is_some_and(|refresh| refresh.provider == provider.id && refresh.fetching);
        let refresh = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("refresh-provider-{}", provider.id)),
                if refreshing {
                    icons::clock()
                } else {
                    icons::lightning()
                },
                tone(theme::fg(), 0.45),
            ),
            "Fetch models",
        );
        let refresh = if refreshing {
            refresh
        } else {
            refresh.on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.refresh_custom_provider(&refresh_id, cx);
            }))
        };
        let remove = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("remove-provider-{}", provider.id)),
                icons::trash(),
                tone(theme::fg(), 0.45),
            ),
            "Remove provider",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
            this.remove_custom_provider(&provider_id, cx);
        }));
        let header = Self::provider_header(
            s,
            "custom",
            &provider.name,
            provider.protocol,
            &provider.base_url,
            vec![refresh.into_any_element(), remove.into_any_element()],
            cx,
        );
        let mut block = div().flex().flex_col().pt(s.px(4.)).child(header);
        if let Some(status) = self.render_provider_refresh_status(s, &provider.id) {
            block = block.child(status);
        }
        if provider.models.is_empty() {
            block = block.child(
                div()
                    .px(s.px(12.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_faint()))
                    .child("No models"),
            );
        }
        for model in &provider.models {
            let entry = ModelEntry {
                provider: provider.id.clone(),
                provider_name: provider.name.clone(),
                icon: "custom",
                protocol: provider.protocol,
                model: model.id.clone(),
                model_name: model
                    .name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| model.id.clone()),
                context_window: if model.context_window == 0 {
                    models::DEFAULT_CONTEXT_WINDOW
                } else {
                    model.context_window
                },
            };
            block = block.child(self.render_model_choice(s, entry, cx));
        }
        block.into_any_element()
    }

    fn render_provider_refresh_status(&self, s: Scale, provider_id: &str) -> Option<AnyElement> {
        let refresh = self
            .provider_refresh
            .as_ref()
            .filter(|refresh| refresh.provider == provider_id)?;
        if refresh.fetching {
            return Some(
                div()
                    .px(s.px(12.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Fetching models...")
                    .into_any_element(),
            );
        }
        refresh.error.as_deref().map(|error| {
            div()
                .px(s.px(12.))
                .py(s.px(4.))
                .text_size(s.px(10.5))
                .text_color(tone(theme::red(), 0.95))
                .child(error.to_string())
                .into_any_element()
        })
    }

    fn provider_header(
        s: Scale,
        icon: &str,
        name: &str,
        protocol: ModelProtocol,
        base_url: &str,
        actions: Vec<AnyElement>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .px(s.px(6.))
            .py(s.px(3.))
            .child(
                provider_icon(icon)
                    .size(s.px(14.))
                    .text_color(tone(theme::fg(), 0.7)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(s.px(1.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(s.px(5.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(s.px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::fg_strong()))
                                    .child(name.to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(s.px(9.5))
                                    .text_color(tone(theme::fg(), 0.45))
                                    .child(protocol.label()),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(mono)
                            .text_size(s.px(9.5))
                            .text_color(tone(theme::fg(), 0.4))
                            .child(base_url.to_string()),
                    ),
            )
            .children(actions)
            .into_any_element()
    }

    fn render_model_choice(
        &self,
        s: Scale,
        entry: ModelEntry,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let selected =
            self.selection.provider == entry.provider && self.selection.model == entry.model;
        let provider = entry.provider.clone();
        let model = entry.model.clone();
        let mono = theme::mono(cx);
        let icon = provider_icon(entry.icon);
        div()
            .id(SharedString::from(format!(
                "model-row-{}-{}",
                entry.provider, entry.model
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .w_full()
            .px(s.px(8.))
            .py(s.px(4.))
            .rounded(s.px(4.))
            .cursor_pointer()
            .when(selected, |row| row.bg(tone(theme::accent(), 0.16)))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.on_model_pick(provider.clone(), model.clone(), cx);
            }))
            .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.6)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(s.px(11.5))
                            .text_color(rgb(if selected {
                                theme::fg_strong()
                            } else {
                                theme::fg()
                            }))
                            .child(entry.model_name),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(s.px(9.5))
                            .text_color(tone(theme::fg(), 0.4))
                            .child(entry.model),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(mono)
                    .text_size(s.px(9.5))
                    .text_color(tone(theme::fg(), 0.4))
                    .child(context_label(entry.context_window)),
            )
            .when(selected, |row| {
                row.child(
                    icons::check()
                        .size(s.px(11.))
                        .text_color(rgb(theme::accent())),
                )
            })
            .into_any_element()
    }

    fn render_provider_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.provider_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let busy = form.fetching;
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "provider-create",
                if busy { icons::clock() } else { icons::check() },
                rgb(theme::accent()).into(),
            ),
            "Fetch models and create",
        );
        let confirm = if busy {
            confirm
        } else {
            confirm.on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.submit_provider_form(cx);
            }))
        };
        let cancel = with_tooltip(
            Self::small_icon_button(s, "provider-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.provider_form = None;
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .mx(s.px(4.))
            .mb(s.px(6.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(format!(
                        "New {} provider. Models are fetched from the endpoint.",
                        form.kind.protocol().label()
                    )),
            )
            .child(Self::provider_field(s, &mono, "Name", &form.name))
            .child(Self::provider_field(s, &mono, "Base URL", &form.base_url))
            .child(Self::provider_field(s, &mono, "API key", &form.api_key))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .child(cancel)
                    .child(confirm),
            );
        if busy {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Fetching models..."),
            );
        }
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    fn provider_field(
        s: Scale,
        mono: &SharedString,
        label: &'static str,
        input: &Entity<TextareaState>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .child(
                div()
                    .text_size(s.px(10.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(label),
            )
            .child(
                div()
                    .px(s.px(5.))
                    .py(s.px(3.))
                    .rounded(s.px(4.))
                    .bg(rgb(theme::bg_editor()))
                    .border_1()
                    .border_color(rgb(theme::line()))
                    .child(
                        Textarea::new(input)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .font_family(mono.clone())
                            .text_size(s.px(11.))
                            .line_height(s.px(18.))
                            .text_color(rgb(theme::fg_strong())),
                    ),
            )
            .into_any_element()
    }

    fn request_button(&self, cx: &Context<'_, Self>) -> Stateful<Div> {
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

    fn render_jump_button(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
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

    fn markdown(&self, id: SharedString, text: &str, fade: bool) -> AnyElement {
        let s = Scale(self.zoom);
        TextView::markdown(id, text.to_owned())
            .style(self.markdown.clone())
            .selectable(true)
            .stream_fade(fade)
            .scrollable(false)
            .text_size(s.px(13.))
            .inline_code_style(theme::inline_code_refinement(self.zoom))
            .w_full()
            .into_any_element()
    }

    fn assistant_body(
        &self,
        mono: &SharedString,
        index: usize,
        body: &str,
        fade: bool,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let Some((before, after)) = body.split_once(";;") else {
            return self.markdown(view_id("md", index, 0), body, fade);
        };
        let mut parts: Vec<AnyElement> = Vec::new();
        if !before.trim().is_empty() {
            parts.push(self.markdown(view_id("md", index, 0), before, fade));
        }
        parts.push(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(6.))
                .my(s.px(7.))
                .child(
                    div()
                        .px(s.px(3.))
                        .rounded(s.px(3.))
                        .bg(tone(theme::accent(), 0.13))
                        .font_family(mono.clone())
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::accent()))
                        .child(";;"),
                )
                .child(
                    div()
                        .flex_1()
                        .border_t_1()
                        .border_dashed()
                        .border_color(rgb(theme::line_strong())),
                )
                .into_any_element(),
        );
        if !after.trim().is_empty() {
            parts.push(
                div()
                    .opacity(0.5)
                    .child(self.markdown(view_id("md", index, 1), after, fade))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .children(parts)
            .into_any_element()
    }

    fn render_confirm_bar(&self, mono: &SharedString, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let Some(confirm) = self.pending_confirm.as_ref() else {
            return div().into_any_element();
        };
        let deny = with_tooltip(
            Self::small_icon_button(s, "confirm-deny", icons::x(), tone(theme::fg(), 0.65)),
            "Deny this operation",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.reply_confirm(false, cx);
        }));
        let allow = with_tooltip(
            Self::small_icon_button(
                s,
                "confirm-allow",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Allow and continue",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.reply_confirm(true, cx);
        }));
        let detail = if confirm.title == "Allow terminal?" {
            Self::command_block(s, mono, &confirm.detail)
        } else {
            div()
                .font_family(mono.clone())
                .text_size(s.px(10.5))
                .text_color(rgb(theme::fg_dim()))
                .max_h(s.px(64.))
                .overflow_hidden()
                .child(confirm.detail.clone())
                .into_any_element()
        };
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(s.px(7.))
            .flex_none()
            .w_full()
            .px(s.px(12.))
            .py(s.px(7.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .bg(tone(theme::amber(), 0.07))
            .child(
                icons::warning()
                    .size(s.px(13.))
                    .flex_none()
                    .mt(s.px(1.))
                    .text_color(rgb(theme::amber())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(s.px(2.))
                    .child(
                        div()
                            .text_size(s.px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::fg_strong()))
                            .child(confirm.title.clone()),
                    )
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(deny)
                    .child(allow),
            )
            .into_any_element()
    }

    fn tool_header(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        fold: FoldState,
        id: impl Into<ElementId>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let is_call = element.kind == ElementKind::ToolCall;
        let (summary, _) = content::split_tool_body(&element.body);
        let (primary, detail) = if is_call {
            content::split_tool_call(summary)
        } else {
            content::split_tool_result(summary)
        };
        let caret = if fold == FoldState::Collapsed {
            icons::caret_right()
        } else {
            icons::caret_down()
        };
        let text = |value: &str, color: u32| {
            div()
                .font_family(mono.clone())
                .text_size(s.px(12.))
                .text_color(rgb(color))
                .child(value.to_owned())
        };
        let primary = if is_call {
            text(primary, theme::fg()).flex_none()
        } else {
            text(primary, theme::fg())
                .flex_shrink_1()
                .flex_grow_0()
                .min_w_0()
                .truncate()
        };
        let terminal_live = self
            .live
            .as_ref()
            .and_then(|live| live.streamed_result.as_ref())
            .filter(|result| result.index == index);
        let since_ms = element.timing.and_then(|timing| timing.since_ms);
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .min_w_0()
            .w_full()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.cycle_fold(index, cx);
            }))
            .child(caret.size(s.px(10.)).text_color(tone(theme::fg(), 0.55)))
            .child(primary)
            .when(!detail.is_empty(), |row| {
                let detail = if is_call {
                    text(detail, theme::fg_dim())
                        .flex_shrink_1()
                        .min_w_0()
                        .truncate()
                } else {
                    text(detail, theme::fg_faint()).flex_none()
                };
                row.child(detail)
            })
            .child(div().flex_1())
            .when_some(since_ms, |row, since_ms| {
                row.child(Self::timing_label(s, mono, since_ms))
            })
            .when_some(terminal_live, |row, result| {
                row.child(
                    div()
                        .font_family(mono.clone())
                        .text_size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.55))
                        .child(format_elapsed(result.started.elapsed())),
                )
                .child(
                    with_tooltip(
                        Self::small_icon_button(
                            s,
                            view_id("terminal-stop", index, 0),
                            icons::stop_fill(),
                            rgb(theme::red()).into(),
                        ),
                        "Pause the terminal task",
                    )
                    .on_click(cx.listener(
                        |this, _event: &ClickEvent, _window, cx| {
                            cx.stop_propagation();
                            this.stop_stream(cx);
                        },
                    )),
                )
            })
            .into_any_element()
    }

    fn tool_body(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        fold: FoldState,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let (_, rest) = content::split_tool_body(&element.body);
        let row = self.tool_header(mono, index, element, fold, ("fold", index), cx);
        let content = match fold {
            FoldState::Collapsed => None,
            FoldState::Half => {
                let preview = content::preview(
                    rest,
                    content::PreviewEnd::Tail,
                    PREVIEW_LINES,
                    PREVIEW_CHARS,
                );
                (!preview.is_empty()).then(|| {
                    div()
                        .w_full()
                        .opacity(0.72)
                        .child(Self::tool_fold(s, mono, &preview))
                        .into_any_element()
                })
            }
            FoldState::Expanded => (!rest.is_empty()).then(|| Self::tool_fold(s, mono, rest)),
        };
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(row)
            .when_some(content, gpui::ParentElement::child)
            .into_any_element()
    }

    fn command_block(s: Scale, mono: &SharedString, command: &str) -> AnyElement {
        let highlights = content::highlight_command(command)
            .into_iter()
            .map(|token| {
                let color = match token.kind {
                    content::CommandTokenKind::Command | content::CommandTokenKind::Operator => {
                        rgb(theme::accent())
                    }
                    content::CommandTokenKind::Flag => rgb(theme::amber()),
                    content::CommandTokenKind::String => rgb(theme::fg_strong()),
                };
                let font_weight = match token.kind {
                    content::CommandTokenKind::Command => Some(FontWeight::SEMIBOLD),
                    _ => None,
                };
                (
                    token.range,
                    HighlightStyle {
                        color: Some(color.into()),
                        font_weight,
                        ..Default::default()
                    },
                )
            })
            .collect::<Vec<_>>();
        div()
            .mt(s.px(5.))
            .w_full()
            .bg(rgb(theme::code_block_bg()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .rounded(s.px(4.))
            .px(s.px(8.))
            .py(s.px(6.))
            .font_family(mono.clone())
            .text_size(s.px(11.5))
            .text_color(rgb(theme::code_block_fg()))
            .child(StyledText::new(command.to_owned()).with_highlights(highlights))
            .into_any_element()
    }

    fn tool_fold(s: Scale, mono: &SharedString, text: &str) -> AnyElement {
        let base: Hsla = rgb(theme::code_block_fg()).into();
        div()
            .mt(s.px(6.))
            .w_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::code_block_bg()))
            .border_1()
            .border_color(rgb(theme::line()))
            .rounded(s.px(4.))
            .px(s.px(10.))
            .py(s.px(8.))
            .font_family(mono.clone())
            .text_size(s.px(11.5))
            .text_color(rgb(theme::code_block_fg()))
            .children(
                ansi_highlight_lines(text, base)
                    .into_iter()
                    .map(|(line, runs)| {
                        let color = if line.contains("FAILED") {
                            theme::red()
                        } else {
                            theme::code_block_fg()
                        };
                        let line = if line.is_empty() {
                            String::from(" ")
                        } else {
                            line
                        };
                        if runs.is_empty() {
                            div().text_color(rgb(color)).child(line).into_any_element()
                        } else {
                            div()
                                .text_color(rgb(color))
                                .child(StyledText::new(line).with_highlights(runs))
                                .into_any_element()
                        }
                    }),
            )
            .into_any_element()
    }

    fn question_body(&self, index: usize, body: &str, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let questions = content::parse_questions(body);
        if questions.is_empty() {
            return self.markdown(view_id("md", index, 0), body, false);
        }
        let items = questions
            .iter()
            .enumerate()
            .map(|(question_index, question)| {
                let title = TextView::markdown(
                    view_id("qt", index, question_index),
                    question.title.clone(),
                )
                .selectable(true)
                .scrollable(false)
                .text_size(s.px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::fg_strong()))
                .into_any_element();
                let options = div().flex().flex_col().gap(s.px(2.)).ml(s.px(1.)).children(
                    question
                        .options
                        .iter()
                        .enumerate()
                        .map(|(option_index, option)| {
                            self.question_option(
                                s,
                                (index, question_index, option_index),
                                option,
                                cx,
                            )
                        }),
                );
                let other = question.other.as_ref().map(|value| {
                    let input = self.question_other_input(index, question_index);
                    Self::question_other(s, input, value)
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(s.px(4.))
                    .child(title)
                    .child(options)
                    .children(other)
            });
        div()
            .flex()
            .flex_col()
            .gap(s.px(8.))
            .w_full()
            .children(items)
            .into_any_element()
    }

    fn question_option(
        &self,
        s: Scale,
        key: OptionKey,
        option: &content::QuestionOption,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        let selected = self.selected_options.contains(&key);
        let icon = if selected {
            icons::check_square_fill()
        } else {
            icons::square()
        };
        let icon_color: Hsla = if selected {
            rgb(theme::accent()).into()
        } else {
            tone(theme::fg(), 0.4)
        };
        let row = div()
            .id(option_id(key))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .ml(s.px(-2.))
            .px(s.px(2.))
            .rounded(s.px(3.))
            .cursor_pointer()
            .hover(|style| style.bg(tone(theme::fg(), 0.05)))
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.on_select_option(key, cx);
            }))
            .child(icon.size(s.px(12.)).text_color(icon_color))
            .child(
                div()
                    .text_size(s.px(12.5))
                    .text_color(rgb(if selected {
                        theme::fg_strong()
                    } else {
                        theme::fg()
                    }))
                    .child(option.text.clone()),
            );
        if option.recommended {
            row.child(
                icons::star()
                    .size(s.px(10.))
                    .text_color(rgb(theme::accent())),
            )
        } else {
            row
        }
    }

    fn question_other_input(
        &self,
        element: usize,
        question: usize,
    ) -> Option<Entity<TextareaState>> {
        let pending = self.pending_question.as_ref()?;
        if pending.element != element {
            return None;
        }
        pending
            .others
            .iter()
            .find(|(index, _)| *index == question)
            .map(|(_, input)| input.clone())
    }

    fn question_other(s: Scale, input: Option<Entity<TextareaState>>, value: &str) -> AnyElement {
        let field = input.map_or_else(
            || {
                div()
                    .min_w(s.px(60.))
                    .min_h(s.px(15.))
                    .border_b_1()
                    .border_color(rgb(theme::line_strong()))
                    .pl(s.px(2.))
                    .pr(s.px(4.))
                    .text_size(s.px(12.5))
                    .text_color(rgb(theme::fg_strong()))
                    .child(value.to_owned())
                    .into_any_element()
            },
            |input| {
                div()
                    .flex_1()
                    .min_w_0()
                    .border_b_1()
                    .border_color(rgb(theme::line_strong()))
                    .child(
                        Textarea::new(&input)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .text_size(s.px(12.5))
                            .line_height(s.px(20.))
                            .text_color(rgb(theme::fg_strong())),
                    )
                    .into_any_element()
            },
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .ml(s.px(1.))
            .child(
                icons::square()
                    .size(s.px(12.))
                    .text_color(tone(theme::fg(), 0.4)),
            )
            .child(
                div()
                    .text_size(s.px(12.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Other:"),
            )
            .child(field)
            .into_any_element()
    }

    fn answer_body(s: Scale, body: &str) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .children(content::answer_lines(body).map(|line| {
                div()
                    .text_size(s.px(12.5))
                    .text_color(rgb(theme::fg()))
                    .child(line.to_owned())
            }))
            .into_any_element()
    }

    fn render_pending_attachments(
        s: Scale,
        attachments: &[Attachment],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(s.px(4.))
            .mt(s.px(4.))
            .children(attachments.iter().enumerate().map(|(index, attachment)| {
                Self::attachment_chip(
                    s,
                    view_id("pending-attachment-chip", index, 0),
                    view_id("pending-attachment-group", index, 0),
                    attachment,
                    Some(index),
                    cx,
                )
            }))
            .into_any_element()
    }

    fn attachment_row(
        s: Scale,
        element_index: usize,
        attachments: &[Attachment],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(s.px(4.))
            .mt(s.px(6.))
            .children(attachments.iter().enumerate().map(|(slot, attachment)| {
                Self::attachment_chip(
                    s,
                    view_id("attachment-chip", element_index, slot),
                    view_id("attachment-group", element_index, slot),
                    attachment,
                    None,
                    cx,
                )
            }))
            .into_any_element()
    }

    fn attachment_chip(
        s: Scale,
        id: SharedString,
        group: SharedString,
        attachment: &Attachment,
        remove: Option<usize>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_image = attachment.is_image();
        let icon = if is_image {
            icons::image()
        } else {
            icons::file_text()
        };
        let path = PathBuf::from(&attachment.path);
        let tip = SharedString::from(attachment.path.clone());
        let mut chip = div()
            .id(id)
            .group(group.clone())
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .pl(s.px(5.))
            .pr(s.px(if remove.is_some() { 3. } else { 7. }))
            .py(s.px(3.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line()))
            .rounded(s.px(4.))
            .cursor_pointer()
            .hover(|style| style.border_color(rgb(theme::line_strong())))
            .on_click(cx.listener(move |_this, _event: &ClickEvent, _window, cx| {
                cx.open_with_system(&path);
            }))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
            .child(
                div()
                    .text_size(s.px(11.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(attachment.name.clone()),
            );
        if is_image {
            let image_path = PathBuf::from(&attachment.path);
            chip = chip.child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_full()
                    .mb(s.px(6.))
                    .w(s.px(160.))
                    .h(s.px(110.))
                    .p(s.px(4.))
                    .rounded(s.px(4.))
                    .bg(rgb(theme::bg_editor()))
                    .border_1()
                    .border_color(rgb(theme::line_strong()))
                    .shadow_lg()
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.))
                    .child(
                        img(image_path)
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }
        if let Some(index) = remove {
            chip = chip.child(
                div()
                    .id(view_id("attachment-remove", index, 0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(s.px(16.))
                    .rounded(s.px(3.))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.remove_pending_attachment(index, cx);
                    }))
                    .child(
                        icons::x()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.55)),
                    ),
            );
        }
        chip.into_any_element()
    }

    fn element_row(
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
                        .pt(s.px(1.))
                        .children(actions),
                )
            })
            .when_some(popup, gpui::ParentElement::child)
            .into_any_element()
    }

    fn gutter_icon(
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

    fn usage_button(s: Scale, percent: u8) -> Stateful<Div> {
        let ring = s.px(15.);
        div()
            .id("assistant-usage")
            .size(s.px(26.))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .rounded(s.px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .active(|style| style.bg(rgb(theme::bg_active())))
            .child(
                div()
                    .relative()
                    .size(ring)
                    .child(
                        usage_track()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size(ring)
                            .text_color(rgb(theme::ring_track())),
                    )
                    .child(
                        usage_arc(percent)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size(ring)
                            .text_color(rgb(theme::accent())),
                    ),
            )
    }

    fn render_command_bar(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let line = self.command_line.as_ref()?;
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let candidates = self.command_candidates(cx);
        let selected = line.selected.min(candidates.len().saturating_sub(1));
        let window_len = 7_usize;
        let start = selected
            .saturating_sub(3)
            .min(candidates.len().saturating_sub(window_len));
        let end = (start + window_len).min(candidates.len());
        let rows = candidates
            .iter()
            .enumerate()
            .skip(start)
            .take(end.saturating_sub(start))
            .map(|(index, candidate)| {
                Self::render_command_candidate(s, &mono, index, candidate, index == selected, cx)
            });
        let candidates_box = (!candidates.is_empty()).then(|| {
            div()
                .id("command-candidates")
                .occlude()
                .flex()
                .flex_col()
                .gap(s.px(1.))
                .p(s.px(4.))
                .rounded(s.px(6.))
                .bg(rgb(theme::bg_chrome()))
                .border_1()
                .border_color(rgb(theme::line_strong()))
                .shadow_lg()
                .children(rows)
        });
        let input = Textarea::new(&line.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(mono)
            .text_size(s.px(11.5))
            .line_height(s.px(18.))
            .text_color(rgb(theme::fg_strong()));
        let mut card = div()
            .id("command-card")
            .occlude()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .w_full()
            .max_w(s.px(760.));
        if let Some(candidates_box) = candidates_box {
            card = card.child(candidates_box);
        }
        card = card.child(
            div()
                .id("command-input")
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(7.))
                .px(s.px(9.))
                .py(s.px(6.))
                .rounded(s.px(6.))
                .bg(rgb(theme::bg_raised()))
                .border_1()
                .border_color(rgb(theme::line_focus()))
                .shadow_lg()
                .child(
                    icons::terminal_window()
                        .size(s.px(13.))
                        .text_color(tone(theme::fg(), 0.55)),
                )
                .child(input),
        );
        if let Some(error) = line.error.as_deref() {
            card = card.child(
                div()
                    .px(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        Some(
            div()
                .id("command-bar")
                .occlude()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .flex_row()
                .justify_center()
                .px(s.px(16.))
                .pb(s.px(10.))
                .child(card)
                .into_any_element(),
        )
    }

    fn render_command_candidate(
        s: Scale,
        mono: &SharedString,
        index: usize,
        candidate: &CommandCandidate,
        active: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .id(("command-candidate", index))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(8.))
            .px(s.px(8.))
            .py(s.px(4.))
            .rounded(s.px(4.))
            .cursor_pointer()
            .when(active, |row| row.bg(tone(theme::accent(), 0.16)))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                this.execute_command_index(index, window, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .font_family(mono.clone())
                    .text_size(s.px(11.))
                    .text_color(rgb(if active {
                        theme::fg_strong()
                    } else {
                        theme::fg()
                    }))
                    .child(candidate.label.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(s.px(10.))
                    .text_color(rgb(theme::fg_faint()))
                    .child(candidate.detail.clone()),
            )
            .into_any_element()
    }

    fn render_help_popup(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let left = div()
            .flex()
            .flex_col()
            .gap(s.px(10.))
            .flex_1()
            .min_w_0()
            .child(help_section(s, &mono, "Navigation", HELP_NAVIGATION))
            .child(help_section(s, &mono, "Session scroll", HELP_SCROLLING))
            .child(help_section(s, &mono, "Element actions", HELP_ELEMENTS));
        let right = div()
            .flex()
            .flex_col()
            .gap(s.px(10.))
            .flex_1()
            .min_w_0()
            .child(help_section(
                s,
                &mono,
                "Sessions management",
                HELP_MANAGEMENT,
            ))
            .child(help_section(s, &mono, "Commands", HELP_COMMANDS));
        div()
            .id("help-popup")
            .occlude()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .flex()
            .flex_row()
            .justify_center()
            .pt(s.px(52.))
            .pb(s.px(18.))
            .child(
                div()
                    .id("help-card")
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(s.px(10.))
                    .w_full()
                    .max_w(s.px(780.))
                    .max_h(relative(0.88))
                    .overflow_y_scroll()
                    .rounded(s.px(8.))
                    .bg(rgb(theme::bg_chrome()))
                    .border_1()
                    .border_color(rgb(theme::line_strong()))
                    .shadow_2xl()
                    .px(s.px(14.))
                    .py(s.px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(s.px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::fg_strong()))
                                    .child("Keyboard shortcuts"),
                            )
                            .child(
                                div()
                                    .text_size(s.px(10.5))
                                    .text_color(rgb(theme::fg_faint()))
                                    .child("Press Esc to close"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(s.px(18.))
                            .child(left)
                            .child(right),
                    ),
            )
            .into_any_element()
    }

    fn render_overlay(&mut self, window: &Window, cx: &Context<'_, Self>) -> Option<AnyElement> {
        match self.overlay {
            Overlay::None => None,
            Overlay::Permissions => Some(self.render_permissions_popover(cx)),
            Overlay::Index => Some(self.render_index_popover(cx)),
            Overlay::Usage => Some(self.render_usage_popover(window, cx)),
            Overlay::Sessions => Some(self.render_sessions_sheet(cx)),
            Overlay::Models => Some(self.render_models_sheet(cx)),
            Overlay::Help => Some(self.render_help_popup(cx)),
        }
    }

    fn render_permissions_popover(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let top = s.px(40.);
        let items = PERMISSIONS.iter().enumerate().map(|(index, &permission)| {
            let (icon, color) = permission_icon(permission);
            let active = self.session.front.permission == permission;
            let row = div()
                .id(("perm-item", index))
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(7.))
                .w_full()
                .px(s.px(7.))
                .py(s.px(5.))
                .rounded(s.px(4.))
                .cursor_pointer()
                .text_size(s.px(11.5))
                .text_color(rgb(if active {
                    theme::fg_strong()
                } else {
                    theme::fg()
                }))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.on_select_permission(permission, cx);
                }))
                .child(icon().size(s.px(13.)).text_color(color))
                .child(div().flex_1().child(permission_label(permission)))
                .when(active, |row| {
                    row.child(
                        icons::check()
                            .size(s.px(12.))
                            .text_color(rgb(theme::accent())),
                    )
                });
            with_tooltip(row, permission_tip(permission)).into_any_element()
        });
        animate_popover(
            "perm-pop-enter",
            div()
                .id("perm-pop")
                .occlude()
                .absolute()
                .top(top)
                .right(s.px(8.))
                .min_w(s.px(150.))
                .p(s.px(4.))
                .flex()
                .flex_col()
                .bg(rgb(theme::bg_raised()))
                .border_1()
                .border_color(rgb(theme::line_strong()))
                .rounded(s.px(6.))
                .shadow_lg()
                .children(items),
            top,
            s.px(SURFACE_RISE),
        )
    }

    fn render_index_popover(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let top = s.px(40.);
        let header = Self::render_index_header(s);
        let body = self.render_index_body(s, &mono);
        let footer = self.render_index_footer(s, &mono, cx);
        let popover = div()
            .id("index-pop")
            .occlude()
            .absolute()
            .top(top)
            .right(s.px(8.))
            .w(s.px(340.))
            .p(s.px(10.))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .rounded(s.px(6.))
            .shadow_lg()
            .child(header)
            .child(
                div()
                    .id("index-pop-body")
                    .flex()
                    .flex_col()
                    .max_h(s.px(360.))
                    .overflow_y_scroll()
                    .child(body),
            )
            .when_some(footer, gpui::ParentElement::child);
        animate_popover("index-pop-enter", popover, top, s.px(SURFACE_RISE))
    }

    fn render_index_header(s: Scale) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .pb(s.px(6.))
            .child(
                icons::database()
                    .size(s.px(13.))
                    .text_color(rgb(theme::accent())),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child("Project index"),
            )
            .into_any_element()
    }

    fn render_index_body(&self, s: Scale, mono: &SharedString) -> AnyElement {
        let projects = &self.session.front.projects;
        let mut body = div().flex().flex_col().gap(s.px(8.)).min_w_0();
        if let Some(error) = self.index_error.as_deref() {
            body = body.child(
                div()
                    .px(s.px(4.))
                    .text_size(s.px(10.))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        if projects.is_empty() {
            body = body.child(
                div()
                    .px(s.px(4.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Associate a project before rebuilding the index"),
            );
        } else {
            for (index, path) in projects.iter().enumerate() {
                let status = self.index_report.as_ref().and_then(|report| {
                    report.projects.iter().find(|project| &project.path == path)
                });
                body = body.child(Self::render_index_project(s, mono, index, path, status));
            }
        }
        body.into_any_element()
    }

    fn render_index_footer(
        &self,
        s: Scale,
        mono: &SharedString,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        if self.session.front.projects.is_empty() {
            return None;
        }
        let total_files: u32 = self.index_report.as_ref().map_or(0, |report| {
            report
                .projects
                .iter()
                .map(|project| project.indexed_files)
                .sum()
        });
        let total_bytes: u64 = self.index_report.as_ref().map_or(0, |report| {
            report
                .projects
                .iter()
                .map(|project| project.indexed_bytes)
                .sum()
        });
        let rebuild = with_tooltip(
            div()
                .id("index-rebuild-now")
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(4.))
                .px(s.px(7.))
                .py(s.px(4.))
                .rounded(s.px(4.))
                .border_1()
                .border_color(rgb(theme::line()))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.request_reindex();
                    cx.notify();
                }))
                .child(
                    icons::arrow_clockwise()
                        .size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.7)),
                )
                .child(
                    div()
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::fg_dim()))
                        .child("Rebuild"),
                ),
            "Rebuild the project index",
        );
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(s.px(6.))
                .mt(s.px(6.))
                .pt(s.px(6.))
                .border_t_1()
                .border_color(rgb(theme::line()))
                .child(
                    div()
                        .font_family(mono.clone())
                        .text_size(s.px(10.))
                        .text_color(rgb(theme::fg_faint()))
                        .child(format!(
                            "{total_files} files, {}",
                            format_index_bytes(total_bytes)
                        )),
                )
                .child(rebuild)
                .into_any_element(),
        )
    }

    fn render_index_project(
        s: Scale,
        mono: &SharedString,
        index: usize,
        path: &str,
        status: Option<&ProjectIndexReport>,
    ) -> AnyElement {
        let state = status.map_or(ProjectIndexState::Missing, |status| status.state);
        let (state_label, state_color) = index_state_label(state);
        let mut card = div().flex().flex_col().gap(s.px(4.)).min_w_0();
        card = card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(6.))
                .min_w_0()
                .child(
                    icons::folder_simple()
                        .size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.55)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono.clone())
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::fg_dim()))
                        .child(path.to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(mono.clone())
                        .text_size(s.px(9.5))
                        .text_color(state_color)
                        .child(state_label),
                ),
        );
        let Some(status) = status else {
            return card.into_any_element();
        };
        if state == ProjectIndexState::Building {
            card = card.child(Self::render_index_progress(s, mono, index, status));
        } else {
            card = card.child(
                div()
                    .font_family(mono.clone())
                    .text_size(s.px(9.5))
                    .text_color(rgb(theme::fg_faint()))
                    .child(index_project_detail(status)),
            );
        }
        if !status.files.is_empty() {
            card = card.child(Self::render_index_tree(s, mono, index, &status.files));
        }
        card.into_any_element()
    }

    fn render_index_progress(
        s: Scale,
        mono: &SharedString,
        index: usize,
        status: &ProjectIndexReport,
    ) -> AnyElement {
        let scanned = status.scanned_files;
        let text = if scanned == 0 {
            "Starting scan...".to_string()
        } else {
            format!("Scanning {scanned} files...")
        };
        div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .child(
                        icons::circle_notch()
                            .size(s.px(10.))
                            .text_color(rgb(theme::accent()))
                            .with_timed_transformation(
                                TimedTransformation::rotation(
                                    PREPARING_SPIN,
                                    Transformation::default(),
                                )
                                .with_max_fps(30.),
                            ),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(s.px(9.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(text),
                    ),
            )
            .child(Self::index_progress_bar(s, index))
            .into_any_element()
    }

    fn index_progress_bar(s: Scale, index: usize) -> AnyElement {
        let width = s.px(72.);
        let travel = s.px(240.);
        let animation = Animation::new(INDEX_BAR_TRAVEL)
            .repeat_synced()
            .with_max_fps(30.);
        div()
            .relative()
            .h(s.px(3.))
            .w_full()
            .rounded_full()
            .bg(rgb(theme::line()))
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(0.))
                    .h_full()
                    .w(width)
                    .rounded_full()
                    .bg(rgb(theme::accent()))
                    .with_animation(
                        ("index-progress-bar", index),
                        animation,
                        move |bar, delta| bar.left(travel * delta),
                    ),
            )
            .into_any_element()
    }

    fn render_index_tree(
        s: Scale,
        mono: &SharedString,
        index: usize,
        files: &[String],
    ) -> AnyElement {
        let mut sorted: Vec<String> = files.to_vec();
        sorted.sort();
        let total = sorted.len();
        sorted.truncate(INDEX_TREE_FILES_MAX);
        let tree = build_index_tree(&sorted);
        let mut rows = Vec::new();
        let mut budget = INDEX_TREE_ROWS_MAX;
        push_index_tree_rows(s, mono, &tree, 0, &mut rows, &mut budget);
        let mut container = div()
            .id(SharedString::from(format!("index-tree-{index}")))
            .flex()
            .flex_col()
            .max_h(s.px(170.))
            .overflow_y_scroll()
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(theme::line()))
            .py(s.px(3.))
            .children(rows);
        if total > INDEX_TREE_FILES_MAX {
            container = container.child(
                div()
                    .px(s.px(6.))
                    .py(s.px(2.))
                    .font_family(mono.clone())
                    .text_size(s.px(9.))
                    .text_color(rgb(theme::fg_faint()))
                    .child(format!("Showing {INDEX_TREE_FILES_MAX} of {total} files")),
            );
        }
        container.into_any_element()
    }

    fn render_usage_popover(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let slices = self.usage_slices();
        let rest = s.px(48.);
        let travel = s.px(SURFACE_RISE);
        let inset = text_column_inset(
            window.viewport_size().width.as_f32(),
            self.text_width_percent,
        );
        let right = inset + s.px(16.);
        div()
            .id("usage-pop")
            .occlude()
            .absolute()
            .bottom(rest)
            .right(right)
            .w(s.px(204.))
            .pt(s.px(10.))
            .px(s.px(10.))
            .pb(s.px(8.))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .rounded(s.px(6.))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(10.))
                    .child(Self::usage_donut(s, &slices, self.usage_percent()))
                    .child(Self::usage_legend(s, &mono, &slices)),
            )
            .child(self.usage_controls(s, cx))
            .child(Self::usage_actions(s, &mono, &slices, cx))
            .with_animation(
                "usage-pop-enter",
                Animation::new(SURFACE_FADE).with_easing(ease_out_quint()),
                move |this, delta| this.opacity(delta).bottom(rest - travel * (1. - delta)),
            )
            .into_any_element()
    }

    fn usage_actions(
        s: Scale,
        mono: &SharedString,
        slices: &[sample::UsageSlice],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let tokens: u64 = slices.iter().map(|slice| slice.tokens).sum();
        let compact = with_tooltip(
            Self::small_icon_button(
                s,
                "usage-compact",
                icons::arrows_in(),
                tone(theme::fg(), 0.65),
            ),
            "Compact the context into a new session",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.compact_now(window, cx);
        }));
        let fork = with_tooltip(
            Self::small_icon_button(s, "usage-fork", icons::git_fork(), tone(theme::fg(), 0.65)),
            "Fork this session",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.fork_session(window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(s.px(6.))
            .mt(s.px(6.))
            .pt(s.px(6.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(
                div()
                    .font_family(mono.clone())
                    .text_size(s.px(10.))
                    .text_color(rgb(theme::fg_faint()))
                    .child(format!("~{tokens} tokens")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(compact)
                    .child(fork),
            )
            .into_any_element()
    }

    fn usage_donut(s: Scale, slices: &[sample::UsageSlice], total: u8) -> AnyElement {
        let size = s.px(68.);
        let mut cumulative = 0_f32;
        // One Svg layer per slice because an Svg is a single-color alpha mask.
        let mut arcs: Vec<AnyElement> = Vec::with_capacity(slices.len());
        for slice in slices {
            let percent = f32::from(slice.percent);
            if percent > 0. {
                arcs.push(
                    usage_slice_arc(percent, cumulative)
                        .absolute()
                        .top_0()
                        .left_0()
                        .size(size)
                        .text_color(rgb(slice.kind.color()))
                        .into_any_element(),
                );
            }
            cumulative += percent;
        }
        div()
            .relative()
            .flex_none()
            .size(size)
            .child(
                usage_donut_track()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(size)
                    .text_color(rgb(theme::ring_track())),
            )
            .children(arcs)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::fg_strong()))
                    .child(format!("{total}%")),
            )
            .into_any_element()
    }

    fn usage_legend(s: Scale, mono: &SharedString, slices: &[sample::UsageSlice]) -> AnyElement {
        let mut left: Vec<AnyElement> = Vec::new();
        let mut right: Vec<AnyElement> = Vec::new();
        for (index, slice) in slices.iter().enumerate() {
            let item = Self::usage_legend_item(s, mono, index, slice);
            if index % 2 == 0 {
                left.push(item);
            } else {
                right.push(item);
            }
        }
        div()
            .flex()
            .flex_row()
            .gap(s.px(8.))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(s.px(4.))
                    .flex_1()
                    .min_w_0()
                    .children(left),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(s.px(4.))
                    .flex_1()
                    .min_w_0()
                    .children(right),
            )
            .into_any_element()
    }

    fn usage_legend_item(
        s: Scale,
        mono: &SharedString,
        index: usize,
        slice: &sample::UsageSlice,
    ) -> AnyElement {
        let name = slice.kind.name();
        let percent = slice.percent;
        let color = slice.kind.color();
        let row = div()
            .id(("legend", index))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .font_family(mono.clone())
            .text_size(s.px(10.))
            .text_color(rgb(theme::fg_dim()))
            .child(
                div()
                    .flex_none()
                    .size(s.px(6.))
                    .rounded(s.px(2.))
                    .bg(rgb(color)),
            )
            .child(
                usage_kind_icon(slice.kind)
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.55)),
            )
            .child(format!("{percent}%"));
        with_tooltip(row, name).into_any_element()
    }

    fn usage_controls(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let auto_switch = with_tooltip(
            Self::switch_control(s, "auto-switch", self.settings.auto_compact),
            "Auto-compact the context",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.settings.auto_compact = !this.settings.auto_compact;
            cx.notify();
        }));
        let threshold = self.threshold_percent;
        div()
            .flex()
            .flex_col()
            .gap(s.px(6.))
            .mt(s.px(8.))
            .pt(s.px(8.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(7.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(
                        icons::arrows_in()
                            .size(s.px(12.))
                            .text_color(tone(theme::fg(), 0.6)),
                    )
                    .child(auto_switch)
                    .child(
                        div()
                            .w(s.px(30.))
                            .flex_none()
                            .text_right()
                            .font_family(mono.clone())
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child("Auto"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(7.))
                    .child(
                        icons::clock()
                            .size(s.px(12.))
                            .text_color(tone(theme::fg(), 0.6)),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Slider::new(&self.threshold)
                                .bg(rgb(theme::accent()))
                                .text_color(rgb(theme::accent())),
                        ),
                    )
                    .child(
                        div()
                            .w(s.px(30.))
                            .flex_none()
                            .text_right()
                            .font_family(mono)
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(format!("{threshold}%")),
                    ),
            )
            .into_any_element()
    }

    fn switch_control(s: Scale, id: &'static str, on: bool) -> Stateful<Div> {
        let track: Hsla = if on {
            tone(theme::accent(), 0.35)
        } else {
            rgb(theme::bg_active()).into()
        };
        let knob: Hsla = if on {
            rgb(theme::accent()).into()
        } else {
            rgb(theme::fg_dim()).into()
        };
        let offset = if on { 14. } else { 2. };
        div()
            .id(id)
            .relative()
            .flex_none()
            .w(s.px(26.))
            .h(s.px(14.))
            .rounded(s.px(8.))
            .bg(track)
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .top(s.px(2.))
                    .left(s.px(offset))
                    .size(s.px(10.))
                    .rounded(s.px(5.))
                    .bg(knob),
            )
    }

    fn render_sessions_sheet(&mut self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let directory_form = self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == SheetFormKind::NewDirectory);
        let session_form = self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == SheetFormKind::NewSession);
        let active_region = self.management.region;
        let mut children: Vec<AnyElement> = Vec::new();
        let mut selected_child_index = None;
        let mut active_header_index = None;

        let base = children.len();
        let (directory_children, selected) = self.render_directory_section(s, directory_form, cx);
        if active_region == ManagementRegion::Directories {
            active_header_index = Some(base);
        }
        if let Some(index) = selected {
            selected_child_index = Some(base + index);
        }
        children.extend(directory_children);

        let base = children.len();
        let (mcp_children, selected) = self.render_mcp_section(s, cx);
        if active_region == ManagementRegion::Mcp {
            active_header_index = Some(base);
        }
        if let Some(index) = selected {
            selected_child_index = Some(base + index);
        }
        children.extend(mcp_children);

        let base = children.len();
        let (session_children, selected) = self.render_session_section(s, session_form, cx);
        if active_region == ManagementRegion::Sessions {
            active_header_index = Some(base);
        }
        if let Some(index) = selected {
            selected_child_index = Some(base + index);
        }
        children.extend(session_children);

        if self.management.scroll_pending {
            if let Some(index) = selected_child_index.or(active_header_index) {
                self.management.scroll.scroll_to_item(index);
            }
            self.management.scroll_pending = false;
        }
        let footer = Some(self.render_sessions_footer(s, cx));
        Self::sheet_frame(
            s,
            SheetChrome {
                width: s.px(248.),
                icon: icons::tree_structure(),
                title: "Sessions",
                footer,
                scroll_handle: Some(self.management.scroll.clone()),
                session_drop_root: sessions_dir(),
            },
            children,
            cx,
        )
    }

    fn render_directory_section(
        &self,
        s: Scale,
        form_open: bool,
        cx: &Context<'_, Self>,
    ) -> (Vec<AnyElement>, Option<usize>) {
        let mut children = vec![self.section_head(
            s,
            SheetSection {
                icon: icons::star(),
                name: "Pinned directories",
                region: ManagementRegion::Directories,
                hint: Some("Drag a row into the context to associate it as a project"),
                new_tip: "New directory",
                kind: SheetFormKind::NewDirectory,
                multi: false,
            },
            cx,
        )];
        if form_open {
            let form = self.render_sheet_form(s, cx);
            children.push(Self::region_hover(
                "directory-form-region",
                ManagementRegion::Directories,
                form,
                cx,
            ));
        }
        let rows_start = children.len();
        let selected = self
            .management_selection(ManagementRegion::Directories)
            .map(|index| rows_start + index);
        children.extend(self.render_pinned_dirs(s, cx));
        (children, selected)
    }

    fn render_mcp_section(
        &self,
        s: Scale,
        cx: &Context<'_, Self>,
    ) -> (Vec<AnyElement>, Option<usize>) {
        let mut children = vec![self.section_head(
            s,
            SheetSection {
                icon: icons::hard_drives(),
                name: "MCP servers",
                region: ManagementRegion::Mcp,
                hint: Some("Drag a row into the context to add its MCP usage"),
                new_tip: "New MCP server",
                kind: SheetFormKind::NewMcp,
                multi: false,
            },
            cx,
        )];
        if self.mcp_form.is_some() {
            let form = self.render_mcp_form(s, cx);
            children.push(Self::region_hover(
                "mcp-form-region",
                ManagementRegion::Mcp,
                form,
                cx,
            ));
        }
        let rows_start = children.len();
        let selected = self
            .management_selection(ManagementRegion::Mcp)
            .map(|index| rows_start + index);
        children.extend(self.render_mcp_servers(s, cx));
        (children, selected)
    }

    fn render_session_section(
        &self,
        s: Scale,
        form_open: bool,
        cx: &Context<'_, Self>,
    ) -> (Vec<AnyElement>, Option<usize>) {
        let mut children = vec![self.section_head(
            s,
            SheetSection {
                icon: icons::chat_dots(),
                name: "Sessions",
                region: ManagementRegion::Sessions,
                hint: None,
                new_tip: "New session",
                kind: SheetFormKind::NewSession,
                multi: true,
            },
            cx,
        )];
        if form_open {
            let form = self.render_sheet_form(s, cx);
            children.push(Self::region_hover(
                "session-form-region",
                ManagementRegion::Sessions,
                form,
                cx,
            ));
        }
        let rows_start = children.len();
        let selected = self
            .management_selection(ManagementRegion::Sessions)
            .map(|index| rows_start + index);
        children.extend(self.render_session_rows(s, cx));
        (children, selected)
    }

    fn region_hover(
        id: &'static str,
        region: ManagementRegion,
        child: AnyElement,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .on_hover(management_region_hover(region, cx))
            .child(child)
            .into_any_element()
    }

    fn section_head(&self, s: Scale, section: SheetSection, cx: &Context<'_, Self>) -> AnyElement {
        let active = match section.kind {
            SheetFormKind::NewMcp => self.mcp_form.is_some(),
            kind => self
                .sheet_form
                .as_ref()
                .is_some_and(|form| form.kind == kind),
        };
        let focused = self.overlay == Overlay::Sessions
            && self.management.input_mode == ManagementInputMode::Keyboard
            && self.management.region == section.region;
        let region = section.region;
        let kind = section.kind;
        let new_button = with_tooltip(
            div()
                .id(SharedString::from(format!("sec-new-{}", section.name)))
                .size(s.px(20.))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .rounded(s.px(4.))
                .cursor_pointer()
                .when(active, |button| button.bg(rgb(theme::bg_hover())))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                    this.on_toggle_sheet_form(kind, window, cx);
                }))
                .child(
                    icons::plus()
                        .size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.55)),
                ),
            section.new_tip,
        );
        let mut row = div()
            .id(SharedString::from(format!("sec-head-{}", section.name)))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .pt(s.px(4.))
            .pb(s.px(3.))
            .pl(s.px(8.))
            .pr(s.px(6.))
            .rounded(s.px(3.))
            .when(focused, |row| row.bg(tone(theme::accent(), 0.10)))
            .on_hover(management_region_hover(region, cx))
            .text_color(rgb(if focused {
                theme::accent()
            } else {
                theme::fg_dim()
            }))
            .child(section.icon.size(s.px(10.)).text_color(if focused {
                rgb(theme::accent()).into()
            } else {
                tone(theme::fg(), 0.55)
            }))
            .child(div().flex_1().text_size(s.px(10.5)).child(section.name));
        if let Some(hint) = section.hint {
            row = row.child(with_tooltip(
                div()
                    .id(SharedString::from(format!("sec-hint-{}", section.name)))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(
                        icons::info()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.5)),
                    ),
                hint,
            ));
        }
        if section.multi {
            let color: Hsla = if self.multi_select {
                rgb(theme::accent()).into()
            } else {
                tone(theme::fg(), 0.55)
            };
            let toggle = with_tooltip(
                Self::small_icon_button(s, "sessions-multi", icons::list_checks(), color)
                    .when(self.multi_select, |button| {
                        button.bg(rgb(theme::bg_hover()))
                    }),
                "Select multiple sessions",
            )
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.on_toggle_multi_select(cx);
            }));
            row = row.child(toggle);
        }
        row.child(new_button).into_any_element()
    }

    fn render_sheet_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.sheet_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let field = Textarea::new(&form.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(mono.clone())
            .text_size(s.px(11.))
            .line_height(s.px(20.))
            .text_color(rgb(theme::fg_strong()));
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "sheet-form-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Create",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.submit_sheet_form(window, cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "sheet-form-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.sheet_form = None;
            cx.notify();
        }));
        let browse = with_tooltip(
            Self::small_icon_button(
                s,
                "sheet-form-browse",
                icons::folder_open(),
                tone(theme::fg(), 0.6),
            ),
            "Choose folder",
        )
        .on_click(cx.listener(|_this, _event: &ClickEvent, window, cx| {
            Self::browse_directory(window, cx);
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .mx(s.px(4.))
            .mb(s.px(4.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(field);
        if form.kind == SheetFormKind::NewDirectory && !form.path_candidates.is_empty() {
            column = column.child(self.render_directory_candidates(s, &mono, cx));
        }
        column = column.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(s.px(2.))
                .when(form.kind == SheetFormKind::NewDirectory, |row| {
                    row.child(browse)
                })
                .child(cancel)
                .child(confirm),
        );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    fn render_directory_candidates(
        &self,
        s: Scale,
        mono: &SharedString,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(form) = self.sheet_form.as_ref() else {
            return div().into_any_element();
        };
        let rows = form
            .path_candidates
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let candidate = path.clone();
                div()
                    .id(("sheet-path-candidate", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(4.))
                    .px(s.px(4.))
                    .py(s.px(3.))
                    .rounded(s.px(3.))
                    .cursor_pointer()
                    .when(index == 0, |row| row.bg(tone(theme::accent(), 0.10)))
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .font_family(mono.clone())
                    .text_size(s.px(10.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(div().min_w_0().truncate().child(path.clone()))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                        this.accept_directory_candidate(&candidate, window, cx);
                    }))
            });
        div()
            .id("sheet-path-candidates")
            .flex()
            .flex_col()
            .gap(s.px(1.))
            .children(rows)
            .into_any_element()
    }

    fn render_mcp_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.mcp_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let labeled = |label: &'static str, input: &Entity<TextareaState>| {
            div()
                .flex()
                .flex_col()
                .gap(s.px(1.))
                .child(
                    div()
                        .text_size(s.px(9.5))
                        .text_color(tone(theme::fg(), 0.5))
                        .child(label),
                )
                .child(
                    Textarea::new(input)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .font_family(mono.clone())
                        .text_size(s.px(11.))
                        .line_height(s.px(18.))
                        .text_color(rgb(theme::fg_strong())),
                )
        };
        let save_tip = if form.editing.is_some() {
            "Save"
        } else {
            "Create"
        };
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "mcp-form-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            save_tip,
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.submit_mcp_form(cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "mcp-form-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.mcp_form = None;
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .mx(s.px(4.))
            .mb(s.px(4.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(labeled("Name", &form.name))
            .child(labeled("Address", &form.url))
            .child(labeled("Start command", &form.start))
            .child(labeled("Stop command", &form.stop))
            .child(labeled("Process name", &form.process))
            .child(labeled("Working directory", &form.cwd))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    fn render_mcp_servers(&self, s: Scale, cx: &Context<'_, Self>) -> Vec<AnyElement> {
        let internal = internal_mcps();
        let mut rows = Vec::with_capacity(internal.len() + self.mcp_configs.len());
        for (index, server) in internal.iter().enumerate() {
            let selected = self.is_management_row_selected(ManagementRegion::Mcp, index);
            let deleting = self
                .management_delete_matches(&ManagementItem::InternalMcp(server.name.to_string()));
            rows.push(Self::render_internal_mcp_row(
                s, index, server, selected, deleting, cx,
            ));
        }
        let offset = internal.len();
        for (index, config) in self.mcp_configs.iter().enumerate() {
            let status = self
                .mcp_status
                .get(&config.name)
                .copied()
                .unwrap_or(McpStatus::Starting);
            let selected = self.is_management_row_selected(ManagementRegion::Mcp, offset + index);
            let deleting =
                self.management_delete_matches(&ManagementItem::McpConfig(config.name.clone()));
            rows.push(Self::render_mcp_config_row(
                s, index, config, status, selected, deleting, cx,
            ));
        }
        rows
    }

    fn render_internal_mcp_row(
        s: Scale,
        index: usize,
        server: &rin_core::InternalMcp,
        selected: bool,
        deleting: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let group = SharedString::from(format!("mcp-internal-{index}"));
        let row = div()
            .id(view_id("mcp-internal", index, 0))
            .group(group)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .py(s.px(4.))
            .h(s.px(30.))
            .rounded(s.px(4.))
            .when(!deleting, |row| {
                row.hover(|style| style.bg(rgb(theme::bg_hover())))
            })
            .when(selected, management_selected_style)
            .when(deleting, management_delete_style)
            .on_hover(management_region_hover(ManagementRegion::Mcp, cx))
            .child(
                icons::dots_six_vertical()
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.35)),
            )
            .child(mcp_status_icon(
                s,
                icons::hard_drives(),
                McpStatus::Connected,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(server.name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(s.px(3.))
                            .py(px(0.))
                            .rounded(s.px(2.))
                            .border_1()
                            .border_color(tone(theme::fg(), 0.16))
                            .font_family(mono)
                            .text_size(s.px(7.))
                            .line_height(s.px(9.))
                            .text_color(tone(theme::fg(), 0.5))
                            .child("INTERNAL"),
                    ),
            );
        let name = server.name.to_string();
        let row = row.on_drag(McpDrag { name }, |drag, _offset, _window, cx| {
            let name = drag.name.clone();
            cx.new(move |_| McpDragPreview { name })
        });
        with_tooltip(
            row,
            "Built-in MCP server, connected. Drag into the context to add its MCP usage",
        )
        .into_any_element()
    }

    fn render_mcp_config_row(
        s: Scale,
        index: usize,
        config: &McpConfig,
        status: McpStatus,
        selected: bool,
        deleting: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let group = SharedString::from(format!("mcp-server-{index}"));
        let edit_name = config.name.clone();
        let delete_name = config.name.clone();
        let edit = Self::small_icon_button(
            s,
            view_id("mcp-edit", index, 0),
            icons::pencil_simple(),
            tone(theme::fg(), 0.55),
        )
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            this.on_edit_mcp(&edit_name, window, cx);
        }));
        let remove = Self::small_icon_button(
            s,
            view_id("mcp-remove", index, 0),
            icons::x(),
            tone(theme::fg(), 0.4),
        )
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
        .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
            this.on_delete_mcp(&delete_name, cx);
        }));
        let stop = config
            .process
            .as_deref()
            .is_some_and(|process| !process.trim().is_empty())
            .then(|| {
                let stop_name = config.name.clone();
                let button = Self::small_icon_button(
                    s,
                    view_id("mcp-stop", index, 0),
                    icons::power(),
                    tone(theme::red(), 0.8),
                )
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .on_click(cx.listener(
                    move |_this, _event: &ClickEvent, _window, cx| {
                        Self::on_stop_mcp(&stop_name, cx);
                    },
                ));
                with_tooltip(button, "Stop process")
            });
        let row = div()
            .id(view_id("mcp-server", index, 0))
            .group(group)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .py(s.px(4.))
            .h(s.px(30.))
            .rounded(s.px(4.))
            .when(!deleting, |row| {
                row.hover(|style| style.bg(rgb(theme::bg_hover())))
            })
            .when(selected, management_selected_style)
            .when(deleting, management_delete_style)
            .on_hover(management_region_hover(ManagementRegion::Mcp, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(
                        icons::dots_six_vertical()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.35)),
                    )
                    .child(mcp_status_icon(s, icons::hard_drives(), status))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono)
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(config.name.clone()),
                    ),
            )
            .child(edit)
            .child(remove)
            .when_some(stop, gpui::ParentElement::child);
        let drag_name = config.name.clone();
        let row = row.on_drag(McpDrag { name: drag_name }, |drag, _offset, _window, cx| {
            let name = drag.name.clone();
            cx.new(move |_| McpDragPreview { name })
        });
        with_tooltip(row, mcp_status_tip(status)).into_any_element()
    }

    fn render_pinned_dirs(&self, s: Scale, cx: &Context<'_, Self>) -> Vec<AnyElement> {
        if self.pinned_dirs.is_empty() {
            return vec![
                div()
                    .id("pinned-dirs-empty")
                    .px(s.px(14.))
                    .py(s.px(6.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_faint()))
                    .on_hover(management_region_hover(ManagementRegion::Directories, cx))
                    .child("No pinned directories")
                    .into_any_element(),
            ];
        }
        let mono = theme::mono(cx);
        self.pinned_dirs
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let selected =
                    self.is_management_row_selected(ManagementRegion::Directories, index);
                let deleting =
                    self.management_delete_matches(&ManagementItem::Directory(path.clone()));
                let icon = if is_ssh_directory(path) {
                    icons::globe()
                } else {
                    icons::desktop()
                };
                let row_group = SharedString::from(format!("pinned-dir-{index}"));
                let click_area = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(
                        icons::dots_six_vertical()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.35)),
                    )
                    .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(path.clone()),
                    );
                let remove = Self::small_icon_button(
                    s,
                    view_id("pinned-remove", index, 0),
                    icons::x(),
                    tone(theme::fg(), 0.4),
                )
                .opacity(0.)
                .group_hover(row_group.clone(), |style| style.opacity(1.))
                .on_click(cx.listener(
                    move |this, _event: &ClickEvent, _window, cx| {
                        this.on_remove_pinned(index, cx);
                    },
                ));
                let row = div()
                    .id(("pinned-dir", index))
                    .group(row_group)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .pl(s.px(4.))
                    .pr(s.px(2.))
                    .py(s.px(4.))
                    .rounded(s.px(4.))
                    .when(!deleting, |row| {
                        row.hover(|style| style.bg(rgb(theme::bg_hover())))
                    })
                    .when(selected, management_selected_style)
                    .when(deleting, management_delete_style)
                    .on_hover(management_region_hover(ManagementRegion::Directories, cx))
                    .child(click_area)
                    .child(remove);
                let row = row.on_drag(
                    DirectoryDrag { path: path.clone() },
                    |drag, _offset, _window, cx| {
                        let path = drag.path.clone();
                        cx.new(move |_| DirectoryDragPreview { path })
                    },
                );
                with_tooltip(row, "Drag into the context to associate as a project")
                    .into_any_element()
            })
            .collect()
    }

    fn render_session_rows(&self, s: Scale, cx: &Context<'_, Self>) -> Vec<AnyElement> {
        if self.session_tree.is_empty() {
            return vec![
                div()
                    .id("sessions-empty")
                    .px(s.px(14.))
                    .py(s.px(6.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_faint()))
                    .on_hover(management_region_hover(ManagementRegion::Sessions, cx))
                    .child("No sessions")
                    .into_any_element(),
            ];
        }
        let mut rows = Vec::new();
        let mut index = 0;
        self.push_session_rows(s, &self.session_tree, 0, &mut index, &mut rows, cx);
        rows
    }

    fn push_session_rows(
        &self,
        s: Scale,
        nodes: &[SessionNode],
        depth: usize,
        index: &mut usize,
        rows: &mut Vec<AnyElement>,
        cx: &Context<'_, Self>,
    ) {
        for node in nodes {
            match node {
                SessionNode::Session(file) => {
                    let selected =
                        self.is_management_row_selected(ManagementRegion::Sessions, *index);
                    let deleting =
                        self.management_delete_matches(&ManagementItem::Session(file.path.clone()));
                    *index += 1;
                    rows.push(self.session_row(s, file, depth, selected, deleting, cx));
                }
                SessionNode::Folder(folder) => {
                    let selected =
                        self.is_management_row_selected(ManagementRegion::Sessions, *index);
                    let deleting = self.management_delete_matches(&ManagementItem::SessionFolder(
                        folder.path.clone(),
                    ));
                    *index += 1;
                    let collapsed = self.collapsed_folders.contains(&folder.path);
                    let caret = if collapsed {
                        icons::caret_right()
                    } else {
                        icons::caret_down()
                    };
                    let path = folder.path.clone();
                    let folder_row = div()
                        .id(SharedString::from(format!(
                            "tree-folder-{}",
                            folder.path.display()
                        )))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(s.px(6.))
                        .h(s.px(30.))
                        .pl(session_depth_px(s, depth))
                        .pr(s.px(4.))
                        .rounded(s.px(4.))
                        .cursor_pointer()
                        .font_family(theme::mono(cx))
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::fg_dim()))
                        .when(!deleting, |row| {
                            row.hover(|style| style.bg(rgb(theme::bg_hover())))
                        })
                        .when(selected, management_selected_style)
                        .when(deleting, management_delete_style)
                        .on_hover(management_region_hover(ManagementRegion::Sessions, cx))
                        .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                            this.on_toggle_folder(path.clone(), cx);
                        }))
                        .child(caret.size(s.px(10.)).text_color(tone(theme::fg(), 0.55)))
                        .child(
                            icons::folder_simple()
                                .size(s.px(12.))
                                .text_color(tone(theme::fg(), 0.55)),
                        )
                        .child(div().min_w_0().truncate().child(folder.name.clone()));
                    let drop_dir = folder.path.clone();
                    let folder_row = folder_row
                        .on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                            this.on_move_session(&drag.path, &drop_dir, cx);
                        }))
                        .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                            style.bg(tone(theme::accent(), 0.16))
                        });
                    rows.push(folder_row.into_any_element());
                    if !collapsed {
                        self.push_session_rows(s, &folder.children, depth + 1, index, rows, cx);
                    }
                }
            }
        }
    }

    fn render_sessions_footer(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let has_checked = !self.checked_sessions.is_empty();
        let delete = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-delete",
                icons::trash(),
                if has_checked {
                    tone(theme::red(), 0.9)
                } else {
                    tone(theme::fg(), 0.3)
                },
            ),
            "Delete selected",
        );
        let delete = if has_checked {
            delete.on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                let paths: Vec<PathBuf> = this.checked_sessions.iter().cloned().collect();
                this.delete_sessions(&paths, window, cx);
            }))
        } else {
            delete
        };
        let select_all = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-select-all",
                icons::checks(),
                tone(theme::fg(), 0.6),
            ),
            "Select all",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.on_select_all_sessions(cx);
        }));
        let select_none = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-select-none",
                icons::square(),
                tone(theme::fg(), 0.6),
            ),
            "Deselect all",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.on_deselect_all_sessions(cx);
        }));
        let open_folder = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-open-folder",
                icons::folder_open(),
                tone(theme::fg(), 0.6),
            ),
            "Open session folder",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.open_session_folder(cx);
        }));
        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .child(open_folder)
            .when(self.multi_select, |row| row.child(delete));
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .when(self.multi_select, |row| {
                row.child(select_all).child(select_none)
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .flex_none()
            .h(s.px(32.))
            .px(s.px(8.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(left)
            .child(right)
            .into_any_element()
    }

    fn session_row(
        &self,
        s: Scale,
        file: &SessionFile,
        depth: usize,
        selected: bool,
        deleting: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let renaming = self.sheet_form.as_ref().is_some_and(|form| {
            form.kind == SheetFormKind::RenameSession
                && form.target.as_deref() == Some(file.path.as_path())
        });
        if renaming {
            return self.render_rename_row(s, cx);
        }
        let active = self.current_session.as_deref() == Some(file.path.as_path());
        let checked = self.checked_sessions.contains(&file.path);
        let path = file.path.clone();
        let open_path = file.path.clone();
        let group = SharedString::from(format!("session-row-{}", file.path.display()));
        let row = div()
            .id(SharedString::from(format!(
                "session-{}",
                file.path.display()
            )))
            .group(group.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(30.))
            .pl(session_depth_px(s, depth))
            .pr(s.px(4.))
            .rounded(s.px(4.))
            .cursor_pointer()
            .font_family(theme::mono(cx))
            .text_size(s.px(10.5))
            .text_color(rgb(theme::fg_dim()))
            .when(self.multi_select && checked, |row| {
                row.bg(tone(theme::accent(), 0.16))
                    .text_color(rgb(theme::fg_strong()))
            })
            .when(!self.multi_select && active, |row| {
                row.bg(tone(theme::accent(), 0.13))
            })
            .when(selected, management_selected_style)
            .when(deleting, management_delete_style)
            .when(
                !(active || selected || deleting || (self.multi_select && checked)),
                |row| row.hover(|style| style.bg(rgb(theme::bg_hover()))),
            )
            .on_hover(management_region_hover(ManagementRegion::Sessions, cx))
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                if this.multi_select {
                    this.on_toggle_checked(path.clone(), cx);
                } else {
                    this.open_session(open_path.clone(), window, cx);
                }
            }));
        if self.multi_select {
            let icon = if checked {
                icons::check_square_fill()
            } else {
                icons::square()
            };
            return row
                .child(icon.size(s.px(13.)).text_color(if checked {
                    rgb(theme::accent()).into()
                } else {
                    tone(theme::fg(), 0.55)
                }))
                .child(div().min_w_0().truncate().child(file.name.clone()))
                .into_any_element();
        }
        let actions = Self::session_row_actions(s, file, group, cx);
        let leading = self.session_row_leading(s, file, cx);
        let drop_dir = file.path.parent().map(Path::to_path_buf);
        let row = row
            .on_drag(
                SessionDrag {
                    path: file.path.clone(),
                },
                |drag, _offset, _window, cx| {
                    let name = drag
                        .path
                        .file_stem()
                        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
                    cx.new(move |_| SessionDragPreview { name })
                },
            )
            .when_some(drop_dir, |row, dir| {
                row.on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                    this.on_move_session(&drag.path, &dir, cx);
                }))
                .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                    style.bg(tone(theme::accent(), 0.12))
                })
            });
        row.child(leading)
            .child(div().flex_1().min_w_0().truncate().child(file.name.clone()))
            .child(actions)
            .into_any_element()
    }

    fn session_row_leading(
        &self,
        s: Scale,
        file: &SessionFile,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        if self.session_is_running(&file.path) {
            let pause_path = file.path.clone();
            return with_tooltip(
                div()
                    .id(SharedString::from(format!(
                        "session-pause-{}",
                        file.path.display()
                    )))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        this.pause_session(&pause_path, cx);
                    }))
                    .child(
                        icons::pause_fill()
                            .size(s.px(12.))
                            .text_color(rgb(theme::red())),
                    ),
                "Pause session",
            )
            .into_any_element();
        }
        icons::chat_dots()
            .size(s.px(12.))
            .text_color(tone(theme::fg(), 0.55))
            .into_any_element()
    }

    fn session_row_actions(
        s: Scale,
        file: &SessionFile,
        group: SharedString,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let rename_path = file.path.clone();
        let delete_path = file.path.clone();
        let rename = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("session-rename-{}", file.path.display())),
                icons::pencil_simple(),
                tone(theme::fg(), 0.5),
            )
            .size(s.px(18.))
            .opacity(0.)
            .group_hover(group.clone(), |style| style.opacity(1.)),
            "Rename (F2)",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.start_rename(rename_path.clone(), window, cx);
        }));
        let delete = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("session-delete-{}", file.path.display())),
                icons::trash(),
                tone(theme::fg(), 0.5),
            )
            .size(s.px(18.))
            .opacity(0.)
            .group_hover(group, |style| style.opacity(1.)),
            "Delete (Del)",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.delete_sessions(std::slice::from_ref(&delete_path), window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(1.))
            .child(rename)
            .child(delete)
            .into_any_element()
    }

    fn render_rename_row(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.sheet_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let field = Textarea::new(&form.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(mono)
            .text_size(s.px(11.))
            .line_height(s.px(20.))
            .text_color(rgb(theme::fg_strong()));
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "rename-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Rename",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.submit_sheet_form(window, cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "rename-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.sheet_form = None;
            this.focus.focus(window, cx);
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .mx(s.px(4.))
            .my(s.px(1.))
            .p(s.px(4.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(div().flex_1().min_w_0().child(field))
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    fn sheet_frame(
        s: Scale,
        chrome: SheetChrome,
        body: Vec<AnyElement>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let SheetChrome {
            width,
            icon,
            title,
            footer,
            scroll_handle,
            session_drop_root,
        } = chrome;
        let close = with_tooltip(
            Self::small_icon_button(s, "sheet-left-close", icons::x(), tone(theme::fg(), 0.6)),
            "Close",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.close_overlay(window, cx);
        }));
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(36.))
            .flex_none()
            .pl(s.px(10.))
            .pr(s.px(6.))
            .border_b_1()
            .border_color(rgb(theme::line()))
            .child(icon.size(s.px(15.)).text_color(tone(theme::fg(), 0.6)))
            .child(
                div()
                    .flex_1()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(title),
            )
            .child(close);
        let frame = div()
            .id("sheet-left")
            .occlude()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(width)
            .max_w(relative(0.74))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_chrome()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_2xl();
        let mut body_div = div()
            .id("sheet-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt(s.px(6.))
            .pb(s.px(10.))
            .px(s.px(4.));
        if let Some(handle) = scroll_handle {
            body_div = body_div.track_scroll(&handle);
        }
        if let Some(root) = session_drop_root {
            body_div = body_div
                .on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                    this.on_move_session(&drag.path, &root, cx);
                }))
                .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                    style.bg(tone(theme::accent(), 0.04))
                });
        }
        let frame = frame.child(head).child(body_div.children(body));
        let frame = match footer {
            Some(footer) => frame.child(footer),
            None => frame,
        };
        // The sheet fades in while sliding out of the left edge, so opening reads as a
        // surface arriving instead of the layout snapping.
        frame
            .with_animation(
                "sheet-left-enter",
                Animation::new(SURFACE_FADE).with_easing(ease_out_quint()),
                move |this, delta| this.opacity(delta).left(s.px(SURFACE_RISE) * (delta - 1.)),
            )
            .into_any_element()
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
        self.stick = self.context_list.is_following_tail();
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let overlay = self.render_overlay(window, cx);
        let mut root = div()
            .id("root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .capture_any_mouse_down(cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                this.note_management_mouse_activity(cx);
            }))
            .on_mouse_move(cx.listener(|this, _event: &MouseMoveEvent, _window, cx| {
                this.note_management_mouse_activity(cx);
            }))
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
            .when(!self.stick, |this| {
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
        if let Some(command_bar) = self.render_command_bar(cx) {
            root = root.child(command_bar);
        }
        root.child(Self::zoom_canvas(cx))
    }
}

fn load_skills(projects: &[String]) -> Vec<Skill> {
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

fn command_candidates_for(models: &[CommandModel]) -> Vec<CommandCandidate> {
    let mut candidates = Vec::new();
    let mut push = |label: String, detail: String, action: CommandAction| {
        candidates.push(CommandCandidate {
            label,
            detail,
            action,
        });
    };
    push(
        ":help".to_string(),
        "Show all keyboard shortcuts".to_string(),
        CommandAction::Help,
    );
    push(
        ":compact".to_string(),
        "Compact the conversation into a new session".to_string(),
        CommandAction::Compact,
    );
    for effort in ReasoningEffort::ALL {
        push(
            format!(":think {}", effort.wire()),
            format!("Set reasoning effort to {}", effort.name()),
            CommandAction::Think(effort),
        );
    }
    for model in models {
        push(
            format!(":model {}", model.model_name),
            format!("{} ({})", model.provider_name, model.model),
            CommandAction::Model {
                provider: model.provider.clone(),
                model: model.model.clone(),
            },
        );
    }
    push(
        ":theme day".to_string(),
        "Use the light theme".to_string(),
        CommandAction::Theme { dark: false },
    );
    push(
        ":theme night".to_string(),
        "Use the dark theme".to_string(),
        CommandAction::Theme { dark: true },
    );
    push(
        ":auto-compact".to_string(),
        "Toggle automatic context compaction".to_string(),
        CommandAction::AutoCompactToggle,
    );
    push(
        ":auto-compact on".to_string(),
        "Enable automatic context compaction".to_string(),
        CommandAction::AutoCompact { enabled: true },
    );
    push(
        ":auto-compact off".to_string(),
        "Disable automatic context compaction".to_string(),
        CommandAction::AutoCompact { enabled: false },
    );
    for percent in [50_u8, 75, 95] {
        push(
            format!(":auto-compact-threshold {percent}"),
            format!("Compact at {percent}% context usage"),
            CommandAction::AutoCompactThreshold(percent),
        );
    }
    candidates
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThresholdCommand {
    NotThreshold,
    MissingArgument,
    Valid(u8),
}

fn parse_threshold_command(text: &str) -> Result<ThresholdCommand, String> {
    let Some(rest) = text.trim().strip_prefix(':') else {
        return Ok(ThresholdCommand::NotThreshold);
    };
    let mut parts = rest.split_whitespace();
    let Some(command) = parts.next() else {
        return Ok(ThresholdCommand::NotThreshold);
    };
    if !command.eq_ignore_ascii_case("auto-compact-threshold") {
        return Ok(ThresholdCommand::NotThreshold);
    }
    let Some(argument) = parts.next() else {
        return Ok(ThresholdCommand::MissingArgument);
    };
    if parts.next().is_some() {
        return Err("Threshold must be a single integer from 50 to 95".to_string());
    }
    let Ok(value) = argument.parse::<u8>() else {
        return Err("Threshold must be an integer from 50 to 95".to_string());
    };
    if !(50..=95).contains(&value) {
        return Err("Threshold must be between 50 and 95".to_string());
    }
    Ok(ThresholdCommand::Valid(value))
}

fn filter_command_candidates(
    candidates: Vec<CommandCandidate>,
    text: &str,
) -> Vec<CommandCandidate> {
    let Some(rest) = text.trim().strip_prefix(':') else {
        return Vec::new();
    };
    let query = rest
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if query.is_empty() {
        return candidates;
    }
    candidates
        .into_iter()
        .filter(|candidate| {
            candidate
                .label
                .strip_prefix(':')
                .unwrap_or(&candidate.label)
                .to_lowercase()
                .starts_with(&query)
        })
        .collect()
}

fn slash_candidates(skills: &[Skill], query: &str) -> Vec<SlashCandidate> {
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

fn skill_context_body(skill: &Skill, content: &str) -> String {
    format!(
        "Skill: `{}`\nPath: `{}`\n\n{}",
        skill.name,
        skill.path.display(),
        content.trim()
    )
    .trim()
    .to_string()
}

fn queue_content(text: &str) -> InputContent {
    match build_queue_content(text) {
        Ok(content) => content,
        Err(error) => {
            eprintln!("rin: queue token scan failed: {error}");
            InputContent::new(text)
        }
    }
}

fn build_queue_content(text: &str) -> Result<InputContent, InlineTokenError> {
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

fn token_chip(context: &InlineTokenContext, cx: &App, s: Scale) -> AnyElement {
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

fn context_list_for(session: &Session) -> ListState {
    let list = ListState::new(
        session.elements.len() + CONTEXT_TRAILING_ITEMS,
        ListAlignment::Bottom,
        px(CONTEXT_OVERDRAW),
    );
    list.set_follow_mode(FollowMode::Tail);
    list
}

fn default_fold(element: &Element) -> FoldState {
    match element.kind {
        ElementKind::User | ElementKind::Assistant => FoldState::Expanded,
        ElementKind::Thinking => FoldState::Half,
        ElementKind::ToolCall | ElementKind::ToolResult => {
            let (summary, _) = content::split_tool_body(&element.body);
            let name = summary.split_whitespace().next().unwrap_or_default();
            let expanded = (name == "terminal" && element.kind == ElementKind::ToolCall)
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

/// Splits ANSI text into lines of plain text with highlight ranges resolved
/// against the document palette.
fn ansi_highlight_lines(text: &str, base: Hsla) -> Vec<HighlightedLine> {
    let mut lines: Vec<HighlightedLine> = vec![(String::new(), Vec::new())];
    for span in parse_ansi(text) {
        if span.text.is_empty() {
            continue;
        }
        let highlight = span_highlight(&span, base);
        for (index, piece) in span.text.split('\n').enumerate() {
            if index > 0 {
                lines.push((String::new(), Vec::new()));
            }
            if piece.is_empty() {
                continue;
            }
            if let Some((line, runs)) = lines.last_mut() {
                let start = line.len();
                line.push_str(piece);
                let end = line.len();
                if let Some(style) = highlight {
                    runs.push((start..end, style));
                }
            }
        }
    }
    lines
}

fn span_highlight(span: &AnsiSpan, base: Hsla) -> Option<HighlightStyle> {
    if span.is_plain() {
        return None;
    }
    let color = span.foreground.map(|color| theme::ansi_color(color, base));
    let background_color = span
        .background
        .map(|color| theme::ansi_color(color, rgb(theme::code_block_bg()).into()));
    let font_weight = span
        .attributes
        .contains(AnsiAttributes::BOLD)
        .then_some(FontWeight::BOLD);
    let font_style = span
        .attributes
        .contains(AnsiAttributes::ITALIC)
        .then_some(FontStyle::Italic);
    let underline = span
        .attributes
        .contains(AnsiAttributes::UNDERLINE)
        .then(|| UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: false,
        });
    let fade_out = span
        .attributes
        .contains(AnsiAttributes::DIM)
        .then_some(0.6_f32);
    Some(HighlightStyle {
        color,
        font_weight,
        font_style,
        background_color,
        underline,
        strikethrough: None,
        fade_out,
    })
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

fn text_column_inset(width: f32, percent: f32) -> Pixels {
    let percent = percent.clamp(TEXT_WIDTH_MIN, TEXT_WIDTH_MAX);
    px((width * (1. - percent / 100.) / 2.).max(0.))
}

fn drag_text_width(drag: ResizeDrag, pointer_x: f32, width: f32) -> f32 {
    let delta = pointer_x - drag.start_x;
    let change = match drag.side {
        ResizeSide::Left => -delta,
        ResizeSide::Right => delta,
    };
    (change * 2. / width)
        .mul_add(100., drag.start_percent)
        .clamp(TEXT_WIDTH_MIN, TEXT_WIDTH_MAX)
}

/// Which resize handle a pointer at `relative_x` across the context column is close
/// enough to.
fn near_handle(
    relative_x: Pixels,
    width: Pixels,
    inset: Pixels,
    reach: Pixels,
) -> Option<ResizeSide> {
    if (relative_x - inset).abs() <= reach {
        return Some(ResizeSide::Left);
    }
    if (relative_x - (width - inset)).abs() <= reach {
        return Some(ResizeSide::Right);
    }
    None
}

const fn preview_edge(kind: ElementKind) -> content::PreviewEnd {
    match kind {
        ElementKind::Thinking => content::PreviewEnd::Tail,
        _ => content::PreviewEnd::Head,
    }
}

/// Text of the error bar, including how many retries ran for a failed request.
fn error_display(message: &str, retry: Option<&RequestRetry>) -> String {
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
fn preview_fills_area(body: &str, text: &str) -> bool {
    let lines = body.lines().filter(|line| !line.trim().is_empty()).count();
    lines >= PREVIEW_LINES || text.chars().count() > PREVIEW_CHARS
}

fn view_id(prefix: &'static str, index: usize, slot: usize) -> SharedString {
    SharedString::from(format!("{prefix}-{index}-{slot}"))
}

fn clipboard_paths(text: &str) -> Option<Vec<PathBuf>> {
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

fn clipboard_path(token: &str) -> Option<PathBuf> {
    let raw = token.strip_prefix("file://").map_or_else(
        || token.to_string(),
        |uri| file_uri_path(uri.strip_prefix("localhost").unwrap_or(uri)),
    );
    let path = PathBuf::from(raw);
    (path.is_absolute() && path.is_file()).then_some(path)
}

fn file_uri_path(uri: &str) -> String {
    let decoded = percent_decode(uri);
    #[cfg(windows)]
    if let Some(rest) = decoded.strip_prefix('/') {
        return rest.to_string();
    }
    decoded
}

fn percent_decode(text: &str) -> String {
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

const fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn compacted_session(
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

fn collect_session_paths(nodes: &[SessionNode]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for node in nodes {
        match node {
            SessionNode::Session(file) => paths.push(file.path.clone()),
            SessionNode::Folder(folder) => paths.extend(collect_session_paths(&folder.children)),
        }
    }
    paths
}

fn conversation_excerpt(session: &Session) -> String {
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

fn clean_title(raw: &str) -> Option<String> {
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

fn option_id((element, question, option): OptionKey) -> SharedString {
    SharedString::from(format!("opt-{element}-{question}-{option}"))
}

struct WindowMetrics {
    width: f32,
    height: f32,
    x: Option<f32>,
    y: Option<f32>,
    display: Option<String>,
    maximized: bool,
}

fn task_time_hint(started: Instant) -> Option<String> {
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    (ms > TASK_TIME_HINT_MS).then(|| {
        hint_body(
            "Time",
            &format!("The task took {}.", format_duration_ms(ms)),
        )
    })
}

fn time_gap_hint(timing: Timing) -> Option<String> {
    let gap = timing.since_ms?;
    (gap > IDLE_TIME_HINT_MS).then(|| {
        hint_body(
            "Time",
            &format!(
                "The user started a new session {} after the previous session ended.",
                format_duration_ms(gap)
            ),
        )
    })
}

fn hint_title(body: &str) -> &str {
    let (title, _) = split_hint_body(body);
    if title.is_empty() { "Hint" } else { title }
}

fn stamp_element_timing(elements: &[Element], element: &mut Element) {
    if element.timing.is_some() {
        return;
    }
    let at_ms = now_ms();
    let since_ms = if matches!(element.kind, ElementKind::User | ElementKind::Answer) {
        elements
            .iter()
            .rev()
            .find_map(|element| element.timing)
            .map(|timing| at_ms.saturating_sub(timing.at_ms))
    } else {
        None
    };
    element.timing = Some(Timing::at(at_ms, since_ms));
}

fn last_terminal_command_ms(session: &Session) -> Option<u64> {
    session
        .elements
        .iter()
        .rev()
        .filter(|element| element.kind == ElementKind::ToolResult)
        .find(|element| {
            element
                .body
                .lines()
                .next()
                .is_some_and(|line| line.split_whitespace().next() == Some("terminal"))
        })
        .and_then(|element| element.timing.map(|timing| timing.at_ms))
}

fn initial_window_state(
    ui_state: &UiState,
    metrics: &WindowMetrics,
    window_style: WindowStyle,
    start_minimized: bool,
) -> WindowState {
    let tiling = window_style == WindowStyle::TilingWm;
    WindowState {
        width: metrics.width,
        height: metrics.height,
        x: if tiling { None } else { ui_state.window_x },
        y: if tiling { None } else { ui_state.window_y },
        display: if tiling {
            None
        } else {
            ui_state.window_display.clone()
        },
        maximized: !tiling && ui_state.window_maximized,
        minimized: start_minimized,
    }
}

fn window_metrics(window: &Window, cx: &App) -> WindowMetrics {
    let bounds = window.window_bounds().get_bounds();
    let state = UiState {
        width: bounds.size.width.as_f32(),
        height: bounds.size.height.as_f32(),
        ..UiState::default()
    }
    .normalized();
    WindowMetrics {
        width: state.width,
        height: state.height,
        x: Some(bounds.origin.x.as_f32()),
        y: Some(bounds.origin.y.as_f32()),
        display: window
            .display(cx)
            .and_then(|display| display.uuid().ok().map(|id| id.to_string())),
        maximized: window.is_maximized(),
    }
}

#[cfg(debug_assertions)]
const DEBUG_RELOAD_POLL: Duration = Duration::from_millis(100);

#[cfg(debug_assertions)]
fn debug_reload_path() -> Option<PathBuf> {
    std::env::var_os("RIN_DEBUG_RELOAD_FILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| rin_core::config_dir().map(|dir| dir.join("debug-reload")))
}

#[cfg(debug_assertions)]
fn debug_reload_ack_path(trigger: &Path) -> Option<PathBuf> {
    let name = trigger.file_name()?.to_string_lossy();
    Some(trigger.with_file_name(format!("{name}.ack")))
}

#[cfg(debug_assertions)]
fn debug_resume_path() -> Option<PathBuf> {
    rin_core::config_dir().map(|dir| dir.join("debug-resume"))
}

#[cfg(debug_assertions)]
fn take_debug_resume() -> bool {
    let Some(path) = debug_resume_path() else {
        return false;
    };
    let resume = path.exists();
    if resume {
        let _ = fs::remove_file(path);
    }
    resume
}

fn normalized_zoom(zoom: f32) -> f32 {
    UiState {
        zoom,
        ..UiState::default()
    }
    .normalized()
    .zoom
}

fn pinned_title_index(
    count: usize,
    item_ix: usize,
    offset_in_item: Pixels,
    header_pad: Pixels,
) -> Option<usize> {
    (item_ix < count && offset_in_item > header_pad).then_some(item_ix)
}

fn zoom_lines(delta: &ScrollDelta) -> f32 {
    match delta {
        ScrollDelta::Lines(delta) => delta.y,
        ScrollDelta::Pixels(delta) => f32::from(delta.y) / ZOOM_WHEEL_PIXELS,
    }
}

fn zoom_after(zoom: f32, lines: f32) -> f32 {
    let steps = lines.clamp(-1., 1.);
    (zoom * ZOOM_STEP.powf(steps)).clamp(ZOOM_MIN, ZOOM_MAX)
}

fn permission_icon(permission: Permission) -> (fn() -> Svg, Hsla) {
    match permission {
        Permission::Chat => (icons::chat_circle as fn() -> Svg, tone(theme::fg(), 0.6)),
        Permission::ReadOnly => (icons::eye, tone(theme::fg(), 0.6)),
        Permission::AskAll => (icons::hand_palm, rgb(theme::amber()).into()),
        Permission::AskTerminal => (icons::terminal_window, rgb(theme::amber()).into()),
        Permission::Allow => (icons::lightning, tone(theme::fg(), 0.6)),
    }
}

const fn permission_label(permission: Permission) -> &'static str {
    match permission {
        Permission::Chat => "Chat",
        Permission::ReadOnly => "ReadOnly",
        Permission::AskAll => "Ask All",
        Permission::AskTerminal => "Ask Terminal",
        Permission::Allow => "Allow",
    }
}

const fn permission_tip(permission: Permission) -> &'static str {
    match permission {
        Permission::Chat => "Chat only, no tools, may ask questions",
        Permission::ReadOnly => "Read-only, terminal disabled",
        Permission::AskAll => "Ask before every operation",
        Permission::AskTerminal => "File edits stay in associated directories, terminal asks first",
        Permission::Allow => "Full permissions",
    }
}

fn usage_kind_icon(kind: sample::UsageKind) -> Svg {
    match kind {
        sample::UsageKind::Knowledge => icons::books(),
        sample::UsageKind::Chat => icons::chat_dots(),
        sample::UsageKind::Thinking => icons::brain(),
        sample::UsageKind::Hint => icons::info(),
        sample::UsageKind::Read => icons::eye(),
        sample::UsageKind::Terminal => icons::terminal_window(),
        sample::UsageKind::Mcp => icons::hard_drives(),
    }
}

fn usage_track() -> Svg {
    let ring = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><circle cx="10" cy="10" r="7.4" fill="none" stroke="black" stroke-width="2.6"/></svg>"#;
    svg().data(ring.as_bytes())
}

fn usage_arc(percent: u8) -> Svg {
    let radius = 7.4_f32;
    let circumference = 2.0 * std::f32::consts::PI * radius;
    let dash = circumference * f32::from(percent) / 100.0;
    let ring = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><circle cx="10" cy="10" r="{radius:.1}" fill="none" stroke="black" stroke-width="2.6" stroke-linecap="round" stroke-dasharray="{dash:.2} {circumference:.2}" transform="rotate(-90 10 10)"/></svg>"#
    );
    svg().data(ring.as_bytes())
}

fn usage_donut_track() -> Svg {
    let ring = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 72 72"><circle cx="36" cy="36" r="26" fill="none" stroke="black" stroke-width="8"/></svg>"#;
    svg().data(ring.as_bytes())
}

fn usage_slice_arc(percent: f32, offset: f32) -> Svg {
    let radius = 26.0_f32;
    let circumference = 2.0 * std::f32::consts::PI * radius;
    let len = circumference * percent / 100.0;
    let shift = -circumference * offset / 100.0;
    let ring = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 72 72"><circle cx="36" cy="36" r="{radius:.1}" fill="none" stroke="black" stroke-width="8" stroke-dasharray="{len:.2} {circumference:.2}" stroke-dashoffset="{shift:.2}" transform="rotate(-90 36 36)"/></svg>"#
    );
    svg().data(ring.as_bytes())
}

fn management_selected_style(row: Stateful<Div>) -> Stateful<Div> {
    row.bg(tone(theme::accent(), 0.20))
        .border_1()
        .border_color(tone(theme::accent(), 0.6))
}

fn management_delete_style(row: Stateful<Div>) -> Stateful<Div> {
    row.bg(tone(theme::red(), 0.18))
        .border_1()
        .border_color(tone(theme::red(), 0.75))
        .text_color(rgb(theme::red()))
}

fn management_region_hover(
    region: ManagementRegion,
    cx: &Context<'_, RinView>,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    cx.listener(move |this: &mut RinView, hovered: &bool, _window, cx| {
        if *hovered {
            this.activate_management_region(region, cx);
        }
    })
}

fn session_depth_px(s: Scale, depth: usize) -> Pixels {
    let depth = f32::from(u16::try_from(depth).unwrap_or(u16::MAX));
    s.px(depth.mul_add(14., 4.))
}

const DIRECTORY_CANDIDATE_LIMIT: usize = 8;

const fn path_separators() -> &'static [char] {
    #[cfg(windows)]
    {
        &['/', '\\']
    }
    #[cfg(not(windows))]
    {
        &['/']
    }
}

fn split_directory_prefix(input: &str, separators: &[char]) -> Option<(String, String, char)> {
    let (index, separator) = input
        .char_indices()
        .rev()
        .find(|(_, character)| separators.contains(character))?;
    let split = index + separator.len_utf8();
    Some((
        input[..split].to_string(),
        input[split..].to_string(),
        separator,
    ))
}

fn normalize_path_separators(text: &str, separator: char, separators: &[char]) -> String {
    text.chars()
        .map(|character| {
            if separators.contains(&character) {
                separator
            } else {
                character
            }
        })
        .collect()
}

fn directory_name_matches(name: &str, prefix: &str, case_insensitive: bool) -> bool {
    if prefix.is_empty() {
        return true;
    }
    if case_insensitive {
        name.to_lowercase().starts_with(&prefix.to_lowercase())
    } else {
        name.starts_with(prefix)
    }
}

fn filter_directory_candidates(
    entries: &[String],
    parent: &str,
    prefix: &str,
    separator: char,
    case_insensitive: bool,
    limit: usize,
) -> Vec<String> {
    let show_hidden = prefix.starts_with('.');
    let mut names: Vec<&String> = entries
        .iter()
        .filter(|name| !name.is_empty() && (show_hidden || !name.starts_with('.')))
        .filter(|name| directory_name_matches(name, prefix, case_insensitive))
        .collect();
    names.sort_by(|left, right| {
        left.to_lowercase()
            .cmp(&right.to_lowercase())
            .then_with(|| left.cmp(right))
    });
    names
        .into_iter()
        .take(limit)
        .map(|name| format!("{parent}{name}{separator}"))
        .collect()
}

fn home_path_input<'a>(input: &'a str, separators: &[char]) -> Option<(char, &'a str)> {
    let prefixes: &[(&str, char)] = if separators.contains(&'\\') {
        &[("~/", '/'), ("~\\", '\\')]
    } else {
        &[("~/", '/')]
    };
    prefixes
        .iter()
        .find_map(|&(prefix, separator)| input.strip_prefix(prefix).map(|rest| (separator, rest)))
}

fn directory_candidates(input: &str, home: Option<&Path>) -> Vec<String> {
    if input.is_empty() || is_ssh_directory(input.trim_start()) {
        return Vec::new();
    }
    let separators = path_separators();
    let main_separator = std::path::MAIN_SEPARATOR;
    let (parent, prefix, separator) = if input == "~" {
        let Some(home) = home else {
            return Vec::new();
        };
        if !home.is_dir() {
            return Vec::new();
        }
        let home_text =
            normalize_path_separators(&home.to_string_lossy(), main_separator, separators);
        let trimmed = home_text.trim_end_matches(main_separator);
        return vec![format!("{trimmed}{main_separator}")];
    } else if let Some((separator, rest)) = home_path_input(input, separators) {
        let Some(home) = home else {
            return Vec::new();
        };
        let home_text = normalize_path_separators(&home.to_string_lossy(), separator, separators);
        let trimmed = home_text.trim_end_matches(separator);
        let combined = format!("{trimmed}{separator}{rest}");
        let Some(parts) = split_directory_prefix(&combined, separators) else {
            return Vec::new();
        };
        parts
    } else {
        let Some(parts) = split_directory_prefix(input, separators) else {
            return Vec::new();
        };
        parts
    };
    let Ok(entries) = fs::read_dir(Path::new(&parent)) else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    filter_directory_candidates(
        &names,
        &parent,
        &prefix,
        separator,
        cfg!(windows),
        DIRECTORY_CANDIDATE_LIMIT,
    )
}

fn context_page_distance(viewport: Pixels) -> Pixels {
    px(viewport.as_f32().max(120.))
}

fn step_context_index(
    current: Option<usize>,
    len: usize,
    direction: ScrollDirection,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let Some(current) = current else {
        return Some(match direction {
            ScrollDirection::Up => len - 1,
            ScrollDirection::Down => 0,
        });
    };
    let current = current.min(len - 1);
    Some(match direction {
        ScrollDirection::Up => current.saturating_sub(1),
        ScrollDirection::Down => (current + 1).min(len - 1),
    })
}

const fn context_smooth_distance(speed: ScrollSpeed) -> Pixels {
    px(speed.smooth_px())
}

const fn is_context_element_edit_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("f2")
}

const fn is_context_input_edit_shortcut(key: &str, shift: bool) -> bool {
    shift && key.eq_ignore_ascii_case("i")
}

const fn is_context_interrupt_shortcut(key: &str, control: bool, other_modifiers: bool) -> bool {
    control && !other_modifiers && key.eq_ignore_ascii_case("c")
}

const HELP_NAVIGATION: &[(&str, &str)] = &[
    (
        "Left, Right",
        "Switch or close the Sessions and Models panels",
    ),
    (
        "Alt + Up, Alt + Down",
        "Switch the active management region",
    ),
    ("Hover", "Activate the hovered management region"),
    (
        "Esc",
        "Close popups, the command bar, forms, or leave the editor",
    ),
    (":", "Open the bottom command bar"),
];

const HELP_MANAGEMENT: &[(&str, &str)] = &[
    ("Up, Down", "Move between groups and rows"),
    ("Enter", "Drag in a directory or MCP, or open a session"),
    (
        "d d, Delete twice",
        "Delete the selected item after red confirmation",
    ),
    ("a, Ctrl+N", "Create a directory, MCP server, or session"),
    ("i, F2", "Edit an MCP server or rename a session"),
    ("Space", "Pause the selected running session"),
    ("g", "Toggle session multi-select"),
    ("Ctrl+A", "Enter multi-select and select all sessions"),
    ("Enter in multi-select", "Toggle the current session check"),
];

const HELP_SCROLLING: &[(&str, &str)] = &[
    (
        "Up, Down",
        "Select the previous or next element; double press jumps to the top or bottom",
    ),
    (
        "Hold Up or Down",
        "Smooth scroll and step the focused element",
    ),
    ("PageUp, PageDown", "Page the session scrollview up or down"),
    ("Shift", "Cycle slow, medium, and fast scroll speed"),
    ("Shift + I", "Focus the user input box"),
    ("Ctrl+C", "Interrupt the current session"),
    ("Enter", "Continue playback of the current session"),
];

const HELP_ELEMENTS: &[(&str, &str)] = &[
    ("Space", "Fold or unfold the selected element"),
    ("d d", "Delete the selected element after red confirmation"),
    ("f f", "Fork the session at the selected element"),
    ("F2", "Edit the selected element"),
];

const HELP_COMMANDS: &[(&str, &str)] = &[
    (":help", "Open this keyboard shortcut popup"),
    (":compact", "Compact the conversation"),
    (
        ":think <level>",
        "Set off, low, high, or max reasoning effort",
    ),
    (":model <name>", "Select a model"),
    (":theme day, :theme night", "Set the light or dark theme"),
    (":auto-compact", "Toggle automatic context compaction"),
    (
        ":auto-compact on, off",
        "Enable or disable automatic compaction",
    ),
    (
        ":auto-compact-threshold <50-95>",
        "Set the compaction threshold; 50, 75, and 95 are suggested",
    ),
    ("Up, Down in command bar", "Choose a candidate"),
    ("Tab in command bar", "Complete the selected candidate"),
    ("Enter in command bar", "Run the selected command"),
    ("Esc in command bar", "Cancel the command bar"),
];

fn help_section(
    s: Scale,
    mono: &SharedString,
    title: &'static str,
    rows: &[(&'static str, &'static str)],
) -> AnyElement {
    let rows = rows.iter().map(|(key, description)| {
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(s.px(8.))
            .child(
                div()
                    .flex_none()
                    .w(s.px(118.))
                    .font_family(mono.clone())
                    .text_size(s.px(10.))
                    .text_color(rgb(theme::accent()))
                    .child(*key),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(*description),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap(s.px(4.))
        .child(
            div()
                .text_size(s.px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::fg_strong()))
                .child(title),
        )
        .children(rows)
        .into_any_element()
}

fn with_tooltip(button: Stateful<Div>, text: &'static str) -> Stateful<Div> {
    button.tooltip(move |window, cx| Tooltip::new(text).build(window, cx))
}

fn mcp_status_color(status: McpStatus) -> Hsla {
    match status {
        McpStatus::Connected => rgb(theme::green()).into(),
        McpStatus::Starting => rgb(theme::amber()).into(),
        McpStatus::Stopped => rgb(theme::red()).into(),
    }
}

fn mcp_status_dot(s: Scale, status: McpStatus) -> Div {
    div()
        .flex_none()
        .size(s.px(6.))
        .rounded_full()
        .bg(mcp_status_color(status))
}

fn mcp_status_icon(s: Scale, icon: Svg, status: McpStatus) -> Div {
    div()
        .relative()
        .flex_none()
        .size(s.px(12.))
        .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
        .child(
            mcp_status_dot(s, status)
                .absolute()
                .bottom(px(-1.))
                .right(px(-1.))
                .border_1()
                .border_color(rgb(theme::bg_chrome())),
        )
}

const fn mcp_status_tip(status: McpStatus) -> &'static str {
    match status {
        McpStatus::Connected => "Connected. Drag into the context to add its MCP usage",
        McpStatus::Starting => "Starting. Drag into the context to add its MCP usage",
        McpStatus::Stopped => "Stopped. Drag into the context to add its MCP usage",
    }
}

/// Nested directory tree built from relative index paths.
#[derive(Default)]
struct IndexTree {
    directories: BTreeMap<String, Self>,
    files: Vec<String>,
}

fn index_state_label(state: ProjectIndexState) -> (&'static str, Hsla) {
    match state {
        ProjectIndexState::Missing => ("Not built", rgb(theme::fg_faint()).into()),
        ProjectIndexState::Building => ("Indexing", rgb(theme::amber()).into()),
        ProjectIndexState::Ready => ("Ready", rgb(theme::green()).into()),
        ProjectIndexState::Partial => ("Partial", rgb(theme::amber()).into()),
        ProjectIndexState::Remote => ("Remote", rgb(theme::fg_faint()).into()),
    }
}

fn index_project_detail(status: &ProjectIndexReport) -> String {
    match status.state {
        ProjectIndexState::Ready => format!(
            "{} indexed · {}",
            status.indexed_files,
            format_index_bytes(status.indexed_bytes)
        ),
        ProjectIndexState::Partial => format!(
            "{} of {} indexed · {}",
            status.indexed_files,
            status.scanned_files,
            format_index_bytes(status.indexed_bytes)
        ),
        ProjectIndexState::Remote => "Remote project, not indexed locally".to_string(),
        ProjectIndexState::Missing => "Index has not been built yet".to_string(),
        ProjectIndexState::Building => format!("Scanning {} files...", status.scanned_files),
    }
}

fn build_index_tree(files: &[String]) -> IndexTree {
    let mut root = IndexTree::default();
    for file in files {
        let mut parts = file.split('/').filter(|part| !part.is_empty()).peekable();
        let mut node = &mut root;
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                node = node.directories.entry(part.to_string()).or_default();
            } else {
                node.files.push(part.to_string());
            }
        }
    }
    root
}

fn push_index_tree_rows(
    s: Scale,
    mono: &SharedString,
    node: &IndexTree,
    depth: usize,
    rows: &mut Vec<AnyElement>,
    budget: &mut usize,
) {
    for (name, child) in &node.directories {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        rows.push(index_tree_row(
            s,
            mono,
            depth,
            icons::folder_simple(),
            name,
            true,
        ));
        push_index_tree_rows(s, mono, child, depth + 1, rows, budget);
    }
    for name in &node.files {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        rows.push(index_tree_row(
            s,
            mono,
            depth,
            icons::file_text(),
            name,
            false,
        ));
    }
}

fn index_tree_row(
    s: Scale,
    mono: &SharedString,
    depth: usize,
    icon: Svg,
    name: &str,
    directory: bool,
) -> AnyElement {
    let depth = f32::from(u16::try_from(depth).unwrap_or(u16::MAX));
    let color: Hsla = if directory {
        rgb(theme::fg_dim()).into()
    } else {
        tone(theme::fg(), 0.62)
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(s.px(4.))
        .h(s.px(17.))
        .pl(s.px(depth.mul_add(10., 4.)))
        .pr(s.px(4.))
        .child(
            icon.size(s.px(10.))
                .text_color(tone(theme::fg(), if directory { 0.5 } else { 0.35 })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(mono.clone())
                .text_size(s.px(9.5))
                .text_color(color)
                .child(name.to_string()),
        )
        .into_any_element()
}

fn format_index_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{}.{} KB", bytes / KB, bytes % KB * 10 / KB)
    } else if bytes < GB {
        format!("{}.{} MB", bytes / MB, bytes % MB * 10 / MB)
    } else {
        format!("{}.{} GB", bytes / GB, bytes % GB * 10 / GB)
    }
}

fn preparing_label(tool: &str) -> Option<String> {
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

fn custom_models_from_fetched(fetched: Vec<models::FetchedModel>) -> Vec<CustomModel> {
    fetched
        .into_iter()
        .map(|model| CustomModel {
            id: model.id,
            name: model.name,
            context_window: model.context_window,
        })
        .collect()
}

fn provider_icon(name: &str) -> Svg {
    icons::provider(name).unwrap_or_else(icons::plugs_connected)
}

fn context_label(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        let whole = tokens / 1_000_000;
        let tenths = (tokens % 1_000_000) / 100_000;
        if tenths == 0 {
            format!("{whole}M")
        } else {
            format!("{whole}.{tenths}M")
        }
    } else if tokens >= 1_000 {
        let whole = tokens / 1_000;
        let tenths = (tokens % 1_000) / 100;
        if tenths == 0 {
            format!("{whole}K")
        } else {
            format!("{whole}.{tenths}K")
        }
    } else {
        tokens.to_string()
    }
}

/// Loads the pinned directories, turning a load failure into a header message.
fn pinned_directories_or_error() -> (Vec<String>, Option<String>) {
    match load_pinned_directories() {
        Ok(entries) => (entries, None),
        Err(error) => (
            Vec::new(),
            Some(format!("Cannot load pinned directories: {error}")),
        ),
    }
}

/// Opens a directory in the platform file manager.
fn open_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let spawned = Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let spawned = Command::new("xdg-open").arg(path).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let spawned: std::io::Result<std::process::Child> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "opening a directory is not supported on this platform",
    ));
    spawned.map(|_| ())
}

/// Wraps a popover that just opened in a short fade while it rises to its resting
/// offset from `top`.
fn animate_popover(
    id: &'static str,
    popover: Stateful<Div>,
    top: Pixels,
    travel: Pixels,
) -> AnyElement {
    popover
        .with_animation(
            id,
            Animation::new(SURFACE_FADE).with_easing(ease_out_quint()),
            move |this, delta| this.opacity(delta).top(top + travel * (1. - delta)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        AUTO_RETRIES, CONTEXT_FORK_PRESS, CommandAction, CommandModel, ContextViewState, FoldState,
        LiveStream, LiveToolResult, ManagementCommand, ManagementDeletePending,
        ManagementInputMode, ManagementItem, ManagementRegion, ManagementState, PREVIEW_CHARS,
        PREVIEW_LINES, RETRY_ADD, RequestRetry, ResizeDrag, ResizeSide, ScrollDirection,
        ScrollSpeed, SessionTask, TITLE_MAX_CHARS, ThresholdCommand, WindowMetrics, ZOOM_MAX,
        ZOOM_MIN, ansi_highlight_lines, arm_or_confirm_delete, build_index_tree, clean_title,
        clipboard_paths, command_candidates_for, context_page_distance, context_smooth_distance,
        cycle_index, default_fold, delete_pending_matches_item, directory_candidates,
        directory_name_matches, drag_text_width, error_display, filter_command_candidates,
        filter_directory_candidates, format_elapsed, format_index_bytes, hint_title,
        initial_window_state, is_context_double_press, is_context_element_edit_key,
        is_context_fork_second, is_context_input_edit_shortcut, is_context_interrupt_shortcut,
        management_command, management_item_deletable, management_item_editable, near_handle,
        parse_threshold_command, pinned_title_index, preparing_label, preview_fills_area,
        slash_candidates, split_directory_prefix, startup_session_path, step_context_index,
        step_management_selection, task_time_hint, time_gap_hint, visible_session_items,
        visible_session_node_count, zoom_after,
    };
    use crate::theme;
    use gpui::{px, rgb};
    use rin_core::{
        DeltaKind, Element, ElementKind, ReasoningEffort, Session, SessionFile, SessionFolder,
        SessionNode, Skill, Timing, UiState, WindowStyle, list_sessions, new_session_draft_path,
        tool_result_body,
    };
    use std::collections::BTreeSet;
    use std::fs;
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use tempfile::tempdir;

    #[test]
    fn management_input_mode_clears_and_restores_keyboard_state() {
        let mut state = ManagementState::default();
        assert_eq!(state.input_mode, ManagementInputMode::Keyboard);
        assert!(!state.use_keyboard());
        state.scroll_pending = true;
        state.delete_pending = Some(ManagementDeletePending::Item(ManagementItem::Directory(
            "a".to_string(),
        )));
        assert!(state.use_mouse());
        assert_eq!(state.input_mode, ManagementInputMode::Mouse);
        assert!(!state.scroll_pending);
        assert_eq!(state.delete_pending, None);
        assert!(!state.use_mouse());
        state.scroll_pending = false;
        assert!(state.use_keyboard());
        assert_eq!(state.input_mode, ManagementInputMode::Keyboard);
        assert!(state.scroll_pending);
        assert!(!state.use_keyboard());
    }

    #[test]
    fn management_region_steps_wrap_in_order() {
        assert_eq!(ManagementRegion::Directories.step(1), ManagementRegion::Mcp);
        assert_eq!(ManagementRegion::Mcp.step(1), ManagementRegion::Sessions);
        assert_eq!(
            ManagementRegion::Sessions.step(1),
            ManagementRegion::Directories
        );
        assert_eq!(
            ManagementRegion::Directories.step(-1),
            ManagementRegion::Sessions
        );
    }

    #[test]
    fn management_selection_moves_across_groups_and_skips_empty_ones() {
        assert_eq!(
            step_management_selection([2, 0, 1], ManagementRegion::Directories, [0, 0, 0], 1),
            Some((ManagementRegion::Directories, [1, 0, 0]))
        );
        assert_eq!(
            step_management_selection([2, 0, 1], ManagementRegion::Directories, [1, 0, 0], 1),
            Some((ManagementRegion::Sessions, [1, 0, 0]))
        );
        assert_eq!(
            step_management_selection([2, 0, 1], ManagementRegion::Sessions, [1, 0, 0], -1),
            Some((ManagementRegion::Directories, [1, 0, 0]))
        );
        assert_eq!(
            step_management_selection([2, 0, 1], ManagementRegion::Sessions, [1, 0, 0], 1),
            None
        );
        assert_eq!(
            step_management_selection([0, 2, 1], ManagementRegion::Directories, [0, 0, 0], 1),
            Some((ManagementRegion::Mcp, [0, 0, 0]))
        );
        assert_eq!(
            step_management_selection([0, 2, 1], ManagementRegion::Directories, [0, 0, 0], -1),
            None
        );
        assert_eq!(
            step_management_selection([0, 2, 1], ManagementRegion::Sessions, [0, 0, 0], -1),
            Some((ManagementRegion::Mcp, [0, 1, 0]))
        );
    }

    #[test]
    fn management_command_maps_keyboard_actions() {
        assert_eq!(management_command("up"), Some(ManagementCommand::Up));
        assert_eq!(management_command("down"), Some(ManagementCommand::Down));
        assert_eq!(
            management_command("enter"),
            Some(ManagementCommand::Activate)
        );
        assert_eq!(management_command("d"), Some(ManagementCommand::Delete));
        assert_eq!(
            management_command("delete"),
            Some(ManagementCommand::Delete)
        );
        assert_eq!(management_command("del"), Some(ManagementCommand::Delete));
        assert_eq!(management_command("a"), Some(ManagementCommand::Create));
        assert_eq!(management_command("i"), Some(ManagementCommand::Edit));
        assert_eq!(management_command("f2"), Some(ManagementCommand::Edit));
        assert_eq!(
            management_command("g"),
            Some(ManagementCommand::ToggleMultiSelect)
        );
        assert_eq!(management_command("space"), Some(ManagementCommand::Pause));
        assert_eq!(
            management_command("escape"),
            Some(ManagementCommand::CancelDelete)
        );
        assert_eq!(management_command("x"), None);
    }

    #[test]
    fn management_delete_requires_two_presses_and_resets_on_other_item() {
        let directory = ManagementItem::Directory("a".to_string());
        let session = ManagementItem::Session(PathBuf::from("s.md"));
        assert!(management_item_deletable(&directory));
        assert!(management_item_deletable(&session));
        assert!(!management_item_deletable(&ManagementItem::InternalMcp(
            "builtin".to_string()
        )));
        assert!(!management_item_deletable(&ManagementItem::SessionFolder(
            PathBuf::from("folder")
        )));
        assert!(management_item_editable(&ManagementItem::McpConfig(
            "server".to_string()
        )));
        assert!(management_item_editable(&session));
        assert!(!management_item_editable(&directory));
        assert!(!management_item_editable(&ManagementItem::SessionFolder(
            PathBuf::from("folder")
        )));

        let mut pending = None;
        let selected = ManagementDeletePending::Item(directory);
        assert_eq!(arm_or_confirm_delete(&mut pending, selected.clone()), None);
        assert_eq!(pending, Some(selected));
        let other = ManagementDeletePending::Item(ManagementItem::McpConfig("server".to_string()));
        assert_eq!(arm_or_confirm_delete(&mut pending, other.clone()), None);
        assert_eq!(pending, Some(other.clone()));
        assert_eq!(
            arm_or_confirm_delete(&mut pending, other.clone()),
            Some(other)
        );
        assert_eq!(pending, None);

        let sessions =
            ManagementDeletePending::Sessions(vec![PathBuf::from("a.md"), PathBuf::from("b.md")]);
        assert_eq!(arm_or_confirm_delete(&mut pending, sessions.clone()), None);
        assert_eq!(pending, Some(sessions.clone()));
        assert_eq!(
            arm_or_confirm_delete(&mut pending, sessions.clone()),
            Some(sessions)
        );
        assert_eq!(pending, None);
    }

    #[test]
    fn delete_pending_highlights_item_or_checked_sessions() {
        let item_pending = Some(ManagementDeletePending::Item(ManagementItem::McpConfig(
            "server".to_string(),
        )));
        assert!(delete_pending_matches_item(
            item_pending.as_ref(),
            &ManagementItem::McpConfig("server".to_string())
        ));
        assert!(!delete_pending_matches_item(
            item_pending.as_ref(),
            &ManagementItem::McpConfig("other".to_string())
        ));

        let sessions_pending = Some(ManagementDeletePending::Sessions(vec![
            PathBuf::from("a.md"),
            PathBuf::from("b.md"),
        ]));
        assert!(delete_pending_matches_item(
            sessions_pending.as_ref(),
            &ManagementItem::Session(PathBuf::from("a.md"))
        ));
        assert!(!delete_pending_matches_item(
            sessions_pending.as_ref(),
            &ManagementItem::Session(PathBuf::from("c.md"))
        ));
        assert!(!delete_pending_matches_item(
            sessions_pending.as_ref(),
            &ManagementItem::Directory("a.md".to_string())
        ));
    }

    #[test]
    fn mcp_form_focus_cycles_fields() {
        assert_eq!(cycle_index(0, 6, -1), 5);
        assert_eq!(cycle_index(5, 6, 1), 0);
        assert_eq!(cycle_index(2, 6, 1), 3);
    }

    #[test]
    fn visible_session_items_preserve_tree_order_and_collapse() {
        let tree = vec![
            SessionNode::Folder(SessionFolder {
                name: "a".to_string(),
                path: PathBuf::from("a"),
                children: vec![
                    SessionNode::Session(SessionFile {
                        name: "one".to_string(),
                        path: PathBuf::from("a/one.md"),
                    }),
                    SessionNode::Folder(SessionFolder {
                        name: "b".to_string(),
                        path: PathBuf::from("a/b"),
                        children: vec![SessionNode::Session(SessionFile {
                            name: "two".to_string(),
                            path: PathBuf::from("a/b/two.md"),
                        })],
                    }),
                ],
            }),
            SessionNode::Session(SessionFile {
                name: "top".to_string(),
                path: PathBuf::from("top.md"),
            }),
        ];
        let mut collapsed = BTreeSet::new();
        assert_eq!(
            visible_session_items(&tree, &collapsed),
            vec![
                ManagementItem::SessionFolder(PathBuf::from("a")),
                ManagementItem::Session(PathBuf::from("a/one.md")),
                ManagementItem::SessionFolder(PathBuf::from("a/b")),
                ManagementItem::Session(PathBuf::from("a/b/two.md")),
                ManagementItem::Session(PathBuf::from("top.md")),
            ]
        );
        collapsed.insert(PathBuf::from("a"));
        assert_eq!(
            visible_session_items(&tree, &collapsed),
            vec![
                ManagementItem::SessionFolder(PathBuf::from("a")),
                ManagementItem::Session(PathBuf::from("top.md")),
            ]
        );
    }

    #[test]
    fn context_scroll_speed_cycles_and_orders() {
        assert_eq!(ScrollSpeed::Slow.next(), ScrollSpeed::Medium);
        assert_eq!(ScrollSpeed::Medium.next(), ScrollSpeed::Fast);
        assert_eq!(ScrollSpeed::Fast.next(), ScrollSpeed::Slow);
        assert!(
            context_smooth_distance(ScrollSpeed::Slow).as_f32()
                < context_smooth_distance(ScrollSpeed::Medium).as_f32()
        );
        assert!(
            context_smooth_distance(ScrollSpeed::Medium).as_f32()
                < context_smooth_distance(ScrollSpeed::Fast).as_f32()
        );
        assert_eq!(context_page_distance(px(400.)).as_f32(), 400.);
        assert_eq!(context_page_distance(px(40.)).as_f32(), 120.);
    }

    #[test]
    fn context_double_press_detects_top_and_bottom_jumps() {
        let now = Instant::now();
        assert!(!is_context_double_press(None, ScrollDirection::Up, now));
        assert!(is_context_double_press(
            Some((ScrollDirection::Up, now)),
            ScrollDirection::Up,
            now + Duration::from_millis(100)
        ));
        assert!(is_context_double_press(
            Some((ScrollDirection::Up, now)),
            ScrollDirection::Up,
            now + Duration::from_millis(500)
        ));
        assert!(!is_context_double_press(
            Some((ScrollDirection::Up, now)),
            ScrollDirection::Down,
            now + Duration::from_millis(100)
        ));
        assert!(!is_context_double_press(
            Some((ScrollDirection::Up, now)),
            ScrollDirection::Up,
            now + Duration::from_millis(700)
        ));
    }

    #[test]
    fn context_key_conflicts_and_interrupt_shortcut() {
        assert!(is_context_element_edit_key("f2"));
        assert!(!is_context_element_edit_key("i"));
        assert!(is_context_input_edit_shortcut("i", true));
        assert!(!is_context_input_edit_shortcut("i", false));
        assert!(!is_context_input_edit_shortcut("f2", true));
        assert!(is_context_interrupt_shortcut("c", true, false));
        assert!(!is_context_interrupt_shortcut("c", true, true));
        assert!(!is_context_interrupt_shortcut("c", false, false));
    }

    #[test]
    fn context_single_step_moves_by_element_and_clamps() {
        assert_eq!(step_context_index(None, 0, ScrollDirection::Up), None);
        assert_eq!(step_context_index(None, 3, ScrollDirection::Up), Some(2));
        assert_eq!(step_context_index(None, 3, ScrollDirection::Down), Some(0));
        assert_eq!(step_context_index(Some(1), 3, ScrollDirection::Up), Some(0));
        assert_eq!(
            step_context_index(Some(1), 3, ScrollDirection::Down),
            Some(2)
        );
        assert_eq!(step_context_index(Some(0), 3, ScrollDirection::Up), Some(0));
        assert_eq!(
            step_context_index(Some(2), 3, ScrollDirection::Down),
            Some(2)
        );
    }

    #[test]
    fn context_fork_second_press_detects_sequence() {
        let now = Instant::now();
        assert!(is_context_fork_second(
            Some((2, now)),
            2,
            now + Duration::from_millis(100)
        ));
        assert!(!is_context_fork_second(
            Some((2, now)),
            3,
            now + Duration::from_millis(100)
        ));
        assert!(!is_context_fork_second(
            Some((2, now)),
            2,
            now + CONTEXT_FORK_PRESS + Duration::from_millis(1)
        ));
    }

    #[test]
    fn context_selection_adjusts_for_insert_and_remove() {
        let mut state = ContextViewState::for_elements(3);
        assert_eq!(state.selected, Some(2));
        state.speed = ScrollSpeed::Fast;
        state.delete_pending = Some(2);
        state.fork_pending = Some((2, Instant::now()));
        state.inserted(1);
        assert_eq!(state.selected, Some(3));
        assert_eq!(state.delete_pending, None);
        assert_eq!(state.fork_pending, None);
        state.inserted(5);
        assert_eq!(state.selected, Some(3));
        state.removed(3, 3);
        assert_eq!(state.selected, Some(2));
        state.removed(0, 2);
        assert_eq!(state.selected, Some(1));
        state.reset_for_elements(0);
        assert_eq!(state.selected, None);
        assert_eq!(state.speed, ScrollSpeed::Fast);
    }

    #[test]
    fn command_candidates_filter_and_validate_arguments() {
        let models = vec![CommandModel {
            provider: "custom".to_string(),
            model: "deepseek-chat".to_string(),
            provider_name: "Custom".to_string(),
            model_name: "DeepSeek Chat".to_string(),
        }];
        let all = command_candidates_for(&models);
        let thresholds: Vec<u8> = all
            .iter()
            .filter_map(|candidate| match candidate.action {
                CommandAction::AutoCompactThreshold(value) => Some(value),
                _ => None,
            })
            .collect();
        assert_eq!(thresholds, vec![50, 75, 95]);
        assert_eq!(filter_command_candidates(all.clone(), "").len(), 0);

        let theme = filter_command_candidates(all.clone(), ":theme d");
        assert_eq!(theme.len(), 1);
        assert_eq!(theme[0].label, ":theme day");
        assert_eq!(theme[0].action, CommandAction::Theme { dark: false });
        assert_eq!(
            filter_command_candidates(all.clone(), ":theme   day"),
            theme
        );

        let compact = filter_command_candidates(all.clone(), ":compact");
        assert_eq!(compact.len(), 1);
        assert_eq!(compact[0].action, CommandAction::Compact);

        let think = filter_command_candidates(all.clone(), ":think h");
        assert_eq!(think.len(), 1);
        assert_eq!(think[0].action, CommandAction::Think(ReasoningEffort::High));

        let model = filter_command_candidates(all.clone(), ":model deep");
        assert_eq!(model.len(), 1);
        assert_eq!(
            model[0].action,
            CommandAction::Model {
                provider: "custom".to_string(),
                model: "deepseek-chat".to_string(),
            }
        );

        let auto_off = filter_command_candidates(all.clone(), ":auto-compact off");
        assert_eq!(auto_off.len(), 1);
        assert_eq!(
            auto_off[0].action,
            CommandAction::AutoCompact { enabled: false }
        );
        let auto_toggle = filter_command_candidates(all.clone(), ":auto-compact");
        assert_eq!(auto_toggle[0].label, ":auto-compact");
        assert_eq!(auto_toggle[0].action, CommandAction::AutoCompactToggle);

        let threshold = filter_command_candidates(all.clone(), ":auto-compact-threshold 95");
        assert_eq!(threshold.len(), 1);
        assert_eq!(threshold[0].action, CommandAction::AutoCompactThreshold(95));
        assert_eq!(
            filter_command_candidates(all.clone(), ":auto-compact-threshold 80").len(),
            0
        );
        assert_eq!(
            filter_command_candidates(all.clone(), ":auto-compact-threshold 99").len(),
            0
        );
        assert_eq!(filter_command_candidates(all, ":unknown").len(), 0);
    }

    #[test]
    fn threshold_command_parses_manual_values_and_rejects_invalid() {
        assert_eq!(
            parse_threshold_command(":auto-compact-threshold 50"),
            Ok(ThresholdCommand::Valid(50))
        );
        assert_eq!(
            parse_threshold_command(":auto-compact-threshold 80"),
            Ok(ThresholdCommand::Valid(80))
        );
        assert_eq!(
            parse_threshold_command(":auto-compact-threshold 95"),
            Ok(ThresholdCommand::Valid(95))
        );
        assert_eq!(
            parse_threshold_command(":auto-compact-threshold"),
            Ok(ThresholdCommand::MissingArgument)
        );
        assert_eq!(
            parse_threshold_command(":compact"),
            Ok(ThresholdCommand::NotThreshold)
        );
        assert!(parse_threshold_command(":auto-compact-threshold 49").is_err());
        assert!(parse_threshold_command(":auto-compact-threshold 96").is_err());
        assert!(parse_threshold_command(":auto-compact-threshold abc").is_err());
        assert!(parse_threshold_command(":auto-compact-threshold 80.5").is_err());
        assert!(parse_threshold_command(":auto-compact-threshold 80 extra").is_err());
    }

    #[test]
    fn directory_prefix_splitting_handles_windows_and_linux_separators() {
        let windows = ['/', '\\'];
        assert_eq!(
            split_directory_prefix("C:\\Users\\ri", &windows),
            Some(("C:\\Users\\".to_string(), "ri".to_string(), '\\'))
        );
        assert_eq!(
            split_directory_prefix("C:/Users/ri", &windows),
            Some(("C:/Users/".to_string(), "ri".to_string(), '/'))
        );
        assert_eq!(
            split_directory_prefix("C:\\Users\\", &windows),
            Some(("C:\\Users\\".to_string(), String::new(), '\\'))
        );
        let linux = ['/'];
        assert_eq!(
            split_directory_prefix("/home/us", &linux),
            Some(("/home/".to_string(), "us".to_string(), '/'))
        );
        assert_eq!(
            split_directory_prefix("/", &linux),
            Some(("/".to_string(), String::new(), '/'))
        );
        assert_eq!(split_directory_prefix("Documents", &linux), None);
    }

    #[test]
    fn directory_candidates_filter_names_for_both_separator_styles() {
        let entries = vec![
            "Documents".to_string(),
            "Downloads".to_string(),
            "desktop".to_string(),
            ".config".to_string(),
        ];
        assert_eq!(
            filter_directory_candidates(&entries, "C:\\Users\\me\\", "do", '\\', true, 8),
            vec!["C:\\Users\\me\\Documents\\", "C:\\Users\\me\\Downloads\\",]
        );
        assert_eq!(
            filter_directory_candidates(&entries, "C:/Users/me/", "Do", '/', true, 8),
            vec!["C:/Users/me/Documents/", "C:/Users/me/Downloads/"]
        );
        assert!(directory_name_matches("Documents", "doc", true));
        assert!(!directory_name_matches("Documents", "doc", false));
        let unix = vec![
            "Users".to_string(),
            "usr".to_string(),
            "var".to_string(),
            ".hidden".to_string(),
        ];
        assert_eq!(
            filter_directory_candidates(&unix, "/", "us", '/', false, 8),
            vec!["/usr/"]
        );
        assert_eq!(
            filter_directory_candidates(&unix, "/", "", '/', false, 8),
            vec!["/Users/", "/usr/", "/var/"]
        );
        assert_eq!(
            filter_directory_candidates(&unix, "/", ".", '/', false, 8),
            vec!["/.hidden/"]
        );
        assert_eq!(
            filter_directory_candidates(&unix, "/", "", '/', false, 2),
            vec!["/Users/", "/usr/"]
        );
    }

    #[test]
    fn directory_candidates_handle_home_existing_and_missing_paths() {
        let root = tempdir().expect("temp dir");
        fs::create_dir_all(root.path().join("alpha")).expect("creates alpha");
        fs::create_dir_all(root.path().join("alpine")).expect("creates alpine");
        fs::create_dir_all(root.path().join("beta")).expect("creates beta");
        fs::write(root.path().join("alphabet.txt"), "x").expect("creates file");
        let separator = std::path::MAIN_SEPARATOR;
        let prefix = root.path().join("al").to_string_lossy().into_owned();
        let candidates = directory_candidates(&prefix, Some(root.path()));
        assert_eq!(candidates.len(), 2);
        assert!(candidates[0].contains("alpha"));
        assert!(candidates[1].contains("alpine"));
        assert!(candidates.iter().all(|path| path.ends_with(separator)));
        assert_eq!(
            directory_candidates("ssh://example.com/dir", Some(root.path())).len(),
            0
        );
        let missing = root.path().join("missing").join("dir");
        assert_eq!(
            directory_candidates(&missing.to_string_lossy(), Some(root.path())).len(),
            0
        );
        let home = directory_candidates("~", Some(root.path()));
        assert_eq!(home.len(), 1);
        assert!(home[0].ends_with(separator));
        let tilde_prefix = format!("~{separator}al");
        let tilde = directory_candidates(&tilde_prefix, Some(root.path()));
        assert_eq!(tilde.len(), 2);
        assert!(tilde[0].contains("alpha"));
    }

    #[test]
    fn hidden_session_children_are_not_counted() {
        let tree = vec![
            SessionNode::Folder(SessionFolder {
                name: "a".to_string(),
                path: PathBuf::from("a"),
                children: vec![
                    SessionNode::Session(SessionFile {
                        name: "one".to_string(),
                        path: PathBuf::from("a/one.md"),
                    }),
                    SessionNode::Folder(SessionFolder {
                        name: "b".to_string(),
                        path: PathBuf::from("a/b"),
                        children: vec![SessionNode::Session(SessionFile {
                            name: "two".to_string(),
                            path: PathBuf::from("a/b/two.md"),
                        })],
                    }),
                ],
            }),
            SessionNode::Session(SessionFile {
                name: "top".to_string(),
                path: PathBuf::from("top.md"),
            }),
        ];
        let mut collapsed = BTreeSet::new();
        assert_eq!(visible_session_node_count(&tree, &collapsed), 5);
        collapsed.insert(PathBuf::from("a"));
        assert_eq!(visible_session_node_count(&tree, &collapsed), 2);
        collapsed.clear();
        collapsed.insert(PathBuf::from("a/b"));
        assert_eq!(visible_session_node_count(&tree, &collapsed), 4);
    }

    #[test]
    fn tiling_wm_ignores_saved_window_placement() {
        let state = UiState {
            width: 800.,
            height: 600.,
            window_x: Some(12.),
            window_y: Some(34.),
            window_display: Some("display".to_string()),
            window_maximized: true,
            window_minimized: true,
            ..UiState::default()
        };
        let metrics = WindowMetrics {
            width: 800.,
            height: 600.,
            x: Some(0.),
            y: Some(0.),
            display: Some("display".to_string()),
            maximized: false,
        };
        let tiling = initial_window_state(&state, &metrics, WindowStyle::TilingWm, false);
        assert_eq!(tiling.x, None);
        assert_eq!(tiling.y, None);
        assert_eq!(tiling.display, None);
        assert!(!tiling.maximized);
        assert!(!tiling.minimized);
        let normal = initial_window_state(&state, &metrics, WindowStyle::Windows, true);
        assert_eq!(normal.x, Some(12.));
        assert_eq!(normal.y, Some(34.));
        assert_eq!(normal.display, Some("display".to_string()));
        assert!(normal.maximized);
        assert!(normal.minimized);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn derives_debug_reload_ack_path() {
        use super::debug_reload_ack_path;

        let trigger = PathBuf::from("target").join("rin.reload");
        assert_eq!(
            debug_reload_ack_path(&trigger),
            Some(PathBuf::from("target").join("rin.reload.ack"))
        );
    }

    #[test]
    fn lists_only_keep_plus_skills_plus_compact() {
        let skills = vec![
            Skill {
                name: "bsc".to_string(),
                description: "BSC compiler".to_string(),
                path: PathBuf::from("bsc/SKILL.md"),
            },
            Skill {
                name: "compact".to_string(),
                description: "Shadowed by the built-in".to_string(),
                path: PathBuf::from("compact/SKILL.md"),
            },
        ];
        let labels: Vec<String> = slash_candidates(&skills, "")
            .into_iter()
            .map(|candidate| candidate.label)
            .collect();
        assert_eq!(labels, vec!["/keep", "/bsc", "/compact"]);
        let filtered: Vec<String> = slash_candidates(&skills, "CO")
            .into_iter()
            .map(|candidate| candidate.label)
            .collect();
        assert_eq!(filtered, vec!["/compact"]);
    }

    #[test]
    fn prefers_the_remembered_session_at_startup() {
        let root = tempdir().expect("temp dir");
        let alpha = root.path().join("alpha.md");
        let beta = root.path().join("beta.md");
        fs::write(&alpha, "").expect("writes session");
        fs::write(&beta, "").expect("writes session");
        let tree = list_sessions(root.path()).expect("lists tree");
        assert_eq!(
            startup_session_path(Some(root.path()), &tree, Some(&beta)),
            Some(beta)
        );
        assert_eq!(
            startup_session_path(Some(root.path()), &tree, None),
            Some(alpha.clone())
        );
        let missing = root.path().join("gone.md");
        assert_eq!(
            startup_session_path(Some(root.path()), &tree, Some(&missing)),
            Some(alpha.clone())
        );
        let outside = tempdir().expect("temp dir");
        let foreign = outside.path().join("foreign.md");
        fs::write(&foreign, "").expect("writes foreign session");
        assert_eq!(
            startup_session_path(Some(root.path()), &tree, Some(&foreign)),
            Some(alpha)
        );
    }

    #[test]
    fn falls_back_to_the_hidden_new_session_draft() {
        let root = tempdir().expect("temp dir");
        let draft = new_session_draft_path(root.path());
        fs::write(&draft, "body").expect("writes draft");
        let tree = list_sessions(root.path()).expect("lists tree");
        assert_eq!(tree, Vec::new());
        assert_eq!(
            startup_session_path(Some(root.path()), &tree, None),
            Some(draft)
        );
    }

    #[test]
    fn background_tasks_apply_deltas_tools_and_completion() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let stream = TcpStream::connect(addr).expect("connects");
        let mut session = Session::default();
        session.front.desc = Some("untitled".to_string());
        let mut task = SessionTask {
            session,
            live: Some(LiveStream {
                id: 7,
                round: 1,
                round_pending: false,
                started: std::time::Instant::now(),
                stop_stream: stream,
                thinking_index: None,
                assistant_index: None,
                streamed_result: None,
                preparing: None,
            }),
            pending_confirm: None,
            pending_question: None,
            pending_compaction: None,
            resume: false,
            error: None,
            retry: None,
        };

        task.on_round(7);
        assert!(task.live.as_ref().is_some_and(|live| live.round_pending));
        task.on_delta(7, DeltaKind::Text, "hello");
        assert!(
            task.session.elements.iter().any(|element| {
                element.kind == ElementKind::Assistant && element.body == "hello"
            })
        );
        assert_eq!(
            task.session
                .elements
                .iter()
                .filter_map(|item| item.round)
                .max(),
            Some(1)
        );
        task.on_round(7);
        assert!(task.on_tool_call(7, "terminal", "echo hi", "{}"));
        assert!(
            task.session.elements.iter().any(|element| {
                element.kind == ElementKind::ToolCall && element.round == Some(2)
            })
        );
        assert_eq!(
            task.session
                .elements
                .iter()
                .filter(|element| element.kind == ElementKind::ToolCall)
                .count(),
            1
        );
        assert!(
            task.live
                .as_ref()
                .and_then(|live| live.streamed_result.as_ref())
                .is_some()
        );
        task.on_tool_output(7, "ok");
        assert!(task.session.elements.iter().any(|element| {
            element.kind == ElementKind::ToolResult && element.body.contains("ok")
        }));
        assert!(task.on_tool_result(
            7,
            &LiveToolResult {
                name: "terminal",
                ok: true,
                summary: "terminal, done",
                output: "ok",
                file: None,
                timing: None,
            }
        ));
        assert!(
            task.live
                .as_ref()
                .is_some_and(|live| live.streamed_result.is_none())
        );
        let (saved, excerpt) = task.on_done(7);
        assert!(saved);
        assert!(excerpt.is_some_and(|text| text.contains("hello")));
        assert!(task.live.is_none());
        assert!(!task.is_active());
    }

    #[test]
    fn cycles_fold_states_in_order() {
        assert_eq!(FoldState::Half.next(), FoldState::Collapsed);
        assert_eq!(FoldState::Collapsed.next(), FoldState::Expanded);
        assert_eq!(FoldState::Expanded.next(), FoldState::Half);
    }

    #[test]
    fn retries_requests_up_to_the_limit_and_adds_more() {
        let mut retry = RequestRetry::new();
        assert_eq!(retry.limit, AUTO_RETRIES);
        assert!(retry.start_attempt());
        assert!(retry.start_attempt());
        assert!(retry.start_attempt());
        assert!(!retry.start_attempt());
        assert!(!retry.can_retry());
        retry.active = false;
        retry.add(RETRY_ADD);
        assert!(retry.can_retry());
        assert!(retry.start_attempt());
        assert_eq!(retry.tried, 4);
        assert_eq!(retry.limit, AUTO_RETRIES + RETRY_ADD);
    }

    #[test]
    fn shows_retry_counts_in_the_error_line() {
        let mut retry = RequestRetry::new();
        assert_eq!(error_display("reset", None), "reset");
        assert_eq!(
            error_display("reset", Some(&retry)),
            "reset (retrying 1 of 3)"
        );
        assert!(retry.start_attempt());
        assert_eq!(
            error_display("reset", Some(&retry)),
            "reset (retrying 2 of 3)"
        );
        retry.active = false;
        assert_eq!(
            error_display("reset", Some(&retry)),
            "reset (retried 1 of 3)"
        );
    }

    #[test]
    fn formats_elapsed_time() {
        assert_eq!(format_elapsed(Duration::from_secs(0)), "0:00");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "1:05");
        assert_eq!(format_elapsed(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(format_elapsed(Duration::from_secs(3661)), "1:01:01");
    }

    #[test]
    fn splits_ansi_output_into_highlighted_lines() {
        let base = rgb(theme::code_block_fg()).into();
        let lines = ansi_highlight_lines("\x1b[31mred\x1b[0m\nplain", base);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].0, "red");
        assert_eq!(lines[0].1.len(), 1);
        assert_eq!(lines[0].1[0].0, 0..3);
        assert_eq!(lines[1].0, "plain");
        assert_eq!(lines[1].1.len(), 0);
    }

    #[test]
    fn locks_the_half_fold_height_only_when_the_preview_is_filled() {
        assert!(!preview_fills_area("one line", "one line"));
        assert!(preview_fills_area("a\nb\nc", "a\nb\nc"));
        let long = "x".repeat(PREVIEW_CHARS + 1);
        let truncated = crate::content::preview(
            &long,
            crate::content::PreviewEnd::Tail,
            PREVIEW_LINES,
            PREVIEW_CHARS,
        );
        assert!(preview_fills_area(&long, &truncated));
    }

    #[test]
    fn defaults_fold_by_element_kind() {
        assert_eq!(
            default_fold(&Element::new(ElementKind::User, None, "hi")),
            FoldState::Expanded
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::Assistant, None, "reply")),
            FoldState::Expanded
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::Thinking, None, "logic")),
            FoldState::Half
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::System, None, "rules")),
            FoldState::Collapsed
        );
        let read = Element::new(
            ElementKind::ToolResult,
            None,
            "read src/main.rs, 10 lines\nbody",
        );
        assert_eq!(default_fold(&read), FoldState::Collapsed);
        let terminal = Element::new(ElementKind::ToolCall, None, "terminal cargo test\n{}");
        assert_eq!(default_fold(&terminal), FoldState::Expanded);
        let terminal_output = Element::new(
            ElementKind::ToolResult,
            None,
            "terminal cargo test, exit 0\nok",
        );
        assert_eq!(default_fold(&terminal_output), FoldState::Collapsed);
        let failed = Element::new(
            ElementKind::ToolResult,
            None,
            "read src/main.rs, FAILED\nerror",
        );
        assert_eq!(default_fold(&failed), FoldState::Expanded);
        assert_eq!(
            default_fold(&Element::new(
                ElementKind::Hint,
                None,
                "Time\n\nThe task took 00h 00m 31s."
            )),
            FoldState::Collapsed
        );
    }

    #[test]
    fn builds_time_hints_at_the_thresholds() {
        assert!(time_gap_hint(Timing::at(0, Some(300_000))).is_none());
        let gap = time_gap_hint(Timing::at(0, Some(301_000))).expect("gap hint");
        assert_eq!(hint_title(&gap), "Time");
        assert!(gap.contains(
            "The user started a new session 00h 05m 01s after the previous session ended."
        ));
        assert!(task_time_hint(std::time::Instant::now()).is_none());
        let long = task_time_hint(
            std::time::Instant::now()
                .checked_sub(Duration::from_secs(31))
                .expect("instant in the past"),
        )
        .expect("task hint");
        assert_eq!(hint_title(&long), "Time");
        assert!(long.contains("The task took 00h 00m 3"));
        assert_eq!(
            hint_title("Compacted Context\n\nSummary"),
            "Compacted Context"
        );
    }

    #[test]
    fn resizes_the_text_column_symmetrically_and_clamps() {
        let left = ResizeDrag {
            side: ResizeSide::Left,
            start_x: 100.,
            start_percent: 100.,
        };
        assert!((drag_text_width(left, 150., 1000.) - 90.).abs() < 1e-3);
        assert!((drag_text_width(left, 0., 1000.) - 100.).abs() < 1e-3);
        let right = ResizeDrag {
            side: ResizeSide::Right,
            start_x: 900.,
            start_percent: 80.,
        };
        assert!((drag_text_width(right, 850., 1000.) - 70.).abs() < 1e-3);
        assert!((drag_text_width(right, 0., 1000.) - 30.).abs() < 1e-3);
    }

    #[test]
    fn reveals_a_handle_only_close_to_a_column_edge() {
        let width = px(1000.);
        let inset = px(200.);
        let reach = px(14.);
        assert_eq!(
            near_handle(px(200.), width, inset, reach),
            Some(ResizeSide::Left)
        );
        assert_eq!(
            near_handle(px(186.), width, inset, reach),
            Some(ResizeSide::Left)
        );
        assert_eq!(near_handle(px(185.), width, inset, reach), None);
        assert_eq!(near_handle(px(500.), width, inset, reach), None);
        assert_eq!(
            near_handle(px(800.), width, inset, reach),
            Some(ResizeSide::Right)
        );
        assert_eq!(
            near_handle(px(813.), width, inset, reach),
            Some(ResizeSide::Right)
        );
        assert_eq!(near_handle(px(815.), width, inset, reach), None);
    }

    #[test]
    fn builds_streamed_terminal_bodies_like_final_output() {
        assert_eq!(
            tool_result_body("terminal ls, running", "out\nwarn\n"),
            "terminal ls, running\nout\nwarn"
        );
        assert_eq!(
            tool_result_body("terminal ls, running", ""),
            "terminal ls, running"
        );
        assert_eq!(
            tool_result_body("terminal ls, running", "out"),
            "terminal ls, running\nout"
        );
    }

    #[test]
    fn pins_the_title_after_the_row_header_crosses_the_top() {
        assert_eq!(pinned_title_index(2, 0, px(0.), px(8.)), None);
        assert_eq!(pinned_title_index(2, 0, px(4.), px(8.)), None);
        assert_eq!(pinned_title_index(2, 0, px(12.), px(8.)), Some(0));
        assert_eq!(pinned_title_index(2, 1, px(115.), px(8.)), Some(1));
        assert_eq!(pinned_title_index(2, 2, px(115.), px(8.)), None);
        assert_eq!(pinned_title_index(1, 1, px(115.), px(8.)), None);
    }

    #[test]
    fn zooms_by_wheel_steps_and_clamps() {
        assert!(zoom_after(1., 1.) > 1.);
        assert!(zoom_after(1., -1.) < 1.);
        assert!((zoom_after(1., 0.) - 1.).abs() < 1e-6);
        assert!((zoom_after(10., 1.) - ZOOM_MAX).abs() < 1e-6);
        assert!((zoom_after(0.01, -1.) - ZOOM_MIN).abs() < 1e-6);
        assert!((zoom_after(2.9, 4.) - ZOOM_MAX).abs() < 1e-6);
        assert!((zoom_after(0.52, -4.) - ZOOM_MIN).abs() < 1e-6);
        assert!((zoom_after(1., 4.) - zoom_after(1., 1.)).abs() < 1e-6);
    }

    #[test]
    fn reads_clipboard_path_text() {
        let root = tempdir().expect("temp dir");
        let first = root.path().join("shot one.png");
        let second = root.path().join("notes.txt");
        fs::write(&first, "png").expect("writes first");
        fs::write(&second, "notes").expect("writes second");
        let first_text = first.display().to_string();
        let second_text = second.display().to_string();

        assert_eq!(clipboard_paths(&first_text), Some(vec![first.clone()]));
        assert_eq!(
            clipboard_paths(&format!("\"{first_text}\"")),
            Some(vec![first.clone()])
        );
        assert_eq!(
            clipboard_paths(&format!("\"{first_text}\" \"{second_text}\"")),
            Some(vec![first.clone(), second.clone()])
        );
        assert_eq!(
            clipboard_paths(&format!("{first_text}\n{second_text}")),
            Some(vec![first, second])
        );

        let uri_path = first_text.replace('\\', "/");
        #[cfg(windows)]
        let uri = format!("file:///{uri_path}");
        #[cfg(not(windows))]
        let uri = format!("file://{uri_path}");
        assert!(clipboard_paths(&uri).is_some());

        assert_eq!(clipboard_paths("not a path"), None);
        assert_eq!(clipboard_paths("relative/file.txt"), None);
        assert_eq!(clipboard_paths(&root.path().display().to_string()), None);
    }

    #[test]
    fn builds_index_tree_from_relative_paths() {
        let tree = build_index_tree(&[
            "README.md".to_string(),
            "src/main.rs".to_string(),
            "src/ui/app.rs".to_string(),
        ]);
        assert_eq!(tree.files, vec!["README.md".to_string()]);
        let src = tree.directories.get("src").expect("src directory");
        assert_eq!(src.files, vec!["main.rs".to_string()]);
        let ui = src.directories.get("ui").expect("ui directory");
        assert_eq!(ui.files, vec!["app.rs".to_string()]);
    }

    #[test]
    fn formats_index_sizes() {
        assert_eq!(format_index_bytes(0), "0 B");
        assert_eq!(format_index_bytes(1536), "1.5 KB");
        assert_eq!(format_index_bytes(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn labels_tool_preparation() {
        assert_eq!(
            preparing_label("edit_file"),
            Some("Preparing edit".to_string())
        );
        assert_eq!(
            preparing_label("write_file"),
            Some("Preparing edit".to_string())
        );
        assert_eq!(
            preparing_label("terminal"),
            Some("Preparing command".to_string())
        );
        assert_eq!(
            preparing_label("search"),
            Some("Preparing search".to_string())
        );
        assert_eq!(
            preparing_label("queue_write"),
            Some("Preparing queue update".to_string())
        );
        assert_eq!(
            preparing_label("mcp__ssh-mcp__bash"),
            Some("Preparing mcp__ssh-mcp__bash".to_string())
        );
        assert_eq!(preparing_label("question"), None);
    }

    #[test]
    fn cleans_model_titles_for_file_names() {
        assert_eq!(
            clean_title("  \"Fix CRLF parsing\"  "),
            Some("Fix CRLF parsing".to_string())
        );
        assert_eq!(
            clean_title("Title: Session name"),
            Some("Session name".to_string())
        );
        assert_eq!(clean_title("a/b: c?\nnext"), Some("a b c".to_string()));
        assert_eq!(clean_title("   \n  "), None);
        let long = "word ".repeat(40);
        let cleaned = clean_title(&long).expect("keeps a long title");
        assert!(cleaned.chars().count() <= TITLE_MAX_CHARS);
    }
}
