//! OpenAI-style chat completions streaming over server-sent events, including tool calls.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::StatusCode;
use rin_core::models::{ModelProtocol, ReasoningEffort};
use rin_core::{DsmlEvent, DsmlFilter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{self, ProviderConfig};

/// Timeout for connecting to a provider endpoint.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest silence tolerated while waiting for response headers or the next stream chunk.
/// The `reqwest` default of 30 seconds cuts off reasoning models that pause before output.
pub const STREAM_TIMEOUT: Duration = Duration::from_secs(180);
/// Base index for DSML recovered calls so they never merge with native tool call deltas.
const DSML_TOOL_INDEX_BASE: usize = 1_000_000;
const ERROR_SNIPPET_CHARS: usize = 300;

/// One assistant tool call in provider history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderToolCall {
    /// Provider-assigned call identifier.
    pub id: String,
    /// Function name.
    pub name: String,
    /// Raw JSON arguments.
    pub arguments: String,
}

/// One image attached to a provider message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderImage {
    /// Image media type, such as `image/png`.
    pub media_type: String,
    /// Base64-encoded image bytes.
    pub data: String,
}

/// One message in provider chat history.
#[derive(Debug, Clone)]
pub struct ProviderMessage {
    /// `OpenAI` role name.
    pub role: &'static str,
    /// Message text, omitted when empty.
    pub content: Option<String>,
    /// Model reasoning paired with an assistant message.
    pub reasoning_content: Option<String>,
    /// Assistant tool calls.
    pub tool_calls: Vec<ProviderToolCall>,
    /// Tool call identifier for tool result messages.
    pub tool_call_id: Option<String>,
    /// Images carried by a user message.
    pub images: Vec<ProviderImage>,
}

impl ProviderMessage {
    /// Builds a system message.
    #[must_use]
    pub fn system(text: &str) -> Self {
        Self::text("system", text)
    }

    /// Builds a user message.
    #[must_use]
    pub fn user(text: &str) -> Self {
        Self::text("user", text)
    }

    /// Builds a user message with images for vision models.
    #[must_use]
    pub fn user_with_images(text: &str, images: Vec<ProviderImage>) -> Self {
        let mut message = Self::text("user", text);
        message.images = images;
        message
    }

    /// Builds an assistant text message.
    #[must_use]
    pub fn assistant(text: &str) -> Self {
        Self::text("assistant", text)
    }

    /// Builds an assistant text message with reasoning for thinking mode.
    #[must_use]
    pub fn assistant_with_reasoning(text: &str, reasoning: Option<&str>) -> Self {
        let mut message = Self::assistant(text);
        message.reasoning_content = reasoning
            .filter(|reasoning| !reasoning.is_empty())
            .map(str::to_string);
        message
    }

    /// Builds an assistant message carrying tool calls.
    #[must_use]
    pub fn assistant_tool_calls(
        text: &str,
        reasoning: Option<&str>,
        tool_calls: Vec<ProviderToolCall>,
    ) -> Self {
        Self {
            role: "assistant",
            content: Some(text.to_string()),
            reasoning_content: reasoning
                .filter(|reasoning| !reasoning.is_empty())
                .map(str::to_string),
            tool_calls,
            tool_call_id: None,
            images: Vec::new(),
        }
    }

    /// Builds a tool result message.
    #[must_use]
    pub fn tool(call_id: &str, text: &str) -> Self {
        Self {
            role: "tool",
            content: Some(text.to_string()),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.to_string()),
            images: Vec::new(),
        }
    }

    fn text(role: &'static str, text: &str) -> Self {
        Self {
            role,
            content: Some(text.to_string()),
            reasoning_content: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        }
    }
}

pub use rin_core::tooling::ToolSpec;

