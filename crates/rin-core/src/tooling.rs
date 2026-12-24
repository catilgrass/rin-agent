//! Shared tool definitions, the request-only workspace note and shell detection.

use std::env;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::{Value, json};

use crate::document::Permission;
use crate::mcp::McpBinding;

/// Tool definition sent to a provider.
#[derive(Debug, Clone, Serialize)]
pub struct ToolSpec {
    /// Tool name.
    pub name: String,
    /// Tool description for the model.
    pub description: String,
    /// JSON schema of the tool arguments.
    pub parameters: Value,
}

/// Builds the request-only workspace context sent with chat requests.
///
/// The note tells the model which project directories and shell a session uses
/// without writing anything into the session document.
#[must_use]
pub fn workspace_note(projects: &[String]) -> Option<String> {
    workspace_note_for(projects, shell())
}

fn workspace_note_for(projects: &[String], shell: &Shell) -> Option<String> {
    if projects.is_empty() {
        return None;
    }
    let mut note = format!(
        "Workspace context:\nOS: {}\nShell: {}\nAssociated project directories:\n",
        env::consts::OS,
        shell.description()
    );
    for project in projects {
        writeln!(note, "- {project}").unwrap_or(());
    }
    note.push_str(
        "Relative file paths resolve against the first project directory.\n\
         Terminal working directory: `cwd` accepts one directory path or an array of paths to run the command once in each. With one project, `cwd` may be omitted and the command runs in that directory. With several projects, `cwd` is required and must be inside an associated project directory.",
    );
    if shell.is_legacy_powershell() {
        note.push_str(
            "\nWindows PowerShell 5.1 does not support `&&`, `||` or POSIX heredoc `<<`. Chain commands with `;`, use PowerShell here-strings or repeated options such as multiple `-m` flags.",
        );
    }
    Some(note)
}

/// Returns the tool definitions exposed under a permission level.
#[must_use]
pub fn definitions(permission: Permission, mcp: &[McpBinding]) -> Vec<ToolSpec> {
    let mut specs = Vec::new();
    if !matches!(permission, Permission::Chat) {
        specs.push(read_spec());
        specs.push(search_spec());
        specs.push(queue_read_spec());
        specs.push(queue_write_spec());
        if !matches!(permission, Permission::ReadOnly) {
            specs.push(write_spec());
            specs.push(edit_spec());
            specs.push(terminal_spec());
        }
    }
    specs.push(question_spec());
    if matches!(
        permission,
        Permission::AskAll | Permission::AskTerminal | Permission::Allow
    ) {
        for binding in mcp {
            let description = if binding.tool.description.trim().is_empty() {
                format!(
                    "MCP tool `{}` from server `{}`.",
                    binding.tool.name, binding.server.name
                )
            } else {
                format!(
                    "{} (MCP server `{}`)",
                    binding.tool.description.trim(),
                    binding.server.name
                )
            };
            specs.push(ToolSpec {
                name: binding.name.clone(),
                description,
                parameters: binding.tool.input_schema.clone(),
            });
        }
    }
    specs
}

fn read_spec() -> ToolSpec {
    ToolSpec {
        name: "read_file".to_string(),
        description: "Read a UTF-8 text file inside an associated project, the global skill directories or an attached file. Returns numbered lines; strip the `N: ` prefix when copying text into edit_file. Use start_line and end_line for a range. At most 200 lines are returned, and fewer when the result would exceed the context size; the last line then tells you which start_line continues the file. Reading records the file content hash so edit_file and write_file may change it.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Absolute path or path relative to the first associated project."},
                "start_line": {"type": "integer", "description": "One-based first line."},
                "end_line": {"type": "integer", "description": "One-based last line."}
            },
            "required": ["path"]
        }),
    }
}

fn write_spec() -> ToolSpec {
    ToolSpec {
        name: "write_file".to_string(),
        description: "Create or overwrite a UTF-8 text file inside an associated project or an attached file. Use edit_file for partial changes to an existing file. Overwriting an existing file requires reading it with read_file in this session, and reading it again when it changed since. Creating a new file needs no prior read."
            .to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Absolute path or path relative to the first associated project."},
                "content": {"type": "string", "description": "Full file content."}
            },
            "required": ["path", "content"]
        }),
    }
}

