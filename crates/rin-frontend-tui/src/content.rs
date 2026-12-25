//! Parsers for element bodies, queue tokens and frontend clipboard paths.
//!
//! The backend stores plain Markdown, so the terminal frontend parses the
//! structured fragments it renders (questions, tool summaries and queue
//! control tokens) without asking the backend for a second representation.

use std::ops::Range;
use std::path::PathBuf;

use rin_core::queue::find_breakpoint;

/// One choice of a blocking question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionOption {
    /// The option text including its `A. ` prefix.
    pub text: String,
    /// Whether the option is marked as recommended.
    pub recommended: bool,
}

/// A blocking question parsed from a question element body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The question title without the `Question N:` prefix.
    pub title: String,
    /// Whether several options may be selected.
    pub multiple: bool,
    /// Selectable options in body order.
    pub options: Vec<QuestionOption>,
    /// Free-text answer slot, when the body has an `Other:` line.
    pub other: Option<String>,
}

/// Parses the line-based question format into questions.
///
/// Empty input and bodies without a `Question N:` line yield no questions, so
/// the caller can fall back to plain Markdown.
#[must_use]
pub fn parse_questions(body: &str) -> Vec<Question> {
    let mut questions: Vec<Question> = Vec::new();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(title) = question_title(line) {
            let (title, multiple) = title
                .strip_suffix("(multiple)")
                .map_or((title, false), |rest| (rest.trim_end(), true));
            questions.push(Question {
                title: title.to_string(),
                multiple,
                options: Vec::new(),
                other: None,
            });
            continue;
        }
        let Some(current) = questions.last_mut() else {
            continue;
        };
        if let Some(value) = line.strip_prefix("Other:") {
            current.other = Some(value.trim().to_string());
        } else if let Some(option) = parse_option(line) {
            current.options.push(option);
        } else if current.options.is_empty() && current.other.is_none() {
            current.title.push(' ');
            current.title.push_str(line);
        }
    }
    questions
}

const RECOMMENDED: &str = "(recommended)";

/// Extracts the title after a `Question N:` prefix.
fn question_title(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("Question ")?;
    let (_, title) = rest.split_once(':')?;
    let title = title.trim();
    (!title.is_empty()).then_some(title)
}

/// Parses one `A. text` option line.
fn parse_option(line: &str) -> Option<QuestionOption> {
    let mut chars = line.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_uppercase() || chars.next()? != '.' || chars.next()? != ' ' {
        return None;
    }
    let text = chars.as_str().trim();
    if text.is_empty() {
        return None;
    }
    let (text, recommended) = text
        .strip_suffix(RECOMMENDED)
        .map_or((text, false), |rest| (rest.trim_end(), true));
    Some(QuestionOption {
        text: format!("{letter}. {text}"),
        recommended,
    })
}

/// Which end of an element body a folded preview shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewEnd {
    /// First lines of the body.
    Head,
    /// Last lines of the body.
    Tail,
}

/// Builds a plain-text preview from one end of a body.
///
/// Empty lines are skipped so a preview never starts or ends with a blank line.
#[must_use]
pub fn preview(body: &str, end: PreviewEnd, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let selected: Vec<&str> = match end {
        PreviewEnd::Head => lines.into_iter().take(max_lines).collect(),
        PreviewEnd::Tail => {
            let skip = lines.len().saturating_sub(max_lines);
            lines.into_iter().skip(skip).collect()
        }
    };
    let joined = selected.join("\n");
    let count = joined.chars().count();
    if count <= max_chars {
        return joined;
    }
    match end {
        PreviewEnd::Head => {
            let head: String = joined.chars().take(max_chars).collect();
            format!("{head}...")
        }
        PreviewEnd::Tail => {
            let tail: String = joined.chars().skip(count - max_chars).collect();
            format!("...{tail}")
        }
    }
}

/// Splits a tool body into its summary line and the foldable output below it.
#[must_use]
pub fn split_tool_body(body: &str) -> (&str, &str) {
    body.split_once('\n').map_or_else(
        || (body.trim(), ""),
        |(summary, rest)| (summary.trim(), rest.trim_matches('\n')),
    )
}

/// Splits a tool call summary into the tool name and its argument text.
#[must_use]
pub fn split_tool_call(summary: &str) -> (&str, &str) {
    let mut parts = summary.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or(summary);
    let arg = parts.next().map_or("", str::trim_start);
    (name, arg)
}

/// Splits a tool result summary at its first comma for a dimmed detail part.
#[must_use]
pub fn split_tool_result(summary: &str) -> (&str, &str) {
    summary
        .split_once(", ")
        .map_or((summary, ""), |(head, tail)| (head, tail.trim()))
}

