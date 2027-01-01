//! Backend runtime: streaming, queue sending, compaction, titles and retries.

// The worker mirrors one linear queue and stream sequence under a single state lock,
// so splitting these functions for lint limits would scatter the shared transitions.
#![allow(
    clippy::too_many_lines,
    clippy::significant_drop_tightening,
    clippy::needless_borrow,
    clippy::needless_pass_by_value,
    clippy::redundant_clone,
    clippy::assigning_clones,
    clippy::map_unwrap_or,
    clippy::missing_const_for_fn
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rin_core::queue::{should_auto_send, take_lead};
use rin_core::{
    Attachment, COMPACTED_CONTEXT_TITLE, ChatMessage, ChatRequest, CommandBody, CompactRequest,
    CompleteRequest, DeltaKind, Element, ElementKind, EventBody, ForkInfo, MCP_LOADED_HINT_PREFIX,
    MCP_UNLOADED_HINT_PREFIX, McpRef, Message, PROJECT_LOADED_HINT_PREFIX,
    PROJECT_UNLOADED_HINT_PREFIX, READ_BEFORE_WRITE_HINT, Session, SessionChange, TerminalView,
    Timing, hint_body, is_read_before_write_failure, now_ms, split_hint_body, strip_ansi,
    strip_dsml_markup, tool_result_body,
};

use crate::agent::{self, RunOutcome, StreamControl};
use crate::install;
use crate::mcp;
use crate::server::{SharedConnections, SharedState, broadcast, lock};
use crate::state::AppState;
use crate::storage::Storage;
use crate::storage::opening::{build_opening, default_prompt_element, skill_content};
use crate::storage::session_state;
use crate::storage::sessions::{
    archive_session, list_sessions, rename_session, save_session, session_relative_path,
};
use crate::tools::{Decision, Emitter, TerminalControl};

const AUTO_RETRIES: u32 = 3;
const RETRY_ADD: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_secs(1);
const TASK_TIME_HINT_MS: u64 = 30_000;
const IDLE_TIME_HINT_MS: u64 = 300_000;
const TITLE_SYSTEM_PROMPT: &str = "You name chat sessions. Reply with a short plain-text title of at most six words. No quotes, no trailing punctuation, no explanation.";
const TITLE_MAX_CHARS: usize = 48;
const TITLE_EXCERPT_CHARS: usize = 4000;
/// Number of recent context elements kept after compaction.
const RECENT_ELEMENTS_MAX: usize = 10;
/// Characters kept from the tail of a long terminal tool result in recent context.
const RECENT_TERMINAL_OUTPUT_CHARS: usize = 2000;
/// Marker replacing the removed beginning of a long terminal output.
const EARLIER_TERMINAL_OUTPUT_REMOVED: &str = "[earlier terminal output removed]";
/// Title of the trailing hint that announces a compacted context.
const COMPACTED_NOTICE_TITLE: &str = "Context compacted";
/// Body of the trailing hint that announces a compacted context.
const COMPACTED_NOTICE_BODY: &str = "The conversation was compacted. Earlier content has been removed and replaced by the summary above. Continue from the summary and the recent context.";
/// Title of the hint inserted when the user pauses the task.
const PAUSED_HINT_TITLE: &str = "Paused";
/// Body of the hint inserted when the user pauses the task.
const PAUSED_HINT_BODY: &str = "The user paused the task.";
/// Title of the hint inserted when the user continues from context.
const CONTINUE_HINT_TITLE: &str = "Continued";
/// Body of the hint inserted when the user continues from context.
const CONTINUE_HINT_BODY: &str = "The user actively requested to continue generation.";

/// Outcome of one runtime command.
pub struct RuntimeOutcome {
    pub result: Result<Vec<EventBody>, String>,
    pub follow_up: Option<FollowUp>,
}

/// Work spawned after the command response is sent.
pub enum FollowUp {
    Stream {
        path: PathBuf,
        request: ChatRequest,
        control: Arc<StreamControl>,
        queue: String,
        current_round: u32,
    },
    Compact {
        path: PathBuf,
        request: CompactRequest,
        control: Arc<StreamControl>,
        continue_after: bool,
    },
    Install,
}

impl RuntimeOutcome {
    fn ok(events: Vec<EventBody>) -> Self {
        Self {
            result: Ok(events),
            follow_up: None,
        }
    }

    fn err(message: impl Into<String>) -> Self {
        Self {
            result: Err(message.into()),
            follow_up: None,
        }
    }
}

/// Handles runtime commands and spawns their follow-up work.
pub fn handle_command(
    body: CommandBody,
    state: &SharedState,
    connections: &SharedConnections,
) -> Option<RuntimeOutcome> {
    match body {
        CommandBody::Send => Some(prepare_send(state, SendMode::Queue)),
        CommandBody::Continue => Some(prepare_send(state, SendMode::Continue)),
        CommandBody::Retry => Some(prepare_retry(state)),
        CommandBody::AddRetries => Some(add_retries(state)),
        CommandBody::Stop => Some(stop(state)),
        CommandBody::ConfirmReply { id, allow } => {
            Some(confirm_reply(id, allow, state, connections))
        }
        CommandBody::AnswerQuestion { body } => Some(answer_question(&body, state)),
        CommandBody::CompactNow => Some(prepare_compact(state, false)),
        CommandBody::ClearError => Some(clear_error(state, connections)),
        CommandBody::TerminalInput { input } => Some(terminal_input(state, &input)),
        CommandBody::TerminalResize { columns, rows } => {
            Some(terminal_resize(state, columns, rows))
        }
        _ => None,
    }
}

fn terminal_input(state: &SharedState, input: &str) -> RuntimeOutcome {
    let control = lock(state).runtime.terminal_control.clone();
    if let Some(control) = control {
        control.input(input);
    }
    RuntimeOutcome::ok(Vec::new())
}

fn terminal_resize(state: &SharedState, columns: u16, rows: u16) -> RuntimeOutcome {
    let control = lock(state).runtime.terminal_control.clone();
    if let Some(control) = control {
        control.resize(columns, rows);
    }
    RuntimeOutcome::ok(Vec::new())
}

/// Spawns the worker for a prepared runtime follow-up.
pub fn spawn_follow_up(follow_up: FollowUp, state: &SharedState, connections: &SharedConnections) {
    match follow_up {
        FollowUp::Stream {
            path,
            request,
            control,
            queue,
            current_round,
        } => {
            let state = Arc::clone(state);
            let connections = Arc::clone(connections);
            std::thread::spawn(move || {
                run_stream_worker(
                    &state,
                    &connections,
                    path,
                    request,
                    control,
                    queue,
                    current_round,
                );
            });
        }
        FollowUp::Compact {
            path,
            request,
            control,
            continue_after,
        } => {
            let state = Arc::clone(state);
            let connections = Arc::clone(connections);
            std::thread::spawn(move || {
                run_compact_worker(&state, &connections, path, request, control, continue_after);
            });
        }
        FollowUp::Install => {
            let connections = Arc::clone(connections);
            std::thread::spawn(move || {
                let result = install::install();
                broadcast(
                    &connections,
                    &Message::Event(EventBody::InstallResult { result }),
                );
            });
        }
    }
}

fn current_path(state: &AppState) -> Result<PathBuf, String> {
    state
        .session_path
        .clone()
        .ok_or_else(|| "Cannot determine the current session".to_string())
}

fn current_runtime_event(state: &AppState) -> EventBody {
    let path = state.session_path.clone();
    AppState::runtime_event(path, &state.runtime)
}

fn current_usage_event(state: &AppState) -> EventBody {
    EventBody::Usage(state.usage_view())
}

fn runtime_event_for(path: &Path, slot: &crate::state::SessionSlot<'_>) -> EventBody {
    EventBody::Runtime {
        path: Some(path.to_path_buf()),
        view: Box::new(slot.runtime.view(Some(path.to_path_buf()))),
    }
}

fn save_slot(slot: &crate::state::SessionSlot<'_>, path: &Path) -> Result<(), String> {
    save_session(slot.session, path)
        .map_err(|error| format!("Cannot save session `{}`: {error}", path.display()))
}

fn slot_has_control(slot: &crate::state::SessionSlot<'_>, control: &Arc<StreamControl>) -> bool {
    slot.runtime
        .control
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, control))
}

fn next_user_timing(session: &Session) -> Timing {
    let at_ms = now_ms();
    let since_ms = session
        .elements
        .iter()
        .rev()
        .find_map(|element| element.timing)
        .map(|timing| at_ms.saturating_sub(timing.at_ms));
    Timing::at(at_ms, since_ms)
}

fn time_gap_hint(timing: Timing) -> Option<String> {
    let gap = timing.since_ms?;
    (gap > IDLE_TIME_HINT_MS).then(|| {
        hint_body(
            "Time",
            &format!(
                "The user started a new session {} after the previous session ended.",
                rin_core::format_duration_ms(gap)
            ),
        )
    })
}

fn task_time_hint(started: Instant) -> Option<String> {
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    (ms > TASK_TIME_HINT_MS).then(|| {
        hint_body(
            "Time",
            &format!("The task took {}.", rin_core::format_duration_ms(ms)),
        )
    })
}

fn stamp_element(session: &Session, element: &mut Element) {
    if element.timing.is_some() {
        return;
    }
    let at_ms = now_ms();
    let since_ms = if matches!(element.kind, ElementKind::User | ElementKind::Answer) {
        session
            .elements
            .iter()
            .rev()
            .find_map(|element| element.timing)
            .map(|timing| at_ms.saturating_sub(timing.at_ms))
    } else {
        None
    };
    element.timing = Some(Timing::at(at_ms, since_ms));
}

fn model_overrides(
    state: &AppState,
) -> (
    Option<String>,
    Option<String>,
    Option<rin_core::ReasoningEffort>,
) {
    if state.models.selected.is_some() {
        (
            Some(state.selection.model.clone()),
            Some(state.selection.provider.clone()),
            Some(state.selection.effort),
        )
    } else {
        (None, None, None)
    }
}

fn build_chat_request(state: &AppState, messages: Vec<ChatMessage>, queue: String) -> ChatRequest {
    let (model, provider, reasoning_effort) = model_overrides(state);
    ChatRequest {
        stream_id: 1,
        messages,
        model,
        provider,
        reasoning_effort,
        permission: state.session.front.permission,
        input_lock: state.session.front.input_lock,
        projects: state.session.front.projects.clone(),
        queue,
        files: state.session.file_stamps(),
        mcps: state.session.mcp_servers(),
        last_command_ms: last_terminal_command_ms(&state.session),
        auto_compact: true,
        compact_threshold: 80,
    }
}

fn last_terminal_command_ms(session: &Session) -> Option<u64> {
    session
        .elements
        .iter()
        .rev()
        .filter(|element| element.kind == ElementKind::ToolResult)
        .find(|element| {
            element
                .body
                .lines()
                .next()
                .is_some_and(|line| line.split_whitespace().next() == Some("terminal"))
        })
        .and_then(|element| element.timing.map(|timing| timing.at_ms))
}

