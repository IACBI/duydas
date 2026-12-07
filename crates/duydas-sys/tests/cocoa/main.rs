//! Tests of the macOS window backend with real windows. AppKit only works on the main thread,
//! which Rust's test harness keeps for itself, so this binary has a harness of its own that
//! understands what `cargo test` and `cargo nextest` ask of it.

#[cfg(target_os = "macos")]
#[allow(clippy::print_stdout, reason = "how a test harness reports")]
mod macos;

#[cfg(target_os = "macos")]
#[allow(
    dead_code,
    unused_imports,
    unused_macros,
    reason = "shared with the backend, which uses all of it"
)]
#[path = "../../src/window/cocoa/objc.rs"]
mod objc;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    macos::main()
}

#[cfg(not(target_os = "macos"))]
fn main() {}