/// Returns the non-empty trimmed lines of an answer body.
pub fn answer_lines(body: &str) -> impl Iterator<Item = &str> {
    body.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// A control token highlighted inside queue text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTokenKind {
    /// A breakpoint between sendable segments.
    Breakpoint,
    /// A leading keep marker that keeps its segment in the queue.
    Keep,
}

/// One control token found in queue text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueToken {
    /// UTF-8 byte range of the token text.
    pub range: Range<usize>,
    /// What the token means for queue splitting.
    pub kind: QueueTokenKind,
    /// The exact token text at `range`.
    pub text: &'static str,
}

/// Finds unescaped breakpoints and valid leading keep markers in queue text.
///
/// Tokens never overlap, and scanning resumes after each breakpoint so escaped
/// tokens stay plain text.
#[must_use]
pub fn queue_tokens(text: &str) -> Vec<QueueToken> {
    let mut tokens = Vec::new();
    let mut segment_start = 0;
    let mut cursor = 0;
    loop {
        let next = find_breakpoint(text, cursor);
        let segment_end = next.unwrap_or(text.len());
        if let Some(range) = keep_marker(text, segment_start, segment_end) {
            tokens.push(QueueToken {
                range,
                kind: QueueTokenKind::Keep,
                text: "/keep",
            });
        }
        let Some(start) = next else {
            break;
        };
        tokens.push(QueueToken {
            range: start..start + 2,
            kind: QueueTokenKind::Breakpoint,
            text: ";;",
        });
        cursor = start + 2;
        segment_start = cursor;
    }
    tokens
}

/// Locates a valid keep marker at the start of one queue segment.
fn keep_marker(text: &str, start: usize, end: usize) -> Option<Range<usize>> {
    let segment = &text[start..end];
    let trimmed = segment.trim_start();
    let rest = trimmed.strip_prefix("/keep")?;
    if !rest.starts_with(char::is_whitespace) || rest.trim().is_empty() {
        return None;
    }
    let marker_start = start + (segment.len() - trimmed.len());
    Some(marker_start..marker_start + "/keep".len())
}

/// A leading slash-command token being typed at the start of the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashQuery {
    /// Byte range of the command token including the leading slash.
    pub range: Range<usize>,
    /// Text after the leading slash.
    pub query: String,
}

/// Finds the leading slash-command token under the cursor.
///
/// Leading whitespace before the slash is allowed. The menu only appears while
/// the cursor stays inside the command token, so a trailing space or a later
/// line closes it.
#[must_use]
pub fn slash_query(text: &str, cursor: usize) -> Option<SlashQuery> {
    let start = text.len() - text.trim_start().len();
    let rest = text.get(start..)?;
    if !rest.starts_with('/') {
        return None;
    }
    let token_len = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let end = start + token_len;
    if cursor < start || cursor > end {
        return None;
    }
    Some(SlashQuery {
        range: start..end,
        query: rest.get(1..token_len)?.to_string(),
    })
}

/// Parses pasted text as absolute existing file paths.
///
/// The paste is accepted only when every token is a path to an existing file,
/// so ordinary text that happens to contain slashes still enters the editor.
#[must_use]
pub fn clipboard_paths(text: &str) -> Option<Vec<PathBuf>> {
    let mut tokens = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim();
        while !rest.is_empty() {
            let quote = rest.chars().next().filter(|ch| matches!(ch, '"' | '\''));
            if let Some(quote) = quote {
                let after = rest.get(quote.len_utf8()..)?;
                let end = after.find(quote)?;
                let token = after.get(..end)?;
                if token.is_empty() {
                    return None;
                }
                tokens.push(token.to_string());
                rest = after.get(end + quote.len_utf8()..)?.trim_start();
            } else {
                tokens.push(rest.to_string());
                rest = "";
            }
        }
    }
    if tokens.is_empty() {
        return None;
    }
    let mut paths = Vec::with_capacity(tokens.len());
    for token in tokens {
        paths.push(clipboard_path(&token)?);
    }
    Some(paths)
}

/// Converts one pasted path or file URI into an existing absolute file path.
fn clipboard_path(token: &str) -> Option<PathBuf> {
    let raw = token.strip_prefix("file://").map_or_else(
        || token.to_string(),
        |uri| file_uri_path(uri.strip_prefix("localhost").unwrap_or(uri)),
    );
    let path = PathBuf::from(raw);
    (path.is_absolute() && path.is_file()).then_some(path)
}

