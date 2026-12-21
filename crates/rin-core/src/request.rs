//! Provider-neutral chat request messages built from session elements.

use crate::document::{ElementKind, Session};
use serde::{Deserialize, Serialize};

/// Role of a chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    /// System prompt or skill index.
    System,
    /// User message, answer or tool output.
    User,
    /// Assistant reply, reasoning, tool call or question.
    Assistant,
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
}

/// Converts context elements to chat messages for the model.
///
/// Empty bodies are skipped. Element order is preserved. Thinking elements
/// become the `reasoning_content` of the next assistant or question message,
/// and trailing thinking flushes as an assistant message with empty text.
/// Assistant bodies are cut at the first `;;` reply breakpoint so the hidden
/// tail stays out of the next request. Live tool traces are skipped because
/// the backend supplies the active turn's tool results directly and previous
/// turns keep no tool history.
#[must_use]
pub fn build_chat_messages(session: &Session) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    let mut reasoning = String::new();
    for element in &session.elements {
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
                if text.is_empty() && reasoning_content.is_none() {
                    continue;
                }
                messages.push(ChatMessage {
                    role: ChatRole::Assistant,
                    text: text.to_string(),
                    reasoning_content,
                });
            }
            ElementKind::User | ElementKind::Answer => {
                flush_reasoning(&mut messages, &mut reasoning);
                let text = element.body.trim();
                if text.is_empty() {
                    continue;
                }
                messages.push(ChatMessage {
                    role: ChatRole::User,
                    text: text.to_string(),
                    reasoning_content: None,
                });
            }
            ElementKind::System | ElementKind::Skills | ElementKind::Mcp => {
                flush_reasoning(&mut messages, &mut reasoning);
                let text = element.body.trim();
                if text.is_empty() {
                    continue;
                }
                messages.push(ChatMessage {
                    role: ChatRole::System,
                    text: text.to_string(),
                    reasoning_content: None,
                });
            }
            ElementKind::ToolCall | ElementKind::ToolResult => {}
        }
    }
    flush_reasoning(&mut messages, &mut reasoning);
    messages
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
        });
    }
    reasoning.clear();
}

#[cfg(test)]
mod tests {
    use super::{ChatMessage, ChatRole, build_chat_messages};
    use crate::document::{ElementKind, Session};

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
    fn skips_tool_traces() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "Hi");
        session.push(ElementKind::ToolCall, Some(1), "read_file\n{}");
        session.push(ElementKind::ToolResult, Some(1), "read, 1 line\nbody");
        session.push(ElementKind::Assistant, Some(1), "Done");

        let messages = build_chat_messages(&session);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].text, "Hi");
        assert_eq!(messages[1].text, "Done");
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
                ChatMessage {
                    role: ChatRole::User,
                    text: "Do the thing".to_string(),
                    reasoning_content: None,
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "Done".to_string(),
                    reasoning_content: Some("Plan the answer".to_string()),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "More".to_string(),
                    reasoning_content: None,
                },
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
                ChatMessage {
                    role: ChatRole::User,
                    text: "Do the thing".to_string(),
                    reasoning_content: None,
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: String::new(),
                    reasoning_content: Some("Partial reasoning".to_string()),
                },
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
                ChatMessage {
                    role: ChatRole::System,
                    text: "Rules".to_string(),
                    reasoning_content: None,
                },
                ChatMessage {
                    role: ChatRole::System,
                    text: "- skill: description".to_string(),
                    reasoning_content: None,
                },
                ChatMessage {
                    role: ChatRole::User,
                    text: "Do the thing".to_string(),
                    reasoning_content: None,
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "Done".to_string(),
                    reasoning_content: Some("Thinking".to_string()),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "Sure?".to_string(),
                    reasoning_content: None,
                },
                ChatMessage {
                    role: ChatRole::User,
                    text: "Yes".to_string(),
                    reasoning_content: None,
                },
            ]
        );
    }
}
