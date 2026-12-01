//! Embeds an Info.plist into the example binaries.
//!
//! macOS will only show a microphone/camera prompt for a process whose
//! Info.plist carries the matching usage string (and kills a process that
//! asks without one). An unbundled binary can carry its plist in a
//! `__TEXT,__info_plist` section, which is what this does for `examples/*`.
//! The library itself gets nothing: the final application embeds its own.

use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    // Prefer the application's plist so the examples behave like the app.
    let candidates = [
        manifest_dir.join("../../resources/Info.plist"),
        manifest_dir.join("examples/Info.plist"),
    ];
    for candidate in &candidates {
        println!("cargo:rerun-if-changed={}", candidate.display());
    }
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let Some(plist) = candidates.iter().find_map(|p| p.canonicalize().ok()) else {
        println!("cargo:warning=no Info.plist found; examples cannot request capture permission");
        return;
    };
    println!(
        "cargo:rustc-link-arg-examples=-Wl,-sectcreate,__TEXT,__info_plist,{}",
        plist.display()
    );
}