/// Removes and returns the attachments referenced by `text` as `@id`.
fn take_referenced_attachments(state: &mut AppState, text: &str) -> Vec<Attachment> {
    let attachments = state.referenced_attachments(text);
    state.pending_attachments.retain(|pending| {
        !attachments
            .iter()
            .any(|attachment| attachment.id == pending.id)
    });
    attachments
}

/// What one send request acts on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SendMode {
    /// Send the queue lead, or continue when the queue has no lead.
    Queue,
    /// Continue from the existing context without touching the queue.
    Continue,
    /// Retry the failed request from the existing context.
    Retry,
}

fn prepare_send(state: &SharedState, mode: SendMode) -> RuntimeOutcome {
    let mut state = lock(state);
    let path = match current_path(&state) {
        Ok(path) => path,
        Err(message) => return RuntimeOutcome::err(message),
    };
    if state.runtime.live || state.runtime.compacting {
        return RuntimeOutcome::err("A task is already running");
    }
    if state.runtime.pending_question.is_some() {
        return RuntimeOutcome::err("Waiting for a question answer");
    }
    state.runtime.error = None;
    if mode != SendMode::Retry {
        state.runtime.retry = None;
    }
    state.runtime.preparing = None;
    state.runtime.started = None;
    state.runtime.thinking_index = None;
    state.runtime.assistant_index = None;
    state.runtime.terminal_index = None;
    state.runtime.terminal_control = None;
    let mut events = Vec::new();
    if mode == SendMode::Retry {
        return prepare_context_send(&mut state, path, events);
    }
    if mode == SendMode::Continue {
        return continue_from_context(&mut state, path, events);
    }
    let input = state.session.input.clone();
    let Some((segment, rest)) = take_lead(&input) else {
        if !state.pending_attachments.is_empty() {
            let attachments = state.pending_attachments.clone();
            let round = state.session.next_round();
            let timing = next_user_timing(&state.session);
            let gap_hint = time_gap_hint(timing);
            let mut messages = rin_core::build_chat_messages(&state.session);
            if let Some(hint) = &gap_hint {
                messages.push(ChatMessage::system(hint));
            }
            messages.push(ChatMessage::user("", &attachments));
            let control = Arc::new(StreamControl::new());
            state.runtime.live = true;
            state.runtime.control = Some(Arc::clone(&control));
            state.runtime.started = Some(Instant::now());
            state.pending_attachments.clear();
            if let Some(hint) = gap_hint {
                let mut element = Element::new(ElementKind::Hint, None, hint);
                stamp_element(&state.session, &mut element);
                let index = state.session.elements.len();
                state.session.elements.push(element.clone());
                state.usage.insert(index, &element);
                events.push(EventBody::Session {
                    path: Some(path.clone()),
                    change: SessionChange::InsertElement { index, element },
                });
            }
            let index = state.session.elements.len();
            let mut element = Element::new(ElementKind::User, Some(round), String::new())
                .with_attachments(attachments)
                .with_timing(timing);
            stamp_element(&state.session, &mut element);
            state.session.elements.push(element.clone());
            state.usage.insert(index, &element);
            events.push(EventBody::Session {
                path: Some(path.clone()),
                change: SessionChange::InsertElement { index, element },
            });
            let _ = save_session(&state.session, &path);
            let request = build_chat_request(&state, messages, input.clone());
            state.session.input.clone_from(&input);
            events.push(EventBody::Session {
                path: Some(path.clone()),
                change: SessionChange::SetInput {
                    text: input.clone(),
                },
            });
            events.push(EventBody::Attachments(Vec::new()));
            events.push(current_runtime_event(&state));
            events.push(current_usage_event(&state));
            let follow = FollowUp::Stream {
                path,
                request,
                control,
                queue: input,
                current_round: round,
            };
            return RuntimeOutcome {
                result: Ok(events),
                follow_up: Some(follow),
            };
        }
        return continue_from_context(&mut state, path, events);
    };
    let text = segment.text.trim().to_string();
    if text == "/quit" {
        state.session.input.clone_from(&rest);
        let _ = save_session(&state.session, &path);
        events.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::SetInput { text: rest.clone() },
        });
        events.push(EventBody::Quit);
        return RuntimeOutcome::ok(events);
    }
    if text == "/install-rin" {
        state.session.input.clone_from(&rest);
        let _ = save_session(&state.session, &path);
        events.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::SetInput { text: rest.clone() },
        });
        return RuntimeOutcome {
            result: Ok(events),
            follow_up: Some(FollowUp::Install),
        };
    }
    if text == "/compact" {
        state.session.input.clone_from(&rest);
        events.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::SetInput { text: rest.clone() },
        });
        let (model, provider, reasoning_effort) = model_overrides(&state);
        let control = Arc::new(StreamControl::new());
        state.runtime.compacting = true;
        state.runtime.control = Some(Arc::clone(&control));
        events.push(current_runtime_event(&state));
        let session = state.session.clone();
        let continue_after = should_auto_send(&rest);
        drop(state);
        let _ = save_session(&session, &path);
        let messages = rin_core::build_chat_messages(&session);
        let request = CompactRequest {
            stream_id: 1,
            messages,
            model,
            provider,
            reasoning_effort,
        };
        return RuntimeOutcome {
            result: Ok(events),
            follow_up: Some(FollowUp::Compact {
                path,
                request,
                control,
                continue_after,
            }),
        };
    }
    if let Some((name, message)) = split_slash_command(&text)
        && !matches!(name.as_str(), "keep" | "compact" | "quit")
        && let Some(skill) = state
            .skills
            .iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(&name))
            .cloned()
    {
        let content = match skill_content(&skill) {
            Ok(content) => content,
            Err(error) => {
                return RuntimeOutcome::err(format!("Cannot read skill `{}`: {error}", skill.name));
            }
        };
        let body = format!(
            "Skill: `{}`\nPath: `{}`\n\n{}",
            skill.name,
            skill.path.display(),
            content.trim()
        );
        let round = state.session.next_round();
        if message.is_empty() {
            state.session.input.clone_from(&rest);
            let _ = save_session(&state.session, &path);
            let index = state.session.elements.len();
            let mut element = Element::new(ElementKind::Skills, Some(round), body);
            stamp_element(&state.session, &mut element);
            state.session.elements.push(element.clone());
            state.usage.insert(index, &element);
            let _ = save_session(&state.session, &path);
            events.push(EventBody::Session {
                path: Some(path.clone()),
                change: SessionChange::InsertElement { index, element },
            });
            events.push(EventBody::Session {
                path: Some(path.clone()),
                change: SessionChange::SetInput { text: rest },
            });
            events.push(current_runtime_event(&state));
            events.push(current_usage_event(&state));
            return RuntimeOutcome::ok(events);
        }
        let attachments = take_referenced_attachments(&mut state, &message);
        let timing = next_user_timing(&state.session);
        let gap_hint = time_gap_hint(timing);
        let mut messages = rin_core::build_chat_messages(&state.session);
        messages.push(ChatMessage::system(&body));
        if let Some(hint) = &gap_hint {
            messages.push(ChatMessage::system(hint));
        }
        messages.push(ChatMessage::user(&message, &attachments));
        let mut opening = Vec::new();
        let index = state.session.elements.len();
        let mut skill_el = Element::new(ElementKind::Skills, Some(round), body);
        stamp_element(&state.session, &mut skill_el);
        state.session.elements.push(skill_el.clone());
        state.usage.insert(index, &skill_el);
        opening.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::InsertElement {
                index,
                element: skill_el,
            },
        });
        if let Some(hint) = gap_hint {
            let index = state.session.elements.len();
            let mut element = Element::new(ElementKind::Hint, None, hint);
            stamp_element(&state.session, &mut element);
            state.session.elements.push(element.clone());
            state.usage.insert(index, &element);
            opening.push(EventBody::Session {
                path: Some(path.clone()),
                change: SessionChange::InsertElement { index, element },
            });
        }
        let index = state.session.elements.len();
        let mut user_el = Element::new(ElementKind::User, Some(round), message)
            .with_attachments(attachments)
            .with_timing(timing);
        stamp_element(&state.session, &mut user_el);
        state.session.elements.push(user_el.clone());
        state.usage.insert(index, &user_el);
        opening.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::InsertElement {
                index,
                element: user_el,
            },
        });
        state.session.input.clone_from(&rest);
        let _ = save_session(&state.session, &path);
        state.pending_attachments = state.referenced_attachments(&rest);
        let control = Arc::new(StreamControl::new());
        state.runtime.live = true;
        state.runtime.control = Some(Arc::clone(&control));
        state.runtime.started = Some(Instant::now());
        let request = build_chat_request(&state, messages, rest.clone());
        events.extend(opening);
        events.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::SetInput { text: rest.clone() },
        });
        events.push(EventBody::Attachments(state.pending_attachments.clone()));
        events.push(current_runtime_event(&state));
        events.push(current_usage_event(&state));
        return RuntimeOutcome {
            result: Ok(events),
            follow_up: Some(FollowUp::Stream {
                path,
                request,
                control,
                queue: rest,
                current_round: round,
            }),
        };
    }
    let round = state.session.next_round();
    let attachments = take_referenced_attachments(&mut state, &text);
    let timing = next_user_timing(&state.session);
    let gap_hint = time_gap_hint(timing);
    let mut messages = rin_core::build_chat_messages(&state.session);
    if let Some(hint) = &gap_hint {
        messages.push(ChatMessage::system(hint));
    }
    messages.push(ChatMessage::user(&text, &attachments));
    if let Some(hint) = gap_hint {
        let index = state.session.elements.len();
        let mut element = Element::new(ElementKind::Hint, None, hint);
        stamp_element(&state.session, &mut element);
        state.session.elements.push(element.clone());
        state.usage.insert(index, &element);
        events.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::InsertElement { index, element },
        });
    }
    let index = state.session.elements.len();
    let mut user_el = Element::new(ElementKind::User, Some(round), text)
        .with_attachments(attachments)
        .with_timing(timing);
    stamp_element(&state.session, &mut user_el);
    state.session.elements.push(user_el.clone());
    state.usage.insert(index, &user_el);
    events.push(EventBody::Session {
        path: Some(path.clone()),
        change: SessionChange::InsertElement {
            index,
            element: user_el,
        },
    });
    state.session.input.clone_from(&rest);
    let _ = save_session(&state.session, &path);
    state.pending_attachments = state.referenced_attachments(&rest);
    let control = Arc::new(StreamControl::new());
    state.runtime.live = true;
    state.runtime.control = Some(Arc::clone(&control));
    state.runtime.started = Some(Instant::now());
    let request = build_chat_request(&state, messages, rest.clone());
    events.push(EventBody::Session {
        path: Some(path.clone()),
        change: SessionChange::SetInput { text: rest.clone() },
    });
    events.push(EventBody::Attachments(state.pending_attachments.clone()));
    events.push(current_runtime_event(&state));
    events.push(current_usage_event(&state));
    RuntimeOutcome {
        result: Ok(events),
        follow_up: Some(FollowUp::Stream {
            path,
            request,
            control,
            queue: rest,
            current_round: round,
        }),
    }
}