fn edit_spec() -> ToolSpec {
    ToolSpec {
        name: "edit_file".to_string(),
        description: "Edit an existing UTF-8 text file inside an associated project or an attached file by replacing text fragments. Read the file first with read_file; the edit fails when the file was never read in this session or changed since that read, and then you must read it again. Each edit finds old_text and replaces it with new_text; edits apply sequentially and the file is written only when every edit succeeds. Prefer minimal old_text that matches exactly once; include more context when it is not unique. When no exact match exists, a whitespace-tolerant line match is tried."
            .to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Absolute path or path relative to the first associated project."},
                "edits": {
                    "type": "array",
                    "description": "List of edit operations to apply sequentially.",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "old_text": {"type": "string", "description": "Text to find in the file. Include enough surrounding context to match exactly once."},
                            "new_text": {"type": "string", "description": "Replacement text."}
                        },
                        "required": ["old_text", "new_text"]
                    }
                }
            },
            "required": ["path", "edits"]
        }),
    }
}

fn search_spec() -> ToolSpec {
    ToolSpec {
        name: "search".to_string(),
        description: "Search indexed files in associated projects by path and content. Searches smaller directories first and stops at a result limit and timeout.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Case-insensitive substring to search for."},
                "max_results": {"type": "integer", "description": "Result cap, 1 to 100. Default 20."}
            },
            "required": ["query"]
        }),
    }
}

fn terminal_spec() -> ToolSpec {
    ToolSpec {
        name: "terminal".to_string(),
        description: "Run one blocking shell command with the detected shell. No background tasks. Returns exit code and combined output. With one associated project, the command runs in that project directory. With several projects, `cwd` is required and accepts one directory path or an array of paths to run the command once in each directory.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "Command line to run."},
                "cwd": {
                    "description": "Working directory path inside an associated project. A single string or an array of strings; an array runs the command once in each directory in order. Required when several projects are associated.",
                    "anyOf": [
                        {"type": "string"},
                        {"type": "array", "items": {"type": "string"}, "minItems": 1}
                    ]
                }
            },
            "required": ["command"]
        }),
    }
}

fn queue_read_spec() -> ToolSpec {
    ToolSpec {
        name: "queue_read".to_string(),
        description:
            "Read the current user input queue text, including ;; breakpoints, backslash-escaped ;; tokens and /keep segments."
                .to_string(),
        parameters: json!({"type": "object", "properties": {}}),
    }
}

fn queue_write_spec() -> ToolSpec {
    ToolSpec {
        name: "queue_write".to_string(),
        description: "Replace the user input queue text. The input lock controls whether the change is allowed, restricted to `/keep` segments, or requires confirmation. A backslash before `;;` or `/keep` escapes the token so it is sent as literal text. An unescaped `;;` separates queued messages. After a round finishes, the next segment is sent automatically only while another non-empty segment follows or when the queue ends with `;;`, so end the queue with `;;` to ensure the last message is sent automatically.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "content": {"type": "string", "description": "Complete replacement queue text. End it with `;;` so the last queued message is sent automatically."}
            },
            "required": ["content"]
        }),
    }
}

fn question_spec() -> ToolSpec {
    ToolSpec {
        name: "question".to_string(),
        description: "Ask the user a blocking question and pause. Supports option lists, recommended options, multiple selection and a free-text Other answer. Put each question in the questions array.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": {"type": "string"},
                            "multiple": {"type": "boolean"},
                            "other": {"type": "boolean"},
                            "options": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": {"type": "string"},
                                        "recommended": {"type": "boolean"}
                                    },
                                    "required": ["label"]
                                }
                            }
                        },
                        "required": ["title"]
                    }
                }
            },
            "required": ["questions"]
        }),
    }
}

/// Detected command shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shell {
    /// PowerShell executable path.
    PowerShell(String),
    /// POSIX shell executable path.
    Posix(String),
}

impl Shell {
    /// Returns a short human-readable description.
    #[must_use]
    pub fn description(&self) -> String {
        match self {
            Self::PowerShell(path) => {
                if is_pwsh(path) {
                    format!("PowerShell 7+ (pwsh, {path})")
                } else {
                    format!("Windows PowerShell 5.1 ({path})")
                }
            }
            Self::Posix(path) => format!("POSIX shell ({path})"),
        }
    }

    fn is_legacy_powershell(&self) -> bool {
        matches!(self, Self::PowerShell(path) if !is_pwsh(path))
    }
}

