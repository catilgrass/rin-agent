//! MCP over streamable HTTP: config discovery, tool listing and tool calls.
//!
//! Rin connects to servers that are already running; entries without an HTTP
//! URL are ignored instead of being spawned.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::directories::is_ssh_directory;
use crate::paths::config_root;

/// TCP connect timeout for one MCP server.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// Whole-request timeout for one MCP call.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a successful tool listing stays cached.
const SUCCESS_TTL: Duration = Duration::from_secs(60);
/// How long a failed connection stays cached before retrying.
const FAILURE_TTL: Duration = Duration::from_secs(5);
/// MCP protocol version requested during initialize.
const PROTOCOL_VERSION: &str = "2025-03-26";
/// Longest tool output kept in context.
const MAX_OUTPUT_CHARS: usize = 16_000;
/// Global config file name beside `config.yaml`.
const GLOBAL_CONFIG: &str = "mcp.json";
/// Project config file name.
const PROJECT_CONFIG: &str = ".mcp.json";
/// Longest callable tool name accepted by chat completion providers.
const MAX_NAME_CHARS: usize = 64;

/// One configured MCP server reachable over HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    /// Server name from the config key.
    pub name: String,
    /// Streamable HTTP endpoint URL.
    pub url: String,
    /// Extra request headers from the config.
    pub headers: BTreeMap<String, String>,
}

/// One tool exposed by an MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpTool {
    /// Tool name as the server knows it.
    pub name: String,
    /// Tool description.
    pub description: String,
    /// JSON schema for the tool arguments.
    pub input_schema: Value,
}

/// A callable MCP tool bound to its server.
#[derive(Debug, Clone)]
pub struct McpBinding {
    /// Callable tool name used by the model.
    pub name: String,
    /// Server providing the tool.
    pub server: McpServer,
    /// Underlying tool description and schema.
    pub tool: McpTool,
}

#[derive(Default, Deserialize)]
struct ConfigFile {
    #[serde(default, rename = "mcpServers")]
    servers: BTreeMap<String, ServerEntry>,
}

#[derive(Default, Deserialize)]
struct ServerEntry {
    #[serde(default, alias = "httpUrl", alias = "serverUrl")]
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

struct CachedTools {
    at: Instant,
    ok: bool,
    tools: Vec<McpTool>,
}

struct RpcSession {
    client: Client,
    server: McpServer,
    session_id: Option<String>,
    next_id: u64,
}

/// Loads configured MCP servers from the global config and project `.mcp.json` files.
///
/// Entries without an HTTP URL are skipped because rin connects to servers but
/// does not spawn them. Later configs override earlier servers with the same name.
#[must_use]
pub fn load_servers(projects: &[String], home: Option<&Path>) -> Vec<McpServer> {
    let mut servers: BTreeMap<String, McpServer> = BTreeMap::new();
    if let Some(home) = home {
        let primary = config_root(home).join(GLOBAL_CONFIG);
        read_config(&primary, &mut servers);
        let spec_path = home.join(".config").join("rin").join(GLOBAL_CONFIG);
        if spec_path != primary {
            read_config(&spec_path, &mut servers);
        }
    }
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        let path = Path::new(project).join(PROJECT_CONFIG);
        read_config(&path, &mut servers);
    }
    servers.into_values().collect()
}

/// Lists tools for every reachable configured server and binds callable names.
///
/// Failed connections are skipped, so the tool list never advertises a server
/// that did not answer.
#[must_use]
pub fn bindings(projects: &[String], home: Option<&Path>) -> Vec<McpBinding> {
    let mut bindings = Vec::new();
    let mut used = BTreeSet::new();
    for server in load_servers(projects, home) {
        let tools = cached_tools(&server);
        for tool in tools {
            let name = bind_name(&server.name, &tool.name, &mut used);
            bindings.push(McpBinding {
                name,
                server: server.clone(),
                tool,
            });
        }
    }
    bindings
}

