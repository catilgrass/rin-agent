//! Loopback wire protocol: LEB128-length frames with an opcode and payload.
//!
//! Handshake frames use postcard; command and event frames use JSON so domain
//! documents and configurations keep their file-format serde attributes.

use crate::attachments::{Attachment, AttachmentPreview};
use crate::document::{Element, FrontMatter, InputLock, Permission, Session};
use crate::mcp::{InternalMcpSummary, McpConfig, McpStatus};
use crate::models::{ModelProtocol, ModelSelection, ModelsConfig};
use crate::sessions::SessionNode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;

/// Protocol version carried in the handshake.
pub const PROTOCOL_VERSION: u16 = 29;
/// Default backend host.
pub const DEFAULT_HOST: &str = "127.0.0.1";
/// Default backend port.
pub const DEFAULT_PORT: u16 = 4797;
/// Largest allowed frame length, including the opcode byte.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Wire opcode of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Opcode {
    /// Client handshake.
    Hello = 0,
    /// Server handshake acceptance.
    Welcome = 1,
    /// Client command envelope.
    Command = 2,
    /// Server event.
    Event = 3,
}

impl Opcode {
    /// Returns the wire byte of the opcode.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Parses a wire byte.
    #[must_use]
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Hello),
            1 => Some(Self::Welcome),
            2 => Some(Self::Command),
            3 => Some(Self::Event),
            _ => None,
        }
    }
}

/// First frame sent by a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Protocol version the client speaks.
    pub version: u16,
    /// Shared secret when authentication is enabled.
    pub token: Option<String>,
}

/// First frame sent by the server after a valid handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// Protocol version the server speaks.
    pub version: u16,
}

/// Client command envelope sent over the persistent connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// Client-chosen request identifier echoed by error responses.
    pub id: u32,
    /// Command body.
    pub body: CommandBody,
}

