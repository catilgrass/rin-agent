//! Built-in tool definitions and execution for the agent loop.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{OnResize, VoidListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config as TerminalConfig, Osc52, Term, TermMode};
use alacritty_terminal::tty::{
    self, EventedPty, EventedReadWrite, Options as PtyOptions, Shell as PtyShell,
};
use alacritty_terminal::vte::ansi::{Color, CursorShape, Processor};
use rin_core::ansi::{AnsiAttributes, AnsiColor, AnsiSpan, encode_ansi, strip_ansi, tail_ansi};
use rin_core::queue::{is_keep_segment, segments};
use rin_core::tooling::{Shell, shell};
use rin_core::{
    DeltaKind, FileStamp, InputLock, McpBinding, Permission, TerminalView, Timing, is_ssh_directory,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::agent::StreamControl;
use crate::index;
use crate::mcp;
use crate::storage::Storage;
use crate::storage::atomic::write_atomic;

/// Longest file slice returned by one read.
const MAX_READ_LINES: usize = 200;
/// Character budget of one read body, kept below the session tool result limit
/// so context truncation never cuts a read mid-line.
const MAX_READ_CHARS: usize = 3_400;
/// Marker appended to a single line clipped to the read budget.
const LINE_CLIPPED: &str = " [line clipped]";
/// Characters kept from terminal output. The limit stays below the session tool
/// result size so the terminal tail survives context truncation.
const MAX_OUTPUT_CHARS: usize = 3_400;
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
    /// Announces the start of one model round.
    fn round(&mut self, index: u32) -> Result<(), String>;
    /// Announces that the model started composing a tool call.
    fn preparing(&mut self, tool: &str) -> Result<(), String>;
    /// Sends a tool call element.
    fn tool_call(&mut self, name: &str, summary: &str, arguments: &str) -> Result<(), String>;
    /// Sends a tool result element.
    fn tool_result(
        &mut self,
        name: &str,
        ok: bool,
        summary: &str,
        output: &str,
        file: Option<&FileStamp>,
        timing: Option<Timing>,
    ) -> Result<(), String>;
    /// Replaces the live output of a running tool with a rendered snapshot.
    fn tool_output(&mut self, text: &str) -> Result<(), String>;
    /// Sends a live screen snapshot of the running terminal.
    fn terminal_view(&mut self, _view: &TerminalView) -> Result<(), String> {
        Ok(())
    }
    /// Returns the control handle of the terminal tool being announced.
    fn terminal_control(&self) -> Option<Arc<TerminalControl>> {
        None
    }
    /// Sends an injected context hint.
    fn hint(&mut self, body: &str) -> Result<(), String>;
    /// Sends the summary produced by auto-compaction.
    fn compacted(&mut self, summary: &str) -> Result<(), String>;
    /// Sends a blocking question element.
    fn question(&mut self, body: &str) -> Result<(), String>;
    /// Sends an input queue replacement.
    fn queue(&mut self, content: &str) -> Result<(), String>;
    /// Sends a blocking confirmation request and waits for the reply.
    fn confirm(&mut self, title: &str, detail: &str) -> Result<Decision, String>;
}

/// Frontend input and size changes for the running terminal.
#[derive(Default)]
pub struct TerminalControl {
    state: Mutex<TerminalControlState>,
}

#[derive(Default)]
struct TerminalControlState {
    input: Vec<u8>,
    resize: Option<(u16, u16)>,
    driven: bool,
}

impl TerminalControl {
    /// Queues keyboard input for the terminal.
    pub fn input(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        state.input.extend_from_slice(text.as_bytes());
        state.driven = true;
    }

    /// Queues a terminal screen size for the running PTY.
    pub fn resize(&self, columns: u16, rows: u16) {
        lock(&self.state).resize = Some((columns.max(1), rows.max(1)));
    }

    /// Returns whether the user has typed into this terminal.
    pub fn is_driven(&self) -> bool {
        lock(&self.state).driven
    }

