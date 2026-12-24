//! Model and provider selection, configuration forms and assistant controls.

use super::overlays::{usage_arc, usage_track};
use super::*;

pub(super) fn custom_models_from_fetched(fetched: Vec<models::FetchedModel>) -> Vec<CustomModel> {
    fetched
        .into_iter()
        .map(|model| CustomModel {
            id: model.id,
            name: model.name,
            context_window: model.context_window,
        })
        .collect()
}

pub(super) fn provider_icon(name: &str) -> Svg {
    icons::provider(name).unwrap_or_else(icons::plugs_connected)
}

pub(super) fn context_label(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        let whole = tokens / 1_000_000;
        let tenths = (tokens % 1_000_000) / 100_000;
        if tenths == 0 {
            format!("{whole}M")
        } else {
            format!("{whole}.{tenths}M")
        }
    } else if tokens >= 1_000 {
        let whole = tokens / 1_000;
        let tenths = (tokens % 1_000) / 100;
        if tenths == 0 {
            format!("{whole}K")
        } else {
            format!("{whole}.{tenths}K")
        }
    } else {
        tokens.to_string()
    }
}

impl RinView {
    pub(super) fn on_threshold_event(&mut self, event: &SliderEvent, cx: &mut Context<'_, Self>) {
        if let SliderEvent::Change(value) = event {
            self.threshold_percent = format!("{:.0}", value.end()).parse().unwrap_or(80);
            cx.notify();
        }
    }

    pub(super) fn on_effort_pick(&mut self, effort: ReasoningEffort, cx: &mut Context<'_, Self>) {
        self.effort_menu = MenuState::Closed;
        if self.selection.effort != effort {
            self.selection.effort = effort;
            self.persist_selection(cx);
            self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
        }
        cx.notify();
    }

    pub(super) fn persist_models(&mut self) -> Result<(), String> {
        self.models.selected = Some(self.selection.clone());
        models::save_models_config(&self.models)
    }

    pub(super) fn persist_selection(&mut self, cx: &mut Context<'_, Self>) {
        if let Err(error) = self.persist_models() {
            self.show_error(error, cx);
        }
    }

    pub(super) fn context_window_tokens(&self) -> u64 {
        models::find_model(
            &self.models,
            &self.selection.provider,
            &self.selection.model,
        )
        .map_or_else(
            || u64::from(models::DEFAULT_CONTEXT_WINDOW),
            |entry| u64::from(entry.context_window),
        )
    }

    pub(super) fn model_picker_shows(&self, entry: &ModelEntry) -> bool {
        if entry.provider == self.selection.provider {
            return true;
        }
        models::builtin_provider(&entry.provider).is_none_or(|provider| {
            provider.id == "deepseek" || models::builtin_api_key(&self.models, provider).is_some()
        })
    }

    pub(super) fn on_model_pick(
        &mut self,
        provider: String,
        model: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.model_picker = MenuState::Closed;
        self.effort_menu = MenuState::Closed;
        if self.selection.provider == provider && self.selection.model == model {
            cx.notify();
            return;
        }
        self.selection.provider = provider;
        self.selection.model = model;
        self.persist_selection(cx);
        self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
        cx.notify();
    }

