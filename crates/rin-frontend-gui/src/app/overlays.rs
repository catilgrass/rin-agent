//! Permissions, project index and context usage overlays.

use super::window::text_column_inset;
use super::*;

pub(super) fn permission_icon(permission: Permission) -> (fn() -> Svg, Hsla) {
    match permission {
        Permission::Chat => (icons::chat_circle as fn() -> Svg, tone(theme::fg(), 0.6)),
        Permission::ReadOnly => (icons::eye, tone(theme::fg(), 0.6)),
        Permission::AskAll => (icons::hand_palm, rgb(theme::amber()).into()),
        Permission::AskTerminal => (icons::terminal_window, rgb(theme::amber()).into()),
        Permission::Allow => (icons::lightning, tone(theme::fg(), 0.6)),
    }
}

pub(super) const fn permission_label(permission: Permission) -> &'static str {
    match permission {
        Permission::Chat => "Chat",
        Permission::ReadOnly => "ReadOnly",
        Permission::AskAll => "Ask All",
        Permission::AskTerminal => "Ask Terminal",
        Permission::Allow => "Allow",
    }
}

pub(super) const fn permission_tip(permission: Permission) -> &'static str {
    match permission {
        Permission::Chat => "Chat only, no tools, may ask questions",
        Permission::ReadOnly => "Read-only, terminal disabled",
        Permission::AskAll => "Ask before every operation",
        Permission::AskTerminal => "File edits stay in associated directories, terminal asks first",
        Permission::Allow => "Full permissions",
    }
}

pub(super) fn usage_kind_icon(kind: sample::UsageKind) -> Svg {
    match kind {
        sample::UsageKind::Knowledge => icons::books(),
        sample::UsageKind::Chat => icons::chat_dots(),
        sample::UsageKind::Thinking => icons::brain(),
        sample::UsageKind::Hint => icons::info(),
        sample::UsageKind::Read => icons::eye(),
        sample::UsageKind::Terminal => icons::terminal_window(),
        sample::UsageKind::Mcp => icons::hard_drives(),
    }
}

pub(super) fn usage_track() -> Svg {
    let ring = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><circle cx="10" cy="10" r="7.4" fill="none" stroke="black" stroke-width="2.6"/></svg>"#;
    svg().data(ring.as_bytes())
}

pub(super) fn usage_arc(percent: u8) -> Svg {
    let radius = 7.4_f32;
    let circumference = 2.0 * std::f32::consts::PI * radius;
    let dash = circumference * f32::from(percent) / 100.0;
    let ring = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><circle cx="10" cy="10" r="{radius:.1}" fill="none" stroke="black" stroke-width="2.6" stroke-linecap="round" stroke-dasharray="{dash:.2} {circumference:.2}" transform="rotate(-90 10 10)"/></svg>"#
    );
    svg().data(ring.as_bytes())
}

pub(super) fn usage_donut_track() -> Svg {
    let ring = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 72 72"><circle cx="36" cy="36" r="26" fill="none" stroke="black" stroke-width="8"/></svg>"#;
    svg().data(ring.as_bytes())
}

pub(super) fn usage_slice_arc(percent: f32, offset: f32) -> Svg {
    let radius = 26.0_f32;
    let circumference = 2.0 * std::f32::consts::PI * radius;
    let len = circumference * percent / 100.0;
    let shift = -circumference * offset / 100.0;
    let ring = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 72 72"><circle cx="36" cy="36" r="{radius:.1}" fill="none" stroke="black" stroke-width="8" stroke-dasharray="{len:.2} {circumference:.2}" stroke-dashoffset="{shift:.2}" transform="rotate(-90 36 36)"/></svg>"#
    );
    svg().data(ring.as_bytes())
}

