//! TCP listener: handshake, command dispatch and event broadcast.

use std::collections::BTreeMap;
use std::io::{self, BufReader};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rin_core::{
    Command, CommandBody, EventBody, FrameError, McpStatus, Message, PROTOCOL_VERSION,
    SessionChange, Welcome, read_message, write_message,
};

use crate::ServerConfig;
use crate::install;
use crate::mcp;
use crate::models as model_store;
use crate::runtime;
use crate::state::AppState;
use crate::storage::attachments;
use crate::storage::browse;

/// Timeout for the handshake and for writing to a client that stops reading.
const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Shared backend state.
pub type SharedState = Arc<Mutex<AppState>>;

/// Connected frontend writers.
#[derive(Default)]
pub struct Connections {
    next_id: u64,
    writers: Vec<(u64, Arc<Mutex<TcpStream>>)>,
}

/// Shared connected frontend writers.
pub type SharedConnections = Arc<Mutex<Connections>>;

enum Handshake {
    Accepted,
    Rejected,
}

/// Runs the backend server until it stops.
///
/// # Errors
///
/// Returns an error when the listener cannot bind, the handshake token cannot
/// be prepared or the server fails while running.
pub fn serve(config: &ServerConfig) -> io::Result<()> {
    rin_core::tooling::init_shell();
    let token = if config.token_auth {
        Some(rin_core::load_or_create_token().map_err(io::Error::other)?)
    } else {
        None
    };
    let token = Arc::new(token);
    let state = Arc::new(Mutex::new(AppState::load()));
    let connections: SharedConnections = Arc::new(Mutex::new(Connections::default()));
    let listener = TcpListener::bind((config.host, config.port))?;
    eprintln!("rin: backend listening on {}", listener.local_addr()?);
    for incoming in listener.incoming() {
        let stream = incoming?;
        let token = Arc::clone(&token);
        let state = Arc::clone(&state);
        let connections = Arc::clone(&connections);
        std::thread::spawn(move || {
            if let Err(error) =
                handle_connection(stream, token.as_ref().as_deref(), &state, &connections)
            {
                eprintln!("rin: backend connection failed: {error}");
            }
        });
    }
    Ok(())
}

fn handle_connection(
    stream: TcpStream,
    expected_token: Option<&str>,
    state: &SharedState,
    connections: &SharedConnections,
) -> io::Result<()> {
    handle_connection_with_timeout(stream, expected_token, IO_TIMEOUT, state, connections)
}

fn handle_connection_with_timeout(
    stream: TcpStream,
    expected_token: Option<&str>,
    io_timeout: Duration,
    state: &SharedState,
    connections: &SharedConnections,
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
    reader.set_read_timeout(None)?;
    let connection_id = register_connection(connections, &writer);
    serve_connection(
        BufReader::new(reader),
        &writer,
        state,
        connections,
        connection_id,
    );
    unregister_connection(connections, connection_id);
    Ok(())
}

fn register_connection(connections: &SharedConnections, writer: &Arc<Mutex<TcpStream>>) -> u64 {
    let mut guard = lock(connections);
    guard.next_id = guard.next_id.wrapping_add(1);
    let id = guard.next_id;
    guard.writers.push((id, Arc::clone(writer)));
    id
}

fn unregister_connection(connections: &SharedConnections, id: u64) {
    lock(connections)
        .writers
        .retain(|(writer_id, _)| *writer_id != id);
}

pub fn broadcast(connections: &SharedConnections, message: &Message) {
    broadcast_except(connections, None, message);
}

fn broadcast_except(connections: &SharedConnections, except: Option<u64>, message: &Message) {
    let writers: Vec<Arc<Mutex<TcpStream>>> = lock(connections)
        .writers
        .iter()
        .filter(|(id, _)| Some(*id) != except)
        .map(|(_, writer)| Arc::clone(writer))
        .collect();
    for writer in writers {
        if let Err(error) = send(&writer, message) {
            eprintln!("rin: backend broadcast failed: {error}");
        }
    }
}