/// Formats bound tools as the context element body shown to the model.
#[must_use]
pub fn listing(bindings: &[McpBinding]) -> String {
    bindings
        .iter()
        .map(|binding| {
            let description = binding.tool.description.replace('\n', " ");
            let description = description.trim();
            let args: Vec<&str> = binding
                .tool
                .input_schema
                .get("properties")
                .and_then(Value::as_object)
                .map_or_else(Vec::new, |properties| {
                    properties.keys().map(String::as_str).collect()
                });
            let suffix = if args.is_empty() {
                String::new()
            } else {
                format!(" (args: {})", args.join(", "))
            };
            if description.is_empty() {
                format!("- `{}`{suffix}", binding.name)
            } else {
                format!("- `{}`: {description}{suffix}", binding.name)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Calls one MCP tool and returns whether it reported an error and its output.
///
/// # Errors
///
/// Returns an error message when the server cannot be reached or answers with
/// a JSON-RPC error.
pub fn call_tool(
    server: &McpServer,
    tool: &str,
    arguments: &Value,
) -> Result<(bool, String), String> {
    let mut session = RpcSession::open(server)?;
    let result =
        session.send_request("tools/call", &json!({"name": tool, "arguments": arguments}))?;
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts = Vec::new();
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for item in content {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
            if kind == "text" {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            } else if kind == "resource" {
                if let Some(text) = item
                    .get("resource")
                    .and_then(|resource| resource.get("text"))
                    .and_then(Value::as_str)
                {
                    parts.push(text.to_string());
                }
            } else {
                parts.push(item.to_string());
            }
        }
    }
    if parts.is_empty()
        && let Some(structured) = result.get("structuredContent")
    {
        parts.push(structured.to_string());
    }
    let text: String = parts.join("\n").chars().take(MAX_OUTPUT_CHARS).collect();
    Ok((is_error, text))
}

fn read_config(path: &Path, out: &mut BTreeMap<String, McpServer>) {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            eprintln!("rin: cannot read MCP config `{}`: {error}", path.display());
            return;
        }
    };
    let file: ConfigFile = match serde_json::from_str(&text) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("rin: invalid MCP config `{}`: {error}", path.display());
            return;
        }
    };
    for (name, entry) in file.servers {
        let Some(url) = entry
            .url
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
        else {
            continue;
        };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        out.insert(
            name.clone(),
            McpServer {
                name,
                url,
                headers: entry.headers,
            },
        );
    }
}

fn cached_tools(server: &McpServer) -> Vec<McpTool> {
    let key = server_key(server);
    {
        let map = lock_cache();
        if let Some(entry) = map.get(&key) {
            let ttl = if entry.ok { SUCCESS_TTL } else { FAILURE_TTL };
            if entry.at.elapsed() < ttl {
                return entry.tools.clone();
            }
        }
    }
    match list_tools(server) {
        Ok(tools) => {
            lock_cache().insert(
                key,
                CachedTools {
                    at: Instant::now(),
                    ok: true,
                    tools: tools.clone(),
                },
            );
            tools
        }
        Err(error) => {
            eprintln!("rin: MCP server `{}` unavailable: {error}", server.name);
            lock_cache().insert(
                key,
                CachedTools {
                    at: Instant::now(),
                    ok: false,
                    tools: Vec::new(),
                },
            );
            Vec::new()
        }
    }
}

fn lock_cache() -> MutexGuard<'static, BTreeMap<String, CachedTools>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, CachedTools>>> = OnceLock::new();
    CACHE
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn server_key(server: &McpServer) -> String {
    let headers: Vec<String> = server
        .headers
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    format!("{}|{}", server.url, headers.join("&"))
}

