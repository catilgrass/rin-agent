//! TCP listener: handshake, request dispatch and streamed frames.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{self, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rin_core::{
    ChatRequest, CompactRequest, CompactedEvent, CompleteRequest, ConfirmEvent, ConfirmReply,
    Delta, DeltaKind, Done, FileStamp, FinishReason, FrameError, HintEvent, Message,
    PROTOCOL_VERSION, PreparingEvent, QuestionEvent, QueueEvent, RoundEvent, ServerError, Stop,
    Timing, ToolCallEvent, ToolOutputEvent, ToolResultEvent, Welcome, read_message, write_message,
};

use crate::ServerConfig;
use crate::agent::{self, RunOutcome, StreamControl};
use crate::index;
use crate::tools::{Decision, Emitter};

/// Timeout for the handshake and for writing to a client that stops reading.
const IO_TIMEOUT: Duration = Duration::from_secs(10);

type ActiveStreams = Arc<Mutex<HashMap<u32, Arc<StreamControl>>>>;

enum Handshake {
    Accepted,
    Rejected,
}

pub fn serve(config: &ServerConfig) -> io::Result<()> {
    rin_core::tooling::init_shell();
    let token = if config.token_auth {
        Some(rin_core::load_or_create_token().map_err(io::Error::other)?)
    } else {
        None
    };
    let token = Arc::new(token);
    let listener = TcpListener::bind((config.host, config.port))?;
    eprintln!("rin: backend listening on {}", listener.local_addr()?);
    for incoming in listener.incoming() {
        let stream = incoming?;
        let token = Arc::clone(&token);
        std::thread::spawn(move || {
            if let Err(error) = handle_connection(stream, token.as_ref().as_deref()) {
                eprintln!("rin: backend connection failed: {error}");
            }
        });
    }
    Ok(())
}

fn handle_connection(stream: TcpStream, expected_token: Option<&str>) -> io::Result<()> {
    handle_connection_with_timeout(stream, expected_token, IO_TIMEOUT)
}

fn handle_connection_with_timeout(
    stream: TcpStream,
    expected_token: Option<&str>,
    io_timeout: Duration,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(io_timeout))?;
    stream.set_write_timeout(Some(io_timeout))?;
    let mut reader = stream.try_clone()?;
    let writer = Arc::new(Mutex::new(stream));
    match handshake(&mut reader, &writer, expected_token)? {
        Handshake::Accepted => {}
        Handshake::Rejected => return Ok(()),
    }
    // A cloned socket keeps its own read timeout on Windows, so clear the handle the loop
    // reads from rather than the writer clone.
    reader.set_read_timeout(None)?;

    let active: ActiveStreams = Arc::new(Mutex::new(HashMap::new()));
    let mut reader = BufReader::new(reader);
    loop {
        match read_message(&mut reader) {
            Ok(Some(Message::Chat(request))) => start_stream(request, &writer, &active),
            Ok(Some(Message::Compact(request))) => start_compact(request, &writer, &active),
            Ok(Some(Message::Complete(request))) => start_complete(request, &writer, &active),
            Ok(Some(Message::Stop(stop))) => cancel_stream(&stop, &active),
            Ok(Some(Message::ConfirmReply(reply))) => reply_confirm(&reply, &active),
            Ok(Some(Message::Reindex(request))) => index::rebuild(&request.projects),
            Ok(Some(Message::IndexStatus(request))) => {
                let report = index::status(&request.projects);
                if let Err(error) = send(&writer, &Message::IndexReport(report)) {
                    eprintln!("rin: backend send failed: {error}");
                    break;
                }
            }
            Ok(Some(Message::Hello(_))) => {
                if let Err(error) = send_error(&writer, None, "connection is already authenticated")
                {
                    eprintln!("rin: backend send failed: {error}");
                    break;
                }
            }
            Ok(Some(_)) => {
                if let Err(error) = send_error(&writer, None, "client sent a server frame") {
                    eprintln!("rin: backend send failed: {error}");
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                eprintln!("rin: backend connection read failed: {error}");
                break;
            }
        }
    }
    cancel_all(&active);
    Ok(())
}

