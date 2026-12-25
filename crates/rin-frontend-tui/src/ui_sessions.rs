//! Drawing for the Sessions overlay and directory picker.
//!
//! Rows are rebuilt from the current backend view each frame, while selection
//! resolves through stable targets so refreshes keep the user's place.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use rin_core::McpStatus;

use crate::app::App;
use crate::picker::{PickerState, path_crumbs};
use crate::sessions::{SessionRow, SessionRowKind, SessionsForm, SessionsState};
use crate::ui::layout_input;
use crate::ui_overlay::{centered, footer_line, modal_block};

/// Draws the Sessions list and overlays any open form modal on top.
pub fn draw_sessions(frame: &mut Frame<'_>, area: Rect, state: &SessionsState, app: &App) {
    let width = area.width.saturating_sub(4).clamp(1, 96);
    let height = area.height.saturating_sub(2).clamp(6, 28);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Sessions", Color::Cyan);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let body = chunks[0];
    let rows = app.sessions_rows();
    let selected = state.selected_row(&rows).map(|(index, _)| index);
    let view_height = usize::from(body.height).max(1);
    let start = selected
        .map_or(0, |index| index.saturating_sub(view_height - 1))
        .min(rows.len().saturating_sub(view_height));
    let lines: Vec<Line<'static>> = rows
        .iter()
        .enumerate()
        .skip(start)
        .take(view_height)
        .map(|(index, row)| session_row_line(row, Some(index) == selected))
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
    let hint = session_footer_hint(selected.and_then(|index| rows.get(index)));
    footer_line(frame, chunks[1], hint);
    if let Some(form) = state.form.as_ref() {
        draw_sessions_form(frame, area, form);
    }
}

/// Renders one Sessions row with selection highlighting.
fn session_row_line(row: &SessionRow, selected: bool) -> Line<'static> {
    let marker = if selected { "> " } else { "  " };
    let selected_style = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
    match &row.kind {
        SessionRowKind::Header(title) => Line::from(Span::styled(
            title.to_string(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        SessionRowKind::Pinned { path, .. } | SessionRowKind::Project { path, .. } => {
            let style = if selected {
                selected_style
            } else {
                Style::default()
            };
            Line::from(Span::styled(format!("{marker}{path}"), style))
        }
        SessionRowKind::Mcp {
            name,
            status,
            internal,
        } => {
            let (dot, color, label) = match status {
                McpStatus::Connected => ("*", Color::Green, "connected"),
                McpStatus::Starting => ("~", Color::Yellow, "starting"),
                McpStatus::Stopped => ("o", Color::Red, "stopped"),
            };
            let suffix = if *internal { "built-in" } else { label };
            let name_style = if selected {
                selected_style
            } else {
                Style::default()
            };
            let dot_style = if selected {
                selected_style
            } else {
                Style::default().fg(color)
            };
            Line::from(vec![
                Span::styled(marker.to_string(), name_style),
                Span::styled(dot.to_string(), dot_style),
                Span::styled(format!(" {name} ({suffix})"), name_style),
            ])
        }
        SessionRowKind::Folder {
            name,
            depth,
            collapsed,
            ..
        } => {
            let indent = "  ".repeat(*depth);
            let fold = if *collapsed { "+" } else { "-" };
            let style = if selected {
                selected_style
            } else {
                Style::default()
            };
            Line::from(Span::styled(
                format!("{marker}{indent}{fold} {name}"),
                style,
            ))
        }
        SessionRowKind::Session {
            name,
            depth,
            current,
            checked,
            ..
        } => {
            let indent = "  ".repeat(*depth);
            let check = if *checked { "[x]" } else { "[ ]" };
            let current = if *current { " (current)" } else { "" };
            let style = if selected {
                selected_style
            } else {
                Style::default()
            };
            Line::from(Span::styled(
                format!("{marker}{indent}{check} {name}{current}"),
                style,
            ))
        }
    }
}

/// Returns the bottom key hint for the selected row kind.
fn session_footer_hint(row: Option<&SessionRow>) -> &'static str {
    match row.map(|row| &row.kind) {
        None | Some(SessionRowKind::Header(_)) => {
            "Up, Down move  n new session  a add pinned  b browse  c new MCP  F5 refresh  Esc close"
        }
        Some(SessionRowKind::Pinned { .. }) => {
            "Enter add project  d remove  a add pinned  b browse  n new session  c new MCP  F5 refresh  Esc close"
        }
        Some(SessionRowKind::Project { .. }) => {
            "Enter open index  d remove  a add pinned  b browse  n new session  c new MCP  Esc close"
        }
        Some(SessionRowKind::Mcp { .. }) => {
            "Enter add usage  e edit  s stop  d delete  c new MCP  Esc close"
        }
        Some(SessionRowKind::Folder { .. }) => {
            "Enter fold  n new session  c new MCP  F5 refresh  Esc close"
        }
        Some(SessionRowKind::Session { .. }) => {
            "Enter open  e rename  m move  Space check  d delete  f fork  o open folder  n new session  Esc close"
        }
    }
}

/// Precomputed form lines and active cursor location.
struct FormBody {
    lines: Vec<Line<'static>>,
    active_line: usize,
    active_col: usize,
}

/// Builds all form field lines and tracks the active field cursor.
fn build_form_body(form: &SessionsForm, width: usize) -> FormBody {
    let mut lines = Vec::new();
    let mut active_line = 0;
    let mut active_col = 0;
    for (index, field) in form.fields.iter().enumerate() {
        let active = index == form.active;
        let label_style = if active {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        lines.push(Line::from(Span::styled(
            field.label.to_string(),
            label_style,
        )));
        let layout = layout_input(&field.input.value(), field.input.cursor(), width);
        for (row_index, row) in layout.rows.iter().enumerate() {
            if active && row_index == layout.cursor_row {
                active_line = lines.len();
                active_col = layout.cursor_col;
            }
            lines.push(Line::from(row.text()));
        }
    }
    FormBody {
        lines,
        active_line,
        active_col,
    }
}

/// Draws the active Sessions or MCP form modal.
fn draw_sessions_form(frame: &mut Frame<'_>, area: Rect, form: &SessionsForm) {
    let width = area.width.saturating_sub(8).clamp(1, 84);
    let height = area.height.saturating_sub(6).clamp(8, 28);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, form.title(), Color::Cyan);
    let mut constraints = vec![Constraint::Min(1)];
    if form.error.is_some() {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Length(1));
    let chunks = Layout::vertical(constraints).split(inner);
    let body = chunks[0];
    let width = usize::from(body.width).max(1);
    let view_height = usize::from(body.height).max(1);
    let built = build_form_body(form, width);
    let scroll = built
        .active_line
        .saturating_sub(view_height.saturating_sub(1));
    let visible: Vec<Line<'static>> = built
        .lines
        .into_iter()
        .skip(scroll)
        .take(view_height)
        .collect();
    frame.render_widget(Paragraph::new(visible), body);
    if built.active_line >= scroll && built.active_line < scroll + view_height {
        let row = built.active_line - scroll;
        let col = built.active_col.min(width.saturating_sub(1));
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
    let mut cursor = 1;
    if let Some(error) = form.error.as_deref() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("Error: {error}"),
                Style::default().fg(Color::Red),
            ))),
            chunks[cursor],
        );
        cursor += 1;
    }
    let hint = if form.is_directory_form() {
        "Tab, Shift+Tab field  Enter submit  Esc cancel  Ctrl+B browse"
    } else {
        "Tab, Shift+Tab field  Enter submit  Esc cancel"
    };
    footer_line(frame, chunks[cursor], hint);
}