    fn take(&self) -> (Vec<u8>, Option<(u16, u16)>) {
        let mut state = lock(&self.state);
        (std::mem::take(&mut state.input), state.resize.take())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Outcome of one tool execution.
pub struct ToolOutcome {
    /// Whether the tool succeeded.
    pub ok: bool,
    /// Result summary line, usually `name detail, verdict`.
    pub summary: String,
    /// Output body sent to the model and shown in the fold.
    pub output: String,
    /// File fingerprint after a file tool read or wrote the file.
    pub file: Option<FileStamp>,
}

/// Data tools need from the active request and session.
pub struct ToolContext<'a> {
    /// Backend storage used for skill and configuration lookups.
    pub storage: &'a Storage,
    /// Associated project directories.
    pub projects: &'a [String],
    /// Attachment paths the file tools may read and write even outside project directories.
    pub attachments: &'a [String],
    /// Tool access level.
    pub permission: Permission,
    /// Input queue lock level.
    pub input_lock: InputLock,
    /// Reachable MCP tools for the associated projects.
    pub mcp: &'a [McpBinding],
    /// Mutable input queue snapshot.
    pub queue: &'a mut String,
    /// Content fingerprints recorded for files read or written in this request.
    pub files: &'a mut HashMap<String, String>,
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
                    file: None,
                });
            }
            Decision::Cancelled => {
                return Ok(ToolOutcome {
                    ok: false,
                    summary: format!("{name} {display}, cancelled"),
                    output: "Cancelled.".to_string(),
                    file: None,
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
                    file: None,
                });
            }
            Decision::Cancelled => {
                return Ok(ToolOutcome {
                    ok: false,
                    summary: "queue_write queue, cancelled".to_string(),
                    output: "Cancelled.".to_string(),
                    file: None,
                });
            }
        }
    }
    if control.is_cancelled() {
        return Ok(ToolOutcome {
            ok: false,
            summary: format!("{name} {display}, cancelled"),
            output: "Cancelled.".to_string(),
            file: None,
        });
    }
    if let Some(binding) = ctx.mcp.iter().find(|binding| binding.name == name) {
        return Ok(call_mcp(ctx.storage, binding, args, &display));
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

fn call_mcp(storage: &Storage, binding: &McpBinding, args: &Value, display: &str) -> ToolOutcome {
    match mcp::call_tool(storage, &binding.server, &binding.tool.name, args) {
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
                file: None,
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
        file: None,
    }
}

fn fail_read(raw: &str, output: String) -> ToolOutcome {
    failure("read", raw, output)
}

fn content_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(out, "{byte:02x}").unwrap_or(());
    }
    out
}

/// Records the content fingerprint of `path` in the request state and returns
/// the stamp carried back to the session document.
fn record_file(ctx: &mut ToolContext<'_>, path: &Path, hash: &str) -> FileStamp {
    let stamp = FileStamp {
        path: display_path(path),
        hash: hash.to_string(),
    };
    ctx.files.insert(stamp.path.clone(), stamp.hash.clone());
    stamp
}

/// Refuses a modification when the file was not read in this session or its
/// current content differs from what the last read or write saw.
fn check_file_fresh(
    ctx: &ToolContext<'_>,
    path: &Path,
    current: &[u8],
    raw: &str,
    verb: &str,
) -> Result<(), String> {
    let Some(recorded) = ctx.files.get(&display_path(path)) else {
        return Err(format!(
            "File `{raw}` has not been read in this session. Read it with read_file before you {verb} it."
        ));
    };
    if content_hash(current) != *recorded {
        return Err(format!(
            "File `{raw}` has changed since it was last read. Read it again before you {verb} it."
        ));
    }
    Ok(())
}

fn read_file(args: &Value, ctx: &mut ToolContext<'_>) -> ToolOutcome {
    let Some(raw) = string_arg(args, "path") else {
        return fail_read("", "read_file requires `path`.".to_string());
    };
    let path = match resolve_read_path(ctx.storage, ctx.projects, ctx.attachments, &raw) {
        Ok(path) => path,
        Err(error) => return fail_read(&raw, error),
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return fail_read(&raw, format!("cannot read `{raw}`: {error}")),
    };
    let stamp = record_file(ctx, &path, &content_hash(text.as_bytes()));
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
    let limit = requested_end
        .max(start_index)
        .min(total)
        .min(start_index.saturating_add(MAX_READ_LINES));
    let mut output = String::new();
    let mut end_index = start_index;
    for (offset, line) in lines[start_index..limit].iter().enumerate() {
        let line_number = start_index + offset + 1;
        let mut rendered = format!("{line_number}: {line}");
        let separator = usize::from(!output.is_empty());
        if !output.is_empty()
            && output.chars().count() + separator + rendered.chars().count() > MAX_READ_CHARS
        {
            break;
        }
        if output.is_empty() && rendered.chars().count() > MAX_READ_CHARS {
            rendered = rendered
                .chars()
                .take(MAX_READ_CHARS - LINE_CLIPPED.len())
                .collect();
            rendered.push_str(LINE_CLIPPED);
        }
        if separator == 1 {
            output.push('\n');
        }
        output.push_str(&rendered);
        end_index = line_number;
    }
    if end_index < total {
        write!(
            output,
            "\n[showing lines {}-{end_index} of {total}; continue with start_line {}]",
            start_index + 1,
            end_index + 1
        )
        .unwrap_or(());
    }
    if output.is_empty() {
        output = "(no lines)".to_string();
    }
    let summary = if end_index > start_index {
        format!(
            "read {raw}, lines {}-{end_index} of {total}",
            start_index + 1
        )
    } else {
        format!("read {raw}, 0 of {total} lines")
    };
    ToolOutcome {
        ok: true,
        summary,
        output,
        file: Some(stamp),
    }
}

