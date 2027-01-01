//! Context element renderers for Markdown, tools, questions and attachments.

use super::input::option_id;
use super::*;

/// Rendered terminal cell width in unscaled pixels.
const TERMINAL_CELL_WIDTH: f32 = 6.9;
/// Rendered terminal line height in unscaled pixels.
const TERMINAL_LINE_HEIGHT: f32 = 16.0;
/// Rendered terminal view height in unscaled pixels.
const TERMINAL_VIEW_HEIGHT: f32 = 272.0;
/// Horizontal padding of the terminal view in unscaled pixels.
const TERMINAL_PAD_X: f32 = 8.0;
/// Vertical padding of the terminal view in unscaled pixels.
const TERMINAL_PAD_Y: f32 = 6.0;

/// Splits ANSI text into lines of plain text with highlight ranges resolved
/// against the document palette.
pub(super) fn ansi_highlight_lines(text: &str, base: Hsla) -> Vec<HighlightedLine> {
    let mut lines: Vec<HighlightedLine> = vec![(String::new(), Vec::new())];
    for span in parse_ansi(text) {
        if span.text.is_empty() {
            continue;
        }
        let highlight = span_highlight(&span, base);
        for (index, piece) in span.text.split('\n').enumerate() {
            if index > 0 {
                lines.push((String::new(), Vec::new()));
            }
            if piece.is_empty() {
                continue;
            }
            if let Some((line, runs)) = lines.last_mut() {
                let start = line.len();
                line.push_str(piece);
                let end = line.len();
                if let Some(style) = highlight {
                    runs.push((start..end, style));
                }
            }
        }
    }
    lines
}

pub(super) fn span_highlight(span: &AnsiSpan, base: Hsla) -> Option<HighlightStyle> {
    if span.is_plain() {
        return None;
    }
    let color = span.foreground.map(|color| theme::ansi_color(color, base));
    let background_color = span
        .background
        .map(|color| theme::ansi_color(color, rgb(theme::code_block_bg()).into()));
    let font_weight = span
        .attributes
        .contains(AnsiAttributes::BOLD)
        .then_some(FontWeight::BOLD);
    let font_style = span
        .attributes
        .contains(AnsiAttributes::ITALIC)
        .then_some(FontStyle::Italic);
    let underline = span
        .attributes
        .contains(AnsiAttributes::UNDERLINE)
        .then(|| UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: false,
        });
    let fade_out = span
        .attributes
        .contains(AnsiAttributes::DIM)
        .then_some(0.6_f32);
    Some(HighlightStyle {
        color,
        font_weight,
        font_style,
        background_color,
        underline,
        strikethrough: None,
        fade_out,
    })
}

/// Converts a measured terminal viewport into grid columns and rows.
fn terminal_grid_size(width: f32, height: f32, cell_width: f32, line_height: f32) -> (u16, u16) {
    let columns = (width / cell_width).floor().clamp(1., 400.);
    let rows = (height / line_height).floor().clamp(1., 200.);
    // The values are clamped to the supported grid range before conversion.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let size = (columns as u16, rows as u16);
    size
}

impl RinView {
    pub(super) fn markdown(&self, id: SharedString, text: &str, fade: bool) -> AnyElement {
        let s = Scale(self.zoom);
        TextView::markdown(id, text.to_owned())
            .style(self.markdown.clone())
            .selectable(true)
            .stream_fade(fade)
            .scrollable(false)
            .text_size(s.px(13.))
            .inline_code_style(theme::inline_code_refinement(self.zoom))
            .w_full()
            .into_any_element()
    }

