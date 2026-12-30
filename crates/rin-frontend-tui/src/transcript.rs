//! Scrollable transcript rows rendered from a session document.
//!
//! Rendering is a pure function of the session, fold states, selection and
//! width so terminal frames can be rebuilt without backend round trips.

use std::collections::HashMap;
use std::hash::BuildHasher;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use rin_core::{
    AnsiAttributes, AnsiColor, Element, ElementKind, Session, parse_ansi, split_hint_body,
    strip_ansi,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::content::{self, PreviewEnd};

/// Number of preview lines shown by a half-folded element.
const PREVIEW_LINES: usize = 3;
/// Longest character count of a folded preview.
const PREVIEW_CHARS: usize = 200;
/// Prefix identifying a loaded skill body rather than the skill index.
const SKILL_DETAILS_PREFIX: &str = "Skill: `";

/// How much of an element body is visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldState {
    /// Only a short preview is shown.
    Collapsed,
    /// A few preview lines are shown.
    Half,
    /// The whole body is shown.
    Expanded,
}

impl FoldState {
    /// Cycles collapsed, expanded and half states.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Half => Self::Collapsed,
            Self::Collapsed => Self::Expanded,
            Self::Expanded => Self::Half,
        }
    }

    /// Returns the ASCII fold marker shown in the element header.
    #[must_use]
    pub const fn marker(self) -> &'static str {
        match self {
            Self::Collapsed => "+",
            Self::Half => "~",
            Self::Expanded => "-",
        }
    }

    /// Returns the display name used in hints and tests.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Collapsed => "collapsed",
            Self::Half => "half",
            Self::Expanded => "expanded",
        }
    }
}

/// Rendered transcript and each element's line range.
#[derive(Debug, Default)]
pub struct RenderedTranscript {
    /// Styled lines in document order.
    pub lines: Vec<Line<'static>>,
    /// Start and end line indices for each element slot.
    pub element_ranges: Vec<Option<(usize, usize)>>,
}

/// Returns the initial fold state of one element.
#[must_use]
pub fn default_fold(element: &Element) -> FoldState {
    match element.kind {
        ElementKind::User | ElementKind::Assistant => FoldState::Expanded,
        ElementKind::Thinking => FoldState::Half,
        ElementKind::ToolCall | ElementKind::ToolResult => {
            let (summary, _) = content::split_tool_body(&element.body);
            let name = summary.split_whitespace().next().unwrap_or_default();
            let expanded = (name == "terminal" && element.kind == ElementKind::ToolCall)
                || summary.contains("FAILED")
                || summary.contains("cancelled")
                || summary.contains("denied");
            if expanded {
                FoldState::Expanded
            } else {
                FoldState::Collapsed
            }
        }
        _ => FoldState::Collapsed,
    }
}

/// Returns the label of an element row, naming a loaded skill body apart from the index.
#[must_use]
pub fn element_label(element: &Element) -> &'static str {
    if element.kind == ElementKind::Skills && element.body.starts_with(SKILL_DETAILS_PREFIX) {
        return "Skill details";
    }
    match element.kind {
        ElementKind::System => "System prompt",
        ElementKind::Skills => "Skill index",
        ElementKind::Mcp => "MCP usage",
        ElementKind::User => "User",
        ElementKind::Assistant => "Assistant",
        ElementKind::Thinking => "Thinking",
        ElementKind::ToolCall => "Tool call",
        ElementKind::ToolResult => "Tool result",
        ElementKind::Question => "Question",
        ElementKind::Answer => "Answer",
        ElementKind::Hint => "Hint",
    }
}

/// Returns the header title for one element, including a hint's own title.
#[must_use]
pub fn element_title(element: &Element) -> String {
    if element.kind == ElementKind::Hint {
        let (title, _) = split_hint_body(&element.body);
        return if title.is_empty() {
            "Hint".to_string()
        } else {
            title.to_string()
        };
    }
    element_label(element).to_string()
}

