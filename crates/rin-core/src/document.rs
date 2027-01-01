//! Session document model: front matter, input block and context elements.

use crate::attachments::Attachment;
use crate::mcp::McpRef;
use crate::timing::Timing;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Fence line that opens and closes the YAML front matter.
const FRONT_MATTER_FENCE: &str = "---";
/// Opening line of the input queue fence.
const INPUT_FENCE: &str = "```input";
/// Closing line of a code fence.
const CODE_FENCE: &str = "```";
/// Prefix of an element marker comment.
const MARKER_PREFIX: &str = "<!-- rin:";
/// Suffix of an element marker comment.
const MARKER_SUFFIX: &str = "-->";
/// Prefix of an attachment metadata comment inside an element body.
const ATTACHMENT_PREFIX: &str = "<!-- rin-attachment ";
/// Prefix of a file fingerprint comment inside an element body.
const FILE_PREFIX: &str = "<!-- rin-file ";
/// Prefix of an MCP usage server reference comment inside an element body.
const MCP_PREFIX: &str = "<!-- rin-mcp ";
/// Prefix of a per-element timing metadata comment inside an element body.
const TIME_PREFIX: &str = "<!-- rin-time ";
/// Title prefix of a hint that loads a project at the tail of the context.
pub const PROJECT_LOADED_HINT_PREFIX: &str = "Project loaded:";
/// Title prefix of a hint that unloads a project at the tail of the context.
pub const PROJECT_UNLOADED_HINT_PREFIX: &str = "Project unloaded:";
/// Title prefix of a hint that loads an MCP server at the tail of the context.
pub const MCP_LOADED_HINT_PREFIX: &str = "MCP server loaded:";
/// Title prefix of a hint that unloads an MCP server at the tail of the context.
pub const MCP_UNLOADED_HINT_PREFIX: &str = "MCP server unloaded:";
/// Most lines one metadata comment may span when a wrapper broke it.
const MAX_COMMENT_LINES: usize = 8;

/// Access level for the built-in tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    /// Conversation only; no tools except asking the user.
    Chat,
    /// Read-only file access; no terminal.
    ReadOnly,
    /// Every operation asks for confirmation first.
    AskAll,
    /// File operations run inside associated directories; the terminal asks first.
    #[default]
    AskTerminal,
    /// Every operation runs without asking.
    Allow,
}

/// How far the model may edit the input queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputLock {
    /// The model edits the queue freely.
    #[default]
    Open,
    /// The model asks before editing the queue.
    Closed,
}

impl<'de> Deserialize<'de> for InputLock {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Option::<String>::deserialize(deserializer)?;
        Ok(match value.as_deref() {
            Some("closed") => Self::Closed,
            // Unknown values, including the retired `half-open` lock, fall back to unlocked.
            _ => Self::Open,
        })
    }
}

/// Fork origin recorded when a session is compressed or copied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkInfo {
    /// Parent session name.
    pub parent: String,
    /// Round number in the parent session.
    pub round: u32,
}

/// Session metadata stored in the YAML front matter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontMatter {
    /// Short session description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    /// Associated project directories.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    /// Tool access level.
    #[serde(default)]
    pub permission: Permission,
    /// Input queue lock level.
    #[serde(default)]
    pub input_lock: InputLock,
    /// Fork origin, when this session was copied or compressed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkInfo>,
    /// Unknown front matter keys kept so hand edits survive a round trip.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml::Value>,
}

/// Longest tool result body kept in context, in characters.
pub const TOOL_RESULT_MAX_CHARS: usize = 4_000;
/// Marker appended when a tool result body is cut at the context limit.
pub const TOOL_RESULT_TRUNCATED: &str = "[tool output truncated]";

/// Builds the canonical tool result body used by stored elements and live messages.
///
/// The summary stays on the first line, trailing output whitespace is dropped,
/// and the result is truncated to the context limit. Live requests and history
/// rebuilt from session elements therefore share identical bytes, which keeps
/// provider prefix caches reusable.
#[must_use]
pub fn tool_result_body(summary: &str, output: &str) -> String {
    let summary = summary.trim();
    let output = output.trim_end();
    let mut body = String::from(summary);
    if !output.is_empty() {
        body.push('\n');
        body.push_str(output);
    }
    truncate_tool_result(&body)
}

/// Truncates a tool result body to the context limit.
///
/// The marker is appended on its own line and counts toward the limit, so the
/// returned string never exceeds [`TOOL_RESULT_MAX_CHARS`] characters.
#[must_use]
pub fn truncate_tool_result(body: &str) -> String {
    if body.chars().count() <= TOOL_RESULT_MAX_CHARS {
        return body.to_string();
    }
    let marker_chars = TOOL_RESULT_TRUNCATED.chars().count() + 1;
    let keep = TOOL_RESULT_MAX_CHARS.saturating_sub(marker_chars);
    let mut out: String = body.chars().take(keep).collect();
    out.push('\n');
    out.push_str(TOOL_RESULT_TRUNCATED);
    out
}

/// Title of a context budget hint element.
pub const BUDGET_HINT_TITLE: &str = "Context budget";
/// Title of the hint holding a compaction summary.
pub const COMPACTED_CONTEXT_TITLE: &str = "Compacted Context";
/// Title of the hint shown when a file tool requires a fresh read first.
pub const READ_BEFORE_WRITE_HINT: &str = "Please read before write";

/// Builds a hint element body from its title and detail text.
///
/// The first line carries the title shown in the collapsed row; the remaining
/// text is the detail shown after expanding.
#[must_use]
pub fn hint_body(title: &str, detail: &str) -> String {
    let title = title.trim();
    let detail = detail.trim();
    if detail.is_empty() {
        title.to_string()
    } else {
        format!("{title}\n\n{detail}")
    }
}

