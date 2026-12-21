//! Built-in tool definitions and execution for the agent loop.

use std::collections::HashMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{ErrorKind, Read};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::process::ExitStatus;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{VoidListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::{Config as TerminalConfig, Osc52, Term};
use alacritty_terminal::tty::{
    self, EventedPty, EventedReadWrite, Options as PtyOptions, Shell as PtyShell,
};
use alacritty_terminal::vte::ansi::Processor;
use rin_core::{DeltaKind, InputLock, McpBinding, Permission, home_dir, is_ssh_directory, mcp};
use serde_json::{Value, json};

use crate::agent::StreamControl;
use crate::index;
use crate::provider::ToolSpec;

/// Longest file slice returned by one read.
const MAX_READ_LINES: usize = 200;
/// Longest terminal output kept in a tool result.
const MAX_OUTPUT_BYTES: usize = 16 * 1024;
/// Terminal command timeout.
const TERMINAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Terminal screen width in columns.
const TERMINAL_COLUMNS: u16 = 120;
/// Terminal screen height in rows.
const TERMINAL_ROWS: u16 = 40;
/// Scrollback lines retained by the emulated terminal.
const TERMINAL_SCROLLBACK: usize = 2000;
/// Minimum interval between live terminal snapshots.
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(50);
/// Poll interval for PTY output and child state.
const READ_INTERVAL: Duration = Duration::from_millis(5);
/// Quiet period after shell exit before the terminal content is finalized.
const DRAIN_GRACE: Duration = Duration::from_millis(60);
/// Grace period for a terminated shell before giving up.
const TERMINATE_GRACE: Duration = Duration::from_secs(2);
/// Search timeout.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(2);

/// Result of asking the user to confirm an operation.
pub enum Decision {
    /// The user allowed the operation.
    Allow,
    /// The user denied the operation.
    Deny,
    /// The stream was stopped while waiting.
    Cancelled,
}

/// Stream side effects used by the agent loop and tools.
pub trait Emitter {
    /// Sends a text or thinking delta.
    fn delta(&mut self, kind: DeltaKind, text: &str) -> Result<(), String>;
    /// Sends a tool call element.
    fn tool_call(&mut self, name: &str, summary: &str, arguments: &str) -> Result<(), String>;
    /// Sends a tool result element.
    fn tool_result(
        &mut self,
        name: &str,
        ok: bool,
        summary: &str,
        output: &str,
    ) -> Result<(), String>;
    /// Replaces the live output of a running tool with a rendered snapshot.
    fn tool_output(&mut self, text: &str) -> Result<(), String>;
    /// Sends a blocking question element.
    fn question(&mut self, body: &str) -> Result<(), String>;
    /// Sends an input queue replacement.
    fn queue(&mut self, content: &str) -> Result<(), String>;
    /// Sends a blocking confirmation request and waits for the reply.
    fn confirm(&mut self, title: &str, detail: &str) -> Result<Decision, String>;
}

/// Outcome of one tool execution.
pub struct ToolOutcome {
    /// Whether the tool succeeded.
    pub ok: bool,
    /// Result summary line, usually `name detail, verdict`.
    pub summary: String,
    /// Output body sent to the model and shown in the fold.
    pub output: String,
}

/// Data tools need from the active request and session.
pub struct ToolContext<'a> {
    /// Associated project directories.
    pub projects: &'a [String],
    /// Tool access level.
    pub permission: Permission,
    /// Input queue lock level.
    pub input_lock: InputLock,
    /// Reachable MCP tools for the associated projects.
    pub mcp: &'a [McpBinding],
    /// Mutable input queue snapshot.
    pub queue: &'a mut String,
}

/// Builds the request-only workspace context appended to chat requests.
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
    let legacy_powershell = matches!(shell, Shell::PowerShell(path) if !is_pwsh(path));
    let mut note = format!(
        "Workspace context:\nOS: {}\nShell: {}\nAssociated project directories:\n",
        env::consts::OS,
        shell_description(shell)
    );
    for project in projects {
        writeln!(note, "- {project}").unwrap_or(());
    }
    note.push_str(
        "Relative file paths resolve against the first project directory.\n\
         Terminal working directory: `cwd` accepts one directory path or an array of paths to run the command once in each. With one project, `cwd` may be omitted and the command runs in that directory. With several projects, `cwd` is required and must be inside an associated project directory.",
    );
    if legacy_powershell {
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
        description: "Read a UTF-8 text file inside an associated project or the global skill directories. Returns numbered lines; strip the `N: ` prefix when copying text into edit_file. Use start_line and end_line for a range; at most 200 lines are returned.".to_string(),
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
        description: "Create or overwrite a UTF-8 text file inside an associated project. Use edit_file for partial changes to an existing file."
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
        description: "Edit an existing UTF-8 text file inside an associated project by replacing text fragments. Read the file first. Each edit finds old_text and replaces it with new_text; edits apply sequentially and the file is written only when every edit succeeds. Prefer minimal old_text that matches exactly once; include more context when it is not unique. When no exact match exists, a whitespace-tolerant line match is tried."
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
            "Read the current user input queue text, including ;; breakpoints and /keep segments."
                .to_string(),
        parameters: json!({"type": "object", "properties": {}}),
    }
}

