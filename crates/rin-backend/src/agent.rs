//! Streamed agent loop: provider calls, tool execution and blocking questions.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rin_core::{ChatMessage, ChatRequest, ChatRole, CompleteRequest, DeltaKind, home_dir, mcp};
use serde_json::Value;

use crate::index;
use crate::provider::{self, Outcome, ProviderMessage, ProviderToolCall, StreamEvent, ToolSpec};
use crate::tools::{self, Emitter, ToolContext};

/// Maximum model rounds in one stream before the loop stops with an error.
const MAX_STREAM_ROUNDS: usize = 64;
/// Longest combined tool output kept in provider message history.
const TOOL_HISTORY_OUTPUT_BUDGET: usize = 32 * 1024;
/// Marker replacing tool output elided from older rounds.
const ELIDED_TOOL_OUTPUT: &str = "[tool output omitted]";
/// User message sent when the provider stops at its length limit.
const CONTINUE_PROMPT: &str = "Continue exactly where you stopped. Do not repeat earlier content.";

struct PendingConfirm {
    id: u32,
    reply: Option<bool>,
}

#[derive(Default)]
struct ConfirmSlot {
    next_id: u32,
    pending: Option<PendingConfirm>,
}

/// Per-stream cancellation and blocking confirmation state.
pub struct StreamControl {
    cancel: AtomicBool,
    confirm: Mutex<ConfirmSlot>,
    wake: Condvar,
}

impl Default for StreamControl {
    fn default() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            confirm: Mutex::new(ConfirmSlot {
                next_id: 1,
                pending: None,
            }),
            wake: Condvar::new(),
        }
    }
}

