//! Persistent connection to the Rin backend.
//!
//! The terminal frontend uses the same loopback protocol as the GUI so both
//! interfaces can attach to any backend. Reconnect behavior lives here because
//! the backend may still be starting when the frontend opens.

use std::collections::BTreeMap;
use std::io::BufReader;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use rin_core::{
    Command, CommandBody, EventBody, Hello, Message, PROTOCOL_VERSION, Snapshot, read_message,
    write_message,
};

/// Time allowed for opening the loopback socket.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// Time allowed for the handshake so a stalled peer cannot block startup.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
/// Delay between reconnect attempts after a lost connection.
const RECONNECT_DELAY: Duration = Duration::from_millis(500);
/// Initial snapshot attempts while a sibling backend thread binds its port.
const SNAPSHOT_ATTEMPTS: usize = 30;
/// Delay between initial snapshot attempts.
const SNAPSHOT_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Event delivered on the persistent backend connection.
pub enum ConnectionEvent {
    /// One server event frame.
    Event(EventBody),
    /// The connection closed or failed and a reconnect follows.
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
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let stream = writer
            .as_mut()
            .ok_or_else(|| "Not connected to the backend yet".to_string())?;
        write_message(stream, &message)
            .map_err(|error| format!("Cannot send backend command: {error}"))?;
        drop(writer);
        Ok(id)
    }

    /// Opens the persistent event connection and reconnects after a drop.
    pub fn spawn_events(&self, host: IpAddr, port: u16, events: mpsc::Sender<ConnectionEvent>) {
        let client = self.clone();
        std::thread::spawn(move || {
            let mut last_error: Option<String> = None;
            loop {
                match connect(host, port) {
                    Ok(stream) => {
                        last_error = None;
                        match stream.try_clone() {
                            Ok(writer) => {
                                *client.writer.lock().unwrap_or_else(PoisonError::into_inner) =
                                    Some(writer);
                            }
                            Err(error) => {
                                if events
                                    .send(ConnectionEvent::Closed(format!(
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
                        *client.writer.lock().unwrap_or_else(PoisonError::into_inner) = None;
                        if events.send(ConnectionEvent::Closed(message)).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        if last_error.as_deref() != Some(error.as_str()) {
                            if events.send(ConnectionEvent::Closed(error.clone())).is_err() {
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

/// Reads event frames until the peer closes or fails.
fn read_connection_events(stream: TcpStream, events: &mpsc::Sender<ConnectionEvent>) -> String {
    let mut reader = BufReader::new(stream);
    loop {
        match read_message(&mut reader) {
            Ok(Some(Message::Event(event))) => {
                if events.send(ConnectionEvent::Event(event)).is_err() {
                    return "Event receiver closed".to_string();
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => return "Backend closed the event connection".to_string(),
            Err(error) => return format!("Backend event connection failed: {error}"),
        }
    }
}

/// Connects to the backend and finishes the version handshake.
///
/// # Errors
///
/// Returns a message when the socket, token file, handshake write or welcome
/// frame fails.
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

/// Fetches the initial state snapshot while a local backend finishes starting.
///
/// # Errors
///
/// Returns a message when every attempt fails or the backend closes before a
/// snapshot arrives.
pub fn fetch_snapshot(host: IpAddr, port: u16) -> Result<Snapshot, String> {
    let mut last_error = "Cannot connect to backend".to_string();
    for _ in 0..SNAPSHOT_ATTEMPTS {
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
        std::thread::sleep(SNAPSHOT_RETRY_DELAY);
    }
    Err(last_error)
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
            status: BTreeMap::default(),
            internal: Vec::new(),
        },
        pinned_dirs: Vec::new(),
        skills: Vec::new(),
        pending_attachments: Vec::new(),
        runtime: rin_core::RuntimeView::default(),
        usage: rin_core::UsageView::default(),
    }
}

/// Reads the handshake token file when token authentication is enabled.
fn read_token() -> Result<Option<String>, String> {
    rin_core::read_token().map_err(|error| {
        rin_core::token_path().map_or_else(
            || format!("Cannot read backend token: {error}"),
            |path| format!("Cannot read backend token at `{}`: {error}", path.display()),
        )
    })
}
