//! Top bar, title bar drag, window controls and metadata row.

use super::overlays::permission_icon;
use super::*;

/// Whether the drag spacer starts window moves from mouse listeners instead
/// of the platform caption hit test.
///
/// On Windows the hit test answers `HTCAPTION` for
/// `WindowControlArea::Drag`, and the system starts its modal move loop after
/// GPUI's dispatch returns. The title button cannot rely on that hit test
/// because caption handling drops clicks, so it tracks press and drag itself
/// and posts the move command once the pointer moves. The other platforms have
/// no hit test hook and start the move from the drag itself.
const MANUAL_TITLE_DRAG: bool = !cfg!(target_os = "windows");

impl RinView {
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
        let perm = with_tooltip(
            Self::icon_button(s, "top-perm", perm_icon(), perm_color)
                .when(self.overlay == Overlay::Permissions, |button| {
                    button.bg(tone(theme::fg(), 0.14))
                }),
            "Permissions",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.toggle_overlay(Overlay::Permissions, window, cx);
        }));
        let projects = self.projects_button(cx);
        let reindex = self.reindex_button(cx);
        let settings = self.settings_button(cx);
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
        let drag = Self::render_title_drag(s, drag_enabled, cx);
        let title = self.render_title_button(s, title, drag_enabled, cx);
        let pin = self.title_pin_button(cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .w_full()
            .h(s.px(TITLE_BAR_HEIGHT))
            .flex_none()
            .pl(s.px(if mac { 10. } else { 8. }))
            .when(!windows, |this| this.pr(s.px(8.)))
            .block_mouse_except_scroll()
            .when_some(start_controls, gpui::ParentElement::child)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .child(title)
                    .child(pin)
                    .child(drag),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(1.))
                    .flex_none()
                    .child(projects)
                    .child(perm)
                    .child(reindex)
                    .child(settings)
                    .child(request),
            )
            .when_some(end_controls, gpui::ParentElement::child)
            .into_any_element()
    }

    pub(super) fn render_title_layer(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let gradient_height = s.px(TITLE_GRADIENT_HEIGHT);
        let hidden = self.title_bar.collapsed();
        let target = if hidden {
            px(0.) - gradient_height
        } else {
            px(0.)
        };
        let lightness = if self.appearance.dark { 0. } else { 1. };
        let gradient = gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(gpui::hsla(0., 0., lightness, 0.5), 0.0),
            gpui::linear_color_stop(gpui::hsla(0., 0., lightness, 0.0), 1.0),
        );
        let layer = div()
            .absolute()
            .top(px(0.))
            .left_0()
            .right_0()
            .h(gradient_height)
            .flex()
            .flex_col()
            .bg(gradient)
            .child(self.render_top_bar(window, cx));
        layer
            .with_spring(
                "title-layer-motion",
                gpui::SpringAnimation::new(gpui::SpringConfig::new(
                    TITLE_SPRING_STIFFNESS,
                    TITLE_SPRING_DAMPING,
                    1.0,
                ))
                .to(target),
                move |this, offset: Pixels| this.top(offset),
            )
            .into_any_element()
    }

    pub(super) fn title_hover_canvas(&self, cx: &Context<'_, Self>) -> AnyElement {
        let view = cx.entity();
        let threshold = Scale(self.zoom).px(TITLE_BAR_HEIGHT);
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let moves = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let hovered = event.position.y <= threshold;
                    moves.update(cx, |this, cx| {
                        if this.title_bar.hovered != hovered {
                            this.title_bar.hovered = hovered;
                            cx.notify();
                        }
                    });
                });
                let exits = view.clone();
                window.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, _window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    exits.update(cx, |this, cx| {
                        if this.title_bar.hovered {
                            this.title_bar.hovered = false;
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    pub(super) fn render_title_button(
        &self,
        s: Scale,
        title: String,
        drag_enabled: bool,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        div()
            .id("top-title")
            .flex()
            .items_center()
            .min_w_0()
            .my(s.px(4.))
            .pl(s.px(6.))
            .pr(s.px(3.))
            .rounded(s.px(4.))
            .cursor_pointer()
            .when(self.overlay == Overlay::Sessions, |this| {
                this.bg(tone(theme::fg(), 0.14))
            })
            .hover(|style| style.bg(tone(theme::fg(), 0.1)))
            .when(drag_enabled, |this| {
                this.on_mouse_down(MouseButton::Left, cx.listener(Self::on_title_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_title_mouse_up))
                    .on_mouse_down_out(cx.listener(Self::on_title_mouse_down_out))
                    .on_mouse_move(cx.listener(Self::on_title_mouse_move))
            })
            .on_click(cx.listener(Self::on_title_click))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(s.px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(title),
            )
    }

    pub(super) fn title_pin_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let pinned = self.title_bar.pinned;
        let (icon, tip) = if pinned {
            (icons::push_pin_fill(), "Unpin the title bar")
        } else {
            (icons::push_pin(), "Pin the title bar")
        };
        let group = SharedString::from("top-pin");
        let accent: Hsla = rgb(theme::accent()).into();
        let icon_color = if pinned {
            accent
        } else {
            tone(theme::fg(), 0.35)
        };
        let hover_icon_color = if pinned {
            accent
        } else {
            tone(theme::fg(), 0.75)
        };
        let (hover_bg, active_bg) = if pinned {
            (tone(theme::accent(), 0.22), tone(theme::accent(), 0.3))
        } else {
            (tone(theme::fg(), 0.1), tone(theme::fg(), 0.16))
        };
        let button = div()
            .id("top-pin")
            .group(group.clone())
            .size(s.px(17.))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .rounded_full()
            .cursor_pointer()
            .when(pinned, |button| button.bg(tone(theme::accent(), 0.14)))
            .hover(move |style| style.bg(hover_bg))
            .active(move |style| style.bg(active_bg))
            .on_click(cx.listener(Self::on_title_pin_click))
            .child(
                div()
                    .text_color(icon_color)
                    .group_hover(group, move |style| style.text_color(hover_icon_color))
                    .child(icon.size(s.px(10.5))),
            );
        with_tooltip(button, tip).into_any_element()
    }

    pub(super) fn on_title_pin_click(
        &mut self,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.title_bar.pinned = !self.title_bar.pinned;
        self.persist_ui_state();
        cx.notify();
    }

    pub(super) fn render_title_drag(
        s: Scale,
        drag_enabled: bool,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        div()
            .id("top-drag")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(s.px(TITLE_BAR_HEIGHT))
            .when(drag_enabled && !MANUAL_TITLE_DRAG, |this| {
                this.window_control_area(WindowControlArea::Drag)
            })
            .when(drag_enabled && MANUAL_TITLE_DRAG, |this| {
                this.on_mouse_down(MouseButton::Left, cx.listener(Self::on_title_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_title_mouse_up))
                    .on_mouse_down_out(cx.listener(Self::on_title_mouse_down_out))
                    .on_mouse_move(cx.listener(Self::on_title_mouse_move))
                    .on_double_click(|_event: &ClickEvent, window, _cx| {
                        Self::toggle_titlebar_double_click(window);
                    })
            })
    }

    pub(super) fn on_title_click(
        &mut self,
        _event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.window_drag.suppress_click {
            self.window_drag.suppress_click = false;
            return;
        }
        self.toggle_overlay(Overlay::Sessions, window, cx);
    }

    pub(super) fn on_title_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.window_drag.should_move = !window.default_prevented();
        self.window_drag.suppress_click = false;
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
            self.window_drag.suppress_click = true;
            Self::start_window_drag(window);
        }
    }

    fn start_window_drag(window: &Window) {
        #[cfg(target_os = "windows")]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                PostMessageW, SC_MOVE, WM_SYSCOMMAND,
            };

            let Ok(handle) = HasWindowHandle::window_handle(window) else {
                return;
            };
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                return;
            };
            let hwnd = handle.hwnd.get() as *mut core::ffi::c_void;
            // Posting the command lets DefWindowProc run its modal move loop from
            // the message queue after this input dispatch releases GPUI's borrow;
            // sending it from the listener re-enters GPUI while the app is borrowed.
            // SAFETY: the handle belongs to the live window, and the posted command
            // ends when the left button is released.
            unsafe {
                ReleaseCapture();
                PostMessageW(hwnd, WM_SYSCOMMAND, (SC_MOVE | 0x0002) as usize, 0);
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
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
        .hover(|style| style.bg(tone(theme::fg(), 0.1)))
        .active(|style| style.bg(tone(theme::fg(), 0.16)))
        .child(div().w(s.px(10.)).h(s.px(1.)).bg(ink));
        let maximize = Self::window_control_button(
            "window-maximize",
            WindowAction::Maximize,
            WindowControlArea::Max,
            cx,
        )
        .w(s.px(46.))
        .hover(|style| style.bg(tone(theme::fg(), 0.1)))
        .active(|style| style.bg(tone(theme::fg(), 0.16)))
        .child(Self::maximize_icon(s, maximized, ink));
        let close = Self::window_control_button(
            "window-close",
            WindowAction::Close,
            WindowControlArea::Close,
            cx,
        )
        .group("win-close")
        .w(s.px(46.))
        .hover(|style| style.bg(tone(theme::WINDOW_CLOSE_HOVER, 0.85)))
        .active(|style| style.bg(tone(theme::WINDOW_CLOSE_ACTIVE, 0.95)))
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

    pub(super) fn projects_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let count = self.session.front.projects.len();
        let icon = if count == 0 {
            icons::folder_simple_dashed()
        } else {
            icons::folder_simple()
        };
        let badge = div()
            .absolute()
            .right(s.px(-4.))
            .bottom(s.px(-4.))
            .min_w(s.px(11.))
            .h(s.px(11.))
            .px(s.px(2.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(rgb(theme::accent()))
            .text_size(s.px(8.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(theme::bg_chrome()))
            .child(count.to_string());
        let button = div()
            .id("top-projects")
            .size(s.px(26.))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .rounded(s.px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(tone(theme::fg(), 0.1)))
            .active(|style| style.bg(tone(theme::fg(), 0.16)))
            .when(self.overlay == Overlay::Projects, |button| {
                button.bg(tone(theme::fg(), 0.14))
            })
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.toggle_overlay(Overlay::Projects, window, cx);
            }))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon.size(s.px(15.)).text_color(tone(theme::fg(), 0.55)))
                    .child(badge),
            );
        with_tooltip(button, "Associated directories").into_any_element()
    }

    pub(super) fn reindex_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let button = Self::icon_button(s, "top-index", icons::database(), tone(theme::fg(), 0.55))
            .when(self.overlay == Overlay::Index, |button| {
                button.bg(tone(theme::fg(), 0.14))
            });
        with_tooltip(button, "Project index")
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.toggle_overlay(Overlay::Index, window, cx);
            }))
            .into_any_element()
    }

    pub(super) fn settings_button(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let button = Self::icon_button(
            s,
            "top-settings",
            icons::gear_six(),
            tone(theme::fg(), 0.55),
        )
        .when(self.overlay == Overlay::Settings, |button| {
            button.bg(tone(theme::fg(), 0.14))
        });
        with_tooltip(button, "Settings")
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.toggle_overlay(Overlay::Settings, window, cx);
            }))
            .into_any_element()
    }
}
