//! Anthropic Messages streaming adapter for compatible provider endpoints.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use rin_core::DsmlFilter;
use rin_core::models::ReasoningEffort;
use serde_json::{Value, json};

use crate::config::ProviderConfig;
use crate::provider::{
    CONNECT_TIMEOUT, Outcome, ProviderMessage, STREAM_TIMEOUT, StreamEvent, ToolSpec, emit_dsml,
    http_error, sse_data,
};

const ANTHROPIC_VERSION: &str = "2023-06-01";
const MAX_TOKENS: u32 = 16_384;

/// Streams one Messages API completion, forwarding events to `emit`.
///
/// # Errors
///
/// Returns an error message when the request fails, the provider returns an
/// error or the stream cannot be decoded.
pub fn stream_messages(
    messages: &[ProviderMessage],
    tools: &[ToolSpec],
    config: &ProviderConfig,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
) -> Result<Outcome, String> {
    let body = build_body(messages, tools, config);
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(STREAM_TIMEOUT)
        .user_agent(concat!("rin/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("cannot create HTTP client: {error}"))?;
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    headers.insert(
        HeaderName::from_static("anthropic-version"),
        HeaderValue::from_static(ANTHROPIC_VERSION),
    );
    if let Some(key) = config
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        let value = HeaderValue::from_str(key)
            .map_err(|error| format!("invalid API key header: {error}"))?;
        headers.insert(HeaderName::from_static("x-api-key"), value);
    }
    let response = client
        .post(&config.url)
        .headers(headers)
        .json(&body)
        .send()
        .map_err(|error| format!("request to `{}` failed: {error}", config.url))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().unwrap_or_default();
        return Err(http_error(status, &text));
    }
    read_stream(BufReader::new(response), cancel, emit)
}

fn build_body(messages: &[ProviderMessage], tools: &[ToolSpec], config: &ProviderConfig) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    let mut wire_messages: Vec<Value> = Vec::new();
    for message in messages {
        match message.role {
            "system" => {
                if let Some(text) = message.content.as_deref().filter(|text| !text.is_empty()) {
                    system_parts.push(text.to_string());
                }
            }
            "user" => {
                let mut blocks: Vec<Value> = Vec::new();
                if let Some(text) = message.content.as_deref().filter(|text| !text.is_empty()) {
                    blocks.push(json!({"type": "text", "text": text}));
                } else if message.images.is_empty() {
                    blocks.push(json!({"type": "text", "text": ""}));
                }
                for image in &message.images {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": image.media_type,
                            "data": image.data,
                        },
                    }));
                }
                push_blocks(&mut wire_messages, "user", blocks);
            }
            "assistant" => {
                let mut blocks: Vec<Value> = Vec::new();
                if let Some(reasoning) = message
                    .reasoning_content
                    .as_deref()
                    .filter(|text| !text.is_empty())
                {
                    blocks.push(json!({"type": "thinking", "thinking": reasoning}));
                }
                if let Some(text) = message.content.as_deref().filter(|text| !text.is_empty()) {
                    blocks.push(json!({"type": "text", "text": text}));
                }
                for call in &message.tool_calls {
                    let input = serde_json::from_str::<Value>(&call.arguments)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": input,
                    }));
                }
                push_blocks(&mut wire_messages, "assistant", blocks);
            }
            "tool" => {
                let text = message.content.as_deref().unwrap_or_default();
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": message.tool_call_id.as_deref().unwrap_or_default(),
                    "content": [{"type": "text", "text": text}],
                });
                push_blocks(&mut wire_messages, "user", vec![block]);
            }
            _ => {}
        }
    }
    let wire_tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect();
    let mut body = json!({
        "model": config.model,
        "stream": true,
        "max_tokens": MAX_TOKENS,
        "messages": wire_messages,
    });
    if !system_parts.is_empty() {
        body["system"] = json!(system_parts.join("\n\n"));
    }
    if !wire_tools.is_empty() {
        body["tools"] = json!(wire_tools);
    }
    // Leaving the field out lets a model that cannot disable reasoning keep
    // working; some compatible endpoints reject an explicit disabled block.
    if config.reasoning_effort != ReasoningEffort::Off {
        body["thinking"] = json!({"type": "enabled"});
        body["output_config"] = json!({"effort": config.reasoning_effort.wire()});
    }
    body
}

fn push_blocks(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(content) = last.get_mut("content").and_then(Value::as_array_mut)
    {
        content.extend(blocks);
        return;
    }
    messages.push(json!({"role": role, "content": blocks}));
}

struct StreamState {
    finish_reason: Option<String>,
    content_filter: DsmlFilter,
    thinking_filter: DsmlFilter,
    dsml_calls: usize,
}

