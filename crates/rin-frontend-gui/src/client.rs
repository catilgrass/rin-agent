//! Background connection to the Rin backend.

use std::io::BufReader;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::Duration;

use rin_core::{
    DeltaKind, FileStamp, FinishReason, Hello, IndexReport, IndexStatusRequest, Message,
    PROTOCOL_VERSION, Timing, ToolResultEvent, read_message, write_message,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);

/// Event delivered from a backend connection to the view.
pub enum BackendEvent {
    /// Incremental text for the active reply.
    Delta {
        stream_id: u32,
        kind: DeltaKind,
        text: String,
    },
    /// Tool call element.
    ToolCall {
        stream_id: u32,
        name: String,
        summary: String,
        arguments: String,
    },
    /// Tool result element.
    ToolResult {
        stream_id: u32,
        name: String,
        ok: bool,
        summary: String,
        output: String,
        /// File fingerprint after a file tool handled a file.
        file: Option<FileStamp>,
        /// Timing recorded for a terminal command result.
        timing: Option<Timing>,
    },
    /// Rendered output snapshot from a running tool.
    ToolOutput { stream_id: u32, text: String },
    /// Blocking question element.
    Question { stream_id: u32, body: String },
    /// Model round boundary.
    Round { stream_id: u32 },
    /// Notice that the model is composing a tool call.
    Preparing { stream_id: u32, tool: String },
    /// Input queue replacement.
    Queue { stream_id: u32, content: String },
    /// Blocking confirmation request.
    Confirm {
        stream_id: u32,
        id: u32,
        title: String,
        detail: String,
    },
    /// Context hint injected by the backend.
    Hint { stream_id: u32, body: String },
    /// Summary produced by backend auto-compaction.
    Compacted { stream_id: u32, summary: String },
    /// Stream completion.
    Done {
        stream_id: u32,
        finish: FinishReason,
    },
    /// Error reported by the backend.
    Error {
        stream_id: Option<u32>,
        message: String,
    },
    /// Connection ended before a terminal frame arrived.
    Closed { stream_id: u32, message: String },
}

impl BackendEvent {
    /// Builds a tool result event from a protocol frame.
    fn tool_result(stream_id: u32, result: ToolResultEvent) -> Self {
        Self::ToolResult {
            stream_id,
            name: result.name,
            ok: result.ok,
            summary: result.summary,
            output: result.output,
            file: result.file,
            timing: result.timing,
        }
    }

    /// Returns whether the connection reader stops after this event.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Done { .. } | Self::Error { .. } | Self::Closed { .. }
        )
    }
}

/// Connects to the backend and completes the handshake.
///
/// # Errors
///
/// Returns a message when the connection fails, the handshake token cannot be
/// read or the backend rejects the handshake.
pub fn connect(host: IpAddr, port: u16) -> Result<TcpStream, String> {
    let addr = SocketAddr::new(host, port);
    let socket = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .map_err(|error| format!("Cannot connect to backend at {addr}: {error}"))?;
    socket
        .set_nodelay(true)
        .map_err(|error| format!("Cannot configure backend connection: {error}"))?;
    socket
        .set_read_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(|error| format!("Cannot configure backend connection: {error}"))?;
    socket
        .set_write_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(|error| format!("Cannot configure backend connection: {error}"))?;
    let token = read_token()?;
    let mut writer = &socket;
    write_message(
        &mut writer,
        &Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token,
        }),
    )
    .map_err(|error| format!("Cannot write the backend handshake: {error}"))?;
    let mut reader = &socket;
    match read_message(&mut reader)
        .map_err(|error| format!("Cannot read the backend handshake: {error}"))?
    {
        Some(Message::Welcome(welcome)) => {
            if welcome.version != PROTOCOL_VERSION {
                return Err(format!(
                    "Backend protocol version {} does not match frontend {}",
                    welcome.version, PROTOCOL_VERSION
                ));
            }
        }
        Some(Message::Error(error)) => {
            return Err(format!(
                "Backend rejected the connection: {}",
                error.message
            ));
        }
        Some(_) => return Err("Backend sent an unexpected handshake frame".to_string()),
        None => return Err("Backend closed the connection during the handshake".to_string()),
    }
    socket
        .set_read_timeout(None)
        .map_err(|error| format!("Cannot configure backend connection: {error}"))?;
    socket
        .set_write_timeout(None)
        .map_err(|error| format!("Cannot configure backend connection: {error}"))?;
    Ok(socket)
}

