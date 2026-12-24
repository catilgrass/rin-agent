//! MCP servers: configuration under the config directory, embedded servers,
//! tool listing and tool calls.
//!
//! External servers use streamable HTTP. A configured `start` command is only
//! tried when an MCP usage is being injected and connecting fails; embedded
//! servers live in process and are always available when their usage is in the
//! session.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::atomic::write_atomic;
use crate::directories::is_ssh_directory;
use crate::paths::config_dir;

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
/// Directory holding one JSON file per configured MCP server.
const MCP_DIR: &str = "mcps";
/// How long an injection keeps polling a server after starting it.
const START_TIMEOUT: Duration = Duration::from_secs(8);
/// Delay between connection attempts after starting a server.
const START_RETRY: Duration = Duration::from_millis(250);
/// Longest callable tool name accepted by chat completion providers.
const MAX_NAME_CHARS: usize = 64;
/// Embedded MCP server that manages configured MCP servers.
const MCP_MANAGER_NAME: &str = "rin-mcp-manager";
/// Windows process creation flag that keeps console helpers hidden.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Observed state of configured MCP servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpStatus {
    /// The endpoint accepts connections or the server is embedded.
    Connected,
    /// A configured process is running but the endpoint is not reachable yet.
    Starting,
    /// No configured process is running and the endpoint is unreachable.
    Stopped,
}

/// One configured external MCP server stored as `<name>.json` under `mcps/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpConfig {
    /// Unique server name used for callable tool prefixes.
    pub name: String,
    /// Streamable HTTP endpoint URL.
    pub url: String,
    /// Extra request headers sent to the server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Optional command line used to start the server when connecting fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// Optional command line used to stop the server when its config is deleted or stopped manually.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
    /// Optional process name used to stop the server when no stop command is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// Working directory for `start`, either `project` or an absolute path.
    #[serde(default = "default_cwd")]
    pub cwd: String,
}

fn default_cwd() -> String {
    "project".to_string()
}

/// Metadata attached to an MCP usage element naming its server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRef {
    /// Configured or embedded server name.
    pub server: String,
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

/// Transport of an MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpTransport {
    /// Streamable HTTP endpoint.
    Http {
        /// Endpoint URL.
        url: String,
        /// Extra request headers.
        headers: BTreeMap<String, String>,
    },
    /// Embedded in-process server registered by name.
    Internal,
}

/// One MCP server reachable for tool listing and calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    /// Server name.
    pub name: String,
    /// How to reach the server.
    pub transport: McpTransport,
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

/// Descriptor of one MCP server embedded in Rin.
pub struct InternalMcp {
    /// Unique embedded server name.
    pub name: &'static str,
    /// Short description shown in the sidebar and usage elements.
    pub description: &'static str,
    /// Returns the tools this server exposes.
    pub tools: fn() -> Vec<McpTool>,
    /// Calls one tool and returns whether it reported an error and its output.
    pub call: fn(&str, &Value) -> (bool, String),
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

struct ConfigEntry {
    config: McpConfig,
    path: PathBuf,
}

/// Returns the embedded MCP servers compiled into Rin.
#[must_use]
pub fn internal_mcps() -> &'static [InternalMcp] {
    static SERVERS: [InternalMcp; 1] = [InternalMcp {
        name: MCP_MANAGER_NAME,
        description: "Manages configured MCP servers as JSON files in the rin config directory.",
        tools: manager_tools,
        call: manager_call,
    }];
    &SERVERS
}

fn find_internal(name: &str) -> Option<&'static InternalMcp> {
    internal_mcps().iter().find(|server| server.name == name)
}

/// Returns the directory holding configured MCP server JSON files.
#[must_use]
pub fn mcps_dir() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(MCP_DIR))
}

/// Loads valid configured MCP servers from the config directory.
#[must_use]
pub fn load_configs() -> Vec<McpConfig> {
    let Some(dir) = mcps_dir() else {
        return Vec::new();
    };
    load_configs_in(&dir)
}

/// Loads valid configured MCP servers from one directory.
#[must_use]
pub fn load_configs_in(dir: &Path) -> Vec<McpConfig> {
    load_entries(dir)
        .into_iter()
        .map(|entry| entry.config)
        .collect()
}

