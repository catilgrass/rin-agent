//! Drawing for Models, Permissions, Usage, Index and Help overlays.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use rin_core::UsageKind;

use crate::app::App;
use crate::help::{HELP_LINES, HelpState};
use crate::index_view::{self, FileTreeRow, IndexState, MAX_INDEX_FILES};
use crate::models_view::{ModelRow, ModelRowKind, ModelsForm, ModelsState};
use crate::permissions::{PERMISSIONS, PermissionsState, description, label};
use crate::ui::layout_input;
use crate::ui_overlay::{centered, footer_line, modal_block};

/// Maximum number of project header lines shown at once.
const PROJECT_ROWS_MAX: usize = 6;

/// Draws the Models overlay and its open form modal.
pub fn draw_models(frame: &mut Frame<'_>, area: Rect, state: &ModelsState, app: &App) {
    let width = area.width.saturating_sub(4).clamp(1, 96);
    let height = area.height.saturating_sub(2).clamp(6, 28);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Models", Color::Cyan);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let body = chunks[0];
    let rows = app.models_rows();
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
        .map(|(index, row)| model_row_line(row, Some(index) == selected))
        .collect();
    frame.render_widget(Paragraph::new(lines), body);
    footer_line(
        frame,
        chunks[1],
        "Enter select or add  e builtin key  r refresh custom  d remove custom  Shift+Tab effort  Esc close",
    );
    if let Some(form) = state.form.as_ref() {
        draw_models_form(frame, area, form);
    }
}

/// Renders one Models row with selection and current-model markers.
fn model_row_line(row: &ModelRow, selected: bool) -> Line<'static> {
    let marker = if selected { "> " } else { "  " };
    let selected_style = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
    match &row.kind {
        ModelRowKind::Add { kind } => {
            let style = if selected {
                selected_style
            } else {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            };
            Line::from(Span::styled(format!("{marker}{}", kind.label()), style))
        }
        ModelRowKind::BuiltinHeader {
            name,
            protocol,
            configured,
            current,
        } => {
            let status = if *configured { "configured" } else { "no key" };
            let current = if *current { " (current)" } else { "" };
            let style = if selected {
                selected_style
            } else {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            };
            Line::from(Span::styled(
                format!("{marker}{name} ({protocol}, {status}){current}"),
                style,
            ))
        }
        ModelRowKind::Model {
            entry,
            selected: current,
        } => {
            let check = if *current { "[x]" } else { "[ ]" };
            let style = if selected {
                selected_style
            } else if *current {
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            Line::from(vec![
                Span::styled(format!("{marker}{check} "), style),
                Span::styled(entry.model_name.clone(), style),
                Span::styled(
                    format!(" ({})", entry.provider_name),
                    Style::default().fg(Color::DarkGray),
                ),
            ])
        }
        ModelRowKind::CustomHeader {
            name,
            protocol,
            base_url,
            refreshing,
        } => {
            let suffix = if *refreshing { " (refreshing...)" } else { "" };
            let style = if selected {
                selected_style
            } else {
                Style::default()
                    .fg(Color::Magenta)
                    .add_modifier(Modifier::BOLD)
            };
            Line::from(Span::styled(
                format!("{marker}{name} ({protocol}, {base_url}){suffix}"),
                style,
            ))
        }
        ModelRowKind::CustomEmpty => Line::from(Span::styled(
            "    No models",
            Style::default().fg(Color::DarkGray),
        )),
    }
}

/// Builds model form lines and tracks the active cursor.
fn model_form_lines(form: &ModelsForm, width: usize) -> (Vec<Line<'static>>, usize, usize) {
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
    (lines, active_line, active_col)
}

/// Draws the model provider creation or API key form modal.
fn draw_models_form(frame: &mut Frame<'_>, area: Rect, form: &ModelsForm) {
    let width = area.width.saturating_sub(8).clamp(1, 80);
    let height = area.height.saturating_sub(6).clamp(8, 22);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, &form.title(), Color::Cyan);
    let mut constraints = vec![Constraint::Min(1)];
    if form.error.is_some() {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Length(1));
    let chunks = Layout::vertical(constraints).split(inner);
    let body = chunks[0];
    let width = usize::from(body.width).max(1);
    let view_height = usize::from(body.height).max(1);
    let (lines, active_line, active_col) = model_form_lines(form, width);
    let scroll = active_line.saturating_sub(view_height.saturating_sub(1));
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(view_height).collect();
    frame.render_widget(Paragraph::new(visible), body);
    if active_line >= scroll && active_line < scroll + view_height {
        let row = active_line - scroll;
        let col = active_col.min(width.saturating_sub(1));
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
    let hint = if form.fetching {
        "Fetching...  Esc cancel"
    } else {
        "Tab, Shift+Tab field  Enter submit  Esc cancel"
    };
    footer_line(frame, chunks[cursor], hint);
}

