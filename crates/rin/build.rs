//! Embed the Windows executable icon resource.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=rin.rc");
    println!("cargo:rerun-if-changed=../../res/icon-pixel.ico");

    if !matches!(env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("windows")) {
        return;
    }

    if let Err(error) = embed_resource::compile("rin.rc", embed_resource::NONE).manifest_required()
    {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