/// Command sent from a frontend to the backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandBody {
    /// Ask the backend to broadcast a fresh state snapshot.
    RefreshSnapshot,
    /// Ask the backend to broadcast the session tree.
    RefreshTree,
    /// Switch the current session to the given file.
    SelectSession {
        /// Session file path.
        path: PathBuf,
    },
    /// Create a session named `name`, or the untitled draft when empty.
    CreateSession {
        /// Session name, possibly with folder separators.
        name: String,
    },
    /// Rename a session file relative to the sessions root.
    RenameSession {
        /// Existing session file path.
        path: PathBuf,
        /// New name relative to the sessions root.
        name: String,
    },
    /// Move a session file under a directory.
    MoveSession {
        /// Existing session file path.
        path: PathBuf,
        /// Target directory inside the sessions root.
        directory: PathBuf,
    },
    /// Delete session files.
    DeleteSessions {
        /// Session file paths to delete.
        paths: Vec<PathBuf>,
    },
    /// Fork the current session at an optional element index.
    ForkSession {
        /// Last kept element index, or `None` to fork the whole session.
        index: Option<usize>,
    },
    /// Archive a session file.
    ArchiveSession {
        /// Session file path.
        path: PathBuf,
    },
    /// Add a project directory to the current session.
    AddProject {
        /// Project directory path.
        path: String,
    },
    /// Remove a project directory from the current session.
    RemoveProject {
        /// Project index in the session front matter.
        index: usize,
    },
    /// Replace one context element body.
    SetElementBody {
        /// Element index.
        index: usize,
        /// New body.
        body: String,
    },
    /// Delete one context element.
    DeleteElement {
        /// Element index.
        index: usize,
    },
    /// Replace the unsent input queue text.
    SetQueue {
        /// New queue text.
        text: String,
    },
    /// Change the tool permission level.
    SetPermission {
        /// New permission level.
        permission: Permission,
    },
    /// Change the input queue lock level.
    SetInputLock {
        /// New input lock level.
        input_lock: InputLock,
    },
    /// Capture one existing file as a pending attachment.
    AttachFile {
        /// Existing file path.
        path: PathBuf,
    },
    /// Capture encoded clipboard image bytes as a pending attachment.
    AttachImage {
        /// Encoded image bytes.
        bytes: Vec<u8>,
    },
    /// Upload frontend-local file bytes as a pending attachment.
    AttachBytes {
        /// Display file name.
        name: String,
        /// File bytes.
        bytes: Vec<u8>,
    },
    /// Store pasted text as a pending text attachment.
    AttachText {
        /// Pasted text.
        text: String,
    },
    /// Remove one pending attachment.
    RemoveAttachment {
        /// Pending attachment index.
        index: usize,
    },
    /// Read one cached attachment for a frontend preview on another device.
    RequestAttachmentPreview {
        /// Client-chosen identifier echoed by [`EventBody::AttachmentPreview`].
        request: u32,
        /// Attachment path returned by the backend.
        path: String,
    },
    /// Reload the skill list for the current session projects.
    RefreshSkills,
    /// Save the selected model and reasoning effort.
    SetModelSelection {
        /// New model selection.
        selection: ModelSelection,
    },
    /// Fetch models and add a custom provider.
    CreateCustomProvider {
        /// Provider display name.
        name: String,
        /// Wire protocol.
        protocol: ModelProtocol,
        /// Endpoint root.
        base_url: String,
        /// Optional API key.
        api_key: Option<String>,
    },
    /// Fetch models for an existing custom provider.
    RefreshCustomProvider {
        /// Provider identifier.
        id: String,
    },
    /// Remove a custom provider.
    RemoveCustomProvider {
        /// Provider identifier.
        id: String,
    },
    /// Save a built-in provider key and fetch its models.
    SaveBuiltinProvider {
        /// Built-in provider identifier.
        provider: String,
        /// API key, or `None` to use the environment key.
        api_key: Option<String>,
    },
    /// Save, update or create an MCP server config.
    SaveMcpConfig {
        /// Previous config name when editing.
        previous: Option<String>,
        /// New config.
        config: McpConfig,
    },
    /// Delete an MCP server config.
    DeleteMcpConfig {
        /// Server name.
        name: String,
    },
    /// Stop an MCP server process.
    StopMcpServer {
        /// Server name.
        name: String,
    },
    /// Probe every configured MCP server and broadcast status.
    ProbeMcpStatus,
    /// Add an MCP usage element for a server to the current session.
    AddMcpUsage {
        /// Server name.
        name: String,
    },
    /// Add a pinned directory.
    AddPinnedDirectory {
        /// Raw path or ssh address.
        path: String,
    },
    /// Read one directory on the backend for the directory picker.
    ListDirectory {
        /// Client-chosen identifier echoed by [`EventBody::Directory`].
        request: u32,
        /// Directory to read, or `None` for the backend home directory.
        path: Option<PathBuf>,
    },
    /// Remove a pinned directory by index.
    RemovePinnedDirectory {
        /// Index of the directory to remove.
        index: usize,
    },
    /// Rebuild project indexes.
    ReindexProjects {
        /// Project directories.
        projects: Vec<String>,
    },
    /// Request current project index status.
    RequestIndexStatus {
        /// Project directories.
        projects: Vec<String>,
    },
    /// Play the queue, or request from the session context when the queue is empty.
    Send,
    /// Request a continuation from the session context, leaving the queue alone.
    Continue,
    /// Pause any active or waiting task and leave a pause hint in the context.
    Stop,
    /// Retry the failed request immediately.
    Retry,
    /// Grant additional automatic retries.
    AddRetries,
    /// Reply to a blocking confirmation request.
    ConfirmReply {
        /// Confirmation identifier.
        id: u32,
        /// Whether the operation is allowed.
        allow: bool,
    },
    /// Submit an answer to a pending question.
    AnswerQuestion {
        /// Answer body built from the selected options and text.
        body: String,
    },
    /// Compact the current conversation into a new session.
    CompactNow,
    /// Dismiss the current error message.
    ClearError,
    /// Send keyboard input to the running terminal.
    TerminalInput {
        /// Text typed into the terminal.
        input: String,
    },
    /// Resize the running terminal and its PTY.
    TerminalResize {
        /// Screen width in columns.
        columns: u16,
        /// Screen height in rows.
        rows: u16,
    },
    /// Install Rin for the current user on the backend machine.
    InstallRin,
}

