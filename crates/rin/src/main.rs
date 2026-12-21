#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

mod cli;

use std::env;
use std::net::IpAddr;
use std::process::ExitCode;

use rin_backend::ServerConfig;

use crate::cli::{Cli, Frontend};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match Cli::parse(&args) {
        Ok(cli) => dispatch(&cli),
        Err(error) => {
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
                    eprintln!("rin: backend: {error}");
                    ExitCode::FAILURE
                }
            };
        }
        // The frontend keeps the main thread, so the backend has to run beside it on a worker.
        std::thread::spawn(move || {
            if let Err(error) = rin_backend::serve(config) {
                eprintln!("rin: backend: {error}");
                std::process::exit(1);
            }
        });
    }
    run_frontend(cli.frontend, cli.host, cli.port);
    ExitCode::SUCCESS
}

/// Runs the selected frontend on the calling thread.
fn run_frontend(frontend: Frontend, host: IpAddr, port: u16) {
    match frontend {
        Frontend::Gui => rin_frontend_gui::run(host, port),
        Frontend::Tui => rin_frontend_tui::run(host, port),
        // The backend-only path returns before this, and `Cli::parse` rejects `disable` with no
        // backend.
        Frontend::Disable => {}
    }
}