/// Requests a project index snapshot from the backend.
///
/// # Errors
///
/// Returns a message when the backend cannot be reached, rejects the request,
/// or closes the connection before replying.
pub fn query_index_status(
    host: IpAddr,
    port: u16,
    projects: &[String],
) -> Result<IndexReport, String> {
    let mut socket = connect(host, port)?;
    let request = Message::IndexStatus(IndexStatusRequest {
        projects: projects.to_vec(),
    });
    write_message(&mut socket, &request)
        .map_err(|error| format!("Cannot request index status: {error}"))?;
    loop {
        match read_message(&mut socket) {
            Ok(Some(Message::IndexReport(report))) => return Ok(report),
            Ok(Some(Message::Error(error))) => return Err(error.message),
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err("Backend closed the connection before replying".to_string());
            }
            Err(error) => return Err(format!("Cannot read index status: {error}")),
        }
    }
}

/// Reads frames for one stream on a worker thread and forwards them as events.
pub fn spawn_reader(
    stream: TcpStream,
    stream_id: u32,
    events: async_channel::Sender<BackendEvent>,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        loop {
            let (event, terminal) = match read_message(&mut reader) {
                Ok(Some(message)) => match stream_event(stream_id, message) {
                    Some(event) => event,
                    None => continue,
                },
                Ok(None) => (
                    BackendEvent::Closed {
                        stream_id,
                        message: "Backend closed the connection before the stream finished"
                            .to_string(),
                    },
                    true,
                ),
                Err(error) => (
                    BackendEvent::Closed {
                        stream_id,
                        message: format!("Backend connection failed: {error}"),
                    },
                    true,
                ),
            };
            if events.send_blocking(event).is_err() || terminal {
                break;
            }
        }
    });
}

fn stream_event(stream_id: u32, message: Message) -> Option<(BackendEvent, bool)> {
    let event = match message {
        Message::Delta(delta) if delta.stream_id == stream_id => (
            BackendEvent::Delta {
                stream_id,
                kind: delta.kind,
                text: delta.text,
            },
            false,
        ),
        Message::ToolCall(call) if call.stream_id == stream_id => (
            BackendEvent::ToolCall {
                stream_id,
                name: call.name,
                summary: call.summary,
                arguments: call.arguments,
            },
            false,
        ),
        Message::ToolResult(result) if result.stream_id == stream_id => {
            (BackendEvent::tool_result(stream_id, result), false)
        }
        Message::ToolOutput(output) if output.stream_id == stream_id => (
            BackendEvent::ToolOutput {
                stream_id,
                text: output.text,
            },
            false,
        ),
        Message::Question(question) if question.stream_id == stream_id => (
            BackendEvent::Question {
                stream_id,
                body: question.body,
            },
            false,
        ),
        Message::Round(round) if round.stream_id == stream_id => {
            (BackendEvent::Round { stream_id }, false)
        }
        Message::Preparing(preparing) if preparing.stream_id == stream_id => (
            BackendEvent::Preparing {
                stream_id,
                tool: preparing.tool,
            },
            false,
        ),
        Message::Queue(queue) if queue.stream_id == stream_id => (
            BackendEvent::Queue {
                stream_id,
                content: queue.content,
            },
            false,
        ),
        Message::Confirm(confirm) if confirm.stream_id == stream_id => (
            BackendEvent::Confirm {
                stream_id,
                id: confirm.id,
                title: confirm.title,
                detail: confirm.detail,
            },
            false,
        ),
        Message::Hint(hint) if hint.stream_id == stream_id => (
            BackendEvent::Hint {
                stream_id,
                body: hint.body,
            },
            false,
        ),
        Message::Compacted(compacted) if compacted.stream_id == stream_id => (
            BackendEvent::Compacted {
                stream_id,
                summary: compacted.summary,
            },
            false,
        ),
        Message::Done(done) if done.stream_id == stream_id => (
            BackendEvent::Done {
                stream_id,
                finish: done.finish,
            },
            true,
        ),
        Message::Error(error)
            if error.stream_id.is_none() || error.stream_id == Some(stream_id) =>
        {
            (
                BackendEvent::Error {
                    stream_id: Some(stream_id),
                    message: error.message,
                },
                true,
            )
        }
        _ => return None,
    };
    Some(event)
}

fn read_token() -> Result<Option<String>, String> {
    rin_core::read_token().map_err(|error| {
        rin_core::token_path().map_or_else(
            || format!("Cannot read backend token: {error}"),
            |path| format!("Cannot read backend token at `{}`: {error}", path.display()),
        )
    })
}