/// Draws the backend directory picker overlay.
pub fn draw_picker(frame: &mut Frame<'_>, area: Rect, state: &PickerState) {
    let width = area.width.saturating_sub(4).clamp(1, 96);
    let height = area.height.saturating_sub(2).clamp(6, 26);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 5 {
        return;
    }
    let inner = modal_block(frame, rect, "Select directory", Color::Cyan);
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);
    let crumb = state.current.as_deref().map_or_else(
        || {
            if state.loading {
                "Loading...".to_string()
            } else {
                "Select a directory".to_string()
            }
        },
        |path| {
            path_crumbs(path)
                .into_iter()
                .map(|(label, _)| label)
                .collect::<Vec<_>>()
                .join(" / ")
        },
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            crumb,
            Style::default().add_modifier(Modifier::BOLD),
        ))),
        chunks[0],
    );
    if let Some(error) = state.error.as_deref() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                error.to_string(),
                Style::default().fg(Color::Red),
            ))),
            chunks[1],
        );
    } else if state.loading {
        footer_line(frame, chunks[1], "Loading...");
    }
    let body = chunks[2];
    let view_height = usize::from(body.height).max(1);
    let selected = state.selected.unwrap_or(0);
    let start = selected
        .saturating_sub(view_height.saturating_sub(1))
        .min(state.entries.len().saturating_sub(view_height));
    let lines: Vec<Line<'static>> = state
        .entries
        .iter()
        .enumerate()
        .skip(start)
        .take(view_height)
        .map(|(index, entry)| {
            let is_selected = Some(index) == state.selected;
            let is_dir = entry.kind == rin_core::DirectoryEntryKind::Dir;
            let marker = if is_selected { "> " } else { "  " };
            let link = if entry.is_link { " (link)" } else { "" };
            let style = if is_selected {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else if is_dir {
                Style::default()
            } else {
                Style::default().fg(Color::DarkGray)
            };
            Line::from(Span::styled(format!("{marker}{}{link}", entry.name), style))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
    footer_line(
        frame,
        chunks[3],
        "Up, Down move  Enter select  Right enter  Left parent  Esc cancel",
    );
}
