//! `comline config` — the `comline.toml` that says where and how code is
//! generated: `init` writes one, `show` says which one a run reads and what
//! it resolves to, `check` validates it.
//!
//! A package's own `comline.toml` configures it. A consumer's names the
//! package it generates (`package = "../api"`) and lives in the consumer's
//! tree (docs#217).

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use comline_codegen::config::{self as gen_config, Overrides, VersionSpec, FILE_NAME};
use comline_codegen::Mode;
use comline_codegen_pipeline::linking::{absolute, plain, relative};
use comline_codegen_pipeline::locate::Located;
use comline_core::package::config::is_package_path;
use miette::{miette, IntoDiagnostic, Result, WrapErr};

use crate::commands::{core_err, doc, locate, new};
use crate::error::CliError;
use crate::ui;

/// Where a consumer's package comes from, as `config init` asks for it.
/// Only a directory can be picked for now; the others are listed so it's
/// known they're coming (cli#205 §5a).
const SOURCES: &[(&str, bool)] = &[
    ("A directory on disk", true),
    ("A git repository", false),
    ("A registry", false),
];

/// `comline config init`: in a package, its default `comline.toml`; anywhere
/// else, a consumer's, naming the package (`--package`, or asked for on a
/// terminal). Never over a `comline.toml` that exists.
pub fn init(work_dir: &Path, package: Option<&Path>) -> Result<()> {
    let path = work_dir.join(FILE_NAME);
    if path.exists() {
        return Err(miette!("`{}` already exists", path.display()));
    }

    if is_package_path(work_dir) {
        if let Some(package) = package {
            return Err(miette!(
                help = "a package's comline.toml configures the package itself; a \
                        comline.toml that generates another package goes in the \
                        consumer's own directory",
                "`{}` is a package, so its comline.toml can't generate `{}`",
                work_dir.display(),
                package.display()
            ));
        }
        write(&path, new::COMLINE_TOML)?;
        ui::success(format!("Wrote {}", path.display()));
        return Ok(());
    }

    if !work_dir.is_dir() {
        return Err(miette!("`{}` is not a directory", work_dir.display()));
    }
    let package = match package {
        Some(package) => resolve(package)?,
        None if interactive() => ask_source(&mut io::stdin().lock(), &mut io::stdout().lock())?,
        None => return Err(CliError::PackageRequired(work_dir.to_path_buf()).into()),
    };

    // Typed from where the command runs; written from the file's directory.
    let written = relative(&plain(&absolute(work_dir)?), &package);
    write(&path, &consumer_toml(&written))?;
    ui::success(format!("Wrote {}", path.display()));
    ui::detail(format!("package = \"{written}\""));
    ui::detail("next: comline generation");
    Ok(())
}

/// The package at `dir`, as typed (from the current directory): absolute,
/// and refused unless it has a `config.idp`.
fn resolve(dir: &Path) -> Result<PathBuf> {
    let package = plain(&absolute(dir)?);
    if !is_package_path(&package) {
        return Err(CliError::NotAPackage(dir.to_path_buf()).into());
    }
    Ok(package)
}

/// Ask where the package is: the menu of [`SOURCES`], then its details.
/// A source that isn't available yet, or a directory that isn't a package,
/// is said and asked again; the end of input stops.
fn ask_source(input: &mut impl BufRead, output: &mut impl Write) -> Result<PathBuf> {
    loop {
        writeln!(output, "Where is the package?").into_diagnostic()?;
        for (n, (source, available)) in SOURCES.iter().enumerate() {
            let note = if *available {
                ""
            } else {
                " (not available yet)"
            };
            writeln!(output, "  {}) {source}{note}", n + 1).into_diagnostic()?;
        }
        let answer = prompt(input, output, "> ")?;
        let chosen = answer
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| SOURCES.get(n));
        match chosen {
            Some((_, true)) => {}
            Some((source, false)) => {
                writeln!(output, "{source} isn't available yet\n").into_diagnostic()?;
                continue;
            }
            None => {
                writeln!(output, "Pick 1 to {}\n", SOURCES.len()).into_diagnostic()?;
                continue;
            }
        }
        loop {
            let dir = prompt(input, output, "Path to the package: ")?;
            if dir.is_empty() {
                continue;
            }
            match resolve(Path::new(&dir)) {
                Ok(package) => return Ok(package),
                Err(e) => writeln!(output, "{e}").into_diagnostic()?,
            }
        }
    }
}