fn handshake(
    reader: &mut TcpStream,
    writer: &Arc<Mutex<TcpStream>>,
    expected_token: Option<&str>,
) -> io::Result<Handshake> {
    let hello = match read_message(reader) {
        Ok(Some(Message::Hello(hello))) => hello,
        Ok(Some(_)) => {
            send_error(writer, None, "expected a `Hello` handshake frame")?;
            return Ok(Handshake::Rejected);
        }
        Ok(None) => return Ok(Handshake::Rejected),
        Err(error) => return Err(io::Error::other(error)),
    };
    if hello.version != PROTOCOL_VERSION {
        let message = format!(
            "protocol version {} is not supported; backend speaks {}",
            hello.version, PROTOCOL_VERSION
        );
        send_error(writer, None, &message)?;
        return Ok(Handshake::Rejected);
    }
    if let Some(expected) = expected_token
        && hello.token.as_deref() != Some(expected)
    {
        send_error(
            writer,
            None,
            "authentication failed: missing or mismatched token",
        )?;
        return Ok(Handshake::Rejected);
    }
    send(
        writer,
        &Message::Welcome(Welcome {
            version: PROTOCOL_VERSION,
        }),
    )?;
    Ok(Handshake::Accepted)
}

fn register_stream(
    stream_id: u32,
    writer: &Arc<Mutex<TcpStream>>,
    active: &ActiveStreams,
) -> Option<Arc<StreamControl>> {
    let control = Arc::new(StreamControl::new());
    let duplicate = {
        let mut map = lock(active);
        if let Entry::Vacant(slot) = map.entry(stream_id) {
            slot.insert(Arc::clone(&control));
            false
        } else {
            true
        }
    };
    if duplicate {
        let message = format!("stream `{stream_id}` is already active");
        if let Err(error) = send_error(writer, Some(stream_id), &message) {
            eprintln!("rin: backend send failed: {error}");
        }
        return None;
    }
    Some(control)
}

fn start_stream(request: ChatRequest, writer: &Arc<Mutex<TcpStream>>, active: &ActiveStreams) {
    let stream_id = request.stream_id;
    let Some(control) = register_stream(stream_id, writer, active) else {
        return;
    };
    let writer = Arc::clone(writer);
    let active = Arc::clone(active);
    std::thread::spawn(move || run_stream(stream_id, &request, &writer, &control, &active));
}

fn start_complete(
    request: CompleteRequest,
    writer: &Arc<Mutex<TcpStream>>,
    active: &ActiveStreams,
) {
    let stream_id = request.stream_id;
    let Some(control) = register_stream(stream_id, writer, active) else {
        return;
    };
    let writer = Arc::clone(writer);
    let active = Arc::clone(active);
    std::thread::spawn(move || run_complete(stream_id, &request, &writer, &control, &active));
}

fn start_compact(request: CompactRequest, writer: &Arc<Mutex<TcpStream>>, active: &ActiveStreams) {
    let stream_id = request.stream_id;
    let Some(control) = register_stream(stream_id, writer, active) else {
        return;
    };
    let writer = Arc::clone(writer);
    let active = Arc::clone(active);
    std::thread::spawn(move || run_compact(stream_id, &request, &writer, &control, &active));
}

fn run_stream(
    stream_id: u32,
    request: &ChatRequest,
    writer: &Arc<Mutex<TcpStream>>,
    control: &Arc<StreamControl>,
    active: &ActiveStreams,
) {
    let mut sink = StreamSink {
        writer: Arc::clone(writer),
        stream_id,
        control: Arc::clone(control),
    };
    finish_stream(
        stream_id,
        agent::run(request, control, &mut sink),
        writer,
        active,
    );
}

fn run_complete(
    stream_id: u32,
    request: &CompleteRequest,
    writer: &Arc<Mutex<TcpStream>>,
    control: &Arc<StreamControl>,
    active: &ActiveStreams,
) {
    let mut sink = StreamSink {
        writer: Arc::clone(writer),
        stream_id,
        control: Arc::clone(control),
    };
    finish_stream(
        stream_id,
        agent::complete(request, control, &mut sink),
        writer,
        active,
    );
}

fn run_compact(
    stream_id: u32,
    request: &CompactRequest,
    writer: &Arc<Mutex<TcpStream>>,
    control: &Arc<StreamControl>,
    active: &ActiveStreams,
) {
    let mut sink = StreamSink {
        writer: Arc::clone(writer),
        stream_id,
        control: Arc::clone(control),
    };
    finish_stream(
        stream_id,
        agent::compact(request, control, &mut sink),
        writer,
        active,
    );
}

fn finish_message(stream_id: u32, result: Result<RunOutcome, String>) -> Message {
    match result {
        Ok(RunOutcome::Done) => Message::Done(Done {
            stream_id,
            finish: FinishReason::Done,
        }),
        Ok(RunOutcome::NeedsDiscussed) => Message::Done(Done {
            stream_id,
            finish: FinishReason::NeedsDiscussed,
        }),
        Ok(RunOutcome::Stopped) => Message::Done(Done {
            stream_id,
            finish: FinishReason::UnexpectedTermination,
        }),
        Err(message) => Message::Error(ServerError {
            stream_id: Some(stream_id),
            message,
        }),
    }
}

