//! Persistent connection to the Rin backend.

use std::io::BufReader;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use std::time::Duration;

use rin_core::{
    Command, CommandBody, EventBody, Hello, Message, PROTOCOL_VERSION, Snapshot, read_message,
    write_message,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
const RECONNECT_DELAY: Duration = Duration::from_millis(500);

/// Event delivered on the persistent backend connection.
pub enum ConnectionEvent {
    /// One server event frame.
    Event(EventBody),
    /// The connection closed or failed; a reconnect follows.
    Closed(String),
}

/// Sends commands on the persistent backend connection.
#[derive(Clone, Default)]
pub struct BackendClient {
    writer: Arc<Mutex<Option<TcpStream>>>,
    next_id: Arc<AtomicU32>,
}

impl BackendClient {
    /// Creates a disconnected client.
    #[must_use]
    pub fn new() -> Self {
        Self {
            writer: Arc::new(Mutex::new(None)),
            next_id: Arc::new(AtomicU32::new(1)),
        }
    }

    /// Sends one command over the active connection.
    ///
    /// # Errors
    ///
    /// Returns a message when the backend is not connected or the write fails.
    pub fn send(&self, body: CommandBody) -> Result<u32, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let message = Message::Command(Command { id, body });
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let stream = writer
            .as_mut()
            .ok_or_else(|| "Not connected to the backend yet".to_string())?;
        write_message(stream, &message)
            .map_err(|error| format!("Cannot send backend command: {error}"))?;
        drop(writer);
        Ok(id)
    }

    /// Opens the persistent event connection and reconnects after a drop.
    pub fn spawn_events(
        &self,
        host: IpAddr,
        port: u16,
        events: async_channel::Sender<ConnectionEvent>,
    ) {
        let client = self.clone();
        std::thread::spawn(move || {
            let mut last_error: Option<String> = None;
            loop {
                match connect(host, port) {
                    Ok(stream) => {
                        last_error = None;
                        match stream.try_clone() {
                            Ok(writer) => {
                                *client
                                    .writer
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                    Some(writer);
                            }
                            Err(error) => {
                                if events
                                    .send_blocking(ConnectionEvent::Closed(format!(
                                        "Cannot open backend writer: {error}"
                                    )))
                                    .is_err()
                                {
                                    return;
                                }
                                std::thread::sleep(RECONNECT_DELAY);
                                continue;
                            }
                        }
                        let message = read_connection_events(stream, &events);
                        *client
                            .writer
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                        if events
                            .send_blocking(ConnectionEvent::Closed(message))
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(error) => {
                        if last_error.as_deref() != Some(error.as_str()) {
                            if events
                                .send_blocking(ConnectionEvent::Closed(error.clone()))
                                .is_err()
                            {
                                return;
                            }
                            last_error = Some(error);
                        }
                    }
                }
                std::thread::sleep(RECONNECT_DELAY);
            }
        });
    }
}

fn read_connection_events(
    stream: TcpStream,
    events: &async_channel::Sender<ConnectionEvent>,
) -> String {
    let mut reader = BufReader::new(stream);
    loop {
        match read_message(&mut reader) {
            Ok(Some(Message::Event(event))) => {
                if events.send_blocking(ConnectionEvent::Event(event)).is_err() {
                    return "Event receiver closed".to_string();
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => return "Backend closed the event connection".to_string(),
            Err(error) => return format!("Backend event connection failed: {error}"),
        }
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
        Some(Message::Event(EventBody::Error { message, .. })) => {
            return Err(format!("Backend rejected the connection: {message}"));
        }
        Some(Message::Event(_)) => {
            return Err("Backend sent an unexpected handshake frame".to_string());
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

/// Fetches the initial state snapshot before the window opens.
///
/// # Errors
///
/// Returns a message when the backend cannot be reached or closes before the
/// snapshot arrives.
pub fn fetch_snapshot(host: IpAddr, port: u16) -> Result<Snapshot, String> {
    let mut last_error = "Cannot connect to backend".to_string();
    for _ in 0..30 {
        match connect(host, port) {
            Ok(socket) => {
                let mut reader = BufReader::new(socket);
                loop {
                    match read_message(&mut reader) {
                        Ok(Some(Message::Event(EventBody::Snapshot(snapshot)))) => {
                            return Ok(*snapshot);
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            last_error = "Backend closed before sending a snapshot".to_string();
                            break;
                        }
                        Err(error) => {
                            last_error = format!("Cannot read backend snapshot: {error}");
                            break;
                        }
                    }
                }
            }
            Err(error) => last_error = error,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(last_error)
}

/// Selects a session on a short-lived connection and waits for its acknowledgement.
///
/// # Errors
///
/// Returns a message when the backend cannot be reached, rejects the command or
/// does not acknowledge it before the timeout.
pub fn select_session(host: IpAddr, port: u16, path: &Path) -> Result<(), String> {
    let mut socket = connect(host, port)?;
    socket
        .set_read_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(|error| format!("Cannot configure backend connection: {error}"))?;
    let reader_socket = socket
        .try_clone()
        .map_err(|error| format!("Cannot open backend reader: {error}"))?;
    let mut reader = BufReader::new(reader_socket);
    loop {
        match read_message(&mut reader) {
            Ok(Some(Message::Event(EventBody::Snapshot(_)))) => break,
            Ok(Some(_)) => {}
            Ok(None) => return Err("Backend closed before selecting the session".to_string()),
            Err(error) => return Err(format!("Cannot read backend snapshot: {error}")),
        }
    }
    let command = Message::Command(Command {
        id: 0,
        body: CommandBody::SelectSession {
            path: path.to_path_buf(),
        },
    });
    write_message(&mut socket, &command)
        .map_err(|error| format!("Cannot send session selection: {error}"))?;
    loop {
        match read_message(&mut reader) {
            Ok(Some(Message::Event(EventBody::Ack { .. }))) => return Ok(()),
            Ok(Some(Message::Event(EventBody::Error { message, .. }))) => return Err(message),
            Ok(Some(_)) => {}
            Ok(None) => return Err("Backend closed while selecting the session".to_string()),
            Err(error) => return Err(format!("Cannot read session selection response: {error}")),
        }
    }
}

/// Builds an empty snapshot used when the backend is unreachable at startup.
#[must_use]
pub fn empty_snapshot() -> Snapshot {
    let config = rin_core::ModelsConfig::default();
    Snapshot {
        session_path: None,
        sessions_root: None,
        session: rin_core::Session::default(),
        tree: Vec::new(),
        models: rin_core::ModelsView {
            selection: rin_core::current_selection(&config),
            config,
            error: None,
        },
        mcp: rin_core::McpView {
            configs: Vec::new(),
            status: std::collections::BTreeMap::default(),
            internal: Vec::new(),
        },
        pinned_dirs: Vec::new(),
        skills: Vec::new(),
        pending_attachments: Vec::new(),
        runtime: rin_core::RuntimeView::default(),
        usage: rin_core::UsageView::default(),
    }
}

fn read_token() -> Result<Option<String>, String> {
    rin_core::read_token().map_err(|error| {
        rin_core::token_path().map_or_else(
            || format!("Cannot read backend token: {error}"),
            |path| format!("Cannot read backend token at `{}`: {error}", path.display()),
        )
    })
}
