//! Top bar, title bar drag, window controls and metadata row.

use super::overlays::permission_icon;
use super::window::text_column_inset;
use super::*;

impl RinView {
    pub(super) fn parent_session_name(&self) -> String {
        self.current_session
            .as_ref()
            .and_then(|path| path.file_stem())
            .map_or_else(
                || self.session_title(),
                |stem| stem.to_string_lossy().into_owned(),
            )
    }

    pub(super) fn session_title(&self) -> String {
        self.session
            .front
            .desc
            .clone()
            .or_else(|| {
                self.current_session
                    .as_ref()
                    .and_then(|path| path.file_stem())
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "rin".to_string())
    }

    pub(super) fn render_top_bar(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let title = self.session_title();
        let (perm_icon, perm_color) = permission_icon(self.session.front.permission);
        let tree = with_tooltip(
            Self::icon_button(
                s,
                "top-tree",
                icons::tree_structure(),
                tone(theme::fg(), 0.6),
            )
            .when(self.overlay == Overlay::Sessions, |button| {
                button.bg(rgb(theme::bg_hover()))
            }),
            "Sessions",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.toggle_overlay(Overlay::Sessions, window, cx);
        }));
        let perm = with_tooltip(
            Self::icon_button(s, "top-perm", perm_icon(), perm_color)
                .when(self.overlay == Overlay::Permissions, |button| {
                    button.bg(rgb(theme::bg_hover()))
                }),
            "Permissions",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.toggle_overlay(Overlay::Permissions, window, cx);
        }));
        let reindex = self.reindex_button(cx);
        let theme_button = self.theme_button(cx);
        let request = self.request_button(cx);
        let shows_frame = !cfg!(target_os = "linux")
            || matches!(window.window_decorations(), Decorations::Client { .. });
        let show_controls = self.window_style != WindowStyle::TilingWm && shows_frame;
        let drag_enabled = if cfg!(target_os = "linux") {
            self.window_style != WindowStyle::TilingWm && shows_frame
        } else {
            true
        };
        let mac = show_controls && self.window_style == WindowStyle::Mac;
        let windows = show_controls && self.window_style == WindowStyle::Windows;
        let start_controls = mac.then(|| Self::render_mac_controls(s, cx));
        let end_controls = windows.then(|| Self::render_windows_controls(s, window, cx));
        let drag = Self::render_title_drag(s, title, drag_enabled, cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(36.))
            .flex_none()
            .pl(s.px(if mac { 10. } else { 8. }))
            .when(!windows, |this| this.pr(s.px(8.)))
            .bg(rgb(theme::bg_chrome()))
            .border_b_1()
            .border_color(rgb(theme::line()))
            .when_some(start_controls, gpui::ParentElement::child)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(tree)
                    .child(drag),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(1.))
                    .flex_none()
                    .child(perm)
                    .child(reindex)
                    .child(theme_button)
                    .child(request),
            )
            .when_some(end_controls, gpui::ParentElement::child)
            .into_any_element()
    }

    pub(super) fn render_title_drag(
        s: Scale,
        title: String,
        drag_enabled: bool,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        div()
            .id("top-drag")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h_full()
            .when(drag_enabled, |this| {
                this.window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_title_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_title_mouse_up))
                    .on_mouse_down_out(cx.listener(Self::on_title_mouse_down_out))
                    .on_mouse_move(cx.listener(Self::on_title_mouse_move))
                    .on_double_click(|_event: &ClickEvent, window, _cx| {
                        Self::toggle_titlebar_double_click(window);
                    })
            })
            .child(
                div()
                    .text_size(s.px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .pl(s.px(2.))
                    .truncate()
                    .child(title),
            )
    }

    pub(super) fn on_title_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.window_drag.should_move = !window.default_prevented();
    }

    pub(super) const fn on_title_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.window_drag.should_move = false;
    }

    pub(super) const fn on_title_mouse_down_out(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.window_drag.should_move = false;
    }

    pub(super) fn on_title_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.window_drag.should_move = false;
            return;
        }
        if self.window_drag.should_move {
            self.window_drag.should_move = false;
            window.start_window_move();
        }
    }

    pub(super) fn toggle_titlebar_double_click(window: &Window) {
        // Windows already toggles maximize through the caption hit test.
        if cfg!(target_os = "macos") {
            window.titlebar_double_click();
        } else if !cfg!(target_os = "windows") {
            window.zoom_window();
        }
    }

    pub(super) fn on_window_action(
        &mut self,
        action: WindowAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            WindowAction::Minimize => {
                if self.window_style != WindowStyle::TilingWm {
                    self.window.minimized = true;
                    self.persist_ui_state();
                }
                window.minimize_window();
            }
            WindowAction::Maximize => {
                window.zoom_window();
                cx.notify();
            }
            WindowAction::Close => window.remove_window(),
        }
    }

    pub(super) fn window_control_button(
        id: &'static str,
        action: WindowAction,
        area: WindowControlArea,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        let button = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .h_full();
        if cfg!(target_os = "windows") && !matches!(action, WindowAction::Minimize) {
            button.window_control_area(area)
        } else {
            button.on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                this.on_window_action(action, window, cx);
            }))
        }
    }

    pub(super) fn render_windows_controls(
        s: Scale,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let ink = tone(theme::fg(), 0.86);
        let maximized = window.is_maximized();
        let minimize = Self::window_control_button(
            "window-minimize",
            WindowAction::Minimize,
            WindowControlArea::Min,
            cx,
        )
        .w(s.px(46.))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .active(|style| style.bg(rgb(theme::bg_active())))
        .child(div().w(s.px(10.)).h(s.px(1.)).bg(ink));
        let maximize = Self::window_control_button(
            "window-maximize",
            WindowAction::Maximize,
            WindowControlArea::Max,
            cx,
        )
        .w(s.px(46.))
        .hover(|style| style.bg(rgb(theme::bg_hover())))
        .active(|style| style.bg(rgb(theme::bg_active())))
        .child(Self::maximize_icon(s, maximized, ink));
        let close = Self::window_control_button(
            "window-close",
            WindowAction::Close,
            WindowControlArea::Close,
            cx,
        )
        .group("win-close")
        .w(s.px(46.))
        .hover(|style| style.bg(rgb(theme::WINDOW_CLOSE_HOVER)))
        .active(|style| style.bg(rgb(theme::WINDOW_CLOSE_ACTIVE)))
        .child(
            icons::x()
                .size(s.px(12.))
                .text_color(rgb(theme::fg_strong()))
                .group_hover("win-close", |style| style.text_color(rgb(0xff_ffff))),
        );
        let maximize_tip = if maximized { "Restore" } else { "Maximize" };
        div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .flex_none()
            .child(with_tooltip(minimize, "Minimize"))
            .child(with_tooltip(maximize, maximize_tip))
            .child(with_tooltip(close, "Close"))
            .into_any_element()
    }

    pub(super) fn maximize_icon(s: Scale, maximized: bool, color: Hsla) -> AnyElement {
        if maximized {
            return div()
                .relative()
                .size(s.px(10.))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(s.px(7.))
                        .border_1()
                        .border_color(color),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .size(s.px(7.))
                        .border_1()
                        .border_color(color),
                )
                .into_any_element();
        }
        div()
            .size(s.px(9.))
            .border_1()
            .border_color(color)
            .into_any_element()
    }

    pub(super) fn render_mac_controls(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let ink = tone(0x00_0000, 0.55);
        let light = |id: &'static str,
                     action: WindowAction,
                     area: WindowControlArea,
                     color: u32,
                     glyph: AnyElement| {
            let group = SharedString::from(format!("{id}-light"));
            let glyph = div()
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .child(glyph);
            Self::window_control_button(id, action, area, cx)
                .group(group)
                .w(s.px(20.))
                .child(
                    div()
                        .size(s.px(12.))
                        .rounded_full()
                        .bg(rgb(color))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(glyph),
                )
        };
        let close = light(
            "window-close",
            WindowAction::Close,
            WindowControlArea::Close,
            theme::WINDOW_MAC_CLOSE,
            icons::x().size(s.px(7.)).text_color(ink).into_any_element(),
        );
        let minimize = light(
            "window-minimize",
            WindowAction::Minimize,
            WindowControlArea::Min,
            theme::WINDOW_MAC_MINIMIZE,
            div().w(s.px(6.)).h(s.px(1.)).bg(ink).into_any_element(),
        );
        let maximize = light(
            "window-maximize",
            WindowAction::Maximize,
            WindowControlArea::Max,
            theme::WINDOW_MAC_ZOOM,
            icons::plus()
                .size(s.px(7.))
                .text_color(ink)
                .into_any_element(),
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .flex_none()
            .child(with_tooltip(close, "Close"))
            .child(with_tooltip(minimize, "Minimize"))
            .child(with_tooltip(maximize, "Zoom"))
            .into_any_element()
    }

    pub(super) fn render_meta(&self, mono: &SharedString, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        if self.session.front.projects.is_empty() {
            return div().into_any_element();
        }
        let chips = self
            .session
            .front
            .projects
            .iter()
            .enumerate()
            .map(|(index, project)| {
                let icon = if is_ssh_directory(project) {
                    icons::globe()
                } else {
                    icons::folder_simple()
                };
                let group = SharedString::from(format!("project-chip-{index}"));
                let remove = div()
                    .id(view_id("project-remove", index, 0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(s.px(12.))
                    .rounded(s.px(2.))
                    .cursor_pointer()
                    .opacity(0.)
                    .group_hover(group.clone(), |style| style.opacity(1.))
                    .hover(|style| style.bg(rgb(theme::bg_active())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.on_remove_project(index, cx);
                    }))
                    .child(
                        icons::x()
                            .size(s.px(9.))
                            .text_color(tone(theme::fg(), 0.55)),
                    );
                div()
                    .id(("project", index))
                    .group(group)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .pl(s.px(5.))
                    .pr(s.px(5.))
                    .py(s.px(2.))
                    .border_1()
                    .border_color(rgb(theme::line()))
                    .rounded(s.px(4.))
                    .max_w(s.px(210.))
                    .font_family(mono.clone())
                    .text_size(s.px(11.))
                    .text_color(rgb(theme::fg_dim()))
                    .tooltip(|window, cx| {
                        Tooltip::new("Associated project (metadata, not in context)")
                            .build(window, cx)
                    })
                    .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
                    .child(div().min_w_0().truncate().child(project.clone()))
                    .child(remove)
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(10.))
            .flex_none()
            .px(s.px(14.))
            .py(s.px(6.))
            .bg(rgb(theme::bg_editor()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .children(chips),
            )
            .into_any_element()
    }

    pub(super) fn reindex_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let button = Self::icon_button(s, "top-index", icons::database(), tone(theme::fg(), 0.55))
            .when(self.overlay == Overlay::Index, |button| {
                button.bg(rgb(theme::bg_hover()))
            });
        with_tooltip(button, "Project index")
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.toggle_overlay(Overlay::Index, window, cx);
            }))
            .into_any_element()
    }

    pub(super) fn theme_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let (icon, tip) = match self.theme {
            ThemePreference::System => (icons::desktop(), "Theme: follow system, click for light"),
            ThemePreference::Light => (icons::sun(), "Theme: light, click for dark"),
            ThemePreference::Dark => (icons::moon(), "Theme: dark, click for system"),
        };
        let button = Self::icon_button(s, "top-theme", icon, tone(theme::fg(), 0.55));
        with_tooltip(button, tip)
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.on_cycle_theme(window, cx);
            }))
            .into_any_element()
    }

    pub(super) fn render_context(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let inset = text_column_inset(
            window.viewport_size().width.as_f32(),
            self.text_width_percent,
        );
        let pinned = self.render_pinned_header(&mono, inset, cx);
        let left_handle =
            self.render_resize_handle("width-handle-left", ResizeSide::Left, inset, cx);
        let right_handle =
            self.render_resize_handle("width-handle-right", ResizeSide::Right, inset, cx);
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("context")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pl(inset)
                    .pr(inset)
                    .on_drop(cx.listener(|this, drag: &DirectoryDrag, _window, cx| {
                        this.on_add_project(&drag.path, cx);
                    }))
                    .drag_over::<DirectoryDrag>(|style, _drag, _window, _cx| {
                        style.bg(tone(theme::accent(), 0.04))
                    })
                    .on_drop(cx.listener(|this, drag: &McpDrag, _window, cx| {
                        this.on_add_mcp(&drag.name, cx);
                    }))
                    .drag_over::<McpDrag>(|style, _drag, _window, _cx| {
                        style.bg(tone(theme::accent(), 0.04))
                    })
                    .child(
                        gpui::list(
                            self.context_list.clone(),
                            cx.processor(Self::render_context_item),
                        )
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    )
                    .vertical_scrollbar(&self.context_list),
            )
            .when_some(pinned, gpui::ParentElement::child)
            .child(left_handle)
            .child(right_handle)
            .child(Self::resize_drag_canvas(cx, inset, self.zoom))
            .into_any_element()
    }
}