/// Adds the continue hint when the context has content, then requests from context.
fn continue_from_context(
    state: &mut AppState,
    path: PathBuf,
    mut events: Vec<EventBody>,
) -> RuntimeOutcome {
    if conversation_len(&state.session) > 0 {
        let index = state.session.elements.len();
        let mut element = Element::new(
            ElementKind::Hint,
            None,
            hint_body(CONTINUE_HINT_TITLE, CONTINUE_HINT_BODY),
        );
        stamp_element(&state.session, &mut element);
        state.session.elements.push(element.clone());
        state.usage.insert(index, &element);
        let _ = save_session(&state.session, &path);
        events.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::InsertElement { index, element },
        });
    }
    prepare_context_send(state, path, events)
}

fn prepare_context_send(
    state: &mut AppState,
    path: PathBuf,
    mut events: Vec<EventBody>,
) -> RuntimeOutcome {
    if state.session.elements.is_empty() {
        events.push(current_runtime_event(state));
        return RuntimeOutcome::ok(events);
    }
    let messages = rin_core::build_chat_messages(&state.session);
    let control = Arc::new(StreamControl::new());
    state.runtime.live = true;
    state.runtime.control = Some(Arc::clone(&control));
    state.runtime.started = Some(Instant::now());
    let queue = state.session.input.clone();
    let request = build_chat_request(state, messages, queue.clone());
    let round = state.session.next_round();
    events.push(current_runtime_event(state));
    events.push(EventBody::Usage(state.usage_view()));
    RuntimeOutcome {
        result: Ok(events),
        follow_up: Some(FollowUp::Stream {
            path,
            request,
            control,
            queue,
            current_round: round,
        }),
    }
}

fn split_slash_command(text: &str) -> Option<(String, &str)> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('/')?;
    let split = rest.find(char::is_whitespace);
    let (name, message) = split.map_or((rest, ""), |index| {
        (&rest[..index], rest[index..].trim_start())
    });
    (!name.is_empty()).then(|| (name.to_string(), message))
}

fn prepare_retry(state: &SharedState) -> RuntimeOutcome {
    prepare_send(state, SendMode::Retry)
}

fn add_retries(state: &SharedState) -> RuntimeOutcome {
    let mut state = lock(state);
    if let Some(retry) = state.runtime.retry.as_mut() {
        retry.limit = retry.limit.saturating_add(RETRY_ADD);
        retry.active = true;
    } else {
        state.runtime.retry = Some(crate::state::RetryState::new(RETRY_ADD));
    }
    let events = vec![current_runtime_event(&state)];
    RuntimeOutcome::ok(events)
}

fn clear_error(state: &SharedState, connections: &SharedConnections) -> RuntimeOutcome {
    let mut state = lock(state);
    state.runtime.error = None;
    state.runtime.retry = None;
    let event = current_runtime_event(&state);
    drop(state);
    broadcast(connections, &Message::Event(event.clone()));
    RuntimeOutcome::ok(Vec::new())
}

fn stop(state: &SharedState) -> RuntimeOutcome {
    let mut guard = lock(state);
    if let Some(control) = guard.runtime.control.take() {
        control.cancel();
    }
    guard.runtime.live = false;
    guard.runtime.compacting = false;
    guard.runtime.preparing = None;
    guard.runtime.pending_confirm = None;
    guard.runtime.pending_question = None;
    guard.runtime.thinking_index = None;
    guard.runtime.assistant_index = None;
    guard.runtime.terminal_control = None;
    guard.runtime.error = None;
    guard.runtime.retry = None;
    guard.runtime.started = None;
    guard.runtime.pending_compaction = None;
    let mut events = Vec::new();
    let path = guard.session_path.clone();
    finalize_cancelled_tools(&mut guard, path.as_deref(), &mut events);
    let index = guard.session.elements.len();
    let mut hint = Element::new(
        ElementKind::Hint,
        None,
        hint_body(PAUSED_HINT_TITLE, PAUSED_HINT_BODY),
    );
    stamp_element(&guard.session, &mut hint);
    guard.session.elements.push(hint.clone());
    guard.usage.insert(index, &hint);
    events.push(EventBody::Session {
        path: path.clone(),
        change: SessionChange::InsertElement {
            index,
            element: hint,
        },
    });
    if let Some(path) = &path {
        let _ = save_session(&guard.session, path);
    }
    events.push(current_runtime_event(&guard));
    events.push(current_usage_event(&guard));
    RuntimeOutcome::ok(events)
}

fn finalize_cancelled_tools(
    state: &mut AppState,
    path: Option<&Path>,
    events: &mut Vec<EventBody>,
) {
    if let Some(index) = state.runtime.terminal_index.take()
        && let Some(element) = state.session.elements.get_mut(index)
        && element.kind == ElementKind::ToolResult
    {
        let (summary, output) = element
            .body
            .split_once('\n')
            .unwrap_or((element.body.as_str(), ""));
        let summary = summary.strip_suffix(", running").unwrap_or(summary);
        let summary = format!("{summary}, cancelled");
        let trimmed = output.trim_end();
        let output = if trimmed.is_empty() {
            "Cancelled.".to_string()
        } else {
            format!("{trimmed}\n[cancelled]")
        };
        element.body = tool_result_body(&summary, &output);
        let updated = element.clone();
        state.usage.replace(index, &updated);
        events.push(EventBody::Session {
            path: path.map(Path::to_path_buf),
            change: SessionChange::UpdateElement {
                index,
                element: updated,
            },
        });
    }
    if matches!(
        state.session.elements.last().map(|element| element.kind),
        Some(ElementKind::ToolCall)
    ) && let Some(call) = state.session.elements.last()
    {
        let head = call.body.lines().next().unwrap_or_default();
        let name = head.split_whitespace().next().unwrap_or("tool");
        let round = call.round;
        let index = state.session.elements.len();
        let mut element = Element::new(
            ElementKind::ToolResult,
            round,
            tool_result_body(&format!("{name}, cancelled"), "Cancelled."),
        );
        stamp_element(&state.session, &mut element);
        state.session.elements.push(element.clone());
        state.usage.insert(index, &element);
        events.push(EventBody::Session {
            path: path.map(Path::to_path_buf),
            change: SessionChange::InsertElement { index, element },
        });
    }
}

fn confirm_reply(
    id: u32,
    allow: bool,
    state: &SharedState,
    connections: &SharedConnections,
) -> RuntimeOutcome {
    let mut state = lock(state);
    let control = state.runtime.control.clone();
    state.runtime.pending_confirm = None;
    let event = current_runtime_event(&state);
    drop(state);
    if let Some(control) = control {
        control.reply_confirm(id, allow);
    }
    broadcast(connections, &Message::Event(event));
    RuntimeOutcome::ok(Vec::new())
}

fn answer_question(body: &str, state: &SharedState) -> RuntimeOutcome {
    let mut state = lock(state);
    let path = match current_path(&state) {
        Ok(path) => path,
        Err(message) => return RuntimeOutcome::err(message),
    };
    if state.runtime.live || state.runtime.compacting {
        return RuntimeOutcome::err("A task is already running");
    }
    let Some(question_index) = state.runtime.pending_question.take() else {
        return RuntimeOutcome::err("No pending question");
    };
    let round = state
        .session
        .elements
        .get(question_index)
        .and_then(|element| element.round)
        .unwrap_or_else(|| state.session.next_round());
    let timing = next_user_timing(&state.session);
    let gap_hint = time_gap_hint(timing);
    let mut messages = rin_core::build_chat_messages(&state.session);
    if let Some(hint) = &gap_hint {
        messages.push(ChatMessage::system(hint));
    }
    messages.push(ChatMessage::user(body, &[]));
    let mut events = Vec::new();
    if let Some(hint) = gap_hint {
        let index = state.session.elements.len();
        let mut element = Element::new(ElementKind::Hint, None, hint);
        stamp_element(&state.session, &mut element);
        state.session.elements.push(element.clone());
        state.usage.insert(index, &element);
        events.push(EventBody::Session {
            path: Some(path.clone()),
            change: SessionChange::InsertElement { index, element },
        });
    }
    let index = state.session.elements.len();
    let mut element =
        Element::new(ElementKind::Answer, Some(round), body.to_string()).with_timing(timing);
    stamp_element(&state.session, &mut element);
    state.session.elements.push(element.clone());
    state.usage.insert(index, &element);
    events.push(EventBody::Session {
        path: Some(path.clone()),
        change: SessionChange::InsertElement { index, element },
    });
    let _ = save_session(&state.session, &path);
    let control = Arc::new(StreamControl::new());
    state.runtime.live = true;
    state.runtime.error = None;
    state.runtime.retry = None;
    state.runtime.control = Some(Arc::clone(&control));
    state.runtime.started = Some(Instant::now());
    let queue = state.session.input.clone();
    let request = build_chat_request(&state, messages, queue.clone());
    events.push(current_runtime_event(&state));
    events.push(current_usage_event(&state));
    RuntimeOutcome {
        result: Ok(events),
        follow_up: Some(FollowUp::Stream {
            path,
            request,
            control,
            queue,
            current_round: round,
        }),
    }
}

fn prepare_compact(state: &SharedState, continue_after: bool) -> RuntimeOutcome {
    let mut state = lock(state);
    let path = match current_path(&state) {
        Ok(path) => path,
        Err(message) => return RuntimeOutcome::err(message),
    };
    if state.runtime.live || state.runtime.compacting {
        return RuntimeOutcome::err("A task is already running");
    }
    if conversation_len(&state.session) == 0 {
        return RuntimeOutcome::err("Nothing to compact");
    }
    let (model, provider, reasoning_effort) = model_overrides(&state);
    let session = state.session.clone();
    let control = Arc::new(StreamControl::new());
    state.runtime.compacting = true;
    state.runtime.error = None;
    state.runtime.retry = None;
    state.runtime.control = Some(Arc::clone(&control));
    let events = vec![current_runtime_event(&state)];
    drop(state);
    let messages = rin_core::build_chat_messages(&session);
    let request = CompactRequest {
        stream_id: 1,
        messages,
        model,
        provider,
        reasoning_effort,
    };
    RuntimeOutcome {
        result: Ok(events),
        follow_up: Some(FollowUp::Compact {
            path,
            request,
            control,
            continue_after,
        }),
    }
}

fn conversation_len(session: &Session) -> usize {
    session
        .elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::User | ElementKind::Assistant))
        .count()
}

fn broadcast_events(connections: &SharedConnections, events: &[EventBody]) {
    for event in events {
        broadcast(connections, &Message::Event(event.clone()));
    }
}

