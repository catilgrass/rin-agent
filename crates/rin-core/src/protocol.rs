//! Loopback wire protocol: LEB128-length frames with an opcode and postcard payload.

use crate::document::{FileStamp, InputLock, Permission};
use crate::models::ReasoningEffort;
use crate::request::ChatMessage;
use crate::timing::Timing;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read, Write};

/// Protocol version carried in the handshake.
pub const PROTOCOL_VERSION: u16 = 18;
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
    /// Client chat request.
    Chat = 2,
    /// Client stream cancellation.
    Stop = 3,
    /// Server text increment.
    Delta = 4,
    /// Server stream completion.
    Done = 5,
    /// Server error.
    Error = 6,
    /// Server tool call element.
    ToolCall = 7,
    /// Server tool result element.
    ToolResult = 8,
    /// Server blocking question element.
    Question = 9,
    /// Server input queue replacement.
    Queue = 10,
    /// Server blocking confirmation request.
    Confirm = 11,
    /// Client confirmation reply.
    ConfirmReply = 12,
    /// Client index rebuild request.
    Reindex = 13,
    /// Client plain completion request without tools.
    Complete = 14,
    /// Server rendered tool output snapshot.
    ToolOutput = 15,
    /// Server model round boundary.
    Round = 16,
    /// Server notice that the model is composing a tool call.
    Preparing = 17,
    /// Client project index status request.
    IndexStatus = 18,
    /// Server project index status snapshot.
    IndexReport = 19,
    /// Client compaction request.
    Compact = 20,
    /// Server injected context hint.
    Hint = 21,
    /// Server auto-compaction result.
    Compacted = 22,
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
            2 => Some(Self::Chat),
            3 => Some(Self::Stop),
            4 => Some(Self::Delta),
            5 => Some(Self::Done),
            6 => Some(Self::Error),
            7 => Some(Self::ToolCall),
            8 => Some(Self::ToolResult),
            9 => Some(Self::Question),
            10 => Some(Self::Queue),
            11 => Some(Self::Confirm),
            12 => Some(Self::ConfirmReply),
            13 => Some(Self::Reindex),
            14 => Some(Self::Complete),
            15 => Some(Self::ToolOutput),
            16 => Some(Self::Round),
            17 => Some(Self::Preparing),
            18 => Some(Self::IndexStatus),
            19 => Some(Self::IndexReport),
            20 => Some(Self::Compact),
            21 => Some(Self::Hint),
            22 => Some(Self::Compacted),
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

/// Client request for a streamed chat completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatRequest {
    /// Client-allocated stream identifier.
    pub stream_id: u32,
    /// Chat messages built from the context.
    pub messages: Vec<ChatMessage>,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional provider override matching `model`.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Tool access level for this session.
    #[serde(default)]
    pub permission: Permission,
    /// Input queue lock level for this session.
    #[serde(default)]
    pub input_lock: InputLock,
    /// Associated project directories.
    #[serde(default)]
    pub projects: Vec<String>,
    /// Input queue snapshot for queue tools.
    #[serde(default)]
    pub queue: String,
    /// Latest file fingerprints recorded in the session document.
    #[serde(default)]
    pub files: Vec<FileStamp>,
    /// MCP server names documented by the session's MCP usage elements.
    #[serde(default)]
    pub mcps: Vec<String>,
    /// Wall-clock milliseconds of the latest terminal command in the context.
    #[serde(default)]
    pub last_command_ms: Option<u64>,
    /// Whether the user enabled automatic context compaction.
    #[serde(default = "default_auto_compact")]
    pub auto_compact: bool,
    /// Context budget percentage at which auto-compaction runs.
    #[serde(default = "default_compact_threshold")]
    pub compact_threshold: u8,
}

const fn default_auto_compact() -> bool {
    true
}

const fn default_compact_threshold() -> u8 {
    80
}

/// Client request to cancel an active stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    /// Stream identifier to cancel.
    pub stream_id: u32,
}

/// Which part of the reply a [`Delta`] carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaKind {
    /// Visible answer text.
    Text,
    /// Model reasoning shown in thinking elements.
    Thinking,
}

/// Incremental text from the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    /// Stream identifier.
    pub stream_id: u32,
    /// Which part of the reply the text belongs to.
    pub kind: DeltaKind,
    /// New text appended to the element body.
    pub text: String,
}