fn write_file(args: &Value, ctx: &mut ToolContext<'_>) -> ToolOutcome {
    let Some(raw) = string_arg(args, "path") else {
        return failure("write", "", "write_file requires `path`.".to_string());
    };
    let Some(content) = string_arg(args, "content") else {
        return failure("write", &raw, "write_file requires `content`.".to_string());
    };
    let path = match resolve_path(ctx.projects, ctx.attachments, &raw) {
        Ok(path) => path,
        Err(error) => return failure("write", &raw, error),
    };
    if path.exists() {
        let current = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => return failure("write", &raw, format!("cannot read `{raw}`: {error}")),
        };
        if let Err(message) = check_file_fresh(ctx, &path, &current, &raw, "overwrite") {
            return failure("write", &raw, message);
        }
    }
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        return failure("write", &raw, format!("cannot create directory: {error}"));
    }
    match write_atomic(&path, content.as_bytes()) {
        Ok(()) => {
            let stamp = record_file(ctx, &path, &content_hash(content.as_bytes()));
            ToolOutcome {
                ok: true,
                summary: format!("write {raw}, ok"),
                output: format!("Wrote {} bytes to {raw}.", content.len()),
                file: Some(stamp),
            }
        }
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

fn edit_file(args: &Value, ctx: &mut ToolContext<'_>) -> ToolOutcome {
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
    let path = match resolve_path(ctx.projects, ctx.attachments, &raw) {
        Ok(path) => path,
        Err(error) => return failure("edit", &raw, error),
    };
    let original = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return failure("edit", &raw, format!("cannot read `{raw}`: {error}")),
    };
    if let Err(message) = check_file_fresh(ctx, &path, original.as_bytes(), &raw, "edit") {
        return failure("edit", &raw, message);
    }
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
            file: None,
        };
    }
    match write_atomic(&path, text.as_bytes()) {
        Ok(()) => {
            let stamp = record_file(ctx, &path, &content_hash(text.as_bytes()));
            ToolOutcome {
                ok: true,
                summary: format!("edit {raw}, {count} edits"),
                output: format!("Edited {raw} with {count} replacement(s)."),
                file: Some(stamp),
            }
        }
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
        file: None,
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
        file: None,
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
        file: None,
    })
}

fn only_keep_changed(old: &str, new: &str) -> bool {
    keep_free_segments(old) == keep_free_segments(new)
}

fn keep_free_segments(text: &str) -> Vec<&str> {
    segments(text)
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && !is_keep_segment(segment))
        .collect()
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

fn resolve_path(projects: &[String], attachments: &[String], raw: &str) -> Result<PathBuf, String> {
    let roots = project_roots(projects);
    let joined = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        let Some(first_root) = roots.first() else {
            return Err("No associated project directories.".to_string());
        };
        first_root.join(raw)
    };
    let target = resolve_target(&joined, raw)?;
    if roots.iter().any(|root| target.starts_with(root)) || is_attachment(&target, attachments) {
        return Ok(target);
    }
    Err(format!(
        "Path `{raw}` is outside the associated project directories or attached files."
    ))
}

fn resolve_read_path(
    storage: &Storage,
    projects: &[String],
    attachments: &[String],
    raw: &str,
) -> Result<PathBuf, String> {
    resolve_read_path_with(
        projects,
        global_skills_root(storage).as_deref(),
        attachments,
        raw,
    )
}

fn resolve_read_path_with(
    projects: &[String],
    skills_root: Option<&Path>,
    attachments: &[String],
    raw: &str,
) -> Result<PathBuf, String> {
    let project_roots = project_roots(projects);
    let mut roots = project_roots.clone();
    if let Some(skills) = skills_root
        && !roots.iter().any(|root| root == skills)
    {
        roots.push(skills.to_path_buf());
    }
    let joined = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else if let Some(first_root) = project_roots.first() {
        first_root.join(raw)
    } else {
        return Err("No associated project directories.".to_string());
    };
    let target = resolve_target(&joined, raw)?;
    if roots.iter().any(|root| target.starts_with(root)) || is_attachment(&target, attachments) {
        return Ok(target);
    }
    Err(format!(
        "Path `{raw}` is outside the associated project directories, global skills or attached files."
    ))
}

fn is_attachment(target: &Path, attachments: &[String]) -> bool {
    attachments.iter().any(|raw| {
        !raw.trim().is_empty()
            && resolve_target(Path::new(raw), raw).is_ok_and(|allowed| same_path(&allowed, target))
    })
}

fn same_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        display_path(left).eq_ignore_ascii_case(&display_path(right))
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn global_skills_root(storage: &Storage) -> Option<PathBuf> {
    let path = storage.home()?.join(".agents").join("skills");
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

/// Style of one terminal cell, resolved from the alacritty grid attributes.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct CellStyle {
    foreground: Option<AnsiColor>,
    background: Option<AnsiColor>,
    attributes: AnsiAttributes,
}

fn cell_color(color: Color) -> Option<AnsiColor> {
    match color {
        Color::Named(named) => match named as usize {
            index @ 0..=15 => u8::try_from(index).ok().map(AnsiColor::Named),
            index @ 259..=266 => u8::try_from(index - 259).ok().map(AnsiColor::Named),
            _ => None,
        },
        Color::Indexed(index) => Some(AnsiColor::Indexed(index)),
        Color::Spec(rgb) => Some(AnsiColor::Rgb(rgb.r, rgb.g, rgb.b)),
    }
}