fn run_stream_worker(
    state: &SharedState,
    connections: &SharedConnections,
    path: PathBuf,
    request: ChatRequest,
    control: Arc<StreamControl>,
    queue: String,
    current_round: u32,
) {
    let mut emitter = RuntimeEmitter::new(
        state,
        connections,
        path.clone(),
        Arc::clone(&control),
        queue,
        current_round,
    );
    let storage = lock(state).storage.clone();
    let outcome = agent::run(&storage, &request, &control, &mut emitter);
    let stopped = control.is_cancelled() || matches!(&outcome, Ok(RunOutcome::Stopped));
    let done = matches!(&outcome, Ok(RunOutcome::Done));
    let needs_discuss = matches!(&outcome, Ok(RunOutcome::NeedsDiscussed));
    let error = outcome.err();
    let mut events = Vec::new();
    let mut auto_send = false;
    let mut title = false;
    let mut retry_gen = None;
    let mut compaction = None;
    {
        let mut guard = lock(&state);
        let tokens = guard.window_tokens();
        let configs = guard.mcp_configs.clone();
        if let Some(slot) = guard.slot_mut(&path)
            && slot_has_control(&slot, &control)
        {
            slot.runtime.live = false;
            slot.runtime.preparing = None;
            slot.runtime.pending_confirm = None;
            slot.runtime.thinking_index = None;
            slot.runtime.assistant_index = None;
            slot.runtime.terminal_index = None;
            slot.runtime.terminal_control = None;
            if stopped {
                slot.runtime.compacting = false;
                slot.runtime.control = None;
                slot.runtime.error = None;
                slot.runtime.retry = None;
            } else if let Some(message) = error {
                slot.runtime.compacting = false;
                slot.runtime.control = None;
                slot.runtime.error = Some(message);
                let retry = slot
                    .runtime
                    .retry
                    .get_or_insert_with(|| crate::state::RetryState::new(AUTO_RETRIES));
                if retry.can_retry() {
                    retry.active = true;
                    retry.generation = retry.generation.wrapping_add(1);
                    retry_gen = Some(retry.generation);
                } else {
                    retry.active = false;
                }
            } else {
                slot.runtime.error = None;
                slot.runtime.retry = None;
                if let Some(started) = slot.runtime.started.take()
                    && let Some(body) = task_time_hint(started)
                {
                    let index = slot.session.elements.len();
                    let mut element = Element::new(ElementKind::Hint, None, body);
                    stamp_element(&slot.session, &mut element);
                    slot.session.elements.push(element.clone());
                    slot.usage.insert(index, &element);
                    events.push(EventBody::Session {
                        path: Some(path.clone()),
                        change: SessionChange::InsertElement { index, element },
                    });
                }
                if let Some(summary) = slot.runtime.pending_compaction.take() {
                    compaction = Some(summary);
                    slot.runtime.compacting = true;
                } else {
                    slot.runtime.control = None;
                }
                if done
                    && slot.runtime.pending_question.is_none()
                    && should_auto_send(&slot.session.input)
                {
                    auto_send = true;
                }
                let _ = save_slot(&slot, &path);
                if (done || needs_discuss)
                    && slot.session.front.desc.as_deref() == Some("untitled")
                    && conversation_len(&slot.session) > 0
                {
                    title = true;
                }
            }
            let tail = crate::state::cached_session_tail(&configs, &slot.session);
            slot.usage.set_tail(tail);
            events.push(runtime_event_for(&path, &slot));
            events.push(EventBody::Usage(slot.usage.view(tokens)));
        }
    }
    broadcast_events(connections, &events);
    if let Some(summary) = compaction {
        apply_compaction_summary(state, connections, &path, &summary, auto_send, &control);
    } else if auto_send {
        start_auto_send(state, connections, &path);
    }
    if title {
        spawn_title_worker(state, connections, path.clone());
    }
    if let Some(generation) = retry_gen {
        spawn_retry_timer(state, connections, generation);
    }
}

fn start_auto_send(state: &SharedState, connections: &SharedConnections, path: &Path) {
    let is_current = lock(state).session_path.as_deref() == Some(path);
    if !is_current {
        return;
    }
    let outcome = prepare_send(state, SendMode::Queue);
    complete_outcome(state, connections, outcome);
}

fn complete_outcome(state: &SharedState, connections: &SharedConnections, outcome: RuntimeOutcome) {
    match outcome.result {
        Ok(events) => broadcast_events(connections, &events),
        Err(message) => broadcast(
            connections,
            &Message::Event(EventBody::Error { id: None, message }),
        ),
    }
    if let Some(follow) = outcome.follow_up {
        spawn_follow_up(follow, state, connections);
    }
}

fn spawn_retry_timer(state: &SharedState, connections: &SharedConnections, generation: u64) {
    let state = Arc::clone(state);
    let connections = Arc::clone(connections);
    std::thread::spawn(move || {
        std::thread::sleep(RETRY_DELAY);
        let proceed = {
            let mut guard = lock(&state);
            let (live, compacting) = (guard.runtime.live, guard.runtime.compacting);
            let Some(retry) = guard.runtime.retry.as_mut() else {
                return;
            };
            if !retry.active || retry.generation != generation || live || compacting {
                return;
            }
            if !retry.can_retry() {
                retry.active = false;
                return;
            }
            retry.tried = retry.tried.saturating_add(1);
            true
        };
        if proceed {
            let outcome = prepare_retry(&state);
            complete_outcome(&state, &connections, outcome);
        }
    });
}

fn run_compact_worker(
    state: &SharedState,
    connections: &SharedConnections,
    path: PathBuf,
    request: CompactRequest,
    control: Arc<StreamControl>,
    continue_after: bool,
) {
    let storage = lock(state).storage.clone();
    let mut emitter = BufferEmitter::default();
    let outcome = agent::compact(&storage, &request, &control, &mut emitter);
    let stopped = control.is_cancelled() || matches!(&outcome, Ok(RunOutcome::Stopped));
    let error = outcome.err();
    let summary = emitter.buffer;
    if stopped {
        let mut guard = lock(&state);
        if let Some(slot) = guard.slot_mut(&path)
            && slot_has_control(&slot, &control)
        {
            slot.runtime.compacting = false;
            slot.runtime.control = None;
            let event = runtime_event_for(&path, &slot);
            drop(guard);
            broadcast(connections, &Message::Event(event));
        }
        return;
    }
    if let Some(message) = error {
        let mut guard = lock(&state);
        if let Some(slot) = guard.slot_mut(&path)
            && slot_has_control(&slot, &control)
        {
            slot.runtime.compacting = false;
            slot.runtime.control = None;
            slot.runtime.error = Some(message);
            slot.runtime.retry = Some(crate::state::RetryState::new(AUTO_RETRIES));
            let event = runtime_event_for(&path, &slot);
            drop(guard);
            broadcast(connections, &Message::Event(event));
        }
        return;
    }
    apply_compaction_summary(
        state,
        connections,
        &path,
        &summary,
        continue_after,
        &control,
    );
}

fn apply_compaction_summary(
    state: &SharedState,
    connections: &SharedConnections,
    path: &Path,
    raw_summary: &str,
    continue_after: bool,
    control: &Arc<StreamControl>,
) {
    if control.is_cancelled() {
        return;
    }
    let cleaned = strip_dsml_markup(raw_summary.trim());
    let summary = cleaned.trim();
    if summary.is_empty() {
        fail_runtime(
            state,
            connections,
            path,
            "Compaction returned an empty summary".to_string(),
            control,
        );
        return;
    }
    let Some(name) = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
    else {
        fail_runtime(
            state,
            connections,
            path,
            "Session path has no file name".to_string(),
            control,
        );
        return;
    };
    let (session, storage, configs) = {
        let mut guard = lock(state);
        let matches = {
            let Some(slot) = guard.slot_mut(path) else {
                return;
            };
            slot_has_control(&slot, control)
        };
        if !matches {
            return;
        }
        let session = if guard.session_path.as_deref() == Some(path) {
            guard.session.clone()
        } else {
            guard
                .tasks
                .get(path)
                .map(|task| task.session.clone())
                .unwrap_or_default()
        };
        (session, guard.storage.clone(), guard.mcp_configs.clone())
    };
    let parent = path.file_stem().map_or_else(
        || {
            session
                .front
                .desc
                .clone()
                .unwrap_or_else(|| "rin".to_string())
        },
        |stem| stem.to_string_lossy().into_owned(),
    );
    let Some(opening) = reload_compacted_opening(&session, &storage, control) else {
        return;
    };
    if control.is_cancelled() {
        return;
    }
    let compacted = compacted_session(
        &session,
        summary,
        name,
        parent,
        session.input.clone(),
        opening,
    );
    let tail = crate::state::cached_session_tail(&configs, &compacted);
    if control.is_cancelled() {
        return;
    }
    let mut events = Vec::new();
    let mut failure = None;
    {
        let mut guard = lock(state);
        let tokens = guard.window_tokens();
        if let Some(slot) = guard.slot_mut(path)
            && slot_has_control(&slot, control)
            && !control.is_cancelled()
        {
            match archive_session(path) {
                Ok(archived) => {
                    if let Err(error) = save_session(&compacted, path) {
                        let _ = fs::rename(&archived, path);
                        failure = Some(format!("Cannot save session: {error}"));
                    } else {
                        *slot.session = compacted.clone();
                        slot.usage.reset(&slot.session);
                        slot.usage.set_tail(tail);
                        slot.runtime.live = false;
                        slot.runtime.compacting = false;
                        slot.runtime.control = None;
                        slot.runtime.preparing = None;
                        slot.runtime.pending_confirm = None;
                        slot.runtime.pending_question = None;
                        slot.runtime.pending_compaction = None;
                        slot.runtime.error = None;
                        slot.runtime.retry = None;
                        events.push(EventBody::Session {
                            path: Some(path.to_path_buf()),
                            change: SessionChange::Replace(compacted),
                        });
                        events.push(runtime_event_for(path, &slot));
                        events.push(EventBody::Usage(slot.usage.view(tokens)));
                    }
                }
                Err(message) => failure = Some(message),
            }
        }
    }
    if let Some(message) = failure {
        fail_runtime(state, connections, path, message, control);
        return;
    }
    if events.is_empty() {
        return;
    }
    if let Some(root) = storage.sessions_dir()
        && let Ok(nodes) = list_sessions(root)
    {
        let mut guard = lock(state);
        guard.tree.clone_from(&nodes);
        drop(guard);
        events.push(EventBody::Tree { nodes });
    }
    broadcast_events(connections, &events);
    if continue_after {
        start_auto_send(state, connections, path);
    }
}

fn fail_runtime(
    state: &SharedState,
    connections: &SharedConnections,
    path: &Path,
    message: String,
    control: &Arc<StreamControl>,
) {
    let mut guard = lock(&state);
    if let Some(slot) = guard.slot_mut(path)
        && slot_has_control(&slot, control)
    {
        slot.runtime.live = false;
        slot.runtime.compacting = false;
        slot.runtime.control = None;
        slot.runtime.error = Some(message);
        let event = runtime_event_for(path, &slot);
        drop(guard);
        broadcast(connections, &Message::Event(event));
    }
}

