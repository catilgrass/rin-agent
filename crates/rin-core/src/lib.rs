#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

pub mod document;
pub mod opening;
pub mod protocol;
pub mod queue;
pub mod request;

pub use document::{
    DocumentError, Element, ElementKind, ForkInfo, FrontMatter, InputLock, Permission, Session,
};
pub use opening::build_opening;
pub use protocol::{
    ChatRequest, DEFAULT_HOST, DEFAULT_PORT, Delta, Done, FinishReason, FrameError, Hello,
    MAX_FRAME_BYTES, Message, Opcode, PROTOCOL_VERSION, ServerError, Stop, Welcome, read_message,
    write_message,
};
pub use queue::{LeadSegment, has_segment, take_lead};
pub use request::{ChatMessage, ChatRole, build_chat_messages};
