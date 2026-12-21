//! TCP listener: handshake, request dispatch and streamed frames.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{self, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rin_core::{
    ChatRequest, Delta, DeltaKind, Done, FinishReason, FrameError, Message, PROTOCOL_VERSION,
    ServerError, Stop, Welcome, read_message, write_message,
};

use crate::ServerConfig;
use crate::provider::{self, Event, Outcome};

/// Timeout for the handshake and for writing to a client that stops reading.
const IO_TIMEOUT: Duration = Duration::from_secs(10);

type ActiveStreams = Arc<Mutex<HashMap<u32, Arc<AtomicBool>>>>;

enum Handshake {
    Accepted,
    Rejected,
}

pub fn serve(config: &ServerConfig) -> io::Result<()> {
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
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut reader = stream.try_clone()?;
    let writer = Arc::new(Mutex::new(stream));
    match handshake(&mut reader, &writer, expected_token)? {
        Handshake::Accepted => {}
        Handshake::Rejected => return Ok(()),
    }
    lock(&writer).set_read_timeout(None)?;

    let active: ActiveStreams = Arc::new(Mutex::new(HashMap::new()));
    let mut reader = BufReader::new(reader);
    loop {
        match read_message(&mut reader) {
            Ok(Some(Message::Chat(request))) => start_stream(request, &writer, &active),
            Ok(Some(Message::Stop(stop))) => cancel_stream(&stop, &active),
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

fn start_stream(request: ChatRequest, writer: &Arc<Mutex<TcpStream>>, active: &ActiveStreams) {
    let stream_id = request.stream_id;
    let cancel = Arc::new(AtomicBool::new(false));
    let duplicate = {
        let mut map = lock(active);
        if let Entry::Vacant(slot) = map.entry(stream_id) {
            slot.insert(Arc::clone(&cancel));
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
        return;
    }
    let writer = Arc::clone(writer);
    let active = Arc::clone(active);
    std::thread::spawn(move || run_stream(stream_id, &request, &writer, &active, &cancel));
}

fn run_stream(
    stream_id: u32,
    request: &ChatRequest,
    writer: &Arc<Mutex<TcpStream>>,
    active: &ActiveStreams,
    cancel: &Arc<AtomicBool>,
) {
    let mut emit = |event: Event| send_delta(writer, stream_id, event);
    let result = provider::stream_chat(request, cancel, &mut emit);
    let message = match result {
        Ok(Outcome::Done(finish)) => Message::Done(Done { stream_id, finish }),
        Ok(Outcome::Stopped) => Message::Done(Done {
            stream_id,
            finish: FinishReason::Stopped,
        }),
        Err(message) => Message::Error(ServerError {
            stream_id: Some(stream_id),
            message,
        }),
    };
    if let Err(error) = send(writer, &message) {
        eprintln!("rin: backend send failed: {error}");
    }
    lock(active).remove(&stream_id);
}

fn send_delta(writer: &Arc<Mutex<TcpStream>>, stream_id: u32, event: Event) -> Result<(), String> {
    let (kind, text) = match event {
        Event::Text(text) => (DeltaKind::Text, text),
        Event::Thinking(text) => (DeltaKind::Thinking, text),
    };
    send(
        writer,
        &Message::Delta(Delta {
            stream_id,
            kind,
            text,
        }),
    )
    .map_err(|error| format!("connection write failed: {error}"))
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
    let cancel = lock(active).get(&stop.stream_id).cloned();
    if let Some(cancel) = cancel {
        cancel.store(true, Ordering::Relaxed);
    }
}

fn cancel_all(active: &ActiveStreams) {
    let cancels: Vec<Arc<AtomicBool>> = lock(active).values().cloned().collect();
    for cancel in cancels {
        cancel.store(true, Ordering::Relaxed);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::handle_connection;
    use rin_core::{Hello, Message, PROTOCOL_VERSION, read_message, write_message};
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
}
