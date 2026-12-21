#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]

use std::net::IpAddr;

/// Opens the terminal interface against the backend at `host:port` and runs until it exits.
pub fn run(_host: IpAddr, _port: u16) {
    todo!()
}