fn bind_name(server: &str, tool: &str, used: &mut BTreeSet<String>) -> String {
    let base = callable_name(server, tool);
    if used.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2_u32;
    loop {
        let tail = format!("_{suffix}");
        let keep = MAX_NAME_CHARS.saturating_sub(tail.len());
        let candidate = format!("{}{tail}", base.chars().take(keep).collect::<String>());
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn callable_name(server: &str, tool: &str) -> String {
    let name = format!("mcp__{}__{}", sanitize_part(server), sanitize_part(tool));
    name.chars().take(MAX_NAME_CHARS).collect()
}

fn sanitize_part(part: &str) -> String {
    part.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn list_tools(server: &McpServer) -> Result<Vec<McpTool>, String> {
    let mut session = RpcSession::open(server)?;
    let result = session.send_request("tools/list", &json!({}))?;
    let Some(items) = result.get("tools").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut tools = Vec::new();
    for item in items {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let input_schema = item
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"}));
        tools.push(McpTool {
            name: name.to_string(),
            description,
            input_schema,
        });
    }
    Ok(tools)
}

impl RpcSession {
    fn open(server: &McpServer) -> Result<Self, String> {
        let client = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| format!("cannot create HTTP client: {error}"))?;
        let mut session = Self {
            client,
            server: server.clone(),
            session_id: None,
            next_id: 1,
        };
        session.send_request(
            "initialize",
            &json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "rin", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        // Some servers require the initialized notification before answering tool calls;
        // it has no reply, so a failure only affects that optional handshake step.
        if let Err(error) = session.notify("notifications/initialized") {
            eprintln!("rin: MCP initialized notification failed: {error}");
        }
        Ok(session)
    }

    fn headers(&self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        for (name, value) in &self.server.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| format!("invalid MCP header name `{name}`: {error}"))?;
            let value = HeaderValue::from_str(value)
                .map_err(|error| format!("invalid MCP header value: {error}"))?;
            headers.insert(name, value);
        }
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        headers.insert(
            "mcp-protocol-version",
            HeaderValue::from_static(PROTOCOL_VERSION),
        );
        if let Some(session_id) = &self.session_id
            && let Ok(value) = HeaderValue::from_str(session_id)
        {
            headers.insert("mcp-session-id", value);
        }
        Ok(headers)
    }

    fn notify(&self, method: &str) -> Result<(), String> {
        let body = json!({"jsonrpc": "2.0", "method": method});
        let response = self
            .client
            .post(&self.server.url)
            .headers(self.headers()?)
            .json(&body)
            .send()
            .map_err(|error| format!("request to `{}` failed: {error}", self.server.url))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("MCP returned {status}"));
        }
        Ok(())
    }

    fn send_request(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self
            .client
            .post(&self.server.url)
            .headers(self.headers()?)
            .json(&body)
            .send()
            .map_err(|error| format!("request to `{}` failed: {error}", self.server.url))?;
        if self.session_id.is_none() {
            self.session_id = response
                .headers()
                .get("mcp-session-id")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
        }
        let status = response.status();
        let text = response
            .text()
            .map_err(|error| format!("cannot read MCP response: {error}"))?;
        if !status.is_success() {
            return Err(format!("MCP returned {status}: {}", text.trim()));
        }
        parse_rpc_message(&text)
    }
}

fn parse_rpc_message(text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("empty MCP response".to_string());
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return rpc_result(&value);
    }
    for line in trimmed.lines() {
        let line = line.trim();
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(data)
            && (value.get("result").is_some() || value.get("error").is_some())
        {
            return rpc_result(&value);
        }
    }
    let snippet: String = trimmed.chars().take(120).collect();
    Err(format!("invalid MCP response: {snippet:?}"))
}

fn rpc_result(value: &Value) -> Result<Value, String> {
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        return Err(format!("MCP error: {message}"));
    }
    value
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response has no result".to_string())
}

#[cfg(test)]
mod tests {
    use super::{McpBinding, McpServer, McpTool, bind_name, call_tool, listing, load_servers};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;
    use tempfile::tempdir;