fn queue_write_spec() -> ToolSpec {
    ToolSpec {
        name: "queue_write".to_string(),
        description: "Replace the user input queue text. The input lock controls whether the change is allowed, restricted to /keep segments, or requires confirmation.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "content": {"type": "string", "description": "Complete replacement queue text."}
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

/// Formats question tool arguments into the line-based question body.
///
/// # Errors
///
/// Returns an error message when the arguments are not valid JSON or carry no
/// usable questions.
pub fn format_question(arguments: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(arguments)
        .map_err(|error| format!("invalid question arguments: {error}"))?;
    let list = value
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| "question requires a `questions` array".to_string())?;
    let mut lines = Vec::new();
    let mut number = 0_usize;
    for item in list {
        let title = item
            .get("title")
            .or_else(|| item.get("question"))
            .and_then(Value::as_str)
            .map_or("", str::trim);
        if title.is_empty() {
            continue;
        }
        number += 1;
        let multiple = item
            .get("multiple")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut line = format!("Question {number}: {title}");
        if multiple {
            line.push_str(" (multiple)");
        }
        lines.push(line);
        if let Some(options) = item.get("options").and_then(Value::as_array) {
            for (option_index, option) in options.iter().take(26).enumerate() {
                let label = option
                    .get("label")
                    .or_else(|| option.get("text"))
                    .and_then(Value::as_str)
                    .map_or("", str::trim);
                if label.is_empty() {
                    continue;
                }
                let letter = char::from(b'A' + u8::try_from(option_index).unwrap_or(0));
                let recommended = option
                    .get("recommended")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut line = format!("{letter}. {label}");
                if recommended {
                    line.push_str(" (recommended)");
                }
                lines.push(line);
            }
        }
        let other = item.get("other").and_then(Value::as_bool).unwrap_or(true);
        if other {
            lines.push("Other:".to_string());
        }
    }
    if lines.is_empty() {
        return Err("question has no non-empty questions".to_string());
    }
    Ok(lines.join("\n"))
}

/// Returns a one-line argument summary for a tool call.
#[must_use]
pub fn call_summary(name: &str, args: &Value) -> String {
    match name {
        "read_file" | "write_file" | "edit_file" => string_arg(args, "path").unwrap_or_default(),
        "search" => string_arg(args, "query").unwrap_or_default(),
        "terminal" => string_arg(args, "command").unwrap_or_default(),
        "queue_write" => "queue".to_string(),
        _ => string_arg(args, "query")
            .or_else(|| string_arg(args, "path"))
            .or_else(|| string_arg(args, "command"))
            .unwrap_or_default(),
    }
}

fn string_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn allowed(permission: Permission, name: &str, mcp: &[McpBinding]) -> bool {
    match name {
        "question" => true,
        "read_file" | "search" | "queue_read" | "queue_write" => {
            !matches!(permission, Permission::Chat)
        }
        "write_file" | "edit_file" | "terminal" => matches!(
            permission,
            Permission::AskAll | Permission::AskTerminal | Permission::Allow
        ),
        _ => {
            matches!(
                permission,
                Permission::AskAll | Permission::AskTerminal | Permission::Allow
            ) && mcp.iter().any(|binding| binding.name == name)
        }
    }
}

fn needs_confirm(permission: Permission, name: &str, mcp: &[McpBinding]) -> bool {
    match permission {
        Permission::AskAll => name != "question",
        Permission::AskTerminal => {
            name == "terminal" || mcp.iter().any(|binding| binding.name == name)
        }
        Permission::Allow | Permission::ReadOnly | Permission::Chat => false,
    }
}

/// Executes one tool call.
///
/// # Errors
///
/// Returns an error message only when emitting stream frames fails.
pub fn execute(
    name: &str,
    args: &Value,
    ctx: &mut ToolContext<'_>,
    emitter: &mut dyn Emitter,
    control: &StreamControl,
) -> Result<ToolOutcome, String> {
    let display = call_summary(name, args);
    if !allowed(ctx.permission, name, ctx.mcp) {
        return Ok(failure(
            name,
            &display,
            "This tool is disabled by the current permission level.".to_string(),
        ));
    }
    let selected_dirs = if name == "terminal" {
        match terminal_dirs(ctx.projects, args) {
            Ok(dirs) => Some(dirs),
            Err(error) => return Ok(failure("terminal", &display, error)),
        }
    } else {
        None
    };
    let detail = if name == "terminal" {
        string_arg(args, "command").unwrap_or_default()
    } else {
        let pretty = serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string());
        format!("{name} {display}\n{pretty}")
            .chars()
            .take(600)
            .collect::<String>()
    };
    let mut confirmed = false;
    if needs_confirm(ctx.permission, name, ctx.mcp) {
        match emitter.confirm(&format!("Allow {name}?"), &detail)? {
            Decision::Allow => confirmed = true,
            Decision::Deny => {
                return Ok(ToolOutcome {
                    ok: false,
                    summary: format!("{name} {display}, denied"),
                    output: "The user denied this operation.".to_string(),
                });
            }
            Decision::Cancelled => {
                return Ok(ToolOutcome {
                    ok: false,
                    summary: format!("{name} {display}, cancelled"),
                    output: "Cancelled.".to_string(),
                });
            }
        }
    }
    if name == "queue_write" && ctx.input_lock == InputLock::Closed && !confirmed {
        match emitter.confirm("Allow the model to edit the input queue?", &detail)? {
            Decision::Allow => {}
            Decision::Deny => {
                return Ok(ToolOutcome {
                    ok: false,
                    summary: "queue_write queue, denied".to_string(),
                    output: "The user denied this operation.".to_string(),
                });
            }
            Decision::Cancelled => {
                return Ok(ToolOutcome {
                    ok: false,
                    summary: "queue_write queue, cancelled".to_string(),
                    output: "Cancelled.".to_string(),
                });
            }
        }
    }
    if control.is_cancelled() {
        return Ok(ToolOutcome {
            ok: false,
            summary: format!("{name} {display}, cancelled"),
            output: "Cancelled.".to_string(),
        });
    }
    if let Some(binding) = ctx.mcp.iter().find(|binding| binding.name == name) {
        return Ok(call_mcp(binding, args, &display));
    }
    match name {
        "read_file" => Ok(read_file(args, ctx)),
        "write_file" => Ok(write_file(args, ctx)),
        "edit_file" => Ok(edit_file(args, ctx)),
        "search" => Ok(search(args, ctx)),
        "terminal" => {
            let dirs = selected_dirs.as_deref().unwrap_or(&[]);
            terminal(args, dirs, control, emitter)
        }
        "queue_read" => Ok(read_queue(ctx)),
        "queue_write" => queue_write(args, ctx, emitter),
        _ => Ok(failure(name, &display, format!("Unknown tool `{name}`."))),
    }
}

fn call_mcp(binding: &McpBinding, args: &Value, display: &str) -> ToolOutcome {
    match mcp::call_tool(&binding.server, &binding.tool.name, args) {
        Ok((is_error, output)) => {
            let output = if output.is_empty() {
                "(no output)".to_string()
            } else {
                output
            };
            let summary = if is_error {
                if display.is_empty() {
                    format!("{}, FAILED", binding.name)
                } else {
                    format!("{} {display}, FAILED", binding.name)
                }
            } else if display.is_empty() {
                format!("{}, ok", binding.name)
            } else {
                format!("{} {display}, ok", binding.name)
            };
            ToolOutcome {
                ok: !is_error,
                summary,
                output,
            }
        }
        Err(error) => failure(&binding.name, display, error),
    }
}

fn failure(name: &str, display: &str, output: String) -> ToolOutcome {
    let summary = if display.is_empty() {
        format!("{name}, FAILED")
    } else {
        format!("{name} {display}, FAILED")
    };
    ToolOutcome {
        ok: false,
        summary,
        output,
    }
}

fn fail_read(raw: &str, output: String) -> ToolOutcome {
    failure("read", raw, output)
}

fn read_file(args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome {
    let Some(raw) = string_arg(args, "path") else {
        return fail_read("", "read_file requires `path`.".to_string());
    };
    let path = match resolve_read_path(ctx.projects, &raw) {
        Ok(path) => path,
        Err(error) => return fail_read(&raw, error),
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return fail_read(&raw, format!("cannot read `{raw}`: {error}")),
    };
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let start = args
        .get("start_line")
        .and_then(Value::as_u64)
        .map_or(1, |value| usize::try_from(value.max(1)).unwrap_or(1));
    let start_index = start.saturating_sub(1).min(total);
    let requested_end = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map_or(total, |value| {
            usize::try_from(value).unwrap_or(total).min(total)
        });
    let end_index = requested_end
        .max(start_index)
        .min(total)
        .min(start_index.saturating_add(MAX_READ_LINES));
    let truncated = end_index < requested_end.max(start_index).min(total);
    let mut output = lines[start_index..end_index]
        .iter()
        .enumerate()
        .map(|(offset, line)| format!("{}: {line}", start_index + offset + 1))
        .collect::<Vec<_>>()
        .join("\n");
    if truncated {
        write!(output, "\n[truncated at line {end_index}]").unwrap_or(());
    }
    if output.is_empty() {
        output = "(no lines)".to_string();
    }
    ToolOutcome {
        ok: true,
        summary: format!("read {raw}, {} lines", end_index - start_index),
        output,
    }
}

fn write_file(args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome {
    let Some(raw) = string_arg(args, "path") else {
        return failure("write", "", "write_file requires `path`.".to_string());
    };
    let Some(content) = string_arg(args, "content") else {
        return failure("write", &raw, "write_file requires `content`.".to_string());
    };
    let path = match resolve_path(ctx.projects, &raw) {
        Ok(path) => path,
        Err(error) => return failure("write", &raw, error),
    };
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        return failure("write", &raw, format!("cannot create directory: {error}"));
    }
    match fs::write(&path, content.as_bytes()) {
        Ok(()) => ToolOutcome {
            ok: true,
            summary: format!("write {raw}, ok"),
            output: format!("Wrote {} bytes to {raw}.", content.len()),
        },
        Err(error) => failure("write", &raw, format!("cannot write `{raw}`: {error}")),
    }
}

fn edit_list(args: &Value) -> Option<Vec<Value>> {
    match args.get("edits")? {
        Value::Array(items) => Some(items.clone()),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(items)) => Some(items),
            _ => None,
        },
        _ => None,
    }
}

