//! Modal dialogs drawn above the main transcript and input.
//!
//! Each modal clears its own rectangle so the transcript remains readable
//! around it and a narrow terminal clips content instead of panicking.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, AttachmentsState, ElementEditState, Overlay};
use crate::content::QuestionOption;
use crate::input::TextInput;
use crate::question::{QuestionRow, QuestionState};
use crate::ui::{InputRow, layout_input};
use crate::ui_extras;
use crate::ui_sessions;

/// Draws the highest-priority modal or overlay over the main interface.
pub fn draw(frame: &mut Frame<'_>, area: Rect, app: &App) {
    if let Some(confirm) = app.runtime.pending_confirm.as_ref() {
        draw_confirm(frame, area, app, confirm);
        return;
    }
    match &app.overlay {
        Overlay::Question(state) => draw_question(frame, area, state),
        Overlay::ElementEditor(state) => draw_editor(frame, area, state),
        Overlay::Attachments(state) => draw_attachments(frame, area, state, app),
        Overlay::DeleteElement(index) => draw_delete(frame, area, *index),
        Overlay::Sessions(state) => ui_sessions::draw_sessions(frame, area, state, app),
        Overlay::Picker(state) => ui_sessions::draw_picker(frame, area, state),
        Overlay::Models(state) => ui_extras::draw_models(frame, area, state, app),
        Overlay::Permissions(state) => ui_extras::draw_permissions(frame, area, state, app),
        Overlay::Usage => ui_extras::draw_usage(frame, area, app),
        Overlay::Index(state) => ui_extras::draw_index(frame, area, state, app),
        Overlay::Help(state) => ui_extras::draw_help(frame, area, state),
        Overlay::Confirm | Overlay::None => {}
    }
}

/// Returns a centered rectangle capped to the terminal bounds.
pub fn centered(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let width = max_width.min(area.width);
    let height = max_height.min(area.height);
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

/// Draws a bordered modal block and returns its inner area.
pub fn modal_block(frame: &mut Frame<'_>, rect: Rect, title: &str, color: Color) -> Rect {
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(color))
        .title(Line::from(Span::styled(
            format!(" {title} "),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    inner
}

/// Draws the backend confirmation modal.
fn draw_confirm(frame: &mut Frame<'_>, area: Rect, app: &App, confirm: &rin_core::ConfirmView) {
    let width = area.width.saturating_sub(4).clamp(1, 72);
    let height = area.height.saturating_sub(2).clamp(4, 12);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Confirm", Color::Yellow);
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            confirm.title.clone(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))),
        chunks[0],
    );
    frame.render_widget(
        Paragraph::new(confirm.detail.clone()).wrap(Wrap { trim: false }),
        chunks[1],
    );
    let footer = if app.confirm_replied == Some(confirm.id) {
        "Reply sent. Waiting for backend..."
    } else {
        "y or Enter allow  n or Esc deny"
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            footer,
            Style::default().fg(Color::DarkGray),
        ))),
        chunks[2],
    );
}

/// Draws the local element deletion confirmation modal.
fn draw_delete(frame: &mut Frame<'_>, area: Rect, index: usize) {
    let width = area.width.saturating_sub(4).clamp(1, 64);
    let height = area.height.saturating_sub(2).clamp(4, 8);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, &format!("Delete element #{index}"), Color::Red);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    frame.render_widget(
        Paragraph::new("Delete this context element? This cannot be undone.")
            .wrap(Wrap { trim: false }),
        chunks[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "y or Enter delete  n or Esc cancel",
            Style::default().fg(Color::DarkGray),
        ))),
        chunks[1],
    );
}