/// How a model stream ended and whether the queue may continue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// The assistant paused to discuss a question with the user.
    NeedsDiscussed,
    /// The assistant finished its turn normally.
    Done,
    /// The stream ended without an explicit completion status.
    #[default]
    UnexpectedTermination,
}

impl FinishReason {
    /// Returns whether queued input may be sent after this finish.
    #[must_use]
    pub const fn allows_auto_send(self) -> bool {
        matches!(self, Self::Done)
    }
}

/// Stream completion frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    /// Stream identifier.
    pub stream_id: u32,
    /// Why the stream ended.
    pub finish: FinishReason,
}

/// Streamed notice that the model started composing a tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparingEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Tool name being composed.
    pub tool: String,
}

/// Error reported by the server for a connection or a stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerError {
    /// Stream identifier when the error belongs to one.
    pub stream_id: Option<u32>,
    /// Human-readable error text.
    pub message: String,
}

/// Streamed tool call element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Tool name.
    pub name: String,
    /// One-line argument summary.
    pub summary: String,
    /// Pretty-printed argument JSON.
    pub arguments: String,
}

/// Streamed tool result element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResultEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Tool name.
    pub name: String,
    /// Whether the tool succeeded.
    pub ok: bool,
    /// One-line result summary.
    pub summary: String,
    /// Tool output body.
    pub output: String,
    /// File fingerprint after a file tool handled the file.
    #[serde(default)]
    pub file: Option<FileStamp>,
    /// Wall-clock and elapsed timing of a terminal command result.
    #[serde(default)]
    pub timing: Option<Timing>,
}

/// Rendered output snapshot from a running tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutputEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Rendered screen text replacing any previous snapshot.
    pub text: String,
}

/// Streamed blocking question element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Question body in the line-based question format.
    pub body: String,
}

/// Signals the start of one model round in a streamed agent reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Zero-based model round index within the stream.
    pub index: u32,
}

/// Input queue replacement sent by the backend after a queue tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// New input queue text.
    pub content: String,
}

/// Blocking confirmation request for a permission-gated operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Confirmation identifier echoed by the reply.
    pub id: u32,
    /// Short question title.
    pub title: String,
    /// Operation detail shown under the title.
    pub detail: String,
}

/// Client reply to a blocking confirmation request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmReply {
    /// Stream identifier.
    pub stream_id: u32,
    /// Confirmation identifier from the request.
    pub id: u32,
    /// Whether the operation is allowed.
    pub allow: bool,
}

/// Client request to rebuild the search index for some projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReindexRequest {
    /// Project directories to reindex.
    pub projects: Vec<String>,
}

/// Client request for the current project index state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexStatusRequest {
    /// Project directories to report.
    pub projects: Vec<String>,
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

/// Client request for a streamed completion without tools or an agent loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteRequest {
    /// Client-allocated stream identifier.
    pub stream_id: u32,
    /// Chat messages to complete.
    pub messages: Vec<ChatMessage>,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional provider override matching `model`.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Client request to compact the conversation into a handoff summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactRequest {
    /// Client-allocated stream identifier.
    pub stream_id: u32,
    /// Chat messages to summarize.
    pub messages: Vec<ChatMessage>,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional provider override matching `model`.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Hint injected into the model context by the backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HintEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Hint element body.
    pub body: String,
}

/// Summary produced by backend auto-compaction at the end of a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactedEvent {
    /// Stream identifier.
    pub stream_id: u32,
    /// Summary text for the compacted context.
    pub summary: String,
}