fn edit_file(args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome {
    let Some(raw) = string_arg(args, "path") else {
        return failure("edit", "", "edit_file requires `path`.".to_string());
    };
    let Some(edits) = edit_list(args) else {
        return failure(
            "edit",
            &raw,
            "edit_file requires an `edits` array.".to_string(),
        );
    };
    if edits.is_empty() {
        return failure(
            "edit",
            &raw,
            "edit_file requires at least one edit.".to_string(),
        );
    }
    let path = match resolve_path(ctx.projects, &raw) {
        Ok(path) => path,
        Err(error) => return failure("edit", &raw, error),
    };
    let original = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return failure("edit", &raw, format!("cannot read `{raw}`: {error}")),
    };
    let crlf = uses_crlf(&original);
    let mut text = original.clone();
    for (index, edit) in edits.iter().enumerate() {
        let Some(old_text) = edit.get("old_text").and_then(Value::as_str) else {
            return failure("edit", &raw, format!("Edit {index} is missing `old_text`."));
        };
        let Some(new_text) = edit.get("new_text").and_then(Value::as_str) else {
            return failure("edit", &raw, format!("Edit {index} is missing `new_text`."));
        };
        if let Err(message) = apply_edit(&mut text, old_text, new_text, index, crlf) {
            return failure("edit", &raw, message);
        }
    }
    let count = edits.len();
    if text == original {
        return ToolOutcome {
            ok: true,
            summary: format!("edit {raw}, 0 changes"),
            output: format!("No changes were made to {raw}."),
        };
    }
    match fs::write(&path, text.as_bytes()) {
        Ok(()) => ToolOutcome {
            ok: true,
            summary: format!("edit {raw}, {count} edits"),
            output: format!("Edited {raw} with {count} replacement(s)."),
        },
        Err(error) => failure("edit", &raw, format!("cannot write `{raw}`: {error}")),
    }
}

#[derive(Clone)]
struct EditMatch {
    range: Range<usize>,
    line: usize,
}

fn apply_edit(
    text: &mut String,
    old_text: &str,
    new_text: &str,
    index: usize,
    crlf: bool,
) -> Result<(), String> {
    if old_text.is_empty() {
        return Err(format!("Edit {index} has an empty `old_text`."));
    }
    let exact = find_all(text, old_text);
    let found = match exact.as_slice() {
        [start] => EditMatch {
            range: *start..*start + old_text.len(),
            line: line_number(text, *start),
        },
        [] => {
            let fuzzy = fuzzy_matches(text, old_text);
            match fuzzy.as_slice() {
                [found] => found.clone(),
                [] => {
                    return Err(format!(
                        "Could not find matching text for edit at index {index}. The old_text did not match any content in the file. Read the file again to get the current content."
                    ));
                }
                _ => return Err(multiple_matches_error(index, &fuzzy)),
            }
        }
        _ => {
            let matches: Vec<EditMatch> = exact
                .iter()
                .map(|start| EditMatch {
                    range: *start..*start + old_text.len(),
                    line: line_number(text, *start),
                })
                .collect();
            return Err(multiple_matches_error(index, &matches));
        }
    };
    let replacement = normalize_replacement(new_text, crlf);
    text.replace_range(found.range, &replacement);
    Ok(())
}

fn multiple_matches_error(index: usize, matches: &[EditMatch]) -> String {
    let lines = matches
        .iter()
        .map(|found| found.line.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Edit {index} matched multiple locations in the file at lines: {lines}. Please provide more context in old_text to uniquely identify the location."
    )
}

fn find_all(text: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut offset = 0;
    while offset < text.len() {
        let Some(rel) = text[offset..].find(needle) else {
            break;
        };
        let start = offset + rel;
        hits.push(start);
        let step = needle.chars().next().map_or(1, char::len_utf8);
        offset = start + step;
    }
    hits
}

fn line_number(text: &str, offset: usize) -> usize {
    text[..offset].bytes().filter(|byte| *byte == b'\n').count() + 1
}

fn normalize_replacement(text: &str, crlf: bool) -> String {
    let unified = text.replace("\r\n", "\n");
    if crlf {
        unified.replace('\n', "\r\n")
    } else {
        unified
    }
}

fn uses_crlf(text: &str) -> bool {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count().saturating_sub(crlf);
    crlf > lf
}

const FUZZY_REPLACE_COST: u32 = 1;
const FUZZY_INSERT_COST: u32 = 3;
const FUZZY_DELETE_COST: u32 = 10;
const DIR_DIAGONAL: u8 = 0;
const DIR_UP: u8 = 1;
const DIR_LEFT: u8 = 2;

struct LineText<'a> {
    start: usize,
    end: usize,
    trimmed: &'a str,
    normalized: String,
}

fn normalize_whitespace(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn split_lines(text: &str) -> Vec<LineText<'_>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for piece in text.split_inclusive('\n') {
        let content = piece.strip_suffix('\n').unwrap_or(piece);
        let content = content.strip_suffix('\r').unwrap_or(content);
        lines.push(LineText {
            start,
            end: start + content.len(),
            trimmed: content.trim(),
            normalized: normalize_whitespace(content),
        });
        start += piece.len();
    }
    lines
}

