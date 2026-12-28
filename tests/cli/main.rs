//! Integration tests for the `comline` binary, one module per subcommand area.
//!
//! Shared helpers live in [`util`]. Cargo compiles this directory as a single
//! test target (`tests/cli/main.rs`), so `cargo test` runs the whole suite and
//! `cargo test <module>::` scopes to one area (e.g. `cargo test generation::`).

mod util;

mod accept;
mod add;
mod build;
mod cache;
mod check;
mod clean;
#[cfg(feature = "gen-wasm")]
mod component;
#[cfg(feature = "gen-wasm")]
mod component_download;
mod conformance;
mod consumer;
mod diff;
mod doc;
mod end_to_end;
mod external;
mod fmt;
mod generation;
#[cfg(feature = "gen-wasm")]
mod generation_pin;
mod global;
mod inspect;
mod list;
mod new;
#[cfg(feature = "gen-wasm")]
mod offer;
mod output;
mod pin;
mod release;
mod remove;
mod store;
mod store_stamp;
// The prompts are asked on a terminal, which these tests give the binary.
#[cfg(unix)]
mod store_terminal;
// Following a process works on 64-bit Linux only. The names it shows are checked
// against generated code.
#[cfg(all(target_os = "linux", target_pointer_width = "64", feature = "gen-wasm"))]
mod trace;
