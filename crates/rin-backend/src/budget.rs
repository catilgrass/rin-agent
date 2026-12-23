//! Context budget estimation and injected budget hints for the agent loop.

use rin_core::{BUDGET_HINT_TITLE, ChatMessage, ChatRole, hint_body};

use crate::provider::{ProviderMessage, ToolSpec};

/// Flat token estimate for one image until provider tile counts are available.
const IMAGE_TOKEN_ESTIMATE: u64 = 1_000;
/// Percentage step between injected budget hints.
const BUDGET_STEP: u8 = 10;
/// Highest budget bucket that produces a hint.
const BUDGET_LAST_BUCKET: u8 = 9;
/// Percentage from full where the hint asks the model to wrap up.
const BUDGET_WARNING_PERCENT: u8 = 80;
/// Distance below the compaction threshold where the hint warns about it.
const COMPACTION_WARNING_MARGIN: u8 = 10;
/// Prefix used to read the last reported budget percentage from history.
const BUDGET_PREFIX: &str = "Current context budget ";

/// Estimates the tokens occupied by provider messages and tool definitions.
pub fn estimate_tokens(messages: &[ProviderMessage], specs: &[ToolSpec]) -> u64 {
    let mut ascii = 0_u64;
    let mut other = 0_u64;
    for message in messages {
        if let Some(content) = &message.content {
            add_counts(&mut ascii, &mut other, content);
        }
        if let Some(reasoning) = &message.reasoning_content {
            add_counts(&mut ascii, &mut other, reasoning);
        }
        for call in &message.tool_calls {
            add_counts(&mut ascii, &mut other, &call.name);
            add_counts(&mut ascii, &mut other, &call.arguments);
        }
        let images = u64::try_from(message.images.len()).unwrap_or(u64::MAX);
        other = other.saturating_add(images.saturating_mul(IMAGE_TOKEN_ESTIMATE));
    }
    for spec in specs {
        add_counts(&mut ascii, &mut other, &spec.name);
        add_counts(&mut ascii, &mut other, &spec.description);
        let parameters = spec.parameters.to_string();
        add_counts(&mut ascii, &mut other, &parameters);
        // Wire wrappers around each tool definition add a small fixed amount.
        ascii = ascii.saturating_add(24);
    }
    tokens_from_counts(ascii, other)
}

/// Estimates the tokens occupied by one text string.
pub fn estimate_text(text: &str) -> u64 {
    let (ascii, other) = count_text(text);
    tokens_from_counts(ascii, other)
}

/// Converts a token estimate into a rounded, capped context budget percentage.
pub fn budget_percent(tokens: u64, window: u32) -> u8 {
    let window = u64::from(window.max(1));
    let percent = tokens.saturating_mul(100).saturating_add(window / 2) / window;
    u8::try_from(percent.min(100)).unwrap_or(100)
}

/// Returns the highest budget percentage already reported in session history.
pub fn last_reported_percent(messages: &[ChatMessage]) -> u8 {
    messages
        .iter()
        .filter(|message| message.role == ChatRole::System)
        .filter_map(|message| parse_reported_percent(&message.text))
        .max()
        .unwrap_or(0)
}

/// Returns whether a new 10% budget step has been crossed since the last hint.
pub const fn should_inject(last_percent: u8, percent: u8) -> bool {
    percent >= BUDGET_STEP && bucket(percent) > bucket(last_percent)
}

/// Builds the hint element body for the current budget state.
pub fn budget_hint(percent: u8, auto_compact: bool, threshold: u8) -> String {
    let mut text = if auto_compact {
        format!("{BUDGET_PREFIX}{percent}%, user has enabled auto-compaction ({threshold}%)")
    } else {
        format!("{BUDGET_PREFIX}{percent}%, user has not enabled auto-compaction")
    };
    if auto_compact && percent.saturating_add(COMPACTION_WARNING_MARGIN) >= threshold {
        text.push_str(". Approaching the context compaction threshold");
    }
    if percent >= BUDGET_WARNING_PERCENT {
        text.push_str(
            ". Insufficient budget. Please wrap up immediately and notify the user. Do not read anything further",
        );
    }
    text.push('.');
    hint_body(BUDGET_HINT_TITLE, &text)
}