fn fuzzy_matches(text: &str, old_text: &str) -> Vec<EditMatch> {
    let lines = split_lines(text);
    let query: Vec<(String, String)> = old_text
        .lines()
        .map(|line| (line.trim().to_string(), normalize_whitespace(line)))
        .collect();
    if lines.is_empty() || query.is_empty() {
        return Vec::new();
    }
    let cols = lines.len() + 1;
    let rows = query.len() + 1;
    let mut costs = vec![0_u32; rows * cols];
    let mut directions = vec![DIR_DIAGONAL; rows * cols];
    for row in 1..rows {
        let cost = u32::try_from(row)
            .unwrap_or(u32::MAX)
            .saturating_mul(FUZZY_DELETE_COST);
        costs[row * cols] = cost;
        directions[row * cols] = DIR_UP;
    }
    for row in 1..rows {
        let (query_trimmed, query_normalized) = &query[row - 1];
        for col in 1..cols {
            let line = &lines[col - 1];
            let line_cost = if line.trimmed == query_trimmed {
                0
            } else if line.normalized.as_str() == query_normalized.as_str() {
                FUZZY_REPLACE_COST
            } else {
                FUZZY_DELETE_COST + FUZZY_INSERT_COST
            };
            let diagonal = costs[(row - 1) * cols + (col - 1)].saturating_add(line_cost);
            let up = costs[(row - 1) * cols + col].saturating_add(FUZZY_DELETE_COST);
            let left = costs[row * cols + (col - 1)].saturating_add(FUZZY_INSERT_COST);
            let (cost, direction) = if diagonal <= up && diagonal <= left {
                (diagonal, DIR_DIAGONAL)
            } else if up <= left {
                (up, DIR_UP)
            } else {
                (left, DIR_LEFT)
            };
            costs[row * cols + col] = cost;
            directions[row * cols + col] = direction;
        }
    }
    let mut best_cost = u32::MAX;
    let mut end_cols = Vec::new();
    for col in 1..cols {
        let cost = costs[(rows - 1) * cols + col];
        if cost < best_cost {
            best_cost = cost;
            end_cols.clear();
            end_cols.push(col);
        } else if cost == best_cost {
            end_cols.push(col);
        }
    }
    let mut matches: Vec<EditMatch> = Vec::new();
    for end_col in end_cols {
        let mut pairs = Vec::new();
        let mut row = rows - 1;
        let mut col = end_col;
        while row > 0 && col > 0 {
            match directions[row * cols + col] {
                DIR_DIAGONAL => {
                    row -= 1;
                    col -= 1;
                    pairs.push((row, col));
                }
                DIR_UP => row -= 1,
                _ => col -= 1,
            }
        }
        pairs.reverse();
        let (Some(first), Some(last)) = (pairs.first(), pairs.last()) else {
            continue;
        };
        let first_buffer = first.1;
        let last_buffer = last.1;
        let buffer_count = last_buffer - first_buffer + 1;
        let needed = query.len().max(buffer_count);
        if pairs.len() * 5 < needed * 4 {
            continue;
        }
        let range = lines[first_buffer].start..lines[last_buffer].end;
        if !matches.iter().any(|existing| existing.range == range) {
            matches.push(EditMatch {
                range,
                line: first_buffer + 1,
            });
        }
    }
    matches
}

fn search(args: &Value, ctx: &ToolContext<'_>) -> ToolOutcome {
    let Some(query) = string_arg(args, "query") else {
        return failure("search", "", "search requires `query`.".to_string());
    };
    let limit = args
        .get("max_results")
        .and_then(Value::as_u64)
        .map_or(20, |value| {
            usize::try_from(value.clamp(1, 100)).unwrap_or(20)
        });
    let result = index::search(ctx.projects, &query, limit, SEARCH_TIMEOUT);
    let count = result.hits.len();
    let mut output = String::new();
    if result.incomplete {
        output.push_str("Index incomplete, results may be missing.\n");
    }
    if result.hits.is_empty() {
        output.push_str("No matches.");
    } else {
        for hit in result.hits {
            match hit.line {
                Some(line) => {
                    writeln!(output, "{}:{}: {}", hit.path, line, hit.text).unwrap_or(());
                }
                None => {
                    writeln!(output, "{}", hit.path).unwrap_or(());
                }
            }
        }
    }
    ToolOutcome {
        ok: true,
        summary: format!("search {query}, {count} hits"),
        output: output.trim_end().to_string(),
    }
}

fn read_queue(ctx: &ToolContext<'_>) -> ToolOutcome {
    let length = ctx.queue.chars().count();
    let output = if ctx.queue.is_empty() {
        "(empty)".to_string()
    } else {
        ctx.queue.clone()
    };
    ToolOutcome {
        ok: true,
        summary: format!("queue_read, {length} chars"),
        output,
    }
}

fn queue_write(
    args: &Value,
    ctx: &mut ToolContext<'_>,
    emitter: &mut dyn Emitter,
) -> Result<ToolOutcome, String> {
    let Some(content) = string_arg(args, "content") else {
        return Ok(failure(
            "queue_write",
            "queue",
            "queue_write requires `content`.".to_string(),
        ));
    };
    if ctx.input_lock == InputLock::HalfOpen && !only_keep_changed(ctx.queue, &content) {
        return Ok(failure(
            "queue_write",
            "queue",
            "The half-open input lock only allows adding or removing /keep segments.".to_string(),
        ));
    }
    emitter.queue(&content)?;
    *ctx.queue = content;
    Ok(ToolOutcome {
        ok: true,
        summary: "queue_write, ok".to_string(),
        output: "Input queue updated.".to_string(),
    })
}

fn only_keep_changed(old: &str, new: &str) -> bool {
    let old_segments: Vec<&str> = old
        .split(";;")
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && !is_keep_segment(segment))
        .collect();
    let new_segments: Vec<&str> = new
        .split(";;")
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && !is_keep_segment(segment))
        .collect();
    old_segments == new_segments
}

fn is_keep_segment(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix("/keep") else {
        return false;
    };
    rest.starts_with(char::is_whitespace) && !rest.trim().is_empty()
}

fn project_roots(projects: &[String]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for project in projects {
        if is_ssh_directory(project) {
            continue;
        }
        if let Ok(root) = fs::canonicalize(project)
            && root.is_dir()
        {
            roots.push(root);
        }
    }
    roots
}

fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

fn terminal_dirs(projects: &[String], args: &Value) -> Result<Vec<PathBuf>, String> {
    let roots = project_roots(projects);
    if roots.is_empty() {
        return Err("No associated project directories.".to_string());
    }
    let requested = match args.get("cwd") {
        None | Some(Value::Null) => {
            if roots.len() == 1 {
                return Ok(roots);
            }
            let choices: Vec<String> = roots.iter().map(|root| display_path(root)).collect();
            return Err(format!(
                "Several projects are associated; pass `cwd` as one directory or an array of directories. Choose from: {}",
                choices.join(", ")
            ));
        }
        Some(Value::String(value)) => vec![value.clone()],
        Some(Value::Array(items)) => {
            let mut values = Vec::new();
            for item in items {
                let Some(value) = item.as_str() else {
                    return Err("`cwd` entries must be strings.".to_string());
                };
                values.push(value.to_string());
            }
            if values.is_empty() {
                return Err("`cwd` must name at least one directory.".to_string());
            }
            values
        }
        Some(_) => return Err("`cwd` must be a string or an array of strings.".to_string()),
    };
    let mut dirs = Vec::new();
    for raw in requested {
        let dir = resolve_cwd(&roots, &raw)?;
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

fn resolve_cwd(roots: &[PathBuf], raw: &str) -> Result<PathBuf, String> {
    let raw_path = Path::new(raw);
    let joined = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        let found = roots
            .iter()
            .map(|root| root.join(raw_path))
            .find(|candidate| candidate.is_dir());
        if let Some(candidate) = found {
            candidate
        } else {
            let Some(first) = roots.first() else {
                return Err("No associated project directories.".to_string());
            };
            first.join(raw_path)
        }
    };
    let canonical = fs::canonicalize(&joined)
        .map_err(|error| format!("Working directory `{raw}` is not available: {error}"))?;
    if !canonical.is_dir() {
        return Err(format!("Working directory `{raw}` is not a directory."));
    }
    if !roots.iter().any(|root| canonical.starts_with(root)) {
        return Err(format!(
            "Working directory `{raw}` is outside the associated project directories."
        ));
    }
    Ok(canonical)
}

fn resolve_path(projects: &[String], raw: &str) -> Result<PathBuf, String> {
    let roots = project_roots(projects);
    let Some(first_root) = roots.first() else {
        return Err("No associated project directories.".to_string());
    };
    let joined = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        first_root.join(raw)
    };
    let target = resolve_target(&joined, raw)?;
    ensure_inside(&roots, &target, raw, "associated project directories")?;
    Ok(target)
}

