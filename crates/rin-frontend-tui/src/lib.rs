#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

mod app;
mod client;
pub mod content;
mod extras_actions;
mod help;
mod index_view;
pub mod input;
mod interactions;
mod models_view;
mod permissions;
mod picker;
mod preview;
pub mod question;
mod sessions;
mod sessions_actions;
pub mod slash;
pub mod state;
pub mod transcript;
mod ui;
mod ui_extras;
mod ui_overlay;
mod ui_sessions;

use std::net::IpAddr;

/// Opens the terminal interface against the backend at `host:port` and runs until it exits.
pub fn run(host: IpAddr, port: u16) {
    if let Err(error) = app::run(host, port) {
        eprintln!("rin: tui: {error}");
    }
}
