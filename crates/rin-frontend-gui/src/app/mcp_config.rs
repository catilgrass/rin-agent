//! MCP configuration, status polling and MCP server rows.

use super::*;

pub(super) fn mcp_status_color(status: McpStatus) -> Hsla {
    match status {
        McpStatus::Connected => rgb(theme::green()).into(),
        McpStatus::Starting => rgb(theme::amber()).into(),
        McpStatus::Stopped => rgb(theme::red()).into(),
    }
}

pub(super) fn mcp_status_dot(s: Scale, status: McpStatus) -> Div {
    div()
        .flex_none()
        .size(s.px(6.))
        .rounded_full()
        .bg(mcp_status_color(status))
}

pub(super) fn mcp_status_icon(s: Scale, icon: Svg, status: McpStatus) -> Div {
    div()
        .relative()
        .flex_none()
        .size(s.px(12.))
        .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
        .child(
            mcp_status_dot(s, status)
                .absolute()
                .bottom(px(-1.))
                .right(px(-1.))
                .border_1()
                .border_color(rgb(theme::bg_chrome())),
        )
}

pub(super) const fn mcp_status_tip(status: McpStatus) -> &'static str {
    match status {
        McpStatus::Connected => "Connected. Drag into the context to add its MCP usage",
        McpStatus::Starting => "Starting. Drag into the context to add its MCP usage",
        McpStatus::Stopped => "Stopped. Drag into the context to add its MCP usage",
    }
}

impl RinView {
    pub(super) fn refresh_mcps(&mut self) {
        self.mcp_configs = mcp::load_configs();
        let names: BTreeSet<String> = self
            .mcp_configs
            .iter()
            .map(|config| config.name.clone())
            .collect();
        self.mcp_status.retain(|name, _| names.contains(name));
    }

