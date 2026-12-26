//! `comline generation` — validate, then write generated code for each target.
//!
//! Output location, layout, mode and version selection come from `comline.toml`
//! `[generate]` (`--out` / `--layout` / `--mode` override per run): the
//! nearest one, or `--config`'s. When it names its `package`, that package is
//! generated into the file's own tree (docs#217). The target
//! list comes from `[[generate.target]]` there, or — if none is listed — from
//! `code_generation.languages` in `config.idp`.
//!
//! A target whose `generator` isn't set takes the one its packages were proven
//! with (`comline generation pin`), or else Comline's own that is installed.
//!
//! `package_versions = "latest"` (the default) generates the working tree with
//! `compile_package` — no `.comline/` write, no version bump. `"all"` or an
//! explicit list reads committed versions from the CAS chain instead.
//!
//! The generation itself is `comline_codegen_pipeline::generate`'s: it plans
//! every file of every target, and of each linked dependency's crate. This
//! command runs the generators for it ([`CliHost`]), none of which is built in,
//! shows what happens, and writes the plan once all of it generated, so a
//! failure leaves nothing half written.

use std::path::{Path, PathBuf};
use std::time::Duration;

use comline_codegen::config::Overrides;
use comline_codegen::program::Program;
use comline_codegen::protocol::{Description, GenerateRequest, Response};
use comline_codegen::targets::Proven;
use comline_codegen::{Mode, Registry};
use comline_codegen_pipeline::generate::{self, Described, Event, Host, Plan};
use comline_codegen_pipeline::locate::Located;
use comline_components::Installed;
use comline_core::package::config::ir::frozen::ProvenGenerator;
use comline_core::schema::idl::constants::SCHEMA_EXTENSION;
use indicatif::ProgressBar;
use miette::{IntoDiagnostic, Result, WrapErr};

use crate::commands::locate;
use crate::external::External;
use crate::trust::Use;
use crate::{components, error, offer, ui, watch};

/// What the command line says besides `comline.toml`'s own settings.
pub struct Flags {
    pub dry_run: bool,
    pub list: bool,
    pub watch: bool,
    /// Generators that may run without a question.
    pub allow_unsafe: Vec<String>,
}

pub fn run(
    work_dir: &Path,
    config: Option<&Path>,
    overrides: &Overrides,
    flags: &Flags,
) -> Result<()> {
    let located = locate(work_dir, config)?;

    if flags.watch {
        let paths = watch::paths(&located.package, located.file.as_deref());
        // Found again on every run: the file may have changed.
        watch::run(&paths, "generate", || {
            generate_once(locate(work_dir, config)?, overrides, flags)
        })
    } else {
        generate_once(located, overrides, flags)
    }
}

fn generate_once(located: Located, overrides: &Overrides, flags: &Flags) -> Result<()> {
    let dry_run = flags.dry_run;
    let mut host = CliHost {
        dry_run,
        project: located.dir.clone(),
        allowed: flags.allow_unsafe.clone(),
        externals: Vec::new(),
        spinner: None,
        proving: false,
    };
    let generated = generate::generate_package(located, overrides, &Registry::new(), &mut host);
    if let Some(spinner) = host.spinner.take() {
        ui::finish_spinner(spinner);
    }
    let plan = generated.map_err(error::from_pipeline)?;
    let written = write_plan(&plan, dry_run, flags.list)?;

    ui::success(if dry_run {
        format!("Would write {written} file(s)")
    } else {
        format!("Generated {written} file(s)")
    });
    Ok(())
}

/// Generates `package` for `language` with `generator`, as it's declared and
/// without its `comline.toml`, and writes nothing: whether it can.
pub fn prove(
    package: &Path,
    language: &str,
    generator: &Installed,
    allowed: &[String],
) -> Result<()> {
    let dir = package
        .canonicalize()
        .into_diagnostic()
        .wrap_err_with(|| format!("couldn't read `{}`", package.display()))?;
    let mut host = CliHost {
        dry_run: true,
        project: dir.clone(),
        allowed: allowed.to_vec(),
        externals: Vec::new(),
        spinner: None,
        proving: true,
    };
    // Named, so that what the packages name now doesn't choose.
    let named = format!(
        "[[generate.target]]\nlanguage = \"{language}\"\ngenerator = {}\n",
        components::program(generator).toml()
    );
    let located = Located {
        toml: toml::from_str(&named).into_diagnostic()?,
        file: None,
        dir: dir.clone(),
        package: dir,
    };
    let overrides = Overrides {
        target: Some(language),
        ..Default::default()
    };
    let generated = generate::generate_package(located, &overrides, &Registry::new(), &mut host);
    if let Some(spinner) = host.spinner.take() {
        ui::finish_spinner(spinner);
    }
    generated.map(drop).map_err(error::from_pipeline)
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
    /// The directory of the `comline.toml` that names the generators.
    project: PathBuf,
    /// Generators that may run without a question.
    allowed: Vec<String>,
    /// External generators by what names them and timeout.
    externals: Vec<((Program, Duration), (External, Description))>,
    /// Shown while a package's schemas compile.
    spinner: Option<ProgressBar>,
    /// Whether the run is only to try a generator ([`prove`]). Such a run shows
    /// only its warnings.
    proving: bool,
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
                let usage = Use {
                    project: &self.project,
                    what: "generator",
                    allowed: &self.allowed,
                };
                let generator = External::open(program, timeout, &usage)?;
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
            hash: Some(format!("blake3:{}", generator.hash()?)),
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
        _builtin: Option<&str>,
    ) -> Result<Option<Program>> {
        offer::for_language(language)?;
        components::default_generator(language)
    }

    fn proven_generator(
        &mut self,
        language: &str,
        proven: &ProvenGenerator,
    ) -> Result<Option<Program>> {
        components::proven(language, proven).map(Some)
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Package(_) | Event::Note(_) | Event::ProvenWithAnother { .. }
                if self.proving => {}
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
            Event::ProvenWithAnother {
                language,
                generator,
                packages,
            } => {
                ui::warn(format!(
                    "{language}: {generator} isn't what these packages were proven with, so what \
                     they guarantee doesn't cover this output:"
                ));
                for Proven { package, generator } in packages {
                    ui::detail(format!(
                        "{package}: {} {} ({})",
                        generator.name,
                        generator.version,
                        short(&generator.hash)
                    ));
                }
            }
        }
    }

    fn quiet(&self) -> bool {
        !ui::verbose()
    }
}

/// Enough of a hash to tell two files of one version apart.
fn short(hash: &str) -> &str {
    hash.get(.."blake3:".len() + 12).unwrap_or(hash)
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
