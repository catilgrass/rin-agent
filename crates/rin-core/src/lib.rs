#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

pub mod auth;
pub mod document;
pub mod opening;
pub mod paths;
pub mod protocol;
pub mod queue;
pub mod request;

pub use auth::{TOKEN_FILE, load_or_create_token, read_token, token_path};
pub use document::{
    DocumentError, Element, ElementKind, ForkInfo, FrontMatter, InputLock, Permission, Session,
};
pub use opening::build_opening;
pub use paths::{config_dir, home_dir};
pub use protocol::{
    ChatRequest, DEFAULT_HOST, DEFAULT_PORT, Delta, DeltaKind, Done, FinishReason, FrameError,
    Hello, MAX_FRAME_BYTES, Message, Opcode, PROTOCOL_VERSION, ServerError, Stop, Welcome,
    read_message, write_message,
};
pub use queue::{LeadSegment, has_segment, take_lead};
pub use request::{ChatMessage, ChatRole, build_chat_messages};