/// One protocol message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Client handshake.
    Hello(Hello),
    /// Server handshake acceptance.
    Welcome(Welcome),
    /// Client chat request.
    Chat(ChatRequest),
    /// Client stream cancellation.
    Stop(Stop),
    /// Server text increment.
    Delta(Delta),
    /// Server stream completion.
    Done(Done),
    /// Server error.
    Error(ServerError),
    /// Server tool call element.
    ToolCall(ToolCallEvent),
    /// Server tool result element.
    ToolResult(ToolResultEvent),
    /// Server rendered tool output snapshot.
    ToolOutput(ToolOutputEvent),
    /// Server blocking question element.
    Question(QuestionEvent),
    /// Server model round boundary.
    Round(RoundEvent),
    /// Server notice that the model is composing a tool call.
    Preparing(PreparingEvent),
    /// Server input queue replacement.
    Queue(QueueEvent),
    /// Server blocking confirmation request.
    Confirm(ConfirmEvent),
    /// Client confirmation reply.
    ConfirmReply(ConfirmReply),
    /// Client index rebuild request.
    Reindex(ReindexRequest),
    /// Client project index status request.
    IndexStatus(IndexStatusRequest),
    /// Server project index status snapshot.
    IndexReport(IndexReport),
    /// Client plain completion request without tools.
    Complete(CompleteRequest),
    /// Client compaction request.
    Compact(CompactRequest),
    /// Server injected context hint.
    Hint(HintEvent),
    /// Server auto-compaction result.
    Compacted(CompactedEvent),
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
            Self::Chat(_) => Opcode::Chat,
            Self::Stop(_) => Opcode::Stop,
            Self::Delta(_) => Opcode::Delta,
            Self::Done(_) => Opcode::Done,
            Self::Error(_) => Opcode::Error,
            Self::ToolCall(_) => Opcode::ToolCall,
            Self::ToolResult(_) => Opcode::ToolResult,
            Self::ToolOutput(_) => Opcode::ToolOutput,
            Self::Question(_) => Opcode::Question,
            Self::Round(_) => Opcode::Round,
            Self::Preparing(_) => Opcode::Preparing,
            Self::Queue(_) => Opcode::Queue,
            Self::Confirm(_) => Opcode::Confirm,
            Self::ConfirmReply(_) => Opcode::ConfirmReply,
            Self::Reindex(_) => Opcode::Reindex,
            Self::IndexStatus(_) => Opcode::IndexStatus,
            Self::IndexReport(_) => Opcode::IndexReport,
            Self::Complete(_) => Opcode::Complete,
            Self::Compact(_) => Opcode::Compact,
            Self::Hint(_) => Opcode::Hint,
            Self::Compacted(_) => Opcode::Compacted,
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
            Self::Chat(payload) => encode_payload(Opcode::Chat, payload),
            Self::Stop(payload) => encode_payload(Opcode::Stop, payload),
            Self::Delta(payload) => encode_payload(Opcode::Delta, payload),
            Self::Done(payload) => encode_payload(Opcode::Done, payload),
            Self::Error(payload) => encode_payload(Opcode::Error, payload),
            Self::ToolCall(payload) => encode_payload(Opcode::ToolCall, payload),
            Self::ToolResult(payload) => encode_payload(Opcode::ToolResult, payload),
            Self::ToolOutput(payload) => encode_payload(Opcode::ToolOutput, payload),
            Self::Question(payload) => encode_payload(Opcode::Question, payload),
            Self::Round(payload) => encode_payload(Opcode::Round, payload),
            Self::Preparing(payload) => encode_payload(Opcode::Preparing, payload),
            Self::Queue(payload) => encode_payload(Opcode::Queue, payload),
            Self::Confirm(payload) => encode_payload(Opcode::Confirm, payload),
            Self::ConfirmReply(payload) => encode_payload(Opcode::ConfirmReply, payload),
            Self::Reindex(payload) => encode_payload(Opcode::Reindex, payload),
            Self::IndexStatus(payload) => encode_payload(Opcode::IndexStatus, payload),
            Self::IndexReport(payload) => encode_payload(Opcode::IndexReport, payload),
            Self::Complete(payload) => encode_payload(Opcode::Complete, payload),
            Self::Compact(payload) => encode_payload(Opcode::Compact, payload),
            Self::Hint(payload) => encode_payload(Opcode::Hint, payload),
            Self::Compacted(payload) => encode_payload(Opcode::Compacted, payload),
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
        Opcode::Chat => Message::Chat(decode_payload(payload)?),
        Opcode::Stop => Message::Stop(decode_payload(payload)?),
        Opcode::Delta => Message::Delta(decode_payload(payload)?),
        Opcode::Done => Message::Done(decode_payload(payload)?),
        Opcode::Error => Message::Error(decode_payload(payload)?),
        Opcode::ToolCall => Message::ToolCall(decode_payload(payload)?),
        Opcode::ToolResult => Message::ToolResult(decode_payload(payload)?),
        Opcode::ToolOutput => Message::ToolOutput(decode_payload(payload)?),
        Opcode::Question => Message::Question(decode_payload(payload)?),
        Opcode::Round => Message::Round(decode_payload(payload)?),
        Opcode::Preparing => Message::Preparing(decode_payload(payload)?),
        Opcode::Queue => Message::Queue(decode_payload(payload)?),
        Opcode::Confirm => Message::Confirm(decode_payload(payload)?),
        Opcode::ConfirmReply => Message::ConfirmReply(decode_payload(payload)?),
        Opcode::Reindex => Message::Reindex(decode_payload(payload)?),
        Opcode::IndexStatus => Message::IndexStatus(decode_payload(payload)?),
        Opcode::IndexReport => Message::IndexReport(decode_payload(payload)?),
        Opcode::Complete => Message::Complete(decode_payload(payload)?),
        Opcode::Compact => Message::Compact(decode_payload(payload)?),
        Opcode::Hint => Message::Hint(decode_payload(payload)?),
        Opcode::Compacted => Message::Compacted(decode_payload(payload)?),
    };
    Ok(Some(message))
}