const fn bucket(percent: u8) -> u8 {
    let bucket = percent / BUDGET_STEP;
    if bucket > BUDGET_LAST_BUCKET {
        BUDGET_LAST_BUCKET
    } else {
        bucket
    }
}

fn parse_reported_percent(text: &str) -> Option<u8> {
    let start = text.find(BUDGET_PREFIX)? + BUDGET_PREFIX.len();
    let digits: String = text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn count_text(text: &str) -> (u64, u64) {
    let ascii = u64::try_from(text.bytes().filter(u8::is_ascii).count()).unwrap_or(u64::MAX);
    let other = u64::try_from(text.chars().filter(|ch| !ch.is_ascii()).count()).unwrap_or(u64::MAX);
    (ascii, other)
}

fn add_counts(ascii: &mut u64, other: &mut u64, text: &str) {
    let (text_ascii, text_other) = count_text(text);
    *ascii = (*ascii).saturating_add(text_ascii);
    *other = (*other).saturating_add(text_other);
}

const fn tokens_from_counts(ascii: u64, other: u64) -> u64 {
    ascii.saturating_add(3) / 4 + other
}

#[cfg(test)]
mod tests {
    use super::{
        budget_hint, budget_percent, estimate_tokens, last_reported_percent, should_inject,
    };
    use crate::provider::{ProviderMessage, ProviderToolCall, ToolSpec};
    use rin_core::{ChatMessage, ChatRole};
    use serde_json::json;

    #[test]
    fn estimates_messages_tools_and_images() {
        let message = ProviderMessage {
            role: "user",
            content: Some("hello".to_string()),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        };
        assert!(super::estimate_text("hello") > 0);
        let tool = ToolSpec {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({"type": "object"}),
        };
        let tokens = estimate_tokens(&[message], &[tool]);
        assert!(tokens > 0);
        let image = ProviderMessage {
            role: "user",
            content: None,
            reasoning_content: None,
            tool_calls: vec![ProviderToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            }],
            tool_call_id: None,
            images: Vec::new(),
        };
        assert!(estimate_tokens(&[image], &[]) > 0);
    }

    #[test]
    fn rounds_and_caps_budget_percent() {
        assert_eq!(budget_percent(0, 1_000), 0);
        assert_eq!(budget_percent(525, 1_000), 53);
        assert_eq!(budget_percent(2_000, 1_000), 100);
    }

    #[test]
    fn injects_once_per_crossed_budget_step() {
        assert!(!should_inject(0, 9));
        assert!(should_inject(0, 10));
        assert!(!should_inject(10, 19));
        assert!(should_inject(19, 20));
        assert!(should_inject(0, 55));
        assert!(!should_inject(90, 100));
    }

    #[test]
    fn reads_the_last_reported_budget_from_hints() {
        let session = vec![
            ChatMessage::system(&budget_hint(25, true, 80)),
            ChatMessage::user("Current context budget 99%", &[]),
            ChatMessage::system(&budget_hint(35, true, 80)),
        ];
        assert_eq!(last_reported_percent(&session), 35);
    }

    #[test]
    fn builds_budget_hint_wording() {
        assert_eq!(
            budget_hint(25, true, 80),
            "Context budget\n\nCurrent context budget 25%, user has enabled auto-compaction (80%)."
        );
        assert_eq!(
            budget_hint(52, false, 80),
            "Context budget\n\nCurrent context budget 52%, user has not enabled auto-compaction."
        );
        let approaching = budget_hint(72, true, 80);
        assert!(approaching.contains("Approaching the context compaction threshold"));
        let insufficient = budget_hint(82, false, 80);
        assert!(insufficient.contains("Insufficient budget. Please wrap up immediately and notify the user. Do not read anything further."));
        let role_check = ChatMessage {
            role: ChatRole::System,
            text: budget_hint(10, true, 80),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            attachments: Vec::new(),
        };
        assert_eq!(last_reported_percent(&[role_check]), 10);
    }
}