fn load_entries(dir: &Path) -> Vec<ConfigEntry> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            eprintln!(
                "rin: cannot read MCP config directory `{}`: {error}",
                dir.display()
            );
            return Vec::new();
        }
    };
    let mut configs = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                eprintln!(
                    "rin: cannot read MCP config directory `{}`: {error}",
                    dir.display()
                );
                continue;
            }
        };
        let path = entry.path();
        if path
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("rin: cannot read MCP config `{}`: {error}", path.display());
                continue;
            }
        };
        match serde_json::from_str::<McpConfig>(&text) {
            Ok(config) => {
                if let Err(errors) = validate_config(&config) {
                    eprintln!(
                        "rin: invalid MCP config `{}`: {}",
                        path.display(),
                        errors.join("; ")
                    );
                    continue;
                }
                configs.push(ConfigEntry { config, path });
            }
            Err(error) => {
                eprintln!("rin: invalid MCP config `{}`: {error}", path.display());
            }
        }
    }
    configs.sort_by(|left, right| {
        left.config
            .name
            .to_lowercase()
            .cmp(&right.config.name.to_lowercase())
    });
    configs
}

/// Validates one configured MCP server.
///
/// # Errors
///
/// Returns every validation message when a field is missing or malformed.
pub fn validate_config(config: &McpConfig) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    let name = config.name.trim();
    if name.is_empty() {
        errors.push("`name` is required".to_string());
    } else if name != config.name {
        errors.push("`name` must not have surrounding whitespace".to_string());
    } else if name.chars().count() > MAX_NAME_CHARS {
        errors.push(format!(
            "`name` must be at most {MAX_NAME_CHARS} characters"
        ));
    } else if name == "." || name == ".." {
        errors.push("`name` must not be `.` or `..`".to_string());
    } else if name.chars().any(|ch| {
        ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        errors.push("`name` must not contain path separators or reserved characters".to_string());
    } else if find_internal(name).is_some() {
        errors.push(format!(
            "`name` `{name}` is reserved by an embedded MCP server"
        ));
    }

    let url = config.url.trim();
    if url.is_empty() {
        errors.push("`url` is required".to_string());
    } else if url != config.url {
        errors.push("`url` must not have surrounding whitespace".to_string());
    } else if !(url.starts_with("http://") || url.starts_with("https://"))
        || url.chars().any(char::is_whitespace)
    {
        errors.push("`url` must be an http:// or https:// address without whitespace".to_string());
    }

    for (header, value) in &config.headers {
        if HeaderName::from_bytes(header.as_bytes()).is_err() {
            errors.push(format!("`headers` has an invalid header name `{header}`"));
        }
        if HeaderValue::from_str(value).is_err() {
            errors.push(format!("`headers` has an invalid value for `{header}`"));
        }
    }

    for (field, value) in [
        ("start", config.start.as_ref()),
        ("stop", config.stop.as_ref()),
        ("process", config.process.as_ref()),
    ] {
        if value.is_some_and(|text| text.trim().is_empty()) {
            errors.push(format!("`{field}` must be non-empty when set"));
        }
    }

    let cwd = config.cwd.trim();
    if cwd.is_empty() || (cwd != "project" && !Path::new(cwd).is_absolute()) {
        errors.push("`cwd` must be `project` or an absolute path".to_string());
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Returns the JSON Schema of one MCP server config object.
#[must_use]
pub fn config_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Rin MCP server config",
        "type": "object",
        "additionalProperties": false,
        "required": ["name", "url"],
        "properties": {
            "name": {
                "type": "string",
                "description": "Unique server name. It prefixes callable tool names and names the config file."
            },
            "url": {
                "type": "string",
                "description": "Streamable HTTP endpoint URL starting with http:// or https://."
            },
            "headers": {
                "type": "object",
                "additionalProperties": {"type": "string"},
                "description": "Optional extra HTTP request headers."
            },
            "start": {
                "type": "string",
                "description": "Optional command line used to start the server when an injection cannot connect."
            },
            "stop": {
                "type": "string",
                "description": "Optional command line used to stop the server when its config is deleted."
            },
            "process": {
                "type": "string",
                "description": "Optional process name used to stop the server when no stop command is set."
            },
            "cwd": {
                "type": "string",
                "default": "project",
                "description": "Working directory for `start`: `project` for the first associated project directory, or an absolute fixed path."
            }
        }
    })
}

/// Creates one configured MCP server file.
///
/// # Errors
///
/// Returns a validation, duplicate-name or file error message.
pub fn create_config(config: &McpConfig) -> Result<(), String> {
    let dir = mcps_dir().ok_or_else(|| "Cannot determine the config directory".to_string())?;
    create_config_in(&dir, config)
}