fn compacted_session(
    session: &Session,
    summary: &str,
    name: String,
    parent: String,
    input: String,
    opening: Vec<Element>,
) -> Session {
    let round = session
        .elements
        .iter()
        .filter_map(|element| element.round)
        .max()
        .unwrap_or(0);
    let recent = recent_context_elements(session);
    let mut compacted = Session::new(session.front.clone());
    compacted.input = input;
    compacted.front.desc = Some(name);
    compacted.front.fork = Some(ForkInfo { parent, round });
    compacted.elements = opening;
    compacted.push(
        ElementKind::Hint,
        Some(1),
        hint_body(COMPACTED_CONTEXT_TITLE, summary),
    );
    compacted.elements.extend(recent);
    compacted.push(
        ElementKind::Hint,
        Some(1),
        hint_body(COMPACTED_NOTICE_TITLE, COMPACTED_NOTICE_BODY),
    );
    compacted
}

/// Reloads opening instructions, skills and active MCP usage for a compacted session.
///
/// Returns `None` when cancellation is requested before finishing the reload.
fn reload_compacted_opening(
    session: &Session,
    storage: &Storage,
    control: &StreamControl,
) -> Option<Vec<Element>> {
    if control.is_cancelled() {
        return None;
    }
    let mut opening = match build_opening(&session.front.projects, storage.home()) {
        Ok(elements) => elements,
        Err(error) => {
            eprintln!("rin: backend: cannot reload opening context: {error}");
            vec![default_prompt_element()]
        }
    };
    if control.is_cancelled() {
        return None;
    }
    let previous = mcp_usage_bodies(session);
    for name in session.mcp_servers() {
        if control.is_cancelled() {
            return None;
        }
        if !mcp::server_exists(storage, &name) {
            continue;
        }
        let body = match mcp::usage_for_server_without_start(storage, &name, control.cancel_token())
        {
            Ok(body) => body,
            Err(error) => {
                if control.is_cancelled() {
                    return None;
                }
                previous.get(&name).cloned().unwrap_or_else(|| {
                    format!("MCP server `{name}` is currently unavailable: {error}")
                })
            }
        };
        if control.is_cancelled() {
            return None;
        }
        opening.push(Element::new(ElementKind::Mcp, None, body).with_mcp(McpRef { server: name }));
    }
    Some(opening)
}

/// Collects the last body of each MCP server from legacy elements and tail hints.
fn mcp_usage_bodies(session: &Session) -> BTreeMap<String, String> {
    let mut bodies = BTreeMap::new();
    for element in &session.elements {
        let Some(reference) = &element.mcp else {
            continue;
        };
        match element.kind {
            ElementKind::Mcp => {
                bodies.insert(reference.server.clone(), element.body.clone());
            }
            ElementKind::Hint => {
                let (title, detail) = split_hint_body(&element.body);
                if title.starts_with(MCP_UNLOADED_HINT_PREFIX) {
                    bodies.remove(&reference.server);
                } else if title.starts_with(MCP_LOADED_HINT_PREFIX) && !detail.is_empty() {
                    bodies.insert(reference.server.clone(), detail.to_string());
                }
            }
            _ => {}
        }
    }
    bodies
}

/// Returns the recent elements preserved after compaction with long terminal output trimmed.
fn recent_context_elements(session: &Session) -> Vec<Element> {
    let history: Vec<&Element> = session
        .elements
        .iter()
        .skip_while(|element| {
            matches!(
                element.kind,
                ElementKind::System | ElementKind::Skills | ElementKind::Mcp
            )
        })
        .filter(|element| !is_compaction_scaffold(element) && !is_reloadable_state_hint(element))
        .collect();
    if history.is_empty() {
        return Vec::new();
    }
    let mut start = history.len().saturating_sub(RECENT_ELEMENTS_MAX);
    while start > 0 && matches!(history[start].kind, ElementKind::ToolResult) {
        start -= 1;
    }
    history[start..]
        .iter()
        .map(|element| trim_recent_terminal_output((*element).clone()))
        .collect()
}

/// Returns whether a hint is the summary or notice a previous compaction appended.
fn is_compaction_scaffold(element: &Element) -> bool {
    if element.kind != ElementKind::Hint {
        return false;
    }
    let (title, _) = split_hint_body(&element.body);
    title == COMPACTED_CONTEXT_TITLE || title == COMPACTED_NOTICE_TITLE
}

/// Returns whether a project or MCP state hint is rebuilt into the opening by compaction.
fn is_reloadable_state_hint(element: &Element) -> bool {
    if element.kind != ElementKind::Hint {
        return false;
    }
    let (title, _) = split_hint_body(&element.body);
    [
        PROJECT_LOADED_HINT_PREFIX,
        PROJECT_UNLOADED_HINT_PREFIX,
        MCP_LOADED_HINT_PREFIX,
        MCP_UNLOADED_HINT_PREFIX,
    ]
    .iter()
    .any(|prefix| title.starts_with(prefix))
}

/// Trims the beginning of a long terminal result while keeping its summary and tail.
fn trim_recent_terminal_output(mut element: Element) -> Element {
    if element.kind != ElementKind::ToolResult {
        return element;
    }
    let Some((summary, output)) = element.body.split_once('\n') else {
        return element;
    };
    if summary.split_whitespace().next() != Some("terminal") {
        return element;
    }
    let count = output.chars().count();
    if count <= RECENT_TERMINAL_OUTPUT_CHARS {
        return element;
    }
    let tail: String = output
        .chars()
        .skip(count - RECENT_TERMINAL_OUTPUT_CHARS)
        .collect();
    element.body = format!("{summary}\n{EARLIER_TERMINAL_OUTPUT_REMOVED}\n{tail}");
    element
}

fn conversation_excerpt(session: &Session) -> String {
    let mut excerpt = String::new();
    let mut length = 0_usize;
    for element in &session.elements {
        let label = match element.kind {
            ElementKind::User => "User",
            ElementKind::Assistant => "Assistant",
            _ => continue,
        };
        let body = strip_ansi(element.body.trim());
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        if !excerpt.is_empty() {
            excerpt.push_str("\n\n");
        }
        excerpt.push_str(label);
        excerpt.push_str(": ");
        excerpt.push_str(body);
        length += label.len() + 2 + body.chars().count();
        if length >= TITLE_EXCERPT_CHARS {
            break;
        }
    }
    excerpt.chars().take(TITLE_EXCERPT_CHARS).collect()
}

fn clean_title(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut text = line.trim_matches(|c: char| matches!(c, '#' | '*' | ' '));
    for prefix in ["Title:", "title:", "TITLE:"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim();
            break;
        }
    }
    let text = text.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '`' | '\u{201c}' | '\u{201d}' | '\u{2018}' | '\u{2019}' | '*' | '#' | ' '
        )
    });
    let mut cleaned = String::new();
    let mut last_space = false;
    for ch in text.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            ' '
        } else {
            ch
        };
        if ch.is_whitespace() {
            if !last_space && !cleaned.is_empty() {
                cleaned.push(' ');
                last_space = true;
            }
        } else {
            cleaned.push(ch);
            last_space = false;
        }
    }
    let cleaned: String = cleaned
        .trim_matches(|c: char| c == '.' || c == ' ')
        .chars()
        .take(TITLE_MAX_CHARS)
        .collect();
    let cleaned = cleaned
        .trim_matches(|c: char| c == '.' || c == ' ')
        .to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn spawn_title_worker(state: &SharedState, connections: &SharedConnections, path: PathBuf) {
    let (request, storage) = {
        let guard = lock(state);
        if guard.session_path.as_deref() != Some(path.as_path())
            || guard.session.front.desc.as_deref() != Some("untitled")
        {
            return;
        }
        let excerpt = conversation_excerpt(&guard.session);
        if excerpt.is_empty() {
            return;
        }
        let (model, provider, reasoning_effort) = model_overrides(&guard);
        (
            CompleteRequest {
                stream_id: 1,
                messages: vec![
                    ChatMessage::system(TITLE_SYSTEM_PROMPT),
                    ChatMessage::user(&format!("Name this conversation:\n\n{excerpt}"), &[]),
                ],
                model,
                provider,
                reasoning_effort,
            },
            guard.storage.clone(),
        )
    };
    let state = Arc::clone(state);
    let connections = Arc::clone(connections);
    std::thread::spawn(move || {
        let control = StreamControl::new();
        let mut emitter = BufferEmitter::default();
        if !matches!(
            agent::complete(&storage, &request, &control, &mut emitter),
            Ok(RunOutcome::Done)
        ) {
            return;
        }
        let Some(name) = clean_title(&emitter.buffer) else {
            return;
        };
        let Some(root) = storage.sessions_dir().map(Path::to_path_buf) else {
            return;
        };
        let mut events = Vec::new();
        let mut guard = lock(&state);
        if guard.session_path.as_deref() != Some(path.as_path())
            || guard.session.front.desc.as_deref() != Some("untitled")
        {
            return;
        }
        let target = session_relative_path(&root, &path)
            .and_then(|relative| {
                relative
                    .rsplit_once('/')
                    .map(|(dir, _)| format!("{dir}/{name}"))
            })
            .unwrap_or_else(|| name.clone());
        let Ok(new_path) = rename_session(&root, &path, &target) else {
            return;
        };
        let stem = new_path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or(name);
        guard.session.front.desc = Some(stem);
        guard.session_path = Some(new_path.clone());
        let _ = save_session(&guard.session, &new_path);
        guard.session_memory.last_session = Some(new_path.clone());
        let _ = session_state::save(&storage, &guard.session_memory);
        events.push(EventBody::Session {
            path: Some(new_path),
            change: SessionChange::Replace(guard.session.clone()),
        });
        if let Ok(nodes) = list_sessions(&root) {
            guard.tree.clone_from(&nodes);
            events.push(EventBody::Tree { nodes });
        }
        drop(guard);
        broadcast_events(&connections, &events);
    });
}

struct RuntimeEmitter {
    state: SharedState,
    connections: SharedConnections,
    path: PathBuf,
    control: Arc<StreamControl>,
    queue: String,
    round_pending: bool,
    current_round: u32,
    streamed_result: Option<(usize, String, String)>,
    terminal_control: Option<Arc<TerminalControl>>,
}

impl RuntimeEmitter {
    fn new(
        state: &SharedState,
        connections: &SharedConnections,
        path: PathBuf,
        control: Arc<StreamControl>,
        queue: String,
        current_round: u32,
    ) -> Self {
        Self {
            state: Arc::clone(state),
            connections: Arc::clone(connections),
            path,
            control,
            queue,
            round_pending: false,
            current_round,
            streamed_result: None,
            terminal_control: None,
        }
    }

