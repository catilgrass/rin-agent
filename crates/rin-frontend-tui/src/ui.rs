//! Terminal drawing and terminal lifecycle management.
//!
//! Layout is recomputed each frame from local state only. The backend event
//! loop stays in `app`; this module owns the alternate screen and the widgets
//! drawn on it.

use std::io::{self, Stdout};
use std::ops::Range;

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::{Hide, Show};
use ratatui::crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::{Frame, Terminal};
use rin_core::{InputLock, Permission};
use unicode_width::UnicodeWidthChar;

use crate::app::App;
use crate::content::{self, QueueTokenKind};
use crate::slash::SlashMenu;
use crate::transcript;
use crate::ui_overlay;

/// Visible input lines before the editor scrolls internally.
const INPUT_ROWS_MAX: usize = 8;
/// Spinner frames kept ASCII for predictable terminal width.
const SPINNER_FRAMES: [&str; 4] = ["|", "/", "-", "\\"];

/// Alternate-screen terminal wrapper that restores the shell on drop or error.
pub struct Screen {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl Screen {
    /// Enters raw mode, alternate screen and bracketed paste, then builds a terminal.
    ///
    /// # Errors
    ///
    /// Returns a message when the terminal mode cannot be changed or the
    /// backend cannot be initialized.
    pub fn enter() -> Result<Self, String> {
        enable_raw_mode().map_err(|error| format!("cannot enable raw mode: {error}"))?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, EnableBracketedPaste, Hide) {
            let _ = restore_terminal();
            return Err(format!("cannot enter alternate screen: {error}"));
        }
        let backend = CrosstermBackend::new(io::stdout());
        match Terminal::new(backend) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(error) => {
                let _ = restore_terminal();
                Err(format!("cannot initialize terminal: {error}"))
            }
        }
    }

    /// Draws one full frame from the current app state.
    ///
    /// # Errors
    ///
    /// Returns a message when writing to the terminal fails.
    pub fn draw(&mut self, app: &mut App) -> Result<(), String> {
        self.terminal
            .draw(|frame| draw(frame, app))
            .map_err(|error| format!("cannot draw terminal frame: {error}"))?;
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = restore_terminal();
    }
}

/// Restores raw mode, alternate screen, paste reporting and the cursor.
fn restore_terminal() -> io::Result<()> {
    let _ = disable_raw_mode();
    execute!(
        io::stdout(),
        LeaveAlternateScreen,
        DisableBracketedPaste,
        Show
    )
}

/// Draws the header, transcript, status bars, input box and footer.
fn draw(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    app.last_width = usize::from(area.width);
    if area.width == 0 || area.height == 0 {
        return;
    }
    let inner_width = usize::from(area.width.saturating_sub(2)).max(1);
    let input_layout = layout_input(&app.input.value(), app.input.cursor(), inner_width);
    let input_height = u16::try_from(
        input_layout
            .rows
            .len()
            .clamp(1, INPUT_ROWS_MAX)
            .saturating_add(2),
    )
    .unwrap_or(u16::MAX);
    let slash_menu = app.slash_menu();
    let slash_height = slash_menu.as_ref().map_or(0, |menu| {
        u16::try_from(menu.candidates.len().min(6)).unwrap_or(6) + 2
    });

    let mut error_lines = Vec::new();
    if let Some(error) = app.error_text() {
        error_lines.push(Line::from(Span::styled(
            format!("Error: {error}"),
            Style::default().fg(Color::Red),
        )));
    }
    if let Some(connection) = app.connection_error.clone() {
        error_lines.push(Line::from(Span::styled(
            format!("Connection: {connection}"),
            Style::default().fg(Color::Yellow),
        )));
    }
    let has_attachments = !app.pending_attachments.is_empty();

    let mut constraints = vec![Constraint::Length(1), Constraint::Min(1)];
    if !error_lines.is_empty() {
        let height = u16::try_from(error_lines.len()).unwrap_or(u16::MAX);
        constraints.push(Constraint::Length(height));
    }
    if has_attachments {
        constraints.push(Constraint::Length(1));
    }
    if slash_height > 0 {
        constraints.push(Constraint::Length(slash_height));
    }
    constraints.push(Constraint::Length(input_height));
    constraints.push(Constraint::Length(1));
    let chunks = Layout::vertical(constraints).split(area);
    let mut cursor = 0;
    let header = chunks[cursor];
    cursor += 1;
    let transcript_rect = chunks[cursor];
    cursor += 1;
    let error_rect = if error_lines.is_empty() {
        None
    } else {
        let rect = chunks[cursor];
        cursor += 1;
        Some(rect)
    };
    let attachment_rect = if has_attachments {
        let rect = chunks[cursor];
        cursor += 1;
        Some(rect)
    } else {
        None
    };
    let slash_rect = if slash_menu.is_some() {
        let rect = chunks[cursor];
        cursor += 1;
        Some(rect)
    } else {
        None
    };
    let input_rect = chunks[cursor];
    cursor += 1;
    let footer_rect = chunks[cursor];

    draw_header(frame, header, app);
    draw_transcript(frame, transcript_rect, app);
    if let Some(rect) = error_rect {
        frame.render_widget(Paragraph::new(error_lines), rect);
    }
    if let Some(rect) = attachment_rect {
        draw_attachments(frame, rect, app);
    }
    if let (Some(rect), Some(menu)) = (slash_rect, slash_menu.as_ref()) {
        draw_slash_menu(frame, rect, menu);
    }
    let focused = app.main_input_focused();
    draw_input(frame, input_rect, app, &input_layout, focused);
    draw_footer(frame, footer_rect);
    ui_overlay::draw(frame, area, app);
}

