//! `comline cache` — the cache git dependencies are fetched into, shared by
//! every package and consumer on the machine (core#346).
//!
//! `COMLINE_CACHE` when it's set, else `comline` in the platform's cache
//! directory. What's in it can always be fetched again, so cleaning it asks
//! nothing; it removes only the `git/` comline keeps there, never the
//! directory `COMLINE_CACHE` names.

use std::path::PathBuf;

use comline_core::package::config::dependency::{cache_root, CACHE_ENV};
use miette::{miette, IntoDiagnostic, Result, WrapErr};

use crate::ui;

/// `comline cache dir`: print where the cache is.
pub fn dir() -> Result<()> {
    println!("{}", root()?.display());
    Ok(())
}

/// `comline cache clean`: remove every repository and checkout in it.
pub fn clean() -> Result<()> {
    let git = root()?.join("git");
    if !git.exists() {
        ui::success(format!("The cache is empty{}", ui::at_path(&git)));
        return Ok(());
    }
    std::fs::remove_dir_all(&git)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to remove `{}`", git.display()))?;
    ui::success(format!("Removed {}", git.display()));
    ui::detail("git dependencies are fetched again when they're next resolved");
    Ok(())
}

fn root() -> Result<PathBuf> {
    cache_root().ok_or_else(|| {
        miette!(
            help = format!("set {CACHE_ENV} to the directory to use"),
            "there's no cache directory: no home directory, or no platform cache directory, is known"
        )
    })
}
