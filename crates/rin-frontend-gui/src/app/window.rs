//! Window lifecycle, theme, debug reload, zoom and column resizing.

#[cfg(debug_assertions)]
use std::fs;

use super::*;

pub(super) fn text_column_inset(width: f32, percent: f32) -> Pixels {
    let percent = percent.clamp(TEXT_WIDTH_MIN, TEXT_WIDTH_MAX);
    px((width * (1. - percent / 100.) / 2.).max(0.))
}

pub(super) fn drag_text_width(drag: ResizeDrag, pointer_x: f32, width: f32) -> f32 {
    let delta = pointer_x - drag.start_x;
    let change = match drag.side {
        ResizeSide::Left => -delta,
        ResizeSide::Right => delta,
    };
    (change * 2. / width)
        .mul_add(100., drag.start_percent)
        .clamp(TEXT_WIDTH_MIN, TEXT_WIDTH_MAX)
}

/// Which resize handle a pointer at `relative_x` across the context column is close
/// enough to.
pub(super) fn near_handle(
    relative_x: Pixels,
    width: Pixels,
    inset: Pixels,
    reach: Pixels,
) -> Option<ResizeSide> {
    if (relative_x - inset).abs() <= reach {
        return Some(ResizeSide::Left);
    }
    if (relative_x - (width - inset)).abs() <= reach {
        return Some(ResizeSide::Right);
    }
    None
}

pub(super) fn initial_window_state(
    ui_state: &UiState,
    metrics: &WindowMetrics,
    window_style: WindowStyle,
    start_minimized: bool,
) -> WindowState {
    let tiling = window_style == WindowStyle::TilingWm;
    WindowState {
        width: metrics.width,
        height: metrics.height,
        x: if tiling { None } else { ui_state.window_x },
        y: if tiling { None } else { ui_state.window_y },
        display: if tiling {
            None
        } else {
            ui_state.window_display.clone()
        },
        maximized: !tiling && ui_state.window_maximized,
        minimized: start_minimized,
    }
}

pub(super) fn window_metrics(window: &Window, cx: &App) -> WindowMetrics {
    let bounds = window.window_bounds().get_bounds();
    let state = UiState {
        width: bounds.size.width.as_f32(),
        height: bounds.size.height.as_f32(),
        ..UiState::default()
    }
    .normalized();
    WindowMetrics {
        width: state.width,
        height: state.height,
        x: Some(bounds.origin.x.as_f32()),
        y: Some(bounds.origin.y.as_f32()),
        display: window
            .display(cx)
            .and_then(|display| display.uuid().ok().map(|id| id.to_string())),
        maximized: window.is_maximized(),
    }
}

#[cfg(debug_assertions)]
pub(super) const DEBUG_RELOAD_POLL: Duration = Duration::from_millis(100);