    pub(super) fn on_toggle_provider_form(
        &mut self,
        kind: ProviderFormKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_form
            .as_ref()
            .is_some_and(|form| form.kind == kind)
        {
            self.provider_form = None;
            cx.notify();
            return;
        }
        let name = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Provider name")
                .default_value(kind.default_name())
        });
        let base_url = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("Base URL")
                .default_value(kind.default_base_url())
        });
        let api_key = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder("API key, optional for local endpoints")
        });
        let mut subscriptions = Vec::new();
        for input in [&name, &base_url, &api_key] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    this.on_provider_form_event(input, event, window, cx);
                },
            ));
        }
        api_key.update(cx, |state, cx| state.focus(window, cx));
        let id = self.next_form_id;
        self.next_form_id = self.next_form_id.wrapping_add(1).max(1);
        self.provider_form = Some(ProviderForm {
            id,
            kind,
            name,
            base_url,
            api_key,
            fetching: false,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub(super) fn on_provider_form_event(
        &mut self,
        _input: &Entity<TextareaState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_provider_form(cx),
            InputEvent::Change => {
                if let Some(form) = self.provider_form.as_mut() {
                    form.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    pub(super) fn submit_provider_form(&mut self, cx: &mut Context<'_, Self>) {
        let Some(form) = self.provider_form.as_ref() else {
            return;
        };
        if form.fetching {
            return;
        }
        let id = form.id;
        let kind = form.kind;
        let name = form.name.read(cx).value().trim().to_string();
        let base_url = form.base_url.read(cx).value().trim().to_string();
        let key_value = form.api_key.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.set_provider_form_error("Provider name is required".to_string(), cx);
            return;
        }
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            self.set_provider_form_error(
                "Base URL must start with http:// or https://".to_string(),
                cx,
            );
            return;
        }
        if let Some(form) = self.provider_form.as_mut() {
            form.fetching = true;
            form.error = None;
        }
        cx.notify();
        let api_key = (!key_value.is_empty()).then_some(key_value);
        let draft = ProviderDraft {
            id,
            name,
            kind,
            base_url,
            api_key,
        };
        let protocol = draft.kind.protocol();
        let request_base = draft.base_url.clone();
        let request_key = draft.api_key.clone();
        let task = cx.background_spawn(async move {
            models::fetch_models(protocol, &request_base, request_key.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_provider_form(&draft, result, cx);
            }) {
                eprintln!("rin: provider form update dropped: {error}");
            }
        })
        .detach();
    }

    pub(super) fn finish_provider_form(
        &mut self,
        draft: &ProviderDraft,
        result: Result<Vec<models::FetchedModel>, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_form
            .as_ref()
            .is_none_or(|form| form.id != draft.id)
        {
            return;
        }
        match result {
            Ok(fetched) if fetched.is_empty() => {
                if let Some(form) = self.provider_form.as_mut() {
                    form.fetching = false;
                    form.error = Some("The endpoint returned no models".to_string());
                }
                cx.notify();
            }
            Ok(fetched) => {
                self.provider_form = None;
                let id = models::unique_provider_id(&draft.name, &self.models);
                let custom = CustomProvider {
                    id: id.clone(),
                    name: draft.name.clone(),
                    protocol: draft.kind.protocol(),
                    base_url: draft.base_url.clone(),
                    api_key: draft.api_key.clone(),
                    models: custom_models_from_fetched(fetched),
                };
                let first_model = custom.models.first().map(|model| model.id.clone());
                self.models.providers.push(custom);
                if let Some(model) = first_model {
                    self.selection = ModelSelection {
                        provider: id,
                        model,
                        effort: self.selection.effort,
                    };
                }
                self.persist_selection(cx);
                self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
                cx.notify();
            }
            Err(error) => {
                if let Some(form) = self.provider_form.as_mut() {
                    form.fetching = false;
                    form.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn set_provider_form_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if let Some(form) = self.provider_form.as_mut() {
            form.error = Some(message);
        }
        cx.notify();
    }

    pub(super) fn set_provider_editor_error(
        &mut self,
        message: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(editor) = self.provider_editor.as_mut() {
            editor.error = Some(message);
        }
        cx.notify();
    }

    pub(super) fn on_toggle_builtin_editor(
        &mut self,
        provider: &'static models::BuiltInProvider,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_editor
            .as_ref()
            .is_some_and(|editor| editor.provider == provider.id)
        {
            self.provider_editor = None;
            cx.notify();
            return;
        }
        let saved = self
            .models
            .builtin
            .get(provider.id)
            .and_then(|settings| settings.api_key.clone())
            .unwrap_or_default();
        let api_key = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder(format!(
                    "API key or {} environment variable",
                    provider.api_key_env
                ))
                .default_value(saved)
        });
        let subscription = cx.subscribe_in(
            &api_key,
            window,
            |this, _input, event: &InputEvent, _window, cx| {
                this.on_provider_editor_event(event, cx);
            },
        );
        api_key.update(cx, |state, cx| state.focus(window, cx));
        let id = self.next_form_id;
        self.next_form_id = self.next_form_id.wrapping_add(1).max(1);
        self.provider_editor = Some(BuiltInEditor {
            id,
            provider: provider.id,
            api_key,
            fetching: false,
            error: None,
            _subscriptions: vec![subscription],
        });
        cx.notify();
    }

    pub(super) fn on_provider_editor_event(
        &mut self,
        event: &InputEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_builtin_editor(cx),
            InputEvent::Change => {
                if let Some(editor) = self.provider_editor.as_mut() {
                    editor.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    pub(super) fn submit_builtin_editor(&mut self, cx: &mut Context<'_, Self>) {
        let Some(editor) = self.provider_editor.as_ref() else {
            return;
        };
        if editor.fetching {
            return;
        }
        let Some(provider) = models::builtin_provider(editor.provider) else {
            return;
        };
        let id = editor.id;
        let key = editor.api_key.read(cx).value().trim().to_string();
        let api_key = (!key.is_empty()).then_some(key);
        if let Some(settings) = self.models.builtin.get_mut(provider.id) {
            settings.api_key.clone_from(&api_key);
        } else if api_key.is_some() {
            self.models.builtin.insert(
                provider.id.to_string(),
                BuiltInConfig {
                    api_key: api_key.clone(),
                    models: Vec::new(),
                },
            );
        }
        if self
            .models
            .builtin
            .get(provider.id)
            .is_some_and(|settings| settings.api_key.is_none() && settings.models.is_empty())
        {
            self.models.builtin.remove(provider.id);
        }
        if let Err(error) = self.persist_models() {
            self.set_provider_editor_error(error, cx);
            return;
        }
        let request_key = api_key
            .clone()
            .or_else(|| models::builtin_env_key(provider));
        if let Some(editor) = self.provider_editor.as_mut() {
            editor.fetching = true;
            editor.error = None;
        }
        cx.notify();
        let draft = BuiltInDraft {
            id,
            provider: provider.id,
            api_key,
        };
        let task = cx.background_spawn(async move {
            models::fetch_models(provider.protocol, provider.base_url, request_key.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_builtin_fetch(&draft, result, cx);
            }) {
                eprintln!("rin: provider editor update dropped: {error}");
            }
        })
        .detach();
    }

    pub(super) fn finish_builtin_fetch(
        &mut self,
        draft: &BuiltInDraft,
        result: Result<Vec<models::FetchedModel>, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_editor
            .as_ref()
            .is_none_or(|editor| editor.id != draft.id)
        {
            return;
        }
        match result {
            Ok(fetched) if fetched.is_empty() => {
                self.set_provider_editor_error("The endpoint returned no models".to_string(), cx);
            }
            Ok(fetched) => {
                let Some(provider) = models::builtin_provider(draft.provider) else {
                    return;
                };
                let merged = models::merge_builtin_models(provider, fetched);
                let entry = self
                    .models
                    .builtin
                    .entry(provider.id.to_string())
                    .or_default();
                entry.api_key.clone_from(&draft.api_key);
                entry.models = merged;
                let missing_selection = self.selection.provider == provider.id
                    && models::find_model(
                        &self.models,
                        &self.selection.provider,
                        &self.selection.model,
                    )
                    .is_none();
                let next_model = missing_selection
                    .then(|| models::provider_models(&self.models, provider))
                    .and_then(|entries| entries.into_iter().next())
                    .map(|entry| entry.model);
                let selection_changed = next_model.is_some();
                if let Some(model) = next_model {
                    self.selection.model = model;
                }
                match self.persist_models() {
                    Ok(()) => {
                        self.provider_editor = None;
                        if selection_changed {
                            self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
                        }
                        cx.notify();
                    }
                    Err(error) => self.set_provider_editor_error(error, cx),
                }
            }
            Err(error) => self.set_provider_editor_error(error, cx),
        }
    }

    pub(super) fn refresh_custom_provider(
        &mut self,
        provider_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(provider) = self
            .models
            .providers
            .iter()
            .find(|provider| provider.id == provider_id)
        else {
            return;
        };
        if self
            .provider_refresh
            .as_ref()
            .is_some_and(|refresh| refresh.fetching)
        {
            return;
        }
        let protocol = provider.protocol;
        let base_url = provider.base_url.clone();
        let api_key = provider.api_key.clone();
        let id = provider.id.clone();
        self.provider_refresh = Some(ProviderRefresh {
            provider: id.clone(),
            fetching: true,
            error: None,
        });
        cx.notify();
        let task = cx.background_spawn(async move {
            models::fetch_models(protocol, &base_url, api_key.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            if let Err(error) = this.update(cx, |view, cx| {
                view.finish_custom_refresh(&id, result, cx);
            }) {
                eprintln!("rin: provider refresh update dropped: {error}");
            }
        })
        .detach();
    }

    pub(super) fn finish_custom_refresh(
        &mut self,
        provider_id: &str,
        result: Result<Vec<models::FetchedModel>, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .provider_refresh
            .as_ref()
            .is_none_or(|refresh| refresh.provider != provider_id)
        {
            return;
        }
        match result {
            Ok(fetched) if fetched.is_empty() => {
                if let Some(refresh) = self.provider_refresh.as_mut() {
                    refresh.fetching = false;
                    refresh.error = Some("The endpoint returned no models".to_string());
                }
                cx.notify();
            }
            Ok(fetched) => {
                let new_models = custom_models_from_fetched(fetched);
                let first_model = new_models.first().map(|model| model.id.clone());
                let Some(provider) = self
                    .models
                    .providers
                    .iter_mut()
                    .find(|provider| provider.id == provider_id)
                else {
                    self.provider_refresh = None;
                    cx.notify();
                    return;
                };
                provider.models = new_models;
                let missing_selection = self.selection.provider == provider_id
                    && models::find_model(
                        &self.models,
                        &self.selection.provider,
                        &self.selection.model,
                    )
                    .is_none();
                let next_model = missing_selection.then_some(first_model).flatten();
                let selection_changed = next_model.is_some();
                if let Some(model) = next_model {
                    self.selection.model = model;
                }
                self.provider_refresh = None;
                self.persist_selection(cx);
                if selection_changed {
                    self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
                }
                cx.notify();
            }
            Err(error) => {
                if let Some(refresh) = self.provider_refresh.as_mut() {
                    refresh.fetching = false;
                    refresh.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn remove_custom_provider(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        let before = self.models.providers.len();
        self.models.providers.retain(|provider| provider.id != id);
        if self.models.providers.len() == before {
            return;
        }
        if self
            .provider_refresh
            .as_ref()
            .is_some_and(|refresh| refresh.provider == id)
        {
            self.provider_refresh = None;
        }
        if self.selection.provider == id {
            let fallback = models::default_selection();
            self.selection = ModelSelection {
                provider: fallback.provider,
                model: fallback.model,
                effort: self.selection.effort,
            };
        }
        self.persist_selection(cx);
        self.refresh_tail_item(CONTEXT_ASSISTANT_ITEM);
        cx.notify();
    }

    pub(super) fn render_assistant_config(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let body = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(8.))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap(s.px(5.))
                    .child(
                        icons::caret_right()
                            .size(s.px(9.))
                            .text_color(tone(theme::fg(), 0.45)),
                    )
                    .child(
                        div()
                            .text_size(s.px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tone(theme::fg(), 0.6))
                            .child("Assistant"),
                    ),
            )
            .child(self.render_assistant_model_row(s, cx));
        let gutter = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(s.px(28.))
            .pt(s.px(3.))
            .child(
                icons::sparkle()
                    .size(s.px(14.))
                    .text_color(tone(theme::fg(), 0.55)),
            );
        let popup = self
            .model_picker
            .is_open()
            .then(|| self.render_model_picker(s, cx));
        Self::element_row(
            s,
            SharedString::from("assistant-config"),
            gutter.into_any_element(),
            Vec::new(),
            body.into_any_element(),
            None,
            popup,
        )
    }

    pub(super) fn render_assistant_model_row(
        &self,
        s: Scale,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let entry = models::find_model(
            &self.models,
            &self.selection.provider,
            &self.selection.model,
        );
        let model_label = entry.as_ref().map_or_else(
            || self.selection.model.clone(),
            |entry| entry.model_name.clone(),
        );
        let icon = entry.as_ref().map_or_else(
            || provider_icon("custom"),
            |entry| provider_icon(entry.icon),
        );
        let open = self.model_picker.is_open();
        let pick = div()
            .id("model-pick")
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .px(s.px(5.))
            .py(s.px(1.))
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(if open {
                theme::line_focus()
            } else {
                theme::line()
            }))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.model_picker = this.model_picker.toggle();
                this.effort_menu = MenuState::Closed;
                cx.notify();
            }))
            .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.65)))
            .child(
                div()
                    .text_size(s.px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(model_label),
            )
            .child(
                icons::caret_down()
                    .size(s.px(9.))
                    .text_color(tone(theme::fg(), 0.5)),
            );
        let gear = with_tooltip(
            Self::small_icon_button(
                s,
                "model-config-btn",
                icons::gear_six(),
                tone(theme::fg(), 0.55),
            ),
            "Configure models",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.model_picker = MenuState::Closed;
            this.effort_menu = MenuState::Closed;
            this.toggle_overlay(Overlay::Models, window, cx);
        }));
        let usage = with_tooltip(
            Self::usage_button(s, self.usage_percent())
                .when(self.overlay == Overlay::Usage, |button| {
                    button.bg(rgb(theme::bg_hover()))
                }),
            "Context usage",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.toggle_overlay(Overlay::Usage, window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .flex_1()
            .min_w_0()
            .child(pick)
            .child(self.render_assistant_think_select(s, cx))
            .child(gear)
            .child(div().flex_1())
            .child(usage)
            .into_any_element()
    }

    pub(super) fn render_assistant_think_select(
        &self,
        s: Scale,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let effort = self.selection.effort;
        let open = self.effort_menu.is_open();
        let choose = div()
            .id("effort-pick")
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(3.))
            .px(s.px(5.))
            .py(s.px(1.))
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(if open {
                theme::line_focus()
            } else {
                theme::line()
            }))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.effort_menu = this.effort_menu.toggle();
                this.model_picker = MenuState::Closed;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(s.px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(effort.name()),
            )
            .child(
                icons::caret_down()
                    .size(s.px(9.))
                    .text_color(tone(theme::fg(), 0.5)),
            );
        let menu = open.then(|| self.render_effort_menu(s, cx));
        div()
            .relative()
            .child(choose)
            .when_some(menu, gpui::ParentElement::child)
            .into_any_element()
    }

    pub(super) fn render_effort_menu(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let effort = self.selection.effort;
        let rows = ReasoningEffort::ALL.into_iter().map(|option| {
            let selected = option == effort;
            div()
                .id(SharedString::from(format!(
                    "effort-choice-{}",
                    option.wire()
                )))
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(5.))
                .w_full()
                .px(s.px(7.))
                .py(s.px(5.))
                .rounded(s.px(4.))
                .cursor_pointer()
                .when(selected, |row| row.bg(tone(theme::accent(), 0.16)))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.on_effort_pick(option, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(s.px(11.5))
                        .text_color(rgb(if selected {
                            theme::fg_strong()
                        } else {
                            theme::fg()
                        }))
                        .child(option.name()),
                )
                .when(selected, |row| {
                    row.child(
                        icons::check()
                            .size(s.px(11.))
                            .text_color(rgb(theme::accent())),
                    )
                })
        });
        div()
            .id("effort-menu")
            .occlude()
            .absolute()
            .bottom_full()
            .left_0()
            .mb(s.px(4.))
            .w(s.px(92.))
            .flex()
            .flex_col()
            .gap(s.px(1.))
            .p(s.px(4.))
            .rounded(s.px(6.))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .bg(rgb(theme::bg_raised()))
            .shadow_lg()
            .children(rows)
            .into_any_element()
    }

    pub(super) fn render_model_picker(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let rows = models::available_models(&self.models)
            .into_iter()
            .filter(|entry| self.model_picker_shows(entry))
            .map(|entry| {
                let selected = entry.provider == self.selection.provider
                    && entry.model == self.selection.model;
                let provider = entry.provider.clone();
                let model = entry.model.clone();
                let icon = provider_icon(entry.icon);
                div()
                    .id(SharedString::from(format!(
                        "model-pick-{}-{}",
                        entry.provider, entry.model
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .w_full()
                    .px(s.px(7.))
                    .py(s.px(5.))
                    .rounded(s.px(4.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(tone(theme::accent(), 0.16)))
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.on_model_pick(provider.clone(), model.clone(), cx);
                    }))
                    .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.6)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(s.px(11.5))
                            .text_color(rgb(if selected {
                                theme::fg_strong()
                            } else {
                                theme::fg()
                            }))
                            .child(entry.model_name),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(mono.clone())
                            .text_size(s.px(9.5))
                            .text_color(tone(theme::fg(), 0.4))
                            .child(entry.provider_name),
                    )
                    .when(selected, |row| {
                        row.child(
                            icons::check()
                                .size(s.px(11.))
                                .text_color(rgb(theme::accent())),
                        )
                    })
            });
        div()
            .id("model-picker")
            .occlude()
            .absolute()
            .bottom_full()
            .left(s.px(38.))
            .mb(s.px(4.))
            .w(s.px(280.))
            .max_h(s.px(280.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(s.px(1.))
            .p(s.px(4.))
            .rounded(s.px(6.))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .bg(rgb(theme::bg_raised()))
            .shadow_lg()
            .children(rows)
            .into_any_element()
    }

    pub(super) fn render_models_sheet(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let mut body = div().flex().flex_col().gap(s.px(3.)).px(s.px(4.)).child(
            div()
                .flex()
                .flex_row()
                .gap(s.px(4.))
                .px(s.px(4.))
                .pt(s.px(2.))
                .pb(s.px(4.))
                .child(self.provider_form_button(s, ProviderFormKind::Anthropic, cx))
                .child(self.provider_form_button(s, ProviderFormKind::OpenAi, cx)),
        );
        if self.provider_form.is_some() {
            body = body.child(self.render_provider_form(s, cx));
        }
        body = body.child(Self::provider_section_label(s, "Built-in providers"));
        for provider in models::builtin_providers() {
            body = body.child(self.render_builtin_provider(s, provider, cx));
        }
        if !self.models.providers.is_empty() {
            body = body.child(Self::provider_section_label(s, "Custom providers"));
            for provider in &self.models.providers {
                body = body.child(self.render_custom_provider(s, provider, cx));
            }
        }
        Self::sheet_frame(
            s,
            s.px(340.),
            icons::gear_six(),
            "Models",
            body.into_any_element(),
            None,
            cx,
        )
    }

    pub(super) fn provider_form_button(
        &self,
        s: Scale,
        kind: ProviderFormKind,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active = self
            .provider_form
            .as_ref()
            .is_some_and(|form| form.kind == kind);
        let button = div()
            .id(SharedString::from(format!(
                "new-provider-{}",
                kind.icon_key()
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .flex_1()
            .min_w_0()
            .px(s.px(6.))
            .py(s.px(4.))
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(if active {
                theme::line_focus()
            } else {
                theme::line()
            }))
            .when(active, |button| button.bg(tone(theme::accent(), 0.16)))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                this.on_toggle_provider_form(kind, window, cx);
            }))
            .child(
                provider_icon(kind.icon_key())
                    .size(s.px(12.))
                    .text_color(tone(theme::fg(), 0.7)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg()))
                    .child(kind.button_label()),
            );
        with_tooltip(
            button,
            match kind {
                ProviderFormKind::Anthropic => "Add an Anthropic-compatible provider",
                ProviderFormKind::OpenAi => "Add an OpenAI-compatible provider",
            },
        )
        .into_any_element()
    }

    pub(super) fn provider_section_label(s: Scale, text: &'static str) -> AnyElement {
        div()
            .px(s.px(10.))
            .pt(s.px(6.))
            .pb(s.px(2.))
            .text_size(s.px(9.5))
            .text_color(tone(theme::fg(), 0.4))
            .child(text)
            .into_any_element()
    }

    pub(super) fn render_builtin_provider(
        &self,
        s: Scale,
        provider: &'static models::BuiltInProvider,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active = self
            .provider_editor
            .as_ref()
            .is_some_and(|editor| editor.provider == provider.id);
        let configure = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("configure-provider-{}", provider.id)),
                icons::gear_six(),
                tone(theme::fg(), if active { 0.85 } else { 0.45 }),
            ),
            "API key and models",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            this.on_toggle_builtin_editor(provider, window, cx);
        }));
        let header = Self::provider_header(
            s,
            provider.icon,
            provider.name,
            provider.protocol,
            provider.base_url,
            vec![configure.into_any_element()],
            cx,
        );
        let mut block = div().flex().flex_col().pt(s.px(4.)).child(header);
        if active {
            block = block.child(self.render_builtin_editor(s, provider, cx));
        }
        let configured = models::builtin_api_key(&self.models, provider).is_some();
        let show_models = configured
            || self.selection.provider == provider.id
            || self
                .models
                .builtin
                .get(provider.id)
                .is_some_and(|settings| !settings.models.is_empty());
        if show_models {
            for entry in models::provider_models(&self.models, provider) {
                block = block.child(self.render_model_choice(s, entry, cx));
            }
        } else {
            block = block.child(
                div()
                    .px(s.px(12.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_faint()))
                    .child("Add an API key to fetch models"),
            );
        }
        block.into_any_element()
    }

    pub(super) fn render_builtin_editor(
        &self,
        s: Scale,
        provider: &models::BuiltInProvider,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(editor) = self.provider_editor.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let busy = editor.fetching;
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "builtin-confirm",
                if busy { icons::clock() } else { icons::check() },
                rgb(theme::accent()).into(),
            ),
            "Save API key and fetch models",
        );
        let confirm = if busy {
            confirm
        } else {
            confirm.on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.submit_builtin_editor(cx);
            }))
        };
        let cancel = with_tooltip(
            Self::small_icon_button(s, "builtin-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.provider_editor = None;
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .mx(s.px(4.))
            .mb(s.px(6.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(format!(
                        "API key. Leave blank to use {}. Saving fetches models from the endpoint.",
                        provider.api_key_env
                    )),
            )
            .child(Self::provider_field(s, &mono, "API key", &editor.api_key))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .child(cancel)
                    .child(confirm),
            );
        if busy {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Fetching models..."),
            );
        }
        if let Some(error) = editor.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn render_custom_provider(
        &self,
        s: Scale,
        provider: &CustomProvider,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let provider_id = provider.id.clone();
        let refresh_id = provider.id.clone();
        let refreshing = self
            .provider_refresh
            .as_ref()
            .is_some_and(|refresh| refresh.provider == provider.id && refresh.fetching);
        let refresh = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("refresh-provider-{}", provider.id)),
                if refreshing {
                    icons::clock()
                } else {
                    icons::lightning()
                },
                tone(theme::fg(), 0.45),
            ),
            "Fetch models",
        );
        let refresh = if refreshing {
            refresh
        } else {
            refresh.on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.refresh_custom_provider(&refresh_id, cx);
            }))
        };
        let remove = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("remove-provider-{}", provider.id)),
                icons::trash(),
                tone(theme::fg(), 0.45),
            ),
            "Remove provider",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
            this.remove_custom_provider(&provider_id, cx);
        }));
        let header = Self::provider_header(
            s,
            "custom",
            &provider.name,
            provider.protocol,
            &provider.base_url,
            vec![refresh.into_any_element(), remove.into_any_element()],
            cx,
        );
        let mut block = div().flex().flex_col().pt(s.px(4.)).child(header);
        if let Some(status) = self.render_provider_refresh_status(s, &provider.id) {
            block = block.child(status);
        }
        if provider.models.is_empty() {
            block = block.child(
                div()
                    .px(s.px(12.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_faint()))
                    .child("No models"),
            );
        }
        for model in &provider.models {
            let entry = ModelEntry {
                provider: provider.id.clone(),
                provider_name: provider.name.clone(),
                icon: "custom",
                protocol: provider.protocol,
                model: model.id.clone(),
                model_name: model
                    .name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| model.id.clone()),
                context_window: if model.context_window == 0 {
                    models::DEFAULT_CONTEXT_WINDOW
                } else {
                    model.context_window
                },
            };
            block = block.child(self.render_model_choice(s, entry, cx));
        }
        block.into_any_element()
    }

    pub(super) fn render_provider_refresh_status(
        &self,
        s: Scale,
        provider_id: &str,
    ) -> Option<AnyElement> {
        let refresh = self
            .provider_refresh
            .as_ref()
            .filter(|refresh| refresh.provider == provider_id)?;
        if refresh.fetching {
            return Some(
                div()
                    .px(s.px(12.))
                    .py(s.px(4.))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Fetching models...")
                    .into_any_element(),
            );
        }
        refresh.error.as_deref().map(|error| {
            div()
                .px(s.px(12.))
                .py(s.px(4.))
                .text_size(s.px(10.5))
                .text_color(tone(theme::red(), 0.95))
                .child(error.to_string())
                .into_any_element()
        })
    }

    pub(super) fn provider_header(
        s: Scale,
        icon: &str,
        name: &str,
        protocol: ModelProtocol,
        base_url: &str,
        actions: Vec<AnyElement>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .px(s.px(6.))
            .py(s.px(3.))
            .child(
                provider_icon(icon)
                    .size(s.px(14.))
                    .text_color(tone(theme::fg(), 0.7)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(s.px(1.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(s.px(5.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(s.px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::fg_strong()))
                                    .child(name.to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(s.px(9.5))
                                    .text_color(tone(theme::fg(), 0.45))
                                    .child(protocol.label()),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(mono)
                            .text_size(s.px(9.5))
                            .text_color(tone(theme::fg(), 0.4))
                            .child(base_url.to_string()),
                    ),
            )
            .children(actions)
            .into_any_element()
    }

    pub(super) fn render_model_choice(
        &self,
        s: Scale,
        entry: ModelEntry,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let selected =
            self.selection.provider == entry.provider && self.selection.model == entry.model;
        let provider = entry.provider.clone();
        let model = entry.model.clone();
        let mono = theme::mono(cx);
        let icon = provider_icon(entry.icon);
        div()
            .id(SharedString::from(format!(
                "model-row-{}-{}",
                entry.provider, entry.model
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .w_full()
            .px(s.px(8.))
            .py(s.px(4.))
            .rounded(s.px(4.))
            .cursor_pointer()
            .when(selected, |row| row.bg(tone(theme::accent(), 0.16)))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.on_model_pick(provider.clone(), model.clone(), cx);
            }))
            .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.6)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(s.px(11.5))
                            .text_color(rgb(if selected {
                                theme::fg_strong()
                            } else {
                                theme::fg()
                            }))
                            .child(entry.model_name),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(s.px(9.5))
                            .text_color(tone(theme::fg(), 0.4))
                            .child(entry.model),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(mono)
                    .text_size(s.px(9.5))
                    .text_color(tone(theme::fg(), 0.4))
                    .child(context_label(entry.context_window)),
            )
            .when(selected, |row| {
                row.child(
                    icons::check()
                        .size(s.px(11.))
                        .text_color(rgb(theme::accent())),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_provider_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.provider_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let busy = form.fetching;
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "provider-create",
                if busy { icons::clock() } else { icons::check() },
                rgb(theme::accent()).into(),
            ),
            "Fetch models and create",
        );
        let confirm = if busy {
            confirm
        } else {
            confirm.on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.submit_provider_form(cx);
            }))
        };
        let cancel = with_tooltip(
            Self::small_icon_button(s, "provider-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.provider_form = None;
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .mx(s.px(4.))
            .mb(s.px(6.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_editor()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child(format!(
                        "New {} provider. Models are fetched from the endpoint.",
                        form.kind.protocol().label()
                    )),
            )
            .child(Self::provider_field(s, &mono, "Name", &form.name))
            .child(Self::provider_field(s, &mono, "Base URL", &form.base_url))
            .child(Self::provider_field(s, &mono, "API key", &form.api_key))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .child(cancel)
                    .child(confirm),
            );
        if busy {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .child("Fetching models..."),
            );
        }
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn provider_field(
        s: Scale,
        mono: &SharedString,
        label: &'static str,
        input: &Entity<TextareaState>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .child(
                div()
                    .text_size(s.px(10.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(label),
            )
            .child(
                div()
                    .px(s.px(5.))
                    .py(s.px(3.))
                    .rounded(s.px(4.))
                    .bg(rgb(theme::bg_editor()))
                    .border_1()
                    .border_color(rgb(theme::line()))
                    .child(
                        Textarea::new(input)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .font_family(mono.clone())
                            .text_size(s.px(11.))
                            .line_height(s.px(18.))
                            .text_color(rgb(theme::fg_strong())),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn usage_button(s: Scale, percent: u8) -> Stateful<Div> {
        let ring = s.px(15.);
        div()
            .id("assistant-usage")
            .size(s.px(26.))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .rounded(s.px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .active(|style| style.bg(rgb(theme::bg_active())))
            .child(
                div()
                    .relative()
                    .size(ring)
                    .child(
                        usage_track()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size(ring)
                            .text_color(rgb(theme::ring_track())),
                    )
                    .child(
                        usage_arc(percent)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size(ring)
                            .text_color(rgb(theme::accent())),
                    ),
            )
    }
}