    fn take_round(&mut self, session: &Session) -> u32 {
        if self.round_pending {
            self.round_pending = false;
            self.current_round = session.next_round();
        }
        self.current_round
    }

    fn finish(&self, events: Vec<EventBody>) {
        broadcast_events(&self.connections, &events);
    }
}

impl Emitter for RuntimeEmitter {
    fn delta(&mut self, kind: DeltaKind, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            let tokens = guard.window_tokens();
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                let existing = match kind {
                    DeltaKind::Thinking => slot.runtime.thinking_index,
                    DeltaKind::Text => slot.runtime.assistant_index,
                };
                if let Some(index) = existing {
                    if let Some(element) = slot.session.elements.get_mut(index) {
                        element.body.push_str(text);
                    }
                    slot.usage.append(index, text);
                    events.push(EventBody::Session {
                        path: Some(self.path.clone()),
                        change: SessionChange::AppendText {
                            index,
                            text: text.to_string(),
                        },
                    });
                } else {
                    let round = self.take_round(slot.session);
                    let element_kind = match kind {
                        DeltaKind::Thinking => ElementKind::Thinking,
                        DeltaKind::Text => ElementKind::Assistant,
                    };
                    let index = slot.session.elements.len();
                    let mut element = Element::new(element_kind, Some(round), text);
                    stamp_element(&slot.session, &mut element);
                    slot.session.elements.push(element.clone());
                    slot.usage.insert(index, &element);
                    match kind {
                        DeltaKind::Thinking => slot.runtime.thinking_index = Some(index),
                        DeltaKind::Text => slot.runtime.assistant_index = Some(index),
                    }
                    events.push(EventBody::Session {
                        path: Some(self.path.clone()),
                        change: SessionChange::InsertElement { index, element },
                    });
                }
                let _ = save_slot(&slot, &self.path);
                events.push(runtime_event_for(&self.path, &slot));
                events.push(EventBody::Usage(slot.usage.view(tokens)));
            }
        }
        self.finish(events);
        Ok(())
    }

    fn round(&mut self, _index: u32) -> Result<(), String> {
        if !self.control.is_cancelled() {
            self.round_pending = true;
        }
        Ok(())
    }

    fn preparing(&mut self, tool: &str) -> Result<(), String> {
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                slot.runtime.preparing = Some(tool.to_string());
                events.push(runtime_event_for(&self.path, &slot));
            }
        }
        self.finish(events);
        Ok(())
    }

    fn tool_call(&mut self, name: &str, summary: &str, arguments: &str) -> Result<(), String> {
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            let tokens = guard.window_tokens();
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                let round = self.take_round(slot.session);
                let summary = summary.trim();
                let head = if summary.is_empty() {
                    name.to_string()
                } else {
                    format!("{name} {summary}")
                };
                let body = if arguments.trim().is_empty() {
                    head.clone()
                } else {
                    format!("{head}\n{}", arguments.trim_end())
                };
                let index = slot.session.elements.len();
                let mut element = Element::new(ElementKind::ToolCall, Some(round), body);
                stamp_element(&slot.session, &mut element);
                slot.session.elements.push(element.clone());
                slot.usage.insert(index, &element);
                events.push(EventBody::Session {
                    path: Some(self.path.clone()),
                    change: SessionChange::InsertElement { index, element },
                });
                slot.runtime.thinking_index = None;
                slot.runtime.assistant_index = None;
                slot.runtime.preparing = None;
                self.streamed_result = None;
                if name == "terminal" {
                    let running = format!("{head}, running");
                    let result_index = slot.session.elements.len();
                    let mut result =
                        Element::new(ElementKind::ToolResult, Some(round), running.clone());
                    stamp_element(&slot.session, &mut result);
                    slot.session.elements.push(result.clone());
                    slot.usage.insert(result_index, &result);
                    events.push(EventBody::Session {
                        path: Some(self.path.clone()),
                        change: SessionChange::InsertElement {
                            index: result_index,
                            element: result,
                        },
                    });
                    slot.runtime.terminal_index = Some(result_index);
                    let terminal_control = Arc::new(TerminalControl::default());
                    slot.runtime.terminal_control = Some(Arc::clone(&terminal_control));
                    self.terminal_control = Some(terminal_control);
                    self.streamed_result = Some((result_index, running, String::new()));
                } else {
                    slot.runtime.terminal_index = None;
                    slot.runtime.terminal_control = None;
                    self.terminal_control = None;
                }
                let _ = save_slot(&slot, &self.path);
                events.push(runtime_event_for(&self.path, &slot));
                events.push(EventBody::Usage(slot.usage.view(tokens)));
            }
        }
        self.finish(events);
        Ok(())
    }

    fn tool_output(&mut self, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let Some((index, summary, output)) = self.streamed_result.as_mut() else {
            return Ok(());
        };
        output.clear();
        output.push_str(text);
        let body = tool_result_body(summary, output);
        let result_index = *index;
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            let tokens = guard.window_tokens();
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                if let Some(element) = slot.session.elements.get_mut(result_index) {
                    element.body = body.clone();
                    let element = element.clone();
                    slot.usage.replace(result_index, &element);
                    events.push(EventBody::Session {
                        path: Some(self.path.clone()),
                        change: SessionChange::UpdateElement {
                            index: result_index,
                            element,
                        },
                    });
                }
                events.push(EventBody::Usage(slot.usage.view(tokens)));
            }
        }
        self.finish(events);
        Ok(())
    }

    fn terminal_view(&mut self, view: &TerminalView) -> Result<(), String> {
        if self.control.is_cancelled() {
            return Ok(());
        }
        let Some((index, _, _)) = self.streamed_result.as_ref() else {
            return Ok(());
        };
        self.finish(vec![EventBody::Terminal {
            path: Some(self.path.clone()),
            index: *index,
            view: view.clone(),
        }]);
        Ok(())
    }

    fn terminal_control(&self) -> Option<Arc<TerminalControl>> {
        self.terminal_control.clone()
    }

    fn tool_result(
        &mut self,
        name: &str,
        ok: bool,
        summary: &str,
        output: &str,
        file: Option<&rin_core::FileStamp>,
        timing: Option<Timing>,
    ) -> Result<(), String> {
        let read_hint = !ok && is_read_before_write_failure(name, output);
        let body = if read_hint {
            hint_body(READ_BEFORE_WRITE_HINT, &strip_ansi(output))
        } else {
            tool_result_body(summary, output)
        };
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            let tokens = guard.window_tokens();
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                slot.runtime.preparing = None;
                slot.runtime.thinking_index = None;
                slot.runtime.assistant_index = None;
                slot.runtime.terminal_index = None;
                slot.runtime.terminal_control = None;
                self.terminal_control = None;
                if let Some((index, _, _)) = self.streamed_result.take() {
                    if let Some(element) = slot.session.elements.get_mut(index) {
                        element.body = body;
                        if let Some(stamp) = file {
                            element.file = Some(stamp.clone());
                        }
                        if let Some(timing) = timing {
                            element.timing = Some(timing);
                        }
                        let element = element.clone();
                        slot.usage.replace(index, &element);
                        events.push(EventBody::Session {
                            path: Some(self.path.clone()),
                            change: SessionChange::UpdateElement { index, element },
                        });
                    }
                } else {
                    let round = self.take_round(slot.session);
                    let kind = if read_hint {
                        ElementKind::Hint
                    } else {
                        ElementKind::ToolResult
                    };
                    let index = slot.session.elements.len();
                    let mut element = Element::new(kind, Some(round), body);
                    if let Some(stamp) = file {
                        element.file = Some(stamp.clone());
                    }
                    if let Some(timing) = timing {
                        element.timing = Some(timing);
                    } else {
                        stamp_element(&slot.session, &mut element);
                    }
                    slot.session.elements.push(element.clone());
                    slot.usage.insert(index, &element);
                    events.push(EventBody::Session {
                        path: Some(self.path.clone()),
                        change: SessionChange::InsertElement { index, element },
                    });
                }
                let _ = save_slot(&slot, &self.path);
                events.push(runtime_event_for(&self.path, &slot));
                events.push(EventBody::Usage(slot.usage.view(tokens)));
            }
        }
        self.finish(events);
        Ok(())
    }

    fn hint(&mut self, body: &str) -> Result<(), String> {
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            let tokens = guard.window_tokens();
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                let index = slot.session.elements.len();
                let mut element = Element::new(ElementKind::Hint, None, body);
                stamp_element(&slot.session, &mut element);
                slot.session.elements.push(element.clone());
                slot.usage.insert(index, &element);
                events.push(EventBody::Session {
                    path: Some(self.path.clone()),
                    change: SessionChange::InsertElement { index, element },
                });
                let _ = save_slot(&slot, &self.path);
                events.push(EventBody::Usage(slot.usage.view(tokens)));
            }
        }
        self.finish(events);
        Ok(())
    }

    fn compacted(&mut self, summary: &str) -> Result<(), String> {
        let shared = Arc::clone(&self.state);
        let mut guard = lock(&shared);
        if let Some(slot) = guard.slot_mut(&self.path.clone()) {
            slot.runtime.pending_compaction = Some(summary.to_string());
        }
        Ok(())
    }

    fn question(&mut self, body: &str) -> Result<(), String> {
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            let tokens = guard.window_tokens();
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                let round = slot.session.next_round();
                let index = slot.session.elements.len();
                let mut element = Element::new(ElementKind::Question, Some(round), body);
                stamp_element(&slot.session, &mut element);
                slot.session.elements.push(element.clone());
                slot.usage.insert(index, &element);
                slot.runtime.preparing = None;
                slot.runtime.thinking_index = None;
                slot.runtime.assistant_index = None;
                slot.runtime.terminal_index = None;
                slot.runtime.terminal_control = None;
                slot.runtime.pending_question = Some(index);
                events.push(EventBody::Session {
                    path: Some(self.path.clone()),
                    change: SessionChange::InsertElement { index, element },
                });
                let _ = save_slot(&slot, &self.path);
                events.push(runtime_event_for(&self.path, &slot));
                events.push(EventBody::Usage(slot.usage.view(tokens)));
            }
        }
        self.finish(events);
        Ok(())
    }

    fn queue(&mut self, content: &str) -> Result<(), String> {
        if self.control.is_cancelled() {
            return Ok(());
        }
        self.queue = content.to_string();
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(());
            }
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                slot.session.input = content.to_string();
                let _ = save_slot(&slot, &self.path);
                events.push(EventBody::Session {
                    path: Some(self.path.clone()),
                    change: SessionChange::SetInput {
                        text: content.to_string(),
                    },
                });
            }
        }
        self.finish(events);
        Ok(())
    }

    fn confirm(&mut self, title: &str, detail: &str) -> Result<Decision, String> {
        if self.control.is_cancelled() {
            return Ok(Decision::Cancelled);
        }
        let id = self.control.begin_confirm();
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if self.control.is_cancelled() {
                return Ok(Decision::Cancelled);
            }
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                slot.runtime.pending_confirm = Some(rin_core::ConfirmView {
                    id,
                    title: title.to_string(),
                    detail: detail.to_string(),
                });
                events.push(runtime_event_for(&self.path, &slot));
            }
        }
        self.finish(events);
        let decision = match self.control.wait_confirm(id) {
            Some(true) => Decision::Allow,
            Some(false) => Decision::Deny,
            None => Decision::Cancelled,
        };
        if self.control.is_cancelled() {
            return Ok(decision);
        }
        let mut events = Vec::new();
        {
            let shared = Arc::clone(&self.state);
            let mut guard = lock(&shared);
            if let Some(slot) = guard.slot_mut(&self.path.clone()) {
                slot.runtime.pending_confirm = None;
                events.push(runtime_event_for(&self.path, &slot));
            }
        }
        self.finish(events);
        Ok(decision)
    }
}