    fn response_with(body: &'static str, session: bool) -> Vec<u8> {
        let status = if body.is_empty() {
            "HTTP/1.1 202 Accepted\r\n"
        } else {
            "HTTP/1.1 200 OK\r\n"
        };
        let session = if session {
            "Mcp-Session-Id: session-1\r\n"
        } else {
            ""
        };
        format!(
            "{status}Content-Type: application/json\r\n{session}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn response(body: &'static str) -> Vec<u8> {
        response_with(body, false)
    }

    fn mock_mcp_server(responses: Vec<Vec<u8>>) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds mock MCP server");
        let addr = listener.local_addr().expect("mock address");
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for response in responses {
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
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let content_length = text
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
                requests.push(String::from_utf8_lossy(&request).to_string());
                stream.write_all(&response).expect("writes response");
                stream.flush().expect("flushes response");
            }
            requests
        });
        (format!("http://{addr}/mcp"), handle)
    }

    #[test]
    fn loads_http_servers_and_skips_stdio_entries() {
        let root = tempdir().expect("temp dir");
        let home = root.path().join("home");
        let project = root.path().join("project");
        fs::create_dir_all(home.join(".config").join("rin")).expect("global config dir");
        #[cfg(windows)]
        fs::create_dir_all(home.join(".rin")).expect("global config dir");
        fs::create_dir_all(&project).expect("project dir");
        fs::write(
            project.join(".mcp.json"),
            r#"{"mcpServers":{"local":{"command":"node","args":["x.js"]},"docs":{"url":"http://127.0.0.1:9/mcp","headers":{"X-Token":"t"}}}}"#,
        )
        .expect("writes project config");
        let servers = load_servers(&[project.display().to_string()], Some(&home));
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "docs");
        assert_eq!(servers[0].url, "http://127.0.0.1:9/mcp");
        assert_eq!(
            servers[0].headers.get("X-Token").map(String::as_str),
            Some("t")
        );
    }

    #[test]
    fn binds_unique_names_and_formats_listing() {
        let server = McpServer {
            name: "docs server".to_string(),
            url: "http://127.0.0.1:9/mcp".to_string(),
            headers: BTreeMap::new(),
        };
        let mut used = BTreeSet::new();
        let first = bind_name("docs server", "search/docs", &mut used);
        let second = bind_name("docs server", "search_docs", &mut used);
        assert_eq!(first, "mcp__docs_server__search_docs");
        assert_eq!(second, "mcp__docs_server__search_docs_2");
        assert!(
            first
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        );
        let binding = McpBinding {
            name: first,
            server,
            tool: McpTool {
                name: "search/docs".to_string(),
                description: "Search docs".to_string(),
                input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            },
        };
        let listing = listing(&[binding]);
        assert!(listing.contains("`mcp__docs_server__search_docs`: Search docs (args: query)"));
    }

    #[test]
    fn lists_and_calls_tools_over_http() {
        let initialize = response_with(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26"}}"#,
            true,
        );
        let initialized = response("");
        let tools = response(
            r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"Echo text","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}]}}"#,
        );
        let (url, server) = mock_mcp_server(vec![initialize, initialized, tools]);
        let config = McpServer {
            name: "demo".to_string(),
            url,
            headers: BTreeMap::new(),
        };
        let found = super::list_tools(&config).expect("lists tools");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "echo");
        let requests = server.join().expect("joins mock server");
        assert!(
            requests[2]
                .to_ascii_lowercase()
                .contains("mcp-session-id: session-1")
        );

        let initialize = response(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#);
        let initialized = response("");
        let called = response(
            r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"hello"}]}}"#,
        );
        let (url, server) = mock_mcp_server(vec![initialize, initialized, called]);
        let config = McpServer {
            name: "demo".to_string(),
            url,
            headers: BTreeMap::new(),
        };
        let (is_error, output) =
            call_tool(&config, "echo", &Value::Object(serde_json::Map::new())).expect("calls tool");
        assert!(!is_error);
        assert_eq!(output, "hello");
        let requests = server.join().expect("joins mock server");
        assert!(requests[2].contains("\"tools/call\""));
    }
}
