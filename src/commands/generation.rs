//! `comline generation` — validate, then write generated code for each target.
//!
//! Output location, layout, mode and version selection come from `comline.toml`
//! `[generate]` (`--out` / `--layout` / `--mode` override per run): the
//! nearest one, or `--config`'s. When it names its `package`, that package is
//! generated into the file's own tree (docs#217). The target
//! list comes from `[[generate.target]]` there, or — if none is listed — from
//! `code_generation.languages` in `config.idp`.
//!
//! `package_versions = "latest"` (the default) generates the working tree with
//! `compile_package` — no `.comline/` write, no version bump. `"all"` or an
//! explicit list reads committed versions from the CAS chain instead.
//!
//! The generation itself is `comline_codegen_pipeline::generate`'s: it plans
//! every file of every target, and of each linked dependency's crate. This
//! command runs external generators for it ([`CliHost`]), shows what happens,
//! and writes the plan once all of it generated, so a failure leaves nothing
//! half written.

use std::path::{Path, PathBuf};
use std::time::Duration;

use comline_codegen::config::Overrides;
use comline_codegen::program::Program;
use comline_codegen::protocol::{Description, GenerateRequest, Response};
use comline_codegen::{Mode, Registry};
use comline_codegen_pipeline::generate::{self, Described, Event, Host, Plan};
use comline_codegen_pipeline::locate::Located;
use comline_core::schema::idl::constants::SCHEMA_EXTENSION;
use indicatif::ProgressBar;
use miette::{IntoDiagnostic, Result, WrapErr};

use crate::commands::locate;
use crate::external::External;
use crate::{components, error, offer, ui, watch};

/// The generator registry, composed from the per-language `comline-codegen-*`
/// crates this CLI was built with — one `register()` per crate, each behind its
/// `gen-<lang>` cargo feature (both on by default). A build without a feature
/// never compiles that generator crate or its dependency tree.
pub(crate) fn generator_registry() -> Registry {
    #[allow(unused_mut)]
    let mut registry = Registry::new();

    #[cfg(feature = "gen-rust")]
    comline_codegen_rust::register(&mut registry);

    #[cfg(feature = "gen-typescript")]
    comline_codegen_typescript::register(&mut registry);

    registry
}

pub fn run(
    work_dir: &Path,
    config: Option<&Path>,
    overrides: &Overrides,
    dry_run: bool,
    list: bool,
    watching: bool,
) -> Result<()> {
    let located = locate(work_dir, config)?;

    if watching {
        let paths = watch::paths(&located.package, located.file.as_deref());
        // Found again on every run: the file may have changed.
        watch::run(&paths, "generate", || {
            generate_once(locate(work_dir, config)?, overrides, dry_run, list)
        })
    } else {
        generate_once(located, overrides, dry_run, list)
    }
}

fn generate_once(located: Located, overrides: &Overrides, dry_run: bool, list: bool) -> Result<()> {
    let registry = generator_registry();
    let mut host = CliHost {
        dry_run,
        externals: Vec::new(),
        spinner: None,
    };
    let generated = generate::generate_package(located, overrides, &registry, &mut host);
    if let Some(spinner) = host.spinner.take() {
        ui::finish_spinner(spinner);
    }
    let plan = generated.map_err(error::from_pipeline)?;
    let written = write_plan(&plan, dry_run, list)?;

    ui::success(if dry_run {
        format!("Would write {written} file(s)")
    } else {
        format!("Generated {written} file(s)")
    });
    Ok(())
}