fn finish_stream(
    stream_id: u32,
    result: Result<RunOutcome, String>,
    writer: &Arc<Mutex<TcpStream>>,
    active: &ActiveStreams,
) {
    let message = finish_message(stream_id, result);
    if let Err(error) = send(writer, &message) {
        eprintln!("rin: backend send failed: {error}");
    }
    lock(active).remove(&stream_id);
}

struct StreamSink {
    writer: Arc<Mutex<TcpStream>>,
    stream_id: u32,
    control: Arc<StreamControl>,
}

impl StreamSink {
    fn send(&self, message: &Message) -> Result<(), String> {
        send(&self.writer, message).map_err(|error| format!("connection write failed: {error}"))
    }
}

impl Emitter for StreamSink {
    fn delta(&mut self, kind: DeltaKind, text: &str) -> Result<(), String> {
        self.send(&Message::Delta(Delta {
            stream_id: self.stream_id,
            kind,
            text: text.to_string(),
        }))
    }

    fn tool_call(&mut self, name: &str, summary: &str, arguments: &str) -> Result<(), String> {
        self.send(&Message::ToolCall(ToolCallEvent {
            stream_id: self.stream_id,
            name: name.to_string(),
            summary: summary.to_string(),
            arguments: arguments.to_string(),
        }))
    }

    fn tool_result(
        &mut self,
        name: &str,
        ok: bool,
        summary: &str,
        output: &str,
        file: Option<&FileStamp>,
        timing: Option<Timing>,
    ) -> Result<(), String> {
        self.send(&Message::ToolResult(ToolResultEvent {
            stream_id: self.stream_id,
            name: name.to_string(),
            ok,
            summary: summary.to_string(),
            output: output.to_string(),
            file: file.cloned(),
            timing,
        }))
    }

    fn tool_output(&mut self, text: &str) -> Result<(), String> {
        self.send(&Message::ToolOutput(ToolOutputEvent {
            stream_id: self.stream_id,
            text: text.to_string(),
        }))
    }

    fn hint(&mut self, body: &str) -> Result<(), String> {
        self.send(&Message::Hint(HintEvent {
            stream_id: self.stream_id,
            body: body.to_string(),
        }))
    }

    fn compacted(&mut self, summary: &str) -> Result<(), String> {
        self.send(&Message::Compacted(CompactedEvent {
            stream_id: self.stream_id,
            summary: summary.to_string(),
        }))
    }

    fn question(&mut self, body: &str) -> Result<(), String> {
        self.send(&Message::Question(QuestionEvent {
            stream_id: self.stream_id,
            body: body.to_string(),
        }))
    }

    fn round(&mut self, index: u32) -> Result<(), String> {
        self.send(&Message::Round(RoundEvent {
            stream_id: self.stream_id,
            index,
        }))
    }

    fn preparing(&mut self, tool: &str) -> Result<(), String> {
        self.send(&Message::Preparing(PreparingEvent {
            stream_id: self.stream_id,
            tool: tool.to_string(),
        }))
    }

    fn queue(&mut self, content: &str) -> Result<(), String> {
        self.send(&Message::Queue(QueueEvent {
            stream_id: self.stream_id,
            content: content.to_string(),
        }))
    }

    fn confirm(&mut self, title: &str, detail: &str) -> Result<Decision, String> {
        let id = self.control.begin_confirm();
        self.send(&Message::Confirm(ConfirmEvent {
            stream_id: self.stream_id,
            id,
            title: title.to_string(),
            detail: detail.to_string(),
        }))?;
        match self.control.wait_confirm(id) {
            Some(true) => Ok(Decision::Allow),
            Some(false) => Ok(Decision::Deny),
            None => Ok(Decision::Cancelled),
        }
    }
}

fn send(writer: &Arc<Mutex<TcpStream>>, message: &Message) -> io::Result<()> {
    let mut stream = lock(writer);
    write_message(&mut *stream, message).map_err(|error| match error {
        FrameError::Io(error) => error,
        other => io::Error::other(other),
    })
}

fn send_error(
    writer: &Arc<Mutex<TcpStream>>,
    stream_id: Option<u32>,
    message: &str,
) -> io::Result<()> {
    send(
        writer,
        &Message::Error(ServerError {
            stream_id,
            message: message.to_string(),
        }),
    )
}

fn cancel_stream(stop: &Stop, active: &ActiveStreams) {
    let control = lock(active).get(&stop.stream_id).cloned();
    if let Some(control) = control {
        control.cancel();
    }
}