pub(super) fn index_state_label(state: ProjectIndexState) -> (&'static str, Hsla) {
    match state {
        ProjectIndexState::Missing => ("Not built", rgb(theme::fg_faint()).into()),
        ProjectIndexState::Building => ("Indexing", rgb(theme::amber()).into()),
        ProjectIndexState::Ready => ("Ready", rgb(theme::green()).into()),
        ProjectIndexState::Partial => ("Partial", rgb(theme::amber()).into()),
        ProjectIndexState::Remote => ("Remote", rgb(theme::fg_faint()).into()),
    }
}

pub(super) fn index_project_detail(status: &ProjectIndexReport) -> String {
    match status.state {
        ProjectIndexState::Ready => format!(
            "{} indexed · {}",
            status.indexed_files,
            format_index_bytes(status.indexed_bytes)
        ),
        ProjectIndexState::Partial => format!(
            "{} of {} indexed · {}",
            status.indexed_files,
            status.scanned_files,
            format_index_bytes(status.indexed_bytes)
        ),
        ProjectIndexState::Remote => "Remote project, not indexed locally".to_string(),
        ProjectIndexState::Missing => "Index has not been built yet".to_string(),
        ProjectIndexState::Building => format!("Scanning {} files...", status.scanned_files),
    }
}

pub(super) fn build_index_tree(files: &[String]) -> IndexTree {
    let mut root = IndexTree::default();
    for file in files {
        let mut parts = file.split('/').filter(|part| !part.is_empty()).peekable();
        let mut node = &mut root;
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                node = node.directories.entry(part.to_string()).or_default();
            } else {
                node.files.push(part.to_string());
            }
        }
    }
    root
}

pub(super) fn push_index_tree_rows(
    s: Scale,
    mono: &SharedString,
    node: &IndexTree,
    depth: usize,
    rows: &mut Vec<AnyElement>,
    budget: &mut usize,
) {
    for (name, child) in &node.directories {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        rows.push(index_tree_row(
            s,
            mono,
            depth,
            icons::folder_simple(),
            name,
            true,
        ));
        push_index_tree_rows(s, mono, child, depth + 1, rows, budget);
    }
    for name in &node.files {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        rows.push(index_tree_row(
            s,
            mono,
            depth,
            icons::file_text(),
            name,
            false,
        ));
    }
}

pub(super) fn index_tree_row(
    s: Scale,
    mono: &SharedString,
    depth: usize,
    icon: Svg,
    name: &str,
    directory: bool,
) -> AnyElement {
    let depth = f32::from(u16::try_from(depth).unwrap_or(u16::MAX));
    let color: Hsla = if directory {
        rgb(theme::fg_dim()).into()
    } else {
        tone(theme::fg(), 0.62)
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(s.px(4.))
        .h(s.px(17.))
        .pl(s.px(depth.mul_add(10., 4.)))
        .pr(s.px(4.))
        .child(
            icon.size(s.px(10.))
                .text_color(tone(theme::fg(), if directory { 0.5 } else { 0.35 })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(mono.clone())
                .text_size(s.px(9.5))
                .text_color(color)
                .child(name.to_string()),
        )
        .into_any_element()
}

pub(super) fn format_index_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{}.{} KB", bytes / KB, bytes % KB * 10 / KB)
    } else if bytes < GB {
        format!("{}.{} MB", bytes / MB, bytes % MB * 10 / MB)
    } else {
        format!("{}.{} GB", bytes / GB, bytes % GB * 10 / GB)
    }
}

/// Wraps a popover that just opened in a short fade while it rises to its resting
/// offset from `top`.
pub(super) fn animate_popover(
    id: &'static str,
    popover: Stateful<Div>,
    top: Pixels,
    travel: Pixels,
) -> AnyElement {
    popover
        .with_animation(
            id,
            Animation::new(SURFACE_FADE).with_easing(ease_out_quint()),
            move |this, delta| this.opacity(delta).top(top + travel * (1. - delta)),
        )
        .into_any_element()
}