fn create_config_in(dir: &Path, config: &McpConfig) -> Result<(), String> {
    validate_config(config).map_err(|errors| errors.join("; "))?;
    let entries = load_entries_for(dir);
    if entries
        .iter()
        .any(|entry| entry.config.name.eq_ignore_ascii_case(&config.name))
    {
        return Err(format!("MCP server `{}` already exists", config.name));
    }
    write_config(dir, config)
}

/// Replaces an existing configured MCP server, optionally renaming it.
///
/// # Errors
///
/// Returns a validation, missing-server, duplicate-name or file error message.
pub fn update_config(previous: &str, config: &McpConfig) -> Result<(), String> {
    let dir = mcps_dir().ok_or_else(|| "Cannot determine the config directory".to_string())?;
    update_config_in(&dir, previous, config)
}

fn update_config_in(dir: &Path, previous: &str, config: &McpConfig) -> Result<(), String> {
    validate_config(config).map_err(|errors| errors.join("; "))?;
    let entries = load_entries_for(dir);
    let old = entries
        .iter()
        .find(|entry| entry.config.name == previous)
        .ok_or_else(|| format!("MCP server `{previous}` does not exist"))?;
    if previous != config.name
        && entries.iter().any(|entry| {
            entry.config.name.eq_ignore_ascii_case(&config.name) && entry.config.name != previous
        })
    {
        return Err(format!("MCP server `{}` already exists", config.name));
    }
    let old_path = old.path.clone();
    write_config(dir, config)?;
    let new_path = dir.join(format!("{}.json", config.name));
    let same_path = if cfg!(windows) {
        old_path
            .to_string_lossy()
            .eq_ignore_ascii_case(&new_path.to_string_lossy())
    } else {
        old_path == new_path
    };
    if previous != config.name
        && !same_path
        && let Err(error) = fs::remove_file(&old_path)
    {
        eprintln!(
            "rin: cannot remove old MCP config `{}`: {error}",
            old_path.display()
        );
    }
    Ok(())
}

/// Deletes one configured MCP server and tries its stop command or process name.
///
/// # Errors
///
/// Returns a missing-server or file error message.
pub fn delete_config(name: &str) -> Result<(), String> {
    let dir = mcps_dir().ok_or_else(|| "Cannot determine the config directory".to_string())?;
    delete_config_in(&dir, name)
}

fn delete_config_in(dir: &Path, name: &str) -> Result<(), String> {
    if find_internal(name).is_some() {
        return Err(format!(
            "MCP server `{name}` is embedded and cannot be deleted"
        ));
    }
    let entries = load_entries_for(dir);
    let entry = entries
        .iter()
        .find(|entry| entry.config.name == name)
        .ok_or_else(|| format!("MCP server `{name}` does not exist"))?;
    fs::remove_file(&entry.path).map_err(|error| {
        format!(
            "cannot delete MCP config `{}`: {error}",
            entry.path.display()
        )
    })?;
    if let Err(error) = stop_config(&entry.config) {
        eprintln!(
            "rin: cannot stop MCP server `{}`: {error}",
            entry.config.name
        );
    }
    Ok(())
}

fn load_entries_for(dir: &Path) -> Vec<ConfigEntry> {
    load_entries(dir)
}

fn write_config(dir: &Path, config: &McpConfig) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| {
        format!(
            "cannot create MCP config directory `{}`: {error}",
            dir.display()
        )
    })?;
    let path = dir.join(format!("{}.json", config.name));
    let mut text = serde_json::to_string_pretty(config)
        .map_err(|error| format!("cannot encode MCP config `{}`: {error}", config.name))?;
    text.push('\n');
    write_atomic(&path, text.as_bytes())
        .map_err(|error| format!("cannot write MCP config `{}`: {error}", path.display()))?;
    Ok(())
}

/// Observes whether a configured MCP server is reachable without starting it.
#[must_use]
pub fn probe_status(config: &McpConfig) -> McpStatus {
    if endpoint_reachable(&config.url) {
        return McpStatus::Connected;
    }
    if config.process.as_deref().is_some_and(process_running) {
        return McpStatus::Starting;
    }
    McpStatus::Stopped
}

fn endpoint_reachable(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let Ok(addresses) = url.socket_addrs(|| None) else {
        return false;
    };
    addresses
        .into_iter()
        .any(|address| TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).is_ok())
}