/// Draws the permission chooser overlay.
pub fn draw_permissions(frame: &mut Frame<'_>, area: Rect, state: &PermissionsState, app: &App) {
    let width = area.width.saturating_sub(4).clamp(1, 68);
    let height = area.height.saturating_sub(2).clamp(6, 16);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Permissions", Color::Magenta);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let mut lines = Vec::new();
    for (index, permission) in PERMISSIONS.iter().enumerate() {
        let selected = index == state.selected;
        let current = app.session.front.permission == *permission;
        let marker = if selected { "> " } else { "  " };
        let current = if current { " (current)" } else { "" };
        let style = if selected {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(
            format!("{marker}{}{current}", label(*permission)),
            style,
        )));
        lines.push(Line::from(Span::styled(
            format!("    {}", description(*permission)),
            Style::default().fg(Color::DarkGray),
        )));
    }
    frame.render_widget(Paragraph::new(lines), chunks[0]);
    footer_line(frame, chunks[1], "Up, Down move  Enter select  Esc close");
}

/// Returns the display name of one usage slice.
const fn usage_kind_label(kind: UsageKind) -> &'static str {
    match kind {
        UsageKind::Knowledge => "Knowledge",
        UsageKind::Chat => "Chat",
        UsageKind::Thinking => "Thinking",
        UsageKind::Hint => "Hint",
        UsageKind::Read => "Read",
        UsageKind::Terminal => "Terminal",
        UsageKind::Mcp => "MCP",
    }
}

/// Draws the context usage overlay.
pub fn draw_usage(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let width = area.width.saturating_sub(4).clamp(1, 76);
    let height = area.height.saturating_sub(2).clamp(8, 22);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Usage", Color::Cyan);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                "Context: {}%  Window: {} tokens",
                app.usage.percent, app.usage.window_tokens
            ),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::default(),
    ];
    for kind in UsageKind::ALL {
        let slice = app.usage.slices.iter().find(|slice| slice.kind == kind);
        let tokens = slice.map_or(0, |slice| slice.tokens);
        let percent = slice.map_or(0, |slice| slice.percent);
        lines.push(Line::from(format!(
            "{}: {} tokens ({}%)",
            usage_kind_label(kind),
            tokens,
            percent
        )));
    }
    let total: u64 = app.usage.slices.iter().map(|slice| slice.tokens).sum();
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        format!("Total: {total} tokens"),
        Style::default().add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(Paragraph::new(lines), chunks[0]);
    footer_line(frame, chunks[1], "c compact  f fork  Esc close");
}

/// Draws the expanded file tree rows for one project.
fn index_file_lines(rows: &[FileTreeRow], scroll: usize, visible: usize) -> Vec<Line<'static>> {
    let start = scroll.min(rows.len().saturating_sub(visible));
    rows.iter()
        .skip(start)
        .take(visible)
        .map(|row| {
            let indent = "  ".repeat(row.depth + 1);
            let name = if row.is_dir {
                format!("{indent}{}/", row.name)
            } else {
                format!("{indent}{}", row.name)
            };
            let style = if row.is_dir {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default()
            };
            Line::from(Span::styled(name, style))
        })
        .collect()
}

/// Draws the Index overlay with project status and expanded files.
pub fn draw_index(frame: &mut Frame<'_>, area: Rect, state: &IndexState, app: &App) {
    let width = area.width.saturating_sub(4).clamp(1, 100);
    let height = area.height.saturating_sub(2).clamp(8, 30);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Index", Color::Yellow);
    let count = app
        .index_report
        .as_ref()
        .map_or(app.session.front.projects.len(), |report| {
            report.projects.len()
        });
    let project_rows = count.clamp(1, PROJECT_ROWS_MAX);
    let chunks = Layout::vertical([
        Constraint::Length(u16::try_from(project_rows).unwrap_or(6)),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);
    // No projects: show the empty state and close the file panel hint.
    if count == 0 {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "No projects",
                Style::default().fg(Color::DarkGray),
            ))),
            chunks[0],
        );
        frame.render_widget(Paragraph::new(""), chunks[1]);
        footer_line(frame, chunks[2], "r reindex  Esc close");
        return;
    }
    let selected = state.selected.min(count - 1);
    let start = selected
        .saturating_sub(project_rows.saturating_sub(1))
        .min(count.saturating_sub(project_rows));
    let mut project_lines = Vec::new();
    for index in start..(start + project_rows).min(count) {
        project_lines.push(project_line(state, app, index, index == selected));
    }
    frame.render_widget(Paragraph::new(project_lines), chunks[0]);
    draw_index_files(frame, chunks[1], state, app, selected);
    footer_line(
        frame,
        chunks[2],
        "Up, Down project  Enter expand  PgUp, PgDn files  r reindex  Esc close",
    );
}