    pub(super) fn start_mcp_status_poll(&mut self, cx: &Context<'_, Self>) {
        if self.runtime.mcp_poll_active {
            return;
        }
        self.runtime.mcp_poll_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(configs)) = this.update(cx, |view, _cx| {
                    if view.overlay != Overlay::Sessions {
                        view.runtime.mcp_poll_active = false;
                        return None;
                    }
                    Some(view.mcp_configs.clone())
                }) else {
                    break;
                };
                let statuses = if configs.is_empty() {
                    Vec::new()
                } else {
                    cx.background_executor()
                        .spawn(async move {
                            configs
                                .into_iter()
                                .map(|config| {
                                    let status = mcp::probe_status(&config);
                                    (config.name, status)
                                })
                                .collect::<Vec<_>>()
                        })
                        .await
                };
                let Ok(true) = this.update(cx, |view, cx| {
                    if view.overlay != Overlay::Sessions {
                        view.runtime.mcp_poll_active = false;
                        return false;
                    }
                    let statuses: Vec<(String, McpStatus)> = statuses
                        .into_iter()
                        .filter(|(name, _)| {
                            view.mcp_configs.iter().any(|config| &config.name == name)
                        })
                        .collect();
                    let same = view.mcp_status.len() == statuses.len()
                        && statuses
                            .iter()
                            .all(|(name, status)| view.mcp_status.get(name) == Some(status));
                    if !same {
                        view.mcp_status = statuses.into_iter().collect();
                        cx.notify();
                    }
                    true
                }) else {
                    break;
                };
                cx.background_executor().timer(MCP_STATUS_POLL).await;
            }
        })
        .detach();
    }

    pub(super) fn mcp_input(
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        placeholder: &'static str,
        value: &str,
        max_lines: usize,
    ) -> Entity<TextareaState> {
        let value = value.to_string();
        cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, max_lines)
                .placeholder(placeholder)
                .default_value(value)
        })
    }

    pub(super) fn open_mcp_form(
        &mut self,
        config: Option<McpConfig>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (editing, headers, name, url, start, stop, process, cwd) = match config {
            Some(config) => {
                let editing = Some(config.name.clone());
                (
                    editing,
                    config.headers,
                    config.name,
                    config.url,
                    config.start.unwrap_or_default(),
                    config.stop.unwrap_or_default(),
                    config.process.unwrap_or_default(),
                    config.cwd,
                )
            }
            None => (
                None,
                BTreeMap::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                "project".to_string(),
            ),
        };
        let name = Self::mcp_input(window, cx, "Name", &name, 1);
        let url = Self::mcp_input(window, cx, "HTTP address", &url, 2);
        let start = Self::mcp_input(window, cx, "Start command (optional)", &start, 2);
        let stop = Self::mcp_input(window, cx, "Stop command (optional)", &stop, 2);
        let process = Self::mcp_input(window, cx, "Process name (optional)", &process, 1);
        let cwd = Self::mcp_input(
            window,
            cx,
            "Working directory: project or absolute path",
            &cwd,
            2,
        );
        let mut subscriptions = Vec::new();
        for input in [&name, &url, &start, &stop, &process, &cwd] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _input, event: &InputEvent, window, cx| {
                    this.on_mcp_form_event(event, window, cx);
                },
            ));
        }
        name.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = None;
        self.mcp_form = Some(McpForm {
            editing,
            headers,
            name,
            url,
            start,
            stop,
            process,
            cwd,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub(super) fn on_mcp_form_event(
        &mut self,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_mcp_form(cx),
            InputEvent::Change => {
                if let Some(form) = self.mcp_form.as_mut() {
                    form.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    pub(super) fn set_mcp_form_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(form) = self.mcp_form.as_mut() {
            form.error = Some(message);
        }
        cx.notify();
    }

    pub(super) fn submit_mcp_form(&mut self, cx: &mut Context<'_, Self>) {
        let Some(form) = self.mcp_form.as_ref() else {
            return;
        };
        let text = |input: &Entity<TextareaState>| input.read(cx).value().trim().to_string();
        let non_empty = |value: String| (!value.is_empty()).then_some(value);
        let editing = form.editing.clone();
        let headers = form.headers.clone();
        let cwd = match text(&form.cwd) {
            value if value.is_empty() => "project".to_string(),
            value => value,
        };
        let config = McpConfig {
            name: text(&form.name),
            url: text(&form.url),
            headers,
            start: non_empty(text(&form.start)),
            stop: non_empty(text(&form.stop)),
            process: non_empty(text(&form.process)),
            cwd,
        };
        if let Err(errors) = mcp::validate_config(&config) {
            self.set_mcp_form_error(errors.join("; "), cx);
            return;
        }
        let result = editing.map_or_else(
            || create_config(&config),
            |previous| update_config(&previous, &config),
        );
        if let Err(error) = result {
            self.set_mcp_form_error(error, cx);
            return;
        }
        self.refresh_mcps();
        self.mcp_status.insert(config.name, McpStatus::Starting);
        self.mcp_form = None;
        cx.notify();
    }

    pub(super) fn on_stop_mcp(name: &str, cx: &Context<'_, Self>) {
        let name = name.to_string();
        let task_name = name.clone();
        let task = cx.background_spawn(async move { mcp::stop_server(&task_name) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let updated = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.mcp_status.insert(name, McpStatus::Stopped);
                    cx.notify();
                }
                Err(error) => {
                    view.show_error(format!("Cannot stop MCP server `{name}`: {error}"), cx);
                }
            });
            if let Err(error) = updated {
                eprintln!("rin: MCP stop update dropped: {error}");
            }
        })
        .detach();
    }

    pub(super) fn on_edit_mcp(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(config) = self
            .mcp_configs
            .iter()
            .find(|config| config.name == name)
            .cloned()
        else {
            self.show_error(format!("MCP server `{name}` does not exist"), cx);
            return;
        };
        self.open_mcp_form(Some(config), window, cx);
    }

    pub(super) fn on_delete_mcp(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        if let Err(error) = delete_config(name) {
            self.show_error(error, cx);
            return;
        }
        if self
            .mcp_form
            .as_ref()
            .is_some_and(|form| form.editing.as_deref() == Some(name))
        {
            self.mcp_form = None;
        }
        self.refresh_mcps();
        cx.notify();
    }

    pub(super) fn on_add_mcp(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        let name = name.to_string();
        if self.mcp_configs.iter().any(|config| config.name == name) {
            self.mcp_status.insert(name.clone(), McpStatus::Starting);
            cx.notify();
        }
        let projects = self.session.front.projects.clone();
        let session_path = self.current_session.clone();
        let task_name = name.clone();
        let task = cx.background_spawn(async move { mcp::usage_for_server(&task_name, &projects) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_add_mcp(&name, session_path.as_deref(), result, cx);
            }) {
                eprintln!("rin: MCP usage update dropped: {error}");
            }
        })
        .detach();
    }

    pub(super) fn finish_add_mcp(
        &mut self,
        name: &str,
        session_path: Option<&Path>,
        result: Result<String, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.current_session.as_deref() != session_path {
            return;
        }
        let body = match result {
            Ok(body) => body,
            Err(error) => {
                self.show_error(format!("Cannot add MCP usage for `{name}`: {error}"), cx);
                return;
            }
        };
        if self.mcp_configs.iter().any(|config| config.name == name) {
            self.mcp_status
                .insert(name.to_string(), McpStatus::Connected);
        }
        self.commit_edit(cx);
        let element = Element::new(ElementKind::Mcp, None, body).with_mcp(McpRef {
            server: name.to_string(),
        });
        let index = self
            .session
            .elements
            .iter()
            .take_while(|element| {
                matches!(
                    element.kind,
                    ElementKind::System | ElementKind::Skills | ElementKind::Mcp
                )
            })
            .count();
        self.insert_context_element(index, element);
        self.folds.clear();
        self.selected_options.clear();
        self.refresh_usage_tail();
        self.save_current_session(cx);
        self.overlay = Overlay::None;
        self.sheet_form = None;
        self.mcp_form = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        self.follow_tail();
        cx.notify();
    }
}