impl RinView {
    pub(super) fn start_index_status_poll(&mut self, cx: &Context<'_, Self>) {
        if self.runtime.index_poll_active {
            return;
        }
        self.runtime.index_poll_active = true;
        let epoch = self.runtime.index_poll_epoch.wrapping_add(1);
        self.runtime.index_poll_epoch = epoch;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(interval)) = this.update(cx, |view, cx| {
                    if view.runtime.index_poll_epoch != epoch {
                        return None;
                    }
                    if view.overlay != Overlay::Index {
                        view.runtime.index_poll_active = false;
                        return None;
                    }
                    let projects = view.session.front.projects.clone();
                    if projects.is_empty() {
                        return Some(INDEX_POLL_IDLE);
                    }
                    let building = view.index_report.as_ref().is_some_and(|report| {
                        report
                            .projects
                            .iter()
                            .any(|project| project.state == ProjectIndexState::Building)
                    });
                    let interval = if building || view.runtime.index_poll_burst > 0 {
                        view.runtime.index_poll_burst =
                            view.runtime.index_poll_burst.saturating_sub(1);
                        INDEX_POLL_BUILDING
                    } else {
                        INDEX_POLL_IDLE
                    };
                    view.send_command(CommandBody::RequestIndexStatus { projects }, cx);
                    Some(interval)
                }) else {
                    break;
                };
                cx.background_executor().timer(interval).await;
            }
        })
        .detach();
    }

    pub(super) fn kick_index_status_poll(&mut self, cx: &Context<'_, Self>) {
        self.runtime.index_poll_burst = 8;
        self.runtime.index_poll_active = false;
        self.start_index_status_poll(cx);
    }

    pub(super) fn toggle_overlay(
        &mut self,
        overlay: Overlay,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.overlay == overlay {
            self.close_overlay(window, cx);
            return;
        }
        self.sessions_closing = false;
        self.overlay = overlay;
        if overlay == Overlay::Settings {
            let zoom = self.zoom * 100.;
            self.zoom_slider.update(cx, |state, cx| {
                state.set_value(zoom, window, cx);
            });
        }
        self.model_picker = MenuState::Closed;
        self.effort_menu = MenuState::Closed;
        if self.overlay != Overlay::Sessions {
            self.sheet_form = None;
            self.mcp_form = None;
            self.multi_select = false;
            self.checked_sessions.clear();
        }
        if self.overlay != Overlay::Models {
            self.provider_form = None;
            self.provider_editor = None;
            self.provider_refresh = None;
        }
        if self.overlay == Overlay::Sessions {
            self.sessions_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
            self.refresh_sessions(cx);
            self.refresh_mcps(cx);
            self.start_mcp_status_poll(cx);
            self.focus.focus(window, cx);
        } else if self.overlay == Overlay::Index {
            self.start_index_status_poll(cx);
            self.input.update(cx, |state, cx| state.focus(window, cx));
        } else if self.overlay == Overlay::Models {
            self.focus.focus(window, cx);
        } else {
            self.input.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.overlay == Overlay::Sessions {
            if self.sessions_closing {
                return;
            }
            self.sessions_closing = true;
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(SESSIONS_OVERLAY_FADE).await;
                let _ = this.update_in(cx, |view, window, cx| {
                    if view.overlay == Overlay::Sessions && view.sessions_closing {
                        view.finish_close_overlay(window, cx);
                    }
                });
            })
            .detach();
            return;
        }
        self.finish_close_overlay(window, cx);
    }

    fn finish_close_overlay(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.overlay != Overlay::None {
            self.overlay = Overlay::None;
            self.sessions_closing = false;
            self.sheet_form = None;
            self.mcp_form = None;
            self.provider_form = None;
            self.provider_editor = None;
            self.provider_refresh = None;
            self.model_picker = MenuState::Closed;
            self.effort_menu = MenuState::Closed;
            self.multi_select = false;
            self.checked_sessions.clear();
            self.input.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }
    }

    pub(super) fn on_select_permission(
        &mut self,
        permission: Permission,
        cx: &mut Context<'_, Self>,
    ) {
        self.session.front.permission = permission;
        self.send_command(CommandBody::SetPermission { permission }, cx);
        self.overlay = Overlay::None;
        cx.notify();
    }

    pub(super) fn request_reindex(&self) {
        let projects = self.session.front.projects.clone();
        if projects.is_empty() {
            return;
        }
        if let Err(error) = self.backend.send(CommandBody::ReindexProjects { projects }) {
            eprintln!("rin: cannot request reindex: {error}");
        }
    }

    pub(super) fn usage_slices(&self) -> [sample::UsageSlice; 7] {
        sample::display_slices(&self.usage_view)
    }

    pub(super) const fn usage_percent(&self) -> u8 {
        self.usage_view.percent
    }

    pub(super) fn render_overlay(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        match self.overlay {
            Overlay::None => None,
            Overlay::Permissions => Some(self.render_permissions_popover(cx)),
            Overlay::Projects => Some(self.render_projects_popover(cx)),
            Overlay::Settings => Some(self.render_settings_popover(cx)),
            Overlay::Index => Some(self.render_index_popover(cx)),
            Overlay::Usage => Some(self.render_usage_popover(window, cx)),
            Overlay::Sessions => Some(self.render_sessions_sheet(cx)),
            Overlay::Models => Some(self.render_models_sheet(cx)),
        }
    }

    pub(super) fn render_permissions_popover(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let top = s.px(40.);
        let items = PERMISSIONS.iter().enumerate().map(|(index, &permission)| {
            let (icon, color) = permission_icon(permission);
            let active = self.session.front.permission == permission;
            let row = div()
                .id(("perm-item", index))
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(7.))
                .w_full()
                .px(s.px(7.))
                .py(s.px(5.))
                .rounded(s.px(4.))
                .cursor_pointer()
                .text_size(s.px(11.5))
                .text_color(rgb(if active {
                    theme::fg_strong()
                } else {
                    theme::fg()
                }))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.on_select_permission(permission, cx);
                }))
                .child(icon().size(s.px(13.)).text_color(color))
                .child(div().flex_1().child(permission_label(permission)))
                .when(active, |row| {
                    row.child(
                        icons::check()
                            .size(s.px(12.))
                            .text_color(rgb(theme::accent())),
                    )
                });
            with_tooltip(row, permission_tip(permission)).into_any_element()
        });
        animate_popover(
            "perm-pop-enter",
            div()
                .id("perm-pop")
                .occlude()
                .absolute()
                .top(top)
                .right(s.px(8.))
                .min_w(s.px(150.))
                .p(s.px(4.))
                .flex()
                .flex_col()
                .bg(rgb(theme::bg_popup()))
                .border_1()
                .border_color(rgb(theme::line_popup()))
                .rounded(s.px(6.))
                .shadow_lg()
                .children(items),
            top,
            s.px(SURFACE_RISE),
        )
    }

    pub(super) fn render_projects_popover(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let top = s.px(40.);
        let popover = div()
            .id("projects-pop")
            .occlude()
            .absolute()
            .top(top)
            .right(s.px(8.))
            .w(s.px(320.))
            .p(s.px(10.))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_popup()))
            .border_1()
            .border_color(rgb(theme::line_popup()))
            .rounded(s.px(6.))
            .shadow_lg()
            .child(Self::render_projects_header(s, cx))
            .child(
                div()
                    .id("projects-pop-body")
                    .flex()
                    .flex_col()
                    .max_h(s.px(260.))
                    .overflow_y_scroll()
                    .child(self.render_projects_body(s, cx)),
            );
        animate_popover("projects-pop-enter", popover, top, s.px(SURFACE_RISE))
    }

    pub(super) fn render_projects_header(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let add = with_tooltip(
            Self::small_icon_button(s, "projects-add", icons::plus(), tone(theme::fg(), 0.65)),
            "Add project directory",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.browse_project_directory(window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .pb(s.px(6.))
            .child(
                icons::folder_simple()
                    .size(s.px(13.))
                    .text_color(rgb(theme::accent())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child("Associated directories"),
            )
            .child(add)
            .into_any_element()
    }

    pub(super) fn render_projects_body(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let projects = &self.session.front.projects;
        let mut body = div().flex().flex_col().gap(s.px(2.)).min_w_0();
        if projects.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .px(s.px(4.))
                    .py(s.px(6.))
                    .child(
                        icons::folder_simple_dashed()
                            .size(s.px(14.))
                            .text_color(tone(theme::fg(), 0.45)),
                    )
                    .child(
                        div()
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child("No associated directories"),
                    ),
            );
        } else {
            for (index, path) in projects.iter().enumerate() {
                body = body.child(Self::render_project_row(s, &mono, index, path, cx));
            }
        }
        body.into_any_element()
    }

    pub(super) fn render_project_row(
        s: Scale,
        mono: &SharedString,
        index: usize,
        path: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let group = SharedString::from(format!("project-pop-{index}"));
        let tip = SharedString::from(path.to_string());
        let remove = Self::small_icon_button(
            s,
            view_id("project-pop-remove", index, 0),
            icons::x(),
            tone(theme::fg(), 0.45),
        )
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
        .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
            this.on_remove_project(index, cx);
        }));
        div()
            .id(("project-pop-row", index))
            .group(group)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .px(s.px(4.))
            .py(s.px(4.))
            .rounded(s.px(4.))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                icons::folder_simple()
                    .size(s.px(12.))
                    .text_color(tone(theme::fg(), 0.55)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_start()
                    .font_family(mono.clone())
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(SharedString::from(display_path_label(path))),
            )
            .child(remove)
            .into_any_element()
    }

    pub(super) fn render_index_popover(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let top = s.px(40.);
        let header = Self::render_index_header(s);
        let body = self.render_index_body(s, &mono);
        let footer = self.render_index_footer(s, &mono, cx);
        let popover = div()
            .id("index-pop")
            .occlude()
            .absolute()
            .top(top)
            .right(s.px(8.))
            .w(s.px(340.))
            .p(s.px(10.))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_popup()))
            .border_1()
            .border_color(rgb(theme::line_popup()))
            .rounded(s.px(6.))
            .shadow_lg()
            .child(header)
            .child(
                div()
                    .id("index-pop-body")
                    .flex()
                    .flex_col()
                    .max_h(s.px(360.))
                    .overflow_y_scroll()
                    .child(body),
            )
            .when_some(footer, gpui::ParentElement::child);
        animate_popover("index-pop-enter", popover, top, s.px(SURFACE_RISE))
    }

    pub(super) fn render_index_header(s: Scale) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .pb(s.px(6.))
            .child(
                icons::database()
                    .size(s.px(13.))
                    .text_color(rgb(theme::accent())),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child("Project index"),
            )
            .into_any_element()
    }

    pub(super) fn render_index_body(&self, s: Scale, mono: &SharedString) -> AnyElement {
        let projects = &self.session.front.projects;
        let mut body = div().flex().flex_col().gap(s.px(8.)).min_w_0();
        if let Some(error) = self.index_error.as_deref() {
            body = body.child(
                div()
                    .px(s.px(4.))
                    .text_size(s.px(10.))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        if projects.is_empty() {
            body = body.child(
                div()
                    .px(s.px(4.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Associate a project before rebuilding the index"),
            );
        } else {
            for (index, path) in projects.iter().enumerate() {
                let status = self.index_report.as_ref().and_then(|report| {
                    report.projects.iter().find(|project| &project.path == path)
                });
                body = body.child(Self::render_index_project(s, mono, index, path, status));
            }
        }
        body.into_any_element()
    }

    pub(super) fn render_index_footer(
        &self,
        s: Scale,
        mono: &SharedString,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        if self.session.front.projects.is_empty() {
            return None;
        }
        let total_files: u32 = self.index_report.as_ref().map_or(0, |report| {
            report
                .projects
                .iter()
                .map(|project| project.indexed_files)
                .sum()
        });
        let total_bytes: u64 = self.index_report.as_ref().map_or(0, |report| {
            report
                .projects
                .iter()
                .map(|project| project.indexed_bytes)
                .sum()
        });
        let rebuild = with_tooltip(
            div()
                .id("index-rebuild-now")
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(4.))
                .px(s.px(7.))
                .py(s.px(4.))
                .rounded(s.px(4.))
                .border_1()
                .border_color(rgb(theme::line()))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.request_reindex();
                    this.kick_index_status_poll(cx);
                    cx.notify();
                }))
                .child(
                    icons::arrow_clockwise()
                        .size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.7)),
                )
                .child(
                    div()
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::fg_dim()))
                        .child("Rebuild"),
                ),
            "Rebuild the project index",
        );
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(s.px(6.))
                .mt(s.px(6.))
                .pt(s.px(6.))
                .border_t_1()
                .border_color(rgb(theme::line()))
                .child(
                    div()
                        .font_family(mono.clone())
                        .text_size(s.px(10.))
                        .text_color(rgb(theme::fg_faint()))
                        .child(format!(
                            "{total_files} files, {}",
                            format_index_bytes(total_bytes)
                        )),
                )
                .child(rebuild)
                .into_any_element(),
        )
    }

    pub(super) fn render_index_project(
        s: Scale,
        mono: &SharedString,
        index: usize,
        path: &str,
        status: Option<&ProjectIndexReport>,
    ) -> AnyElement {
        let state = status.map_or(ProjectIndexState::Missing, |status| status.state);
        let (state_label, state_color) = index_state_label(state);
        let mut card = div().flex().flex_col().gap(s.px(4.)).min_w_0();
        card = card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(6.))
                .min_w_0()
                .child(
                    icons::folder_simple()
                        .size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.55)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono.clone())
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::fg_dim()))
                        .child(path.to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(mono.clone())
                        .text_size(s.px(9.5))
                        .text_color(state_color)
                        .child(state_label),
                ),
        );
        let Some(status) = status else {
            return card.into_any_element();
        };
        if state == ProjectIndexState::Building {
            card = card.child(Self::render_index_progress(s, mono, index, status));
        } else {
            card = card.child(
                div()
                    .font_family(mono.clone())
                    .text_size(s.px(9.5))
                    .text_color(rgb(theme::fg_faint()))
                    .child(index_project_detail(status)),
            );
        }
        if !status.files.is_empty() {
            card = card.child(Self::render_index_tree(s, mono, index, &status.files));
        }
        card.into_any_element()
    }

    pub(super) fn render_index_progress(
        s: Scale,
        mono: &SharedString,
        index: usize,
        status: &ProjectIndexReport,
    ) -> AnyElement {
        let scanned = status.scanned_files;
        let text = if scanned == 0 {
            "Starting scan...".to_string()
        } else {
            format!("Scanning {scanned} files...")
        };
        div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .child(
                        icons::circle_notch()
                            .size(s.px(10.))
                            .text_color(rgb(theme::accent()))
                            .with_timed_transformation(
                                TimedTransformation::rotation(
                                    PREPARING_SPIN,
                                    Transformation::default(),
                                )
                                .with_max_fps(30.),
                            ),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(s.px(9.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(text),
                    ),
            )
            .child(Self::index_progress_bar(s, index))
            .into_any_element()
    }

    pub(super) fn index_progress_bar(s: Scale, index: usize) -> AnyElement {
        let width = s.px(72.);
        let travel = s.px(240.);
        let animation = Animation::new(INDEX_BAR_TRAVEL)
            .repeat_synced()
            .with_max_fps(30.);
        div()
            .relative()
            .h(s.px(3.))
            .w_full()
            .rounded_full()
            .bg(rgb(theme::line()))
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(0.))
                    .h_full()
                    .w(width)
                    .rounded_full()
                    .bg(rgb(theme::accent()))
                    .with_animation(
                        ("index-progress-bar", index),
                        animation,
                        move |bar, delta| bar.left(travel * delta),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_index_tree(
        s: Scale,
        mono: &SharedString,
        index: usize,
        files: &[String],
    ) -> AnyElement {
        let mut sorted: Vec<String> = files.to_vec();
        sorted.sort();
        let total = sorted.len();
        sorted.truncate(INDEX_TREE_FILES_MAX);
        let tree = build_index_tree(&sorted);
        let mut rows = Vec::new();
        let mut budget = INDEX_TREE_ROWS_MAX;
        push_index_tree_rows(s, mono, &tree, 0, &mut rows, &mut budget);
        let mut container = div()
            .id(SharedString::from(format!("index-tree-{index}")))
            .flex()
            .flex_col()
            .max_h(s.px(170.))
            .overflow_y_scroll()
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(theme::line()))
            .py(s.px(3.))
            .children(rows);
        if total > INDEX_TREE_FILES_MAX {
            container = container.child(
                div()
                    .px(s.px(6.))
                    .py(s.px(2.))
                    .font_family(mono.clone())
                    .text_size(s.px(9.))
                    .text_color(rgb(theme::fg_faint()))
                    .child(format!("Showing {INDEX_TREE_FILES_MAX} of {total} files")),
            );
        }
        container.into_any_element()
    }

    pub(super) fn render_usage_popover(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let slices = self.usage_slices();
        let rest = s.px(48.);
        let travel = s.px(SURFACE_RISE);
        let inset = text_column_inset(
            window.viewport_size().width.as_f32(),
            self.text_width_percent,
        );
        let right = inset + s.px(16.);
        div()
            .id("usage-pop")
            .occlude()
            .absolute()
            .bottom(rest)
            .right(right)
            .w(s.px(204.))
            .pt(s.px(10.))
            .px(s.px(10.))
            .pb(s.px(8.))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_popup()))
            .border_1()
            .border_color(rgb(theme::line_popup()))
            .rounded(s.px(6.))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(10.))
                    .child(Self::usage_donut(s, &slices, self.usage_percent()))
                    .child(Self::usage_legend(s, &mono, &slices)),
            )
            .child(self.usage_controls(s, cx))
            .child(Self::usage_actions(s, &mono, &slices, cx))
            .with_animation(
                "usage-pop-enter",
                Animation::new(SURFACE_FADE).with_easing(ease_out_quint()),
                move |this, delta| this.opacity(delta).bottom(rest - travel * (1. - delta)),
            )
            .into_any_element()
    }

    pub(super) fn usage_actions(
        s: Scale,
        mono: &SharedString,
        slices: &[sample::UsageSlice],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let tokens: u64 = slices.iter().map(|slice| slice.tokens).sum();
        let compact = with_tooltip(
            Self::small_icon_button(
                s,
                "usage-compact",
                icons::arrows_in(),
                tone(theme::fg(), 0.65),
            ),
            "Compact the context into a new session",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.compact_now(window, cx);
        }));
        let fork = with_tooltip(
            Self::small_icon_button(s, "usage-fork", icons::git_fork(), tone(theme::fg(), 0.65)),
            "Fork this session",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.fork_session(window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(s.px(6.))
            .mt(s.px(6.))
            .pt(s.px(6.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(
                div()
                    .font_family(mono.clone())
                    .text_size(s.px(10.))
                    .text_color(rgb(theme::fg_faint()))
                    .child(format!("~{tokens} tokens")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(compact)
                    .child(fork),
            )
            .into_any_element()
    }

    pub(super) fn usage_donut(s: Scale, slices: &[sample::UsageSlice], total: u8) -> AnyElement {
        let size = s.px(68.);
        let mut cumulative = 0_f32;
        // One Svg layer per slice because an Svg is a single-color alpha mask.
        let mut arcs: Vec<AnyElement> = Vec::with_capacity(slices.len());
        for slice in slices {
            let percent = f32::from(slice.percent);
            if percent > 0. {
                arcs.push(
                    usage_slice_arc(percent, cumulative)
                        .absolute()
                        .top_0()
                        .left_0()
                        .size(size)
                        .text_color(rgb(slice.kind.color()))
                        .into_any_element(),
                );
            }
            cumulative += percent;
        }
        div()
            .relative()
            .flex_none()
            .size(size)
            .child(
                usage_donut_track()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(size)
                    .text_color(rgb(theme::ring_track())),
            )
            .children(arcs)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::fg_strong()))
                    .child(format!("{total}%")),
            )
            .into_any_element()
    }

    pub(super) fn usage_legend(
        s: Scale,
        mono: &SharedString,
        slices: &[sample::UsageSlice],
    ) -> AnyElement {
        let mut left: Vec<AnyElement> = Vec::new();
        let mut right: Vec<AnyElement> = Vec::new();
        for (index, slice) in slices.iter().enumerate() {
            let item = Self::usage_legend_item(s, mono, index, slice);
            if index % 2 == 0 {
                left.push(item);
            } else {
                right.push(item);
            }
        }
        div()
            .flex()
            .flex_row()
            .gap(s.px(8.))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(s.px(4.))
                    .flex_1()
                    .min_w_0()
                    .children(left),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(s.px(4.))
                    .flex_1()
                    .min_w_0()
                    .children(right),
            )
            .into_any_element()
    }

    pub(super) fn usage_legend_item(
        s: Scale,
        mono: &SharedString,
        index: usize,
        slice: &sample::UsageSlice,
    ) -> AnyElement {
        let name = slice.kind.name();
        let color = slice.kind.color();
        let value = if slice.tiny {
            if slice.items == 1 {
                "1 item".to_string()
            } else {
                format!("{} items", slice.items)
            }
        } else {
            format!("{}%", slice.percent)
        };
        let row = div()
            .id(("legend", index))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .font_family(mono.clone())
            .text_size(s.px(10.))
            .text_color(rgb(theme::fg_dim()))
            .child(
                div()
                    .flex_none()
                    .size(s.px(6.))
                    .rounded(s.px(2.))
                    .bg(rgb(color)),
            )
            .child(
                usage_kind_icon(slice.kind)
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.55)),
            )
            .child(value);
        with_tooltip(row, name).into_any_element()
    }

    pub(super) fn usage_controls(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let auto_switch = with_tooltip(
            Self::switch_control(s, "auto-switch", self.settings.auto_compact),
            "Auto-compact the context",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.settings.auto_compact = !this.settings.auto_compact;
            cx.notify();
        }));
        let threshold = self.threshold_percent;
        div()
            .flex()
            .flex_col()
            .gap(s.px(6.))
            .mt(s.px(8.))
            .pt(s.px(8.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(7.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(
                        icons::arrows_in()
                            .size(s.px(12.))
                            .text_color(tone(theme::fg(), 0.6)),
                    )
                    .child(auto_switch)
                    .child(
                        div()
                            .w(s.px(30.))
                            .flex_none()
                            .text_right()
                            .font_family(mono.clone())
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child("Auto"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(7.))
                    .child(
                        icons::clock()
                            .size(s.px(12.))
                            .text_color(tone(theme::fg(), 0.6)),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Slider::new(&self.threshold)
                                .bg(rgb(theme::accent()))
                                .text_color(rgb(theme::accent())),
                        ),
                    )
                    .child(
                        div()
                            .w(s.px(30.))
                            .flex_none()
                            .text_right()
                            .font_family(mono)
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(format!("{threshold}%")),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn switch_control(s: Scale, id: &'static str, on: bool) -> Stateful<Div> {
        let track: Hsla = if on {
            tone(theme::accent(), 0.35)
        } else {
            rgb(theme::bg_active()).into()
        };
        let knob: Hsla = if on {
            rgb(theme::accent()).into()
        } else {
            rgb(theme::fg_dim()).into()
        };
        let offset = if on { 14. } else { 2. };
        div()
            .id(id)
            .relative()
            .flex_none()
            .w(s.px(26.))
            .h(s.px(14.))
            .rounded(s.px(8.))
            .bg(track)
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .top(s.px(2.))
                    .left(s.px(offset))
                    .size(s.px(10.))
                    .rounded(s.px(5.))
                    .bg(knob),
            )
    }
}