/// Renders all session elements at `width` display columns.
#[must_use]
pub fn render_transcript<S: BuildHasher>(
    session: &Session,
    folds: &HashMap<usize, FoldState, S>,
    selected: Option<usize>,
    width: usize,
) -> RenderedTranscript {
    let width = width.max(1);
    let mut rendered = RenderedTranscript {
        lines: Vec::new(),
        element_ranges: vec![None; session.elements.len()],
    };
    for (index, element) in session.elements.iter().enumerate() {
        let start = rendered.lines.len();
        let fold = folds
            .get(&index)
            .copied()
            .unwrap_or_else(|| default_fold(element));
        push_element(
            &mut rendered.lines,
            index,
            element,
            fold,
            selected == Some(index),
            width,
        );
        rendered.element_ranges[index] = Some((start, rendered.lines.len()));
    }
    rendered
}

/// Appends one element header and its visible body.
fn push_element(
    lines: &mut Vec<Line<'static>>,
    index: usize,
    element: &Element,
    fold: FoldState,
    selected: bool,
    width: usize,
) {
    let marker = fold.marker();
    let prefix = if selected { "> " } else { "  " };
    let title = format!("{prefix}[{marker}] #{index} {}", element_title(element));
    let mut header_style = kind_style(element.kind);
    if selected {
        header_style = header_style.add_modifier(Modifier::REVERSED | Modifier::BOLD);
    }
    lines.push(Line::from(Span::styled(
        truncate_display(&title, width),
        header_style,
    )));
    match element.kind {
        ElementKind::ToolCall => push_tool_body(lines, element, fold, width, false),
        ElementKind::ToolResult => push_tool_body(lines, element, fold, width, true),
        ElementKind::Question => push_question_body(lines, element, fold, width),
        ElementKind::Hint => {
            push_folded_markdown(lines, hint_detail(&element.body), fold, width, false);
        }
        _ => {
            let tail = element.kind == ElementKind::Thinking;
            push_folded_markdown(lines, &element.body, fold, width, tail);
        }
    }
    if !element.attachments.is_empty() {
        push_attachments(lines, element, width);
    }
}

/// Returns the detail part of a hint body because the header already shows its title.
fn hint_detail(body: &str) -> &str {
    let (_, detail) = split_hint_body(body);
    detail
}

/// Appends Markdown or a dimmed preview for a folded element.
fn push_folded_markdown(
    lines: &mut Vec<Line<'static>>,
    body: &str,
    fold: FoldState,
    width: usize,
    tail: bool,
) {
    match fold {
        FoldState::Expanded => push_markdown(lines, body, width),
        FoldState::Half => {
            let edge = if tail {
                PreviewEnd::Tail
            } else {
                PreviewEnd::Head
            };
            let preview = content::preview(body, edge, PREVIEW_LINES, PREVIEW_CHARS);
            push_plain(lines, &preview, dim_style(), width);
        }
        FoldState::Collapsed => {
            let preview = content::preview(body, PreviewEnd::Head, 1, PREVIEW_CHARS);
            push_plain(lines, &preview, dim_style(), width);
        }
    }
}

/// Appends a question body, parsing choices when the structured format is present.
fn push_question_body(
    lines: &mut Vec<Line<'static>>,
    element: &Element,
    fold: FoldState,
    width: usize,
) {
    let questions = content::parse_questions(&element.body);
    if fold != FoldState::Expanded || questions.is_empty() {
        push_folded_markdown(lines, &element.body, fold, width, false);
        return;
    }
    for (index, question) in questions.iter().enumerate() {
        let suffix = if question.multiple { " (multiple)" } else { "" };
        let title = format!("  Question {}: {}{}", index + 1, question.title, suffix);
        push_styled_cells(lines, cells_for_text(&title, question_style()), width);
        for option in &question.options {
            let mut text = format!("    {}", option.text);
            if option.recommended {
                text.push_str(" (recommended)");
            }
            push_styled_cells(lines, cells_for_text(&text, Style::default()), width);
        }
        if let Some(other) = &question.other {
            push_styled_cells(
                lines,
                cells_for_text(&format!("    Other: {other}"), dim_style()),
                width,
            );
        }
    }
}

