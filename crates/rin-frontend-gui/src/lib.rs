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
mod sample;
mod theme;

use std::net::IpAddr;

use gpui::{
    App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions, px, size,
};
use gpui_component::Root;
use rin_core::WindowStyle;

/// Opens the GUI window against the backend at `host:port` and runs until it closes.
pub fn run(host: IpAddr, port: u16, window_style: WindowStyle) {
    let ui_state = match rin_core::load_ui_state() {
        Ok(state) => state.normalized(),
        Err(error) => {
            eprintln!("rin: cannot load UI state: {error}");
            rin_core::UiState::default()
        }
    };
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let system_dark = theme::appearance_is_dark(cx.window_appearance());
        theme::apply(cx, ui_state.theme.resolve(system_dark));
        let bounds = Bounds::centered(None, size(px(ui_state.width), px(ui_state.height)), cx);
        let window_decorations = if cfg!(target_os = "linux") {
            Some(match window_style {
                WindowStyle::TilingWm => WindowDecorations::Server,
                WindowStyle::Windows | WindowStyle::Mac => WindowDecorations::Client,
            })
        } else {
            None
        };
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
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
                let view =
                    cx.new(|cx| app::RinView::new(window, host, port, &ui_state, window_style, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