/// Server event sent over the persistent connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventBody {
    /// Complete authoritative state view sent after connect and on refresh.
    Snapshot(Box<Snapshot>),
    /// Command acknowledgement carrying the request identifier.
    Ack {
        /// Request identifier.
        id: u32,
    },
    /// Error answering a command or reporting a connection problem.
    Error {
        /// Command identifier when the error answers a command.
        id: Option<u32>,
        /// Human-readable error text.
        message: String,
    },
    /// Change to one session document.
    Session {
        /// Session file path, when the document lives at a path.
        path: Option<PathBuf>,
        /// Document change.
        change: SessionChange,
    },
    /// Session library tree changed.
    Tree {
        /// New session tree.
        nodes: Vec<SessionNode>,
    },
    /// Model configuration or selection changed.
    Models(ModelsView),
    /// MCP configs or statuses changed.
    Mcp(McpView),
    /// Pinned directories changed.
    PinnedDirs(Vec<String>),
    /// Skill list changed.
    Skills(Vec<SkillSummary>),
    /// Result of one directory listing request for the directory picker.
    Directory {
        /// Request identifier from [`CommandBody::ListDirectory`].
        request: u32,
        /// Listing, or an explicit read error shown in the picker.
        result: Result<DirectoryView, String>,
    },
    /// Project index status changed.
    Index(IndexReport),
    /// Pending attachments changed.
    Attachments(Vec<Attachment>),
    /// Result of one attachment preview request.
    AttachmentPreview {
        /// Request identifier from [`CommandBody::RequestAttachmentPreview`].
        request: u32,
        /// Attachment path that was requested.
        path: String,
        /// Bytes and media type, or an explicit read error shown by the frontend.
        result: Result<AttachmentPreview, String>,
    },
    /// Runtime state of one session changed.
    Runtime {
        /// Session file path, when the session lives at a path.
        path: Option<PathBuf>,
        /// Runtime view.
        view: Box<RuntimeView>,
    },
    /// Live screen of the running terminal tool result.
    Terminal {
        /// Session file path, when the session lives at a path.
        path: Option<PathBuf>,
        /// Element index of the terminal tool result.
        index: usize,
        /// Screen snapshot.
        view: TerminalView,
    },
    /// Context usage estimate changed.
    Usage(UsageView),
    /// Ask the frontend to exit without stopping the backend.
    Quit,
    /// Result of installing Rin for the current user.
    InstallResult {
        /// Installed executable path, or the installation error text.
        result: Result<PathBuf, String>,
    },
}

/// Complete state view sent to a connecting frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Current session file path, when the session lives at a path.
    pub session_path: Option<PathBuf>,
    /// Session library root directory, when known.
    pub sessions_root: Option<PathBuf>,
    /// Current session document.
    pub session: Session,
    /// Session library tree.
    pub tree: Vec<SessionNode>,
    /// Model configuration and effective selection.
    pub models: ModelsView,
    /// Configured MCP servers and their observed status.
    pub mcp: McpView,
    /// Pinned project directories.
    pub pinned_dirs: Vec<String>,
    /// Installed skills exposed to the frontend.
    pub skills: Vec<SkillSummary>,
    /// Pending attachments for the next message.
    pub pending_attachments: Vec<Attachment>,
    /// Runtime state of the current session.
    pub runtime: RuntimeView,
    /// Context usage estimate of the current session.
    pub usage: UsageView,
}

impl Eq for Snapshot {}

/// Model configuration and effective selection shown to frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsView {
    /// User model configuration.
    pub config: ModelsConfig,
    /// Effective model selection.
    pub selection: ModelSelection,
    /// Configuration load error, when loading failed.
    pub error: Option<String>,
}

/// Configured MCP servers and observed statuses shown to frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpView {
    /// Configured servers.
    pub configs: Vec<McpConfig>,
    /// Observed status by server name.
    pub status: BTreeMap<String, McpStatus>,
    /// Embedded servers compiled into Rin.
    pub internal: Vec<InternalMcpSummary>,
}