/// Appends a tool call or tool result body, using ANSI styling for results.
fn push_tool_body(
    lines: &mut Vec<Line<'static>>,
    element: &Element,
    fold: FoldState,
    width: usize,
    ansi: bool,
) {
    let (summary, output) = content::split_tool_body(&element.body);
    let error =
        summary.contains("FAILED") || summary.contains("cancelled") || summary.contains("denied");
    let summary_style = if error {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    };
    match fold {
        FoldState::Expanded => {
            push_styled_cells(lines, cells_for_text(summary, summary_style), width);
            if !output.is_empty() {
                if ansi {
                    push_ansi(lines, output, width);
                } else {
                    push_plain(lines, output, Style::default(), width);
                }
            }
        }
        FoldState::Half | FoldState::Collapsed => {
            let source = if ansi {
                strip_ansi(&element.body)
            } else {
                element.body.clone()
            };
            let max_lines = if fold == FoldState::Half {
                PREVIEW_LINES
            } else {
                1
            };
            let preview = content::preview(&source, PreviewEnd::Head, max_lines, PREVIEW_CHARS);
            push_plain(lines, &preview, dim_style(), width);
        }
    }
}

/// Appends attachment names below an element.
fn push_attachments(lines: &mut Vec<Line<'static>>, element: &Element, width: usize) {
    for attachment in &element.attachments {
        let kind = if attachment.is_image() {
            "image"
        } else {
            "file"
        };
        let text = format!("    [{}] {}", kind, attachment.name);
        push_styled_cells(lines, cells_for_text(&text, dim_style()), width);
    }
}

/// Appends a plain text body with one style.
fn push_plain(lines: &mut Vec<Line<'static>>, text: &str, style: Style, width: usize) {
    for raw in text.split('\n') {
        let cells = cells_for_text(raw, style);
        push_styled_cells(lines, cells, width);
    }
}

/// Parses Markdown lines and wraps them at `width`.
fn push_markdown(lines: &mut Vec<Line<'static>>, body: &str, width: usize) {
    let mut in_code = false;
    for raw in body.split('\n') {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            let cells = cells_for_text(raw, code_block_style());
            push_styled_cells(lines, cells, width);
            continue;
        }
        let cells = markdown_cells(raw);
        push_styled_cells(lines, cells, width);
    }
}

/// Builds styled cells for one Markdown line without inline emphasis.
fn markdown_cells(line: &str) -> Vec<(char, Style)> {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('>') {
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        return cells_for_text(
            rest,
            Style::default()
                .add_modifier(Modifier::ITALIC)
                .fg(Color::DarkGray),
        );
    }
    if let Some(title) = heading(trimmed) {
        return cells_for_text(
            title,
            Style::default()
                .add_modifier(Modifier::BOLD)
                .fg(Color::Cyan),
        );
    }
    if let Some((marker, rest)) = list_marker(trimmed) {
        let indent = &line[..line.len() - trimmed.len()];
        let mut cells: Vec<(char, Style)> =
            indent.chars().map(|ch| (ch, Style::default())).collect();
        cells.extend(cells_for_text(marker, list_style()));
        cells.push((' ', list_style()));
        cells.extend(inline_cells(rest, Style::default()));
        return cells;
    }
    inline_cells(line, Style::default())
}

/// Splits a Markdown heading into its text after the marker.
fn heading(line: &str) -> Option<&str> {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = line.get(hashes..)?;
    rest.strip_prefix(' ')
}

/// Splits a list marker from the rest of the line.
fn list_marker(line: &str) -> Option<(&str, &str)> {
    let first = *line.as_bytes().first()?;
    if matches!(first, b'-' | b'*' | b'+') {
        let rest = line.get(1..)?;
        if let Some(rest) = rest.strip_prefix(' ') {
            return Some((line.get(..1)?, rest));
        }
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let marker = line.get(..=digits)?;
        let rest = line.get(digits..)?;
        if let Some(rest) = rest.strip_prefix(". ") {
            return Some((marker, rest));
        }
    }
    None
}

/// Applies inline code styling between backtick pairs.
fn inline_cells(text: &str, base: Style) -> Vec<(char, Style)> {
    let mut cells = Vec::new();
    let mut in_code = false;
    for ch in text.chars() {
        if ch == '`' {
            in_code = !in_code;
            continue;
        }
        let style = if in_code {
            base.fg(Color::Yellow)
        } else {
            base
        };
        cells.push((ch, style));
    }
    cells
}