/// Builds one project header line from the report or pending project list.
fn project_line(state: &IndexState, app: &App, index: usize, selected: bool) -> Line<'static> {
    let marker = if selected { "> " } else { "  " };
    let selected_style = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
    if let Some(report) = &app.index_report
        && let Some(project) = report.projects.get(index)
    {
        let expanded = state.is_expanded(&project.path);
        let fold = if expanded { "-" } else { "+" };
        let status = index_view::status_label(project.state);
        let detail = index_view::status_detail(project);
        let style = if selected {
            selected_style
        } else {
            Style::default().fg(status_color(project.state))
        };
        return Line::from(Span::styled(
            format!("{marker}[{fold}] {} ({status})  {detail}", project.path),
            style,
        ));
    }
    let path = app
        .session
        .front
        .projects
        .get(index)
        .cloned()
        .unwrap_or_default();
    let style = if selected {
        selected_style
    } else {
        Style::default().fg(Color::DarkGray)
    };
    Line::from(Span::styled(
        format!("{marker}[+] {path} (Loading...)"),
        style,
    ))
}

/// Maps a project index state to its terminal status color.
const fn status_color(state: rin_core::ProjectIndexState) -> Color {
    match state {
        rin_core::ProjectIndexState::Missing | rin_core::ProjectIndexState::Remote => {
            Color::DarkGray
        }
        rin_core::ProjectIndexState::Building | rin_core::ProjectIndexState::Partial => {
            Color::Yellow
        }
        rin_core::ProjectIndexState::Ready => Color::Green,
    }
}

/// Draws the file panel for the selected project.
fn draw_index_files(
    frame: &mut Frame<'_>,
    rect: Rect,
    state: &IndexState,
    app: &App,
    selected: usize,
) {
    let Some(report) = &app.index_report else {
        frame.render_widget(
            Paragraph::new("Loading...").style(Style::default().fg(Color::DarkGray)),
            rect,
        );
        return;
    };
    let Some(project) = report.projects.get(selected) else {
        frame.render_widget(Paragraph::new(""), rect);
        return;
    };
    if !state.is_expanded(&project.path) {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Press Enter to expand project files.",
                Style::default().fg(Color::DarkGray),
            ))),
            rect,
        );
        return;
    }
    let (rows, remaining) = index_view::file_tree_rows(&project.files, MAX_INDEX_FILES);
    let visible = usize::from(rect.height).max(1);
    let title = if remaining > 0 {
        format!(
            "Files for {} ({} shown, {} more)",
            project.path,
            rows.len(),
            remaining
        )
    } else {
        format!("Files for {} ({})", project.path, rows.len())
    };
    let mut lines = vec![Line::from(Span::styled(
        title,
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];
    let file_visible = visible.saturating_sub(1);
    lines.extend(index_file_lines(&rows, state.file_scroll, file_visible));
    frame.render_widget(Paragraph::new(lines), rect);
}

/// Draws the Help overlay.
pub fn draw_help(frame: &mut Frame<'_>, area: Rect, state: &HelpState) {
    let width = area.width.saturating_sub(4).clamp(1, 92);
    let height = area.height.saturating_sub(2).clamp(8, 26);
    let rect = centered(area, width, height);
    if rect.width < 4 || rect.height < 4 {
        return;
    }
    let inner = modal_block(frame, rect, "Help", Color::Cyan);
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(inner);
    let view_height = usize::from(chunks[0].height).max(1);
    let max_scroll = HELP_LINES.len().saturating_sub(view_height);
    let start = state.scroll.min(max_scroll);
    let lines: Vec<Line<'static>> = HELP_LINES
        .iter()
        .skip(start)
        .take(view_height)
        .map(|line| {
            if line.is_empty() {
                Line::default()
            } else if line.ends_with(" keys") || *line == "Overlays" {
                Line::from(Span::styled(
                    (*line).to_string(),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from((*line).to_string())
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), chunks[0]);
    footer_line(frame, chunks[1], "Up, Down, PgUp, PgDn scroll  Esc close");
}