/// Splits a hint element body into its title and detail text.
#[must_use]
pub fn split_hint_body(body: &str) -> (&str, &str) {
    body.split_once('\n').map_or_else(
        || (body.trim(), ""),
        |(title, detail)| (title.trim(), detail.trim()),
    )
}

/// Returns whether a file tool failed because it requires a fresh read first.
#[must_use]
pub fn is_read_before_write_failure(tool: &str, output: &str) -> bool {
    matches!(tool, "write_file" | "edit_file")
        && (output.contains("has not been read in this session")
            || output.contains("has changed since it was last read"))
}

/// Kind of context element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementKind {
    /// System prompt loaded from `AGENTS.md`.
    System,
    /// Skill index.
    Skills,
    /// Tool list of reachable MCP servers.
    Mcp,
    /// User message from the input queue.
    User,
    /// Assistant reply.
    Assistant,
    /// Assistant reasoning kept in context.
    Thinking,
    /// Model tool call recorded in context.
    ToolCall,
    /// Tool output recorded in context.
    ToolResult,
    /// Blocking question from the agent.
    Question,
    /// User answer to a question.
    Answer,
    /// Context note injected by Rin rather than said by either side.
    Hint,
}

impl ElementKind {
    /// Returns the marker spelling of the kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Skills => "skills",
            Self::Mcp => "mcp",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Thinking => "thinking",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::Question => "question",
            Self::Answer => "answer",
            Self::Hint => "hint",
        }
    }

    /// Whether this kind is a tool call or tool result.
    #[must_use]
    pub const fn is_tool_trace(self) -> bool {
        matches!(self, Self::ToolCall | Self::ToolResult)
    }

    /// Parses a marker spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "skills" => Some(Self::Skills),
            "mcp" => Some(Self::Mcp),
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            "thinking" => Some(Self::Thinking),
            "tool_call" => Some(Self::ToolCall),
            "tool_result" => Some(Self::ToolResult),
            "question" => Some(Self::Question),
            "answer" => Some(Self::Answer),
            "hint" => Some(Self::Hint),
            _ => None,
        }
    }
}

/// Content fingerprint recorded when a file tool reads or writes a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    /// Resolved file path the fingerprint applies to.
    pub path: String,
    /// Hex content digest at the time the tool handled the file.
    pub hash: String,
}

/// One context element in a session document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    /// Element kind.
    pub kind: ElementKind,
    /// Round number of the message breakpoint, when the kind carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Element body as Markdown.
    pub body: String,
    /// Files and images attached to this element.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// File fingerprint this element recorded when it came from a file tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileStamp>,
    /// MCP server this usage element documents, when it is an MCP usage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpRef>,
    /// Wall-clock and elapsed timing recorded for this element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Timing>,
}

impl Element {
    /// Builds an element from its parts.
    #[must_use]
    pub fn new(kind: ElementKind, round: Option<u32>, body: impl Into<String>) -> Self {
        Self {
            kind,
            round,
            body: body.into(),
            attachments: Vec::new(),
            file: None,
            mcp: None,
            timing: None,
        }
    }

    /// Records the timing attached to this element.
    #[must_use]
    pub const fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = Some(timing);
        self
    }

    /// Records the MCP server this usage element documents.
    #[must_use]
    pub fn with_mcp(mut self, mcp: McpRef) -> Self {
        self.mcp = Some(mcp);
        self
    }

    /// Attaches files and images to an element.
    #[must_use]
    pub fn with_attachments(mut self, attachments: Vec<Attachment>) -> Self {
        self.attachments = attachments;
        self
    }

    /// Records the file fingerprint of a file tool result.
    #[must_use]
    pub fn with_file(mut self, file: FileStamp) -> Self {
        self.file = Some(file);
        self
    }
}

/// Error returned when a session document cannot be parsed.
#[derive(Debug)]
pub enum DocumentError {
    /// The front matter has no closing fence.
    UnterminatedFrontMatter,
    /// Front matter is not valid YAML for the session metadata.
    FrontMatter(serde_yaml::Error),
    /// The input fence has no closing line.
    UnterminatedInputFence,
    /// Non-blank text appears before the first element marker.
    UnexpectedText {
        /// One-based line number.
        line: usize,
        /// Line content.
        text: String,
    },
    /// An element marker is malformed.
    InvalidMarker {
        /// One-based line number.
        line: usize,
        /// Line content.
        text: String,
    },
    /// An element marker names an unknown kind.
    UnknownKind {
        /// One-based line number.
        line: usize,
        /// Kind name from the marker.
        kind: String,
    },
    /// An element marker carries a round number that is not a `u32`.
    /// A round marker carries text that is not a number.
    InvalidRound {
        /// One-based line number.
        line: usize,
        /// Round text from the marker.
        value: String,
    },
}

impl fmt::Display for DocumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnterminatedFrontMatter => {
                write!(formatter, "front matter has no closing `---` line")
            }
            Self::FrontMatter(error) => write!(formatter, "invalid front matter: {error}"),
            Self::UnterminatedInputFence => {
                write!(formatter, "input fence has no closing ``` line")
            }
            Self::UnexpectedText { line, text } => {
                write!(
                    formatter,
                    "line {line}: text before the first element marker: {text}"
                )
            }
            Self::InvalidMarker { line, text } => {
                write!(formatter, "line {line}: invalid element marker: {text}")
            }
            Self::UnknownKind { line, kind } => {
                write!(formatter, "line {line}: unknown element kind `{kind}`")
            }
            Self::InvalidRound { line, value } => {
                write!(formatter, "line {line}: invalid round number `{value}`")
            }
        }
    }
}