/// Converts plain text into styled cells, expanding tabs.
fn cells_for_text(text: &str, style: Style) -> Vec<(char, Style)> {
    let mut cells = Vec::new();
    for ch in text.chars() {
        if ch == '\t' {
            for _ in 0..4 {
                cells.push((' ', style));
            }
        } else if ch != '\r' {
            cells.push((ch, style));
        }
    }
    cells
}

/// Wraps cells at display width and appends styled lines.
fn push_styled_cells(lines: &mut Vec<Line<'static>>, cells: Vec<(char, Style)>, width: usize) {
    let width = width.max(1);
    if cells.is_empty() {
        lines.push(Line::default());
        return;
    }
    let mut current: Vec<(char, Style)> = Vec::new();
    let mut current_width = 0;
    for (ch, style) in cells {
        let char_width = ch.width().unwrap_or(0);
        if current_width > 0 && current_width + char_width > width {
            lines.push(line_from_cells(std::mem::take(&mut current)));
            current_width = 0;
        }
        current.push((ch, style));
        current_width += char_width;
        if current_width >= width {
            lines.push(line_from_cells(std::mem::take(&mut current)));
            current_width = 0;
        }
    }
    if !current.is_empty() {
        lines.push(line_from_cells(current));
    }
}

/// Builds one line from styled cells, merging adjacent equal styles.
fn line_from_cells(cells: Vec<(char, Style)>) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (ch, style) in cells {
        if let Some(last) = spans.last_mut()
            && last.style == style
        {
            let mut content = last.content.to_string();
            content.push(ch);
            last.content = content.into();
        } else {
            spans.push(Span::styled(ch.to_string(), style));
        }
    }
    Line::from(spans)
}

/// Appends ANSI-styled text by parsing spans and wrapping each logical line.
fn push_ansi(lines: &mut Vec<Line<'static>>, text: &str, width: usize) {
    let mut logical: Vec<(char, Style)> = Vec::new();
    for span in parse_ansi(text) {
        let style = ansi_style(&span);
        for ch in span.text.chars() {
            if ch == '\n' {
                push_styled_cells(lines, std::mem::take(&mut logical), width);
            } else if ch != '\r' {
                logical.push((ch, style));
            }
        }
    }
    push_styled_cells(lines, logical, width);
}