/// One streamed piece from the provider.
pub enum StreamEvent {
    /// Visible answer text.
    Text(String),
    /// Model reasoning text.
    Thinking(String),
    /// Tool call whose name arrived before its arguments finish.
    ToolCallStart {
        /// Tool name being composed.
        name: String,
    },
    /// Incremental tool call fragment.
    ToolCallDelta {
        /// Provider call index within the reply.
        index: usize,
        /// Call identifier, usually sent once.
        id: Option<String>,
        /// Function name fragment.
        name: Option<String>,
        /// JSON argument fragment.
        arguments: Option<String>,
    },
}

/// How a stream ended when no provider error occurred.
pub enum Outcome {
    /// The provider finished the reply.
    Done,
    /// The provider stopped because the reply reached its length limit.
    Length,
    /// The client cancelled the stream.
    Stopped,
}

/// Streams one chat completion with optional tools, forwarding events to `emit`.
///
/// `cancel` is checked between streamed chunks; a blocking read cannot be
/// interrupted portably, so a cancellation lands when the next chunk arrives
/// or the provider closes the response.
///
/// # Errors
///
/// Returns an error message when the config is unusable, the request fails,
/// the provider returns an error or the stream cannot be decoded.
pub fn stream_completion(
    messages: &[ProviderMessage],
    tools: &[ToolSpec],
    provider: Option<&str>,
    model: Option<&str>,
    effort: Option<ReasoningEffort>,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
) -> Result<Outcome, String> {
    let config = config::load_for(provider, model, effort)?;
    stream_completion_with_config(messages, tools, &config, cancel, emit)
}

pub fn stream_completion_with_config(
    messages: &[ProviderMessage],
    tools: &[ToolSpec],
    config: &ProviderConfig,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
) -> Result<Outcome, String> {
    if config.protocol == ModelProtocol::AnthropicCompatible {
        return crate::anthropic::stream_messages(messages, tools, config, cancel, emit);
    }
    let body = build_body(messages, tools, config);
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(STREAM_TIMEOUT)
        .user_agent(concat!("rin/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("cannot create HTTP client: {error}"))?;
    let mut builder = client.post(&config.url).json(&body);
    if let Some(key) = &config.api_key {
        builder = builder.bearer_auth(key);
    }
    let response = builder
        .send()
        .map_err(|error| format!("request to `{}` failed: {error}", config.url))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().unwrap_or_default();
        return Err(http_error(status, &text));
    }
    read_stream(BufReader::new(response), !tools.is_empty(), cancel, emit)
}

fn build_body<'a>(
    messages: &'a [ProviderMessage],
    tools: &'a [ToolSpec],
    config: &ProviderConfig,
) -> RequestBody<'a> {
    let requires_reasoning = config.provider_id == "deepseek";
    let messages = messages
        .iter()
        .map(|message| {
            // Thinking mode requires every assistant message to carry
            // `reasoning_content` whenever tools are declared; keep an empty
            // string for older elements that have no thinking block.
            let reasoning_content = message
                .reasoning_content
                .as_deref()
                .or_else(|| (requires_reasoning && message.role == "assistant").then_some(""));
            WireMessage {
                role: message.role,
                content: wire_content(message),
                reasoning_content,
                tool_calls: message
                    .tool_calls
                    .iter()
                    .map(|call| WireOutCall {
                        id: &call.id,
                        kind: "function",
                        function: WireOutFunction {
                            name: &call.name,
                            arguments: &call.arguments,
                        },
                    })
                    .collect(),
                tool_call_id: message.tool_call_id.as_deref(),
            }
        })
        .collect();
    let tools = (!tools.is_empty()).then(|| {
        tools
            .iter()
            .map(|tool| WireTool {
                kind: "function",
                function: WireToolFunction {
                    name: &tool.name,
                    description: &tool.description,
                    parameters: &tool.parameters,
                },
            })
            .collect()
    });
    RequestBody {
        model: config.model.clone(),
        messages,
        stream: true,
        reasoning_effort: config.reasoning_effort.openai_value(),
        tools,
    }
}

