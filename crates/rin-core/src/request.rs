//! Provider-neutral chat request messages built from session elements.

use crate::ansi::strip_ansi;
use crate::attachments::Attachment;
use crate::document::{
    Element, ElementKind, FileStamp, InputLock, Permission, Session, truncate_tool_result,
};
use crate::models::ReasoningEffort;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Marker used when a tool call was interrupted before its result arrived.
const MISSING_TOOL_RESULT: &str = "[tool result missing]";

/// Role of a chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    /// System prompt or skill index.
    System,
    /// User message or answer.
    User,
    /// Assistant reply, reasoning, tool call or question.
    Assistant,
    /// Tool result.
    Tool,
}

/// One tool call carried by an assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatToolCall {
    /// Tool call identifier matched by one tool result message.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Raw JSON arguments.
    pub arguments: String,
}

/// One provider-neutral chat message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Message role.
    pub role: ChatRole,
    /// Message text as Markdown.
    pub text: String,
    /// Model reasoning paired with an assistant message, when the source
    /// element carried a thinking block.
    #[serde(default)]
    pub reasoning_content: Option<String>,
    /// Tool calls carried by an assistant message.
    #[serde(default)]
    pub tool_calls: Vec<ChatToolCall>,
    /// Tool call identifier for a tool result message.
    #[serde(default)]
    pub tool_call_id: Option<String>,
    /// Files and images attached to a user message or answer.
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

impl ChatMessage {
    /// Builds a system message.
    #[must_use]
    pub fn system(text: &str) -> Self {
        Self {
            role: ChatRole::System,
            text: text.to_string(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        }
    }

    /// Builds a user message from typed text and attachments.
    ///
    /// Attachment lines are appended to the text so the model knows each path
    /// and can pass it to the file tools. Structured attachments stay on the
    /// message for provider encoding and tool path checks.
    #[must_use]
    pub fn user(text: &str, attachments: &[Attachment]) -> Self {
        let mut message = text.trim().to_string();
        let note = attachment_note(attachments);
        if !note.is_empty() {
            if !message.is_empty() {
                message.push_str("\n\n");
            }
            message.push_str(&note);
        }
        Self {
            role: ChatRole::User,
            text: message,
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: attachments.to_vec(),
        }
    }
}

/// Formats the attachment path note appended to a user message.
#[must_use]
pub fn attachment_note(attachments: &[Attachment]) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let mut note = String::from("Attached files:");
    for attachment in attachments {
        let kind = if attachment.is_image() {
            "image"
        } else {
            "file"
        };
        write!(
            note,
            "\n- `{}` ({kind}): `{}`",
            attachment.name, attachment.path
        )
        .unwrap_or(());
    }
    note
}

/// Formats tool call arguments exactly as stored and replayed.
///
/// Valid JSON is pretty-printed with sorted object keys; invalid JSON keeps
/// its trimmed text. Live streamed calls and history rebuilt from session
/// elements pass through this function, so their bytes stay identical across
/// requests.
#[must_use]
pub fn canonical_tool_arguments(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw).map_or_else(
        |_| raw.trim().to_string(),
        |value| {
            let value = sort_json_keys(value);
            serde_json::to_string_pretty(&value).unwrap_or_else(|_| raw.trim().to_string())
        },
    )
}

fn sort_json_keys(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(String, serde_json::Value)> = map
                .into_iter()
                .map(|(key, value)| (key, sort_json_keys(value)))
                .collect();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            let mut sorted = serde_json::Map::new();
            for (key, value) in entries {
                sorted.insert(key, value);
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(array) => {
            serde_json::Value::Array(array.into_iter().map(sort_json_keys).collect())
        }
        other => other,
    }
}