fn resolve_read_path(projects: &[String], raw: &str) -> Result<PathBuf, String> {
    resolve_read_path_with(projects, global_skills_root().as_deref(), raw)
}

fn resolve_read_path_with(
    projects: &[String],
    skills_root: Option<&Path>,
    raw: &str,
) -> Result<PathBuf, String> {
    let project_roots = project_roots(projects);
    let mut roots = project_roots.clone();
    if let Some(skills) = skills_root
        && !roots.iter().any(|root| root == skills)
    {
        roots.push(skills.to_path_buf());
    }
    if roots.is_empty() {
        return Err("No associated project directories.".to_string());
    }
    let joined = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        let Some(first_root) = project_roots.first() else {
            return Err("No associated project directories.".to_string());
        };
        first_root.join(raw)
    };
    let target = resolve_target(&joined, raw)?;
    ensure_inside(
        &roots,
        &target,
        raw,
        "associated project directories or global skills",
    )?;
    Ok(target)
}

fn global_skills_root() -> Option<PathBuf> {
    let path = home_dir()?.join(".agents").join("skills");
    let canonical = fs::canonicalize(path).ok()?;
    canonical.is_dir().then_some(canonical)
}

fn resolve_target(joined: &Path, raw: &str) -> Result<PathBuf, String> {
    let normalized = normalize_lexical(joined);
    let mut probe = normalized.as_path();
    let mut suffix = Vec::new();
    while !probe.exists() {
        let Some(name) = probe.file_name() else {
            return Err(format!("Path `{raw}` has no existing ancestor."));
        };
        suffix.push(name.to_os_string());
        let Some(parent) = probe.parent() else {
            return Err(format!("Path `{raw}` has no existing ancestor."));
        };
        probe = parent;
    }
    let canonical =
        fs::canonicalize(probe).map_err(|error| format!("Cannot resolve `{raw}`: {error}"))?;
    let mut target = canonical;
    for part in suffix.iter().rev() {
        target.push(part);
    }
    Ok(target)
}

fn ensure_inside(roots: &[PathBuf], target: &Path, raw: &str, allowed: &str) -> Result<(), String> {
    if !roots.iter().any(|root| target.starts_with(root)) {
        return Err(format!("Path `{raw}` is outside the {allowed}."));
    }
    Ok(())
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

enum Shell {
    PowerShell(String),
    // Windows builds never construct the POSIX variant; Linux builds do.
    #[cfg_attr(windows, allow(dead_code))]
    Posix(String),
}

fn shell_description(shell: &Shell) -> String {
    match shell {
        Shell::PowerShell(path) => {
            if is_pwsh(path) {
                format!("PowerShell 7+ (pwsh, {path})")
            } else {
                format!("Windows PowerShell 5.1 ({path})")
            }
        }
        Shell::Posix(path) => format!("POSIX shell ({path})"),
    }
}

fn is_pwsh(path: &str) -> bool {
    Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("pwsh"))
}

fn shell() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(detect_shell)
}

/// Initializes the detected shell at backend startup.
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