#[derive(Default)]
struct BufferEmitter {
    buffer: String,
}

impl Emitter for BufferEmitter {
    fn delta(&mut self, kind: DeltaKind, text: &str) -> Result<(), String> {
        if kind == DeltaKind::Text {
            self.buffer.push_str(text);
        }
        Ok(())
    }

    fn round(&mut self, _index: u32) -> Result<(), String> {
        Ok(())
    }

    fn preparing(&mut self, _tool: &str) -> Result<(), String> {
        Ok(())
    }

    fn tool_call(&mut self, _name: &str, _summary: &str, _arguments: &str) -> Result<(), String> {
        Ok(())
    }

    fn tool_result(
        &mut self,
        _name: &str,
        _ok: bool,
        _summary: &str,
        _output: &str,
        _file: Option<&rin_core::FileStamp>,
        _timing: Option<Timing>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn tool_output(&mut self, _text: &str) -> Result<(), String> {
        Ok(())
    }

    fn hint(&mut self, _body: &str) -> Result<(), String> {
        Ok(())
    }

    fn compacted(&mut self, _summary: &str) -> Result<(), String> {
        Ok(())
    }

    fn question(&mut self, _body: &str) -> Result<(), String> {
        Ok(())
    }

    fn queue(&mut self, _content: &str) -> Result<(), String> {
        Ok(())
    }

    fn confirm(&mut self, _title: &str, _detail: &str) -> Result<Decision, String> {
        Ok(Decision::Deny)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        COMPACTED_NOTICE_BODY, COMPACTED_NOTICE_TITLE, CONTINUE_HINT_BODY, CONTINUE_HINT_TITLE,
        EARLIER_TERMINAL_OUTPUT_REMOVED, FollowUp, PAUSED_HINT_BODY, PAUSED_HINT_TITLE,
        RECENT_TERMINAL_OUTPUT_CHARS, SendMode, compacted_session, prepare_send,
        reload_compacted_opening, stop,
    };
    use crate::agent::StreamControl;
    use crate::state::AppState;
    use crate::storage::Storage;
    use rin_core::{
        Attachment, AttachmentKind, COMPACTED_CONTEXT_TITLE, ChatRole, ConfirmView, Element,
        ElementKind, EventBody, MCP_LOADED_HINT_PREFIX, MCP_MANAGER_NAME, McpRef,
        PROJECT_LOADED_HINT_PREFIX, Session, SessionChange, hint_body, split_hint_body,
    };
    use std::fs;
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    fn element(kind: ElementKind, body: &str) -> Element {
        Element::new(kind, None, body)
    }

    fn paused_app(path: &std::path::Path, session: Session) -> AppState {
        AppState {
            storage: Storage::from_home(
                path.parent()
                    .and_then(std::path::Path::parent)
                    .expect("home")
                    .to_path_buf(),
            ),
            session_path: Some(path.to_path_buf()),
            session,
            ..AppState::default()
        }
    }

    #[test]
    fn pause_inserts_hint_while_idle_and_saves_it() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("pause.md");
        let state = Arc::new(Mutex::new(paused_app(&path, Session::default())));
        let outcome = stop(&state);
        let events = outcome.result.expect("pause succeeds");
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::InsertElement { element, .. },
                ..
            } if element.kind == ElementKind::Hint
        )));
        let guard = state.lock().expect("state");
        let hint = guard.session.elements.last().expect("pause hint");
        assert_eq!(hint.kind, ElementKind::Hint);
        assert_eq!(
            split_hint_body(&hint.body),
            (PAUSED_HINT_TITLE, PAUSED_HINT_BODY)
        );
        drop(guard);
        let saved = fs::read_to_string(&path).expect("saved session");
        assert!(saved.contains(PAUSED_HINT_BODY));
    }

    #[test]
    fn pause_cancels_waiting_states_and_closes_open_tool_call_before_hint() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("active.md");
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "run the tool");
        session.elements.push(Element::new(
            ElementKind::ToolCall,
            Some(2),
            "write_file notes.txt\n{}",
        ));
        let mut app = paused_app(&path, session);
        let control = Arc::new(StreamControl::new());
        app.runtime.live = true;
        app.runtime.control = Some(Arc::clone(&control));
        app.runtime.pending_confirm = Some(ConfirmView {
            id: 1,
            title: "Allow write_file?".to_string(),
            detail: "notes.txt".to_string(),
        });
        app.runtime.pending_question = Some(0);
        app.runtime.retry = Some(crate::state::RetryState::new(3));
        app.runtime.error = Some("failed".to_string());
        let state = Arc::new(Mutex::new(app));
        stop(&state);
        assert!(control.is_cancelled());
        let guard = state.lock().expect("state");
        assert!(!guard.runtime.live);
        assert!(guard.runtime.pending_confirm.is_none());
        assert!(guard.runtime.pending_question.is_none());
        assert!(guard.runtime.retry.is_none());
        assert!(guard.runtime.error.is_none());
        assert_eq!(
            guard.session.elements[guard.session.elements.len() - 2].kind,
            ElementKind::ToolResult
        );
        assert_eq!(
            guard.session.elements[guard.session.elements.len() - 1].kind,
            ElementKind::Hint
        );
        let messages = rin_core::build_chat_messages(&guard.session);
        let tool = messages.iter().rev().nth(1).expect("tool result");
        assert_eq!(tool.role, ChatRole::Tool);
        assert!(tool.text.contains("Cancelled"));
        let pause = messages.last().expect("pause message");
        assert_eq!(pause.role, ChatRole::System);
        assert!(pause.text.contains(PAUSED_HINT_BODY));
    }

    #[test]
    fn play_with_empty_queue_requests_from_existing_context() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("play.md");
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "first task");
        session.push(ElementKind::Assistant, Some(1), "first answer");
        let state = Arc::new(Mutex::new(paused_app(&path, session)));
        let outcome = prepare_send(&state, SendMode::Queue);
        let guard = state.lock().expect("state");
        assert!(guard.runtime.live);
        assert!(guard.runtime.control.is_some());
        let hint = guard.session.elements.last().expect("continue hint");
        assert_eq!(hint.kind, ElementKind::Hint);
        assert_eq!(
            split_hint_body(&hint.body),
            (CONTINUE_HINT_TITLE, CONTINUE_HINT_BODY)
        );
        drop(guard);
        let saved = fs::read_to_string(&path).expect("saved session");
        assert!(saved.contains(CONTINUE_HINT_BODY));
        let Some(FollowUp::Stream { request, .. }) = outcome.follow_up else {
            panic!("expected stream follow-up");
        };
        assert_ne!(request.messages.len(), 0);
        let context = request.messages.last().expect("context");
        assert_eq!(context.role, ChatRole::System);
        assert!(context.text.contains(CONTINUE_HINT_BODY));
    }

    #[test]
    fn continue_leaves_the_queue_alone_and_requests_from_context() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("continue.md");
        let mut session = Session {
            input: "queued follow-up".to_string(),
            ..Session::default()
        };
        session.push(ElementKind::User, Some(1), "first task");
        session.push(ElementKind::Assistant, Some(1), "first answer");
        let state = Arc::new(Mutex::new(paused_app(&path, session)));
        let outcome = prepare_send(&state, SendMode::Continue);
        assert!(outcome.result.is_ok());
        let Some(FollowUp::Stream { request, queue, .. }) = outcome.follow_up else {
            panic!("expected stream follow-up");
        };
        assert_eq!(queue, "queued follow-up");
        let guard = state.lock().expect("state");
        assert!(guard.runtime.live);
        assert_eq!(guard.session.input, "queued follow-up");
        let hint = guard.session.elements.last().expect("continue hint");
        assert_eq!(hint.kind, ElementKind::Hint);
        assert_eq!(
            split_hint_body(&hint.body),
            (CONTINUE_HINT_TITLE, CONTINUE_HINT_BODY)
        );
        assert_eq!(
            guard
                .session
                .elements
                .iter()
                .filter(|element| element.kind == ElementKind::User)
                .count(),
            1
        );
        drop(guard);
        let context = request.messages.last().expect("context");
        assert_eq!(context.role, ChatRole::System);
        assert!(context.text.contains(CONTINUE_HINT_BODY));
    }

    #[test]
    fn sends_only_the_attachments_the_message_references() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("attach.md");
        let session = Session {
            input: "look at @a1b2c3d please".to_string(),
            ..Session::default()
        };
        let first = Attachment {
            id: "a1b2c3d".to_string(),
            kind: AttachmentKind::File,
            name: "notes.txt".to_string(),
            path: "/cas/a.txt".to_string(),
            media_type: None,
        };
        let second = Attachment {
            id: "0123456".to_string(),
            kind: AttachmentKind::File,
            name: "other.txt".to_string(),
            path: "/cas/b.txt".to_string(),
            media_type: None,
        };
        let state = Arc::new(Mutex::new(AppState {
            pending_attachments: vec![first.clone()],
            attachment_registry: vec![first, second.clone()],
            ..paused_app(&path, session)
        }));
        let outcome = prepare_send(&state, SendMode::Queue);
        let events = outcome.result.expect("sends");
        let guard = state.lock().expect("state");
        let user = guard
            .session
            .elements
            .iter()
            .find(|element| element.kind == ElementKind::User)
            .expect("user element");
        assert_eq!(user.body, "look at @a1b2c3d please");
        assert_eq!(user.attachments.len(), 1);
        assert_eq!(user.attachments[0].id, "a1b2c3d");
        assert_eq!(guard.pending_attachments, Vec::new());
        assert_eq!(guard.referenced_attachments("@0123456"), vec![second]);
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Attachments(items) if items.is_empty()
        )));
    }

    #[test]
    fn sends_typed_attachment_ids_from_the_session_registry() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("typed.md");
        let session = Session {
            input: "see @a1b2c3d".to_string(),
            ..Session::default()
        };
        let attachment = Attachment {
            id: "a1b2c3d".to_string(),
            kind: AttachmentKind::Image,
            name: "shot.png".to_string(),
            path: "/cas/shot.png".to_string(),
            media_type: Some("image/png".to_string()),
        };
        let state = Arc::new(Mutex::new(AppState {
            attachment_registry: vec![attachment.clone()],
            ..paused_app(&path, session)
        }));
        let outcome = prepare_send(&state, SendMode::Queue);
        assert!(outcome.result.is_ok(), "sends with a typed reference");
        let guard = state.lock().expect("state");
        let user = guard
            .session
            .elements
            .iter()
            .find(|element| element.kind == ElementKind::User)
            .expect("user element");
        assert_eq!(user.attachments, vec![attachment]);
    }

    #[test]
    fn play_after_pause_includes_pause_hint_in_request_context() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("resume.md");
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "first task");
        let state = Arc::new(Mutex::new(paused_app(&path, session)));
        stop(&state);
        let outcome = prepare_send(&state, SendMode::Queue);
        let Some(FollowUp::Stream { request, .. }) = outcome.follow_up else {
            panic!("expected stream follow-up");
        };
        let continue_context = request.messages.last().expect("continue context");
        assert_eq!(continue_context.role, ChatRole::System);
        assert!(continue_context.text.contains(CONTINUE_HINT_BODY));
        let pause = request
            .messages
            .get(request.messages.len() - 2)
            .expect("pause context");
        assert_eq!(pause.role, ChatRole::System);
        assert!(pause.text.contains(PAUSED_HINT_BODY));
    }

    #[test]
    fn retry_does_not_add_a_continue_hint() {
        let home = tempdir().expect("temp home");
        let dir = home.path().join("sessions");
        fs::create_dir_all(&dir).expect("sessions dir");
        let path = dir.join("retry.md");
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "first task");
        let state = Arc::new(Mutex::new(paused_app(&path, session)));
        let outcome = prepare_send(&state, SendMode::Retry);
        let guard = state.lock().expect("state");
        assert!(!guard.session.elements.iter().any(|element| {
            element.kind == ElementKind::Hint && element.body.contains(CONTINUE_HINT_BODY)
        }));
        drop(guard);
        let Some(FollowUp::Stream { request, .. }) = outcome.follow_up else {
            panic!("expected stream follow-up");
        };
        assert!(
            !request
                .messages
                .iter()
                .any(|message| message.text.contains(CONTINUE_HINT_BODY))
        );
    }

    #[test]
    fn quit_command_requests_frontend_exit_without_starting_a_task() {
        let home = tempdir().expect("temp home");
        let path = home.path().join("sessions").join("test.md");
        let mut state = AppState {
            storage: Storage::from_home(home.path().to_path_buf()),
            session_path: Some(path),
            ..AppState::default()
        };
        state.session.input = "/quit;;next".to_string();
        let state = Arc::new(Mutex::new(state));
        let outcome = prepare_send(&state, SendMode::Queue);
        let events = outcome.result.expect("quit succeeds");
        assert!(events.iter().any(|event| matches!(event, EventBody::Quit)));
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::SetInput { text },
                ..
            } if text == "next"
        )));
        assert!(outcome.follow_up.is_none());
        assert_eq!(state.lock().expect("state").session.input, "next");
    }

    #[test]
    fn install_command_queues_install_and_keeps_the_remaining_queue() {
        let home = tempdir().expect("temp home");
        let path = home.path().join("sessions").join("test.md");
        let mut state = AppState {
            storage: Storage::from_home(home.path().to_path_buf()),
            session_path: Some(path),
            ..AppState::default()
        };
        state.session.input = "/install-rin;;next".to_string();
        let state = Arc::new(Mutex::new(state));
        let outcome = prepare_send(&state, SendMode::Queue);
        let events = outcome.result.expect("install command succeeds");
        assert!(!events.iter().any(|event| matches!(event, EventBody::Quit)));
        assert!(events.iter().any(|event| matches!(
            event,
            EventBody::Session {
                change: SessionChange::SetInput { text },
                ..
            } if text == "next"
        )));
        assert!(matches!(outcome.follow_up, Some(FollowUp::Install)));
        assert_eq!(state.lock().expect("state").session.input, "next");
    }

    fn opening_elements() -> Vec<Element> {
        vec![
            element(ElementKind::System, "default prompt"),
            element(ElementKind::System, "project agents"),
            element(ElementKind::Skills, "project skills"),
        ]
    }

    #[test]
    fn compaction_orders_opening_summary_recent_and_notice() {
        let mut session = Session {
            elements: opening_elements(),
            ..Session::default()
        };
        session
            .elements
            .push(element(ElementKind::User, "old user"));
        session
            .elements
            .push(element(ElementKind::Assistant, "old assistant"));
        for index in 1..=8 {
            session.elements.push(element(
                if index % 2 == 0 {
                    ElementKind::Assistant
                } else {
                    ElementKind::User
                },
                &format!("recent {index}"),
            ));
        }
        let long_output = format!(
            "REMOVED_PREFIX{}",
            "x".repeat(RECENT_TERMINAL_OUTPUT_CHARS + 500)
        );
        session.elements.push(element(
            ElementKind::ToolResult,
            &format!("terminal echo big, exit 0\n{long_output}"),
        ));
        session
            .elements
            .push(element(ElementKind::Assistant, "final answer"));
        let compacted = compacted_session(
            &session,
            "handoff summary",
            "name".to_string(),
            "parent".to_string(),
            String::new(),
            opening_elements(),
        );
        assert_eq!(&compacted.elements[..3], &opening_elements()[..]);
        let (title, detail) = split_hint_body(&compacted.elements[3].body);
        assert_eq!(title, COMPACTED_CONTEXT_TITLE);
        assert_eq!(detail, "handoff summary");
        let recent = &compacted.elements[4..compacted.elements.len() - 1];
        assert_eq!(recent.len(), 10);
        assert_eq!(recent[0].body, "recent 1");
        assert_eq!(recent.last().expect("last recent").body, "final answer");
        let terminal = recent
            .iter()
            .find(|element| element.kind == ElementKind::ToolResult)
            .expect("terminal result");
        assert!(terminal.body.starts_with("terminal echo big, exit 0\n"));
        assert!(terminal.body.contains(EARLIER_TERMINAL_OUTPUT_REMOVED));
        assert!(!terminal.body.contains("REMOVED_PREFIX"));
        let tail_chars = terminal
            .body
            .split_once(EARLIER_TERMINAL_OUTPUT_REMOVED)
            .expect("marker")
            .1
            .trim_start_matches('\n')
            .chars()
            .count();
        assert_eq!(tail_chars, RECENT_TERMINAL_OUTPUT_CHARS);
        let notice = compacted.elements.last().expect("compaction notice");
        let (title, detail) = split_hint_body(&notice.body);
        assert_eq!(title, COMPACTED_NOTICE_TITLE);
        assert_eq!(detail, COMPACTED_NOTICE_BODY);
    }

    #[test]
    fn compaction_filters_previous_compaction_scaffolding() {
        let mut session = Session {
            elements: opening_elements(),
            ..Session::default()
        };
        session.elements.push(element(
            ElementKind::Hint,
            &hint_body(COMPACTED_CONTEXT_TITLE, "old summary"),
        ));
        session
            .elements
            .push(element(ElementKind::User, "after old summary"));
        session.elements.push(element(
            ElementKind::Hint,
            &hint_body(COMPACTED_NOTICE_TITLE, COMPACTED_NOTICE_BODY),
        ));
        session
            .elements
            .push(element(ElementKind::Assistant, "latest reply"));
        let compacted = compacted_session(
            &session,
            "new summary",
            "name".to_string(),
            "parent".to_string(),
            String::new(),
            opening_elements(),
        );
        let summaries = compacted
            .elements
            .iter()
            .filter(|element| {
                element.kind == ElementKind::Hint
                    && split_hint_body(&element.body).0 == COMPACTED_CONTEXT_TITLE
            })
            .count();
        let notices = compacted
            .elements
            .iter()
            .filter(|element| {
                element.kind == ElementKind::Hint
                    && split_hint_body(&element.body).0 == COMPACTED_NOTICE_TITLE
            })
            .count();
        assert_eq!(summaries, 1);
        assert_eq!(notices, 1);
        assert_eq!(compacted.elements[4].body, "after old summary");
        assert_eq!(compacted.elements[5].body, "latest reply");
    }

    #[test]
    fn compaction_skips_reloaded_project_and_mcp_state_hints() {
        let mut session = Session {
            elements: opening_elements(),
            ..Session::default()
        };
        session.elements.push(element(
            ElementKind::Hint,
            &hint_body(&format!("{PROJECT_LOADED_HINT_PREFIX} /p"), "rules"),
        ));
        session.elements.push(element(ElementKind::User, "hello"));
        session.elements.push(element(
            ElementKind::Hint,
            &hint_body(&format!("{MCP_LOADED_HINT_PREFIX} m"), "usage"),
        ));
        let compacted = compacted_session(
            &session,
            "summary",
            "name".to_string(),
            "parent".to_string(),
            String::new(),
            opening_elements(),
        );
        let recent = &compacted.elements[4..compacted.elements.len() - 1];
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].body, "hello");
    }

    #[test]
    fn reloaded_opening_reads_agents_skills_and_mcp() {
        let home = tempdir().expect("temp home");
        let project = home.path().join("project");
        let skill_dir = project.join(".agents").join("skills").join("demo");
        fs::create_dir_all(&skill_dir).expect("skill dir");
        fs::write(project.join("AGENTS.md"), "fresh project rules\n").expect("agents");
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo\ndescription: Demo skill\n---\n\n# demo\n",
        )
        .expect("skill");
        let storage = Storage::from_home(home.path().to_path_buf());
        let session = Session {
            front: rin_core::FrontMatter {
                projects: vec![project.display().to_string()],
                ..rin_core::FrontMatter::default()
            },
            elements: vec![
                element(ElementKind::System, "stale default"),
                element(
                    ElementKind::Hint,
                    &hint_body(
                        &format!("{MCP_LOADED_HINT_PREFIX} {MCP_MANAGER_NAME}"),
                        "old usage",
                    ),
                )
                .with_mcp(McpRef {
                    server: MCP_MANAGER_NAME.to_string(),
                }),
            ],
            ..Session::default()
        };
        let control = StreamControl::new();
        let opening = reload_compacted_opening(&session, &storage, &control).expect("opening");
        assert_eq!(opening[0].kind, ElementKind::System);
        assert_ne!(opening[0].body, "stale default");
        assert_eq!(opening[1].kind, ElementKind::System);
        assert!(opening[1].body.contains("fresh project rules"));
        assert_eq!(opening[2].kind, ElementKind::Skills);
        assert!(opening[2].body.contains("demo"));
        let mcp = opening.last().expect("mcp usage");
        assert_eq!(mcp.kind, ElementKind::Mcp);
        assert_eq!(
            mcp.mcp.as_ref().map(|reference| reference.server.as_str()),
            Some(MCP_MANAGER_NAME)
        );
        assert!(mcp.body.contains(MCP_MANAGER_NAME));
    }
}
