//! Streamed agent loop: provider calls, tool execution and blocking questions.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rin_core::tooling::{definitions, workspace_note};
use rin_core::{
    Attachment, ChatMessage, ChatRequest, ChatRole, CompleteRequest, DeltaKind, FileStamp,
    READ_BEFORE_WRITE_HINT, Timing, canonical_tool_arguments, hint_body,
    is_read_before_write_failure, mcp, now_ms, tool_result_body, visible_assistant_text,
};
use serde_json::Value;

use crate::index;
use crate::provider::{
    self, Outcome, ProviderImage, ProviderMessage, ProviderToolCall, StreamEvent, ToolSpec,
};
use crate::tools::{self, Emitter, ToolContext};

/// Maximum model rounds in one stream before the loop stops with an error.
const MAX_STREAM_ROUNDS: u32 = 64;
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
    /// The assistant finished its turn normally.
    Done,
    /// The assistant paused to discuss a question with the user.
    NeedsDiscussed,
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
    let messages = provider_messages(&request.messages)?;
    let outcome = {
        let mut on_event = |event: StreamEvent| -> Result<(), String> {
            match event {
                StreamEvent::Text(text) => emitter.delta(DeltaKind::Text, &text),
                StreamEvent::Thinking(text) => emitter.delta(DeltaKind::Thinking, &text),
                StreamEvent::ToolCallStart { .. } | StreamEvent::ToolCallDelta { .. } => Ok(()),
            }
        };
        provider::stream_completion(
            &messages,
            &[],
            request.provider.as_deref(),
            request.model.as_deref(),
            request.reasoning_effort,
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
    let mut messages =
        with_workspace_note(provider_messages(&request.messages)?, &request.projects);
    let mut next_call_id = messages
        .iter()
        .map(|message| message.tool_calls.len())
        .sum::<usize>();
    let bindings = mcp::bindings_for(&request.mcps);
    let specs = definitions(request.permission, &bindings);
    let mut queue = request.queue.clone();
    // Only file attachments enter the tool whitelist: image paths stay visual context and
    // must not be overwritten in the CAS by file tools.
    let attachments: Vec<String> = request
        .messages
        .iter()
        .flat_map(|message| {
            message
                .attachments
                .iter()
                .filter(|attachment| !attachment.is_image())
                .map(|attachment| attachment.path.clone())
        })
        .collect();
    let mut files = file_map(&request.files);
    let mut last_command_ms = request.last_command_ms;
    let mut ctx = ToolContext {
        projects: &request.projects,
        attachments: &attachments,
        permission: request.permission,
        input_lock: request.input_lock,
        mcp: &bindings,
        queue: &mut queue,
        files: &mut files,
    };
    for round_index in 0..MAX_STREAM_ROUNDS {
        if control.is_cancelled() {
            return Ok(RunOutcome::Stopped);
        }
        emitter.round(round_index)?;
        let RoundResult {
            outcome,
            calls,
            assistant_text,
            reasoning_content,
        } = stream_round(
            &messages,
            &specs,
            request.provider.as_deref(),
            request.model.as_deref(),
            request.reasoning_effort,
            control,
            emitter,
        )?;
        if matches!(outcome, Outcome::Stopped) || control.is_cancelled() {
            return Ok(RunOutcome::Stopped);
        }
        let assistant_text = visible_assistant_text(&assistant_text).to_string();
        let reasoning_text = reasoning_content.trim();
        let reasoning = (!reasoning_text.is_empty()).then_some(reasoning_text);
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
        let mut ordered = collect_calls(calls, &mut next_call_id);
        for call in &mut ordered {
            call.arguments = canonical_tool_arguments(&call.arguments);
        }
        if ordered.is_empty() {
            return Ok(RunOutcome::Done);
        }
        if let Some(question) = ordered.iter().find(|call| call.name == "question") {
            let body = tools::format_question(&question.arguments)?;
            emitter.question(&body)?;
            return Ok(RunOutcome::NeedsDiscussed);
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
            let outcome = execute_call(call, &mut ctx, emitter, control, &mut last_command_ms)?;
            let content = provider_tool_content(&call.name, &outcome);
            messages.push(ProviderMessage::tool(&call.id, &content));
            if control.is_cancelled() {
                return Ok(RunOutcome::Stopped);
            }
        }
    }
    Err(format!("stream exceeded {MAX_STREAM_ROUNDS} rounds"))
}

fn provider_messages(messages: &[ChatMessage]) -> Result<Vec<ProviderMessage>, String> {
    let mut converted = Vec::with_capacity(messages.len());
    for message in messages {
        let provider_message = match message.role {
            ChatRole::System => ProviderMessage::system(&message.text),
            ChatRole::User => {
                let images = provider_images(&message.attachments)?;
                ProviderMessage::user_with_images(&message.text, images)
            }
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
                                arguments: canonical_tool_arguments(&call.arguments),
                            })
                            .collect(),
                    )
                }
            }
            ChatRole::Tool => ProviderMessage::tool(
                message.tool_call_id.as_deref().unwrap_or_default(),
                &message.text,
            ),
        };
        converted.push(provider_message);
    }
    Ok(converted)
}

