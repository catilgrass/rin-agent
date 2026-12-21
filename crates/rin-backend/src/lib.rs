#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

use std::io;
use std::net::IpAddr;

/// Settings for the backend listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Address the listener binds to.
    pub host: IpAddr,
    /// TCP port the listener binds to.
    pub port: u16,
    /// Whether clients must present the handshake token.
    pub token_auth: bool,
}

/// Runs the backend server until it stops.
///
/// # Errors
///
/// Returns an error when the listener cannot bind or the server fails while running.
pub fn serve(_config: ServerConfig) -> io::Result<()> {
    todo!()
}