/// Write every file of `plan` and make its removals (none on a dry run), and
/// show each target with what it writes: a tree, or with `list` each file
/// beside where it came from. Returns how many files there are.
fn write_plan(plan: &Plan, dry_run: bool, list: bool) -> Result<usize> {
    let mut written = 0usize;
    for target in &plan.targets {
        let label = format!(
            "language: {}, version: {}, mode: {}",
            target.language,
            target.lang_version,
            match target.mode {
                Mode::Code => "code",
                Mode::Lib => "lib",
            },
        );
        ui::detail(if ui::plain() {
            label
        } else {
            format!("⚙️  {label}")
        });

        let multi = target.versions.len() > 1;
        for version in &target.versions {
            // Every destination, whether or not it gets written: the tree is
            // drawn from these, so a dry run reports what *would* be written
            // rather than guessing at it.
            let mut destinations: Vec<PathBuf> = Vec::with_capacity(version.files.len());
            for file in &version.files {
                if !dry_run {
                    write_file(&file.dest, &file.contents)?;
                }
                if list {
                    let shown = ui::shown_path(&target.config, &file.dest);
                    match &file.schema {
                        // The schema each file came from, which the tree
                        // can't show - the one thing `--list` has that the
                        // default doesn't.
                        Some(schema) => {
                            let tag = if multi {
                                format!("[{}] ", version.package_version)
                            } else {
                                String::new()
                            };
                            ui::detail(format!(
                                "     {tag}{schema}.{SCHEMA_EXTENSION} {} {shown}",
                                ui::arrow()
                            ));
                        }
                        None => ui::detail(format!("     {} {} {shown}", file.path, ui::arrow())),
                    }
                }
                destinations.push(file.dest.clone());
                written += 1;
            }
            if !list {
                ui::tree(&target.config, &destinations);
            }
        }
    }
    // Copies of linked dependencies an earlier run left that this one
    // doesn't generate, each unedited since by its record.
    for dir in &plan.removed {
        if dry_run {
            ui::detail(format!("would remove {}", dir.display()));
            continue;
        }
        std::fs::remove_dir_all(dir)
            .into_diagnostic()
            .wrap_err_with(|| format!("failed to remove `{}`", dir.display()))?;
        ui::detail(format!("removed {}", dir.display()));
    }
    Ok(written)
}

/// What `comline generation` does for the pipeline: runs external
/// generators, each opened and described once per run, and shows what
/// happens.
struct CliHost {
    dry_run: bool,
    /// External generators by what names them and timeout.
    externals: Vec<((Program, Duration), (External, Description))>,
    /// Shown while a package's schemas compile.
    spinner: Option<ProgressBar>,
}

impl CliHost {
    fn external(
        &mut self,
        program: &Program,
        timeout: Duration,
    ) -> Result<&(External, Description)> {
        let key = (program.clone(), timeout);
        let at = match self.externals.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                let generator = External::open(program, timeout)?;
                let description = generator.describe()?;
                self.externals.push((key, (generator, description)));
                self.externals.len() - 1
            }
        };
        Ok(&self.externals[at].1)
    }
}

impl Host for CliHost {
    fn describe(&mut self, program: &Program, timeout: Duration) -> Result<Described> {
        let (generator, description) = self.external(program, timeout)?;
        Ok(Described {
            name: generator.name.clone(),
            description: description.clone(),
        })
    }

    fn generate(
        &mut self,
        program: &Program,
        timeout: Duration,
        request: GenerateRequest,
    ) -> Result<Response> {
        let (generator, _) = self.external(program, timeout)?;
        generator.answer(request)
    }

    fn default_generator(
        &mut self,
        language: &str,
        builtin: Option<&str>,
    ) -> Result<Option<Program>> {
        let found = components::default_generator(language, builtin)?;
        if found.is_some() || builtin.is_some() {
            return Ok(found);
        }
        offer::for_language(language)?;
        components::default_generator(language, builtin)
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Package(dir) => ui::step(format!(
                "Generating code{}{}",
                ui::at_path(&dir),
                if self.dry_run {
                    " - dry run, nothing written"
                } else {
                    ""
                },
            )),
            Event::Compiling => self.spinner = Some(ui::spinner("validating schemas")),
            Event::Compiled => {
                if let Some(spinner) = self.spinner.take() {
                    ui::finish_spinner(spinner);
                }
            }
            Event::Warning(warning) => ui::warn(warning),
            Event::Note(note) => ui::note(note),
        }
    }

    fn quiet(&self) -> bool {
        !ui::verbose()
    }
}

fn write_file(dest: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .into_diagnostic()
            .wrap_err_with(|| format!("failed to create `{}`", parent.display()))?;
    }
    std::fs::write(dest, contents)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to write `{}`", dest.display()))
}
