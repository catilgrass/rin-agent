//! Parsers for element bodies that render with dedicated layouts.

use std::ops::Range;
use std::path::{Path, PathBuf};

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

fn question_title(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("Question ")?;
    let (_, title) = rest.split_once(':')?;
    let title = title.trim();
    (!title.is_empty()).then_some(title)
}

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

/// Kind of one highlighted token in a shell command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandTokenKind {
    /// Executable or command word.
    Command,
    /// Option flag starting with `-`.
    Flag,
    /// Quoted string argument.
    String,
    /// Shell control operator such as `|`, `&&` or `>`.
    Operator,
}

/// One highlighted UTF-8 byte range of a shell command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandToken {
    /// Byte range inside the command text.
    pub range: Range<usize>,
    /// How the range is highlighted.
    pub kind: CommandTokenKind,
}

/// Splits a shell command into highlighted tokens.
///
/// Plain words and whitespace are omitted so the renderer keeps its default text style.
pub fn highlight_command(command: &str) -> Vec<CommandToken> {
    let chars: Vec<(usize, char)> = command.char_indices().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut first_word = true;
    while index < chars.len() {
        let (start, ch) = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            let quote = ch;
            index += 1;
            while index < chars.len() && chars[index].1 != quote {
                index += 1;
            }
            if index < chars.len() {
                index += 1;
            }
            let end = chars
                .get(index)
                .map_or(command.len(), |(offset, _)| *offset);
            tokens.push(CommandToken {
                range: start..end,
                kind: CommandTokenKind::String,
            });
            continue;
        }
        if matches!(ch, '|' | '&' | ';' | '<' | '>') {
            index += 1;
            while index < chars.len() && matches!(chars[index].1, '|' | '&' | ';' | '<' | '>') {
                index += 1;
            }
            let end = chars
                .get(index)
                .map_or(command.len(), |(offset, _)| *offset);
            tokens.push(CommandToken {
                range: start..end,
                kind: CommandTokenKind::Operator,
            });
            continue;
        }
        index += 1;
        while index < chars.len() {
            let current = chars[index].1;
            if current.is_whitespace()
                || matches!(current, '\'' | '"' | '|' | '&' | ';' | '<' | '>')
            {
                break;
            }
            index += 1;
        }
        let end = chars
            .get(index)
            .map_or(command.len(), |(offset, _)| *offset);
        let word = &command[start..end];
        let kind = if word.starts_with('-') && word.len() > 1 {
            Some(CommandTokenKind::Flag)
        } else if first_word && !word.contains('=') {
            first_word = false;
            Some(CommandTokenKind::Command)
        } else {
            None
        };
        if let Some(kind) = kind {
            tokens.push(CommandToken {
                range: start..end,
                kind,
            });
        }
    }
    tokens
}

/// Splits a tool body into its summary line and the foldable output below it.
pub fn split_tool_body(body: &str) -> (&str, &str) {
    body.split_once('\n').map_or_else(
        || (body.trim(), ""),
        |(summary, rest)| (summary.trim(), rest.trim_matches('\n')),
    )
}

/// Splits a tool call summary into the tool name and its argument text.
pub fn split_tool_call(summary: &str) -> (&str, &str) {
    let mut parts = summary.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or(summary);
    let arg = parts.next().map_or("", str::trim_start);
    (name, arg)
}

/// Splits a tool result summary at its first comma for a dimmed detail part.
pub fn split_tool_result(summary: &str) -> (&str, &str) {
    summary
        .split_once(", ")
        .map_or((summary, ""), |(head, tail)| (head, tail.trim()))
}

/// A terminal tool call's arguments resolved for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCall {
    /// Effective working directory shown before the command, when it resolves.
    pub cwd: Option<String>,
    /// Command line passed to the terminal tool.
    pub command: String,
}