/// Kind of one entry in a backend directory listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryEntryKind {
    /// Directory that can be selected or entered.
    Dir,
    /// File shown in the listing but never selectable.
    File,
}

/// One entry returned by a backend directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    /// Display name of the entry.
    pub name: String,
    /// Full path on the backend.
    pub path: PathBuf,
    /// Whether the entry is a directory or a file.
    pub kind: DirectoryEntryKind,
    /// Whether the entry is a symbolic link or a Windows shortcut.
    pub is_link: bool,
}

/// Result of reading one directory on the backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryView {
    /// Directory that was read.
    pub path: PathBuf,
    /// Parent directory, absent at a filesystem root.
    pub parent: Option<PathBuf>,
    /// Entries with directories before files.
    pub entries: Vec<DirectoryEntry>,
}

/// Skill list entry shown to frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    /// Skill name.
    pub name: String,
    /// Short description from skill front matter.
    pub description: String,
    /// Path to the skill Markdown file.
    pub path: PathBuf,
}

/// Incremental session document update sent to frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionChange {
    /// Replace the whole document.
    Replace(Session),
    /// Insert an element at the given index.
    InsertElement {
        /// Insertion index.
        index: usize,
        /// Inserted element.
        element: Element,
    },
    /// Replace the element at the given index.
    UpdateElement {
        /// Element index.
        index: usize,
        /// Replacement element.
        element: Element,
    },
    /// Append text to one element body.
    AppendText {
        /// Element index.
        index: usize,
        /// Appended text.
        text: String,
    },
    /// Remove the element at the given index.
    RemoveElement {
        /// Element index.
        index: usize,
    },
    /// Replace the unsent input queue text.
    SetInput {
        /// New queue text.
        text: String,
    },
    /// Replace the session front matter.
    SetFrontMatter {
        /// New front matter.
        front: FrontMatter,
    },
}

/// Blocking confirmation prompt shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmView {
    /// Confirmation identifier echoed by the reply command.
    pub id: u32,
    /// Short question title.
    pub title: String,
    /// Operation detail shown under the title.
    pub detail: String,
}

/// Retry progress shown on the error row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryView {
    /// Whether retries are still active.
    pub active: bool,
    /// Attempts already started.
    pub tried: u32,
    /// Total attempts allowed.
    pub limit: u32,
}

/// Runtime state of one session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeView {
    /// Session file path, when the session lives at a path.
    pub path: Option<PathBuf>,
    /// Whether a model stream is active.
    pub live: bool,
    /// Tool the model is composing, when known.
    pub preparing: Option<String>,
    /// Blocking confirmation prompt, when waiting for a reply.
    pub pending_confirm: Option<ConfirmView>,
    /// Element index of the pending question, when waiting for an answer.
    pub pending_question: Option<usize>,
    /// Whether background compaction is running.
    pub compacting: bool,
    /// Error shown above the input, when the last request failed.
    pub error: Option<String>,
    /// Automatic retry state.
    pub retry: Option<RetryView>,
    /// Element index of the thinking block currently streaming.
    pub thinking_index: Option<usize>,
    /// Element index of the assistant reply currently streaming.
    pub assistant_index: Option<usize>,
    /// Element index of the terminal tool result currently running.
    pub terminal_index: Option<usize>,
}

/// Live screen of a running terminal tool result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalView {
    /// Screen width in columns.
    pub columns: u16,
    /// Number of rows carried by this snapshot.
    pub rows: u16,
    /// ANSI-styled rows of this snapshot, top to bottom.
    pub lines: Vec<String>,
    /// Cursor column, zero based.
    pub cursor_column: u16,
    /// Cursor row, zero based.
    pub cursor_row: u16,
    /// Whether the terminal cursor is visible.
    pub cursor_visible: bool,
}

/// Grouping of context elements for the usage breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageKind {
    /// System prompts, skill indexes, MCP listings and request-only tool definitions.
    Knowledge,
    /// User messages, answers, assistant replies and questions.
    Chat,
    /// Thinking elements.
    Thinking,
    /// Injected context notes.
    Hint,
    /// Read, search and other file tool calls and results.
    Read,
    /// Terminal tool calls and results.
    Terminal,
    /// MCP tool calls and results.
    Mcp,
}