/// Converts context elements to chat messages for the model.
///
/// Empty bodies are skipped. Element order is preserved. Thinking elements
/// become the `reasoning_content` of the next assistant or question message,
/// and trailing thinking flushes as an assistant message with empty text.
/// Consecutive tool calls and results become one assistant `tool_calls`
/// message followed by tool result messages; missing results are filled with
/// an interruption marker and long results are truncated to the context limit.
/// Tool calls receive sequential identifiers in history order.
#[must_use]
pub fn build_chat_messages(session: &Session) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    let mut reasoning = String::new();
    let mut open_assistant = None;
    let mut next_call_id = 0_usize;
    let mut index = 0_usize;
    while index < session.elements.len() {
        let element = &session.elements[index];
        match element.kind {
            ElementKind::Thinking => {
                let text = element.body.trim();
                if !text.is_empty() {
                    if !reasoning.is_empty() {
                        reasoning.push_str("\n\n");
                    }
                    reasoning.push_str(text);
                }
            }
            ElementKind::Assistant | ElementKind::Question => {
                let text = element.body.trim();
                let reasoning_content = take_reasoning(&mut reasoning);
                if !text.is_empty() || reasoning_content.is_some() {
                    messages.push(ChatMessage {
                        role: ChatRole::Assistant,
                        text: text.to_string(),
                        reasoning_content,
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        attachments: Vec::new(),
                    });
                    open_assistant = Some(messages.len() - 1);
                } else {
                    open_assistant = None;
                }
            }
            ElementKind::User | ElementKind::Answer => {
                flush_reasoning(&mut messages, &mut reasoning);
                open_assistant = None;
                let text = element.body.trim();
                if !text.is_empty() || !element.attachments.is_empty() {
                    messages.push(ChatMessage::user(text, &element.attachments));
                }
            }
            ElementKind::Hint | ElementKind::System | ElementKind::Skills | ElementKind::Mcp => {
                flush_reasoning(&mut messages, &mut reasoning);
                open_assistant = None;
                let text = element.body.trim();
                if !text.is_empty() {
                    messages.push(ChatMessage::system(text));
                }
            }
            ElementKind::ToolCall | ElementKind::ToolResult => {
                let end = tool_group_end(&session.elements, index);
                emit_tool_group(
                    &session.elements[index..end],
                    &mut messages,
                    &mut reasoning,
                    &mut open_assistant,
                    &mut next_call_id,
                );
                index = end;
                continue;
            }
        }
        index += 1;
    }
    flush_reasoning(&mut messages, &mut reasoning);
    messages
}

fn tool_group_end(elements: &[Element], start: usize) -> usize {
    let mut end = start;
    let mut pending_calls = 0_usize;
    while let Some(element) = elements.get(end) {
        match element.kind {
            ElementKind::ToolCall => {
                pending_calls += 1;
                end += 1;
            }
            ElementKind::ToolResult => {
                pending_calls = pending_calls.saturating_sub(1);
                end += 1;
            }
            ElementKind::Hint if pending_calls > 0 => {
                pending_calls -= 1;
                end += 1;
            }
            _ => break,
        }
    }
    end
}

fn emit_tool_group(
    elements: &[Element],
    messages: &mut Vec<ChatMessage>,
    reasoning: &mut String,
    open_assistant: &mut Option<usize>,
    next_call_id: &mut usize,
) {
    let mut calls: Vec<ChatToolCall> = Vec::new();
    let mut results: Vec<Option<String>> = Vec::new();
    for element in elements {
        match element.kind {
            ElementKind::ToolCall => {
                let (summary, arguments) = split_tool_body(&element.body);
                let name = summary.split_whitespace().next().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                calls.push(ChatToolCall {
                    id: format!("call_{}", *next_call_id),
                    name: name.to_string(),
                    arguments: canonical_tool_arguments(arguments),
                });
                *next_call_id += 1;
                results.push(None);
            }
            ElementKind::ToolResult => {
                let content = truncate_tool_result(&strip_ansi(element.body.trim()));
                if let Some(slot) = results.iter_mut().find(|result| result.is_none()) {
                    *slot = Some(content);
                }
            }
            ElementKind::Hint => {
                let content = strip_ansi(element.body.trim());
                if let Some(slot) = results.iter_mut().find(|result| result.is_none()) {
                    *slot = Some(content);
                }
            }
            _ => {}
        }
    }
    if calls.is_empty() {
        return;
    }
    let merged = open_assistant.take().and_then(|message_index| {
        let message = messages.get_mut(message_index)?;
        if message.role != ChatRole::Assistant || !message.tool_calls.is_empty() {
            return None;
        }
        message.tool_calls.clone_from(&calls);
        if let Some(extra) = take_reasoning(reasoning) {
            merge_reasoning(&mut message.reasoning_content, &extra);
        }
        Some(())
    });
    if merged.is_none() {
        messages.push(ChatMessage {
            role: ChatRole::Assistant,
            text: String::new(),
            reasoning_content: take_reasoning(reasoning),
            tool_calls: calls.clone(),
            tool_call_id: None,
            attachments: Vec::new(),
        });
    }
    for (call, result) in calls.iter().zip(results) {
        let text =
            result.unwrap_or_else(|| format!("{}, interrupted\n{MISSING_TOOL_RESULT}", call.name));
        messages.push(ChatMessage {
            role: ChatRole::Tool,
            text,
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: Some(call.id.clone()),
            attachments: Vec::new(),
        });
    }
    reasoning.clear();
    *open_assistant = None;
}

