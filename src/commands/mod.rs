//! One module per subcommand. Each exposes a `run(...)` that returns
//! `miette::Result<()>`; `main` maps the error to an exit code.

pub mod accept;
pub mod add;
pub mod build;
pub mod cache;
pub mod check;
pub mod clean;
pub mod completions;
pub mod component;
pub mod config;
pub mod conformance;
pub mod diff;
pub mod doc;
pub mod fix;
pub mod fmt;
pub mod generation;
pub mod generation_pin;
pub mod inspect;
pub mod list;
pub mod new;
pub mod pin;
pub mod release;
pub mod remove;
pub mod store;
pub mod targets;
pub mod trace;

use std::path::Path;

use comline_codegen_pipeline::locate::Located;
use miette::Result;

use crate::error::{self, CliError};
use crate::ui;

/// Fail unless `dir` contains a `config.idp`: for the commands that change a
/// package or its history, which run in the package's own directory. In a
/// consumer's directory ([`CliError::NotThePackage`]) the error names the
/// package its `comline.toml` generates; anywhere else it's
/// [`CliError::NotAPackage`].
pub fn ensure_package(dir: &Path) -> Result<()> {
    if comline_core::package::config::is_package_path(dir) {
        return Ok(());
    }
    if let Ok(Located {
        file: Some(file),
        package,
        ..
    }) = Located::find(dir)
    {
        return Err(CliError::NotThePackage {
            dir: ui::from_here(dir),
            file: ui::from_here(&file),
            package: ui::from_here(&package),
        }
        .into());
    }
    Err(CliError::NotAPackage(dir.to_path_buf()).into())
}

/// The `comline.toml` a command that reads it works from, and the package it
/// generates (docs#217): `config`'s file (`--config`), or the nearest
/// `comline.toml` from `work_dir` up, or a package there with no file of its
/// own.
pub fn locate(work_dir: &Path, config: Option<&Path>) -> Result<Located> {
    match config {
        Some(file) => Located::file(file),
        None => Located::find(work_dir),
    }
    .map_err(error::from_locate)
}

/// Wrap a `comline-core` (`eyre`) error as a `miette` one for the reporting
/// path. `{:#}` renders the message plus its cause chain, without a
/// backtrace. `comline-core`'s own diagnostics (parse/validation errors)
/// now arrive as a multi-line, already-rendered `ariadne` source snippet
/// (`comline_core::diagnostics::render`) - gluing `"{context}: "` onto the
/// front of that would run the prefix into the snippet's own box-drawing on
/// one line, so a multi-line detail gets its own paragraph instead.
pub fn core_err(context: &str, e: impl std::fmt::Display) -> miette::Report {
    let detail = format!("{e:#}");
    if detail.contains('\n') {
        miette::miette!("{context}:\n\n{detail}")
    } else {
        miette::miette!("{context}: {detail}")
    }
}
