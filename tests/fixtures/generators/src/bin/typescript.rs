//! The official TypeScript generator as an external one: what comline-typescript's
//! `comline-gen-typescript` binary is.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut registry = comline_codegen::Registry::new();
    comline_codegen_typescript::register(&mut registry);
    comline_codegen::protocol::serve_stdio(&registry)
}
