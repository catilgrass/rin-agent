#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

pub mod ansi;
pub mod attachments;
pub mod auth;
pub mod directories;
pub mod document;
pub mod dsml;
pub mod mcp;
pub mod models;
pub mod paths;
pub mod protocol;
pub mod queue;
pub mod request;
pub mod sessions;
pub mod skill;
pub mod timing;
pub mod tooling;
pub mod ui_state;
pub mod window;

pub use ansi::{
    AnsiAttributes, AnsiColor, AnsiSpan, encode_ansi, parse_ansi, strip_ansi, tail_ansi,
};
pub use attachments::{
    ATTACHMENT_CAS_LIMIT, ATTACHMENT_ID_LEN, ATTACHMENT_PREVIEW_MAX_BYTES, Attachment,
    AttachmentKind, AttachmentPreview, AttachmentRef, attachment_refs, image_media_type,
    referenced_attachment_ids,
};
pub use auth::{TOKEN_FILE, load_or_create_token, read_token, token_path};
pub use directories::is_ssh_directory;
pub use document::{
    BUDGET_HINT_TITLE, COMPACTED_CONTEXT_TITLE, DocumentError, Element, ElementKind, FileStamp,
    ForkInfo, FrontMatter, InputLock, MCP_LOADED_HINT_PREFIX, MCP_UNLOADED_HINT_PREFIX,
    PROJECT_LOADED_HINT_PREFIX, PROJECT_UNLOADED_HINT_PREFIX, Permission, READ_BEFORE_WRITE_HINT,
    Session, TOOL_RESULT_MAX_CHARS, TOOL_RESULT_TRUNCATED, hint_body, is_read_before_write_failure,
    split_hint_body, tool_result_body, truncate_tool_result,
};
pub use dsml::{DsmlEvent, DsmlFilter, strip_dsml_markup};
pub use mcp::{
    InternalMcpSummary, MCP_MANAGER_NAME, McpBinding, McpConfig, McpRef, McpServer, McpStatus,
    McpTool, McpTransport, config_schema, validate_config,
};
pub use models::{
    BuiltInConfig, CustomModel, CustomProvider, FetchedModel, ModelEntry, ModelProtocol,
    ModelSelection, ModelsConfig, ReasoningEffort, ResolvedModel, builtin_provider,
    builtin_providers, current_selection, default_selection, find_model, resolve_request,
    resolve_selection,
};
pub use paths::{
    DirectoryLayout, INSTALL_DISMISSED, INSTALL_MARKER_FILE, cas_dir, config_dir, home_dir,
    install_marker_path, sessions_dir,
};
pub use protocol::{
    Command, CommandBody, ConfirmView, DEFAULT_HOST, DEFAULT_PORT, DirectoryEntry,
    DirectoryEntryKind, DirectoryView, EventBody, FrameError, Hello, IndexReport, MAX_FRAME_BYTES,
    McpView, Message, ModelsView, Opcode, PROTOCOL_VERSION, ProjectIndexReport, ProjectIndexState,
    RetryView, RuntimeView, SessionChange, SkillSummary, Snapshot, TerminalView, UsageKind,
    UsageSlice, UsageView, Welcome, read_message, write_message,
};
pub use queue::{
    LeadSegment, find_breakpoint, has_segment, is_keep_segment, segments, should_auto_send,
    take_lead,
};
pub use request::{
    ChatMessage, ChatRequest, ChatRole, ChatToolCall, CompactRequest, CompleteRequest, DeltaKind,
    attachment_note, build_chat_messages, canonical_tool_arguments,
};
pub use sessions::{
    SESSION_EXTENSION, SessionFile, SessionFolder, SessionNode, session_relative_path,
};
pub use skill::Skill;
pub use timing::{
    Timing, format_duration_ms, format_elapsed_ms, format_local, format_since_ms, format_utc,
    now_ms,
};
pub use tooling::{ToolSpec, definitions, init_shell, workspace_note};
pub use ui_state::{
    SESSION_STATE_FILE, SessionMemory, TEXT_WIDTH_DEFAULT, TEXT_WIDTH_MAX, TEXT_WIDTH_MIN,
    ThemeColor, ThemePreference, UI_STATE_FILE, UiState, WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH,
    ZOOM_DEFAULT, ZOOM_MAX, ZOOM_MIN,
};
pub use window::WindowStyle;