fn provider_images(attachments: &[Attachment]) -> Result<Vec<ProviderImage>, String> {
    let mut images = Vec::new();
    for attachment in attachments
        .iter()
        .filter(|attachment| attachment.is_image())
    {
        let path = Path::new(&attachment.path);
        let bytes = fs::read(path).map_err(|error| {
            format!("cannot read attached image `{}`: {error}", attachment.path)
        })?;
        let media_type = attachment
            .media_type
            .clone()
            .or_else(|| rin_core::image_media_type(path).map(str::to_string))
            .ok_or_else(|| format!("cannot determine the image type of `{}`", attachment.path))?;
        images.push(ProviderImage {
            media_type,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        });
    }
    Ok(images)
}

fn with_workspace_note(
    mut messages: Vec<ProviderMessage>,
    projects: &[String],
) -> Vec<ProviderMessage> {
    if let Some(note) = workspace_note(projects) {
        // Request-time context belongs at the start so every turn shares the
        // same prefix; appending it after history moves it each turn and
        // breaks provider prefix caching.
        messages.insert(0, ProviderMessage::system(&note));
    }
    messages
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
    provider: Option<&str>,
    model: Option<&str>,
    effort: Option<rin_core::models::ReasoningEffort>,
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
                StreamEvent::ToolCallStart { name } => emitter.preparing(&name),
                StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                } => {
                    let mut announced = None;
                    {
                        let call = calls.entry(index).or_insert_with(|| ProviderToolCall {
                            id: String::new(),
                            name: String::new(),
                            arguments: String::new(),
                        });
                        if let Some(id) = id {
                            call.id = id;
                        }
                        if let Some(name) = name.filter(|name| !name.is_empty()) {
                            call.name.push_str(&name);
                            announced = Some(call.name.clone());
                        }
                        if let Some(arguments) = arguments {
                            call.arguments.push_str(&arguments);
                        }
                    }
                    if let Some(tool) = announced {
                        emitter.preparing(&tool)?;
                    }
                    Ok(())
                }
            }
        };
        provider::stream_completion(
            messages,
            specs,
            provider,
            model,
            effort,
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

fn file_map(files: &[FileStamp]) -> HashMap<String, String> {
    files
        .iter()
        .map(|stamp| (stamp.path.clone(), stamp.hash.clone()))
        .collect()
}

fn collect_calls(
    calls: BTreeMap<usize, ProviderToolCall>,
    next_id: &mut usize,
) -> Vec<ProviderToolCall> {
    calls
        .into_values()
        .filter(|call| !call.name.is_empty())
        .map(|mut call| {
            call.id = format!("call_{}", *next_id);
            *next_id += 1;
            call
        })
        .collect()
}

fn execute_call(
    call: &ProviderToolCall,
    ctx: &mut ToolContext<'_>,
    emitter: &mut dyn Emitter,
    control: &StreamControl,
    last_command_ms: &mut Option<u64>,
) -> Result<tools::ToolOutcome, String> {
    let started = Instant::now();
    let parsed: Result<Value, String> = serde_json::from_str(&call.arguments)
        .map_err(|error| format!("invalid tool arguments: {error}"));
    let outcome = match parsed {
        Ok(args) => {
            let summary = tools::call_summary(&call.name, &args);
            emitter.tool_call(&call.name, &summary, &call.arguments)?;
            tools::execute(&call.name, &args, ctx, emitter, control)?
        }
        Err(error) => {
            emitter.tool_call(&call.name, "", &call.arguments)?;
            tools::ToolOutcome {
                ok: false,
                summary: format!("{}, FAILED", call.name),
                output: error,
                file: None,
            }
        }
    };
    let timing = terminal_timing(call, started.elapsed(), last_command_ms);
    emitter.tool_result(
        &call.name,
        outcome.ok,
        &outcome.summary,
        &outcome.output,
        outcome.file.as_ref(),
        timing,
    )?;
    Ok(outcome)
}

fn provider_tool_content(tool: &str, outcome: &tools::ToolOutcome) -> String {
    let output = rin_core::ansi::strip_ansi(&outcome.output);
    if !outcome.ok && is_read_before_write_failure(tool, &output) {
        return hint_body(READ_BEFORE_WRITE_HINT, &output);
    }
    tool_result_body(&outcome.summary, &output)
}

fn terminal_timing(
    call: &ProviderToolCall,
    took: Duration,
    last_command_ms: &mut Option<u64>,
) -> Option<Timing> {
    if call.name != "terminal" {
        return None;
    }
    let at_ms = now_ms();
    let since_ms = last_command_ms.map(|last| at_ms.saturating_sub(last));
    let took_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
    *last_command_ms = Some(at_ms);
    Some(Timing::at(at_ms, since_ms).with_took(took_ms))
}

#[cfg(test)]
mod tests {
    use super::{collect_calls, provider_messages, provider_tool_content, with_workspace_note};
    use crate::provider::{ProviderMessage, ProviderToolCall};
    use base64::Engine as _;
    use rin_core::{Attachment, AttachmentKind, ChatMessage, ChatRole, ChatToolCall};
    use std::collections::BTreeMap;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn assigns_sequential_tool_call_ids() {
        let mut calls = BTreeMap::new();
        calls.insert(
            0,
            ProviderToolCall {
                id: "provider_0".to_string(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        );
        calls.insert(
            1,
            ProviderToolCall {
                id: "provider_1".to_string(),
                name: "terminal".to_string(),
                arguments: "{}".to_string(),
            },
        );
        let mut next_id = 3;
        let ordered = collect_calls(calls, &mut next_id);
        assert_eq!(ordered[0].id, "call_3");
        assert_eq!(ordered[1].id, "call_4");
        assert_eq!(next_id, 5);
    }

    #[test]
    fn places_workspace_note_before_existing_messages() {
        let messages = with_workspace_note(
            vec![
                ProviderMessage::system("rules"),
                ProviderMessage::user("hello"),
            ],
            &["D:\\rin".to_string()],
        );
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].role, "system");
        assert!(
            messages[0]
                .content
                .as_deref()
                .unwrap_or_default()
                .contains("Workspace context")
        );
        assert_eq!(messages[1].content.as_deref(), Some("rules"));
        assert_eq!(messages[2].content.as_deref(), Some("hello"));
    }

    #[test]
    fn formats_read_before_write_failure_as_a_hint() {
        let outcome = crate::tools::ToolOutcome {
            ok: false,
            summary: "edit_file a.rs, FAILED".to_string(),
            output: "File `a.rs` has not been read in this session. Read it with read_file before you edit it.".to_string(),
            file: None,
        };
        assert_eq!(
            provider_tool_content("edit_file", &outcome),
            "Please read before write\n\nFile `a.rs` has not been read in this session. Read it with read_file before you edit it."
        );
        let terminal = crate::tools::ToolOutcome {
            ok: false,
            summary: "terminal grep, FAILED".to_string(),
            output: "File `a.rs` has not been read in this session.".to_string(),
            file: None,
        };
        assert_eq!(
            provider_tool_content("terminal", &terminal),
            "terminal grep, FAILED\nFile `a.rs` has not been read in this session."
        );
    }

    #[test]
    fn forwards_reasoning_content_from_chat_messages() {
        let messages = provider_messages(&[ChatMessage {
            role: ChatRole::Assistant,
            text: "answer".to_string(),
            reasoning_content: Some("plan".to_string()),
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        }])
        .expect("converts");
        assert_eq!(messages[0].content.as_deref(), Some("answer"));
        assert_eq!(messages[0].reasoning_content.as_deref(), Some("plan"));
    }

    #[test]
    fn encodes_image_attachments_for_the_provider() {
        let dir = tempdir().expect("temp dir");
        let image = dir.path().join("shot.png");
        let bytes = b"\x89PNG\r\n\x1a\n";
        fs::write(&image, bytes).expect("writes image");
        let messages = provider_messages(&[ChatMessage {
            role: ChatRole::User,
            text: "look".to_string(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: vec![Attachment {
                kind: AttachmentKind::Image,
                name: "shot.png".to_string(),
                path: image.display().to_string(),
                media_type: Some("image/png".to_string()),
            }],
        }])
        .expect("converts");
        assert_eq!(messages[0].images.len(), 1);
        assert_eq!(messages[0].images[0].media_type, "image/png");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&messages[0].images[0].data)
            .expect("decodes");
        assert_eq!(decoded, bytes);

        let missing = provider_messages(&[ChatMessage {
            role: ChatRole::User,
            text: "look".to_string(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: vec![Attachment {
                kind: AttachmentKind::Image,
                name: "gone.png".to_string(),
                path: dir.path().join("gone.png").display().to_string(),
                media_type: Some("image/png".to_string()),
            }],
        }]);
        assert!(missing.is_err());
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
                    arguments: "{\"b\":1,\"a\":2}".to_string(),
                }],
                tool_call_id: None,
                attachments: Vec::new(),
            },
            ChatMessage {
                role: ChatRole::Tool,
                text: "file body".to_string(),
                reasoning_content: None,
                tool_calls: Vec::new(),
                tool_call_id: Some("call_1".to_string()),
                attachments: Vec::new(),
            },
        ])
        .expect("converts");
        assert_eq!(messages[0].role, "assistant");
        assert_eq!(messages[0].tool_calls.len(), 1);
        assert_eq!(messages[0].tool_calls[0].id, "call_1");
        assert_eq!(
            messages[0].tool_calls[0].arguments,
            "{\n  \"a\": 2,\n  \"b\": 1\n}"
        );
        assert_eq!(messages[0].reasoning_content.as_deref(), Some("plan"));
        assert_eq!(messages[1].role, "tool");
        assert_eq!(messages[1].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(messages[1].content.as_deref(), Some("file body"));
    }
}