/// Draws the blocking question modal and cursor while editing an Other field.
fn draw_question(frame: &mut Frame<'_>, area: Rect, state: &QuestionState) {
    let width = area.width.saturating_sub(4).clamp(1, 88);
    let height = area.height.saturating_sub(2).clamp(6, 24);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 5 {
        return;
    }
    let inner = modal_block(frame, rect, "Question", Color::Magenta);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let body = chunks[0];
    let view_height = usize::from(body.height).max(1);
    let built = build_question_lines(state);
    let editing = state.editing_other();
    let scroll = built
        .selected_line
        .saturating_sub(view_height.saturating_sub(1));
    let visible: Vec<Line<'static>> = built
        .lines
        .into_iter()
        .skip(scroll)
        .take(view_height)
        .collect();
    frame.render_widget(Paragraph::new(visible), body);
    if let Some(question_index) = editing
        && let Some(input) = state.other_input(question_index)
    {
        let input_layout = layout_input(
            &input.value(),
            input.cursor(),
            usize::from(body.width).max(1),
        );
        let row = built
            .selected_line
            .saturating_sub(scroll)
            .min(view_height.saturating_sub(1));
        let col = built
            .editing_prefix
            .saturating_add(input_layout.cursor_col)
            .min(usize::from(body.width.saturating_sub(1)));
        let x = body
            .x
            .saturating_add(u16::try_from(col).unwrap_or(u16::MAX));
        let y = body
            .y
            .saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
        let max_x = body.x.saturating_add(body.width.saturating_sub(1));
        let max_y = body.y.saturating_add(body.height.saturating_sub(1));
        frame.set_cursor_position((x.min(max_x), y.min(max_y)));
    }
    let footer = if editing.is_some() {
        "Enter finish edit  Esc cancel edit  Ctrl+S submit  Ctrl+C stop"
    } else {
        "Up, Down move  Space or Enter select  Enter edit Other  Ctrl+S submit  Ctrl+C stop"
    };
    footer_line(frame, chunks[1], footer);
}

/// Precomputed lines and cursor metadata for the question modal.
struct QuestionLines {
    lines: Vec<Line<'static>>,
    selected_line: usize,
    editing_prefix: usize,
}

/// Builds all question modal rows and tracks the selected and editing rows.
fn build_question_lines(state: &QuestionState) -> QuestionLines {
    let current = state.current_row();
    let editing = state.editing_other();
    let mut built = QuestionLines {
        lines: Vec::new(),
        selected_line: 0,
        editing_prefix: 0,
    };
    if state.questions().is_empty() {
        for raw in state.raw_body().lines() {
            built.lines.push(Line::from(raw.to_string()));
        }
        built.lines.push(Line::from(Span::styled(
            "No structured question options.",
            Style::default().fg(Color::DarkGray),
        )));
        return built;
    }
    for (question_index, question) in state.questions().iter().enumerate() {
        let multiple = if question.multiple { " (multiple)" } else { "" };
        built.lines.push(Line::from(Span::styled(
            format!(
                "Question {}: {}{multiple}",
                question_index + 1,
                question.title
            ),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        )));
        for (option_index, option) in question.options.iter().enumerate() {
            let (line, is_cursor) =
                option_line(state, current, question_index, option_index, option);
            if is_cursor {
                built.selected_line = built.lines.len();
            }
            built.lines.push(line);
        }
        if question.other.is_some() {
            let (line, is_cursor, prefix) = other_line(state, current, editing, question_index);
            if is_cursor {
                built.selected_line = built.lines.len();
            }
            if prefix > 0 {
                built.editing_prefix = prefix;
            }
            built.lines.push(line);
        }
        if question_index + 1 < state.questions().len() {
            built.lines.push(Line::default());
        }
    }
    built
}

/// Builds one option row and reports whether it holds the cursor.
fn option_line(
    state: &QuestionState,
    current: Option<QuestionRow>,
    question_index: usize,
    option_index: usize,
    option: &QuestionOption,
) -> (Line<'static>, bool) {
    let is_cursor = current
        == Some(QuestionRow::Option {
            question: question_index,
            option: option_index,
        });
    let check = if state.is_selected(question_index, option_index) {
        "[x]"
    } else {
        "[ ]"
    };
    let recommended = if option.recommended {
        " (recommended)"
    } else {
        ""
    };
    let prefix = if is_cursor { "> " } else { "  " };
    let text = format!("{prefix}{check} {}{recommended}", option.text);
    let style = if is_cursor {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::default()
    };
    (Line::from(Span::styled(text, style)), is_cursor)
}

/// Builds one Other row, returning whether it is selected and its editing indent.
fn other_line(
    state: &QuestionState,
    current: Option<QuestionRow>,
    editing: Option<usize>,
    question_index: usize,
) -> (Line<'static>, bool, usize) {
    let is_cursor = current
        == Some(QuestionRow::Other {
            question: question_index,
        });
    let is_editing = editing == Some(question_index);
    let value = state
        .other_input(question_index)
        .map_or_else(String::new, TextInput::value);
    let prefix = if is_cursor { "> " } else { "  " };
    let label = if is_editing {
        "Other (editing): "
    } else {
        "Other: "
    };
    let editing_prefix = if is_editing {
        prefix.width() + label.width()
    } else {
        0
    };
    let style = if is_cursor {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::default()
    };
    (
        Line::from(Span::styled(format!("{prefix}{label}{value}"), style)),
        is_cursor,
        editing_prefix,
    )
}

