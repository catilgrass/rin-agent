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
}

/// Converts context elements to chat messages for the model.
///
/// Empty bodies are skipped. Element order is preserved. Assistant bodies are
/// cut at the first `;;` reply breakpoint so the hidden tail stays out of the
/// next request. Live tool traces are skipped because the backend supplies the
/// active turn's tool results directly and previous turns keep no tool history.
#[must_use]
pub fn build_chat_messages(session: &Session) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    for element in &session.elements {
        let body = if element.kind == ElementKind::Assistant {
            element
                .body
                .split_once(";;")
                .map_or(element.body.as_str(), |(before, _)| before)
        } else {
            element.body.as_str()
        };
        let text = body.trim();
        if text.is_empty() {
            continue;
        }
        let role = match element.kind {
            ElementKind::System | ElementKind::Skills | ElementKind::Mcp => ChatRole::System,
            ElementKind::User | ElementKind::Answer => ChatRole::User,
            ElementKind::Assistant | ElementKind::Thinking | ElementKind::Question => {
                ChatRole::Assistant
            }
            ElementKind::ToolCall | ElementKind::ToolResult => continue,
        };
        messages.push(ChatMessage {
            role,
            text: text.to_string(),
        });
    }
    messages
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
                },
                ChatMessage {
                    role: ChatRole::System,
                    text: "- skill: description".to_string(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    text: "Do the thing".to_string(),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "Thinking".to_string(),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "Done".to_string(),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    text: "Sure?".to_string(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    text: "Yes".to_string(),
                },
            ]
        );
    }
}