fn encode_payload<T: Serialize>(opcode: Opcode, payload: &T) -> Result<Vec<u8>, FrameError> {
    let bytes =
        postcard::to_allocvec(payload).map_err(|error| FrameError::Encode(error.to_string()))?;
    let total = bytes.len().checked_add(1).ok_or(FrameError::TooLarge)?;
    if total > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    let length = u32::try_from(total).map_err(|_| FrameError::TooLarge)?;
    let mut frame = Vec::with_capacity(total + 5);
    write_varint(length, &mut frame);
    frame.push(opcode.to_u8());
    frame.extend_from_slice(&bytes);
    Ok(frame)
}

fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, FrameError> {
    postcard::from_bytes(payload).map_err(|error| FrameError::Decode(error.to_string()))
}

fn write_varint(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let low = u8::try_from(value & 0x7f).unwrap_or_default();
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
    for index in 0..5 {
        let mut byte = [0_u8; 1];
        match reader.read_exact(&mut byte) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof && index == 0 => {
                return Ok(None);
            }
            Err(error) => return Err(FrameError::Io(error)),
        }
        let byte = byte[0];
        let low = u32::from(byte & 0x7f);
        if shift == 28 && low > 0x0f {
            return Err(FrameError::InvalidVarint);
        }
        value |= low << shift;
        if byte & 0x80 == 0 {
            return Ok(Some(value));
        }
        shift += 7;
    }
    Err(FrameError::InvalidVarint)
}

#[cfg(test)]
mod tests {
    use super::{
        ChatRequest, CompactRequest, CompactedEvent, CompleteRequest, ConfirmEvent, ConfirmReply,
        Delta, DeltaKind, Done, FinishReason, FrameError, Hello, HintEvent, IndexReport,
        IndexStatusRequest, MAX_FRAME_BYTES, Message, Opcode, PROTOCOL_VERSION, PreparingEvent,
        ProjectIndexReport, ProjectIndexState, QuestionEvent, QueueEvent, ReasoningEffort,
        ReindexRequest, RoundEvent, ServerError, Stop, ToolCallEvent, ToolOutputEvent,
        ToolResultEvent, Welcome, read_message, write_message,
    };
    use crate::attachments::{Attachment, AttachmentKind};
    use crate::document::{FileStamp, InputLock, Permission};
    use crate::request::{ChatMessage, ChatRole, ChatToolCall};
    use std::io::Cursor;

    fn sample_attachment() -> Attachment {
        Attachment {
            kind: AttachmentKind::File,
            name: "notes.txt".to_string(),
            path: "/cas/ab/hash.txt".to_string(),
            media_type: None,
        }
    }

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

    #[test]
    fn finish_reasons_allow_only_done_to_auto_send() {
        for finish in [
            FinishReason::NeedsDiscussed,
            FinishReason::Done,
            FinishReason::UnexpectedTermination,
        ] {
            round_trip(&Message::Done(Done {
                stream_id: 7,
                finish,
            }));
        }
        assert!(FinishReason::Done.allows_auto_send());
        assert!(!FinishReason::NeedsDiscussed.allows_auto_send());
        assert!(!FinishReason::UnexpectedTermination.allows_auto_send());
        assert_eq!(FinishReason::default(), FinishReason::UnexpectedTermination);
    }

    #[test]
    fn round_trips_preparing_message() {
        round_trip(&Message::Preparing(PreparingEvent {
            stream_id: 7,
            tool: "edit_file".to_string(),
        }));
    }