/// Draws the multiline element editor modal.
fn draw_editor(frame: &mut Frame<'_>, area: Rect, state: &ElementEditState) {
    let width = area.width.saturating_sub(4).clamp(1, 88);
    let height = area.height.saturating_sub(2).clamp(6, 24);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 5 {
        return;
    }
    let inner = modal_block(
        frame,
        rect,
        &format!("Edit element #{}", state.index),
        Color::Cyan,
    );
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let body = chunks[0];
    let input_layout = layout_input(
        &state.input.value(),
        state.input.cursor(),
        usize::from(body.width).max(1),
    );
    let visible_rows = usize::from(body.height).max(1);
    let scroll = input_layout
        .cursor_row
        .saturating_sub(visible_rows.saturating_sub(1));
    let lines: Vec<Line<'static>> = input_layout
        .rows
        .iter()
        .skip(scroll)
        .take(visible_rows)
        .map(input_row_line)
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
    let row = input_layout
        .cursor_row
        .saturating_sub(scroll)
        .min(visible_rows.saturating_sub(1));
    let col = input_layout
        .cursor_col
        .min(usize::from(body.width.saturating_sub(1)));
    let x = body
        .x
        .saturating_add(u16::try_from(col).unwrap_or(u16::MAX));
    let y = body
        .y
        .saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
    let max_x = body.x.saturating_add(body.width.saturating_sub(1));
    let max_y = body.y.saturating_add(body.height.saturating_sub(1));
    frame.set_cursor_position((x.min(max_x), y.min(max_y)));
    footer_line(frame, chunks[1], "Ctrl+S save  Esc cancel");
}

/// Draws the pending attachment list or its path form.
fn draw_attachments(frame: &mut Frame<'_>, area: Rect, state: &AttachmentsState, app: &App) {
    let width = area.width.saturating_sub(4).clamp(1, 72);
    let height = area.height.saturating_sub(2).clamp(5, 20);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Attachments", Color::Cyan);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let body = chunks[0];
    if let Some(form) = state.form.as_ref() {
        let input_layout =
            layout_input(&form.value(), form.cursor(), usize::from(body.width).max(1));
        let visible_rows = usize::from(body.height).max(1);
        let mut lines = vec![Line::from(Span::styled(
            "File path:",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))];
        let remaining = visible_rows.saturating_sub(1).max(1);
        lines.extend(input_layout.rows.iter().take(remaining).map(input_row_line));
        frame.render_widget(Paragraph::new(lines), body);
        let row = input_layout.cursor_row.min(remaining.saturating_sub(1));
        let col = input_layout
            .cursor_col
            .min(usize::from(body.width.saturating_sub(1)));
        let x = body
            .x
            .saturating_add(u16::try_from(col).unwrap_or(u16::MAX));
        let y = body
            .y
            .saturating_add(1)
            .saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
        let max_x = body.x.saturating_add(body.width.saturating_sub(1));
        let max_y = body.y.saturating_add(body.height.saturating_sub(1));
        frame.set_cursor_position((x.min(max_x), y.min(max_y)));
        footer_line(frame, chunks[1], "Enter attach  Esc cancel");
        return;
    }
    let view_height = usize::from(body.height).max(1);
    let lines: Vec<Line<'static>> = if app.pending_attachments.is_empty() {
        vec![Line::from(Span::styled(
            "No pending attachments.",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        app.pending_attachments
            .iter()
            .enumerate()
            .map(|(index, attachment)| {
                let selected = state.selected == Some(index);
                let prefix = if selected { "> " } else { "  " };
                let kind = if attachment.is_image() {
                    "image"
                } else {
                    "file"
                };
                let text = format!("{prefix}[{kind}] {}", attachment.name);
                let style = if selected {
                    Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
                } else {
                    Style::default()
                };
                Line::from(Span::styled(text, style))
            })
            .collect()
    };
    let selected = state.selected.unwrap_or(0);
    let scroll = selected.saturating_sub(view_height.saturating_sub(1));
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(view_height).collect();
    frame.render_widget(Paragraph::new(visible), body);
    footer_line(
        frame,
        chunks[1],
        "n or a attach  d or Enter remove  o open  Esc close",
    );
}

/// Renders one styled footer line.
pub fn footer_line(frame: &mut Frame<'_>, rect: Rect, text: &str) {
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            text.to_string(),
            Style::default().fg(Color::DarkGray),
        ))),
        rect,
    );
}

/// Converts one plain input row into a line.
pub fn input_row_line(row: &InputRow) -> Line<'static> {
    Line::from(row.text())
}