impl std::error::Error for DocumentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::FrontMatter(error) => Some(error),
            _ => None,
        }
    }
}

/// A complete session document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Metadata from the YAML front matter.
    pub front: FrontMatter,
    /// Unsent input queue text from the `input` block.
    pub input: String,
    /// Context elements in document order.
    pub elements: Vec<Element>,
}

impl Session {
    /// Creates an empty session with the given metadata.
    #[must_use]
    pub const fn new(front: FrontMatter) -> Self {
        Self {
            front,
            input: String::new(),
            elements: Vec::new(),
        }
    }

    /// Returns the next round number after the highest round in the document.
    #[must_use]
    pub fn next_round(&self) -> u32 {
        self.elements
            .iter()
            .filter_map(|element| element.round)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
    }

    /// Appends an element to the document.
    pub fn push(&mut self, kind: ElementKind, round: Option<u32>, body: impl Into<String>) {
        self.elements.push(Element::new(kind, round, body));
    }

    /// Returns the latest recorded fingerprint of each file in the document.
    #[must_use]
    pub fn file_stamps(&self) -> Vec<FileStamp> {
        let mut latest: BTreeMap<&str, &str> = BTreeMap::new();
        for element in &self.elements {
            if let Some(file) = &element.file {
                latest.insert(file.path.as_str(), file.hash.as_str());
            }
        }
        latest
            .into_iter()
            .map(|(path, hash)| FileStamp {
                path: path.to_string(),
                hash: hash.to_string(),
            })
            .collect()
    }

    /// Returns the active MCP servers in first-load order.
    ///
    /// Legacy sessions keep opening `Mcp` elements; newer sessions append
    /// loaded and unloaded hints at the tail. A later unload removes the server,
    /// and a later load adds it back while preserving unique order.
    #[must_use]
    pub fn mcp_servers(&self) -> Vec<String> {
        let mut active: Vec<String> = Vec::new();
        for element in &self.elements {
            let Some(reference) = &element.mcp else {
                continue;
            };
            let server = &reference.server;
            match element.kind {
                ElementKind::Mcp => {
                    if !active.contains(server) {
                        active.push(server.clone());
                    }
                }
                ElementKind::Hint => {
                    let (title, _) = split_hint_body(&element.body);
                    if title.starts_with(MCP_UNLOADED_HINT_PREFIX) {
                        active.retain(|entry| entry != server);
                    } else if title.starts_with(MCP_LOADED_HINT_PREFIX) && !active.contains(server)
                    {
                        active.push(server.clone());
                    }
                }
                _ => {}
            }
        }
        active
    }

    /// Parses a session document from its Markdown form.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError`] when front matter, the input fence or an
    /// element marker is malformed.
    pub fn parse(text: &str) -> Result<Self, DocumentError> {
        Self::parse_with_repair(text).map(|(session, _)| session)
    }

    /// Parses a document and reports whether a wrapped metadata comment was
    /// joined back into one line.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError`] when front matter, the input fence or an
    /// element marker is malformed.
    pub fn parse_with_repair(text: &str) -> Result<(Self, bool), DocumentError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let lines: Vec<&str> = text.lines().collect();
        let mut cursor = 0_usize;
        let mut repaired = false;
        let mut front = FrontMatter::default();

        if lines
            .first()
            .is_some_and(|line| line.trim() == FRONT_MATTER_FENCE)
        {
            let end = lines
                .iter()
                .skip(1)
                .position(|line| line.trim() == FRONT_MATTER_FENCE)
                .map(|offset| offset + 1)
                .ok_or(DocumentError::UnterminatedFrontMatter)?;
            let yaml = lines[1..end].join("\n");
            if !yaml.trim().is_empty() {
                front = serde_yaml::from_str(&yaml).map_err(DocumentError::FrontMatter)?;
            }
            cursor = end + 1;
        }

        while cursor < lines.len() && lines[cursor].trim().is_empty() {
            cursor += 1;
        }

        let mut input = String::new();
        if cursor < lines.len() && lines[cursor].trim() == INPUT_FENCE {
            let start = cursor + 1;
            let end = lines
                .iter()
                .skip(start)
                .position(|line| line.trim() == CODE_FENCE)
                .map(|offset| start + offset)
                .ok_or(DocumentError::UnterminatedInputFence)?;
            input = lines[start..end].join("\n");
            cursor = end + 1;
        }

        let mut elements = Vec::new();
        let mut current: Option<CurrentElement<'_>> = None;

