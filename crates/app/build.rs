//! Embeds `resources/Info.plist` into the executable.
//!
//! macOS will not show a microphone or camera permission prompt for a process
//! whose Info.plist lacks the usage-description strings. A plain `cargo run`
//! binary has no bundle, so the plist is linked into the binary itself, where
//! the system also looks.

use std::path::Path;

fn main() {
    let plist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/Info.plist");
    println!("cargo:rerun-if-changed={}", plist.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let plist = plist
        .canonicalize()
        .expect("resources/Info.plist is missing");
    println!(
        "cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}",
        plist.display()
    );
}