fn wire_content(message: &ProviderMessage) -> Option<Value> {
    if message.images.is_empty() {
        return message
            .content
            .as_ref()
            .map(|text| Value::String(text.clone()));
    }
    let mut parts = Vec::with_capacity(message.images.len() + 1);
    if let Some(text) = message.content.as_deref().filter(|text| !text.is_empty()) {
        parts.push(json!({"type": "text", "text": text}));
    }
    for image in &message.images {
        parts.push(json!({
            "type": "image_url",
            "image_url": {
                "url": format!("data:{};base64,{}", image.media_type, image.data),
            },
        }));
    }
    Some(Value::Array(parts))
}

fn read_stream(
    reader: impl BufRead,
    parse_tool_calls: bool,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
) -> Result<Outcome, String> {
    let mut finish_reason = None;
    let mut content_filter = DsmlFilter::new(parse_tool_calls);
    let mut thinking_filter = DsmlFilter::new(false);
    let mut dsml_calls = 0_usize;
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
        let chunk: StreamChunk = serde_json::from_str(payload)
            .map_err(|error| format!("invalid stream chunk: {error}"))?;
        if let Some(error) = chunk.error {
            return Err(format!(
                "provider error: {}",
                error.message.unwrap_or_else(|| "unknown error".to_string())
            ));
        }
        for choice in chunk.choices {
            if cancel.load(Ordering::Relaxed) {
                return Ok(Outcome::Stopped);
            }
            if choice.finish_reason.is_some() {
                finish_reason = choice.finish_reason;
            }
            let delta = choice.delta;
            if let Some(text) = delta
                .reasoning_content
                .or(delta.reasoning)
                .filter(|text| !text.is_empty())
            {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(Outcome::Stopped);
                }
                emit_dsml(thinking_filter.push(&text), true, &mut dsml_calls, emit)?;
            }
            if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(Outcome::Stopped);
                }
                emit_dsml(content_filter.push(&text), false, &mut dsml_calls, emit)?;
            }
            for call in delta.tool_calls {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(Outcome::Stopped);
                }
                emit(StreamEvent::ToolCallDelta {
                    index: call.index,
                    id: call.id,
                    name: call.function.as_ref().and_then(|f| f.name.clone()),
                    arguments: call.function.and_then(|f| f.arguments),
                })?;
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Stopped);
    }
    emit_dsml(thinking_filter.finish(), true, &mut dsml_calls, emit)?;
    emit_dsml(content_filter.finish(), false, &mut dsml_calls, emit)?;
    if finish_reason.as_deref() == Some("length") {
        Ok(Outcome::Length)
    } else {
        Ok(Outcome::Done)
    }
}

/// Emits DSML-filter events as provider stream events.
pub fn emit_dsml(
    events: Vec<DsmlEvent>,
    thinking: bool,
    dsml_calls: &mut usize,
    emit: &mut dyn FnMut(StreamEvent) -> Result<(), String>,
) -> Result<(), String> {
    for event in events {
        match event {
            DsmlEvent::Text(text) => emit(if thinking {
                StreamEvent::Thinking(text)
            } else {
                StreamEvent::Text(text)
            })?,
            DsmlEvent::ToolCallStart { name } => {
                emit(StreamEvent::ToolCallStart { name })?;
            }
            DsmlEvent::ToolCall { name, arguments } => {
                emit(StreamEvent::ToolCallDelta {
                    index: DSML_TOOL_INDEX_BASE + *dsml_calls,
                    id: None,
                    name: Some(name),
                    arguments: Some(arguments),
                })?;
                *dsml_calls += 1;
            }
        }
    }
    Ok(())
}

/// Returns the payload of one server-sent event data line.
pub fn sse_data(line: &str) -> Option<&str> {
    let data = line.strip_prefix("data:")?;
    let payload = data.trim();
    (!payload.is_empty()).then_some(payload)
}