/// Resolves terminal tool call arguments into its working directory and command.
///
/// Returns `None` when `arguments` is not a terminal payload with a string
/// `command`, so the caller keeps rendering the raw arguments.
pub fn terminal_call(arguments: &str, projects: &[String]) -> Option<TerminalCall> {
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    let command = value.get("command")?.as_str()?.to_string();
    let roots = project_roots(projects);
    let cwds = match value.get("cwd") {
        None | Some(serde_json::Value::Null) => {
            if roots.len() == 1 {
                vec![display_cwd(&roots[0])]
            } else {
                Vec::new()
            }
        }
        Some(serde_json::Value::String(raw)) => vec![resolve_cwd(&roots, raw)],
        Some(serde_json::Value::Array(items)) => {
            let mut cwds = Vec::new();
            for item in items {
                let cwd = resolve_cwd(&roots, item.as_str()?);
                if !cwds.contains(&cwd) {
                    cwds.push(cwd);
                }
            }
            cwds
        }
        Some(_) => return None,
    };
    Some(TerminalCall {
        cwd: (!cwds.is_empty()).then(|| cwds.join(", ")),
        command,
    })
}

fn project_roots(projects: &[String]) -> Vec<PathBuf> {
    projects
        .iter()
        .filter(|project| !rin_core::is_ssh_directory(project))
        .filter_map(|project| std::fs::canonicalize(project).ok())
        .filter(|root| root.is_dir())
        .collect()
}

fn resolve_cwd(roots: &[PathBuf], raw: &str) -> String {
    let raw_path = Path::new(raw);
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        roots
            .iter()
            .map(|root| root.join(raw_path))
            .find(|candidate| candidate.is_dir())
            .or_else(|| roots.first().map(|root| root.join(raw_path)))
            .unwrap_or_else(|| raw_path.to_path_buf())
    };
    let path = std::fs::canonicalize(&candidate).unwrap_or(candidate);
    display_cwd(&path)
}