#[cfg(debug_assertions)]
pub(super) fn debug_reload_path() -> Option<PathBuf> {
    std::env::var_os("RIN_DEBUG_RELOAD_FILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(std::env::temp_dir().join("rin-debug-reload")))
}

#[cfg(debug_assertions)]
pub(super) fn debug_reload_ack_path(trigger: &Path) -> Option<PathBuf> {
    let name = trigger.file_name()?.to_string_lossy();
    Some(trigger.with_file_name(format!("{name}.ack")))
}

#[cfg(debug_assertions)]
pub(super) fn debug_resume_path() -> PathBuf {
    std::env::temp_dir().join("rin-debug-resume")
}

#[cfg(debug_assertions)]
pub(super) fn take_debug_resume() -> bool {
    let path = debug_resume_path();
    let resume = path.exists();
    if resume {
        let _ = fs::remove_file(path);
    }
    resume
}

pub(super) fn normalized_zoom(zoom: f32) -> f32 {
    UiState {
        zoom,
        ..UiState::default()
    }
    .normalized()
    .zoom
}

pub(super) fn zoom_lines(delta: &ScrollDelta) -> f32 {
    match delta {
        ScrollDelta::Lines(delta) => delta.y,
        ScrollDelta::Pixels(delta) => f32::from(delta.y) / ZOOM_WHEEL_PIXELS,
    }
}

pub(super) fn zoom_after(zoom: f32, lines: f32) -> f32 {
    let steps = lines.clamp(-1., 1.);
    (zoom * ZOOM_STEP.powf(steps)).clamp(ZOOM_MIN, ZOOM_MAX)
}

impl RinView {
    pub(super) fn on_window_bounds_changed(&mut self, window: &Window, cx: &Context<'_, Self>) {
        if self.sync_window_state(window, cx) {
            self.schedule_ui_state_save(cx);
        }
    }

    pub(super) fn on_window_activation_changed(
        &mut self,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let active = window.is_window_active();
        if active
            && !self.window_active
            && let Some(path) = self.current_session.clone()
            && self.shared.backend_session().as_deref() != Some(path.as_path())
        {
            self.shared.set_backend_session(Some(path.clone()));
            self.send_command(CommandBody::SelectSession { path }, cx);
        }
        self.window_active = active;
        if active && self.window.minimized {
            self.window.minimized = false;
            self.persist_ui_state();
        }
    }

    pub(super) fn sync_window_state(&mut self, window: &Window, cx: &App) -> bool {
        let metrics = window_metrics(window, cx);
        let tiling = self.window_style == WindowStyle::TilingWm;
        let changed = (metrics.width - self.window.width).abs() >= f32::EPSILON
            || (metrics.height - self.window.height).abs() >= f32::EPSILON
            || (!tiling
                && (self.window.x != metrics.x
                    || self.window.y != metrics.y
                    || self.window.display != metrics.display
                    || self.window.maximized != metrics.maximized));
        if !changed {
            return false;
        }
        self.window.width = metrics.width;
        self.window.height = metrics.height;
        if !tiling {
            self.window.x = metrics.x;
            self.window.y = metrics.y;
            self.window.display = metrics.display;
            self.window.maximized = metrics.maximized;
        }
        true
    }

    fn schedule_ui_state_save(&mut self, cx: &Context<'_, Self>) {
        self.runtime.ui_state_generation = self.runtime.ui_state_generation.wrapping_add(1);
        if self.runtime.ui_state_save_running {
            return;
        }
        self.runtime.ui_state_save_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(generation) = this.update(cx, |view, _cx| view.runtime.ui_state_generation)
                else {
                    break;
                };
                cx.background_executor().timer(UI_STATE_SAVE_DEBOUNCE).await;
                let Ok(keep_going) = this.update(cx, |view, _cx| {
                    if view.runtime.ui_state_generation != generation {
                        return true;
                    }
                    view.runtime.ui_state_save_running = false;
                    view.persist_ui_state();
                    false
                }) else {
                    break;
                };
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn on_window_appearance_changed(
        &mut self,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.appearance.theme != ThemePreference::System {
            return;
        }
        let dark = theme::appearance_is_dark(window.appearance());
        self.apply_theme(dark, cx);
    }

    pub(super) fn apply_theme(&mut self, dark: bool, cx: &mut Context<'_, Self>) {
        self.appearance.dark = dark;
        theme::apply(cx, dark, &self.appearance.theme_options());
        self.markdown = theme::markdown_style(self.zoom);
        self.sync_picker_theme(cx);
        cx.notify();
    }

    fn sync_picker_theme(&self, cx: &mut Context<'_, Self>) {
        if let Some(picker) = self.picker.as_ref().and_then(gpui::WeakEntity::upgrade) {
            picker.update(cx, |_, cx| cx.notify());
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn start_debug_reload_poll(cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DEBUG_RELOAD_POLL).await;
                let Some(trigger) = debug_reload_path() else {
                    continue;
                };
                if !trigger.exists() {
                    continue;
                }
                let _ = fs::remove_file(&trigger);
                if let Some(ack) = debug_reload_ack_path(&trigger) {
                    let _ = fs::write(ack, b"reload");
                }
                let updated = this.update(cx, |view, cx| {
                    view.prepare_debug_reload(cx);
                    cx.quit();
                });
                if updated.is_err() {
                    break;
                }
                break;
            }
        })
        .detach();
    }

    #[cfg(debug_assertions)]
    pub(super) fn prepare_debug_reload(&self, _cx: &Context<'_, Self>) {
        let playing = self.live.is_some() || self.is_retrying();
        let path = debug_resume_path();
        if playing {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&path, b"resume");
        } else {
            let _ = fs::remove_file(&path);
        }
        if self.current_session.is_some() && self.session.elements.is_empty() {
            self.follow_tail();
        }
        self.persist_ui_state();
    }

    pub(super) fn persist_ui_state(&self) {
        let state = UiState {
            width: self.window.width,
            height: self.window.height,
            window_x: self.window.x,
            window_y: self.window.y,
            window_display: self.window.display.clone(),
            window_maximized: self.window.maximized,
            window_minimized: self.window.minimized,
            zoom: self.zoom,
            text_width_percent: self.text_width_percent,
            title_bar_pinned: self.title_bar.pinned,
            theme: self.appearance.theme,
            theme_color: self.appearance.theme_color,
            background_image: self.appearance.background_image.clone(),
            background_opacity: self.appearance.background_opacity,
            background_blur: self.appearance.background_blur,
            custom_light_bg: self.appearance.custom_light_bg,
            custom_dark_bg: self.appearance.custom_dark_bg,
            custom_primary: self.appearance.custom_primary,
        };
        crate::state::save(&state);
    }

    pub(super) fn set_zoom(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<'_, Self>) {
        if (zoom - self.zoom).abs() < f32::EPSILON {
            return;
        }
        self.zoom = zoom;
        self.zoom_slider.update(cx, |state, cx| {
            state.set_value(zoom * 100., window, cx);
        });
        self.markdown = theme::markdown_style(zoom);
        self.context_list.remeasure();
        if let Some(picker) = self.picker.as_ref().and_then(gpui::WeakEntity::upgrade) {
            picker.update(cx, |picker, cx| picker.set_zoom(zoom, cx));
        }
        self.persist_ui_state();
        self.follow_tail();
        cx.notify();
    }

    pub(super) fn begin_resize_drag(
        &mut self,
        side: ResizeSide,
        pointer_x: f32,
        cx: &mut Context<'_, Self>,
    ) {
        self.resize_drag = Some(ResizeDrag {
            side,
            start_x: pointer_x,
            start_percent: self.text_width_percent,
        });
        cx.notify();
    }

    pub(super) fn on_resize_drag_move(
        &mut self,
        pointer_x: f32,
        width: f32,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(drag) = self.resize_drag else {
            return;
        };
        if width <= 0. {
            return;
        }
        let percent = drag_text_width(drag, pointer_x, width);
        if (percent - self.text_width_percent).abs() > f32::EPSILON {
            self.text_width_percent = percent;
            self.follow_tail();
            cx.notify();
        }
    }

    pub(super) fn end_resize_drag(&mut self, cx: &mut Context<'_, Self>) {
        if self.resize_drag.take().is_some() {
            self.persist_ui_state();
            cx.notify();
        }
    }

    /// Records which resize handle the pointer is close to and restarts the fade of
    /// the sides whose state changed.
    pub(super) fn set_handle_near(&mut self, near: Option<ResizeSide>, cx: &mut Context<'_, Self>) {
        // An open sheet or popover covers the column edges, so handles stay out of
        // its way until it closes.
        let near = if matches!(self.overlay, Overlay::None) {
            near
        } else {
            None
        };
        let now = Instant::now();
        let mut changed = false;
        for side in [ResizeSide::Left, ResizeSide::Right] {
            let reveal = &mut self.handle_reveal[side.slot()];
            let show = near == Some(side);
            if reveal.near == show {
                continue;
            }
            reveal.from = reveal.opacity_at(now);
            reveal.near = show;
            reveal.shown |= show;
            reveal.since = now;
            reveal.epoch += 1;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn resize_drag_canvas(
        cx: &Context<'_, Self>,
        inset: Pixels,
        zoom: f32,
    ) -> AnyElement {
        let view = cx.entity();
        let moves = view.clone();
        let reach = Scale(zoom).px(RESIZE_REVEAL_DISTANCE);
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if moves.read(cx).resize_drag.is_some() {
                        if event.pressed_button == Some(MouseButton::Left) {
                            let pointer_x = event.position.x.as_f32();
                            let width = window.viewport_size().width.as_f32();
                            moves.update(cx, |this, cx| {
                                this.on_resize_drag_move(pointer_x, width, cx);
                            });
                        } else {
                            moves.update(cx, Self::end_resize_drag);
                        }
                        return;
                    }
                    let near = if bounds.contains(&event.position) {
                        near_handle(
                            event.position.x - bounds.origin.x,
                            bounds.size.width,
                            inset,
                            reach,
                        )
                    } else {
                        None
                    };
                    moves.update(cx, |this, cx| this.set_handle_near(near, cx));
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                    if phase != DispatchPhase::Capture
                        || event.button != MouseButton::Left
                        || view.read(cx).resize_drag.is_none()
                    {
                        return;
                    }
                    view.update(cx, Self::end_resize_drag);
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    pub(super) fn render_resize_handle(
        &self,
        id: &'static str,
        side: ResizeSide,
        inset: Pixels,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let s = Scale(self.zoom);
        let half = s.px(RESIZE_HANDLE_WIDTH / 2.);
        let offset = (inset - half).max(px(0.));
        let active = self.resize_drag.is_some_and(|drag| drag.side == side);
        let reveal = self.handle_reveal[side.slot()];
        let visible = active || reveal.near;
        let line_color = if active {
            tone(theme::accent(), 0.9)
        } else {
            tone(theme::fg(), 0.2)
        };
        let handle = with_tooltip(
            div()
                .id(id)
                .absolute()
                .top_0()
                .bottom_0()
                .w(s.px(RESIZE_HANDLE_WIDTH))
                .when(side == ResizeSide::Left, |this| this.left(offset))
                .when(side == ResizeSide::Right, |this| this.right(offset))
                .flex()
                .items_center()
                .justify_center()
                .block_mouse_except_scroll()
                .cursor(CursorStyle::ResizeLeftRight)
                .hover(|style| style.bg(tone(theme::accent(), 0.07)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                        this.begin_resize_drag(side, event.position.x.as_f32(), cx);
                    }),
                )
                .child(div().w(s.px(2.)).h_full().rounded(s.px(1.)).bg(line_color)),
            "Drag to resize the text column",
        );
        // A handle the pointer never approached stays out of the fade, so the first
        // paint does not start both handles at full opacity.
        if !reveal.shown && !visible {
            return handle.opacity(0.).into_any_element();
        }
        let from = reveal.from;
        handle
            .with_animation(
                (id, reveal.epoch),
                Animation::new(RESIZE_FADE).with_easing(ease_out_quint()),
                move |this, delta| {
                    let target = if visible { 1. } else { 0. };
                    this.opacity((target - from).mul_add(delta, from))
                },
            )
            .into_any_element()
    }

    pub(super) fn zoom_canvas(cx: &Context<'_, Self>) -> AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| {},
            move |_, (), window, _cx| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    // Capture phase runs before any scrollable handles the wheel, so zooming
                    // never leaves the context or the textarea scrolled.
                    if phase != DispatchPhase::Capture || !event.modifiers.control {
                        return;
                    }
                    let lines = zoom_lines(&event.delta);
                    if lines.abs() < f32::EPSILON {
                        return;
                    }
                    view.update(cx, |this, cx| {
                        let zoom = zoom_after(this.zoom, lines);
                        this.set_zoom(zoom, window, cx);
                    });
                    cx.stop_propagation();
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }
}