impl UsageKind {
    /// Every usage slice in display order.
    pub const ALL: [Self; 7] = [
        Self::Knowledge,
        Self::Chat,
        Self::Thinking,
        Self::Hint,
        Self::Read,
        Self::Terminal,
        Self::Mcp,
    ];
}

/// One computed usage slice shown in the usage popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSlice {
    /// Slice grouping.
    pub kind: UsageKind,
    /// Estimated tokens in this group.
    pub tokens: u64,
    /// Share of the context window, rounded and capped at 100.
    pub percent: u8,
    /// Number of context elements in this group.
    pub items: u32,
}

/// Complete context usage view sent to frontends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageView {
    /// Usage slices in display order.
    pub slices: Vec<UsageSlice>,
    /// Total share of the context window, rounded and capped at 100.
    pub percent: u8,
    /// Context window size in tokens.
    pub window_tokens: u64,
}

/// Lifecycle state of one project index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectIndexState {
    /// The project has not been indexed yet.
    Missing,
    /// The backend is scanning or rebuilding the project.
    Building,
    /// The index covers every discovered file within the limits.
    Ready,
    /// The index stopped at a time or file-count limit.
    Partial,
    /// The project is remote and is not indexed locally.
    Remote,
}

/// One project's index state, size and relative file list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectIndexReport {
    /// Project directory.
    pub path: String,
    /// Current index state.
    pub state: ProjectIndexState,
    /// Files discovered during the latest scan.
    pub scanned_files: u32,
    /// Files currently listed in the index.
    pub indexed_files: u32,
    /// Total bytes of the indexed files.
    pub indexed_bytes: u64,
    /// Indexed paths relative to the project root.
    pub files: Vec<String>,
}

/// Snapshot of the requested project indexes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexReport {
    /// One entry per requested project.
    pub projects: Vec<ProjectIndexReport>,
}

/// One protocol message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Client handshake.
    Hello(Hello),
    /// Server handshake acceptance.
    Welcome(Welcome),
    /// Client command envelope.
    Command(Command),
    /// Server event.
    Event(EventBody),
}

/// Error returned when a frame cannot be encoded or decoded.
#[derive(Debug)]
pub enum FrameError {
    /// Underlying stream I/O failed.
    Io(io::Error),
    /// A payload could not be encoded.
    Encode(String),
    /// A payload could not be decoded.
    Decode(String),
    /// A frame length exceeds [`MAX_FRAME_BYTES`] or a `u32`.
    TooLarge,
    /// The varint length is malformed.
    InvalidVarint,
    /// The opcode byte is unknown.
    UnknownOpcode(u8),
    /// The frame has no opcode byte.
    EmptyFrame,
}

impl fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "protocol I/O error: {error}"),
            Self::Encode(message) => write!(formatter, "protocol encode error: {message}"),
            Self::Decode(message) => write!(formatter, "protocol decode error: {message}"),
            Self::TooLarge => write!(formatter, "frame exceeds the size limit"),
            Self::InvalidVarint => write!(formatter, "invalid frame length"),
            Self::UnknownOpcode(value) => write!(formatter, "unknown opcode {value}"),
            Self::EmptyFrame => write!(formatter, "frame carries no opcode"),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Message {
    /// Returns the opcode of the message.
    #[must_use]
    pub const fn opcode(&self) -> Opcode {
        match self {
            Self::Hello(_) => Opcode::Hello,
            Self::Welcome(_) => Opcode::Welcome,
            Self::Command(_) => Opcode::Command,
            Self::Event(_) => Opcode::Event,
        }
    }

    /// Encodes the message into a complete frame.
    ///
    /// # Errors
    ///
    /// Returns [`FrameError`] when the payload cannot be serialized or the
    /// frame is larger than [`MAX_FRAME_BYTES`].
    pub fn encode(&self) -> Result<Vec<u8>, FrameError> {
        match self {
            Self::Hello(payload) => encode_payload(Opcode::Hello, payload),
            Self::Welcome(payload) => encode_payload(Opcode::Welcome, payload),
            Self::Command(payload) => encode_json_payload(Opcode::Command, payload),
            Self::Event(payload) => encode_json_payload(Opcode::Event, payload),
        }
    }
}