    #[test]
    fn round_trips_index_messages() {
        round_trip(&Message::IndexStatus(IndexStatusRequest {
            projects: vec!["D:\\rin".to_string()],
        }));
        round_trip(&Message::IndexReport(IndexReport {
            projects: vec![ProjectIndexReport {
                path: "D:\\rin".to_string(),
                state: ProjectIndexState::Ready,
                scanned_files: 4,
                indexed_files: 3,
                indexed_bytes: 120,
                files: vec!["src/main.rs".to_string()],
            }],
        }));
    }

    #[test]
    fn round_trips_chat_request() {
        round_trip(&Message::Chat(ChatRequest {
            stream_id: 7,
            messages: vec![ChatMessage {
                role: ChatRole::Assistant,
                text: "Hello".to_string(),
                reasoning_content: Some("Plan".to_string()),
                tool_calls: Vec::new(),
                tool_call_id: None,
                attachments: Vec::new(),
            }],
            model: Some("model".to_string()),
            provider: Some("deepseek".to_string()),
            reasoning_effort: Some(ReasoningEffort::High),
            permission: Permission::AskTerminal,
            input_lock: InputLock::HalfOpen,
            projects: vec!["D:\\rin".to_string()],
            queue: "next".to_string(),
            files: Vec::new(),
            mcps: vec!["rin-mcp-manager".to_string()],
            last_command_ms: None,
            auto_compact: true,
            compact_threshold: 80,
        }));
    }

