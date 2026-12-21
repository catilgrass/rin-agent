//! Provider-neutral chat request messages built from session elements.

use crate::document::{Element, ElementKind, Session, truncate_tool_result};
use serde::{Deserialize, Serialize};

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
}

/// Converts context elements to chat messages for the model.
///
/// Empty bodies are skipped. Element order is preserved. Thinking elements
/// become the `reasoning_content` of the next assistant or question message,
/// and trailing thinking flushes as an assistant message with empty text.
/// Assistant bodies are cut at the first `;;` reply breakpoint so the hidden
/// tail stays out of the next request. Consecutive tool calls and results
/// become one assistant `tool_calls` message followed by tool result
/// messages; missing results are filled with an interruption marker and long
/// results are truncated to the context limit.
#[must_use]
pub fn build_chat_messages(session: &Session) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    let mut reasoning = String::new();
    let mut open_assistant = None;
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
                let body = if element.kind == ElementKind::Assistant {
                    element
                        .body
                        .split_once(";;")
                        .map_or(element.body.as_str(), |(before, _)| before)
                } else {
                    element.body.as_str()
                };
                let text = body.trim();
                let reasoning_content = take_reasoning(&mut reasoning);
                if !text.is_empty() || reasoning_content.is_some() {
                    messages.push(ChatMessage {
                        role: ChatRole::Assistant,
                        text: text.to_string(),
                        reasoning_content,
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                    open_assistant = Some(messages.len() - 1);
                }
            }
            ElementKind::User | ElementKind::Answer => {
                flush_reasoning(&mut messages, &mut reasoning);
                open_assistant = None;
                let text = element.body.trim();
                if !text.is_empty() {
                    messages.push(ChatMessage {
                        role: ChatRole::User,
                        text: text.to_string(),
                        reasoning_content: None,
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
            }
            ElementKind::System | ElementKind::Skills | ElementKind::Mcp => {
                flush_reasoning(&mut messages, &mut reasoning);
                open_assistant = None;
                let text = element.body.trim();
                if !text.is_empty() {
                    messages.push(ChatMessage {
                        role: ChatRole::System,
                        text: text.to_string(),
                        reasoning_content: None,
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
            }
            ElementKind::ToolCall | ElementKind::ToolResult => {
                let end = index
                    + session.elements[index..]
                        .iter()
                        .take_while(|element| element.kind.is_tool_trace())
                        .count();
                emit_tool_group(
                    &session.elements[index..end],
                    index,
                    &mut messages,
                    &mut reasoning,
                    &mut open_assistant,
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

fn emit_tool_group(
    elements: &[Element],
    start: usize,
    messages: &mut Vec<ChatMessage>,
    reasoning: &mut String,
    open_assistant: &mut Option<usize>,
) {
    let mut calls: Vec<ChatToolCall> = Vec::new();
    let mut results: Vec<Option<String>> = Vec::new();
    for (offset, element) in elements.iter().enumerate() {
        match element.kind {
            ElementKind::ToolCall => {
                let (summary, arguments) = split_tool_body(&element.body);
                let name = summary.split_whitespace().next().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let arguments = arguments.trim();
                calls.push(ChatToolCall {
                    id: format!("call_{}", start + offset),
                    name: name.to_string(),
                    arguments: if arguments.is_empty() {
                        "{}".to_string()
                    } else {
                        arguments.to_string()
                    },
                });
                results.push(None);
            }
            ElementKind::ToolResult => {
                let content = truncate_tool_result(element.body.trim());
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
        });
    }
    reasoning.clear();
}

#[cfg(test)]
mod tests {
    use super::{ChatMessage, ChatRole, ChatToolCall, build_chat_messages};
    use crate::document::{ElementKind, Session, TOOL_RESULT_MAX_CHARS, TOOL_RESULT_TRUNCATED};

    fn plain(role: ChatRole, text: &str, reasoning: Option<&str>) -> ChatMessage {
        ChatMessage {
            role,
            text: text.to_string(),
            reasoning_content: reasoning.map(str::to_string),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    #[test]
    fn drops_assistant_text_after_a_reply_breakpoint() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "First");
        session.push(
            ElementKind::Assistant,
            Some(1),
            "Sent to the model;;shown dimmed in the UI",
        );
        let messages = build_chat_messages(&session);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].text, "Sent to the model");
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
                id: "call_3".to_string(),
                name: "read_file".to_string(),
                arguments: "{\n  \"path\": \"src/main.rs\"\n}".to_string(),
            }]
        );
        assert_eq!(messages[2].role, ChatRole::Tool);
        assert_eq!(messages[2].text, "read src/main.rs, 1 line\nbody");
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("call_3"));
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
            vec!["call_2", "call_4"]
        );
        assert_eq!(messages[2].role, ChatRole::Tool);
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("call_2"));
        assert_eq!(messages[2].text, "read a.rs, 1 line\nA");
        assert_eq!(messages[3].role, ChatRole::Tool);
        assert_eq!(messages[3].tool_call_id.as_deref(), Some("call_4"));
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