fn process_running(process: &str) -> bool {
    let process = process.trim();
    if process.is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        let image = if process.to_ascii_lowercase().ends_with(".exe") {
            process.to_string()
        } else {
            format!("{process}.exe")
        };
        let mut command = Command::new("tasklist");
        command
            .args(["/NH", "/FO", "CSV"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        hide_console(&mut command);
        let output = match command.output() {
            Ok(output) if output.status.success() => output,
            _ => return false,
        };
        String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            line.split(',')
                .next()
                .map(|name| name.trim().trim_matches('"'))
                .is_some_and(|name| name.eq_ignore_ascii_case(&image))
        })
    }
    #[cfg(not(windows))]
    {
        let Ok(entries) = fs::read_dir("/proc") else {
            return false;
        };
        let truncated: String = process.chars().take(15).collect();
        entries.flatten().any(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return false;
            }
            fs::read_to_string(path.join("comm")).is_ok_and(|comm| {
                let comm = comm.trim();
                comm == process || comm == truncated
            })
        })
    }
}

/// Stops one configured MCP server using its stop command or process name.
///
/// # Errors
///
/// Returns a message when the server is embedded, not configured, has neither
/// a stop command nor a process name, or the stop helper cannot start.
pub fn stop_server(name: &str) -> Result<(), String> {
    if find_internal(name).is_some() {
        return Err(format!(
            "MCP server `{name}` is embedded and cannot be stopped"
        ));
    }
    let config =
        find_config(name).ok_or_else(|| format!("MCP server `{name}` is not configured"))?;
    stop_config(&config)
}

/// Builds the MCP usage body for one server, connecting and starting it when needed.
///
/// # Errors
///
/// Returns a message when the server is not configured or cannot be reached
/// after its optional start command runs.
pub fn usage_for_server(name: &str, projects: &[String]) -> Result<String, String> {
    if let Some(internal) = find_internal(name) {
        let tools = (internal.tools)();
        return Ok(usage_listing(name, internal.description, &tools));
    }
    let config =
        find_config(name).ok_or_else(|| format!("MCP server `{name}` is not configured"))?;
    let tools = connect_and_list(&config, projects)?;
    Ok(usage_listing(&config.name, "", &tools))
}

fn find_config(name: &str) -> Option<McpConfig> {
    load_configs()
        .into_iter()
        .find(|config| config.name == name)
}

/// Resolves the session's MCP usage servers into callable tool bindings.
///
/// Unconfigured servers and unreachable HTTP servers contribute no tools, so a
/// deleted or broken source never advertises tools the model cannot call.
#[must_use]
pub fn bindings_for(servers: &[String]) -> Vec<McpBinding> {
    let configs = load_configs();
    let mut bindings = Vec::new();
    let mut used = BTreeSet::new();
    for name in servers {
        if let Some(internal) = find_internal(name) {
            let server = McpServer {
                name: name.clone(),
                transport: McpTransport::Internal,
            };
            for tool in (internal.tools)() {
                let callable = bind_name(name, &tool.name, &mut used);
                bindings.push(McpBinding {
                    name: callable,
                    server: server.clone(),
                    tool,
                });
            }
            continue;
        }
        let Some(config) = configs.iter().find(|config| &config.name == name) else {
            continue;
        };
        let server = McpServer::from_config(config);
        for tool in cached_tools(&server) {
            let callable = bind_name(name, &tool.name, &mut used);
            bindings.push(McpBinding {
                name: callable,
                server: server.clone(),
                tool,
            });
        }
    }
    bindings
}

fn usage_listing(server: &str, description: &str, tools: &[McpTool]) -> String {
    let mut lines = Vec::new();
    if description.is_empty() {
        lines.push(format!("MCP server `{server}` exposes these tools:"));
    } else {
        lines.push(format!("MCP server `{server}`: {description}"));
        lines.push("It exposes these tools:".to_string());
    }
    for tool in tools {
        let callable = callable_name(server, &tool.name);
        let description = tool.description.replace('\n', " ");
        let description = description.trim();
        let args: Vec<&str> = tool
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
            lines.push(format!("- `{callable}`{suffix}"));
        } else {
            lines.push(format!("- `{callable}`: {description}{suffix}"));
        }
    }
    if tools.is_empty() {
        lines.push("It currently exposes no tools.".to_string());
    }
    lines.push("Call each tool by its full name.".to_string());
    lines.join("\n")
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
    if matches!(server.transport, McpTransport::Internal) {
        let internal = find_internal(&server.name)
            .ok_or_else(|| format!("unknown embedded MCP server `{}`", server.name))?;
        return Ok((internal.call)(tool, arguments));
    }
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