fn reply_confirm(reply: &ConfirmReply, active: &ActiveStreams) {
    let control = lock(active).get(&reply.stream_id).cloned();
    if let Some(control) = control
        && !control.reply_confirm(reply.id, reply.allow)
    {
        eprintln!(
            "rin: confirmation {} for stream {} was not pending",
            reply.id, reply.stream_id
        );
    }
}

fn cancel_all(active: &ActiveStreams) {
    let controls: Vec<Arc<StreamControl>> = lock(active).values().cloned().collect();
    for control in controls {
        control.cancel();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::{finish_message, handle_connection, handle_connection_with_timeout};
    use crate::agent::RunOutcome;
    use rin_core::{
        Done, FinishReason, Hello, IndexStatusRequest, Message, PROTOCOL_VERSION,
        ProjectIndexState, read_message, write_message,
    };
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;

    fn handshake_reply(
        token: Option<&'static str>,
        expected: Option<&'static str>,
    ) -> Option<Message> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            handle_connection(stream, expected).expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        client
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("sets write timeout");
        let hello = Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token: token.map(str::to_string),
        });
        write_message(&mut client, &hello).expect("writes the hello frame");
        let reply = read_message(&mut client).expect("reads the reply frame");
        drop(client);
        server.join().expect("joins the server thread");
        reply
    }

    #[test]
    fn maps_run_outcomes_to_finish_statuses() {
        let done = |outcome, finish| {
            matches!(
                finish_message(1, Ok(outcome)),
                Message::Done(Done {
                    stream_id: 1,
                    finish: actual,
                }) if actual == finish
            )
        };
        assert!(done(RunOutcome::Done, FinishReason::Done));
        assert!(done(
            RunOutcome::NeedsDiscussed,
            FinishReason::NeedsDiscussed
        ));
        assert!(done(
            RunOutcome::Stopped,
            FinishReason::UnexpectedTermination
        ));
        assert!(matches!(
            finish_message(1, Err("failed".to_string())),
            Message::Error(error) if error.stream_id == Some(1)
        ));
    }

    #[test]
    fn answers_index_status_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            handle_connection(stream, None).expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        client
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("sets write timeout");
        let hello = Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token: None,
        });
        write_message(&mut client, &hello).expect("writes the hello frame");
        let welcome = read_message(&mut client).expect("reads the reply frame");
        assert!(matches!(welcome, Some(Message::Welcome(_))));
        let request = Message::IndexStatus(IndexStatusRequest {
            projects: vec!["ssh://example/project".to_string()],
        });
        write_message(&mut client, &request).expect("writes the index request");
        let reply = read_message(&mut client).expect("reads the index report");
        assert!(matches!(
            reply,
            Some(Message::IndexReport(report))
                if report.projects.len() == 1
                    && report.projects[0].state == ProjectIndexState::Remote
        ));
        drop(client);
        server.join().expect("joins the server thread");
    }

    #[test]
    fn accepts_the_matching_token() {
        let reply = handshake_reply(Some("secret"), Some("secret"));
        assert!(
            matches!(reply, Some(Message::Welcome(welcome)) if welcome.version == PROTOCOL_VERSION)
        );
    }

    #[test]
    fn rejects_a_missing_or_wrong_token() {
        let reply = handshake_reply(None, Some("secret"));
        assert!(matches!(
            reply,
            Some(Message::Error(error))
                if error.stream_id.is_none()
                    && error.message.contains("authentication failed")
        ));
        let reply = handshake_reply(Some("wrong"), Some("secret"));
        assert!(
            matches!(reply, Some(Message::Error(error)) if error.message.contains("authentication failed"))
        );
    }

    #[test]
    fn skips_the_token_when_auth_is_disabled() {
        let reply = handshake_reply(None, None);
        assert!(matches!(reply, Some(Message::Welcome(_))));
    }

    #[test]
    fn keeps_an_idle_connection_open_past_the_io_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            handle_connection_with_timeout(stream, None, Duration::from_millis(100))
                .expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        client
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("sets write timeout");
        let hello = Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token: None,
        });
        write_message(&mut client, &hello).expect("writes the hello frame");
        assert!(matches!(
            read_message(&mut client).expect("reads the welcome"),
            Some(Message::Welcome(_))
        ));
        thread::sleep(Duration::from_millis(300));
        write_message(&mut client, &hello).expect("writes the second hello frame");
        let reply = read_message(&mut client).expect("reads the error frame");
        assert!(
            matches!(reply, Some(Message::Error(error)) if error.message.contains("already authenticated"))
        );
        drop(client);
        server.join().expect("joins the server thread");
    }
}