/// Decodes the path portion of a file URI for the current platform.
fn file_uri_path(uri: &str) -> String {
    let decoded = percent_decode(uri);
    #[cfg(windows)]
    if let Some(rest) = decoded.strip_prefix('/') {
        return rest.to_string();
    }
    decoded
}

/// Decodes percent escapes in a URI path, leaving malformed escapes literal.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let high = bytes.get(index + 1).copied().and_then(hex_digit);
            let low = bytes.get(index + 2).copied().and_then(hex_digit);
            if let (Some(high), Some(low)) = (high, low) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Converts one ASCII hex digit.
const fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PreviewEnd, QueueTokenKind, answer_lines, clipboard_paths, parse_questions, percent_decode,
        preview, queue_tokens, slash_query, split_tool_body, split_tool_call, split_tool_result,
    };
    use std::path::PathBuf;

    #[test]
    fn parses_questions_and_options() {
        let questions = parse_questions(
            "Question 1: Pick one\nA. first (recommended)\nB. second\nOther: free\nQuestion 2: Pick many (multiple)\nA. one\nB. two",
        );
        assert_eq!(questions.len(), 2);
        assert!(!questions[0].multiple);
        assert_eq!(questions[0].options[0].text, "A. first");
        assert!(questions[0].options[0].recommended);
        assert_eq!(questions[0].other.as_deref(), Some("free"));
        assert!(questions[1].multiple);
        assert_eq!(questions[1].title, "Pick many");
    }

    #[test]
    fn previews_body_ends() {
        let body = "a\n\nb\nc\nd";
        assert_eq!(preview(body, PreviewEnd::Head, 2, 10), "a\nb");
        assert_eq!(preview(body, PreviewEnd::Tail, 2, 10), "c\nd");
        assert_eq!(preview("abcdef", PreviewEnd::Head, 3, 3), "abc...");
    }

    #[test]
    fn splits_tool_bodies_and_summaries() {
        assert_eq!(
            split_tool_body("terminal ls\nline 1\nline 2"),
            ("terminal ls", "line 1\nline 2")
        );
        assert_eq!(split_tool_body("terminal ls"), ("terminal ls", ""));
        assert_eq!(split_tool_call("read_file path=a"), ("read_file", "path=a"));
        assert_eq!(split_tool_result("ok, 3 lines"), ("ok", "3 lines"));
        assert_eq!(
            answer_lines(" a \n\n b ").collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn finds_queue_tokens_semantics() {
        let kinds = |text: &str| {
            queue_tokens(text)
                .into_iter()
                .map(|token| (token.range, token.kind, token.text))
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds("plain text"), Vec::new());
        assert_eq!(
            kinds("a;;b;;c"),
            vec![
                (1..3, QueueTokenKind::Breakpoint, ";;"),
                (4..6, QueueTokenKind::Breakpoint, ";;"),
            ]
        );
        assert_eq!(kinds("a\\;;b"), Vec::new());
        let keep = kinds("/keep steady;;next");
        assert_eq!(keep[0], (0..5, QueueTokenKind::Keep, "/keep"));
        assert_eq!(keep.len(), 2);
        assert_eq!(kinds("/keepgoing"), Vec::new());
        assert_eq!(kinds("/keep"), Vec::new());
        assert_eq!(kinds("hello\n/keep a"), Vec::new());
        assert!(
            kinds(";;\n  /keep steady")
                .iter()
                .any(|(_, kind, _)| { *kind == QueueTokenKind::Keep })
        );
    }

    #[test]
    fn finds_slash_query_only_under_cursor() {
        let query = slash_query("/com", 4).expect("slash token");
        assert_eq!(query.query, "com");
        assert_eq!(query.range, 0..4);
        assert!(slash_query("/keep x", 7).is_none());
        assert!(slash_query("text /bsc", 9).is_none());
        assert!(slash_query(";;/compact", 10).is_none());
        assert_eq!(
            slash_query("  /bsc", 6).map(|found| found.range),
            Some(2..6)
        );
    }

    #[test]
    fn decodes_file_uris_and_pasted_paths() {
        assert_eq!(percent_decode("a%20b%2Fc%zz"), "a b/c%zz");
        let directory = tempfile::tempdir().expect("temporary directory");
        let file = directory.path().join("attached file.txt");
        std::fs::write(&file, "hello").expect("writes attachment");
        let raw = file.display().to_string();
        let parsed = clipboard_paths(&raw).expect("path is accepted");
        assert_eq!(parsed, vec![PathBuf::from(&raw)]);
        assert!(clipboard_paths("not a path").is_none());
    }
}