fn connect_and_list(config: &McpConfig, projects: &[String]) -> Result<Vec<McpTool>, String> {
    let server = McpServer::from_config(config);
    let first_error = match list_tools(&server) {
        Ok(tools) => {
            cache_tools(&server, &tools);
            return Ok(tools);
        }
        Err(error) => error,
    };
    if config
        .start
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        return Err(first_error);
    }
    start_config(config, projects)
        .map_err(|error| format!("{first_error}; cannot start server: {error}"))?;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut last = first_error;
    while Instant::now() < deadline {
        thread::sleep(START_RETRY);
        match list_tools(&server) {
            Ok(tools) => {
                cache_tools(&server, &tools);
                return Ok(tools);
            }
            Err(error) => last = error,
        }
    }
    Err(format!(
        "MCP server `{}` did not answer after start: {last}",
        config.name
    ))
}

fn start_config(config: &McpConfig, projects: &[String]) -> Result<(), String> {
    let Some(command) = config
        .start
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())
    else {
        return Err("no start command configured".to_string());
    };
    let cwd = resolve_cwd(&config.cwd, projects)?;
    if !cwd.is_dir() {
        return Err(format!(
            "MCP working directory `{}` does not exist",
            cwd.display()
        ));
    }
    let mut child = shell_command(command);
    hide_console(&mut child);
    child
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    child
        .spawn()
        .map_err(|error| format!("cannot spawn `{command}`: {error}"))?;
    Ok(())
}

fn stop_config(config: &McpConfig) -> Result<(), String> {
    if let Some(command) = config
        .stop
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())
    {
        let mut child = shell_command(command);
        hide_console(&mut child);
        child
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("cannot spawn `{command}`: {error}"))?;
        return Ok(());
    }
    let Some(process) = config
        .process
        .as_deref()
        .map(str::trim)
        .filter(|process| !process.is_empty())
    else {
        return Err("no stop command or process configured".to_string());
    };
    #[cfg(windows)]
    {
        let mut command = Command::new("taskkill");
        command
            .args(["/IM", process, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut command);
        command
            .spawn()
            .map_err(|error| format!("cannot spawn taskkill: {error}"))?;
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("pkill");
        command
            .args(["-x", process])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
            .spawn()
            .map_err(|error| format!("cannot spawn pkill: {error}"))?;
    }
    Ok(())
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    // Helper processes must not flash console windows when started from the GUI.
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
const fn hide_console(_command: &mut Command) {}

fn resolve_cwd(spec: &str, projects: &[String]) -> Result<PathBuf, String> {
    let spec = spec.trim();
    if spec.is_empty() || spec == "project" {
        let first = projects
            .first()
            .filter(|project| !is_ssh_directory(project))
            .ok_or_else(|| {
                "no associated project directory for MCP working directory".to_string()
            })?;
        return Ok(PathBuf::from(first));
    }
    let path = PathBuf::from(spec);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("MCP working directory `{spec}` is not absolute"))
    }
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut child = Command::new("cmd");
        // cmd.exe does not unescape the backslash-quoted arguments std builds,
        // so quoted executable paths break when passed through `args`.
        child.raw_arg("/C");
        child.raw_arg(command);
        child
    }
    #[cfg(not(windows))]
    {
        let mut child = Command::new("sh");
        child.args(["-c", command]);
        child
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
            cache_tools(server, &tools);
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

fn cache_tools(server: &McpServer, tools: &[McpTool]) {
    lock_cache().insert(
        server_key(server),
        CachedTools {
            at: Instant::now(),
            ok: true,
            tools: tools.to_vec(),
        },
    );
}

fn lock_cache() -> MutexGuard<'static, BTreeMap<String, CachedTools>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, CachedTools>>> = OnceLock::new();
    CACHE
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn server_key(server: &McpServer) -> String {
    match &server.transport {
        McpTransport::Internal => format!("internal:{}", server.name),
        McpTransport::Http { url, headers } => {
            let headers: Vec<String> = headers
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            format!("http:{url}|{}", headers.join("&"))
        }
    }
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

impl McpServer {
    fn from_config(config: &McpConfig) -> Self {
        Self {
            name: config.name.clone(),
            transport: McpTransport::Http {
                url: config.url.clone(),
                headers: config.headers.clone(),
            },
        }
    }

    fn http_endpoint(&self) -> Result<(&str, &BTreeMap<String, String>), String> {
        match &self.transport {
            McpTransport::Http { url, headers } => Ok((url, headers)),
            McpTransport::Internal => Err(format!("MCP server `{}` is embedded", self.name)),
        }
    }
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
        let (_, configured) = self.server.http_endpoint()?;
        let mut headers = HeaderMap::new();
        for (name, value) in configured {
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
        let (url, _) = self.server.http_endpoint()?;
        let body = json!({"jsonrpc": "2.0", "method": method});
        let response = self
            .client
            .post(url)
            .headers(self.headers()?)
            .json(&body)
            .send()
            .map_err(|error| format!("request to `{url}` failed: {error}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("MCP returned {status}"));
        }
        Ok(())
    }

    fn send_request(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let url = self.server.http_endpoint()?.0.to_string();
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self
            .client
            .post(&url)
            .headers(self.headers()?)
            .json(&body)
            .send()
            .map_err(|error| format!("request to `{url}` failed: {error}"))?;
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

fn json_text(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string())
}

fn manager_tools() -> Vec<McpTool> {
    vec![
        McpTool {
            name: "list".to_string(),
            description: "List configured MCP servers and embedded MCP servers. Configured servers are JSON files under the rin config directory `mcps/`.".to_string(),
            input_schema: json!({"type": "object", "properties": {}}),
        },
        McpTool {
            name: "get".to_string(),
            description: "Read one configured MCP server config by name as JSON.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Configured MCP server name."}
                },
                "required": ["name"]
            }),
        },
        McpTool {
            name: "create".to_string(),
            description: "Create one configured MCP server from a JSON config object and save it under `mcps/`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "config": {"type": "object", "description": "MCP server config object matching the schema tool."}
                },
                "required": ["config"]
            }),
        },
        McpTool {
            name: "update".to_string(),
            description: "Replace one configured MCP server. `name` selects the current server and `config` is the new config; the config name may change to rename it.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Current configured MCP server name."},
                    "config": {"type": "object", "description": "New MCP server config object matching the schema tool."}
                },
                "required": ["name", "config"]
            }),
        },
        McpTool {
            name: "delete".to_string(),
            description: "Delete one configured MCP server by name and run its stop command or process name when set.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Configured MCP server name."}
                },
                "required": ["name"]
            }),
        },
        McpTool {
            name: "schema".to_string(),
            description: "Return the JSON Schema for one MCP server config object.".to_string(),
            input_schema: json!({"type": "object", "properties": {}}),
        },
        McpTool {
            name: "validate".to_string(),
            description: "Validate one MCP server config object without saving it and return a JSON result with any errors.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "config": {"type": "object", "description": "MCP server config object matching the schema tool."}
                },
                "required": ["config"]
            }),
        },
    ]
}

