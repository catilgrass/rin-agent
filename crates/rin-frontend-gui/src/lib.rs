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
    App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use gpui_component::Root;

/// Opens the GUI window against the backend at `host:port` and runs until it closes.
pub fn run(host: IpAddr, port: u16) {
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        theme::apply(cx);
        let bounds = Bounds::centered(None, size(px(400.), px(400.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Rin".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(360.), px(320.))),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| app::RinView::new(window, host, port, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