fn display_cwd(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

/// Returns the non-empty trimmed lines of an answer body.
pub fn answer_lines(body: &str) -> impl Iterator<Item = &str> {
    body.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// A control token highlighted inside queue text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTokenKind {
    /// A `;;` breakpoint between sendable segments.
    Breakpoint,
    /// A leading `/keep` marker that keeps its segment in the queue.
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

/// Finds unescaped `;;` breakpoints and valid leading `/keep` markers in queue
/// text.
///
/// Tokens never overlap; scanning resumes after each breakpoint so `;;;`
/// yields one breakpoint for the first two semicolons. Escaped tokens are
/// plain text and yield no tokens.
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

#[cfg(test)]
mod tests {
    use super::{
        CommandTokenKind, PreviewEnd, Question, QuestionOption, QueueToken, QueueTokenKind,
        SlashQuery, answer_lines, highlight_command, parse_questions, preview, queue_tokens,
        slash_query, split_tool_body, split_tool_call, split_tool_result, terminal_call,
    };

    fn shown(path: &std::path::Path) -> String {
        let text = std::fs::canonicalize(path)
            .expect("canonical path")
            .display()
            .to_string();
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    }

    #[test]
    fn previews_from_the_requested_end_and_limits() {
        let body = "\n# Title\n\nfirst line\nsecond line\nthird line\nfourth line\n";
        assert_eq!(
            preview(body, PreviewEnd::Head, 2, 200),
            "# Title\nfirst line"
        );
        assert_eq!(
            preview(body, PreviewEnd::Tail, 2, 200),
            "third line\nfourth line"
        );
        assert_eq!(preview("abcdef", PreviewEnd::Head, 2, 4), "abcd...");
        assert_eq!(preview("abcdef", PreviewEnd::Tail, 2, 4), "...cdef");
        assert_eq!(preview("   \n\n", PreviewEnd::Head, 3, 10), "");
    }

    #[test]
    fn highlights_command_words_flags_strings_and_operators() {
        let command = "cargo test --features \"gui mode\" | tee out";
        let tokens = highlight_command(command);
        let parts: Vec<(&str, CommandTokenKind)> = tokens
            .iter()
            .map(|token| (&command[token.range.clone()], token.kind))
            .collect();
        assert_eq!(
            parts,
            vec![
                ("cargo", CommandTokenKind::Command),
                ("--features", CommandTokenKind::Flag),
                ("\"gui mode\"", CommandTokenKind::String),
                ("|", CommandTokenKind::Operator),
            ]
        );
        assert_eq!(highlight_command("   \n  "), Vec::new());
    }

    #[test]
    fn parses_questions_options_and_other() {
        let body = "Question 1: Pick one\nA. First (recommended)\nB. Second\nOther:\n\
                    Question 2: Keep going?\nA. Stop\nB. Go\nOther: Go slowly";
        let questions = parse_questions(body);
        assert_eq!(questions.len(), 2);
        assert_eq!(
            questions.first(),
            Some(&Question {
                title: "Pick one".to_string(),
                multiple: false,
                options: vec![
                    QuestionOption {
                        text: "A. First".to_string(),
                        recommended: true,
                    },
                    QuestionOption {
                        text: "B. Second".to_string(),
                        recommended: false,
                    },
                ],
                other: Some(String::new()),
            })
        );
        assert_eq!(
            questions.get(1),
            Some(&Question {
                title: "Keep going?".to_string(),
                multiple: false,
                options: vec![
                    QuestionOption {
                        text: "A. Stop".to_string(),
                        recommended: false,
                    },
                    QuestionOption {
                        text: "B. Go".to_string(),
                        recommended: false,
                    },
                ],
                other: Some("Go slowly".to_string()),
            })
        );
    }

    #[test]
    fn ignores_bodies_without_questions() {
        assert_eq!(parse_questions("Just Markdown").first(), None);
        assert_eq!(parse_questions("A. Not a question").first(), None);
    }

    #[test]
    fn splits_tool_bodies_and_summaries() {
        let body = "read src/main.rs\nline one\nline two";
        assert_eq!(
            split_tool_body(body),
            ("read src/main.rs", "line one\nline two")
        );
        assert_eq!(split_tool_body("terminal ls"), ("terminal ls", ""));
        assert_eq!(
            split_tool_call("read src/main.rs L1-20"),
            ("read", "src/main.rs L1-20")
        );
        assert_eq!(split_tool_call("terminal"), ("terminal", ""));
        assert_eq!(
            split_tool_result("61 lines, 2 unwraps"),
            ("61 lines", "2 unwraps")
        );
        assert_eq!(split_tool_result("terminal"), ("terminal", ""));
    }

    #[test]
    fn resolves_terminal_call_cwd_and_command() {
        let root = tempfile::tempdir().expect("temp dir");
        let src = root.path().join("src");
        std::fs::create_dir(&src).expect("create src");
        let projects = vec![root.path().display().to_string()];
        let call = terminal_call(r#"{"command":"cargo test","cwd":"src"}"#, &projects)
            .expect("parses explicit cwd");
        assert_eq!(call.command, "cargo test");
        assert_eq!(call.cwd.as_deref(), Some(shown(&src).as_str()));
        let default = terminal_call(r#"{"command":"ls"}"#, &projects).expect("parses default cwd");
        assert_eq!(default.cwd.as_deref(), Some(shown(root.path()).as_str()));
        let second = tempfile::tempdir().expect("second temp dir");
        let two = vec![
            root.path().display().to_string(),
            second.path().display().to_string(),
        ];
        let ambiguous = terminal_call(r#"{"command":"ls"}"#, &two).expect("parses two projects");
        assert_eq!(ambiguous.cwd, None);
        let chosen = terminal_call(r#"{"command":"ls","cwd":["src","src","."]}"#, &two)
            .expect("parses explicit cwds");
        assert_eq!(
            chosen.cwd.as_deref(),
            Some(format!("{}, {}", shown(&src), shown(root.path())).as_str())
        );
        assert_eq!(terminal_call("not json", &projects), None);
        assert_eq!(terminal_call(r#"{"cwd":"."}"#, &projects), None);
    }

    #[test]
    fn keeps_non_empty_answer_lines() {
        let lines: Vec<&str> = answer_lines("Question 1: B\n\n  Question 2: Keep\n").collect();
        assert_eq!(lines, vec!["Question 1: B", "Question 2: Keep"]);
    }

    #[test]
    fn finds_non_overlapping_breakpoints() {
        assert_eq!(queue_tokens("").first(), None);
        assert_eq!(queue_tokens("plain text").first(), None);
        assert_eq!(
            queue_tokens("a;;b;;c"),
            vec![
                QueueToken {
                    range: 1..3,
                    kind: QueueTokenKind::Breakpoint,
                    text: ";;",
                },
                QueueToken {
                    range: 4..6,
                    kind: QueueTokenKind::Breakpoint,
                    text: ";;",
                },
            ]
        );
        assert_eq!(
            queue_tokens(";;;"),
            vec![QueueToken {
                range: 0..2,
                kind: QueueTokenKind::Breakpoint,
                text: ";;",
            }]
        );
    }

    #[test]
    fn finds_keep_markers_only_at_segment_heads_with_a_target() {
        assert_eq!(
            queue_tokens("/keep a;; /keep b"),
            vec![
                QueueToken {
                    range: 0..5,
                    kind: QueueTokenKind::Keep,
                    text: "/keep",
                },
                QueueToken {
                    range: 7..9,
                    kind: QueueTokenKind::Breakpoint,
                    text: ";;",
                },
                QueueToken {
                    range: 10..15,
                    kind: QueueTokenKind::Keep,
                    text: "/keep",
                },
            ]
        );
        assert_eq!(
            queue_tokens(";;\n  /keep steady"),
            vec![
                QueueToken {
                    range: 0..2,
                    kind: QueueTokenKind::Breakpoint,
                    text: ";;",
                },
                QueueToken {
                    range: 5..10,
                    kind: QueueTokenKind::Keep,
                    text: "/keep",
                },
            ]
        );
        assert_eq!(queue_tokens("/keepgoing").first(), None);
        assert_eq!(queue_tokens("/keep").first(), None);
        assert_eq!(queue_tokens("/keep ").first(), None);
        assert_eq!(queue_tokens("hello\n/keep a").first(), None);
    }

    #[test]
    fn skips_escaped_tokens() {
        assert_eq!(queue_tokens("\\;;"), vec![]);
        assert_eq!(queue_tokens("a;\\;b"), vec![]);
        assert_eq!(queue_tokens("\\/keep a"), vec![]);
        assert_eq!(queue_tokens("/k\\eep a"), vec![]);
        assert_eq!(
            queue_tokens("a\\;;b;;c"),
            vec![QueueToken {
                range: 5..7,
                kind: QueueTokenKind::Breakpoint,
                text: ";;",
            }]
        );
    }

    #[test]
    fn finds_a_leading_slash_command_under_the_cursor() {
        assert_eq!(
            slash_query("/", 1),
            Some(SlashQuery {
                range: 0..1,
                query: String::new(),
            })
        );
        assert_eq!(
            slash_query("/com", 4),
            Some(SlashQuery {
                range: 0..4,
                query: "com".to_string(),
            })
        );
        assert_eq!(
            slash_query("  /bsc", 6),
            Some(SlashQuery {
                range: 2..6,
                query: "bsc".to_string(),
            })
        );
        assert_eq!(slash_query("/keep x", 7), None);
        assert_eq!(
            slash_query("/keep x", 5).map(|query| query.range),
            Some(0..5)
        );
        assert_eq!(slash_query("text /bsc", 9), None);
        assert_eq!(slash_query(";;/compact", 10), None);
    }
}