fn is_pwsh(path: &str) -> bool {
    Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("pwsh"))
}

/// Returns the detected shell, initializing it once.
#[must_use]
pub fn shell() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(detect_shell)
}

/// Initializes the detected shell at startup.
pub fn init_shell() {
    let _ = shell();
}

fn detect_shell() -> Shell {
    #[cfg(windows)]
    {
        for name in ["pwsh", "powershell"] {
            if let Some(path) = find_executable(name) {
                return Shell::PowerShell(path);
            }
        }
        Shell::PowerShell("powershell".to_string())
    }
    #[cfg(not(windows))]
    {
        for name in ["zsh", "bash", "sh"] {
            if let Some(path) = find_executable(name) {
                return Shell::Posix(path);
            }
        }
        Shell::Posix("sh".to_string())
    }
}

fn find_executable(name: &str) -> Option<String> {
    let path = env::var_os("PATH")?;
    for directory in env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate.display().to_string());
        }
        #[cfg(windows)]
        {
            let candidate = directory.join(format!("{name}.exe"));
            if candidate.is_file() {
                return Some(candidate.display().to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Shell, definitions, workspace_note, workspace_note_for};
    use crate::document::Permission;
    use crate::mcp::{McpBinding, McpServer, McpTool, McpTransport};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn describes_workspace_context() {
        let note = workspace_note(&["D:\\rin".to_string()]).expect("note");
        assert!(note.contains("D:\\rin"));
        assert!(note.contains("`cwd`"));
        assert_eq!(workspace_note(&[]), None);
    }

    #[test]
    fn distinguishes_powershell_5_and_pwsh() {
        let pwsh = Shell::PowerShell("pwsh.exe".to_string());
        assert!(pwsh.description().contains("PowerShell 7+"));
        let legacy = Shell::PowerShell("powershell.exe".to_string());
        assert!(legacy.description().contains("Windows PowerShell 5.1"));
    }

    #[test]
    fn notes_legacy_powershell_limits() {
        let projects = ["D:\\rin".to_string()];
        let legacy = Shell::PowerShell("powershell.exe".to_string());
        let note = workspace_note_for(&projects, &legacy).expect("note");
        assert!(note.contains("`&&`"));
        assert!(note.contains("heredoc `<<`"));
        assert!(note.contains("multiple `-m` flags"));
        let modern = Shell::PowerShell("pwsh.exe".to_string());
        let note = workspace_note_for(&projects, &modern).expect("note");
        assert!(note.contains("PowerShell 7+"));
        assert!(!note.contains("heredoc"));
    }

    #[test]
    fn tells_the_model_to_end_the_queue_with_a_breakpoint() {
        let specs = definitions(Permission::ReadOnly, &[]);
        let queue_write = specs
            .iter()
            .find(|spec| spec.name == "queue_write")
            .expect("queue write tool");
        assert!(queue_write.description.contains("end the queue with `;;`"));
        assert!(queue_write.description.contains("last message"));
        let content = queue_write
            .parameters
            .get("properties")
            .and_then(|properties| properties.get("content"))
            .and_then(|content| content.get("description"))
            .and_then(serde_json::Value::as_str)
            .expect("content description");
        assert!(content.contains("`;;`"));
    }

    #[test]
    fn limits_tools_by_permission_and_includes_mcp() {
        assert_eq!(definitions(Permission::Chat, &[]).len(), 1);
        assert_eq!(definitions(Permission::ReadOnly, &[]).len(), 5);
        assert_eq!(definitions(Permission::AskTerminal, &[]).len(), 8);
        let binding = McpBinding {
            name: "mcp__srv__ping".to_string(),
            server: McpServer {
                name: "srv".to_string(),
                transport: McpTransport::Http {
                    url: "http://127.0.0.1:1/mcp".to_string(),
                    headers: BTreeMap::new(),
                },
            },
            tool: McpTool {
                name: "ping".to_string(),
                description: "Ping the server.".to_string(),
                input_schema: json!({"type": "object"}),
            },
        };
        let specs = definitions(Permission::AskTerminal, &[binding]);
        assert!(specs.iter().any(|spec| spec.name == "mcp__srv__ping"));
        assert_eq!(definitions(Permission::Chat, &[])[0].name, "question");
    }
}