        let mut offset = cursor;
        while offset < lines.len() {
            let line = lines[offset];
            let line_number = offset + 1;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if let Some(element) = current.as_mut() {
                    element.lines.push(line);
                }
                offset += 1;
                continue;
            }
            if trimmed.starts_with(MARKER_PREFIX) {
                flush_element(&mut current, &mut elements, &mut repaired);
                let (kind, round) = parse_marker(trimmed, line_number)?;
                current = Some(CurrentElement {
                    kind,
                    round,
                    lines: Vec::new(),
                });
                offset += 1;
                continue;
            }
            let Some(element) = current.as_mut() else {
                return Err(DocumentError::UnexpectedText {
                    line: line_number,
                    text: trimmed.to_string(),
                });
            };
            element.lines.push(line);
            offset += 1;
        }
        flush_element(&mut current, &mut elements, &mut repaired);

        Ok((
            Self {
                front,
                input,
                elements,
            },
            repaired,
        ))
    }

    /// Renders the document in its Markdown form.
    ///
    /// # Panics
    ///
    /// Panics if the front matter cannot be serialized as YAML. The front
    /// matter holds only strings, plain maps and YAML values, so serialization
    /// does not fail.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(FRONT_MATTER_FENCE);
        out.push('\n');
        // UNWRAP: FrontMatter contains only strings, plain maps and serde_yaml values, which YAML serializes without error.
        let yaml = serde_yaml::to_string(&self.front).expect("front matter serializes");
        out.push_str(yaml.trim_end());
        out.push('\n');
        out.push_str(FRONT_MATTER_FENCE);
        out.push_str("\n\n");
        out.push_str(INPUT_FENCE);
        out.push('\n');
        if !self.input.is_empty() {
            out.push_str(&self.input);
            if !self.input.ends_with('\n') {
                out.push('\n');
            }
        }
        out.push_str(CODE_FENCE);
        out.push('\n');
        for element in &self.elements {
            out.push('\n');
            out.push_str(MARKER_PREFIX);
            out.push_str(element.kind.as_str());
            if let Some(round) = element.round {
                out.push(' ');
                out.push_str(&round.to_string());
            }
            out.push_str(" -->\n");
            let body = element.body.trim_matches('\n');
            if !body.is_empty() {
                out.push('\n');
                for line in body.split('\n') {
                    out.push_str(&escape_body_line(line));
                    out.push('\n');
                }
            }
            for attachment in &element.attachments {
                // UNWRAP: Attachment holds only strings and a fieldless enum, which JSON serializes without error.
                let meta = serde_json::to_string(attachment).expect("attachment serializes");
                push_meta_comment(&mut out, ATTACHMENT_PREFIX, &meta);
            }
            if let Some(file) = &element.file {
                // UNWRAP: FileStamp holds only strings, which JSON serializes without error.
                let meta = serde_json::to_string(file).expect("file stamp serializes");
                push_meta_comment(&mut out, FILE_PREFIX, &meta);
            }
            if let Some(mcp) = &element.mcp {
                // UNWRAP: McpRef holds only a string, which JSON serializes without error.
                let meta = serde_json::to_string(mcp).expect("MCP reference serializes");
                push_meta_comment(&mut out, MCP_PREFIX, &meta);
            }
            if let Some(timing) = &element.timing {
                // UNWRAP: Timing contains only integers and optional integers, which JSON serializes without error.
                let meta = serde_json::to_string(timing).expect("timing serializes");
                push_meta_comment(&mut out, TIME_PREFIX, &meta);
            }
        }
        out
    }
}

struct CurrentElement<'a> {
    kind: ElementKind,
    round: Option<u32>,
    lines: Vec<&'a str>,
}

/// Appends one finished element from its raw lines.
///
/// Trailing metadata comments are peeled off the end; any comment-shaped line
/// that does not parse as metadata, and every comment-shaped line inside the
/// body, stays in the body as content.
fn flush_element(
    current: &mut Option<CurrentElement<'_>>,
    elements: &mut Vec<Element>,
    repaired: &mut bool,
) {
    let Some(element) = current.take() else {
        return;
    };
    let raw = element.lines;
    let mut body_end = raw.len();
    let mut attachments: Vec<Attachment> = Vec::new();
    let mut file: Option<FileStamp> = None;
    let mut mcp: Option<McpRef> = None;
    let mut timing: Option<Timing> = None;
    loop {
        let mut end = body_end;
        while end > 0 && raw[end - 1].trim().is_empty() {
            end -= 1;
        }
        if end == 0 {
            body_end = 0;
            break;
        }
        let Some((comment, start, wrapped)) = peel_meta_comment(&raw, end) else {
            body_end = end;
            break;
        };
        match comment {
            TrailingComment::Attachment(attachment) => attachments.push(attachment),
            TrailingComment::File(stamp) => file = Some(stamp),
            TrailingComment::Mcp(reference) => mcp = Some(reference),
            TrailingComment::Timing(stamp) => timing = Some(stamp),
        }
        *repaired |= wrapped;
        body_end = start;
    }
    attachments.reverse();
    let mut body_lines: Vec<String> = Vec::with_capacity(body_end);
    for line in &raw[..body_end] {
        let restored = unescape_body_line(line);
        if escape_body_line(&restored).as_str() != *line {
            *repaired = true;
        }
        body_lines.push(restored);
    }
    let mut built = Element::new(element.kind, element.round, trim_body(&body_lines))
        .with_attachments(attachments);
    built.file = file;
    built.mcp = mcp;
    built.timing = timing;
    elements.push(built);
}