struct ScreenSize {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for ScreenSize {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

fn terminal_config() -> TerminalConfig {
    TerminalConfig {
        scrolling_history: TERMINAL_SCROLLBACK,
        osc52: Osc52::Disabled,
        ..TerminalConfig::default()
    }
}

fn screen_text<T>(term: &Term<T>) -> String {
    let start = Point::new(term.topmost_line(), Column(0));
    let end = Point::new(term.bottommost_line(), term.last_column());
    let raw = term.bounds_to_string(start, end);
    let lines: Vec<&str> = raw.split('\n').map(str::trim_end).collect();
    let first = lines
        .iter()
        .position(|line| !line.is_empty())
        .unwrap_or(lines.len());
    let last = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(first, |index| index + 1);
    lines[first..last].join("\n")
}

#[cfg(windows)]
type ProcessId = usize;
#[cfg(unix)]
type ProcessId = libc::pid_t;

#[cfg(windows)]
fn process_id(pty: &tty::Pty) -> ProcessId {
    pty.child_watcher().raw_handle().addr()
}

#[cfg(unix)]
fn process_id(pty: &tty::Pty) -> ProcessId {
    i32::try_from(pty.child().id()).unwrap_or(0)
}

#[cfg(windows)]
fn terminate_process(process: ProcessId) -> bool {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::TerminateProcess;

    if process == 0 {
        return false;
    }
    // SAFETY: the handle belongs to the live PTY child watcher and TerminateProcess does not take ownership.
    unsafe { TerminateProcess(process as HANDLE, 1) != 0 }
}

#[cfg(unix)]
fn terminate_process(process: ProcessId) -> bool {
    if process <= 0 {
        return false;
    }
    // SAFETY: the PTY shell is a session leader, so a negative pid targets its process group and never the backend.
    let group = unsafe { libc::kill(-process, libc::SIGKILL) };
    if group == 0 {
        return true;
    }
    // SAFETY: falling back to the shell pid avoids killing an unrelated process group if the group already disappeared.
    unsafe { libc::kill(process, libc::SIGKILL) == 0 }
}

#[cfg(windows)]
fn pty_program(program: &str) -> String {
    if program.contains(' ') || program.contains('\t') {
        format!("\"{program}\"")
    } else {
        program.to_string()
    }
}

#[cfg(not(windows))]
fn pty_program(program: &str) -> String {
    program.to_string()
}

fn shell_invocation(command: &str) -> (String, Vec<String>) {
    match shell() {
        Shell::PowerShell(program) => (
            pty_program(program),
            vec![
                "-NoLogo".to_string(),
                "-NoProfile".to_string(),
                "-Command".to_string(),
                command.to_string(),
            ],
        ),
        Shell::Posix(program) => (
            pty_program(program),
            vec!["-c".to_string(), command.to_string()],
        ),
    }
}

fn pty_options(program: String, args: Vec<String>, cwd: &Path) -> PtyOptions {
    #[cfg(windows)]
    {
        PtyOptions {
            shell: Some(PtyShell::new(program, args)),
            working_directory: Some(cwd.to_path_buf()),
            drain_on_exit: true,
            env: HashMap::new(),
            escape_args: true,
        }
    }
    #[cfg(not(windows))]
    {
        PtyOptions {
            shell: Some(PtyShell::new(program, args)),
            working_directory: Some(cwd.to_path_buf()),
            drain_on_exit: true,
            env: HashMap::new(),
            child_signal_mask: tty::SignalMask::current().ok(),
        }
    }
}

struct ActiveTerminal {
    pty: tty::Pty,
    term: Term<VoidListener>,
    processor: Processor,
    process: ProcessId,
}

impl ActiveTerminal {
    fn start(command: &str, cwd: &Path) -> Result<Self, String> {
        let (program, args) = shell_invocation(command);
        let options = pty_options(program, args, cwd);
        let window_size = WindowSize {
            num_lines: TERMINAL_ROWS,
            num_cols: TERMINAL_COLUMNS,
            cell_width: 8,
            cell_height: 16,
        };
        let pty = tty::new(&options, window_size, 0)
            .map_err(|error| format!("cannot start shell in `{}`: {error}", display_path(cwd)))?;
        let process = process_id(&pty);
        let term = Term::new(
            terminal_config(),
            &ScreenSize {
                columns: usize::from(TERMINAL_COLUMNS),
                screen_lines: usize::from(TERMINAL_ROWS),
            },
            VoidListener,
        );
        Ok(Self {
            pty,
            term,
            processor: Processor::default(),
            process,
        })
    }
}

fn terminal(
    args: &Value,
    dirs: &[PathBuf],
    control: &StreamControl,
    emitter: &mut dyn Emitter,
) -> Result<ToolOutcome, String> {
    let Some(command) = string_arg(args, "command") else {
        return Ok(failure(
            "terminal",
            "",
            "terminal requires `command`.".to_string(),
        ));
    };
    let display: String = command.chars().take(80).collect();
    if dirs.is_empty() {
        return Ok(failure(
            "terminal",
            &display,
            "No working directories selected.".to_string(),
        ));
    }
    let multiple = dirs.len() > 1;
    let mut runs: Vec<(PathBuf, TerminalRun)> = Vec::with_capacity(dirs.len());
    let mut completed = String::new();
    for (position, dir) in dirs.iter().enumerate() {
        let prefix = if multiple {
            let mut prefix = completed.clone();
            if position > 0 {
                prefix.push_str("\n\n");
            }
            writeln!(prefix, "[cwd] {}", display_path(dir)).unwrap_or(());
            prefix
        } else {
            String::new()
        };
        let active = match ActiveTerminal::start(&command, dir) {
            Ok(active) => active,
            Err(message) => return Ok(failure("terminal", &display, message)),
        };
        let run = run_terminal(active, control, emitter, &prefix)?;
        if multiple {
            completed = prefix;
            completed.push_str(&run.screen);
        }
        let cancelled = run.cancelled;
        runs.push((dir.clone(), run));
        if cancelled {
            break;
        }
    }
    let outcome = match runs.first() {
        Some((_, run)) if !multiple => single_outcome(&display, run),
        _ => multiple_outcome(&display, &runs, dirs.len()),
    };
    Ok(outcome)
}

fn single_outcome(display: &str, run: &TerminalRun) -> ToolOutcome {
    let code = run.status.and_then(|status| status.code()).unwrap_or(-1);
    let ok = run.status.is_some_and(|status| status.success()) && !run.cancelled && !run.timed_out;
    let summary = if run.cancelled {
        format!("terminal {display}, cancelled")
    } else if run.timed_out {
        format!("terminal {display}, FAILED")
    } else {
        format!("terminal {display}, exit {code}")
    };
    let output = format_terminal_output(&run.screen, run.cancelled, run.timed_out);
    ToolOutcome {
        ok,
        summary,
        output: truncate_output(&output),
    }
}

fn multiple_outcome(display: &str, runs: &[(PathBuf, TerminalRun)], total: usize) -> ToolOutcome {
    let mut output = String::new();
    let mut all_ok = !runs.is_empty();
    let mut cancelled = false;
    let mut timed_out = false;
    for (index, (dir, run)) in runs.iter().enumerate() {
        if index > 0 {
            output.push_str("\n\n");
        }
        writeln!(output, "[cwd] {}", display_path(dir)).unwrap_or(());
        output.push_str(&format_terminal_output(
            &run.screen,
            run.cancelled,
            run.timed_out,
        ));
        all_ok &=
            run.status.is_some_and(|status| status.success()) && !run.cancelled && !run.timed_out;
        cancelled |= run.cancelled;
        timed_out |= run.timed_out;
    }
    let ok = all_ok && !cancelled && !timed_out && runs.len() == total;
    let summary = if cancelled {
        format!("terminal {display}, cancelled")
    } else if timed_out || !ok {
        format!("terminal {display} in {total} directories, FAILED")
    } else {
        format!("terminal {display} in {total} directories, ok")
    };
    ToolOutcome {
        ok,
        summary,
        output: truncate_output(&output),
    }
}

struct TerminalRun {
    status: Option<ExitStatus>,
    cancelled: bool,
    timed_out: bool,
    screen: String,
}

fn run_terminal(
    mut active: ActiveTerminal,
    control: &StreamControl,
    emitter: &mut dyn Emitter,
    prefix: &str,
) -> Result<TerminalRun, String> {
    let start = Instant::now();
    let mut status = None;
    let mut exited = false;
    let mut exited_at = None;
    let mut last_output = Instant::now();
    let mut cancelled = false;
    let mut timed_out = false;
    let mut stopped_at: Option<Instant> = None;
    let mut dirty = true;
    let mut last_emit: Option<String> = None;
    let mut last_snapshot: Option<Instant> = None;
    let mut buffer = [0_u8; 8192];
    // Poll the PTY directly because alacritty's Windows event loop drains once on child exit and can lose trailing ConPTY output.
    loop {
        loop {
            match active.pty.reader().read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    active.processor.advance(&mut active.term, &buffer[..read]);
                    last_output = Instant::now();
                    dirty = true;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        if let Some(deadline) = active.processor.sync_timeout().sync_timeout()
            && deadline <= Instant::now()
        {
            active.processor.stop_sync(&mut active.term);
            dirty = true;
        }
        if !exited && let Some(tty::ChildEvent::Exited(exit)) = active.pty.next_child_event() {
            exited = true;
            status = exit;
            exited_at = Some(Instant::now());
        }
        if !exited && !cancelled && !timed_out {
            if control.is_cancelled() {
                cancelled = true;
                let _ = terminate_process(active.process);
                stopped_at = Some(Instant::now());
            } else if start.elapsed() >= TERMINAL_TIMEOUT {
                timed_out = true;
                let _ = terminate_process(active.process);
                stopped_at = Some(Instant::now());
            }
        }
        if !exited && stopped_at.is_some_and(|at| at.elapsed() >= TERMINATE_GRACE) {
            break;
        }
        let now = Instant::now();
        let due = last_snapshot.is_none_or(|at| now.duration_since(at) >= SNAPSHOT_INTERVAL);
        if dirty && due {
            let screen = screen_text(&active.term);
            let live = live_body(prefix, &screen);
            if let Err(error) = emit_live(emitter, &mut last_emit, live) {
                let _ = terminate_process(active.process);
                return Err(error);
            }
            last_snapshot = Some(now);
            dirty = false;
        }
        if let Some(exit_at) = exited_at
            && exit_at.elapsed() >= DRAIN_GRACE
            && last_output.elapsed() >= DRAIN_GRACE
        {
            break;
        }
        std::thread::sleep(READ_INTERVAL);
    }
    // Flush a pending synchronized update so buffered output reaches the final screen.
    active.processor.stop_sync(&mut active.term);
    let screen = screen_text(&active.term);
    let live = live_body(prefix, &screen);
    if let Err(error) = emit_live(emitter, &mut last_emit, live) {
        let _ = terminate_process(active.process);
        return Err(error);
    }
    Ok(TerminalRun {
        status,
        cancelled,
        timed_out,
        screen,
    })
}

fn emit_live(
    emitter: &mut dyn Emitter,
    last: &mut Option<String>,
    live: String,
) -> Result<(), String> {
    if live.is_empty() || last.as_deref() == Some(live.as_str()) {
        return Ok(());
    }
    emitter.tool_output(&live)?;
    *last = Some(live);
    Ok(())
}

fn live_body(prefix: &str, screen: &str) -> String {
    if prefix.is_empty() {
        return truncate_output(screen);
    }
    let mut text = String::with_capacity(prefix.len() + screen.len());
    text.push_str(prefix);
    text.push_str(screen);
    truncate_output(&text)
}

fn format_terminal_output(screen: &str, cancelled: bool, timed_out: bool) -> String {
    let mut output = screen.to_string();
    if cancelled {
        output.push_str("\n[cancelled]");
    }
    if timed_out {
        output.push_str("\n[timed out]");
    }
    output
}

fn truncate_output(output: &str) -> String {
    if output.len() <= MAX_OUTPUT_BYTES {
        return output.to_string();
    }
    let mut end = MAX_OUTPUT_BYTES;
    while !output.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[truncated]", &output[..end])
}

#[cfg(test)]
mod tests {
    use super::{
        Decision, Emitter, ScreenSize, Shell, TERMINAL_COLUMNS, TERMINAL_ROWS, ToolContext,
        ToolOutcome, call_summary, edit_file, format_question, only_keep_changed,
        resolve_read_path_with, screen_text, shell_description, terminal, terminal_config,
        terminal_dirs, workspace_note, workspace_note_for,
    };
    use crate::agent::StreamControl;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Term;
    use alacritty_terminal::vte::ansi::Processor;
    use rin_core::{DeltaKind, InputLock, Permission};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;
    use tempfile::tempdir;

    #[derive(Default)]
    struct RecordingEmitter {
        snapshots: Vec<String>,
    }

    impl Emitter for RecordingEmitter {
        fn delta(&mut self, _kind: DeltaKind, _text: &str) -> Result<(), String> {
            Ok(())
        }

        fn tool_call(
            &mut self,
            _name: &str,
            _summary: &str,
            _arguments: &str,
        ) -> Result<(), String> {
            Ok(())
        }

        fn tool_result(
            &mut self,
            _name: &str,
            _ok: bool,
            _summary: &str,
            _output: &str,
        ) -> Result<(), String> {
            Ok(())
        }

        fn tool_output(&mut self, text: &str) -> Result<(), String> {
            self.snapshots.push(text.to_string());
            Ok(())
        }

        fn question(&mut self, _body: &str) -> Result<(), String> {
            Ok(())
        }

        fn queue(&mut self, _content: &str) -> Result<(), String> {
            Ok(())
        }

        fn confirm(&mut self, _title: &str, _detail: &str) -> Result<Decision, String> {
            Ok(Decision::Deny)
        }
    }

    fn render_terminal(bytes: &[u8]) -> String {
        let size = ScreenSize {
            columns: usize::from(TERMINAL_COLUMNS),
            screen_lines: usize::from(TERMINAL_ROWS),
        };
        let mut term = Term::new(terminal_config(), &size, VoidListener);
        let mut processor: Processor = Processor::default();
        processor.advance(&mut term, bytes);
        screen_text(&term)
    }

    #[test]
    fn renders_terminal_control_sequences() {
        assert_eq!(render_terminal(b"\x1b[31mred\x1b[0m\n"), "red");
        assert_eq!(
            render_terminal(b"progress 10%\r\x1b[Kprogress 100%\n"),
            "progress 100%"
        );
        assert_eq!(render_terminal(b"old line\x1b[2K\rdone\n"), "done");
        let width = usize::from(TERMINAL_COLUMNS);
        let wrapped = "a".repeat(width + 5);
        assert_eq!(render_terminal(format!("{wrapped}\n").as_bytes()), wrapped);
    }

    #[test]
    fn streams_terminal_output_through_pty() {
        #[cfg(windows)]
        let command = "Write-Output out; [Console]::Error.WriteLine('err')";
        #[cfg(not(windows))]
        let command = "printf out; printf err >&2";
        let dir = tempdir().expect("temp dir");
        let dirs = vec![dir.path().to_path_buf()];
        let mut emitter = RecordingEmitter::default();
        let control = StreamControl::new();
        let outcome = terminal(
            &json!({ "command": command }),
            &dirs,
            &control,
            &mut emitter,
        )
        .expect("runs the terminal");
        assert!(outcome.ok, "output: {}", outcome.output);
        assert!(
            outcome.summary.contains("exit 0"),
            "summary: {}",
            outcome.summary
        );
        #[cfg(windows)]
        assert_eq!(outcome.output, "out\nerr", "output: {}", outcome.output);
        #[cfg(not(windows))]
        assert_eq!(outcome.output, "outerr", "output: {}", outcome.output);
        assert!(!outcome.output.contains("[stderr]"));
        let last = emitter.snapshots.last().expect("emits a snapshot");
        assert_eq!(last, &outcome.output);
    }

    #[test]
    fn preserves_quotes_in_terminal_commands() {
        #[cfg(windows)]
        let command = "Write-Output \"quoted value\"";
        #[cfg(not(windows))]
        let command = "printf 'quoted value'";
        let dir = tempdir().expect("temp dir");
        let dirs = vec![dir.path().to_path_buf()];
        let mut emitter = RecordingEmitter::default();
        let control = StreamControl::new();
        let outcome = terminal(
            &json!({ "command": command }),
            &dirs,
            &control,
            &mut emitter,
        )
        .expect("runs the terminal");
        assert!(outcome.ok, "output: {}", outcome.output);
        assert_eq!(outcome.output, "quoted value");
    }

    #[test]
    fn cancels_terminal_command() {
        #[cfg(windows)]
        let command = "Start-Sleep -Seconds 10";
        #[cfg(not(windows))]
        let command = "sleep 10";
        let dir = tempdir().expect("temp dir");
        let dirs = vec![dir.path().to_path_buf()];
        let control = Arc::new(StreamControl::new());
        let cancel = Arc::clone(&control);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut emitter = RecordingEmitter::default();
            let outcome = terminal(
                &json!({ "command": command }),
                &dirs,
                &control,
                &mut emitter,
            )
            .expect("runs the terminal");
            let _ = sender.send(outcome);
        });
        std::thread::sleep(Duration::from_millis(150));
        cancel.cancel();
        let outcome = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("terminal stops after cancellation");
        assert!(!outcome.ok);
        assert!(
            outcome.summary.contains("cancelled"),
            "summary: {}",
            outcome.summary
        );
    }

