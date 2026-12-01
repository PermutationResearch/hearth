//! Embed the built web console (`web/console/dist`) if it exists, otherwise
//! a page saying the console was not built. Either way the binary serves
//! something true at `/`.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let console = manifest.join("../../web/console");
    let dist = console.join("dist");
    let chosen = if dist.join("index.html").is_file() {
        dist.canonicalize().unwrap()
    } else {
        manifest.join("console-missing")
    };
    // Cargo counts a watched path that does not exist as changed, so watching
    // `dist` before the console was built reran this script, and recompiled
    // the crate, on every cargo invocation. Watch `dist` once it exists, and
    // until then the console directory: creating `dist` changes that
    // directory's own mtime, which Cargo's recursive scan includes.
    if let Some(watched) = [&dist, &console].into_iter().find(|path| path.exists()) {
        println!("cargo:rerun-if-changed={}", watched.display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("console-missing").display()
    );
    println!("cargo:rustc-env=HEARTH_CONSOLE_DIST={}", chosen.display());
}
