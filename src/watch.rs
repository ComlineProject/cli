//! Shared `--watch` loop for `build` and `generation`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

use miette::{IntoDiagnostic, Result, WrapErr};
use notify_debouncer_mini::notify::RecursiveMode;
use notify_debouncer_mini::{new_debouncer, DebounceEventResult};

use crate::ui;

/// What a package's run reads: `<package>/src`, `config.idp`, and the
/// `comline.toml` that configures it (its own, or a consumer's `config`).
pub fn paths(package: &Path, config: Option<&Path>) -> Vec<PathBuf> {
    let own = package.join("comline.toml");
    vec![
        package.join("src"),
        package.join("config.idp"),
        config.map_or(own, Path::to_path_buf),
    ]
}

/// Run `action` once, then again on every debounced change to one of
/// `paths` (a directory and what's under it, or a file), until interrupted
/// (Ctrl-C). One that doesn't exist is skipped.
///
/// A failing run is reported but does not stop the loop — the point of `--watch`
/// is to keep going while you fix the error.
pub fn run(paths: &[PathBuf], label: &str, mut action: impl FnMut() -> Result<()>) -> Result<()> {
    report(label, action());

    let (tx, rx) = channel::<DebounceEventResult>();
    let mut debouncer = new_debouncer(Duration::from_millis(300), tx)
        .into_diagnostic()
        .wrap_err("failed to start file watcher")?;

    let mut watched = Vec::new();
    for path in paths {
        let mode = if path.is_dir() {
            RecursiveMode::Recursive
        } else if path.is_file() {
            RecursiveMode::NonRecursive
        } else {
            continue;
        };
        debouncer
            .watcher()
            .watch(path, mode)
            .into_diagnostic()
            .wrap_err_with(|| format!("failed to watch `{}`", path.display()))?;
        watched.push(path.display().to_string());
    }

    ui::note(format!(
        "watching {} — press Ctrl-C to stop",
        watched.join(", ")
    ));

    for result in rx {
        match result {
            Ok(events) if !events.is_empty() => {
                ui::note("── change detected, re-running ──");
                report(label, action());
            }
            Ok(_) => {}
            Err(e) => ui::warn(format!("watch error: {e}")),
        }
    }
    Ok(())
}

fn report(label: &str, result: Result<()>) {
    if let Err(report) = result {
        ui::error(format!("{label} failed: {report}"));
        for cause in report.chain().skip(1) {
            ui::error(format!("  caused by: {cause}"));
        }
    }
}