    #[test]
    fn reads_global_skill_files_without_projects() {
        let skills = tempdir().expect("temp dir");
        let skill_dir = skills.path().join("bsc");
        fs::create_dir_all(&skill_dir).expect("skill dir");
        let skill_file = skill_dir.join("SKILL.md");
        fs::write(&skill_file, "# bsc\n").expect("write skill");
        let root = fs::canonicalize(skills.path()).expect("canonical skills");
        let raw = skill_file.display().to_string();
        assert_eq!(
            resolve_read_path_with(&[], Some(&root), &raw).expect("reads global skill"),
            fs::canonicalize(&skill_file).expect("canonical skill")
        );
        assert!(
            resolve_read_path_with(&[], Some(&root), "relative.md")
                .expect_err("requires a project for relative paths")
                .contains("No associated project")
        );
        let outside = tempdir().expect("outside dir");
        let outside_file = outside.path().join("secret.txt");
        fs::write(&outside_file, "secret").expect("write outside");
        assert!(
            resolve_read_path_with(&[], Some(&root), &outside_file.display().to_string())
                .expect_err("rejects outside files")
                .contains("outside")
        );
    }

    #[test]
    fn selects_terminal_working_directories() {
        let first = tempdir().expect("temp dir");
        let second = tempdir().expect("temp dir");
        let one = vec![first.path().display().to_string()];
        let dirs = terminal_dirs(&one, &json!({ "command": "ls" })).expect("defaults");
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0], fs::canonicalize(first.path()).expect("canonical"));