fn cell_style(cell: &Cell) -> CellStyle {
    let flags = cell.flags;
    let mut foreground = cell_color(cell.fg);
    let mut background = cell_color(cell.bg);
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut foreground, &mut background);
    }
    let mut attributes = AnsiAttributes::default();
    if flags.contains(Flags::BOLD) {
        attributes.insert(AnsiAttributes::BOLD);
    }
    if flags.contains(Flags::DIM) {
        attributes.insert(AnsiAttributes::DIM);
    }
    if flags.contains(Flags::ITALIC) {
        attributes.insert(AnsiAttributes::ITALIC);
    }
    if flags.intersects(Flags::ALL_UNDERLINES) {
        attributes.insert(AnsiAttributes::UNDERLINE);
    }
    CellStyle {
        foreground,
        background,
        attributes,
    }
}

/// Renders the terminal screen as ANSI text.
///
/// Cells without colors or attributes encode to plain text, so an unstyled
/// screen keeps the plain output the model expects.
fn screen_ansi<T>(term: &Term<T>) -> String {
    let grid = term.grid();
    let columns = term.columns().max(1);
    let mut rows: Vec<(Option<String>, bool)> = Vec::new();
    for line in (term.topmost_line().0..=term.bottommost_line().0).map(Line::from) {
        let row = &grid[line];
        let wrapped = row[Column(columns - 1)].flags.contains(Flags::WRAPLINE);
        let mut cells: Vec<(String, CellStyle)> = Vec::new();
        let mut tab_mode = false;
        for column in 0..columns {
            let cell = &row[Column(column)];
            if tab_mode {
                if cell.c == ' ' {
                    continue;
                }
                tab_mode = false;
            }
            if cell.c == '\t' {
                tab_mode = true;
            }
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let mut piece = String::new();
            piece.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                piece.extend(extra.iter().copied());
            }
            cells.push((piece, cell_style(cell)));
        }
        if !wrapped {
            while cells
                .last()
                .is_some_and(|(piece, _)| piece.chars().all(char::is_whitespace))
            {
                cells.pop();
            }
        }
        if cells.is_empty() {
            rows.push((None, wrapped));
            continue;
        }
        let mut spans: Vec<AnsiSpan> = Vec::new();
        for (piece, style) in cells {
            if let Some(last) = spans.last_mut()
                && last.foreground == style.foreground
                && last.background == style.background
                && last.attributes == style.attributes
            {
                last.text.push_str(&piece);
                continue;
            }
            spans.push(AnsiSpan {
                text: piece,
                foreground: style.foreground,
                background: style.background,
                attributes: style.attributes,
            });
        }
        rows.push((Some(encode_ansi(&spans)), wrapped));
    }
    // Wrapped grid rows belong to one logical line, matching the screen text
    // the model and the fold preview have always seen.
    let mut lines: Vec<Option<String>> = Vec::new();
    let mut join_next = false;
    for (text, wrapped) in rows {
        if join_next {
            if let Some(text) = text {
                if let Some(Some(last)) = lines.last_mut() {
                    last.push_str(&text);
                } else if let Some(last) = lines.last_mut() {
                    *last = Some(text);
                } else {
                    lines.push(Some(text));
                }
            }
        } else {
            lines.push(text);
        }
        join_next = wrapped;
    }
    let first = lines
        .iter()
        .position(Option::is_some)
        .unwrap_or(lines.len());
    let last = lines
        .iter()
        .rposition(Option::is_some)
        .map_or(first, |index| index + 1);
    lines[first..last]
        .iter()
        .map(|line| line.as_deref().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Snapshots the screen rows shown in the live terminal view.
///
/// Normal output is cut after the cursor line so the view height follows the
/// content. Full-screen programs on the alternate screen keep the whole grid,
/// because trimming them to the cursor line would hide their frame and status.
fn terminal_view(term: &Term<VoidListener>) -> TerminalView {
    let columns = term.columns().max(1);
    let rows = term.screen_lines().max(1);
    let content = term.renderable_content();
    let cursor = content.cursor;
    let alternate = content.mode.contains(TermMode::ALT_SCREEN);
    let cursor_visible = cursor.shape != CursorShape::Hidden;
    let cursor_row = u16::try_from(cursor.point.line.0.max(0))
        .unwrap_or(0)
        .min(u16::try_from(rows - 1).unwrap_or(u16::MAX));
    let cursor_column = u16::try_from(cursor.point.column.0)
        .unwrap_or(0)
        .min(u16::try_from(columns - 1).unwrap_or(u16::MAX));
    let visible_rows = if alternate {
        rows
    } else {
        usize::from(cursor_row) + 1
    }
    .min(rows);
    let mut lines = Vec::with_capacity(visible_rows);
    for row in 0..visible_rows {
        let grid_row = &term.grid()[Line(i32::try_from(row).unwrap_or(i32::MAX))];
        let mut spans: Vec<AnsiSpan> = Vec::new();
        for column in 0..columns {
            let cell = &grid_row[Column(column)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let mut piece = String::new();
            piece.push(cell.c);
            if let Some(extra) = cell.zerowidth() {
                piece.extend(extra.iter().copied());
            }
            let mut style = cell_style(cell);
            if cursor_visible
                && row == usize::from(cursor_row)
                && column == usize::from(cursor_column)
            {
                let background = style.foreground.unwrap_or(AnsiColor::Named(7));
                let foreground = style.background.unwrap_or(AnsiColor::Named(0));
                style.foreground = Some(foreground);
                style.background = Some(background);
            }
            if let Some(last) = spans.last_mut()
                && last.foreground == style.foreground
                && last.background == style.background
                && last.attributes == style.attributes
            {
                last.text.push_str(&piece);
                continue;
            }
            spans.push(AnsiSpan {
                text: piece,
                foreground: style.foreground,
                background: style.background,
                attributes: style.attributes,
            });
        }
        lines.push(if spans.is_empty() {
            String::new()
        } else {
            encode_ansi(&spans)
        });
    }
    TerminalView {
        columns: u16::try_from(columns).unwrap_or(u16::MAX),
        rows: u16::try_from(visible_rows).unwrap_or(u16::MAX),
        lines,
        cursor_column,
        cursor_row,
        cursor_visible,
    }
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

    fn resize(&mut self, columns: u16, rows: u16) {
        let columns = columns.max(1);
        let rows = rows.max(1);
        self.term.resize(ScreenSize {
            columns: usize::from(columns),
            screen_lines: usize::from(rows),
        });
        self.pty.on_resize(WindowSize {
            num_lines: rows,
            num_cols: columns,
            cell_width: 8,
            cell_height: 16,
        });
    }

    fn apply_control(&mut self, control: Option<&TerminalControl>) -> bool {
        let Some(control) = control else {
            return false;
        };
        let (input, resize) = control.take();
        if let Some((columns, rows)) = resize {
            self.resize(columns, rows);
        }
        if !input.is_empty() {
            let _ = self.pty.writer().write_all(&input);
        }
        resize.is_some()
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
    let terminal_control = emitter.terminal_control();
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
        let run = run_terminal(
            active,
            terminal_control.as_deref(),
            control,
            emitter,
            &prefix,
        )?;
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
        file: None,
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
        file: None,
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
    terminal_control: Option<&TerminalControl>,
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
    let mut last_view: Option<TerminalView> = None;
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
        if active.apply_control(terminal_control) {
            dirty = true;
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
            } else if !terminal_control.is_some_and(TerminalControl::is_driven)
                && start.elapsed() >= TERMINAL_TIMEOUT
            {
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
            let screen = screen_ansi(&active.term);
            let live = live_body(prefix, &screen);
            if let Err(error) = emit_live(emitter, &mut last_emit, live) {
                let _ = terminate_process(active.process);
                return Err(error);
            }
            if let Err(error) =
                emit_terminal_view(emitter, &mut last_view, terminal_view(&active.term))
            {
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
    let screen = screen_ansi(&active.term);
    let live = live_body(prefix, &screen);
    if let Err(error) = emit_live(emitter, &mut last_emit, live) {
        let _ = terminate_process(active.process);
        return Err(error);
    }
    if let Err(error) = emit_terminal_view(emitter, &mut last_view, terminal_view(&active.term)) {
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

fn emit_terminal_view(
    emitter: &mut dyn Emitter,
    last: &mut Option<TerminalView>,
    view: TerminalView,
) -> Result<(), String> {
    if last.as_ref() == Some(&view) {
        return Ok(());
    }
    emitter.terminal_view(&view)?;
    *last = Some(view);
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

/// Keeps the tail of terminal output inside the context budget, counting the
/// escape sequences it keeps, so stored ANSI output is never cut mid-sequence
/// by session truncation.
fn truncate_output(output: &str) -> String {
    if output.chars().count() <= MAX_OUTPUT_CHARS {
        return output.to_string();
    }
    let marker = "[earlier output omitted]\n";
    let budget = MAX_OUTPUT_CHARS.saturating_sub(marker.chars().count());
    let mut low = 0_usize;
    let mut high = strip_ansi(output).chars().count();
    while low < high {
        let mid = (low + high).div_ceil(2);
        if tail_ansi(output, mid).chars().count() <= budget {
            low = mid;
        } else {
            high = mid.saturating_sub(1);
        }
    }
    format!("{marker}{}", tail_ansi(output, low))
}

#[cfg(test)]
mod tests {
    use super::{
        Decision, Emitter, MAX_OUTPUT_CHARS, ScreenSize, TERMINAL_COLUMNS, TERMINAL_ROWS,
        TerminalControl, ToolContext, ToolOutcome, call_summary, content_hash, edit_file,
        format_question, only_keep_changed, read_file, resolve_read_path_with, screen_ansi,
        terminal, terminal_config, terminal_dirs, terminal_view, truncate_output, write_file,
    };
    use crate::agent::StreamControl;
    use crate::storage::Storage;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Term;
    use alacritty_terminal::vte::ansi::Processor;
    use rin_core::ansi::{AnsiAttributes, AnsiColor, AnsiSpan, parse_ansi, strip_ansi};
    use rin_core::{DeltaKind, InputLock, Permission};
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;
    use tempfile::tempdir;

    fn no_storage() -> &'static Storage {
        static STORAGE: OnceLock<Storage> = OnceLock::new();
        STORAGE.get_or_init(Storage::default)
    }

    #[derive(Default)]
    struct RecordingEmitter {
        snapshots: Vec<String>,
        views: Vec<rin_core::TerminalView>,
        control: Option<Arc<TerminalControl>>,
    }

    impl Emitter for RecordingEmitter {
        fn delta(&mut self, _kind: DeltaKind, _text: &str) -> Result<(), String> {
            Ok(())
        }

        fn round(&mut self, _index: u32) -> Result<(), String> {
            Ok(())
        }

        fn preparing(&mut self, _tool: &str) -> Result<(), String> {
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
            _file: Option<&rin_core::FileStamp>,
            _timing: Option<rin_core::Timing>,
        ) -> Result<(), String> {
            Ok(())
        }

        fn tool_output(&mut self, text: &str) -> Result<(), String> {
            self.snapshots.push(text.to_string());
            Ok(())
        }

        fn terminal_view(&mut self, view: &rin_core::TerminalView) -> Result<(), String> {
            self.views.push(view.clone());
            Ok(())
        }

        fn terminal_control(&self) -> Option<Arc<TerminalControl>> {
            self.control.clone()
        }

        fn hint(&mut self, _body: &str) -> Result<(), String> {
            Ok(())
        }

        fn compacted(&mut self, _summary: &str) -> Result<(), String> {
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
        screen_ansi(&term)
    }

    #[test]
    fn renders_terminal_control_sequences() {
        let colored = render_terminal(b"\x1b[31mred\x1b[0m\n");
        assert_eq!(strip_ansi(&colored), "red");
        assert!(colored.contains('\x1b'), "{colored}");
        assert_eq!(
            strip_ansi(&render_terminal(b"progress 10%\r\x1b[Kprogress 100%\n")),
            "progress 100%"
        );
        assert_eq!(
            strip_ansi(&render_terminal(b"old line\x1b[2K\rdone\n")),
            "done"
        );
        let width = usize::from(TERMINAL_COLUMNS);
        let wrapped = "a".repeat(width + 5);
        assert_eq!(
            strip_ansi(&render_terminal(format!("{wrapped}\n").as_bytes())),
            wrapped
        );
    }

    #[test]
    fn renders_terminal_grid_snapshot_with_cursor() {
        let size = ScreenSize {
            columns: 20,
            screen_lines: 4,
        };
        let mut term = Term::new(terminal_config(), &size, VoidListener);
        let mut processor: Processor = Processor::default();
        processor.advance(&mut term, b"\x1b[31mhi\x1b[0m\nnext");
        let view = terminal_view(&term);
        assert_eq!((view.columns, view.rows), (20, 2));
        assert_eq!(view.lines.len(), 2);
        assert!(view.cursor_visible);
        assert_eq!((view.cursor_column, view.cursor_row), (6, 1));
        assert!(view.lines[0].contains('\x1b'), "{view:?}");
        assert_eq!(strip_ansi(&view.lines[0]), format!("hi{}", " ".repeat(18)));
        assert_eq!(
            strip_ansi(&view.lines[1]),
            format!("  next{}", " ".repeat(14))
        );
        term.resize(ScreenSize {
            columns: 10,
            screen_lines: 3,
        });
        let view = terminal_view(&term);
        assert_eq!((view.columns, view.rows), (10, 2));
        assert_eq!(view.lines.len(), 2);
        processor.advance(&mut term, b"\x1b[?1049h");
        let view = terminal_view(&term);
        assert_eq!((view.columns, view.rows), (10, 3));
        assert_eq!(view.lines.len(), 3);
    }

    #[test]
    fn applies_terminal_input_and_resize() {
        #[cfg(windows)]
        let command = "$line = [Console]::In.ReadLine(); Write-Output \"got:$line\"";
        #[cfg(not(windows))]
        let command = "read line; printf 'got:%s\\n' \"$line\"";
        let dir = tempdir().expect("temp dir");
        let dirs = vec![dir.path().to_path_buf()];
        let control = Arc::new(TerminalControl::default());
        control.resize(80, 24);
        let sender = Arc::clone(&control);
        let feed = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            sender.input("hello\r");
        });
        let mut emitter = RecordingEmitter {
            control: Some(Arc::clone(&control)),
            ..RecordingEmitter::default()
        };
        let stream = StreamControl::new();
        let outcome = terminal(&json!({ "command": command }), &dirs, &stream, &mut emitter)
            .expect("runs interactive terminal");
        feed.join().expect("input thread");
        assert!(outcome.ok, "output: {}", outcome.output);
        assert!(
            strip_ansi(&outcome.output).contains("got:hello"),
            "output: {}",
            outcome.output
        );
        assert!(control.is_driven());
        assert_ne!(emitter.views.len(), 0, "views never emitted");
        assert!(
            emitter
                .views
                .iter()
                .any(|view| view.columns == 80 && usize::from(view.rows) < 24),
            "views never resized or not trimmed to the cursor line: {}",
            emitter.views.len()
        );
    }

    #[test]
    fn keeps_terminal_colors_and_attributes() {
        let colored = render_terminal(b"\x1b[1;38;2;10;20;30mstyled\x1b[0m\n");
        let spans = parse_ansi(&colored);
        let first = spans.first().expect("first span");
        assert_eq!(first.text, "styled");
        assert_eq!(first.foreground, Some(AnsiColor::Rgb(10, 20, 30)));
        assert!(first.attributes.contains(AnsiAttributes::BOLD));
        assert!(spans.iter().skip(1).all(AnsiSpan::is_plain));
        let inverted = render_terminal(b"\x1b[7;31mred\x1b[0m\n");
        assert_eq!(strip_ansi(&inverted), "red");
        let spans = parse_ansi(&inverted);
        let first = spans.first().expect("inverted span");
        assert_eq!(first.foreground, None);
        assert_eq!(first.background, Some(AnsiColor::Named(1)));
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
            resolve_read_path_with(&[], Some(&root), &[], &raw).expect("reads global skill"),
            fs::canonicalize(&skill_file).expect("canonical skill")
        );
        assert!(
            resolve_read_path_with(&[], Some(&root), &[], "relative.md")
                .expect_err("requires a project for relative paths")
                .contains("No associated project")
        );
        let outside = tempdir().expect("outside dir");
        let outside_file = outside.path().join("secret.txt");
        fs::write(&outside_file, "secret").expect("write outside");
        assert!(
            resolve_read_path_with(&[], Some(&root), &[], &outside_file.display().to_string())
                .expect_err("rejects outside files")
                .contains("outside")
        );
    }

    #[test]
    fn allows_file_tools_on_attached_paths_only() {
        let project = tempdir().expect("project dir");
        let outside = tempdir().expect("outside dir");
        let attached = outside.path().join("notes.txt");
        fs::write(&attached, "hello").expect("writes attached");
        let sibling = outside.path().join("secret.txt");
        fs::write(&sibling, "secret").expect("writes sibling");
        let projects = vec![project.path().display().to_string()];
        let attachments = vec![attached.display().to_string()];
        let raw = attached.display().to_string();
        assert_eq!(
            resolve_read_path_with(&projects, None, &attachments, &raw).expect("reads attachment"),
            fs::canonicalize(&attached).expect("canonical attachment")
        );
        assert!(
            resolve_read_path_with(
                &projects,
                None,
                &attachments,
                &sibling.display().to_string()
            )
            .expect_err("rejects sibling")
            .contains("outside")
        );

        let mut queue = String::new();
        let mut files = HashMap::new();
        let mut ctx = ToolContext {
            storage: no_storage(),
            projects: &projects,
            attachments: &attachments,
            permission: Permission::Allow,
            input_lock: InputLock::Open,
            mcp: &[],
            queue: &mut queue,
            files: &mut files,
        };
        let outcome = read_file(&json!({ "path": raw }), &mut ctx);
        assert!(outcome.ok, "output: {}", outcome.output);
        let outcome = edit_file(
            &json!({
                "path": raw,
                "edits": [{"old_text": "hello", "new_text": "edited"}]
            }),
            &mut ctx,
        );
        assert!(outcome.ok, "output: {}", outcome.output);
        assert_eq!(fs::read_to_string(&attached).expect("reads"), "edited");
        let outcome = edit_file(
            &json!({
                "path": sibling.display().to_string(),
                "edits": [{"old_text": "secret", "new_text": "changed"}]
            }),
            &mut ctx,
        );
        assert!(!outcome.ok);
        assert_eq!(fs::read_to_string(&sibling).expect("reads"), "secret");

        let mut queue = String::new();
        let mut files = HashMap::new();
        let mut ctx = ToolContext {
            storage: no_storage(),
            projects: &[],
            attachments: &attachments,
            permission: Permission::Allow,
            input_lock: InputLock::Open,
            mcp: &[],
            queue: &mut queue,
            files: &mut files,
        };
        let outcome = read_file(&json!({ "path": raw }), &mut ctx);
        assert!(outcome.ok, "output: {}", outcome.output);
        let outcome = write_file(&json!({"path": raw, "content": "rewritten"}), &mut ctx);
        assert!(outcome.ok, "output: {}", outcome.output);
        assert_eq!(fs::read_to_string(&attached).expect("reads"), "rewritten");
    }

    #[test]
    fn requires_a_fresh_read_before_changing_a_file() {
        let dir = tempdir().expect("temp dir");
        let file = dir.path().join("main.rs");
        fs::write(&file, "one\n").expect("writes");
        let projects = vec![dir.path().display().to_string()];
        let mut queue = String::new();
        let mut files = HashMap::new();
        let mut ctx = ToolContext {
            storage: no_storage(),
            projects: &projects,
            attachments: &[],
            permission: Permission::Allow,
            input_lock: InputLock::Open,
            mcp: &[],
            queue: &mut queue,
            files: &mut files,
        };
        let edit = json!({
            "path": "main.rs",
            "edits": [{"old_text": "one", "new_text": "two"}]
        });

        let outcome = edit_file(&edit, &mut ctx);
        assert!(!outcome.ok);
        assert!(
            outcome.output.contains("has not been read"),
            "{}",
            outcome.output
        );
        assert_eq!(fs::read_to_string(&file).expect("reads"), "one\n");

        let read = read_file(&json!({"path": "main.rs"}), &mut ctx);
        assert!(read.ok, "output: {}", read.output);
        let stamp = read.file.expect("read returns a stamp");
        assert_eq!(stamp.hash, content_hash(b"one\n"));

        fs::write(&file, "outside change\n").expect("writes outside");
        let outcome = edit_file(&edit, &mut ctx);
        assert!(!outcome.ok);
        assert!(
            outcome
                .output
                .contains("has changed since it was last read"),
            "{}",
            outcome.output
        );
        assert_eq!(
            fs::read_to_string(&file).expect("reads"),
            "outside change\n"
        );

        let read = read_file(&json!({"path": "main.rs"}), &mut ctx);
        assert!(read.ok, "output: {}", read.output);
        let outcome = edit_file(
            &json!({
                "path": "main.rs",
                "edits": [{"old_text": "outside change", "new_text": "edited"}]
            }),
            &mut ctx,
        );
        assert!(outcome.ok, "output: {}", outcome.output);
        let stamp = outcome.file.expect("edit returns a stamp");
        assert_eq!(stamp.hash, content_hash(b"edited\n"));

        let outcome = write_file(&json!({"path": "new.rs", "content": "fresh"}), &mut ctx);
        assert!(outcome.ok, "output: {}", outcome.output);
        assert!(outcome.file.is_some());

        fs::write(&file, "changed again").expect("writes outside");
        let outcome = write_file(&json!({"path": "main.rs", "content": "over"}), &mut ctx);
        assert!(!outcome.ok);
        assert!(
            outcome
                .output
                .contains("has changed since it was last read"),
            "{}",
            outcome.output
        );
        assert_eq!(fs::read_to_string(&file).expect("reads"), "changed again");
    }

    #[test]
    fn keeps_read_output_inside_the_context_budget() {
        let dir = tempdir().expect("temp dir");
        let file = dir.path().join("big.txt");
        let mut text = String::new();
        for index in 0..400 {
            writeln!(text, "{index:04}: {}\n", "x".repeat(60)).expect("writes line");
        }
        fs::write(&file, text).expect("writes file");
        let projects = vec![dir.path().display().to_string()];
        let mut queue = String::new();
        let mut files = HashMap::new();
        let mut ctx = ToolContext {
            storage: no_storage(),
            projects: &projects,
            attachments: &[],
            permission: Permission::Allow,
            input_lock: InputLock::Open,
            mcp: &[],
            queue: &mut queue,
            files: &mut files,
        };
        let outcome = read_file(&json!({"path": "big.txt"}), &mut ctx);
        assert!(outcome.ok, "output: {}", outcome.output);
        let body = rin_core::tool_result_body(&outcome.summary, &outcome.output);
        assert!(!body.ends_with(rin_core::TOOL_RESULT_TRUNCATED));
        assert!(outcome.output.contains("continue with start_line"));
        let next: usize = outcome
            .output
            .rsplit_once("start_line ")
            .and_then(|(_, tail)| tail.trim_end_matches(']').trim().parse().ok())
            .expect("continue hint carries a line number");
        let outcome = read_file(&json!({"path": "big.txt", "start_line": next}), &mut ctx);
        assert!(outcome.ok, "output: {}", outcome.output);
        assert!(outcome.output.starts_with(&format!("{next}: ")));
    }

    #[test]
    fn keeps_the_terminal_tail_within_the_output_budget() {
        let output = format!("head\n{}tail", "x".repeat(MAX_OUTPUT_CHARS * 2));
        let truncated = truncate_output(&output);
        assert!(truncated.starts_with("[earlier output omitted]\n"));
        assert!(truncated.ends_with("tail"));
        assert!(truncated.chars().count() < rin_core::TOOL_RESULT_MAX_CHARS);
        let body = rin_core::tool_result_body("terminal cargo test, exit 0", &truncated);
        assert!(!body.ends_with(rin_core::TOOL_RESULT_TRUNCATED));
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
        assert!(only_keep_changed(
            "first\\;;second",
            "/keep goal;;first\\;;second"
        ));
        assert!(!only_keep_changed("first\\;;second", "first;;second"));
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
        let mut files = HashMap::new();
        let mut ctx = ToolContext {
            storage: no_storage(),
            projects: &projects,
            attachments: &[],
            permission: Permission::Allow,
            input_lock: InputLock::Open,
            mcp: &[],
            queue: &mut queue,
            files: &mut files,
        };
        if let Some(path) = args.get("path") {
            let _ = read_file(&json!({ "path": path }), &mut ctx);
        }
        edit_file(args, &mut ctx)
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