/// Draws the one-line session summary header.
fn draw_header(frame: &mut Frame<'_>, rect: Rect, app: &App) {
    let title_style = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let label_style = Style::default().fg(Color::DarkGray);
    let spans = vec![
        Span::styled(format!("Rin: {}", app.session_title()), title_style),
        Span::raw("  "),
        Span::styled("Model: ", label_style),
        Span::raw(app.model_label()),
        Span::raw(format!(" ({})", app.selection.effort.name())),
        Span::raw("  "),
        Span::styled("Permission: ", label_style),
        Span::raw(permission_label(app.session.front.permission)),
        Span::raw("  "),
        Span::styled("Lock: ", label_style),
        Span::raw(input_lock_label(app.session.front.input_lock)),
        Span::raw("  "),
        Span::styled("Context: ", label_style),
        Span::raw(format!("{}%", app.usage.percent)),
    ];
    let line = Line::from(spans);
    frame.render_widget(Paragraph::new(line).style(Style::default()), rect);
}

/// Draws the scrollable transcript with the input boxes' available width.
fn draw_transcript(frame: &mut Frame<'_>, rect: Rect, app: &mut App) {
    let width = usize::from(rect.width);
    let view_height = usize::from(rect.height);
    app.viewport_height = view_height;
    if rect.height == 0 {
        return;
    }
    let rendered =
        transcript::render_transcript(&app.session, &app.folds, app.selected_element, width);
    let total = rendered.lines.len();
    let max_scroll = total.saturating_sub(view_height);
    app.max_scroll = max_scroll;
    if app.scroll_from_bottom > max_scroll {
        app.scroll_from_bottom = max_scroll;
    }
    let offset = max_scroll.saturating_sub(app.scroll_from_bottom);
    let lines: Vec<Line<'static>> = if rendered.lines.is_empty() {
        vec![Line::from(Span::styled(
            "No context elements yet.",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        rendered
            .lines
            .into_iter()
            .skip(offset)
            .take(view_height)
            .collect()
    };
    frame.render_widget(Paragraph::new(lines), rect);
}

/// Draws the pending attachment chips on one clipped line.
fn draw_attachments(frame: &mut Frame<'_>, rect: Rect, app: &App) {
    let mut spans = vec![Span::styled(
        "Attachments: ",
        Style::default().fg(Color::DarkGray),
    )];
    for (index, attachment) in app.pending_attachments.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(", "));
        }
        let kind = if attachment.is_image() {
            "image"
        } else {
            "file"
        };
        spans.push(Span::styled(
            format!("[{}] {}", kind, attachment.name),
            Style::default().fg(Color::Yellow),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), rect);
}