impl StreamControl {
    /// Creates an idle stream control.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation and wakes any waiting confirmation.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.wake.notify_all();
    }

    /// Returns whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Returns the cancellation token passed to the provider stream.
    #[must_use]
    pub const fn cancel_token(&self) -> &AtomicBool {
        &self.cancel
    }

    /// Registers a pending confirmation and returns its identifier.
    pub fn begin_confirm(&self) -> u32 {
        let mut slot = lock(&self.confirm);
        let id = slot.next_id;
        slot.next_id = slot.next_id.wrapping_add(1).max(1);
        slot.pending = Some(PendingConfirm { id, reply: None });
        id
    }

    /// Delivers a confirmation reply, returning whether it matched a pending request.
    pub fn reply_confirm(&self, id: u32, allow: bool) -> bool {
        let mut slot = lock(&self.confirm);
        let Some(pending) = slot.pending.as_mut() else {
            return false;
        };
        if pending.id != id {
            return false;
        }
        pending.reply = Some(allow);
        drop(slot);
        self.wake.notify_all();
        true
    }

    /// Waits for a confirmation reply. Returns `None` when the stream is cancelled.
    pub fn wait_confirm(&self, id: u32) -> Option<bool> {
        let mut slot = lock(&self.confirm);
        loop {
            if self.is_cancelled() {
                if slot
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.id == id)
                {
                    slot.pending = None;
                }
                return None;
            }
            if let Some(pending) = slot.pending.as_ref()
                && pending.id == id
                && let Some(reply) = pending.reply
            {
                slot.pending = None;
                return Some(reply);
            }
            let (guard, _timeout) = self
                .wake
                .wait_timeout(slot, Duration::from_millis(100))
                .unwrap_or_else(PoisonError::into_inner);
            slot = guard;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How one agent stream ended.
pub enum RunOutcome {
    /// The assistant finished its turn.
    Done,
    /// The stream was cancelled.
    Stopped,
}

/// Streams one plain completion without tools or an agent loop.
///
/// # Errors
///
/// Returns an error message when the provider fails or the frame emitter fails.
pub fn complete(
    request: &CompleteRequest,
    control: &StreamControl,
    emitter: &mut dyn Emitter,
) -> Result<RunOutcome, String> {
    let messages = provider_messages(&request.messages);
    let outcome = {
        let mut on_event = |event: StreamEvent| -> Result<(), String> {
            match event {
                StreamEvent::Text(text) => emitter.delta(DeltaKind::Text, &text),
                StreamEvent::Thinking(text) => emitter.delta(DeltaKind::Thinking, &text),
                StreamEvent::ToolCallDelta { .. } => Ok(()),
            }
        };
        provider::stream_completion(
            &messages,
            &[],
            request.model.as_deref(),
            control.cancel_token(),
            &mut on_event,
        )?
    };
    if matches!(outcome, Outcome::Stopped) || control.is_cancelled() {
        Ok(RunOutcome::Stopped)
    } else {
        Ok(RunOutcome::Done)
    }
}

/// Runs the provider/tool loop for one chat request.
///
/// # Errors
///
/// Returns an error message when the provider fails, the frame emitter fails
/// or the tool loop exceeds its round limit.
pub fn run(
    request: &ChatRequest,
    control: &StreamControl,
    emitter: &mut dyn Emitter,
) -> Result<RunOutcome, String> {
    index::ensure_started(&request.projects);
    let mut messages = provider_messages(&request.messages);
    if let Some(note) = tools::workspace_note(&request.projects) {
        messages.push(ProviderMessage::system(&note));
    }
    let bindings = mcp::bindings(&request.projects, home_dir().as_deref());
    let specs = tools::definitions(request.permission, &bindings);
    let mut queue = request.queue.clone();
    let mut ctx = ToolContext {
        projects: &request.projects,
        permission: request.permission,
        input_lock: request.input_lock,
        mcp: &bindings,
        queue: &mut queue,
    };
    for round in 0..MAX_STREAM_ROUNDS {
        if control.is_cancelled() {
            return Ok(RunOutcome::Stopped);
        }
        let RoundResult {
            outcome,
            calls,
            assistant_text,
            reasoning_content,
        } = stream_round(
            &messages,
            &specs,
            request.model.as_deref(),
            control,
            emitter,
        )?;
        if matches!(outcome, Outcome::Stopped) || control.is_cancelled() {
            return Ok(RunOutcome::Stopped);
        }
        let reasoning = (!reasoning_content.is_empty()).then_some(reasoning_content.as_str());
        if matches!(outcome, Outcome::Length) {
            if !assistant_text.is_empty() || reasoning.is_some() {
                messages.push(ProviderMessage::assistant_with_reasoning(
                    &assistant_text,
                    reasoning,
                ));
            }
            messages.push(ProviderMessage::user(CONTINUE_PROMPT));
            continue;
        }
        let ordered = collect_calls(calls, round);
        if ordered.is_empty() {
            return Ok(RunOutcome::Done);
        }
        if let Some(question) = ordered.iter().find(|call| call.name == "question") {
            let body = tools::format_question(&question.arguments)?;
            emitter.question(&body)?;
            return Ok(RunOutcome::Done);
        }
        messages.push(ProviderMessage::assistant_tool_calls(
            &assistant_text,
            reasoning,
            ordered.clone(),
        ));
        for call in &ordered {
            if control.is_cancelled() {
                return Ok(RunOutcome::Stopped);
            }
            let outcome = execute_call(call, &mut ctx, emitter, control)?;
            messages.push(ProviderMessage::tool(
                &call.id,
                &format!("{}\n{}", outcome.summary, outcome.output),
            ));
            if control.is_cancelled() {
                return Ok(RunOutcome::Stopped);
            }
        }
        trim_tool_outputs(&mut messages, TOOL_HISTORY_OUTPUT_BUDGET);
    }
    Err(format!("stream exceeded {MAX_STREAM_ROUNDS} rounds"))
}

fn provider_messages(messages: &[ChatMessage]) -> Vec<ProviderMessage> {
    let mut provider = messages
        .iter()
        .map(|message| match message.role {
            ChatRole::System => ProviderMessage::system(&message.text),
            ChatRole::User => ProviderMessage::user(&message.text),
            ChatRole::Assistant => {
                if message.tool_calls.is_empty() {
                    ProviderMessage::assistant_with_reasoning(
                        &message.text,
                        message.reasoning_content.as_deref(),
                    )
                } else {
                    ProviderMessage::assistant_tool_calls(
                        &message.text,
                        message.reasoning_content.as_deref(),
                        message
                            .tool_calls
                            .iter()
                            .map(|call| ProviderToolCall {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.clone(),
                            })
                            .collect(),
                    )
                }
            }
            ChatRole::Tool => ProviderMessage::tool(
                message.tool_call_id.as_deref().unwrap_or_default(),
                &message.text,
            ),
        })
        .collect::<Vec<_>>();
    trim_tool_outputs(&mut provider, TOOL_HISTORY_OUTPUT_BUDGET);
    provider
}

struct RoundResult {
    outcome: Outcome,
    calls: BTreeMap<usize, ProviderToolCall>,
    assistant_text: String,
    reasoning_content: String,
}

fn stream_round(
    messages: &[ProviderMessage],
    specs: &[ToolSpec],
    model: Option<&str>,
    control: &StreamControl,
    emitter: &mut dyn Emitter,
) -> Result<RoundResult, String> {
    let mut calls: BTreeMap<usize, ProviderToolCall> = BTreeMap::new();
    let mut assistant_text = String::new();
    let mut reasoning_content = String::new();
    let outcome = {
        let mut on_event = |event: StreamEvent| -> Result<(), String> {
            match event {
                StreamEvent::Text(text) => {
                    assistant_text.push_str(&text);
                    emitter.delta(DeltaKind::Text, &text)
                }
                StreamEvent::Thinking(text) => {
                    reasoning_content.push_str(&text);
                    emitter.delta(DeltaKind::Thinking, &text)
                }
                StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                } => {
                    let call = calls.entry(index).or_insert_with(|| ProviderToolCall {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                    if let Some(id) = id {
                        call.id = id;
                    }
                    if let Some(name) = name {
                        call.name.push_str(&name);
                    }
                    if let Some(arguments) = arguments {
                        call.arguments.push_str(&arguments);
                    }
                    Ok(())
                }
            }
        };
        provider::stream_completion(
            messages,
            specs,
            model,
            control.cancel_token(),
            &mut on_event,
        )?
    };
    Ok(RoundResult {
        outcome,
        calls,
        assistant_text,
        reasoning_content,
    })
}

fn trim_tool_outputs(messages: &mut [ProviderMessage], budget: usize) {
    let mut remaining = budget;
    for message in messages.iter_mut().rev() {
        if message.tool_call_id.is_none() {
            continue;
        }
        let Some(content) = message.content.as_mut() else {
            continue;
        };
        if content.ends_with(ELIDED_TOOL_OUTPUT) {
            remaining = remaining.saturating_sub(content.len());
            continue;
        }
        if content.len() <= remaining {
            remaining -= content.len();
            continue;
        }
        let summary = content.lines().next().unwrap_or_default().trim();
        *content = format!("{summary}\n{ELIDED_TOOL_OUTPUT}");
        remaining = remaining.saturating_sub(content.len());
    }
}

fn collect_calls(calls: BTreeMap<usize, ProviderToolCall>, round: usize) -> Vec<ProviderToolCall> {
    calls
        .into_values()
        .enumerate()
        .map(|(offset, mut call)| {
            if call.id.is_empty() {
                call.id = format!("call_{round}_{offset}");
            }
            call
        })
        .filter(|call| !call.name.is_empty())
        .collect()
}

fn execute_call(
    call: &ProviderToolCall,
    ctx: &mut ToolContext<'_>,
    emitter: &mut dyn Emitter,
    control: &StreamControl,
) -> Result<tools::ToolOutcome, String> {
    let parsed: Result<Value, String> = serde_json::from_str(&call.arguments)
        .map_err(|error| format!("invalid tool arguments: {error}"));
    match parsed {
        Ok(args) => {
            let summary = tools::call_summary(&call.name, &args);
            let pretty =
                serde_json::to_string_pretty(&args).unwrap_or_else(|_| call.arguments.clone());
            emitter.tool_call(&call.name, &summary, &pretty)?;
            let outcome = tools::execute(&call.name, &args, ctx, emitter, control)?;
            emitter.tool_result(&call.name, outcome.ok, &outcome.summary, &outcome.output)?;
            Ok(outcome)
        }
        Err(error) => {
            emitter.tool_call(&call.name, "", &call.arguments)?;
            emitter.tool_result(&call.name, false, &format!("{}, FAILED", call.name), &error)?;
            Ok(tools::ToolOutcome {
                ok: false,
                summary: format!("{}, FAILED", call.name),
                output: error,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ELIDED_TOOL_OUTPUT, TOOL_HISTORY_OUTPUT_BUDGET, provider_messages, trim_tool_outputs,
    };
    use crate::provider::ProviderMessage;
    use rin_core::{ChatMessage, ChatRole, ChatToolCall};

    #[test]
    fn keeps_recent_tool_outputs_and_elides_older_ones() {
        let mut messages = vec![
            ProviderMessage::user("question"),
            ProviderMessage::tool("call_1", "read a, 1 line\nfirst output"),
            ProviderMessage::tool("call_2", "read b, 1 line\nsecond output"),
            ProviderMessage::assistant("answer"),
        ];
        let budget = 32;
        trim_tool_outputs(&mut messages, budget);

        let first = messages[1].content.as_deref().unwrap_or_default();
        let second = messages[2].content.as_deref().unwrap_or_default();
        assert_eq!(second, "read b, 1 line\nsecond output");
        assert_eq!(first, format!("read a, 1 line\n{ELIDED_TOOL_OUTPUT}"));
        assert_eq!(messages[0].content.as_deref(), Some("question"));
        assert_eq!(messages[3].content.as_deref(), Some("answer"));
    }

    #[test]
    fn forwards_reasoning_content_from_chat_messages() {
        let messages = provider_messages(&[ChatMessage {
            role: ChatRole::Assistant,
            text: "answer".to_string(),
            reasoning_content: Some("plan".to_string()),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }]);
        assert_eq!(messages[0].content.as_deref(), Some("answer"));
        assert_eq!(messages[0].reasoning_content.as_deref(), Some("plan"));
    }

    #[test]
    fn forwards_tool_calls_and_results_from_chat_messages() {
        let messages = provider_messages(&[
            ChatMessage {
                role: ChatRole::Assistant,
                text: "Checking".to_string(),
                reasoning_content: Some("plan".to_string()),
                tool_calls: vec![ChatToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments: "{}".to_string(),
                }],
                tool_call_id: None,
            },
            ChatMessage {
                role: ChatRole::Tool,
                text: "file body".to_string(),
                reasoning_content: None,
                tool_calls: Vec::new(),
                tool_call_id: Some("call_1".to_string()),
            },
        ]);
        assert_eq!(messages[0].role, "assistant");
        assert_eq!(messages[0].tool_calls.len(), 1);
        assert_eq!(messages[0].tool_calls[0].id, "call_1");
        assert_eq!(messages[0].reasoning_content.as_deref(), Some("plan"));
        assert_eq!(messages[1].role, "tool");
        assert_eq!(messages[1].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(messages[1].content.as_deref(), Some("file body"));
    }

    #[test]
    fn trims_tool_outputs_when_converting_chat_messages() {
        let long = format!(
            "read a, 1 line\n{}",
            "a".repeat(TOOL_HISTORY_OUTPUT_BUDGET * 2)
        );
        let messages = provider_messages(&[
            ChatMessage {
                role: ChatRole::Tool,
                text: long,
                reasoning_content: None,
                tool_calls: Vec::new(),
                tool_call_id: Some("call_1".to_string()),
            },
            ChatMessage {
                role: ChatRole::Tool,
                text: "newest".to_string(),
                reasoning_content: None,
                tool_calls: Vec::new(),
                tool_call_id: Some("call_2".to_string()),
            },
        ]);
        assert_eq!(
            messages[0].content.as_deref(),
            Some(format!("read a, 1 line\n{ELIDED_TOOL_OUTPUT}").as_str())
        );
        assert_eq!(messages[1].content.as_deref(), Some("newest"));
    }

    #[test]
    fn keeps_tool_outputs_that_fit_the_budget() {
        let mut messages = vec![ProviderMessage::tool(
            "call_1",
            "read a, 1 line\nfirst output",
        )];
        trim_tool_outputs(&mut messages, TOOL_HISTORY_OUTPUT_BUDGET);
        assert_eq!(
            messages[0].content.as_deref(),
            Some("read a, 1 line\nfirst output")
        );
    }
}
