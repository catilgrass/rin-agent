#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
#![cfg_attr(windows, windows_subsystem = "windows")]

mod cli;
#[cfg(windows)]
mod console;

use std::env;
use std::net::IpAddr;
use std::process::ExitCode;

use rin_backend::ServerConfig;
use rin_core::WindowStyle;

use crate::cli::{Cli, Command, Frontend, USAGE};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match Command::parse(&args) {
        Ok(Command::Run(cli)) => dispatch(&cli),
        Ok(Command::Help) => {
            #[cfg(windows)]
            console::attach_parent_console();
            eprint!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            #[cfg(windows)]
            console::attach_parent_console();
            eprintln!("rin: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Starts the parts of the process the command line selects.
fn dispatch(cli: &Cli) -> ExitCode {
    if cli.backend {
        let config = ServerConfig {
            host: cli.host,
            port: cli.port,
            token_auth: cli.token_auth,
        };
        if cli.frontend == Frontend::Disable {
            return match rin_backend::serve(config) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    #[cfg(windows)]
                    console::attach_parent_console();
                    eprintln!("rin: backend: {error}");
                    ExitCode::FAILURE
                }
            };
        }
        // The frontend keeps the main thread, so the backend has to run beside it on a worker.
        std::thread::spawn(move || {
            if let Err(error) = rin_backend::serve(config) {
                #[cfg(windows)]
                console::attach_parent_console();
                eprintln!("rin: backend: {error}");
                std::process::exit(1);
            }
        });
    }
    let window_style = cli.window_style.unwrap_or_else(WindowStyle::here);
    run_frontend(cli.frontend, cli.host, cli.port, window_style);
    ExitCode::SUCCESS
}

/// Runs the selected frontend on the calling thread.
fn run_frontend(frontend: Frontend, host: IpAddr, port: u16, window_style: WindowStyle) {
    match frontend {
        Frontend::Gui => rin_frontend_gui::run(host, port, window_style),
        Frontend::Tui => {
            #[cfg(windows)]
            console::attach_terminal_console();
            rin_frontend_tui::run(host, port);
        }
        // The backend-only path returns before this, and `Cli::parse` rejects `disable` with no
        // backend.
        Frontend::Disable => {}
    }
}
