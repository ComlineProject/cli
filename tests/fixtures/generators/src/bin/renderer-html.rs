//! The official HTML renderer as an external one: what generation's
//! `comline-doc-html` binary is. It states a released component's version, with
//! no content hash.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut registry = comline_codegen::Registry::new();
    registry.register_renderer(comline_codegen::Renderer {
        version: "0.1.0",
        ..comline_doc_html::RENDERER
    });
    comline_codegen::protocol::serve_stdio(&registry)
}
