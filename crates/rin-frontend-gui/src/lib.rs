#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

mod app;
mod client;
mod content;
mod icons;
mod picker;
mod sample;
mod state;
mod theme;
mod windows;

use std::net::IpAddr;

use gpui::{
    App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions, point, px, size,
};
use gpui_component::Root;
use rin_core::{UiState, WindowStyle};

/// Opens the GUI window against the backend at `host:port` and runs until it closes.
pub fn run(host: IpAddr, port: u16, window_style: WindowStyle) {
    let snapshot = match client::fetch_snapshot(host, port) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            eprintln!("rin: cannot load initial state: {error}");
            client::empty_snapshot()
        }
    };
    let ui_state = state::load().normalized();
    let theme_options = theme::ThemeOptions {
        color: ui_state.theme_color,
        custom_light_bg: ui_state.custom_light_bg,
        custom_dark_bg: ui_state.custom_dark_bg,
        custom_primary: ui_state.custom_primary,
        background_accent: None,
    };
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let system_dark = theme::appearance_is_dark(cx.window_appearance());
        theme::apply(cx, ui_state.theme.resolve(system_dark), &theme_options);
        let bounds = restore_window_bounds(&ui_state, window_style, cx);
        let window_decorations = if cfg!(target_os = "linux") {
            Some(match window_style {
                WindowStyle::TilingWm => WindowDecorations::Server,
                WindowStyle::Windows | WindowStyle::Mac => WindowDecorations::Client,
            })
        } else {
            None
        };
        let shared = windows::WindowRegistry::new();
        let closed_shared = shared.clone();
        let window_closed = cx.on_window_closed(move |cx, window| {
            closed_shared.unregister(window);
            closed_shared.notify(cx);
        });
        shared.hold_closed_subscription(window_closed);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some("Rin".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                app_owns_titlebar_drag: true,
                window_decorations,
                window_min_size: Some(size(
                    px(rin_core::WINDOW_MIN_WIDTH),
                    px(rin_core::WINDOW_MIN_HEIGHT),
                )),
                ..Default::default()
            },
            move |window, cx| {
                #[cfg(target_os = "macos")]
                window.set_native_titlebar_visibility(false);
                let snapshot = snapshot.clone();
                let view_shared = shared.clone();
                let view = cx.new(|cx| {
                    app::RinView::new(
                        window,
                        host,
                        port,
                        &snapshot,
                        &ui_state,
                        window_style,
                        view_shared,
                        cx,
                    )
                });
                shared.register(
                    window.window_handle().window_id(),
                    snapshot.session_path.clone(),
                    view.downgrade(),
                );
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

fn restore_window_bounds(ui_state: &UiState, window_style: WindowStyle, cx: &App) -> WindowBounds {
    let window_size = size(px(ui_state.width), px(ui_state.height));
    if window_style == WindowStyle::TilingWm {
        return WindowBounds::centered(None, window_size, cx);
    }
    let display = ui_state.window_display.as_deref().and_then(|uuid| {
        cx.displays()
            .into_iter()
            .find(|display| display.uuid().is_ok_and(|id| id.to_string() == uuid))
    });
    let bounds = display.map_or_else(
        || Bounds::centered(None, window_size, cx),
        |display| {
            let visible = display.visible_bounds();
            let width = ui_state.width.min(visible.size.width.as_f32());
            let height = ui_state.height.min(visible.size.height.as_f32());
            let restore_size = size(px(width), px(height));
            match (ui_state.window_x, ui_state.window_y) {
                (Some(x), Some(y)) if width > 0. && height > 0. => {
                    let min_x = visible.origin.x.as_f32();
                    let min_y = visible.origin.y.as_f32();
                    let max_x = min_x + (visible.size.width.as_f32() - width).max(0.);
                    let max_y = min_y + (visible.size.height.as_f32() - height).max(0.);
                    Bounds::new(
                        point(px(x.clamp(min_x, max_x)), px(y.clamp(min_y, max_y))),
                        restore_size,
                    )
                }
                _ => Bounds::centered(Some(display.id()), restore_size, cx),
            }
        },
    );
    if ui_state.window_maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}
