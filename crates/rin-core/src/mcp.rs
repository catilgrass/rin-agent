//! MCP configuration types and validation shared by the wire protocol and backend.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Longest server name accepted by the configuration format.
const MAX_NAME_CHARS: usize = 64;

/// Embedded MCP server that manages configured MCP servers.
pub const MCP_MANAGER_NAME: &str = "rin-mcp-manager";

/// Embedded MCP server names reserved by Rin.
const INTERNAL_MCP_NAMES: [&str; 1] = [MCP_MANAGER_NAME];

/// Observed state of configured MCP servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

impl McpServer {
    /// Builds the HTTP server descriptor for one configured MCP server.
    #[must_use]
    pub fn from_config(config: &McpConfig) -> Self {
        Self {
            name: config.name.clone(),
            transport: McpTransport::Http {
                url: config.url.clone(),
                headers: config.headers.clone(),
            },
        }
    }

    /// Returns the HTTP endpoint and configured headers, rejecting embedded servers.
    ///
    /// # Errors
    ///
    /// Returns a message when this server is embedded.
    pub fn http_endpoint(&self) -> Result<(&str, &BTreeMap<String, String>), String> {
        match &self.transport {
            McpTransport::Http { url, headers } => Ok((url, headers)),
            McpTransport::Internal => Err(format!("MCP server `{}` is embedded", self.name)),
        }
    }
}

/// Metadata of one embedded MCP server shown to frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InternalMcpSummary {
    /// Unique embedded server name.
    pub name: String,
    /// Short description shown in the sidebar and usage elements.
    pub description: String,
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
    } else if INTERNAL_MCP_NAMES.contains(&name) {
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
        if !valid_header_name(header) {
            errors.push(format!("`headers` has an invalid header name `{header}`"));
        }
        if !valid_header_value(value) {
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

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn valid_header_value(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte == b'\t' || (0x20..=0x7e).contains(&byte) || byte >= 0x80)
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

#[cfg(test)]
mod tests {
    use super::{McpConfig, config_schema, validate_config};
    use serde_json::Value;
    use std::collections::BTreeMap;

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
        value.start = None;
        value
            .headers
            .insert("bad header".to_string(), "value".to_string());
        assert!(validate_config(&value).is_err());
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
}