fn manager_call(tool: &str, args: &Value) -> (bool, String) {
    match tool {
        "list" => {
            let embedded: Vec<Value> = internal_mcps()
                .iter()
                .map(|server| {
                    json!({
                        "name": server.name,
                        "description": server.description
                    })
                })
                .collect();
            (
                false,
                json_text(&json!({
                    "embedded": embedded,
                    "configured": load_configs()
                })),
            )
        }
        "get" => {
            let name = match manager_name_arg(args) {
                Ok(name) => name,
                Err(error) => return (true, error),
            };
            find_config(&name).map_or_else(
                || (true, format!("MCP server `{name}` does not exist")),
                |config| (false, json_text(&config_as_value(&config))),
            )
        }
        "create" => match parse_config_arg(args) {
            Ok(config) => match create_config(&config) {
                Ok(()) => (false, json_text(&config_as_value(&config))),
                Err(error) => (true, error),
            },
            Err(error) => (true, error),
        },
        "update" => {
            let name = match manager_name_arg(args) {
                Ok(name) => name,
                Err(error) => return (true, error),
            };
            match parse_config_arg(args) {
                Ok(config) => match update_config(&name, &config) {
                    Ok(()) => (false, json_text(&config_as_value(&config))),
                    Err(error) => (true, error),
                },
                Err(error) => (true, error),
            }
        }
        "delete" => match manager_name_arg(args) {
            Ok(name) => match delete_config(&name) {
                Ok(()) => (false, format!("Deleted MCP server `{name}`.")),
                Err(error) => (true, error),
            },
            Err(error) => (true, error),
        },
        "schema" => (false, json_text(&config_schema())),
        "validate" => (false, json_text(&validate_tool(args))),
        other => (true, format!("Unknown rin-mcp-manager tool `{other}`.")),
    }
}