    #[test]
    fn round_trips_every_message() {
        round_trip(&Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token: Some("secret".to_string()),
        }));
        round_trip(&Message::Welcome(Welcome { version: 1 }));
        round_trip(&Message::Stop(Stop { stream_id: 7 }));
        for (kind, text) in [(DeltaKind::Text, "Hi"), (DeltaKind::Thinking, "Thinking")] {
            round_trip(&Message::Delta(Delta {
                stream_id: 7,
                kind,
                text: text.to_string(),
            }));
        }
        round_trip(&Message::Done(Done {
            stream_id: 7,
            finish: FinishReason::Done,
        }));
        round_trip(&Message::Error(ServerError {
            stream_id: Some(7),
            message: "failed".to_string(),
        }));
        round_trip(&Message::ToolCall(ToolCallEvent {
            stream_id: 7,
            name: "read_file".to_string(),
            summary: "src/main.rs".to_string(),
            arguments: "{}".to_string(),
        }));
        round_trip(&Message::ToolResult(ToolResultEvent {
            stream_id: 7,
            name: "read_file".to_string(),
            ok: true,
            summary: "read src/main.rs, 3 lines".to_string(),
            output: "1: fn main() {}".to_string(),
            file: None,
            timing: None,
        }));
        round_trip(&Message::ToolOutput(ToolOutputEvent {
            stream_id: 7,
            text: "warning".to_string(),
        }));
        round_trip(&Message::Question(QuestionEvent {
            stream_id: 7,
            body: "Question 1: Pick one".to_string(),
        }));
        round_trip(&Message::Round(RoundEvent {
            stream_id: 7,
            index: 2,
        }));
        round_trip(&Message::Queue(QueueEvent {
            stream_id: 7,
            content: "/keep continue".to_string(),
        }));
        round_trip(&Message::Confirm(ConfirmEvent {
            stream_id: 7,
            id: 1,
            title: "Allow this operation?".to_string(),
            detail: "terminal: ls".to_string(),
        }));
        round_trip(&Message::ConfirmReply(ConfirmReply {
            stream_id: 7,
            id: 1,
            allow: true,
        }));
        round_trip(&Message::Reindex(ReindexRequest {
            projects: vec!["D:\\rin".to_string()],
        }));
        round_trip(&Message::Complete(CompleteRequest {
            stream_id: 7,
            messages: vec![ChatMessage {
                role: ChatRole::User,
                text: "Summarize".to_string(),
                reasoning_content: None,
                tool_calls: Vec::new(),
                tool_call_id: None,
                attachments: vec![sample_attachment()],
            }],
            model: None,
            provider: None,
            reasoning_effort: None,
        }));
        round_trip(&Message::Compact(CompactRequest {
            stream_id: 7,
            messages: vec![ChatMessage::user("hello", &[])],
            model: Some("model".to_string()),
            provider: Some("deepseek".to_string()),
            reasoning_effort: Some(ReasoningEffort::Low),
        }));
        round_trip(&Message::Hint(HintEvent {
            stream_id: 7,
            body: "Context budget\n\nCurrent context budget 25%, user has enabled auto-compaction (80%)."
                .to_string(),
        }));
        round_trip(&Message::Compacted(CompactedEvent {
            stream_id: 7,
            summary: "Handoff summary".to_string(),
        }));
    }

    #[test]
    fn round_trips_tool_messages() {
        round_trip(&Message::Chat(ChatRequest {
            stream_id: 8,
            messages: vec![
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "Checking".to_string(),
                    reasoning_content: Some("Plan".to_string()),
                    tool_calls: vec![ChatToolCall {
                        id: "call_1".to_string(),
                        name: "read_file".to_string(),
                        arguments: "{}".to_string(),
                    }],
                    tool_call_id: None,
                    attachments: Vec::new(),
                },
                ChatMessage {
                    role: ChatRole::Tool,
                    text: "body".to_string(),
                    reasoning_content: None,
                    tool_calls: Vec::new(),
                    tool_call_id: Some("call_1".to_string()),
                    attachments: Vec::new(),
                },
            ],
            model: None,
            provider: None,
            reasoning_effort: None,
            permission: Permission::AskTerminal,
            input_lock: InputLock::HalfOpen,
            projects: Vec::new(),
            queue: String::new(),
            files: Vec::new(),
            mcps: Vec::new(),
            last_command_ms: Some(1_700_000_000_000),
            auto_compact: false,
            compact_threshold: 75,
        }));
    }

    #[test]
    fn round_trips_file_stamps() {
        round_trip(&Message::ToolResult(ToolResultEvent {
            stream_id: 9,
            name: "read_file".to_string(),
            ok: true,
            summary: "read src/lib.rs, lines 1-1 of 1".to_string(),
            output: "1: fn main() {}".to_string(),
            file: Some(FileStamp {
                path: "D:\\rin\\src\\lib.rs".to_string(),
                hash: "abc123".to_string(),
            }),
            timing: None,
        }));
        round_trip(&Message::Chat(ChatRequest {
            stream_id: 9,
            messages: Vec::new(),
            model: None,
            provider: None,
            reasoning_effort: None,
            permission: Permission::ReadOnly,
            input_lock: InputLock::Open,
            projects: Vec::new(),
            queue: String::new(),
            files: vec![FileStamp {
                path: "D:\\rin\\src\\lib.rs".to_string(),
                hash: "abc123".to_string(),
            }],
            mcps: Vec::new(),
            last_command_ms: None,
            auto_compact: true,
            compact_threshold: 80,
        }));
    }

    #[test]
    fn encodes_the_expected_frame_header() {
        let message = Message::Stop(Stop { stream_id: 1 });
        let bytes = message.encode().expect("encodes");
        assert_eq!(bytes[0], 2, "one opcode byte plus one postcard byte");
        assert_eq!(bytes[1], Opcode::Stop.to_u8());
        assert_eq!(message.opcode(), Opcode::Stop);
    }

    #[test]
    fn rejects_empty_and_unknown_frames() {
        let empty = vec![0_u8];
        let error = read_message(&mut Cursor::new(empty)).expect_err("rejects");
        assert!(matches!(error, FrameError::EmptyFrame));

        let unknown = vec![1_u8, 99];
        let error = read_message(&mut Cursor::new(unknown)).expect_err("rejects");
        assert!(matches!(error, FrameError::UnknownOpcode(99)));
    }

    #[test]
    fn rejects_frames_above_the_limit() {
        let mut bytes = Vec::new();
        let mut value = u32::try_from(MAX_FRAME_BYTES + 1).expect("fits");
        loop {
            let low = u8::try_from(value & 0x7f).unwrap_or_default();
            value >>= 7;
            if value == 0 {
                bytes.push(low);
                break;
            }
            bytes.push(low | 0x80);
        }
        let error = read_message(&mut Cursor::new(bytes)).expect_err("rejects");
        assert!(matches!(error, FrameError::TooLarge));
    }

    #[test]
    fn rejects_overlong_varints() {
        let bytes = vec![0x80_u8, 0x80, 0x80, 0x80, 0x80];
        let error = read_message(&mut Cursor::new(bytes)).expect_err("rejects");
        assert!(matches!(error, FrameError::InvalidVarint));
    }
}
