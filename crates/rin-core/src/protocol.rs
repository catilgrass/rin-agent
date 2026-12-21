//! Loopback wire protocol: LEB128-length frames with an opcode and postcard payload.

use crate::request::ChatMessage;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read, Write};

/// Protocol version carried in the handshake.
pub const PROTOCOL_VERSION: u16 = 2;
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

/// Why a stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// The model finished normally.
    Stop,
    /// The model hit its length limit.
    Length,
    /// The client cancelled the stream.
    Stopped,
}

/// Stream completion frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    /// Stream identifier.
    pub stream_id: u32,
    /// Why the stream ended.
    pub finish: FinishReason,
}

/// Error reported by the server for a connection or a stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerError {
    /// Stream identifier when the error belongs to one.
    pub stream_id: Option<u32>,
    /// Human-readable error text.
    pub message: String,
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
        ChatRequest, Delta, DeltaKind, Done, FinishReason, FrameError, Hello, MAX_FRAME_BYTES,
        Message, Opcode, PROTOCOL_VERSION, ServerError, Stop, Welcome, read_message, write_message,
    };
    use crate::request::{ChatMessage, ChatRole};
    use std::io::Cursor;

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
    fn round_trips_every_message() {
        round_trip(&Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token: Some("secret".to_string()),
        }));
        round_trip(&Message::Welcome(Welcome { version: 1 }));
        round_trip(&Message::Chat(ChatRequest {
            stream_id: 7,
            messages: vec![ChatMessage {
                role: ChatRole::User,
                text: "Hello".to_string(),
            }],
            model: Some("model".to_string()),
        }));
        round_trip(&Message::Stop(Stop { stream_id: 7 }));
        round_trip(&Message::Delta(Delta {
            stream_id: 7,
            kind: DeltaKind::Text,
            text: "Hi".to_string(),
        }));
        round_trip(&Message::Delta(Delta {
            stream_id: 7,
            kind: DeltaKind::Thinking,
            text: "Thinking".to_string(),
        }));
        round_trip(&Message::Done(Done {
            stream_id: 7,
            finish: FinishReason::Stop,
        }));
        round_trip(&Message::Error(ServerError {
            stream_id: Some(7),
            message: "failed".to_string(),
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