fn split_tool_body(body: &str) -> (&str, &str) {
    body.split_once('\n').map_or_else(
        || (body.trim(), ""),
        |(summary, rest)| (summary.trim(), rest.trim_matches('\n')),
    )
}

fn merge_reasoning(slot: &mut Option<String>, extra: &str) {
    if let Some(existing) = slot {
        if !existing.is_empty() {
            existing.push_str("\n\n");
        }
        existing.push_str(extra);
    } else {
        *slot = Some(extra.to_string());
    }
}

fn take_reasoning(reasoning: &mut String) -> Option<String> {
    let text = reasoning.trim();
    if text.is_empty() {
        reasoning.clear();
        None
    } else {
        let text = text.to_string();
        reasoning.clear();
        Some(text)
    }
}

fn flush_reasoning(messages: &mut Vec<ChatMessage>, reasoning: &mut String) {
    if let Some(reasoning_content) = take_reasoning(reasoning) {
        messages.push(ChatMessage {
            role: ChatRole::Assistant,
            text: String::new(),
            reasoning_content: Some(reasoning_content),
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        });
    }
    reasoning.clear();
}

/// Which part of a reply an increment carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeltaKind {
    /// Visible answer text.
    Text,
    /// Model reasoning shown in thinking elements.
    Thinking,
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
    /// Optional provider override matching `model`.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Tool access level for this session.
    #[serde(default)]
    pub permission: Permission,
    /// Input queue lock level for this session.
    #[serde(default)]
    pub input_lock: InputLock,
    /// Associated project directories.
    #[serde(default)]
    pub projects: Vec<String>,
    /// Input queue snapshot for queue tools.
    #[serde(default)]
    pub queue: String,
    /// Latest file fingerprints recorded in the session document.
    #[serde(default)]
    pub files: Vec<FileStamp>,
    /// MCP server names documented by the session's MCP usage elements.
    #[serde(default)]
    pub mcps: Vec<String>,
    /// Wall-clock milliseconds of the latest terminal command in the context.
    #[serde(default)]
    pub last_command_ms: Option<u64>,
    /// Whether the user enabled automatic context compaction.
    #[serde(default = "default_auto_compact")]
    pub auto_compact: bool,
    /// Context budget percentage at which auto-compaction runs.
    #[serde(default = "default_compact_threshold")]
    pub compact_threshold: u8,
}

const fn default_auto_compact() -> bool {
    true
}

const fn default_compact_threshold() -> u8 {
    80
}

/// Client request for a streamed completion without tools or an agent loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteRequest {
    /// Client-allocated stream identifier.
    pub stream_id: u32,
    /// Chat messages to complete.
    pub messages: Vec<ChatMessage>,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional provider override matching `model`.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Client request to compact the conversation into a handoff summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactRequest {
    /// Client-allocated stream identifier.
    pub stream_id: u32,
    /// Chat messages to summarize.
    pub messages: Vec<ChatMessage>,
    /// Optional model override.
    pub model: Option<String>,
    /// Optional provider override matching `model`.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional reasoning effort override.
    #[serde(default)]
    pub reasoning_effort: Option<ReasoningEffort>,
}

#[cfg(test)]
mod tests {
    use super::{
        ChatMessage, ChatRole, ChatToolCall, build_chat_messages, canonical_tool_arguments,
    };
    use crate::document::{ElementKind, Session, TOOL_RESULT_MAX_CHARS, TOOL_RESULT_TRUNCATED};

    fn plain(role: ChatRole, text: &str, reasoning: Option<&str>) -> ChatMessage {
        ChatMessage {
            role,
            text: text.to_string(),
            reasoning_content: reasoning.map(str::to_string),
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        }
    }