        let two = vec![
            first.path().display().to_string(),
            second.path().display().to_string(),
        ];
        let error =
            terminal_dirs(&two, &json!({ "command": "ls" })).expect_err("requires an explicit cwd");
        assert!(error.contains("cwd"));
        let chosen = json!({
            "command": "ls",
            "cwd": [
                first.path().display().to_string(),
                second.path().display().to_string()
            ]
        });
        let dirs = terminal_dirs(&two, &chosen).expect("selects both directories");
        assert_eq!(dirs.len(), 2);

        let outside = tempdir().expect("outside dir");
        let error = terminal_dirs(
            &one,
            &json!({ "command": "ls", "cwd": outside.path().display().to_string() }),
        )
        .expect_err("rejects outside directories");
        assert!(error.contains("outside"));

        let sub = first.path().join("sub");
        fs::create_dir_all(&sub).expect("sub dir");
        let dirs = terminal_dirs(&one, &json!({ "command": "ls", "cwd": "sub" }))
            .expect("relative subdirectory");
        assert_eq!(dirs[0], fs::canonicalize(&sub).expect("canonical subdir"));
    }

    #[test]
    fn describes_workspace_context() {
        let note = workspace_note(&["D:\\rin".to_string()]).expect("note");
        assert!(note.contains("D:\\rin"));
        assert!(note.contains("`cwd`"));
        assert_eq!(workspace_note(&[]), None);
    }

    #[test]
    fn distinguishes_powershell_5_and_pwsh() {
        let pwsh = Shell::PowerShell(r"C:\Program Files\PowerShell\7\pwsh.exe".to_string());
        assert!(shell_description(&pwsh).contains("PowerShell 7+"));
        let legacy = Shell::PowerShell(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_string(),
        );
        assert!(shell_description(&legacy).contains("Windows PowerShell 5.1"));
    }

    #[test]
    fn notes_legacy_powershell_limits() {
        let projects = ["D:\\rin".to_string()];
        let legacy = Shell::PowerShell(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_string(),
        );
        let note = workspace_note_for(&projects, &legacy).expect("note");
        assert!(note.contains("`&&`"));
        assert!(note.contains("heredoc `<<`"));
        assert!(note.contains("multiple `-m` flags"));
        let modern = Shell::PowerShell(r"C:\Program Files\PowerShell\7\pwsh.exe".to_string());
        let note = workspace_note_for(&projects, &modern).expect("note");
        assert!(note.contains("PowerShell 7+"));
        assert!(!note.contains("heredoc"));
    }

    #[test]
    fn formats_questions_and_recommendations() {
        let body = format_question(
            &json!({
                "questions": [
                    {
                        "title": "Pick one",
                        "options": [
                            {"label": "First", "recommended": true},
                            {"label": "Second"}
                        ]
                    },
                    {"title": "Pick many", "multiple": true, "options": [{"label": "A"}], "other": false}
                ]
            })
            .to_string(),
        )
        .expect("formats");
        assert_eq!(
            body,
            "Question 1: Pick one\nA. First (recommended)\nB. Second\nOther:\nQuestion 2: Pick many (multiple)\nA. A"
        );
    }

    #[test]
    fn keeps_non_keep_segments_under_half_open_lock() {
        assert!(only_keep_changed(
            "first;;second",
            "first;;/keep goal;;second"
        ));
        assert!(only_keep_changed("/keep goal;;first", "first"));
        assert!(!only_keep_changed("first;;second", "first changed;;second"));
        assert!(!only_keep_changed("first", "first;;added"));
    }

    #[test]
    fn summarizes_call_arguments() {
        assert_eq!(
            call_summary("read_file", &json!({"path": "src/main.rs"})),
            "src/main.rs"
        );
        assert_eq!(call_summary("terminal", &json!({"command": "ls"})), "ls");
        assert_eq!(
            call_summary("edit_file", &json!({"path": "src/main.rs", "edits": []})),
            "src/main.rs"
        );
    }

    fn edit_in(dir: &Path, args: &Value) -> ToolOutcome {
        let projects = vec![dir.display().to_string()];
        let mut queue = String::new();
        let ctx = ToolContext {
            projects: &projects,
            permission: Permission::Allow,
            input_lock: InputLock::Open,
            mcp: &[],
            queue: &mut queue,
        };
        edit_file(args, &ctx)
    }

    #[test]
    fn applies_exact_edits_sequentially() {
        let dir = tempdir().expect("temp dir");
        let file = dir.path().join("main.rs");
        fs::write(&file, "one\ntwo\nthree\n").expect("writes");
        let outcome = edit_in(
            dir.path(),
            &json!({
                "path": "main.rs",
                "edits": [
                    {"old_text": "one", "new_text": "ONE"},
                    {"old_text": "three", "new_text": "THREE"}
                ]
            }),
        );
        assert!(outcome.ok, "output: {}", outcome.output);
        assert_eq!(
            fs::read_to_string(&file).expect("reads"),
            "ONE\ntwo\nTHREE\n"
        );
        assert_eq!(outcome.summary, "edit main.rs, 2 edits");
    }

    #[test]
    fn rejects_ambiguous_and_missing_text_without_writing() {
        let dir = tempdir().expect("temp dir");
        let file = dir.path().join("dup.txt");
        fs::write(&file, "same\nsame\n").expect("writes");
        let outcome = edit_in(
            dir.path(),
            &json!({
                "path": "dup.txt",
                "edits": [{"old_text": "same", "new_text": "new"}]
            }),
        );
        assert!(!outcome.ok);
        assert!(
            outcome.output.contains("matched multiple locations"),
            "{}",
            outcome.output
        );
        assert!(outcome.output.contains("1, 2"), "{}", outcome.output);
        assert_eq!(fs::read_to_string(&file).expect("reads"), "same\nsame\n");

        let outcome = edit_in(
            dir.path(),
            &json!({
                "path": "dup.txt",
                "edits": [{"old_text": "missing", "new_text": "new"}]
            }),
        );
        assert!(!outcome.ok);
        assert!(
            outcome.output.contains("Could not find matching text"),
            "{}",
            outcome.output
        );

        let outcome = edit_in(
            dir.path(),
            &json!({
                "path": "dup.txt",
                "edits": [
                    {"old_text": "same\nsame", "new_text": "changed"},
                    {"old_text": "missing", "new_text": "new"}
                ]
            }),
        );
        assert!(!outcome.ok);
        assert_eq!(fs::read_to_string(&file).expect("reads"), "same\nsame\n");
    }

    #[test]
    fn fuzzy_matches_trimmed_lines_and_preserves_crlf() {
        let dir = tempdir().expect("temp dir");
        let file = dir.path().join("crlf.txt");
        fs::write(&file, "fn a() {\r\n    let x = 1;\r\n}\r\n").expect("writes");
        let outcome = edit_in(
            dir.path(),
            &json!({
                "path": "crlf.txt",
                "edits": [{
                    "old_text": "fn a() {\nlet x = 1;\n}",
                    "new_text": "fn a() {\n    let x = 2;\n}"
                }]
            }),
        );
        assert!(outcome.ok, "output: {}", outcome.output);
        assert_eq!(
            fs::read_to_string(&file).expect("reads"),
            "fn a() {\r\n    let x = 2;\r\n}\r\n"
        );
        let outcome = edit_in(
            dir.path(),
            &json!({
                "path": "../outside.txt",
                "edits": [{"old_text": "a", "new_text": "b"}]
            }),
        );
        assert!(!outcome.ok);
        assert!(outcome.output.contains("outside"), "{}", outcome.output);
    }
}