fn serve_connection(
    mut reader: BufReader<TcpStream>,
    writer: &Arc<Mutex<TcpStream>>,
    state: &SharedState,
    connections: &SharedConnections,
    connection_id: u64,
) {
    let snapshot = Message::Event(EventBody::Snapshot(Box::new(lock(state).snapshot())));
    if let Err(error) = send(writer, &snapshot) {
        eprintln!("rin: backend send failed: {error}");
        return;
    }
    loop {
        match read_message(&mut reader) {
            Ok(Some(Message::Command(command))) => {
                dispatch_command(command, writer, state, connections, connection_id);
            }
            Ok(Some(Message::Hello(_))) => {
                if let Err(error) = send_error(writer, "connection is already authenticated") {
                    eprintln!("rin: backend send failed: {error}");
                    break;
                }
            }
            Ok(Some(_)) => {
                if let Err(error) = send_error(writer, "client sent a server frame") {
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
}

pub fn respond_command(
    writer: &Arc<Mutex<TcpStream>>,
    connections: &SharedConnections,
    id: u32,
    result: Result<Vec<EventBody>, String>,
) {
    respond_command_except(writer, connections, id, result, None);
}

fn respond_command_except(
    writer: &Arc<Mutex<TcpStream>>,
    connections: &SharedConnections,
    id: u32,
    result: Result<Vec<EventBody>, String>,
    skip_input_echo_for: Option<u64>,
) {
    match result {
        Ok(events) => {
            for event in events {
                let message = Message::Event(event);
                if skip_input_echo_for.is_some()
                    && matches!(
                        &message,
                        Message::Event(EventBody::Session {
                            change: SessionChange::SetInput { .. },
                            ..
                        })
                    )
                {
                    broadcast_except(connections, skip_input_echo_for, &message);
                } else {
                    broadcast(connections, &message);
                }
            }
            if let Err(error) = send(writer, &Message::Event(EventBody::Ack { id })) {
                eprintln!("rin: backend send failed: {error}");
            }
        }
        Err(message) => {
            if let Err(error) = send(
                writer,
                &Message::Event(EventBody::Error {
                    id: Some(id),
                    message,
                }),
            ) {
                eprintln!("rin: backend send failed: {error}");
            }
        }
    }
}

/// Sends one picker listing or attachment preview to the requesting connection
/// only, because both are private to the window that asked for them.
fn spawn_unicast_command(
    id: u32,
    writer: &Arc<Mutex<TcpStream>>,
    state: &SharedState,
    body: CommandBody,
) {
    match body {
        CommandBody::ListDirectory { request, path } => {
            spawn_list_directory(id, writer, state, request, path);
        }
        CommandBody::RequestAttachmentPreview { request, path } => {
            spawn_attachment_preview(id, writer, state, request, path);
        }
        _ => {}
    }
}

/// Sends one attachment preview to the requesting connection only, because
/// previews are private to the window that asked for them.
fn spawn_attachment_preview(
    id: u32,
    writer: &Arc<Mutex<TcpStream>>,
    state: &SharedState,
    request: u32,
    path: String,
) {
    let writer = Arc::clone(writer);
    let state = Arc::clone(state);
    std::thread::spawn(move || {
        let storage = lock(&state).storage.clone();
        let result = attachments::preview_attachment(&storage, &path);
        let event = Message::Event(EventBody::AttachmentPreview {
            request,
            path,
            result,
        });
        if let Err(error) = send(&writer, &event) {
            eprintln!("rin: backend send failed: {error}");
        }
        if let Err(error) = send(&writer, &Message::Event(EventBody::Ack { id })) {
            eprintln!("rin: backend send failed: {error}");
        }
    });
}

fn spawn_command<F>(
    id: u32,
    writer: &Arc<Mutex<TcpStream>>,
    state: &SharedState,
    connections: &SharedConnections,
    task: F,
) where
    F: FnOnce(SharedState, SharedConnections) -> Result<Vec<EventBody>, String> + Send + 'static,
{
    let writer = Arc::clone(writer);
    let state = Arc::clone(state);
    let connections = Arc::clone(connections);
    std::thread::spawn(move || {
        let result = task(Arc::clone(&state), Arc::clone(&connections));
        respond_command(&writer, &connections, id, result);
    });
}

fn spawn_install(
    id: u32,
    writer: &Arc<Mutex<TcpStream>>,
    state: &SharedState,
    connections: &SharedConnections,
) {
    spawn_command(id, writer, state, connections, |_state, _| {
        Ok(vec![EventBody::InstallResult {
            result: install::install(),
        }])
    });
}

/// Answers one picker listing on the requesting connection only, because
/// listings are private to the window that asked for them.
fn spawn_list_directory(
    id: u32,
    writer: &Arc<Mutex<TcpStream>>,
    state: &SharedState,
    request: u32,
    path: Option<std::path::PathBuf>,
) {
    let writer = Arc::clone(writer);
    let state = Arc::clone(state);
    std::thread::spawn(move || {
        let home = lock(&state).storage.home().map(Path::to_path_buf);
        let result = browse::browse(home.as_deref(), path.as_deref());
        let event = Message::Event(EventBody::Directory { request, result });
        if let Err(error) = send(&writer, &event) {
            eprintln!("rin: backend send failed: {error}");
        }
        if let Err(error) = send(&writer, &Message::Event(EventBody::Ack { id })) {
            eprintln!("rin: backend send failed: {error}");
        }
    });
}

const fn is_runtime_command(body: &CommandBody) -> bool {
    matches!(
        body,
        CommandBody::Send
            | CommandBody::Continue
            | CommandBody::Stop
            | CommandBody::Retry
            | CommandBody::AddRetries
            | CommandBody::ConfirmReply { .. }
            | CommandBody::AnswerQuestion { .. }
            | CommandBody::CompactNow
            | CommandBody::ClearError
            | CommandBody::TerminalInput { .. }
            | CommandBody::TerminalResize { .. }
    )
}

fn dispatch_command(
    command: Command,
    writer: &Arc<Mutex<TcpStream>>,
    state: &SharedState,
    connections: &SharedConnections,
    connection_id: u64,
) {
    let Command { id, body } = command;
    if is_runtime_command(&body) {
        if let Some(outcome) = runtime::handle_command(body, state, connections) {
            let follow = outcome.follow_up;
            respond_command(writer, connections, id, outcome.result);
            if let Some(follow) = follow {
                runtime::spawn_follow_up(follow, state, connections);
            }
        }
        return;
    }
    match body {
        CommandBody::InstallRin => spawn_install(id, writer, state, connections),
        CommandBody::ProbeMcpStatus => spawn_command(id, writer, state, connections, |state, _| {
            let configs = lock(&state).mcp_configs.clone();
            let statuses: BTreeMap<String, McpStatus> = configs
                .iter()
                .map(|config| (config.name.clone(), mcp::probe_status(config)))
                .collect();
            Ok(lock(&state).apply_mcp_probe(statuses))
        }),
        CommandBody::StopMcpServer { name } => {
            spawn_command(id, writer, state, connections, move |state, _| {
                let storage = lock(&state).storage.clone();
                mcp::stop_server(&storage, &name)?;
                Ok(lock(&state).apply_mcp_status(&name, McpStatus::Stopped))
            });
        }
        CommandBody::AddMcpUsage { name } => {
            spawn_command(id, writer, state, connections, move |state, _| {
                let (projects, has_session, storage) = {
                    let state = lock(&state);
                    (
                        state.session.front.projects.clone(),
                        state.session_path.is_some(),
                        state.storage.clone(),
                    )
                };
                if !has_session {
                    return Err("Cannot determine the current session".to_string());
                }
                let body = mcp::usage_for_server(&storage, &name, &projects)?;
                lock(&state).apply_mcp_usage(&name, &body)
            });
        }
        CommandBody::CreateCustomProvider {
            name,
            protocol,
            base_url,
            api_key,
        } => {
            spawn_command(id, writer, state, connections, move |state, _| {
                let fetched = model_store::fetch_models(protocol, &base_url, api_key.as_deref())?;
                lock(&state).apply_custom_provider(name, protocol, base_url, api_key, fetched)
            });
        }
        CommandBody::RefreshCustomProvider { id: provider_id } => {
            spawn_command(id, writer, state, connections, move |state, _| {
                let provider = lock(&state).custom_provider(&provider_id)?;
                let fetched = model_store::fetch_models(
                    provider.protocol,
                    &provider.base_url,
                    provider.api_key.as_deref(),
                )?;
                lock(&state).apply_custom_refresh(&provider_id, fetched)
            });
        }
        CommandBody::SaveBuiltinProvider { provider, api_key } => {
            spawn_command(id, writer, state, connections, move |state, _| {
                let (protocol, base_url, request_key) =
                    lock(&state).prepare_builtin(&provider, api_key.clone())?;
                let fetched =
                    model_store::fetch_models(protocol, &base_url, request_key.as_deref())?;
                lock(&state).apply_builtin_models(&provider, api_key.as_ref(), fetched)
            });
        }
        CommandBody::SetQueue { text } => {
            let result = lock(state).apply(CommandBody::SetQueue { text });
            respond_command_except(writer, connections, id, result, Some(connection_id));
        }
        body @ (CommandBody::ListDirectory { .. }
        | CommandBody::RequestAttachmentPreview { .. }) => {
            spawn_unicast_command(id, writer, state, body);
        }
        body => {
            let result = lock(state).apply(body);
            respond_command(writer, connections, id, result);
        }
    }
}

fn handshake(
    reader: &mut TcpStream,
    writer: &Arc<Mutex<TcpStream>>,
    expected_token: Option<&str>,
) -> io::Result<Handshake> {
    let hello = match read_message(reader) {
        Ok(Some(Message::Hello(hello))) => hello,
        Ok(Some(_)) => {
            send_error(writer, "expected a `Hello` handshake frame")?;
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
        send_error(writer, &message)?;
        return Ok(Handshake::Rejected);
    }
    if let Some(expected) = expected_token
        && hello.token.as_deref() != Some(expected)
    {
        send_error(writer, "authentication failed: missing or mismatched token")?;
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

pub fn send(writer: &Arc<Mutex<TcpStream>>, message: &Message) -> io::Result<()> {
    let mut stream = lock(writer);
    write_message(&mut *stream, message).map_err(|error| match error {
        FrameError::Io(error) => error,
        other => io::Error::other(other),
    })
}

fn send_error(writer: &Arc<Mutex<TcpStream>>, message: &str) -> io::Result<()> {
    send(
        writer,
        &Message::Event(EventBody::Error {
            id: None,
            message: message.to_string(),
        }),
    )
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::{
        Connections, SharedConnections, SharedState, handle_connection,
        handle_connection_with_timeout,
    };
    use crate::state::AppState;
    use crate::storage::Storage;
    use rin_core::{
        Command, CommandBody, EventBody, Hello, McpConfig, Message, ModelSelection,
        PROTOCOL_VERSION, read_message, write_message,
    };
    use std::collections::BTreeMap;
    use std::fs;
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    fn shared() -> (SharedState, SharedConnections) {
        (
            Arc::new(Mutex::new(AppState::default())),
            Arc::new(Mutex::new(Connections::default())),
        )
    }

    fn handshake_reply(
        token: Option<&'static str>,
        expected: Option<&'static str>,
    ) -> Option<Message> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            let (state, connections) = shared();
            handle_connection(stream, expected, &state, &connections)
                .expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        client
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("sets write timeout");
        write_message(
            &mut client,
            &Message::Hello(Hello {
                version: PROTOCOL_VERSION,
                token: token.map(str::to_string),
            }),
        )
        .expect("writes the hello frame");
        let reply = read_message(&mut client).expect("reads the reply frame");
        drop(client);
        server.join().expect("joins the server thread");
        reply
    }

    #[test]
    fn sends_snapshot_and_answers_commands() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let (state, connections) = shared();
        state
            .lock()
            .expect("locks state")
            .session
            .push(rin_core::ElementKind::User, None, "hello");
        let server_state = Arc::clone(&state);
        let server_connections = Arc::clone(&connections);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            handle_connection(stream, None, &server_state, &server_connections)
                .expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        write_message(
            &mut client,
            &Message::Hello(Hello {
                version: PROTOCOL_VERSION,
                token: None,
            }),
        )
        .expect("writes hello");
        assert!(matches!(
            read_message(&mut client).expect("reads welcome"),
            Some(Message::Welcome(_))
        ));
        let snapshot = read_message(&mut client).expect("reads snapshot");
        assert!(matches!(
            snapshot,
            Some(Message::Event(EventBody::Snapshot(snapshot)))
                if snapshot.session.elements.len() == 1
        ));
        write_message(
            &mut client,
            &Message::Command(Command {
                id: 9,
                body: CommandBody::RefreshSnapshot,
            }),
        )
        .expect("writes command");
        let refreshed = read_message(&mut client).expect("reads refreshed snapshot");
        assert!(matches!(
            refreshed,
            Some(Message::Event(EventBody::Snapshot(_)))
        ));
        let mut acked = false;
        for _ in 0..4 {
            let frame = read_message(&mut client).expect("reads ack");
            if matches!(frame, Some(Message::Event(EventBody::Ack { id: 9 }))) {
                acked = true;
                break;
            }
        }
        assert!(acked);
        drop(client);
        server.join().expect("joins the server thread");
    }

    #[test]
    fn answers_command_errors_with_request_id() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            let (state, connections) = shared();
            handle_connection(stream, None, &state, &connections).expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        write_message(
            &mut client,
            &Message::Hello(Hello {
                version: PROTOCOL_VERSION,
                token: None,
            }),
        )
        .expect("writes hello");
        let _ = read_message(&mut client);
        let _ = read_message(&mut client);
        write_message(
            &mut client,
            &Message::Command(Command {
                id: 7,
                body: CommandBody::DeleteElement { index: 0 },
            }),
        )
        .expect("writes command");
        let reply = read_message(&mut client).expect("reads error");
        assert!(matches!(
            reply,
            Some(Message::Event(EventBody::Error { id: Some(7), message }))
                if message.contains("out of range")
        ));
        drop(client);
        server.join().expect("joins the server thread");
    }

    fn read_until_ack(stream: &mut TcpStream, id: u32) -> Vec<EventBody> {
        let mut events = Vec::new();
        for _ in 0..32 {
            let frame = read_message(stream)
                .expect("reads frame")
                .expect("frame exists");
            match frame {
                Message::Event(EventBody::Ack { id: ack }) if ack == id => return events,
                Message::Event(event) => events.push(event),
                other => panic!("unexpected frame: {other:?}"),
            }
        }
        panic!("ack {id} not received");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    // One loopback connection exercises each storage domain in sequence.
    fn loopback_mutations_stay_in_temporary_storage() {
        let home = tempdir().expect("temp home");
        fs::create_dir_all(home.path().join(".agents").join("skills").join("demo"))
            .expect("creates skill folder");
        fs::write(home.path().join(".agents").join("AGENTS.md"), "temp rules")
            .expect("writes global rules");
        fs::write(
            home.path()
                .join(".agents")
                .join("skills")
                .join("demo")
                .join("SKILL.md"),
            "---\nname: demo\ndescription: Temp skill\n---\n\n# demo\n",
        )
        .expect("writes skill");
        let layout = rin_core::DirectoryLayout::from_home(home.path().to_path_buf());
        let state = Arc::new(Mutex::new(AppState::load_with(Storage::from_home(
            home.path().to_path_buf(),
        ))));
        let connections = Arc::new(Mutex::new(Connections::default()));
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server_state = Arc::clone(&state);
        let server_connections = Arc::clone(&connections);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            handle_connection(stream, None, &server_state, &server_connections)
                .expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        client
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("sets write timeout");
        write_message(
            &mut client,
            &Message::Hello(Hello {
                version: PROTOCOL_VERSION,
                token: None,
            }),
        )
        .expect("writes hello");
        assert!(matches!(
            read_message(&mut client).expect("reads welcome"),
            Some(Message::Welcome(_))
        ));
        let snapshot = match read_message(&mut client).expect("reads snapshot") {
            Some(Message::Event(EventBody::Snapshot(snapshot))) => *snapshot,
            other => panic!("unexpected snapshot frame: {other:?}"),
        };
        assert_eq!(
            snapshot.sessions_root.as_deref(),
            Some(layout.sessions.as_path())
        );
        assert!(
            snapshot
                .session_path
                .as_deref()
                .is_some_and(|path| path.starts_with(&layout.sessions))
        );
        assert!(
            snapshot
                .session
                .elements
                .iter()
                .any(|element| element.body.starts_with("temp rules"))
        );
        assert!(snapshot.skills.iter().any(|skill| skill.name == "demo"));

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 1,
                body: CommandBody::CreateSession {
                    name: "alpha".to_string(),
                },
            }),
        )
        .expect("writes create session");
        let events = read_until_ack(&mut client, 1);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: rin_core::SessionChange::Replace(session),
                ..
            } if session.front.desc.as_deref() == Some("alpha")
        )));
        assert!(layout.sessions.join("alpha.md").is_file());
        assert!(layout.config.join("session.yaml").is_file());

        let project = home.path().join("project");
        write_message(
            &mut client,
            &Message::Command(Command {
                id: 2,
                body: CommandBody::AddPinnedDirectory {
                    path: project.display().to_string(),
                },
            }),
        )
        .expect("writes pinned directory");
        let events = read_until_ack(&mut client, 2);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::PinnedDirs(dirs) if dirs.iter().any(|dir| dir == &project.display().to_string())
        )));
        assert!(layout.config.join("directories.yaml").is_file());
        assert!(project.is_dir());

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 21,
                body: CommandBody::ListDirectory {
                    request: 77,
                    path: Some(home.path().to_path_buf()),
                },
            }),
        )
        .expect("writes list directory");
        let events = read_until_ack(&mut client, 21);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Directory { request: 77, result: Ok(view) }
                if view.path == home.path()
                    && view.entries.iter().any(|entry| entry.name == "project" && entry.kind == rin_core::DirectoryEntryKind::Dir)
        )));

        let mcp = McpConfig {
            name: "demo".to_string(),
            url: "http://127.0.0.1:1/mcp".to_string(),
            headers: BTreeMap::new(),
            start: None,
            stop: None,
            process: None,
            cwd: "project".to_string(),
        };
        write_message(
            &mut client,
            &Message::Command(Command {
                id: 4,
                body: CommandBody::SaveMcpConfig {
                    previous: None,
                    config: mcp,
                },
            }),
        )
        .expect("writes mcp config");
        read_until_ack(&mut client, 4);
        assert!(layout.config.join("mcps").join("demo.json").is_file());

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 5,
                body: CommandBody::SetModelSelection {
                    selection: ModelSelection {
                        provider: "deepseek".to_string(),
                        model: "deepseek-flash".to_string(),
                        effort: rin_core::ReasoningEffort::High,
                    },
                },
            }),
        )
        .expect("writes model selection");
        read_until_ack(&mut client, 5);
        assert!(layout.config.join("models.json").is_file());

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 6,
                body: CommandBody::AttachImage {
                    bytes: b"\x89PNG\r\n\x1a\n".to_vec(),
                },
            }),
        )
        .expect("writes attach image");
        let events = read_until_ack(&mut client, 6);
        let attachment_path = events
            .iter()
            .find_map(|event| match event {
                EventBody::Attachments(items) if items.len() == 1 => Some(items[0].path.clone()),
                _ => None,
            })
            .expect("attachment event");
        let attachment_path = std::path::Path::new(&attachment_path);
        assert!(attachment_path.starts_with(&layout.cas));
        assert!(attachment_path.is_file());

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 22,
                body: CommandBody::AttachBytes {
                    name: "pasted.txt".to_string(),
                    bytes: b"uploaded".to_vec(),
                },
            }),
        )
        .expect("writes upload");
        let events = read_until_ack(&mut client, 22);
        let uploaded = events
            .iter()
            .find_map(|event| match event {
                EventBody::Attachments(items) => {
                    items.iter().find(|item| item.name == "pasted.txt").cloned()
                }
                _ => None,
            })
            .expect("uploaded attachment event");
        assert!(std::path::Path::new(&uploaded.path).is_file());

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 23,
                body: CommandBody::RequestAttachmentPreview {
                    request: 81,
                    path: uploaded.path.clone(),
                },
            }),
        )
        .expect("writes preview request");
        let events = read_until_ack(&mut client, 23);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::AttachmentPreview {
                request: 81,
                path,
                result: Ok(preview),
            } if path == &uploaded.path && preview.bytes == b"uploaded"
        )));

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 24,
                body: CommandBody::RequestAttachmentPreview {
                    request: 82,
                    path: project.display().to_string(),
                },
            }),
        )
        .expect("writes rejected preview request");
        let events = read_until_ack(&mut client, 24);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::AttachmentPreview {
                request: 82,
                result: Err(message),
                ..
            } if message.contains("not in the backend cache")
        )));

        write_message(
            &mut client,
            &Message::Command(Command {
                id: 7,
                body: CommandBody::SetQueue {
                    text: "draft".to_string(),
                },
            }),
        )
        .expect("writes queue");
        let events = read_until_ack(&mut client, 7);
        assert!(events.iter().all(|event| !matches!(
            event,
            EventBody::Session {
                change: rin_core::SessionChange::SetInput { .. },
                ..
            }
        )));
        assert_eq!(
            state.lock().expect("locks state").session.input.as_str(),
            "draft"
        );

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
            Some(Message::Event(EventBody::Error { message, .. }))
                if message.contains("authentication failed")
        ));
        let reply = handshake_reply(Some("wrong"), Some("secret"));
        assert!(matches!(
            reply,
            Some(Message::Event(EventBody::Error { message, .. }))
                if message.contains("authentication failed")
        ));
    }

    #[test]
    fn keeps_an_idle_connection_open_past_the_io_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accepts");
            let (state, connections) = shared();
            handle_connection_with_timeout(
                stream,
                None,
                Duration::from_millis(100),
                &state,
                &connections,
            )
            .expect("handles the connection");
        });
        let mut client = TcpStream::connect(addr).expect("connects");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        let hello = Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            token: None,
        });
        write_message(&mut client, &hello).expect("writes hello");
        assert!(matches!(
            read_message(&mut client).expect("reads welcome"),
            Some(Message::Welcome(_))
        ));
        assert!(matches!(
            read_message(&mut client).expect("reads snapshot"),
            Some(Message::Event(EventBody::Snapshot(_)))
        ));
        thread::sleep(Duration::from_millis(300));
        write_message(&mut client, &hello).expect("writes second hello");
        let reply = read_message(&mut client).expect("reads error");
        assert!(matches!(
            reply,
            Some(Message::Event(EventBody::Error { message, .. }))
                if message.contains("already authenticated")
        ));
        drop(client);
        server.join().expect("joins the server thread");
    }
}