/// Converts one parsed ANSI span into a terminal style.
fn ansi_style(span: &rin_core::AnsiSpan) -> Style {
    let mut style = Style::default();
    if let Some(foreground) = span.foreground {
        style = style.fg(ansi_color(foreground));
    }
    if let Some(background) = span.background {
        style = style.bg(ansi_color(background));
    }
    let attributes = span.attributes;
    if attributes.contains(AnsiAttributes::BOLD) {
        style = style.add_modifier(Modifier::BOLD);
    }
    if attributes.contains(AnsiAttributes::DIM) {
        style = style.add_modifier(Modifier::DIM);
    }
    if attributes.contains(AnsiAttributes::ITALIC) {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if attributes.contains(AnsiAttributes::UNDERLINE) {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    style
}

/// Converts an ANSI color into a ratatui color.
const fn ansi_color(color: AnsiColor) -> Color {
    match color {
        AnsiColor::Named(index) | AnsiColor::Indexed(index) => Color::Indexed(index),
        AnsiColor::Rgb(red, green, blue) => Color::Rgb(red, green, blue),
    }
}

/// Returns the header style for an element kind.
fn kind_style(kind: ElementKind) -> Style {
    let color = match kind {
        ElementKind::System
        | ElementKind::Skills
        | ElementKind::Mcp
        | ElementKind::Hint
        | ElementKind::ToolCall => Color::Yellow,
        ElementKind::User => Color::Cyan,
        ElementKind::Assistant | ElementKind::Answer => Color::Green,
        ElementKind::Thinking => Color::DarkGray,
        ElementKind::ToolResult | ElementKind::Question => Color::Magenta,
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

/// Returns the style used for folded previews and secondary text.
const fn dim_style() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

/// Returns the style used for list markers.
const fn list_style() -> Style {
    Style::new().fg(Color::Cyan)
}

/// Returns the style used for fenced code lines.
const fn code_block_style() -> Style {
    Style::new().fg(Color::Green)
}

/// Returns the style used for question titles.
const fn question_style() -> Style {
    Style::new().add_modifier(Modifier::BOLD).fg(Color::Magenta)
}

/// Truncates one display line with an ASCII marker when it exceeds `width`.
fn truncate_display(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    if width <= 3 {
        return text.chars().take(width).collect();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let char_width = ch.width().unwrap_or(0);
        if used + char_width > width - 3 {
            break;
        }
        out.push(ch);
        used += char_width;
    }
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::{FoldState, RenderedTranscript, default_fold, render_transcript, truncate_display};
    use ratatui::style::Color;
    use ratatui::text::Line;
    use rin_core::{Element, ElementKind, Session, tool_result_body};
    use std::collections::HashMap;

    fn plain(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect()
    }

    fn one_line_text(rendered: &RenderedTranscript) -> String {
        plain(&rendered.lines).join("\n")
    }

    #[test]
    fn cycles_fold_states_in_order() {
        assert_eq!(FoldState::Half.next(), FoldState::Collapsed);
        assert_eq!(FoldState::Collapsed.next(), FoldState::Expanded);
        assert_eq!(FoldState::Expanded.next(), FoldState::Half);
        assert_eq!(FoldState::Expanded.name(), "expanded");
    }

    #[test]
    fn defaults_fold_by_element_kind() {
        assert_eq!(
            default_fold(&Element::new(ElementKind::User, None, "hi")),
            FoldState::Expanded
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::Assistant, None, "reply")),
            FoldState::Expanded
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::Thinking, None, "think")),
            FoldState::Half
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::System, None, "x")),
            FoldState::Collapsed
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::ToolCall, None, "terminal ls")),
            FoldState::Expanded
        );
        assert_eq!(
            default_fold(&Element::new(ElementKind::ToolResult, None, "ok\nFINE")),
            FoldState::Collapsed
        );
    }

    #[test]
    fn wraps_markdown_and_cjk_to_width() {
        let mut session = Session::default();
        session.push(ElementKind::User, None, "你好世界");
        let rendered = render_transcript(&session, &HashMap::new(), None, 4);
        let lines = plain(&rendered.lines);
        assert!(
            lines
                .iter()
                .all(|line| unicode_width::UnicodeWidthStr::width(line.as_str()) <= 4)
        );
        assert!(lines.join("").contains("你好世界"));
    }

    #[test]
    fn renders_headers_previews_and_attachments() {
        let mut session = Session::default();
        session.push(ElementKind::User, None, "hello world");
        let rendered = render_transcript(&session, &HashMap::new(), Some(0), 80);
        assert!(one_line_text(&rendered).contains("> [-] #0 User"));
        assert!(one_line_text(&rendered).contains("hello world"));
        let mut element = Element::new(ElementKind::Assistant, None, "reply");
        element.attachments.push(rin_core::Attachment {
            id: String::new(),
            kind: rin_core::AttachmentKind::Image,
            name: "image.png".to_string(),
            path: "/tmp/image.png".to_string(),
            media_type: Some("image/png".to_string()),
        });
        session.elements.push(element);
        let rendered = render_transcript(&session, &HashMap::new(), None, 80);
        assert!(one_line_text(&rendered).contains("[image] image.png"));
    }

    #[test]
    fn renders_ansi_tool_output_with_styles() {
        let mut session = Session::default();
        session.elements.push(Element::new(
            ElementKind::ToolResult,
            None,
            tool_result_body("terminal ok", "\x1b[31mred\x1b[0m"),
        ));
        let mut folds = HashMap::new();
        folds.insert(0, FoldState::Expanded);
        let rendered = render_transcript(&session, &folds, None, 80);
        let has_red = rendered
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .any(|span| span.content.contains("red") && span.style.fg == Some(Color::Indexed(1)));
        assert!(has_red);
    }

    #[test]
    fn truncates_headers_without_splitting_wide_characters() {
        assert_eq!(truncate_display("abcdef", 6), "abcdef");
        assert_eq!(truncate_display("abcdef", 5), "ab...");
        assert_eq!(truncate_display("你好世界", 5), "你...");
    }
}