impl StreamState {
    const fn new() -> Self {
        Self {
            finish_reason: None,
            content_filter: DsmlFilter::new(true),
            thinking_filter: DsmlFilter::new(false),
            dsml_calls: 0,
        }
    }

    fn consume(
        &mut self,
        chunk: &Value,
        emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
    ) -> Result<bool, String> {
        match chunk.get("type").and_then(Value::as_str).unwrap_or("") {
            "content_block_start" => self.block_start(chunk, emit)?,
            "content_block_delta" => self.block_delta(chunk, emit)?,
            "message_delta" => {
                if let Some(reason) = chunk.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.finish_reason = Some(reason.to_string());
                }
            }
            "error" => {
                let message = chunk
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("provider error: {message}"));
            }
            "message_stop" => return Ok(true),
            _ => {}
        }
        Ok(false)
    }

    fn block_start(
        &mut self,
        chunk: &Value,
        emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let index = block_index(chunk);
        let block = chunk.get("content_block");
        let block_type = block
            .and_then(|block| block.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match block_type {
            "tool_use" => {
                let id = block
                    .and_then(|block| block.get("id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let name = block
                    .and_then(|block| block.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                // Standard Anthropic starts with an empty object and streams the
                // arguments as deltas, while some compatible endpoints send the
                // complete input in the start block.
                let initial = block
                    .and_then(|block| block.get("input"))
                    .and_then(Value::as_object)
                    .filter(|input| !input.is_empty())
                    .map(|input| Value::Object(input.clone()));
                emit(StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments: initial.map(|input| input.to_string()),
                })?;
            }
            "text" => self.push_text(false, block_text(block, "text"), emit)?,
            "thinking" => self.push_text(true, block_text(block, "thinking"), emit)?,
            _ => {}
        }
        Ok(())
    }

    fn block_delta(
        &mut self,
        chunk: &Value,
        emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let index = block_index(chunk);
        let delta = chunk.get("delta");
        match delta
            .and_then(|delta| delta.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("")
        {
            "text_delta" => self.push_text(false, block_text(delta, "text"), emit)?,
            "thinking_delta" => self.push_text(true, block_text(delta, "thinking"), emit)?,
            "input_json_delta" => {
                if let Some(partial) = delta
                    .and_then(|delta| delta.get("partial_json"))
                    .and_then(Value::as_str)
                {
                    emit(StreamEvent::ToolCallDelta {
                        index,
                        id: None,
                        name: None,
                        arguments: Some(partial.to_string()),
                    })?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn push_text(
        &mut self,
        thinking: bool,
        text: Option<&str>,
        emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return Ok(());
        };
        if thinking {
            emit_dsml(
                self.thinking_filter.push(text),
                true,
                &mut self.dsml_calls,
                emit,
            )
        } else {
            emit_dsml(
                self.content_filter.push(text),
                false,
                &mut self.dsml_calls,
                emit,
            )
        }
    }

    fn finish(
        &mut self,
        emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let thinking = self.thinking_filter.finish();
        emit_dsml(thinking, true, &mut self.dsml_calls, emit)?;
        let content = self.content_filter.finish();
        emit_dsml(content, false, &mut self.dsml_calls, emit)
    }
}

fn block_text<'a>(block: Option<&'a Value>, key: &str) -> Option<&'a str> {
    block
        .and_then(|block| block.get(key))
        .and_then(Value::as_str)
}

fn read_stream(
    reader: impl BufRead,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
) -> Result<Outcome, String> {
    let mut state = StreamState::new();
    for line in reader.lines() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Outcome::Stopped);
        }
        let line = line.map_err(|error| format!("stream read failed: {error}"))?;
        let Some(payload) = sse_data(&line) else {
            continue;
        };
        if payload == "[DONE]" {
            break;
        }
        let chunk: Value = serde_json::from_str(payload)
            .map_err(|error| format!("invalid stream chunk: {error}"))?;
        if state.consume(&chunk, emit)? {
            break;
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Stopped);
    }
    state.finish(emit)?;
    if state.finish_reason.as_deref() == Some("max_tokens") {
        Ok(Outcome::Length)
    } else {
        Ok(Outcome::Done)
    }
}

fn block_index(chunk: &Value) -> usize {
    chunk
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{build_body, read_stream, stream_messages};
    use crate::config::ProviderConfig;
    use crate::provider::{
        Outcome, ProviderImage, ProviderMessage, ProviderToolCall, StreamEvent, ToolSpec,
    };
    use rin_core::models::{ModelProtocol, ReasoningEffort};
    use serde_json::json;
    use std::io::{Cursor, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    fn config() -> ProviderConfig {
        ProviderConfig {
            protocol: ModelProtocol::AnthropicCompatible,
            provider_id: "anthropic".to_string(),
            model: "claude-test".to_string(),
            url: "http://example.test/v1/messages".to_string(),
            api_key: Some("secret".to_string()),
            reasoning_effort: ReasoningEffort::High,
            context_window: 1_000_000,
        }
    }

    fn label(event: StreamEvent) -> String {
        match event {
            StreamEvent::Text(text) => format!("text:{text}"),
            StreamEvent::Thinking(text) => format!("thinking:{text}"),
            StreamEvent::ToolCallStart { name } => format!("start:{name}"),
            StreamEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments,
            } => format!(
                "tool:{index}:{}:{}:{}",
                id.unwrap_or_default(),
                name.unwrap_or_default(),
                arguments.unwrap_or_default()
            ),
        }
    }

    #[test]
    fn builds_messages_with_thinking_tools_and_effort() {
        let messages = vec![
            ProviderMessage::system("rules"),
            ProviderMessage::user("hello"),
            ProviderMessage::assistant_tool_calls(
                "checking",
                Some("plan"),
                vec![ProviderToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments: "{\"path\":\"a.rs\"}".to_string(),
                }],
            ),
            ProviderMessage::tool("call_1", "file body"),
        ];
        let tools = vec![ToolSpec {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({"type": "object"}),
        }];
        let body = build_body(&messages, &tools, &config());
        assert_eq!(body["model"], "claude-test");
        assert_eq!(body["system"], "rules");
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["output_config"]["effort"], "high");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][1]["role"], "assistant");
        assert_eq!(body["messages"][1]["content"][0]["type"], "thinking");
        assert_eq!(body["messages"][1]["content"][1]["type"], "text");
        assert_eq!(body["messages"][1]["content"][2]["type"], "tool_use");
        assert_eq!(body["messages"][1]["content"][2]["input"]["path"], "a.rs");
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "call_1");

        let mut off = config();
        off.reasoning_effort = ReasoningEffort::Off;
        let body = build_body(&[], &[], &off);
        assert!(body.get("thinking").is_none());
        assert!(body.get("output_config").is_none());
    }

    #[test]
    fn builds_user_image_blocks() {
        let messages = vec![ProviderMessage::user_with_images(
            "look",
            vec![ProviderImage {
                media_type: "image/png".to_string(),
                data: "AAAA".to_string(),
            }],
        )];
        let body = build_body(&messages, &[], &config());
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"][0]["type"], "text");
        assert_eq!(body["messages"][0]["content"][1]["type"], "image");
        assert_eq!(
            body["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(body["messages"][0]["content"][1]["source"]["data"], "AAAA");
    }

    #[test]
    fn parses_messages_stream_events() {
        let body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\"}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"a.rs\\\"}\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let outcome = read_stream(Cursor::new(body), &cancel, &mut |event| {
            events.push(label(event));
            Ok(())
        })
        .expect("streams");
        assert!(matches!(outcome, Outcome::Length));
        assert_eq!(
            events,
            vec![
                "thinking:plan",
                "text:hello",
                "tool:2:call_1:read_file:",
                "tool:2:::{\"path\":",
                "tool:2:::\"a.rs\"}",
            ]
        );
    }

    #[test]
    fn streams_from_an_http_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds mock server");
        let addr = listener.local_addr().expect("mock address");
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts request");
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).expect("reads headers");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let headers = String::from_utf8_lossy(&request).to_ascii_lowercase();
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let header_end = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map_or(request.len(), |position| position + 4);
            while request.len() < header_end + content_length {
                let read = stream.read(&mut chunk).expect("reads body");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let response = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            );
            stream
                .write_all(response.as_bytes())
                .expect("writes response");
            stream.flush().expect("flushes response");
            String::from_utf8_lossy(&request).to_string()
        });
        let mut config = config();
        config.url = format!("http://{addr}/v1/messages");
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let outcome = stream_messages(
            &[ProviderMessage::user("hello")],
            &[],
            &config,
            &cancel,
            &mut |event| {
                events.push(label(event));
                Ok(())
            },
        )
        .expect("streams");
        assert!(matches!(outcome, Outcome::Done));
        assert_eq!(events, vec!["text:Hi"]);
        let request_text = handle.join().expect("joins mock server");
        let lowered = request_text.to_ascii_lowercase();
        assert!(lowered.contains("x-api-key: secret"));
        assert!(lowered.contains("anthropic-version: 2023-06-01"));
        assert!(lowered.contains("\"model\":\"claude-test\""));
        assert!(lowered.contains("\"output_config\""));
    }
}
