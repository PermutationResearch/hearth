//! Embed the built web console (`web/console/dist`) if it exists, otherwise
//! a page saying the console was not built. Either way the binary serves
//! something true at `/`.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist = manifest.join("../../web/console/dist");
    let chosen = if dist.join("index.html").is_file() {
        dist.canonicalize().unwrap()
    } else {
        manifest.join("console-missing")
    };
    println!("cargo:rerun-if-changed={}", dist.display());
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("console-missing").display()
    );
    println!("cargo:rustc-env=HEARTH_CONSOLE_DIST={}", chosen.display());
}
