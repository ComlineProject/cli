//! `comline package check` — validate the package without freezing a version.

use std::path::Path;

use comline_core::package::config::dependency::OLD_DEPS_CACHE_DIR;
use miette::Result;

use crate::commands::{core_err, ensure_package};
use crate::ui;

pub fn run(work_dir: &Path) -> Result<()> {
    ensure_package(work_dir)?;

    ui::step(format!("Validating package{}", ui::at_path(work_dir)));
    let spinner = ui::spinner("compiling schemas");
    let outcome = comline_core::package::build::compile_package(work_dir);
    ui::finish_spinner(spinner);

    let context = outcome.map_err(|e| {
        let detail = format!("{e:#}");
        let unbounded = crate::bounds_migration::Unbounded::of(&detail);
        if unbounded.is_empty() {
            core_err("validation failed", e)
        } else {
            let hint = crate::bounds_migration::hint(&unbounded);
            miette::miette!("validation failed:\n\n{detail}\n{hint}")
        }
    })?;
    for warning in context.rendered_warnings() {
        ui::warn(warning);
    }
    if work_dir.join(OLD_DEPS_CACHE_DIR).is_dir() {
        ui::note(format!(
            "{OLD_DEPS_CACHE_DIR}/ is no longer used: git dependencies are fetched into the shared \
             cache (`comline cache dir`). `comline store prune` removes it"
        ));
    }

    ui::success("Check passed");
    Ok(())
}