/// Draws the slash completion popup above the input box.
fn draw_slash_menu(frame: &mut Frame<'_>, rect: Rect, menu: &SlashMenu) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Line::from(Span::styled(
            " Commands ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let visible = usize::from(inner.height).max(1);
    let start = if menu.selected >= visible {
        menu.selected + 1 - visible
    } else {
        0
    };
    let lines: Vec<Line<'static>> = menu
        .candidates
        .iter()
        .enumerate()
        .skip(start)
        .take(visible)
        .map(|(index, candidate)| {
            let selected = index == menu.selected;
            let label_style = if selected {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            };
            Line::from(vec![
                Span::styled(candidate.label.clone(), label_style),
                Span::raw("  "),
                Span::styled(
                    candidate.detail.clone(),
                    Style::default().fg(Color::DarkGray),
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Draws the bordered input box, its status title and cursor.
fn draw_input(frame: &mut Frame<'_>, rect: Rect, app: &App, layout: &InputLayout, focused: bool) {
    if rect.height < 3 || rect.width < 3 {
        return;
    }
    let status = app.status_message();
    let border_color = if status.is_some() {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let title = map_title(status.as_deref(), app);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .title(Line::from(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(border_color)
                .add_modifier(Modifier::BOLD),
        )));
    let inner_width = usize::from(rect.width.saturating_sub(2)).max(1);
    let visible_rows = usize::from(rect.height.saturating_sub(2)).max(1);
    let scroll = layout
        .cursor_row
        .saturating_sub(visible_rows.saturating_sub(1));
    let text = app.input.value();
    let tokens = token_char_ranges(&text);
    let lines: Vec<Line<'static>> = if app.input.is_empty() {
        vec![Line::from(Span::styled(
            "Messages...",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        layout
            .rows
            .iter()
            .skip(scroll)
            .take(visible_rows)
            .map(|row| styled_input_row(row, &tokens))
            .collect()
    };
    let paragraph = Paragraph::new(lines).block(block);
    frame.render_widget(paragraph, rect);
    if !focused {
        return;
    }
    let row = layout
        .cursor_row
        .saturating_sub(scroll)
        .min(visible_rows - 1);
    let col = layout.cursor_col.min(inner_width);
    let cursor_x = rect
        .x
        .saturating_add(1)
        .saturating_add(u16::try_from(col).unwrap_or(u16::MAX));
    let cursor_y = rect
        .y
        .saturating_add(1)
        .saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
    let max_x = rect.x.saturating_add(rect.width.saturating_sub(1));
    let max_y = rect.y.saturating_add(rect.height.saturating_sub(1));
    frame.set_cursor_position((cursor_x.min(max_x), cursor_y.min(max_y)));
}

/// Converts queue control tokens into character ranges with highlight styles.
fn token_char_ranges(text: &str) -> Vec<(Range<usize>, Style)> {
    content::queue_tokens(text)
        .into_iter()
        .map(|token| {
            let start = text
                .get(..token.range.start)
                .map_or(0, |prefix| prefix.chars().count());
            let end = text
                .get(..token.range.end)
                .map_or(start, |prefix| prefix.chars().count());
            let style = match token.kind {
                QueueTokenKind::Breakpoint => Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
                QueueTokenKind::Keep => Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            };
            (start..end, style)
        })
        .collect()
}

/// Builds one input line with queue token highlighting.
fn styled_input_row(row: &InputRow, tokens: &[(Range<usize>, Style)]) -> Line<'static> {
    if row.cells.is_empty() {
        return Line::default();
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut current_style = Style::default();
    let mut buffer = String::new();
    for (ch, source) in &row.cells {
        let style = tokens
            .iter()
            .find(|(range, _)| range.contains(source))
            .map_or_else(Style::default, |(_, style)| *style);
        if style != current_style && !buffer.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut buffer), current_style));
        }
        current_style = style;
        buffer.push(*ch);
    }
    if !buffer.is_empty() {
        spans.push(Span::styled(buffer, current_style));
    }
    Line::from(spans)
}

/// Builds the border title with an animated spinner prefix when active.
fn map_title(status: Option<&str>, app: &App) -> String {
    let Some(message) = status else {
        return "Message".to_string();
    };
    let frame = usize::try_from(app.started.elapsed().as_millis() / 100).unwrap_or(0)
        % SPINNER_FRAMES.len();
    format!("{} {message}", SPINNER_FRAMES[frame])
}

/// Draws key hints along the bottom edge.
fn draw_footer(frame: &mut Frame<'_>, rect: Rect) {
    let line = Line::from(Span::styled(
        "Enter send  Ctrl+S sessions  Ctrl+L models  Ctrl+P permissions  Ctrl+U usage  Ctrl+I index  Ctrl+A attachments  F1 help  Ctrl+Q quit",
        Style::default().fg(Color::DarkGray),
    ));
    frame.render_widget(Paragraph::new(line), rect);
}

/// Returns the permission label matching the rest of the interface.
const fn permission_label(permission: Permission) -> &'static str {
    match permission {
        Permission::Chat => "Chat",
        Permission::ReadOnly => "ReadOnly",
        Permission::AskAll => "Ask All",
        Permission::AskTerminal => "Ask Terminal",
        Permission::Allow => "Allow",
    }
}

/// Returns the input lock label matching the rest of the interface.
const fn input_lock_label(lock: InputLock) -> &'static str {
    match lock {
        InputLock::Open => "Open",
        InputLock::HalfOpen => "HalfOpen",
        InputLock::Closed => "Closed",
    }
}

/// One wrapped input row with each display cell's source character index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputRow {
    pub cells: Vec<(char, usize)>,
}

impl InputRow {
    /// Returns the row text without source indices.
    #[must_use]
    pub fn text(&self) -> String {
        self.cells.iter().map(|(ch, _)| *ch).collect()
    }
}

/// Wrapped input rows and cursor position used for drawing.
#[derive(Debug)]
pub struct InputLayout {
    /// Visual rows after wrapping.
    pub rows: Vec<InputRow>,
    /// Cursor row in `rows`.
    pub cursor_row: usize,
    /// Cursor display column in the cursor row.
    pub cursor_col: usize,
}

/// Wraps input text by display width and maps the character cursor to a cell.
pub fn layout_input(text: &str, cursor: usize, width: usize) -> InputLayout {
    let line_width = width.max(1);
    let chars: Vec<char> = text.chars().collect();
    let mut rows: Vec<InputRow> = Vec::new();
    let mut current: Vec<(char, usize)> = Vec::new();
    let mut current_width = 0usize;
    let mut positions: Vec<(usize, usize)> = Vec::with_capacity(chars.len() + 1);
    positions.push((0, 0));
    for (index, ch) in chars.iter().copied().enumerate() {
        if ch == '\n' {
            rows.push(InputRow {
                cells: std::mem::take(&mut current),
            });
            positions.push((rows.len(), 0));
            current_width = 0;
            continue;
        }
        if ch == '\t' {
            if current_width > 0 && current_width + 4 > line_width {
                rows.push(InputRow {
                    cells: std::mem::take(&mut current),
                });
                positions[index] = (rows.len(), 0);
                current_width = 0;
            }
            for _ in 0..4 {
                current.push((' ', index));
            }
            current_width += 4;
            positions.push((rows.len(), current_width));
            continue;
        }
        let char_width = ch.width().unwrap_or(0);
        if current_width > 0 && current_width + char_width > line_width {
            rows.push(InputRow {
                cells: std::mem::take(&mut current),
            });
            positions[index] = (rows.len(), 0);
            current_width = 0;
        }
        current.push((ch, index));
        current_width += char_width;
        positions.push((rows.len(), current_width));
    }
    rows.push(InputRow { cells: current });
    let cursor = cursor.min(chars.len());
    let (cursor_row, cursor_col) = positions.get(cursor).copied().unwrap_or((0, 0));
    InputLayout {
        rows,
        cursor_row,
        cursor_col,
    }
}

#[cfg(test)]
mod tests {
    use super::{InputLayout, InputRow, layout_input};

    fn texts(layout: &InputLayout) -> Vec<String> {
        layout.rows.iter().map(InputRow::text).collect()
    }

    #[test]
    fn wraps_input_and_places_cursor_after_wrap() {
        let layout = layout_input("abcdef", 5, 4);
        assert_eq!(texts(&layout), vec!["abcd", "ef"]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 1));
        let before = layout_input("abcdef", 4, 4);
        assert_eq!((before.cursor_row, before.cursor_col), (1, 0));
    }

    #[test]
    fn lays_out_newlines_and_tabs() {
        let layout = layout_input("a\nb", 2, 10);
        assert_eq!(texts(&layout), vec!["a", "b"]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 0));
        let tabbed = layout_input("a\tb", 3, 10);
        assert_eq!(texts(&tabbed), vec!["a    b"]);
        assert_eq!((tabbed.cursor_row, tabbed.cursor_col), (0, 6));
    }
}
