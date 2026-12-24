#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

pub mod ansi;
pub mod atomic;
pub mod attachments;
pub mod auth;
pub mod directories;
pub mod document;
pub mod dsml;
pub mod mcp;
pub mod models;
pub mod opening;
pub mod paths;
pub mod protocol;
pub mod queue;
pub mod request;
pub mod sessions;
pub mod timing;
pub mod tooling;
pub mod ui_state;
pub mod window;

pub use ansi::{
    AnsiAttributes, AnsiColor, AnsiSpan, encode_ansi, parse_ansi, strip_ansi, tail_ansi,
};
pub use atomic::write_atomic;
pub use attachments::{
    ATTACHMENT_CAS_LIMIT, Attachment, AttachmentKind, attach_file, attach_image_bytes,
    image_media_type,
};
pub use auth::{TOKEN_FILE, load_or_create_token, read_token, token_path};
pub use directories::{
    DIRECTORIES_FILE, add_pinned_directory, directories_path, is_ssh_directory,
    load_pinned_directories, save_pinned_directories,
};
pub use document::{
    BUDGET_HINT_TITLE, COMPACTED_CONTEXT_TITLE, DocumentError, Element, ElementKind, FileStamp,
    ForkInfo, FrontMatter, InputLock, Permission, READ_BEFORE_WRITE_HINT, Session,
    TOOL_RESULT_MAX_CHARS, TOOL_RESULT_TRUNCATED, hint_body, is_read_before_write_failure,
    split_hint_body, tool_result_body, truncate_tool_result,
};
pub use dsml::{DsmlEvent, DsmlFilter, strip_dsml_markup};
pub use mcp::{
    InternalMcp, McpBinding, McpConfig, McpRef, McpServer, McpStatus, McpTool, McpTransport,
    config_schema, create_config, delete_config, internal_mcps, load_configs, probe_status,
    stop_server, update_config, validate_config,
};
pub use models::{
    BuiltInConfig, CustomModel, CustomProvider, ModelEntry, ModelProtocol, ModelSelection,
    ModelsConfig, ReasoningEffort, ResolvedModel, builtin_provider, builtin_providers,
    current_selection, default_selection, find_model, load_models_config, resolve_request,
    resolve_selection, save_models_config,
};
pub use opening::{Skill, build_opening, build_project_opening, list_skills};
pub use paths::{cas_dir, config_dir, home_dir, sessions_dir};
pub use protocol::{
    ChatRequest, CompactRequest, CompactedEvent, CompleteRequest, ConfirmEvent, ConfirmReply,
    DEFAULT_HOST, DEFAULT_PORT, Delta, DeltaKind, Done, FinishReason, FrameError, Hello, HintEvent,
    IndexReport, IndexStatusRequest, MAX_FRAME_BYTES, Message, Opcode, PROTOCOL_VERSION,
    PreparingEvent, ProjectIndexReport, ProjectIndexState, QuestionEvent, QueueEvent,
    ReindexRequest, RoundEvent, ServerError, Stop, ToolCallEvent, ToolOutputEvent, ToolResultEvent,
    Welcome, read_message, write_message,
};
pub use queue::{
    LeadSegment, find_breakpoint, has_segment, is_keep_segment, segments, should_auto_send,
    take_lead,
};
pub use request::{
    ChatMessage, ChatRole, ChatToolCall, attachment_note, build_chat_messages,
    canonical_tool_arguments,
};
pub use sessions::{
    SESSION_EXTENSION, SessionFile, SessionFolder, SessionNode, archive_session, delete_session,
    fork_session_path, list_sessions, move_session, new_session_draft_path, new_session_path,
    rename_session, session_relative_path,
};
pub use timing::{
    Timing, format_duration_ms, format_elapsed_ms, format_local, format_since_ms, format_utc,
    now_ms,
};
pub use tooling::{ToolSpec, definitions, init_shell, workspace_note};
pub use ui_state::{
    TEXT_WIDTH_DEFAULT, TEXT_WIDTH_MAX, TEXT_WIDTH_MIN, ThemePreference, UI_STATE_FILE, UiState,
    WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH, ZOOM_DEFAULT, ZOOM_MAX, ZOOM_MIN, load_ui_state,
    save_ui_state, ui_state_path,
};
pub use window::WindowStyle;