/// Writes one message to a stream.
///
/// # Errors
///
/// Returns [`FrameError`] when encoding or writing fails.
pub fn write_message(writer: &mut impl Write, message: &Message) -> Result<(), FrameError> {
    let frame = message.encode()?;
    writer.write_all(&frame)?;
    Ok(())
}

/// Reads one message from a stream.
///
/// Returns `Ok(None)` when the stream ends before the next frame starts.
///
/// # Errors
///
/// Returns [`FrameError`] when the frame is invalid, too large or the stream
/// fails while reading it.
pub fn read_message(reader: &mut impl Read) -> Result<Option<Message>, FrameError> {
    let Some(length) = read_varint(reader)? else {
        return Ok(None);
    };
    let length = length as usize;
    if length == 0 {
        return Err(FrameError::EmptyFrame);
    }
    if length > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    let mut frame = vec![0_u8; length];
    reader.read_exact(&mut frame)?;
    let opcode = Opcode::from_u8(frame[0]).ok_or(FrameError::UnknownOpcode(frame[0]))?;
    let payload = &frame[1..];
    let message = match opcode {
        Opcode::Hello => Message::Hello(decode_payload(payload)?),
        Opcode::Welcome => Message::Welcome(decode_payload(payload)?),
        Opcode::Command => Message::Command(decode_json_payload(payload)?),
        Opcode::Event => Message::Event(decode_json_payload(payload)?),
    };
    Ok(Some(message))
}

fn encode_payload<T: Serialize>(opcode: Opcode, payload: &T) -> Result<Vec<u8>, FrameError> {
    let bytes =
        postcard::to_allocvec(payload).map_err(|error| FrameError::Encode(error.to_string()))?;
    frame(opcode, &bytes)
}

fn frame(opcode: Opcode, bytes: &[u8]) -> Result<Vec<u8>, FrameError> {
    let total = bytes.len().checked_add(1).ok_or(FrameError::TooLarge)?;
    if total > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    let length = u32::try_from(total).map_err(|_| FrameError::TooLarge)?;
    let mut frame = Vec::with_capacity(total + 5);
    write_varint(length, &mut frame);
    frame.push(opcode.to_u8());
    frame.extend_from_slice(bytes);
    Ok(frame)
}

fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, FrameError> {
    postcard::from_bytes(payload).map_err(|error| FrameError::Decode(error.to_string()))
}

fn encode_json_payload<T: Serialize>(opcode: Opcode, payload: &T) -> Result<Vec<u8>, FrameError> {
    let bytes =
        serde_json::to_vec(payload).map_err(|error| FrameError::Encode(error.to_string()))?;
    frame(opcode, &bytes)
}

fn decode_json_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, FrameError> {
    serde_json::from_slice(payload).map_err(|error| FrameError::Decode(error.to_string()))
}

fn write_varint(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let low = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(low);
            break;
        }
        out.push(low | 0x80);
    }
}