    pub(super) fn render_confirm_bar(
        &self,
        mono: &SharedString,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let Some(confirm) = self.pending_confirm.as_ref() else {
            return div().into_any_element();
        };
        let deny = with_tooltip(
            Self::small_icon_button(s, "confirm-deny", icons::x(), tone(theme::fg(), 0.65)),
            "Deny this operation",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.reply_confirm(false, cx);
        }));
        let allow = with_tooltip(
            Self::small_icon_button(
                s,
                "confirm-allow",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Allow and continue",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.reply_confirm(true, cx);
        }));
        let detail = if confirm.title == "Allow terminal?" {
            Self::command_block(s, mono, &confirm.detail)
        } else {
            div()
                .font_family(mono.clone())
                .text_size(s.px(10.5))
                .text_color(rgb(theme::fg_dim()))
                .max_h(s.px(64.))
                .overflow_hidden()
                .child(confirm.detail.clone())
                .into_any_element()
        };
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(s.px(7.))
            .flex_none()
            .w_full()
            .px(s.px(12.))
            .py(s.px(7.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .bg(tone(theme::amber(), 0.07))
            .child(
                icons::warning()
                    .size(s.px(13.))
                    .flex_none()
                    .mt(s.px(1.))
                    .text_color(rgb(theme::amber())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(s.px(2.))
                    .child(
                        div()
                            .text_size(s.px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::fg_strong()))
                            .child(confirm.title.clone()),
                    )
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(deny)
                    .child(allow),
            )
            .into_any_element()
    }

    pub(super) fn tool_header(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        fold: FoldState,
        id: impl Into<ElementId>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let is_call = element.kind == ElementKind::ToolCall;
        let (summary, _) = content::split_tool_body(&element.body);
        let (primary, detail) = if is_call {
            content::split_tool_call(summary)
        } else {
            content::split_tool_result(summary)
        };
        let caret = if fold == FoldState::Collapsed {
            icons::caret_right()
        } else {
            icons::caret_down()
        };
        let text = |value: &str, color: u32| {
            div()
                .font_family(mono.clone())
                .text_size(s.px(12.))
                .text_color(rgb(color))
                .child(value.to_owned())
        };
        let primary = if is_call {
            text(primary, theme::fg()).flex_none()
        } else {
            text(primary, theme::fg())
                .flex_shrink_1()
                .flex_grow_0()
                .min_w_0()
                .truncate()
        };
        let terminal_live = self
            .live
            .as_ref()
            .and_then(|live| live.streamed_result.as_ref())
            .filter(|result| result.index == index);
        let since_ms = element.timing.and_then(|timing| timing.since_ms);
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .min_w_0()
            .w_full()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.cycle_fold(index, cx);
            }))
            .child(caret.size(s.px(10.)).text_color(tone(theme::fg(), 0.55)))
            .child(primary)
            .when(!detail.is_empty(), |row| {
                let detail = if is_call {
                    text(detail, theme::fg_dim())
                        .flex_shrink_1()
                        .min_w_0()
                        .truncate()
                } else {
                    text(detail, theme::fg_faint()).flex_none()
                };
                row.child(detail)
            })
            .child(div().flex_1())
            .when_some(since_ms, |row, since_ms| {
                row.child(Self::timing_label(s, mono, since_ms))
            })
            .when_some(terminal_live, |row, result| {
                row.child(
                    div()
                        .font_family(mono.clone())
                        .text_size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.55))
                        .child(format_elapsed(result.started.elapsed())),
                )
                .child(
                    with_tooltip(
                        Self::small_icon_button(
                            s,
                            view_id("terminal-stop", index, 0),
                            icons::stop_fill(),
                            rgb(theme::red()).into(),
                        ),
                        "Pause the terminal task",
                    )
                    .on_click(cx.listener(
                        |this, _event: &ClickEvent, _window, cx| {
                            cx.stop_propagation();
                            this.stop_stream(cx);
                        },
                    )),
                )
            })
            .into_any_element()
    }

    pub(super) fn tool_body(
        &self,
        mono: &SharedString,
        index: usize,
        element: &Element,
        fold: FoldState,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let (summary, rest) = content::split_tool_body(&element.body);
        let tool_name = summary.split_whitespace().next().unwrap_or_default();
        let row = self.tool_header(mono, index, element, fold, ("fold", index), cx);
        let terminal_call = (element.kind == ElementKind::ToolCall && tool_name == "terminal")
            .then(|| content::terminal_call(rest, &self.session.front.projects))
            .flatten()
            .map(|call| Self::terminal_call_block(s, mono, call.cwd.as_deref(), &call.command));
        let terminal_screen = (element.kind == ElementKind::ToolResult && tool_name == "terminal")
            .then_some(self.terminal.as_ref())
            .flatten()
            .filter(|screen| screen.index == index)
            .map(|screen| self.terminal_block(s, mono, index, &screen.view, cx));
        let terminal = terminal_call.or(terminal_screen);
        let content = match fold {
            FoldState::Collapsed => None,
            FoldState::Half => terminal.map_or_else(
                || {
                    let preview = content::preview(
                        rest,
                        content::PreviewEnd::Tail,
                        PREVIEW_LINES,
                        PREVIEW_CHARS,
                    );
                    (!preview.is_empty()).then(|| {
                        div()
                            .w_full()
                            .opacity(0.72)
                            .child(Self::tool_fold(s, mono, &preview))
                            .into_any_element()
                    })
                },
                |body| Some(div().w_full().opacity(0.72).child(body).into_any_element()),
            ),
            FoldState::Expanded => {
                terminal.or_else(|| (!rest.is_empty()).then(|| Self::tool_fold(s, mono, rest)))
            }
        };
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(row)
            .when_some(content, gpui::ParentElement::child)
            .into_any_element()
    }

    pub(super) fn command_block(s: Scale, mono: &SharedString, command: &str) -> AnyElement {
        let highlights = Self::command_highlights(command, 0);
        div()
            .mt(s.px(5.))
            .w_full()
            .bg(rgb(theme::code_block_bg()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .rounded(s.px(4.))
            .px(s.px(8.))
            .py(s.px(6.))
            .font_family(mono.clone())
            .text_size(s.px(11.5))
            .text_color(rgb(theme::code_block_fg()))
            .child(StyledText::new(command.to_owned()).with_highlights(highlights))
            .into_any_element()
    }

    fn command_highlights(command: &str, offset: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        content::highlight_command(command)
            .into_iter()
            .map(|token| {
                let color = match token.kind {
                    content::CommandTokenKind::Command | content::CommandTokenKind::Operator => {
                        rgb(theme::accent())
                    }
                    content::CommandTokenKind::Flag => rgb(theme::amber()),
                    content::CommandTokenKind::String => rgb(theme::fg_strong()),
                };
                let font_weight = match token.kind {
                    content::CommandTokenKind::Command => Some(FontWeight::SEMIBOLD),
                    _ => None,
                };
                (
                    token.range.start + offset..token.range.end + offset,
                    HighlightStyle {
                        color: Some(color.into()),
                        font_weight,
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    fn terminal_call_block(
        s: Scale,
        mono: &SharedString,
        cwd: Option<&str>,
        command: &str,
    ) -> AnyElement {
        let (text, highlights) = cwd.map_or_else(
            || (command.to_owned(), Self::command_highlights(command, 0)),
            |cwd| {
                let prefix = format!("{cwd} > ");
                let offset = prefix.len();
                let mut highlights = vec![(
                    0..offset,
                    HighlightStyle {
                        color: Some(tone(theme::code_block_fg(), 0.55)),
                        ..Default::default()
                    },
                )];
                highlights.extend(Self::command_highlights(command, offset));
                (format!("{prefix}{command}"), highlights)
            },
        );
        div()
            .mt(s.px(6.))
            .w_full()
            .bg(rgb(theme::code_block_bg()))
            .border_1()
            .border_color(rgb(theme::line()))
            .rounded(s.px(4.))
            .px(s.px(10.))
            .py(s.px(8.))
            .font_family(mono.clone())
            .text_size(s.px(11.5))
            .text_color(rgb(theme::code_block_fg()))
            .child(StyledText::new(text).with_highlights(highlights))
            .into_any_element()
    }

    pub(super) fn tool_fold(s: Scale, mono: &SharedString, text: &str) -> AnyElement {
        let base: Hsla = rgb(theme::code_block_fg()).into();
        div()
            .mt(s.px(6.))
            .w_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::code_block_bg()))
            .border_1()
            .border_color(rgb(theme::line()))
            .rounded(s.px(4.))
            .px(s.px(10.))
            .py(s.px(8.))
            .font_family(mono.clone())
            .text_size(s.px(11.5))
            .text_color(rgb(theme::code_block_fg()))
            .children(
                ansi_highlight_lines(text, base)
                    .into_iter()
                    .map(|(line, runs)| {
                        let color = if line.contains("FAILED") {
                            theme::red()
                        } else {
                            theme::code_block_fg()
                        };
                        let line = if line.is_empty() {
                            String::from(" ")
                        } else {
                            line
                        };
                        if runs.is_empty() {
                            div().text_color(rgb(color)).child(line).into_any_element()
                        } else {
                            div()
                                .text_color(rgb(color))
                                .child(StyledText::new(line).with_highlights(runs))
                                .into_any_element()
                        }
                    }),
            )
            .into_any_element()
    }

    fn terminal_block(
        &self,
        s: Scale,
        mono: &SharedString,
        index: usize,
        view: &TerminalView,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let line_height = s.px(TERMINAL_LINE_HEIGHT);
        let cell_width = TERMINAL_CELL_WIDTH * self.zoom;
        let line_height_px = TERMINAL_LINE_HEIGHT * self.zoom;
        let pad_x = TERMINAL_PAD_X * self.zoom;
        let pad_y = TERMINAL_PAD_Y * self.zoom;
        let base: Hsla = rgb(theme::code_block_fg()).into();
        let rows = view
            .lines
            .iter()
            .map(|line| {
                let content = ansi_highlight_lines(line, base)
                    .into_iter()
                    .next()
                    .map_or_else(
                        || div().child(" ").into_any_element(),
                        |(text, runs)| {
                            if runs.is_empty() {
                                div().child(text).into_any_element()
                            } else {
                                div()
                                    .child(StyledText::new(text).with_highlights(runs))
                                    .into_any_element()
                            }
                        },
                    );
                div()
                    .h(line_height)
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .text_color(rgb(theme::code_block_fg()))
                    .child(content)
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let entity = cx.entity();
        div()
            .id(("terminal", index))
            .mt(s.px(6.))
            .w_full()
            .h(s.px(TERMINAL_VIEW_HEIGHT))
            .relative()
            .overflow_hidden()
            .bg(rgb(theme::code_block_bg()))
            .border_1()
            .border_color(rgb(theme::line()))
            .rounded(s.px(4.))
            .px(s.px(TERMINAL_PAD_X))
            .py(s.px(TERMINAL_PAD_Y))
            .font_family(mono.clone())
            .text_size(s.px(11.5))
            .text_color(rgb(theme::code_block_fg()))
            .track_focus(&self.terminal_focus)
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&this.terminal_focus, cx);
            }))
            .on_key_down(cx.listener(Self::on_terminal_key_down))
            .child(div().flex().flex_col().children(rows))
            .child(
                canvas(
                    move |bounds, _window, cx| {
                        let width = 2.0_f32.mul_add(-pad_x, bounds.size.width.as_f32());
                        let height = 2.0_f32.mul_add(-pad_y, bounds.size.height.as_f32());
                        let (columns, rows) =
                            terminal_grid_size(width, height, cell_width, line_height_px);
                        entity.update(cx, |this, cx| {
                            this.report_terminal_size(index, columns, rows, cx);
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }

    pub(super) fn question_body(
        &self,
        index: usize,
        body: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let questions = content::parse_questions(body);
        if questions.is_empty() {
            return self.markdown(view_id("md", index, 0), body, false);
        }
        let items = questions
            .iter()
            .enumerate()
            .map(|(question_index, question)| {
                let title = TextView::markdown(
                    view_id("qt", index, question_index),
                    question.title.clone(),
                )
                .selectable(true)
                .scrollable(false)
                .text_size(s.px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::fg_strong()))
                .into_any_element();
                let options = div().flex().flex_col().gap(s.px(2.)).ml(s.px(1.)).children(
                    question
                        .options
                        .iter()
                        .enumerate()
                        .map(|(option_index, option)| {
                            self.question_option(
                                s,
                                (index, question_index, option_index),
                                option,
                                cx,
                            )
                        }),
                );
                let other = question.other.as_ref().map(|value| {
                    let input = self.question_other_input(index, question_index);
                    Self::question_other(s, input, value)
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(s.px(4.))
                    .child(title)
                    .child(options)
                    .children(other)
            });
        div()
            .flex()
            .flex_col()
            .gap(s.px(8.))
            .w_full()
            .children(items)
            .into_any_element()
    }

    pub(super) fn question_option(
        &self,
        s: Scale,
        key: OptionKey,
        option: &content::QuestionOption,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        let selected = self.selected_options.contains(&key);
        let icon = if selected {
            icons::check_square_fill()
        } else {
            icons::square()
        };
        let icon_color: Hsla = if selected {
            rgb(theme::accent()).into()
        } else {
            tone(theme::fg(), 0.4)
        };
        let row = div()
            .id(option_id(key))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .ml(s.px(-2.))
            .px(s.px(2.))
            .rounded(s.px(3.))
            .cursor_pointer()
            .hover(|style| style.bg(tone(theme::fg(), 0.05)))
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.on_select_option(key, cx);
            }))
            .child(icon.size(s.px(12.)).text_color(icon_color))
            .child(
                div()
                    .text_size(s.px(12.5))
                    .text_color(rgb(if selected {
                        theme::fg_strong()
                    } else {
                        theme::fg()
                    }))
                    .child(option.text.clone()),
            );
        if option.recommended {
            row.child(
                icons::star()
                    .size(s.px(10.))
                    .text_color(rgb(theme::accent())),
            )
        } else {
            row
        }
    }

    pub(super) fn question_other_input(
        &self,
        element: usize,
        question: usize,
    ) -> Option<Entity<TextareaState>> {
        let pending = self.pending_question.as_ref()?;
        if pending.element != element {
            return None;
        }
        pending
            .others
            .iter()
            .find(|(index, _)| *index == question)
            .map(|(_, input)| input.clone())
    }

    pub(super) fn question_other(
        s: Scale,
        input: Option<Entity<TextareaState>>,
        value: &str,
    ) -> AnyElement {
        let field = input.map_or_else(
            || {
                div()
                    .min_w(s.px(60.))
                    .min_h(s.px(15.))
                    .border_b_1()
                    .border_color(rgb(theme::line_strong()))
                    .pl(s.px(2.))
                    .pr(s.px(4.))
                    .text_size(s.px(12.5))
                    .text_color(rgb(theme::fg_strong()))
                    .child(value.to_owned())
                    .into_any_element()
            },
            |input| {
                div()
                    .flex_1()
                    .min_w_0()
                    .border_b_1()
                    .border_color(rgb(theme::line_strong()))
                    .child(
                        Textarea::new(&input)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .text_size(s.px(12.5))
                            .line_height(s.px(20.))
                            .text_color(rgb(theme::fg_strong())),
                    )
                    .into_any_element()
            },
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .ml(s.px(1.))
            .child(
                icons::square()
                    .size(s.px(12.))
                    .text_color(tone(theme::fg(), 0.4)),
            )
            .child(
                div()
                    .text_size(s.px(12.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Other:"),
            )
            .child(field)
            .into_any_element()
    }

    pub(super) fn answer_body(s: Scale, body: &str) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .children(content::answer_lines(body).map(|line| {
                div()
                    .text_size(s.px(12.5))
                    .text_color(rgb(theme::fg()))
                    .child(line.to_owned())
            }))
            .into_any_element()
    }

    pub(super) fn render_pending_attachments(
        &self,
        s: Scale,
        attachments: &[Attachment],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(s.px(4.))
            .mt(s.px(4.))
            .children(attachments.iter().enumerate().map(|(index, attachment)| {
                let local_path = self.local_attachment_path(attachment);
                Self::attachment_chip(
                    s,
                    view_id("pending-attachment-chip", index, 0),
                    view_id("pending-attachment-group", index, 0),
                    attachment,
                    local_path,
                    Some(index),
                    cx,
                )
            }))
            .into_any_element()
    }

    pub(super) fn attachment_row(
        &self,
        s: Scale,
        element_index: usize,
        attachments: &[Attachment],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(s.px(4.))
            .mt(s.px(6.))
            .children(attachments.iter().enumerate().map(|(slot, attachment)| {
                let local_path = self.local_attachment_path(attachment);
                Self::attachment_chip(
                    s,
                    view_id("attachment-chip", element_index, slot),
                    view_id("attachment-group", element_index, slot),
                    attachment,
                    local_path,
                    None,
                    cx,
                )
            }))
            .into_any_element()
    }

    pub(super) fn attachment_chip(
        s: Scale,
        id: SharedString,
        group: SharedString,
        attachment: &Attachment,
        local_path: Option<PathBuf>,
        remove: Option<usize>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_image = attachment.is_image();
        let icon = if is_image {
            icons::image()
        } else {
            icons::file_text()
        };
        let tip = SharedString::from(attachment.path.clone());
        let mut chip = div()
            .id(id)
            .group(group.clone())
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .pl(s.px(5.))
            .pr(s.px(if remove.is_some() { 3. } else { 7. }))
            .py(s.px(3.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line()))
            .rounded(s.px(4.))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
            .child(
                div()
                    .text_size(s.px(11.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(attachment.name.clone()),
            );
        if let Some(local) = local_path.clone() {
            chip = chip
                .cursor_pointer()
                .hover(|style| style.border_color(rgb(theme::line_strong())))
                .on_click(cx.listener(move |_this, _event: &ClickEvent, _window, cx| {
                    cx.open_with_system(&local);
                }));
        }
        if is_image && let Some(image_path) = local_path {
            chip = chip.child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_full()
                    .mb(s.px(6.))
                    .w(s.px(160.))
                    .h(s.px(110.))
                    .p(s.px(4.))
                    .rounded(s.px(4.))
                    .bg(rgb(theme::bg_editor()))
                    .border_1()
                    .border_color(rgb(theme::line_strong()))
                    .shadow_lg()
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.))
                    .child(
                        img(image_path)
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }
        if let Some(index) = remove {
            chip = chip.child(
                div()
                    .id(view_id("attachment-remove", index, 0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(s.px(16.))
                    .rounded(s.px(3.))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.remove_pending_attachment(index, cx);
                    }))
                    .child(
                        icons::x()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.55)),
                    ),
            );
        }
        chip.into_any_element()
    }
}