/// Formats a provider HTTP failure with its error message when present.
pub fn http_error(status: StatusCode, body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body)
        && let Some(message) = value
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
    {
        return format!("provider returned {status}: {message}");
    }
    let snippet: String = body.trim().chars().take(ERROR_SNIPPET_CHARS).collect();
    if snippet.is_empty() {
        format!("provider returned {status}")
    } else {
        format!("provider returned {status}: {snippet}")
    }
}

#[derive(Serialize)]
struct RequestBody<'a> {
    model: String,
    messages: Vec<WireMessage<'a>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool<'a>>>,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<WireOutCall<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
}

#[derive(Serialize)]
struct WireOutCall<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireOutFunction<'a>,
}

#[derive(Serialize)]
struct WireOutFunction<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireToolFunction<'a>,
}

#[derive(Serialize)]
struct WireToolFunction<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
}

#[derive(Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    error: Option<ApiError>,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: WireDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct WireDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    // Some compatible servers name the reasoning field without the `_content` suffix.
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Vec<WireToolCallDelta>,
}

#[derive(Deserialize)]
struct WireToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<WireFunctionDelta>,
}

#[derive(Deserialize)]
struct WireFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{
        Outcome, ProviderImage, ProviderMessage, ProviderToolCall, StreamEvent, ToolSpec,
        http_error, read_stream, sse_data, stream_completion_with_config,
    };
    use crate::config::ProviderConfig;
    use reqwest::StatusCode;
    use rin_core::models::{ModelProtocol, ReasoningEffort};
    use serde_json::json;
    use std::io::{Cursor, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    fn openai_config(url: &str, provider_id: &str) -> ProviderConfig {
        ProviderConfig {
            protocol: ModelProtocol::OpenAiCompatible,
            provider_id: provider_id.to_string(),
            model: "test-model".to_string(),
            url: url.to_string(),
            api_key: None,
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

    fn collect_with(body: &str, parse_tool_calls: bool) -> (Result<Outcome, String>, Vec<String>) {
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let outcome = read_stream(Cursor::new(body), parse_tool_calls, &cancel, &mut |event| {
            events.push(label(event));
            Ok(())
        });
        (outcome, events)
    }

    fn collect(body: &str) -> (Result<Outcome, String>, Vec<String>) {
        collect_with(body, true)
    }

    fn sse_content(text: &str) -> String {
        format!(
            "data: {}\n\n",
            json!({"choices": [{"delta": {"content": text}}]})
        )
    }

    fn mock_http_server(body: &'static str) -> (String, thread::JoinHandle<String>) {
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
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
            );
            stream
                .write_all(response.as_bytes())
                .expect("writes response");
            stream.flush().expect("flushes response");
            String::from_utf8_lossy(&request).to_string()
        });
        (format!("http://{addr}/chat/completions"), handle)
    }

    #[test]
    fn parses_thinking_text_and_finish_reason() {
        let body = concat!(
            ": keep-alive\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think \"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let (outcome, events) = collect(body);
        assert!(matches!(outcome, Ok(Outcome::Length)));
        assert_eq!(events, vec!["thinking:think ", "text:Hello", "text: world"]);
    }

    #[test]
    fn accumulates_tool_call_fragments() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.rs\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let (outcome, events) = collect(body);
        assert!(matches!(outcome, Ok(Outcome::Done)));
        assert_eq!(
            events,
            vec!["tool:0:call_1:read_file:{\"path\":", "tool:0:::\"a.rs\"}"]
        );
    }

    #[test]
    fn accepts_reasoning_alias_and_reports_provider_errors() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"step\"}}]}\n\n",
            "data: {\"error\":{\"message\":\"bad request\"}}\n\n"
        );
        let (outcome, events) = collect(body);
        assert_eq!(
            outcome.err().as_deref(),
            Some("provider error: bad request")
        );
        assert_eq!(events, vec!["thinking:step"]);
    }

    #[test]
    fn stops_when_cancelled() {
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n";
        let cancel = AtomicBool::new(true);
        let mut events = 0_usize;
        let outcome = read_stream(Cursor::new(body), true, &cancel, &mut |_event| {
            events += 1;
            Ok(())
        });
        assert!(matches!(outcome, Ok(Outcome::Stopped)));
        assert_eq!(events, 0);
    }

    #[test]
    fn ignores_non_data_lines() {
        assert_eq!(sse_data(": comment"), None);
        assert_eq!(sse_data("event: message"), None);
        assert_eq!(sse_data(""), None);
        assert_eq!(sse_data("data: {\"a\":1}"), Some("{\"a\":1}"));
        assert_eq!(sse_data("data:[DONE]"), Some("[DONE]"));
    }

    #[test]
    fn recovers_dsml_tool_calls_from_streamed_content() {
        let mut body = String::new();
        body.push_str(&sse_content("Intro <｜DSML｜"));
        body.push_str(&sse_content(
            "tool_calls><｜DSML｜invoke name=\"edit_file\"><｜DSML｜parameter name=\"path\" string=\"true\">a.rs</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜tool_calls>",
        ));
        body.push_str(&sse_content("\nOutro"));
        body.push_str("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n");
        body.push_str("data: [DONE]\n\n");
        let (outcome, events) = collect_with(&body, true);
        assert!(matches!(outcome, Ok(Outcome::Done)));
        let text: String = events
            .iter()
            .filter_map(|event| event.strip_prefix("text:"))
            .collect();
        assert!(text.contains("Intro"), "events: {events:?}");
        assert!(text.contains("Outro"), "events: {events:?}");
        assert!(!text.contains("DSML"), "events: {events:?}");
        assert!(
            events
                .iter()
                .any(|event| event.contains("edit_file") && event.contains("a.rs")),
            "events: {events:?}"
        );
        let start = events
            .iter()
            .position(|event| event == "start:edit_file")
            .expect("announces the tool call");
        let call = events
            .iter()
            .position(|event| event.starts_with("tool:"))
            .expect("emits the tool call");
        assert!(start < call, "events: {events:?}");
    }

    #[test]
    fn strips_dsml_from_completions_without_tools() {
        let mut body = sse_content("Summary\n");
        body.push_str(&sse_content(
            "<｜DSML｜tool_calls><｜DSML｜invoke name=\"terminal\"><｜DSML｜parameter name=\"command\" string=\"true\">pwd</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜tool_calls>",
        ));
        body.push_str("data: [DONE]\n\n");
        let (outcome, events) = collect_with(&body, false);
        assert!(matches!(outcome, Ok(Outcome::Done)));
        assert!(
            !events.iter().any(|event| event.contains("DSML")),
            "{events:?}"
        );
        assert!(
            !events.iter().any(|event| event.starts_with("tool:")),
            "{events:?}"
        );
        assert!(
            !events.iter().any(|event| event.starts_with("start:")),
            "{events:?}"
        );
        let text: String = events
            .iter()
            .filter_map(|event| event.strip_prefix("text:"))
            .collect();
        assert_eq!(text.trim(), "Summary");
    }

    #[test]
    fn streams_from_an_http_endpoint() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\",\"content\":\"Hi\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let (url, server) = mock_http_server(body);
        let config = ProviderConfig {
            api_key: Some("secret".to_string()),
            ..openai_config(&url, "openai-compatible")
        };
        let messages = vec![ProviderMessage::user("hello")];
        let tools = vec![ToolSpec {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({"type": "object"}),
        }];
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let outcome =
            stream_completion_with_config(&messages, &tools, &config, &cancel, &mut |event| {
                events.push(label(event));
                Ok(())
            })
            .expect("streams");
        assert!(matches!(outcome, Outcome::Done));
        assert_eq!(events, vec!["thinking:plan", "text:Hi"]);
        let request_text = server.join().expect("joins mock server");
        let lowered = request_text.to_ascii_lowercase();
        assert!(lowered.contains("bearer secret"));
        assert!(lowered.contains("\"model\":\"test-model\""));
        assert!(lowered.contains("\"stream\":true"));
        assert!(lowered.contains("\"tools\""));
        assert!(lowered.contains("read_file"));
    }

    #[test]
    fn serializes_user_images_as_content_parts() {
        let config = openai_config("http://example.test", "openai-compatible");
        let messages = vec![ProviderMessage::user_with_images(
            "look",
            vec![ProviderImage {
                media_type: "image/png".to_string(),
                data: "AAAA".to_string(),
            }],
        )];
        let body = serde_json::to_value(super::build_body(&messages, &[], &config))
            .expect("serializes body");
        assert_eq!(body["messages"][0]["content"][0]["type"], "text");
        assert_eq!(body["messages"][0]["content"][0]["text"], "look");
        assert_eq!(body["messages"][0]["content"][1]["type"], "image_url");
        assert_eq!(
            body["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AAAA"
        );

        let text_only = vec![ProviderMessage::user("look")];
        let body = serde_json::to_value(super::build_body(&text_only, &[], &config))
            .expect("serializes body");
        assert_eq!(body["messages"][0]["content"], "look");
    }

    #[test]
    fn serializes_tool_history() {
        let messages = vec![
            ProviderMessage::assistant_tool_calls(
                "",
                None,
                vec![ProviderToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments: "{\"path\":\"a.rs\"}".to_string(),
                }],
            ),
            ProviderMessage::tool("call_1", "file body"),
        ];
        let config = openai_config("http://example.test", "openai-compatible");
        let body = super::build_body(&messages, &[], &config);
        let value = serde_json::to_value(&body).expect("serializes body");
        assert_eq!(value["messages"][0]["role"], "assistant");
        assert_eq!(value["messages"][0]["tool_calls"][0]["id"], "call_1");
        assert_eq!(value["messages"][1]["role"], "tool");
        assert_eq!(value["messages"][1]["tool_call_id"], "call_1");
    }

    #[test]
    fn passes_reasoning_content_back_for_thinking_mode() {
        let messages = vec![
            ProviderMessage::assistant_with_reasoning("answer", Some("plan")),
            ProviderMessage::assistant("plain"),
            ProviderMessage::user("next"),
        ];
        let deepseek = openai_config("http://example.test", "deepseek");
        let body = serde_json::to_value(super::build_body(&messages, &[], &deepseek))
            .expect("serializes body");
        assert_eq!(body["messages"][0]["reasoning_content"], "plan");
        assert_eq!(body["messages"][1]["reasoning_content"], "");
        assert!(body["messages"][2].get("reasoning_content").is_none());

        let compatible = openai_config("http://example.test", "openai-compatible");
        let body = serde_json::to_value(super::build_body(&messages, &[], &compatible))
            .expect("serializes body");
        assert_eq!(body["messages"][0]["reasoning_content"], "plan");
        assert!(body["messages"][1].get("reasoning_content").is_none());
    }

    #[test]
    fn sends_reasoning_effort_for_openai_compatible() {
        let mut config = openai_config("http://example.test", "openai-compatible");
        config.reasoning_effort = ReasoningEffort::Max;
        let body =
            serde_json::to_value(super::build_body(&[], &[], &config)).expect("serializes body");
        assert_eq!(body["reasoning_effort"], "max");

        config.reasoning_effort = ReasoningEffort::Off;
        let body =
            serde_json::to_value(super::build_body(&[], &[], &config)).expect("serializes body");
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn extracts_provider_error_messages() {
        assert_eq!(
            http_error(
                StatusCode::UNAUTHORIZED,
                "{\"error\":{\"message\":\"invalid key\"}}"
            ),
            "provider returned 401 Unauthorized: invalid key"
        );
        assert_eq!(
            http_error(StatusCode::BAD_GATEWAY, "  upstream down  "),
            "provider returned 502 Bad Gateway: upstream down"
        );
        assert_eq!(
            http_error(StatusCode::BAD_GATEWAY, ""),
            "provider returned 502 Bad Gateway"
        );
    }
}
