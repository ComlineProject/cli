//! `comline fmt` — format schemas (`.ids`) and package configs (`.idp`)
//! with `comline-formatter`.
//!
//! Each file is formatted with the config file found for it: the nearest
//! `format.idf` or `comline-format.kdl` above it, or the defaults. A file is
//! written only when its formatted text holds to the formatter's own checks
//! (same tokens, same comments, formatting again changes nothing); one that
//! doesn't is reported and left as it is.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use comline_formatter::config::{self, Config};
use comline_formatter::verify::{format_checked, Violation};
use comline_formatter::Language;
use miette::{IntoDiagnostic, Result, WrapErr};

use crate::commands::ensure_package;
use crate::ui;

/// Directories never searched for files to format.
const SKIPPED: &[&str] = &["target", "node_modules"];

pub fn run(
    work_dir: &Path,
    paths: &[PathBuf],
    check: bool,
    print_config: bool,
    explain: bool,
) -> Result<()> {
    let paths: Vec<PathBuf> = paths
        .iter()
        .map(|p| {
            if p.is_absolute() {
                p.clone()
            } else {
                work_dir.join(p)
            }
        })
        .collect();

    if print_config {
        let dir = match paths.first() {
            Some(p) if p.is_dir() => p.clone(),
            Some(p) => p
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| work_dir.to_path_buf()),
            None => work_dir.to_path_buf(),
        };
        return show_config(work_dir, &dir);
    }

    let files = if paths.is_empty() {
        ensure_package(work_dir)?;
        let mut files = vec![];
        collect(work_dir, &mut files)?;
        files
    } else {
        let mut files = vec![];
        for path in &paths {
            if path.is_dir() {
                collect(path, &mut files)?;
            } else if Language::from_path(path).is_some() {
                files.push(path.clone());
            } else if path.exists() {
                miette::bail!(
                    "`{}` isn't a .ids or .idp file",
                    ui::shown_path(work_dir, path)
                );
            } else {
                miette::bail!("`{}` doesn't exist", ui::shown_path(work_dir, path));
            }
        }
        files
    };

    ui::step(format!(
        "{}{}",
        if explain {
            "Explaining"
        } else if check {
            "Checking formatting"
        } else {
            "Formatting"
        },
        ui::at_path(work_dir)
    ));

    let mut configs: HashMap<PathBuf, Config> = HashMap::new();
    let mut changed = vec![];
    let mut failed = vec![];
    for file in &files {
        let shown = ui::shown_path(work_dir, file);
        let language = Language::from_path(file).expect("only .ids and .idp files are collected");
        let dir = file.parent().unwrap_or(work_dir).to_path_buf();
        let config = match configs.get(&dir) {
            Some(config) => config,
            None => {
                let config = config::for_dir(&dir).map_err(|e| miette::miette!("{e}"))?;
                configs.entry(dir).or_insert(config)
            }
        };
        let settings = config.settings();
        let source = std::fs::read_to_string(file)
            .into_diagnostic()
            .wrap_err_with(|| format!("reading {shown}"))?;

        if explain {
            match comline_formatter::explain(&source, language, &settings) {
                Ok(explanations) => {
                    for e in explanations {
                        let (line, column) = comline_formatter::line_column(&source, e.at);
                        println!("{shown}:{line}:{column}: {}", e.message);
                    }
                }
                Err(error) => failed.push(failure(&shown, &source, &Violation::Input(error))),
            }
            continue;
        }

        match format_checked(&source, language, &settings) {
            Ok(formatted) if formatted == source => {}
            Ok(formatted) => {
                if !check {
                    std::fs::write(file, formatted)
                        .into_diagnostic()
                        .wrap_err_with(|| format!("writing {shown}"))?;
                }
                changed.push(file.clone());
            }
            Err(violation) => failed.push(failure(&shown, &source, &violation)),
        }
    }

    for failure in &failed {
        ui::error(failure);
    }
    if explain {
        return finish(&failed, files.len());
    }
    if check {
        if !changed.is_empty() {
            ui::group("Not formatted");
            ui::tree(work_dir, &changed);
            ui::help("run `comline fmt` to format them");
            miette::bail!(
                "{} of {} file(s) aren't formatted",
                changed.len(),
                files.len()
            );
        }
    } else if !changed.is_empty() {
        ui::group("Formatted");
        ui::tree(work_dir, &changed);
    }
    finish(&failed, files.len())?;
    if check {
        ui::success(format!("{} file(s) formatted", files.len()));
    } else {
        ui::success(format!(
            "{} of {} file(s) changed",
            changed.len(),
            files.len()
        ));
    }
    Ok(())
}

fn finish(failed: &[String], total: usize) -> Result<()> {
    if failed.is_empty() {
        Ok(())
    } else {
        Err(miette::miette!(
            "{} of {total} file(s) couldn't be formatted",
            failed.len()
        ))
    }
}

/// Why a file wasn't formatted, for the error list.
fn failure(shown: &str, source: &str, violation: &Violation) -> String {
    match violation {
        Violation::Input(comline_formatter::Error::Syntax(_)) => {
            format!("{shown}: doesn't parse; `comline package check` shows where")
        }
        Violation::Input(comline_formatter::Error::Rules(conflict)) => {
            let (line, column) = comline_formatter::line_column(source, conflict.at);
            format!("{shown}:{line}:{column}: {conflict}")
        }
        // The formatter's output failed its own checks: a bug, and the file
        // is left as it was.
        other => format!(
            "{shown}: left as it is: the formatter's output failed its own check ({other:?}); please report this"
        ),
    }
}

/// The `.ids` and `.idp` files under `dir`, sorted, leaving out hidden
/// directories (`.comline/`, `.git/`) and build output.
fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .into_diagnostic()
        .wrap_err_with(|| format!("reading {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if path.is_dir() {
            if !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
                collect(&path, files)?;
            }
        } else if Language::from_path(&path).is_some() {
            files.push(path);
        }
    }
    Ok(())
}

fn show_config(work_dir: &Path, dir: &Path) -> Result<()> {
    let found = config::find(dir).map_err(|e| miette::miette!("{e}"))?;
    let config = config::for_dir(dir).map_err(|e| miette::miette!("{e}"))?;
    match found {
        Some(file) => println!("// {}", ui::shown_path(work_dir, &file)),
        None => println!("// no format.idf or comline-format.kdl: the defaults"),
    }
    print!("{}", config.describe());
    Ok(())
}
