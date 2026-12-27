//! `comline generation clean` — remove generated code.
//!
//! Only the output of `comline generation`. The `.comline/` store (the version
//! history) is left alone — `comline store reset` starts a new one. Like
//! `generation`, it reads the nearest `comline.toml` (or `--config`'s), and
//! the declared languages from the package that file generates.

use std::path::{Path, PathBuf};

use comline_core::package::build;
use comline_core::package::config::ir::frozen::FrozenUnit as ConfigUnit;
use miette::{IntoDiagnostic, Result, WrapErr};

use crate::commands::locate;
use crate::ui;
use comline_codegen::config::{self as gen_config, DeclaredLang, Overrides};
use comline_codegen_pipeline::locate::Located;
use comline_codegen_pipeline::output;

pub fn run(
    work_dir: &Path,
    config: Option<&Path>,
    dry_run: bool,
    target: Option<&str>,
) -> Result<()> {
    let located = locate(work_dir, config)?;
    let out_dir = located.dir.clone();

    ui::step(format!("Cleaning{}", ui::at_path(&out_dir)));

    let mut targets: Vec<PathBuf> = generated_files_for(located, target)?;
    targets.sort();
    targets.dedup();

    if targets.is_empty() {
        ui::success("Nothing to clean");
        return Ok(());
    }

    for target in &targets {
        let shown = target.strip_prefix(&out_dir).unwrap_or(target).display();
        if dry_run {
            ui::detail(format!("would remove {shown}"));
            continue;
        }
        remove(target).wrap_err_with(|| format!("failed to remove `{}`", target.display()))?;
        ui::detail(format!("removed {shown}"));
    }

    ui::success(if dry_run {
        "Dry run complete — nothing was deleted"
    } else {
        "Clean complete"
    });
    Ok(())
}

/// Best-effort list of what `generation` would have written, resolved the same way
/// it resolves it (`comline.toml` `[generate]`, else the congregation's
/// declared languages). For each target this is the whole output root, or the
/// individual rendered files when a target `target` leaves out has its own
/// there. Empty if the package does not currently compile. An output root
/// `generation` would refuse is an error here too ([`output::check`]).
///
/// `target` narrows it to one language (`--target`), matched the way
/// `generation --target` matches it. A language no target matches is an error;
/// with no `target`, targets that don't resolve are nothing to clean.
fn generated_files_for(located: Located, target: Option<&str>) -> Result<Vec<PathBuf>> {
    let Located {
        toml: cfg,
        dir: work_dir,
        package,
        ..
    } = located;
    let work_dir = work_dir.as_path();
    let Ok(context) = build::compile_package(&package) else {
        ui::note("skipping generated-file cleanup: package does not compile");
        return Ok(Vec::new());
    };
    let Some(config_units) = &context.config_frozen else {
        return Ok(Vec::new());
    };

    let declared: Vec<DeclaredLang> = config_units
        .iter()
        .filter_map(|u| match u {
            ConfigUnit::CodeGeneration(g) => {
                g.name.split_once('#').map(|(lang, ver)| DeclaredLang {
                    language: lang.to_owned(),
                    lang_version: ver.to_owned(),
                })
            }
            _ => None,
        })
        .collect();
    let spec_version = config_units
        .iter()
        .find_map(|u| match u {
            ConfigUnit::SpecificationVersion(v) => Some(v.to_string()),
            _ => None,
        })
        .unwrap_or_default();

    let overrides = Overrides {
        target,
        ..Overrides::default()
    };
    let targets = match gen_config::resolve(&cfg, &declared, work_dir, &overrides) {
        Ok(targets) => targets,
        Err(e) if target.is_some() => return Err(e),
        Err(_) => return Ok(Vec::new()),
    };
    for t in &targets {
        output::check(t, work_dir, &package)?;
    }
    // The targets `target` leaves out. One whose output root is a selected
    // target's root, or inside it, keeps that root: only the selected files go.
    let others = match target {
        Some(_) => gen_config::resolve(&cfg, &declared, work_dir, &Overrides::default())
            .unwrap_or_default()
            .into_iter()
            .filter(|o| !targets.iter().any(|t| t.language == o.language))
            .collect(),
        None => Vec::new(),
    };

    let registry = crate::components::generators();
    let mut files = Vec::new();
    for t in &targets {
        if !t.out.is_dir() {
            continue;
        }
        // Remove it wholesale (stale files too): it's generated code only.
        if !others.iter().any(|o| o.out.starts_with(&t.out)) {
            files.push(t.out.clone());
            continue;
        }
        // Another target shares the root: only touch the exact files. This
        // covers the single-version (`latest`) case.
        let Some((_, ext)) = registry.find(&t.language, &t.lang_version) else {
            ui::warn(format!(
                "left the generated {0} files where they are: which ones they are takes its \
                 generator, and none is installed for `{0}#{1}`",
                t.language, t.lang_version
            ));
            continue;
        };
        for schema_ctx in &context.schema_contexts {
            let schema_ctx = schema_ctx.borrow();
            let namespace = schema_ctx.namespace.join("/");
            let Ok(candidate) = t.dest_for(&namespace, ext, &spec_version, "") else {
                continue;
            };
            if candidate.is_file() {
                files.push(candidate);
            }
        }
    }
    Ok(files)
}

fn remove(path: &Path) -> Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path).into_diagnostic()
    } else {
        std::fs::remove_file(path).into_diagnostic()
    }
}