/// Appends one metadata comment line, flattening any line break in the
/// payload so the comment always closes on the same line.
fn push_meta_comment(out: &mut String, prefix: &str, meta: &str) {
    out.push('\n');
    out.push_str(prefix);
    for ch in meta.chars() {
        if matches!(ch, '\r' | '\n') {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.push_str(" -->\n");
}

/// Reads one metadata comment starting at `lines[start]`, which begins with
/// `prefix`, and joins continuation lines until the comment closes with `-->`.
///
/// Returns the payload and the index after the comment.
fn read_meta_comment(lines: &[&str], start: usize, prefix: &str) -> Option<(String, usize)> {
    let first = lines.get(start)?.trim().strip_prefix(prefix)?;
    let mut text = first.to_string();
    let mut index = start + 1;
    loop {
        if let Some(inner) = text.trim_end().strip_suffix(MARKER_SUFFIX) {
            return Some((inner.to_string(), index));
        }
        if index - start >= MAX_COMMENT_LINES {
            return None;
        }
        let next = lines.get(index)?;
        text.push('\n');
        text.push_str(next.trim());
        index += 1;
    }
}

/// Parses a metadata payload that may have been wrapped across lines.
///
/// A break inside a JSON string most likely replaced the space a word wrap
/// broke at, so newlines become spaces first; joining without them is the
/// fallback for a break inside a token. A wrong guess only records a stale
/// fingerprint, which forces a re-read instead of allowing a stale write.
fn parse_comment_json<T: DeserializeOwned>(inner: &str) -> Option<T> {
    if let Ok(value) = serde_json::from_str(inner) {
        return Some(value);
    }
    let spaced: String = inner
        .chars()
        .map(|ch| match ch {
            '\n' | '\r' => ' ',
            _ => ch,
        })
        .collect();
    if let Ok(value) = serde_json::from_str(&spaced) {
        return Some(value);
    }
    let joined: String = inner
        .chars()
        .filter(|ch| !matches!(ch, '\n' | '\r'))
        .collect();
    serde_json::from_str(&joined).ok()
}

/// One metadata comment peeled from the trailing lines of an element.
enum TrailingComment {
    Attachment(Attachment),
    File(FileStamp),
    Mcp(McpRef),
    Timing(Timing),
}

/// Peels the metadata comment that closes at `end` off the trailing element
/// lines `raw`.
///
/// Only a comment that parses as the JSON of its kind counts as metadata; a
/// comment-shaped body line stays in the body instead of failing the load.
fn peel_meta_comment(raw: &[&str], end: usize) -> Option<(TrailingComment, usize, bool)> {
    let first = end.saturating_sub(MAX_COMMENT_LINES);
    for start in (first..end).rev() {
        let trimmed = raw[start].trim();
        let prefix = if trimmed.starts_with(ATTACHMENT_PREFIX) {
            ATTACHMENT_PREFIX
        } else if trimmed.starts_with(FILE_PREFIX) {
            FILE_PREFIX
        } else if trimmed.starts_with(MCP_PREFIX) {
            MCP_PREFIX
        } else if trimmed.starts_with(TIME_PREFIX) {
            TIME_PREFIX
        } else {
            continue;
        };
        let (inner, next) = read_meta_comment(raw, start, prefix)?;
        if next != end {
            return None;
        }
        let wrapped = next > start + 1;
        let comment = if prefix == ATTACHMENT_PREFIX {
            TrailingComment::Attachment(parse_comment_json::<Attachment>(&inner)?)
        } else if prefix == FILE_PREFIX {
            TrailingComment::File(parse_comment_json::<FileStamp>(&inner)?)
        } else if prefix == MCP_PREFIX {
            TrailingComment::Mcp(parse_comment_json::<McpRef>(&inner)?)
        } else {
            TrailingComment::Timing(parse_comment_json::<Timing>(&inner)?)
        };
        return Some((comment, start, wrapped));
    }
    None
}

/// Prefixes a metadata comment line can start with.
const META_PREFIXES: [&str; 4] = [ATTACHMENT_PREFIX, FILE_PREFIX, MCP_PREFIX, TIME_PREFIX];

fn starts_meta(text: &str) -> bool {
    META_PREFIXES.iter().any(|prefix| text.starts_with(prefix))
}

/// Escapes a body line that would otherwise look like a metadata comment.
///
/// One backslash is added in front of the line's leading backslashes and
/// removed again on parse, so the body round trips byte for byte.
fn escape_body_line(line: &str) -> String {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    if starts_meta(rest.trim_start_matches('\\')) {
        format!("{}\\{rest}", &line[..indent])
    } else {
        line.to_string()
    }
}

/// Restores a body line escaped by [`escape_body_line`].
fn unescape_body_line(line: &str) -> String {
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    let Some(after) = rest.strip_prefix('\\') else {
        return line.to_string();
    };
    if starts_meta(after.trim_start_matches('\\')) {
        format!("{}{after}", &line[..indent])
    } else {
        line.to_string()
    }
}

fn trim_body(lines: &[String]) -> String {
    let first = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap_or(lines.len());
    let last = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(first, |index| index + 1);
    lines[first..last].join("\n")
}

fn parse_marker(
    line: &str,
    line_number: usize,
) -> Result<(ElementKind, Option<u32>), DocumentError> {
    let inner = line
        .strip_prefix(MARKER_PREFIX)
        .and_then(|rest| rest.strip_suffix(MARKER_SUFFIX))
        .map(str::trim)
        .ok_or_else(|| DocumentError::InvalidMarker {
            line: line_number,
            text: line.to_string(),
        })?;
    let mut parts = inner.split_whitespace();
    let kind_name = parts.next().ok_or_else(|| DocumentError::InvalidMarker {
        line: line_number,
        text: line.to_string(),
    })?;
    let kind = ElementKind::parse(kind_name).ok_or_else(|| DocumentError::UnknownKind {
        line: line_number,
        kind: kind_name.to_string(),
    })?;
    let round = match parts.next() {
        Some(value) => Some(
            value
                .parse::<u32>()
                .map_err(|_| DocumentError::InvalidRound {
                    line: line_number,
                    value: value.to_string(),
                })?,
        ),
        None => None,
    };
    if parts.next().is_some() {
        return Err(DocumentError::InvalidMarker {
            line: line_number,
            text: line.to_string(),
        });
    }
    Ok((kind, round))
}

#[cfg(test)]
mod tests {
    use super::{
        DocumentError, Element, ElementKind, FileStamp, ForkInfo, FrontMatter, InputLock,
        Permission, Session,
    };
    use crate::attachments::{Attachment, AttachmentKind};
    use crate::timing::Timing;
    use std::collections::BTreeMap;

    #[test]
    fn parses_and_renders_the_document_shape() {
        let text = r"---
desc: fix-parser
projects:
  - D:\rin
permission: allow
input_lock: closed
fork:
  parent: parent-session
  round: 3
---

```input
next message;;/keep target
```

<!-- rin:system -->

You are Rin.

<!-- rin:user 1 -->

First message

<!-- rin:assistant 2 -->

Reply with `inside`.

<!-- rin:thinking 2 -->

Reasoning.

<!-- rin:question 3 -->

Which one?

<!-- rin:answer 3 -->

First one.
";
        let session = Session::parse(text).expect("parses");
        assert_eq!(session.front.desc.as_deref(), Some("fix-parser"));
        assert_eq!(session.front.projects, vec!["D:\\rin"]);
        assert_eq!(session.front.permission, Permission::Allow);
        assert_eq!(session.front.input_lock, InputLock::Closed);
        assert_eq!(
            session.front.fork,
            Some(ForkInfo {
                parent: "parent-session".to_string(),
                round: 3
            })
        );
        assert_eq!(session.input, "next message;;/keep target");
        assert_eq!(session.elements.len(), 6);
        assert_eq!(session.elements[0].kind, ElementKind::System);
        assert_eq!(session.elements[0].round, None);
        assert_eq!(session.elements[1].kind, ElementKind::User);
        assert_eq!(session.elements[1].round, Some(1));
        assert_eq!(session.elements[2].body, "Reply with `inside`.");
        assert_eq!(session.elements[3].kind, ElementKind::Thinking);
        assert_eq!(session.elements[4].kind, ElementKind::Question);
        assert_eq!(session.elements[5].kind, ElementKind::Answer);
        assert_eq!(session.next_round(), 4);

        let rendered = session.render();
        let reparsed = Session::parse(&rendered).expect("round trips");
        assert_eq!(session, reparsed);
    }

    #[test]
    fn keeps_tool_traces_in_rendered_documents() {
        let mut session = Session::default();
        session.push(ElementKind::User, Some(1), "Hi");
        session.push(ElementKind::ToolCall, Some(1), "read_file\n{}");
        session.push(ElementKind::ToolResult, Some(1), "read, 1 line\nbody");
        session.push(ElementKind::Assistant, Some(1), "Done");

        let rendered = session.render();
        assert!(rendered.contains("<!-- rin:tool_call 1 -->"));
        assert!(rendered.contains("<!-- rin:tool_result 1 -->"));
        assert!(rendered.contains("read, 1 line\nbody"));

        let parsed = Session::parse(&rendered).expect("round trips");
        assert_eq!(parsed, session);
    }

    #[test]
    fn round_trips_element_attachments() {
        let attachments = vec![
            Attachment {
                id: String::new(),
                kind: AttachmentKind::Image,
                name: "shot.png".to_string(),
                path: r"C:\Users\me\.rin\cas\ab\hash.png".to_string(),
                media_type: Some("image/png".to_string()),
            },
            Attachment {
                id: String::new(),
                kind: AttachmentKind::File,
                name: "notes.txt".to_string(),
                path: r"D:\outside\notes.txt".to_string(),
                media_type: None,
            },
        ];
        let mut session = Session::default();
        session.elements.push(
            Element::new(ElementKind::User, Some(1), "Look at this")
                .with_attachments(attachments.clone()),
        );
        let rendered = session.render();
        assert!(rendered.contains("<!-- rin-attachment "));
        assert!(rendered.contains("\"kind\":\"image\""));
        let reparsed = Session::parse(&rendered).expect("round trips");
        assert_eq!(reparsed, session);
        assert_eq!(reparsed.elements[0].attachments, attachments);
        assert_eq!(reparsed.elements[0].body, "Look at this");

        let mut empty = Session::default();
        empty.elements.push(
            Element::new(ElementKind::User, Some(1), String::new()).with_attachments(attachments),
        );
        let reparsed = Session::parse(&empty.render()).expect("round trips empty body");
        assert_eq!(reparsed, empty);
        assert_eq!(reparsed.elements[0].body, "");
    }

    #[test]
    fn keeps_unparseable_comment_like_lines_in_the_body() {
        let text = "<!-- rin:user 1 -->\n\nHi\n\n<!-- rin-attachment not-json -->\n";
        let session = Session::parse(text).expect("parses");
        assert_eq!(session.elements[0].attachments.len(), 0);
        assert_eq!(
            session.elements[0].body,
            "Hi\n\n<!-- rin-attachment not-json -->"
        );
    }

    #[test]
    fn round_trips_file_stamps_and_keeps_the_latest() {
        let first = FileStamp {
            path: r"D:\rin\src\lib.rs".to_string(),
            hash: "aaa".to_string(),
        };
        let second = FileStamp {
            path: r"D:\rin\src\lib.rs".to_string(),
            hash: "bbb".to_string(),
        };
        let other = FileStamp {
            path: r"D:\rin\src\main.rs".to_string(),
            hash: "ccc".to_string(),
        };
        let mut session = Session::default();
        session.elements.push(
            Element::new(ElementKind::ToolResult, Some(1), "read, 1 line\nbody")
                .with_file(first.clone()),
        );
        session.elements.push(
            Element::new(ElementKind::ToolResult, Some(1), "edit, 1 edit")
                .with_file(second.clone()),
        );
        session
            .elements
            .push(Element::new(ElementKind::ToolResult, Some(2), "read").with_file(other.clone()));
        let rendered = session.render();
        assert!(rendered.contains("<!-- rin-file "));
        let reparsed = Session::parse(&rendered).expect("round trips");
        assert_eq!(reparsed, session);
        assert_eq!(reparsed.elements[0].file, Some(first));
        assert_eq!(reparsed.elements[0].body, "read, 1 line\nbody");
        let stamps = reparsed.file_stamps();
        assert_eq!(stamps.len(), 2);
        assert!(stamps.contains(&second));
        assert!(stamps.contains(&other));
    }

    #[test]
    fn keeps_comments_on_one_line_when_paths_contain_line_breaks() {
        let stamp = FileStamp {
            path: "D:\\odd\nname\r\u{000c}.txt".to_string(),
            hash: "abc".to_string(),
        };
        let mut session = Session::default();
        session
            .elements
            .push(Element::new(ElementKind::ToolResult, Some(1), "read").with_file(stamp.clone()));
        let rendered = session.render();
        let line = rendered
            .lines()
            .find(|line| line.starts_with("<!-- rin-file "))
            .expect("comment line");
        assert!(line.ends_with("-->"), "{line}");
        let reparsed = Session::parse(&rendered).expect("round trips");
        assert_eq!(reparsed.elements[0].file, Some(stamp));
    }

    #[test]
    fn reads_wrapped_metadata_comments() {
        let canonical = r#"<!-- rin:tool_result 1 -->

read

<!-- rin-file {"path":"D:\\rin\\a.txt","hash":"abc"} -->
"#;
        let expected = Session::parse(canonical).expect("parses canonical");

        let tail_wrapped = canonical.replace("} -->", "} \n-->");
        let repaired = Session::parse(&tail_wrapped).expect("parses wrapped comment");
        assert_eq!(repaired, expected);
        assert_eq!(repaired.render(), expected.render());

        let token_wrapped = canonical.replace(r#""abc""#, "\"a\nbc\"");
        let token = Session::parse(&token_wrapped).expect("parses token wrap");
        assert_eq!(
            token.elements[0]
                .file
                .as_ref()
                .map(|stamp| stamp.hash.as_str()),
            Some("a bc")
        );
        assert_eq!(token.elements[0].body, "read");
        assert_eq!(Session::parse(&token.render()).expect("round trips"), token);

        let mut session = Session::default();
        session.elements.push(
            Element::new(ElementKind::User, Some(1), "Hi").with_attachments(vec![Attachment {
                id: String::new(),
                kind: AttachmentKind::File,
                name: "a.txt".to_string(),
                path: "D:\\a.txt".to_string(),
                media_type: None,
            }]),
        );
        let rendered = session.render();
        let wrapped = rendered
            .lines()
            .map(|line| {
                if line.starts_with("<!-- rin-attachment ") {
                    line.strip_suffix(" -->")
                        .map_or_else(|| line.to_string(), |head| format!("{head} \n-->"))
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let parsed = Session::parse(&wrapped).expect("parses wrapped attachment");
        assert_eq!(
            parsed.elements[0].attachments,
            session.elements[0].attachments
        );
        assert_eq!(parsed.elements[0].body, "Hi");
    }

    #[test]
    fn keeps_unclosed_comment_like_lines_in_the_body() {
        let text = "<!-- rin:tool_result 1 -->\n\nread\n\n<!-- rin-file {\"path\":\"a\"}\n\nmore\n";
        let session = Session::parse(text).expect("parses");
        assert!(session.elements[0].file.is_none());
        assert_eq!(
            session.elements[0].body,
            "read\n\n<!-- rin-file {\"path\":\"a\"}\n\nmore"
        );
    }

    #[test]
    fn keeps_malformed_file_comments_in_the_body() {
        let text = "<!-- rin:tool_result 1 -->\n\nread\n\n<!-- rin-file not-json -->\n";
        let session = Session::parse(text).expect("parses");
        assert!(session.elements[0].file.is_none());
        assert_eq!(
            session.elements[0].body,
            "read\n\n<!-- rin-file not-json -->"
        );
        let reparsed = Session::parse(&session.render()).expect("round trips");
        assert_eq!(reparsed, session);
    }

    #[test]
    fn keeps_comment_like_lines_in_thinking_and_reply_bodies() {
        let body = "thinking\n<!-- rin-file {\"path\":\"a.txt\",\"hash\":\"b\"} -->\nmore";
        let legacy = format!("<!-- rin:thinking 1 -->\n\n{body}\n");
        let parsed = Session::parse(&legacy).expect("parses");
        assert!(parsed.elements[0].file.is_none());
        assert_eq!(parsed.elements[0].body, body);

        let reply = "<!-- rin-file {...} -->";
        let session = Session {
            elements: vec![
                Element::new(ElementKind::Thinking, Some(1), body).with_file(FileStamp {
                    path: "D:\\real.txt".to_string(),
                    hash: "real".to_string(),
                }),
                Element::new(ElementKind::Assistant, Some(1), reply),
            ],
            ..Session::default()
        };
        let rendered = session.render();
        assert!(rendered.contains("\\<!-- rin-file {...} -->"));
        let reparsed = Session::parse(&rendered).expect("round trips");
        assert_eq!(reparsed, session);
        assert_eq!(reparsed.elements[0].body, body);
        assert_eq!(reparsed.elements[1].body, reply);
        assert!(reparsed.elements[1].file.is_none());
    }

    #[test]
    fn truncates_long_tool_results_to_the_limit() {
        let long = format!(
            "read, 100 lines\n{}",
            "a".repeat(super::TOOL_RESULT_MAX_CHARS)
        );
        let truncated = super::truncate_tool_result(&long);
        assert!(truncated.ends_with(super::TOOL_RESULT_TRUNCATED));
        assert_eq!(truncated.chars().count(), super::TOOL_RESULT_MAX_CHARS);

        let short = "read, 1 line\nbody";
        assert_eq!(super::truncate_tool_result(short), short);
    }

    #[test]
    fn builds_canonical_tool_result_bodies() {
        assert_eq!(
            super::tool_result_body("read a.rs, 1 line", "body\n"),
            "read a.rs, 1 line\nbody"
        );
        assert_eq!(
            super::tool_result_body(" read a.rs, 0 lines ", "  \n"),
            "read a.rs, 0 lines"
        );
    }

    #[test]
    fn defaults_apply_without_a_front_matter() {
        let session =
            Session::parse("```input\nhello\n```\n\n<!-- rin:user 1 -->\n\nHi\n").expect("parses");
        assert_eq!(session.front.permission, Permission::AskTerminal);
        assert_eq!(session.front.input_lock, InputLock::Open);
        assert_eq!(
            session.elements,
            vec![Element::new(ElementKind::User, Some(1), "Hi")]
        );
    }

    #[test]
    fn migrates_the_retired_half_open_input_lock_to_open() {
        let text = "---\ninput_lock: half-open\n---\n\n```input\nhello\n```\n";
        let session = Session::parse(text).expect("parses legacy lock");
        assert_eq!(session.front.input_lock, InputLock::Open);
        assert!(session.render().contains("input_lock: open"));
    }

    #[test]
    fn keeps_unknown_front_matter_keys() {
        let mut extra = BTreeMap::new();
        extra.insert(
            "custom".to_string(),
            serde_yaml::Value::String("kept".to_string()),
        );
        let front = FrontMatter {
            desc: Some("demo".to_string()),
            extra,
            ..FrontMatter::default()
        };
        let text = Session {
            front: front.clone(),
            input: String::new(),
            elements: Vec::new(),
        }
        .render();
        let parsed = Session::parse(&text).expect("parses");
        assert_eq!(parsed.front, front);
        assert!(parsed.render().contains("custom: kept"));
    }

    #[test]
    fn accepts_the_hint_kind_and_splits_its_title() {
        let body = super::hint_body("Compacted Context", "Summary text");
        let session = Session::parse(&format!("<!-- rin:hint -->\n\n{body}\n")).expect("parses");
        assert_eq!(session.elements[0].kind, ElementKind::Hint);
        assert_eq!(
            super::split_hint_body(&session.elements[0].body),
            ("Compacted Context", "Summary text")
        );
        assert!(super::is_read_before_write_failure(
            "write_file",
            "File `a` has not been read in this session. Read it with read_file before you write it."
        ));
        assert!(!super::is_read_before_write_failure(
            "terminal",
            "File `a` has not been read in this session."
        ));
    }

    #[test]
    fn accepts_the_mcp_kind() {
        let session =
            Session::parse("<!-- rin:mcp -->\n\n- `tool`: description\n").expect("parses");
        assert_eq!(session.elements[0].kind, ElementKind::Mcp);
    }

    #[test]
    fn round_trips_mcp_usage_metadata_and_collects_servers() {
        let session = Session {
            elements: vec![Element::new(ElementKind::Mcp, None, "tools").with_mcp(
                crate::mcp::McpRef {
                    server: "demo".to_string(),
                },
            )],
            ..Session::default()
        };
        let rendered = session.render();
        assert!(rendered.contains("<!-- rin-mcp {"));
        let parsed = Session::parse(&rendered).expect("parses");
        assert_eq!(parsed, session);
        assert_eq!(parsed.mcp_servers(), vec!["demo".to_string()]);
        assert_eq!(parsed.elements[0].body, "tools");
    }

    #[test]
    fn collects_active_mcp_servers_across_tail_hints() {
        let reference = |server: &str| crate::mcp::McpRef {
            server: server.to_string(),
        };
        let loaded = |server: &str| {
            Element::new(
                ElementKind::Hint,
                None,
                super::hint_body(
                    &format!("{} {server}", super::MCP_LOADED_HINT_PREFIX),
                    "tools",
                ),
            )
            .with_mcp(reference(server))
        };
        let unloaded = |server: &str| {
            Element::new(
                ElementKind::Hint,
                None,
                super::hint_body(
                    &format!("{} {server}", super::MCP_UNLOADED_HINT_PREFIX),
                    "unloaded",
                ),
            )
            .with_mcp(reference(server))
        };
        let session = Session {
            elements: vec![
                Element::new(ElementKind::Mcp, None, "legacy").with_mcp(reference("legacy")),
                loaded("first"),
                loaded("second"),
                loaded("first"),
                unloaded("legacy"),
                unloaded("first"),
                loaded("first"),
            ],
            ..Session::default()
        };
        assert_eq!(
            session.mcp_servers(),
            vec!["second".to_string(), "first".to_string()]
        );
    }

    #[test]
    fn round_trips_element_timing_metadata() {
        let timing = Timing::at(1_700_000_000_000, Some(12_000)).with_took(3_000);
        let session = Session {
            elements: vec![
                Element::new(ElementKind::ToolResult, Some(1), "terminal ls, exit 0")
                    .with_timing(timing),
            ],
            ..Session::default()
        };
        let rendered = session.render();
        assert!(rendered.contains("<!-- rin-time {"));
        let parsed = Session::parse(&rendered).expect("parses");
        assert_eq!(parsed, session);
        assert_eq!(parsed.elements[0].timing, Some(timing));
    }

    #[test]
    fn rejects_unknown_element_kinds() {
        let error = Session::parse("<!-- rin:mystery -->\n\nbody\n").expect_err("rejects");
        assert!(matches!(error, DocumentError::UnknownKind { kind, .. } if kind == "mystery"));
    }

    #[test]
    fn rejects_text_before_the_first_marker() {
        let error =
            Session::parse("loose text\n\n<!-- rin:user -->\n\nbody\n").expect_err("rejects");
        assert!(matches!(
            error,
            DocumentError::UnexpectedText { line: 1, .. }
        ));
    }

    #[test]
    fn rejects_invalid_rounds_and_markers() {
        let error = Session::parse("<!-- rin:user nope -->\n\nbody\n").expect_err("rejects");
        assert!(matches!(error, DocumentError::InvalidRound { .. }));

        let error = Session::parse("<!-- rin:user 1 extra -->\n\nbody\n").expect_err("rejects");
        assert!(matches!(error, DocumentError::InvalidMarker { .. }));
    }
}