/// One answer, trimmed. The end of input is an error: nothing was written.
fn prompt(input: &mut impl BufRead, output: &mut impl Write, question: &str) -> Result<String> {
    write!(output, "{question}").into_diagnostic()?;
    output.flush().into_diagnostic()?;
    let mut line = String::new();
    if input.read_line(&mut line).into_diagnostic()? == 0 {
        return Err(miette!("no answer; nothing was written"));
    }
    Ok(line.trim().to_string())
}

/// Whether there is a person to ask: stdin and stdout are both a terminal.
fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// A consumer's `comline.toml`: the package it generates, then the
/// settings a package's own file has, all commented out.
fn consumer_toml(package: &str) -> String {
    let (header, settings) = new::COMLINE_TOML
        .split_once("#\n# [generate]")
        .expect("the default comline.toml has a [generate] section");
    let schema = header.lines().next().unwrap_or_default();
    let package = toml::Value::String(package.to_string());
    format!(
        "{schema}
# comline.toml — generates the package named below into this directory:
# `comline generation` writes code here, from the package's schemas.
#
# Which languages are generated comes from that package's `config.idp`
# (`code_generation.languages`); this file says where each one lands.

package = {package}
#
# [generate]{settings}"
    )
}

fn write(path: &Path, contents: &str) -> Result<()> {
    std::fs::write(path, contents)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to write `{}`", path.display()))
}

/// `comline config show`: which `comline.toml` a run here reads, the
/// package it generates, and what each target and `[doc]` resolve to.
pub fn show(work_dir: &Path, config: Option<&Path>) -> Result<()> {
    let located = locate(work_dir, config)?;
    let (targets, declared_error) = targets(&located);

    ui::step(match &located.file {
        Some(file) => format!("Config {}", ui::from_here(file)),
        None => format!(
            "No comline.toml: the package in {} with the defaults",
            ui::from_here(&located.package)
        ),
    });
    let package = relative(&located.dir, &located.package);
    ui::detail(format!("package: {package}"));

    match (targets, declared_error) {
        (Some(targets), _) if targets.is_empty() => ui::detail("targets: none"),
        (Some(targets), _) => {
            for t in targets {
                ui::group(format!("target {}#{}", t.language, t.lang_version));
                ui::detail(format!("out: {}", ui::shown_path(&located.dir, &t.out)));
                match t.mode {
                    Mode::Code => {
                        ui::detail("mode: code");
                        ui::detail(format!("layout: {}", t.layout));
                    }
                    Mode::Lib => ui::detail("mode: lib"),
                }
                ui::detail(format!("package_versions: {}", versions(&t.versions)));
                if let Some(generator) = &t.generator {
                    ui::detail(format!(
                        "generator: {}",
                        ui::shown_path(&located.dir, generator)
                    ));
                }
                if let Some(reason) = &t.validate_on_decode_off {
                    ui::detail(format!("validate_on_decode: off ({reason})"));
                }
            }
        }
        (None, Some(e)) => ui::warn(format!("targets: {e}")),
        (None, None) => {}
    }

    let (out, formats) =
        doc::out_and_formats(&located.dir, &located.toml.doc, &doc::Flags::default())?;
    ui::group("doc");
    ui::detail(format!("out: {}", ui::shown_path(&located.dir, &out)));
    ui::detail(format!("formats: {}", formats.join(", ")));
    Ok(())
}

