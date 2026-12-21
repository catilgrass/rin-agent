//! OpenAI-style chat completions streaming over server-sent events.

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::StatusCode;
use rin_core::{ChatRequest, ChatRole, FinishReason};
use serde::{Deserialize, Serialize};

use crate::config::{self, ProviderConfig};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const ERROR_SNIPPET_CHARS: usize = 300;

/// One streamed piece of a model reply.
pub enum Event {
    /// Visible answer text.
    Text(String),
    /// Model reasoning text.
    Thinking(String),
}

/// How a stream ended when no provider error occurred.
pub enum Outcome {
    /// The provider finished the reply.
    Done(FinishReason),
    /// The client cancelled the stream.
    Stopped,
}

/// Streams one chat completion, forwarding deltas to `emit`.
///
/// `cancel` is checked between streamed chunks; a blocking read cannot be
/// interrupted portably, so a cancellation lands when the next chunk arrives
/// or the provider closes the response.
///
/// # Errors
///
/// Returns an error message when the config is unusable, the request fails,
/// the provider returns an error or the stream cannot be decoded.
pub fn stream_chat(
    request: &ChatRequest,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event) -> Result<(), String>,
) -> Result<Outcome, String> {
    let config = config::load()?;
    stream_chat_with_config(request, &config, cancel, emit)
}

fn stream_chat_with_config(
    request: &ChatRequest,
    config: &ProviderConfig,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event) -> Result<(), String>,
) -> Result<Outcome, String> {
    let body = build_body(request, config);
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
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
    read_stream(BufReader::new(response), cancel, emit)
}

fn build_body<'a>(request: &'a ChatRequest, config: &ProviderConfig) -> RequestBody<'a> {
    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map_or_else(|| config.model.clone(), str::to_string);
    let messages = request
        .messages
        .iter()
        .map(|message| WireMessage {
            role: match message.role {
                ChatRole::System => "system",
                ChatRole::User => "user",
                ChatRole::Assistant => "assistant",
            },
            content: &message.text,
        })
        .collect();
    RequestBody {
        model,
        messages,
        stream: true,
    }
}

fn read_stream(
    reader: impl BufRead,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event) -> Result<(), String>,
) -> Result<Outcome, String> {
    let mut finish = None;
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
            if let Some(reason) = choice.finish_reason.as_deref() {
                finish = Some(map_finish(reason));
            }
            let WireDelta {
                content,
                reasoning_content,
                reasoning,
            } = choice.delta;
            if let Some(text) = reasoning_content
                .or(reasoning)
                .filter(|text| !text.is_empty())
            {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(Outcome::Stopped);
                }
                emit(Event::Thinking(text))?;
            }
            if let Some(text) = content.filter(|text| !text.is_empty()) {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(Outcome::Stopped);
                }
                emit(Event::Text(text))?;
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Stopped);
    }
    Ok(Outcome::Done(finish.unwrap_or(FinishReason::Stop)))
}

fn sse_data(line: &str) -> Option<&str> {
    let data = line.strip_prefix("data:")?;
    let payload = data.trim();
    (!payload.is_empty()).then_some(payload)
}

fn http_error(status: StatusCode, body: &str) -> String {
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

fn map_finish(reason: &str) -> FinishReason {
    if reason == "length" {
        FinishReason::Length
    } else {
        FinishReason::Stop
    }
}

#[derive(Serialize)]
struct RequestBody<'a> {
    model: String,
    messages: Vec<WireMessage<'a>>,
    stream: bool,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    content: &'a str,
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
}

#[cfg(test)]
mod tests {
    use super::{Event, Outcome, http_error, read_stream, sse_data, stream_chat_with_config};
    use crate::config::{Provider, ProviderConfig};
    use reqwest::StatusCode;
    use rin_core::{ChatMessage, ChatRequest, ChatRole, FinishReason};
    use std::io::{Cursor, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    fn label(event: Event) -> String {
        match event {
            Event::Text(text) => format!("text:{text}"),
            Event::Thinking(text) => format!("thinking:{text}"),
        }
    }

    fn collect(body: &str) -> (Result<Outcome, String>, Vec<String>) {
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let outcome = read_stream(Cursor::new(body), &cancel, &mut |event| {
            events.push(label(event));
            Ok(())
        });
        (outcome, events)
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
        assert!(matches!(outcome, Ok(Outcome::Done(FinishReason::Length))));
        assert_eq!(events, vec!["thinking:think ", "text:Hello", "text: world"]);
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
        let outcome = read_stream(Cursor::new(body), &cancel, &mut |_event| {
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
    fn streams_from_an_http_endpoint() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\",\"content\":\"Hi\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let (url, server) = mock_http_server(body);
        let config = ProviderConfig {
            provider: Provider::OpenAiCompatible,
            model: "test-model".to_string(),
            url,
            api_key: Some("secret".to_string()),
        };
        let request = ChatRequest {
            stream_id: 1,
            messages: vec![ChatMessage {
                role: ChatRole::User,
                text: "hello".to_string(),
            }],
            model: None,
        };
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let outcome = stream_chat_with_config(&request, &config, &cancel, &mut |event| {
            events.push(label(event));
            Ok(())
        })
        .expect("streams");
        assert!(matches!(outcome, Outcome::Done(FinishReason::Stop)));
        assert_eq!(events, vec!["thinking:plan", "text:Hi"]);
        let request_text = server.join().expect("joins mock server");
        let lowered = request_text.to_ascii_lowercase();
        assert!(lowered.contains("bearer secret"));
        assert!(lowered.contains("\"model\":\"test-model\""));
        assert!(lowered.contains("\"stream\":true"));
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