    #[test]
    fn attaches_files_and_images_to_user_messages() {
        use crate::attachments::{Attachment, AttachmentKind};
        use crate::document::Element;

        let attachments = vec![
            Attachment {
                id: String::new(),
                kind: AttachmentKind::Image,
                name: "shot.png".to_string(),
                path: "/cas/ab/hash.png".to_string(),
                media_type: Some("image/png".to_string()),
            },
            Attachment {
                id: String::new(),
                kind: AttachmentKind::File,
                name: "notes.txt".to_string(),
                path: "/cas/cd/hash.txt".to_string(),
                media_type: None,
            },
        ];
        let mut session = Session::default();
        session.elements.push(
            Element::new(ElementKind::User, Some(1), "Look").with_attachments(attachments.clone()),
        );
        let messages = build_chat_messages(&session);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].attachments, attachments);
        assert!(messages[0].text.starts_with("Look\n\nAttached files"));
        assert!(
            messages[0]
                .text
                .contains("`shot.png` (image): `/cas/ab/hash.png`")
        );
        assert!(
            messages[0]
                .text
                .contains("`notes.txt` (file): `/cas/cd/hash.txt`")
        );

        let mut empty = Session::default();
        empty.elements.push(
            Element::new(ElementKind::User, Some(1), String::new()).with_attachments(attachments),
        );
        let messages = build_chat_messages(&empty);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].text.starts_with("Attached files"));
    }

    #[test]
    fn keeps_assistant_text_after_a_double_semicolon() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "First");
        session.push(
            ElementKind::Assistant,
            Some(1),
            "Before breakpoint;;after breakpoint",
        );
        let messages = build_chat_messages(&session);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].text, "Before breakpoint;;after breakpoint");
    }

    #[test]
    fn builds_tool_calls_with_results_and_reasoning() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "Hi");
        session.push(ElementKind::Thinking, Some(1), "Plan");
        session.push(ElementKind::Assistant, Some(1), "Checking");
        session.push(
            ElementKind::ToolCall,
            Some(1),
            "read_file src/main.rs\n{\n  \"path\": \"src/main.rs\"\n}",
        );
        session.push(
            ElementKind::ToolResult,
            Some(1),
            "read src/main.rs, 1 line\nbody",
        );
        session.push(ElementKind::Assistant, Some(1), "Done");

        let messages = build_chat_messages(&session);
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0], plain(ChatRole::User, "Hi", None));
        assert_eq!(messages[1].role, ChatRole::Assistant);
        assert_eq!(messages[1].text, "Checking");
        assert_eq!(messages[1].reasoning_content.as_deref(), Some("Plan"));
        assert_eq!(
            messages[1].tool_calls,
            vec![ChatToolCall {
                id: "call_0".to_string(),
                name: "read_file".to_string(),
                arguments: "{\n  \"path\": \"src/main.rs\"\n}".to_string(),
            }]
        );
        assert_eq!(messages[2].role, ChatRole::Tool);
        assert_eq!(messages[2].text, "read src/main.rs, 1 line\nbody");
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("call_0"));
        assert_eq!(messages[3], plain(ChatRole::Assistant, "Done", None));
    }

    #[test]
    fn batches_tool_calls_and_marks_missing_results() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "Hi");
        session.push(ElementKind::ToolResult, Some(1), "orphan\nignored");
        session.push(ElementKind::ToolCall, Some(1), "read_file a.rs\n{}");
        session.push(ElementKind::ToolResult, Some(1), "read a.rs, 1 line\nA");
        session.push(ElementKind::ToolCall, Some(1), "terminal ls\n{}");
        session.push(ElementKind::User, Some(2), "Next");

        let messages = build_chat_messages(&session);
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[1].role, ChatRole::Assistant);
        assert_eq!(
            messages[1]
                .tool_calls
                .iter()
                .map(|call| call.id.as_str())
                .collect::<Vec<_>>(),
            vec!["call_0", "call_1"]
        );
        assert_eq!(messages[2].role, ChatRole::Tool);
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("call_0"));
        assert_eq!(messages[2].text, "read a.rs, 1 line\nA");
        assert_eq!(messages[3].role, ChatRole::Tool);
        assert_eq!(messages[3].tool_call_id.as_deref(), Some("call_1"));
        assert!(messages[3].text.contains("[tool result missing]"));
        assert_eq!(messages[4], plain(ChatRole::User, "Next", None));
    }

    #[test]
    fn truncates_long_tool_results() {
        let mut session = Session::default();
        session.push(ElementKind::ToolCall, Some(1), "read_file\n{}");
        session.push(
            ElementKind::ToolResult,
            Some(1),
            format!("read, 100 lines\n{}", "x".repeat(TOOL_RESULT_MAX_CHARS * 2)),
        );

        let messages = build_chat_messages(&session);
        assert_eq!(messages.len(), 2);
        assert!(messages[1].text.ends_with(TOOL_RESULT_TRUNCATED));
        assert_eq!(messages[1].text.chars().count(), TOOL_RESULT_MAX_CHARS);
    }

    #[test]
    fn canonicalizes_tool_arguments() {
        let pretty = "{\n  \"a\": 2,\n  \"b\": 1\n}";
        assert_eq!(canonical_tool_arguments(" {\"b\":1,\"a\":2} "), pretty);
        assert_eq!(canonical_tool_arguments(pretty), pretty);
        assert_eq!(canonical_tool_arguments(" not json "), "not json");
    }

    #[test]
    fn requests_append_extend_across_tool_turns() {
        let mut session = Session::default();
        session.push(ElementKind::System, None, "Rules");
        session.push(ElementKind::User, Some(1), "Hi");
        let first = build_chat_messages(&session);

        session.push(ElementKind::Thinking, Some(1), "Plan");
        session.push(ElementKind::Assistant, Some(1), "Checking");
        session.push(ElementKind::ToolCall, Some(1), "read_file src/main.rs\n{}");
        session.push(
            ElementKind::ToolResult,
            Some(1),
            "read src/main.rs, 1 line\nbody",
        );
        session.push(ElementKind::Assistant, Some(1), "Done");
        let second = build_chat_messages(&session);
        assert_eq!(&second[..first.len()], first.as_slice());

        session.push(ElementKind::User, Some(2), "Next");
        let third = build_chat_messages(&session);
        assert_eq!(&third[..second.len()], second.as_slice());
        assert_eq!(build_chat_messages(&session), third);
    }

    #[test]
    fn combines_thinking_with_the_following_assistant_message() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "Do the thing");
        session.push(ElementKind::Thinking, Some(1), "Plan the answer");
        session.push(ElementKind::Assistant, Some(1), "Done");
        session.push(ElementKind::Assistant, Some(2), "More");

        let messages = build_chat_messages(&session);
        assert_eq!(
            messages,
            vec![
                plain(ChatRole::User, "Do the thing", None),
                plain(ChatRole::Assistant, "Done", Some("Plan the answer")),
                plain(ChatRole::Assistant, "More", None),
            ]
        );
    }

    #[test]
    fn flushes_trailing_thinking_for_continuation() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "Do the thing");
        session.push(ElementKind::Thinking, Some(1), "Partial reasoning");
        let messages = build_chat_messages(&session);
        assert_eq!(
            messages,
            vec![
                plain(ChatRole::User, "Do the thing", None),
                plain(ChatRole::Assistant, "", Some("Partial reasoning")),
            ]
        );
    }

    #[test]
    fn renders_hints_as_system_messages_and_tool_results() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "Hi");
        session.push(
            ElementKind::Hint,
            None,
            "Time\n\nThe task took 00h 00m 31s.",
        );
        session.push(ElementKind::ToolCall, Some(1), "write_file a.rs\n{}");
        session.push(
            ElementKind::Hint,
            Some(1),
            "Please read before write\n\nFile `a.rs` has not been read.",
        );
        let messages = build_chat_messages(&session);
        assert_eq!(
            messages[1],
            plain(ChatRole::System, "Time\n\nThe task took 00h 00m 31s.", None)
        );
        assert_eq!(messages[2].role, ChatRole::Assistant);
        assert_eq!(messages[2].tool_calls.len(), 1);
        assert_eq!(messages[3].role, ChatRole::Tool);
        assert_eq!(
            messages[3].text,
            "Please read before write\n\nFile `a.rs` has not been read."
        );
    }

    #[test]
    fn maps_element_kinds_to_roles_in_order() {
        let mut session = Session::default();
        session.push(ElementKind::System, None, "Rules");
        session.push(ElementKind::Skills, None, "- skill: description");
        session.push(ElementKind::User, Some(1), "Do the thing");
        session.push(ElementKind::Thinking, Some(1), "Thinking");
        session.push(ElementKind::Assistant, Some(1), "Done");
        session.push(ElementKind::Question, Some(2), "Sure?");
        session.push(ElementKind::Answer, Some(2), "Yes");
        session.push(ElementKind::User, Some(3), "   ");

        let messages = build_chat_messages(&session);
        assert_eq!(
            messages,
            vec![
                plain(ChatRole::System, "Rules", None),
                plain(ChatRole::System, "- skill: description", None),
                plain(ChatRole::User, "Do the thing", None),
                plain(ChatRole::Assistant, "Done", Some("Thinking")),
                plain(ChatRole::Assistant, "Sure?", None),
                plain(ChatRole::User, "Yes", None),
            ]
        );
    }
}