/// `comline config check`: the `comline.toml` a run here reads parses, its
/// package exists and compiles, and every target and `[doc]` resolve
/// against it. `package check` validates the package itself.
pub fn check(work_dir: &Path, config: Option<&Path>) -> Result<()> {
    let located = locate(work_dir, config)?;
    ui::step(match &located.file {
        Some(file) => format!("Checking {}", ui::from_here(file)),
        None => format!(
            "Checking the defaults of the package in {}",
            ui::from_here(&located.package)
        ),
    });
    match targets(&located) {
        (Some(_), _) => {}
        (None, Some(e)) => return Err(e),
        (None, None) => unreachable!("targets returns one of the two"),
    }
    doc::out_and_formats(&located.dir, &located.toml.doc, &doc::Flags::default())?;
    ui::success("Config is valid");
    Ok(())
}

/// Every target `located`'s file resolves to, against the languages its
/// package declares: what `generation` would generate. The error when the
/// package doesn't compile or a target doesn't resolve.
fn targets(
    located: &Located,
) -> (
    Option<Vec<gen_config::ResolvedTarget>>,
    Option<miette::Report>,
) {
    let spinner = ui::spinner("compiling the package");
    let compiled = comline_core::package::build::compile_package(&located.package);
    ui::finish_spinner(spinner);
    let context = match compiled {
        Ok(context) => context,
        Err(e) => return (None, Some(core_err("the package doesn't compile", e))),
    };
    let declared = context
        .config_frozen
        .as_deref()
        .map(comline_codegen::targets::declared)
        .unwrap_or_default();
    match gen_config::resolve(
        &located.toml,
        &declared,
        &located.dir,
        &Overrides::default(),
    ) {
        Ok(targets) => (Some(targets), None),
        Err(e) => (None, Some(e)),
    }
}

fn versions(spec: &VersionSpec) -> String {
    match spec {
        VersionSpec::Latest => "latest".to_string(),
        VersionSpec::All => "all".to_string(),
        VersionSpec::List(list) => list.join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(answers: &str) -> (Result<PathBuf>, String) {
        let mut output = Vec::new();
        let result = ask_source(&mut answers.as_bytes(), &mut output);
        (result, String::from_utf8(output).unwrap())
    }

    #[test]
    fn the_menu_lists_every_source_and_asks_again_for_one_not_available() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("config.idp"), "").unwrap();
        let dir = temp.path().display().to_string();

        let (result, output) = asked(&format!("2\n9\n1\n{dir}\n"));
        assert_eq!(result.unwrap(), plain(&absolute(temp.path()).unwrap()));
        assert!(output.contains("1) A directory on disk\n"), "{output}");
        assert!(
            output.contains("2) A git repository (not available yet)"),
            "{output}"
        );
        assert!(
            output.contains("3) A registry (not available yet)"),
            "{output}"
        );
        assert!(
            output.contains("A git repository isn't available yet"),
            "{output}"
        );
        assert!(output.contains("Pick 1 to 3"), "{output}");
    }

    #[test]
    fn a_directory_that_isnt_a_package_is_asked_again() {
        let temp = tempfile::tempdir().unwrap();
        let (result, output) = asked(&format!("1\n{}\n", temp.path().display()));
        assert!(result.is_err(), "no more answers");
        assert!(output.contains("is not a Comline package"), "{output}");
        assert_eq!(
            output.matches("Path to the package: ").count(),
            2,
            "{output}"
        );
    }

    #[test]
    fn a_consumer_file_names_its_package_and_comments_the_rest() {
        let written = consumer_toml("../api");
        assert!(written.starts_with("#:schema "), "{written}");
        assert!(written.contains("\npackage = \"../api\"\n"), "{written}");
        assert!(written.contains("\n# [generate]\n"), "{written}");
        let parsed = gen_config::ComlineToml::parse(&written).unwrap();
        assert_eq!(parsed.package.unwrap().path(), "../api");
    }
}