fn validate_tool(args: &Value) -> Value {
    args.get("config").cloned().map_or_else(
        || json!({"valid": false, "errors": ["missing `config` object"]}),
        |value| match serde_json::from_value::<McpConfig>(value) {
            Ok(config) => match validate_config(&config) {
                Ok(()) => json!({"valid": true}),
                Err(errors) => json!({"valid": false, "errors": errors}),
            },
            Err(error) => json!({"valid": false, "errors": [format!("invalid config: {error}")]}),
        },
    )
}

fn manager_name_arg(args: &Value) -> Result<String, String> {
    args.get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "missing `name` string".to_string())
}

fn parse_config_arg(args: &Value) -> Result<McpConfig, String> {
    let value = args
        .get("config")
        .ok_or_else(|| "missing `config` object".to_string())?;
    serde_json::from_value::<McpConfig>(value.clone())
        .map_err(|error| format!("invalid config: {error}"))
}

fn config_as_value(config: &McpConfig) -> Value {
    serde_json::to_value(config).unwrap_or_else(|_| json!({}))
}

#[cfg(test)]
#[allow(clippy::too_many_lines)]
mod tests {
    #[cfg(windows)]
    use super::shell_command;
    use super::{
        McpConfig, McpServer, McpStatus, McpTransport, bindings_for, call_tool, config_schema,
        create_config_in, delete_config_in, internal_mcps, load_configs_in, manager_call,
        probe_status, resolve_cwd, update_config_in, usage_for_server, validate_config,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::thread;
    use tempfile::tempdir;

    fn config(name: &str, url: &str) -> McpConfig {
        McpConfig {
            name: name.to_string(),
            url: url.to_string(),
            headers: BTreeMap::new(),
            start: None,
            stop: None,
            process: None,
            cwd: "project".to_string(),
        }
    }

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
    fn validates_configs_and_cwd_modes() {
        let mut value = config("filesystem", "http://127.0.0.1:9000/mcp");
        assert!(validate_config(&value).is_ok());
        value.name = "rin-mcp-manager".to_string();
        assert!(validate_config(&value).unwrap_err()[0].contains("reserved"));
        value.name = "bad/name".to_string();
        assert!(validate_config(&value).is_err());
        value.name = "filesystem".to_string();
        value.url = "ftp://example".to_string();
        assert!(validate_config(&value).is_err());
        value.url = "http://127.0.0.1:9000/mcp".to_string();
        value.cwd = "relative".to_string();
        assert!(validate_config(&value).is_err());
        value.cwd = "project".to_string();
        value.start = Some("  ".to_string());
        assert!(validate_config(&value).is_err());
    }

    #[test]
    fn stores_and_updates_config_files() {
        let dir = tempdir().expect("temp dir");
        let first = config("first", "http://127.0.0.1:9000/mcp");
        create_config_in(dir.path(), &first).expect("creates config");
        assert_eq!(load_configs_in(dir.path()), vec![first.clone()]);
        assert!(create_config_in(dir.path(), &first).is_err());

        let mut renamed = first;
        renamed.name = "second".to_string();
        renamed.start = Some("node server.js".to_string());
        update_config_in(dir.path(), "first", &renamed).expect("updates config");
        assert_eq!(load_configs_in(dir.path()), vec![renamed]);
        assert!(!dir.path().join("first.json").exists());
        delete_config_in(dir.path(), "second").expect("deletes config");
        assert_eq!(load_configs_in(dir.path()), Vec::<McpConfig>::new());
    }

    #[test]
    fn schema_describes_the_config_fields() {
        let schema = config_schema();
        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties");
        for field in ["name", "url", "headers", "start", "stop", "process", "cwd"] {
            assert!(properties.contains_key(field), "missing {field}");
        }
    }

    #[test]
    fn embedded_manager_lists_its_tools_and_validates_configs() {
        let manager = internal_mcps()
            .iter()
            .find(|server| server.name == "rin-mcp-manager")
            .expect("manager exists");
        let tools = (manager.tools)();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        for expected in [
            "list", "get", "create", "update", "delete", "schema", "validate",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
        let (is_error, output) = (manager.call)(
            "validate",
            &json!({"config": {"name": "bad", "url": "ftp://x"}}),
        );
        assert!(!is_error);
        assert!(output.contains("\"valid\": false"));
        let (is_error, output) = (manager.call)(
            "validate",
            &json!({"config": {"name": "ok", "url": "http://127.0.0.1:1/mcp"}}),
        );
        assert!(!is_error);
        assert!(output.contains("\"valid\": true"));
        let (_, schema) = (manager.call)("schema", &json!({}));
        assert!(schema.contains("\"url\""));
    }

    #[test]
    fn embedded_manager_usage_lists_callable_tool_names() {
        let body = usage_for_server("rin-mcp-manager", &[]).expect("usage");
        assert!(body.contains("rin-mcp-manager"));
        assert!(body.contains("mcp__rin-mcp-manager__create"));
    }

    #[test]
    fn binds_embedded_server_tools() {
        let bindings = bindings_for(&["rin-mcp-manager".to_string()]);
        assert!(!bindings.is_empty());
        assert!(
            bindings
                .iter()
                .all(|binding| { matches!(binding.server.transport, McpTransport::Internal) })
        );
        assert!(
            bindings
                .iter()
                .any(|binding| binding.name == "mcp__rin-mcp-manager__list")
        );
    }

    #[cfg(windows)]
    #[test]
    fn start_command_keeps_quoted_executable_paths() {
        let comspec = std::env::var("COMSPEC").expect("COMSPEC is set");
        let command = format!("\"{comspec}\" /C exit 0");
        let status = shell_command(&command)
            .status()
            .expect("runs shell command");
        assert!(status.success());
    }

    #[test]
    fn probes_endpoint_status_without_starting() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds test listener");
        let addr = listener.local_addr().expect("listener address");
        let mut value = config("probe", &format!("http://{addr}/mcp"));
        assert_eq!(probe_status(&value), McpStatus::Connected);
        drop(listener);
        assert_eq!(probe_status(&value), McpStatus::Stopped);
        value.process = Some("rin-test-missing-process".to_string());
        assert_eq!(probe_status(&value), McpStatus::Stopped);
    }

    #[test]
    fn resolves_project_and_fixed_cwds() {
        let dir = tempdir().expect("temp dir");
        let project = dir.path().join("project");
        fs::create_dir_all(&project).expect("project dir");
        let projects = vec![project.display().to_string()];
        assert_eq!(
            resolve_cwd("project", &projects).expect("project cwd"),
            project
        );
        assert!(resolve_cwd("relative", &projects).is_err());
        assert_eq!(
            resolve_cwd(&dir.path().display().to_string(), &projects).expect("fixed cwd"),
            dir.path()
        );
    }

    #[test]
    fn lists_and_calls_http_tools() {
        let init = response_with(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26"}}"#,
            true,
        );
        let notify = response_with("", false);
        let list = response_with(
            r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"search","description":"Find files","inputSchema":{"type":"object","properties":{"query":{"type":"string"}}}}]}}"#,
            false,
        );
        let call = response_with(
            r#"{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"found"}]}}"#,
            false,
        );
        let responses = vec![init.clone(), notify.clone(), list, init, notify, call];
        let (url, handle) = mock_mcp_server(responses);
        let config = config("demo", &url);
        let server = McpServer::from_config(&config);
        let tools = super::list_tools(&server).expect("lists tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "search");
        let (is_error, output) =
            call_tool(&server, "search", &json!({"query": "needle"})).expect("calls tool");
        assert!(!is_error);
        assert_eq!(output, "found");
        let requests = handle.join().expect("joins mock");
        assert_eq!(requests.len(), 6);
        assert!(requests[2].contains("tools/list"));
        assert!(requests[4].contains("notifications/initialized"));
        assert!(requests[5].contains("tools/call"));
    }

    #[test]
    fn manager_validate_rejects_unknown_fields() {
        let (_, output) = manager_call(
            "validate",
            &json!({"config": {"name": "x", "url": "http://127.0.0.1:1/mcp", "extra": true}}),
        );
        assert!(output.contains("\"valid\": false"));
    }

    #[test]
    fn loads_configs_ignores_non_json_and_invalid_files() {
        let dir = tempdir().expect("temp dir");
        fs::write(dir.path().join("note.txt"), "ignore").expect("writes note");
        fs::write(
            dir.path().join("bad.json"),
            r#"{"name":"bad","url":"not-a-url"}"#,
        )
        .expect("writes bad");
        fs::write(
            dir.path().join("good.json"),
            r#"{"name":"good","url":"http://127.0.0.1:1/mcp"}"#,
        )
        .expect("writes good");
        let configs = load_configs_in(dir.path());
        assert_eq!(configs.len(), 1);
        assert_eq!(configs[0].name, "good");
        assert_eq!(configs[0].cwd, "project");
    }
}