fn read_varint(reader: &mut impl Read) -> Result<Option<u32>, FrameError> {
    let mut value = 0_u32;
    let mut shift = 0_u32;
    let mut byte = [0_u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) if shift == 0 => return Ok(None),
            Ok(0) => return Err(FrameError::InvalidVarint),
            Ok(_) => {}
            Err(error) => return Err(FrameError::Io(error)),
        }
        let low = u32::from(byte[0] & 0x7f);
        value = value
            .checked_add(low << shift)
            .ok_or(FrameError::InvalidVarint)?;
        if byte[0] & 0x80 == 0 {
            return Ok(Some(value));
        }
        shift += 7;
        if shift >= 35 {
            return Err(FrameError::InvalidVarint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Command, CommandBody, DirectoryEntry, DirectoryEntryKind, DirectoryView, EventBody, Hello,
        IndexReport, McpView, Message, ModelsView, Opcode, PROTOCOL_VERSION, ProjectIndexReport,
        ProjectIndexState, RuntimeView, SessionChange, SkillSummary, Snapshot, TerminalView,
        UsageKind, UsageSlice, UsageView, Welcome, read_message, write_message,
    };
    use crate::attachments::AttachmentPreview;
    use crate::document::{InputLock, Permission, Session};
    use crate::models::{ModelsConfig, current_selection};
    use crate::sessions::{SessionFile, SessionNode};
    use std::collections::BTreeMap;
    use std::io::Cursor;
    use std::path::PathBuf;

    fn round_trip(message: &Message) {
        let mut bytes = Vec::new();
        write_message(&mut bytes, message).expect("writes");
        let mut cursor = Cursor::new(bytes);
        let decoded = read_message(&mut cursor)
            .expect("reads")
            .expect("has a message");
        assert_eq!(&decoded, message);
        assert!(read_message(&mut cursor).expect("reads eof").is_none());
    }

    fn sample_snapshot() -> Snapshot {
        let config = ModelsConfig::default();
        Snapshot {
            session_path: Some(PathBuf::from("a.md")),
            sessions_root: Some(PathBuf::from(".")),
            session: Session::default(),
            tree: vec![SessionNode::Session(SessionFile {
                name: "a".to_string(),
                path: PathBuf::from("a.md"),
            })],
            models: ModelsView {
                selection: current_selection(&config),
                config,
                error: None,
            },
            mcp: McpView {
                configs: Vec::new(),
                status: BTreeMap::new(),
                internal: Vec::new(),
            },
            pinned_dirs: vec!["D:\\rin".to_string()],
            skills: vec![SkillSummary {
                name: "bsc".to_string(),
                description: "BSC compiler".to_string(),
                path: PathBuf::from("bsc/SKILL.md"),
            }],
            pending_attachments: Vec::new(),
            runtime: RuntimeView::default(),
            usage: UsageView::default(),
        }
    }

    #[test]
    fn round_trips_handshake_and_commands() {
        round_trip(&Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token: Some("secret".to_string()),
        }));
        round_trip(&Message::Welcome(Welcome {
            version: PROTOCOL_VERSION,
        }));
        round_trip(&Message::Command(Command {
            id: 3,
            body: CommandBody::RefreshSnapshot,
        }));
        round_trip(&Message::Command(Command {
            id: 4,
            body: CommandBody::SetPermission {
                permission: Permission::Allow,
            },
        }));
        round_trip(&Message::Command(Command {
            id: 5,
            body: CommandBody::SetInputLock {
                input_lock: InputLock::Closed,
            },
        }));
        round_trip(&Message::Command(Command {
            id: 6,
            body: CommandBody::ConfirmReply { id: 1, allow: true },
        }));
        round_trip(&Message::Command(Command {
            id: 7,
            body: CommandBody::AnswerQuestion {
                body: "1: Yes".to_string(),
            },
        }));
        round_trip(&Message::Command(Command {
            id: 8,
            body: CommandBody::Send,
        }));
        round_trip(&Message::Command(Command {
            id: 9,
            body: CommandBody::ListDirectory {
                request: 42,
                path: Some(PathBuf::from("D:\\rin")),
            },
        }));
        round_trip(&Message::Command(Command {
            id: 10,
            body: CommandBody::AttachBytes {
                name: "notes.txt".to_string(),
                bytes: b"hello".to_vec(),
            },
        }));
        round_trip(&Message::Command(Command {
            id: 11,
            body: CommandBody::RequestAttachmentPreview {
                request: 5,
                path: "cache/image.png".to_string(),
            },
        }));
        round_trip(&Message::Command(Command {
            id: 12,
            body: CommandBody::AttachText {
                text: "notes with ;; inside".to_string(),
            },
        }));
        round_trip(&Message::Command(Command {
            id: 13,
            body: CommandBody::Continue,
        }));
        round_trip(&Message::Command(Command {
            id: 14,
            body: CommandBody::TerminalInput {
                input: "ls\r".to_string(),
            },
        }));
        round_trip(&Message::Command(Command {
            id: 15,
            body: CommandBody::TerminalResize {
                columns: 100,
                rows: 30,
            },
        }));
    }

    #[test]
    fn round_trips_events_and_snapshot() {
        round_trip(&Message::Event(EventBody::Snapshot(Box::new(
            sample_snapshot(),
        ))));
        round_trip(&Message::Event(EventBody::Ack { id: 9 }));
        round_trip(&Message::Event(EventBody::Error {
            id: Some(9),
            message: "failed".to_string(),
        }));
        round_trip(&Message::Event(EventBody::Session {
            path: Some(PathBuf::from("a.md")),
            change: SessionChange::SetInput {
                text: "next".to_string(),
            },
        }));
        round_trip(&Message::Event(EventBody::Tree { nodes: Vec::new() }));
        round_trip(&Message::Event(EventBody::PinnedDirs(vec![
            "D:\\rin".to_string(),
        ])));
        round_trip(&Message::Event(EventBody::Skills(Vec::new())));
        round_trip(&Message::Event(EventBody::Attachments(Vec::new())));
        round_trip(&Message::Event(EventBody::AttachmentPreview {
            request: 5,
            path: "cache/image.png".to_string(),
            result: Ok(AttachmentPreview {
                bytes: vec![1, 2, 3],
                media_type: Some("image/png".to_string()),
            }),
        }));
        round_trip(&Message::Event(EventBody::AttachmentPreview {
            request: 6,
            path: "cache/other.png".to_string(),
            result: Err("Attachment is not in the backend cache.".to_string()),
        }));
        round_trip(&Message::Event(EventBody::Directory {
            request: 42,
            result: Ok(DirectoryView {
                path: PathBuf::from("D:\\rin"),
                parent: Some(PathBuf::from("D:\\")),
                entries: vec![DirectoryEntry {
                    name: "src".to_string(),
                    path: PathBuf::from("D:\\rin\\src"),
                    kind: DirectoryEntryKind::Dir,
                    is_link: false,
                }],
            }),
        }));
        round_trip(&Message::Event(EventBody::Directory {
            request: 43,
            result: Err("Permission denied".to_string()),
        }));
        round_trip(&Message::Event(EventBody::Runtime {
            path: Some(PathBuf::from("a.md")),
            view: Box::new(RuntimeView::default()),
        }));
        round_trip(&Message::Event(EventBody::Terminal {
            path: Some(PathBuf::from("a.md")),
            index: 2,
            view: TerminalView {
                columns: 80,
                rows: 24,
                lines: vec!["\x1b[31mred\x1b[0m".to_string()],
                cursor_column: 3,
                cursor_row: 0,
                cursor_visible: true,
            },
        }));
        round_trip(&Message::Event(EventBody::Usage(UsageView {
            slices: vec![UsageSlice {
                kind: UsageKind::Chat,
                tokens: 5,
                percent: 1,
                items: 1,
            }],
            percent: 1,
            window_tokens: 1_000_000,
        })));
        round_trip(&Message::Event(EventBody::Index(IndexReport {
            projects: vec![ProjectIndexReport {
                path: "D:\\rin".to_string(),
                state: ProjectIndexState::Ready,
                scanned_files: 4,
                indexed_files: 3,
                indexed_bytes: 120,
                files: vec!["src/main.rs".to_string()],
            }],
        })));
    }

    #[test]
    fn encodes_the_expected_frame_header() {
        let message = Message::Command(Command {
            id: 1,
            body: CommandBody::Stop,
        });
        let bytes = message.encode().expect("encodes");
        assert_eq!(usize::from(bytes[0]) + 1, bytes.len());
        assert_eq!(bytes[1], Opcode::Command.to_u8());
        assert_eq!(message.opcode(), Opcode::Command);
        assert_eq!(Opcode::from_u8(Opcode::Event.to_u8()), Some(Opcode::Event));
    }

    #[test]
    fn rejects_empty_and_unknown_frames() {
        let empty = vec![0_u8];
        let error = read_message(&mut Cursor::new(empty)).expect_err("rejects");
        assert!(matches!(error, super::FrameError::EmptyFrame));

        let unknown = vec![1_u8, 99];
        let error = read_message(&mut Cursor::new(unknown)).expect_err("rejects");
        assert!(matches!(error, super::FrameError::UnknownOpcode(99)));
    }
}
