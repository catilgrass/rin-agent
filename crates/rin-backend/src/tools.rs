//! Built-in tool definitions and execution for the agent loop.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rin_core::{DeltaKind, InputLock, McpBinding, Permission, is_ssh_directory, mcp};
use serde_json::{Value, json};

use crate::agent::StreamControl;
use crate::index;
use crate::provider::ToolSpec;

/// Longest file slice returned by one read.
const MAX_READ_LINES: usize = 200;
/// Longest terminal output kept in a tool result.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// Terminal command timeout.
const TERMINAL_TIMEOUT: Duration = Duration::from_secs(30);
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
        description: "Read a UTF-8 text file inside an associated project. Returns numbered lines. Use start_line and end_line for a range; at most 200 lines are returned.".to_string(),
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
        description: "Create or overwrite a UTF-8 text file inside an associated project."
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
        description: "Run one blocking shell command with the detected shell. No background tasks. Returns exit code and combined output.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "Command line to run."}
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
        "read_file" | "write_file" => string_arg(args, "path").unwrap_or_default(),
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
        "write_file" | "terminal" => matches!(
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
    let detail = {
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
        "search" => Ok(search(args, ctx)),
        "terminal" => Ok(terminal(args, control)),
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
    let path = match resolve_path(ctx.projects, &raw) {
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

fn resolve_path(projects: &[String], raw: &str) -> Result<PathBuf, String> {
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
    let Some(first_root) = roots.first() else {
        return Err("No associated project directories.".to_string());
    };
    let raw_path = Path::new(raw);
    let joined = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        first_root.join(raw_path)
    };
    let normalized = normalize_lexical(&joined);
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
    if !roots.iter().any(|root| target.starts_with(root)) {
        return Err(format!(
            "Path `{raw}` is outside the associated project directories."
        ));
    }
    Ok(target)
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

fn terminal(args: &Value, control: &StreamControl) -> ToolOutcome {
    let Some(command) = string_arg(args, "command") else {
        return failure("terminal", "", "terminal requires `command`.".to_string());
    };
    let display: String = command.chars().take(80).collect();
    let mut process = match shell() {
        Shell::PowerShell(shell) => {
            let mut process = Command::new(shell);
            process.args(["-NoLogo", "-NoProfile", "-Command", &command]);
            process
        }
        Shell::Posix(shell) => {
            let mut process = Command::new(shell);
            process.args(["-c", &command]);
            process
        }
    };
    process
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => return failure("terminal", &display, format!("cannot start shell: {error}")),
    };
    let stdout = spawn_reader(child.stdout.take());
    let stderr = spawn_reader(child.stderr.take());
    let start = Instant::now();
    let mut timed_out = false;
    let mut cancelled = false;
    let status = loop {
        if control.is_cancelled() {
            cancelled = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= TERMINAL_TIMEOUT {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(error) => {
                let _ = child.kill();
                return failure(
                    "terminal",
                    &display,
                    format!("cannot wait for shell: {error}"),
                );
            }
        }
    };
    let stdout = join_reader(stdout);
    let stderr = join_reader(stderr);
    let mut output = String::from_utf8_lossy(&stdout).to_string();
    if !stderr.is_empty() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("[stderr]\n");
        output.push_str(&String::from_utf8_lossy(&stderr));
    }
    if cancelled {
        output.push_str("\n[cancelled]");
    }
    if timed_out {
        output.push_str("\n[timed out]");
    }
    let output = truncate_output(&output);
    let code = status.and_then(|status| status.code()).unwrap_or(-1);
    let ok = status.is_some_and(|status| status.success()) && !cancelled && !timed_out;
    let summary = if cancelled {
        format!("terminal {display}, cancelled")
    } else if timed_out {
        format!("terminal {display}, FAILED")
    } else {
        format!("terminal {display}, exit {code}")
    };
    ToolOutcome {
        ok,
        summary,
        output,
    }
}

fn spawn_reader<R: Read + Send + 'static>(reader: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut collected = Vec::new();
        let Some(mut reader) = reader else {
            return collected;
        };
        let mut buffer = [0_u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if collected.len() < MAX_OUTPUT_BYTES {
                        let take = (MAX_OUTPUT_BYTES - collected.len()).min(read);
                        collected.extend_from_slice(&buffer[..take]);
                    }
                }
            }
        }
        collected
    })
}

fn join_reader(reader: std::thread::JoinHandle<Vec<u8>>) -> Vec<u8> {
    match reader.join() {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("rin: output reader panicked: {error:?}");
            Vec::new()
        }
    }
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
    use super::{call_summary, format_question, only_keep_changed};
    use serde_json::json;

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
    }
}
