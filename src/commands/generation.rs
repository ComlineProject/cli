//! `comline generation` — validate, then write generated code for each target.
//!
//! Output location, layout, mode and version selection come from `comline.toml`
//! `[generate]` (`--out` / `--layout` / `--mode` override per run). The target
//! list comes from `[[generate.target]]` there, or — if none is listed — from
//! `code_generation.languages` in `config.idp`.
//!
//! `package_versions = "latest"` (the default) generates the working tree with
//! `compile_package` — no `.comline/` write, no version bump. `"all"` or an
//! explicit list reads committed versions from the CAS chain instead.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::commands::{accept, core_err, ensure_project};
use crate::external::{self, External};
use crate::{error, history, ui, watch};

use comline_codegen::config::{self as gen_config, ComlineToml, DeclaredLang, Overrides};
use comline_codegen::docs::{self, Topic};
use comline_codegen::protocol::{Description, Provenance};
use comline_codegen::request::{self, Unmapped};
use comline_codegen::targets::{self, TargetError};
use comline_codegen::{checks, features, GenerateRequest, Mode, Registry, Resolved, Unresolved};
use comline_codegen_pipeline::linking::{
    absolute, crate_overrides, drop_own_generators, plan_links, LinkedCrate, Linking, DEPS_DIR,
};
use comline_codegen_pipeline::versions::{expand_versions, facts_for, WorkingTree};
use comline_core::diagnostics::{Diagnostic, Severity};
use comline_core::package::build;
use comline_core::package::config::ir::context::ProjectContext;
use comline_core::package::config::ir::frozen::FrozenUnit as ConfigUnit;
use comline_core::schema::idl::constants::SCHEMA_EXTENSION;
use comline_core::schema::ir::compiler::settings::severity::resolve_diagnostic_overrides;
use comline_core::schema::ir::frozen::unit::FrozenUnit;
use comline_core::settings::effective::package_settings;
use comline_core::settings::SettingsSpans;
use miette::{miette, IntoDiagnostic, Result, WrapErr};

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

/// The compiled working-tree schemas, by their canonical namespace (`a::b`,
/// as the IR and the facts have it).
pub(crate) fn live_schemas(context: &ProjectContext) -> Vec<(String, Vec<FrozenUnit>)> {
    context
        .schema_contexts
        .iter()
        .filter_map(|sc| {
            let sc = sc.borrow();
            let units = sc.frozen_schema.borrow().clone()?;
            Some((sc.namespace_joined(), units))
        })
        .collect()
}

/// Which package each working-tree schema came from, as the compile stamped
/// it, by the same namespace.
pub(crate) fn live_provenance(context: &ProjectContext) -> BTreeMap<String, Provenance> {
    context
        .schema_contexts
        .iter()
        .map(|sc| {
            let sc = sc.borrow();
            (sc.namespace_joined(), sc.provenance.clone().into())
        })
        .collect()
}

/// `diagnostic` (a target warning, such as
/// [`targets::UNVERIFIED_VERSION`]) with the package's diagnostics settings
/// applied: `Ok(Some(_))` to print, `Ok(None)` when silenced, `Err(_)` when
/// the settings make it an error.
pub(crate) fn with_settings(
    context: &ProjectContext,
    diagnostic: Diagnostic,
) -> std::result::Result<Option<String>, String> {
    let id = diagnostic.code.id;
    let message = format!("{} ({id})", diagnostic.message);
    let (warnings, fatal) = resolve_diagnostic_overrides(
        &[],
        vec![diagnostic],
        &package_settings(context),
        &SettingsSpans::default(),
    );
    if !fatal.is_empty() {
        return Err(format!(
            "{message} - `diagnostics.\"{id}\".level` makes it an error"
        ));
    }
    Ok((!warnings.is_empty()).then_some(message))
}

pub fn run(
    work_dir: &Path,
    overrides: &Overrides,
    dry_run: bool,
    list: bool,
    watching: bool,
) -> Result<()> {
    ensure_project(work_dir)?;

    if watching {
        watch::run(work_dir, "generate", || {
            generate_once(work_dir, overrides, dry_run, list)
        })
    } else {
        generate_once(work_dir, overrides, dry_run, list)
    }
}

fn generate_once(work_dir: &Path, overrides: &Overrides, dry_run: bool, list: bool) -> Result<()> {
    generate_package(work_dir, overrides, dry_run, list, None)
}

/// Generate the package at `work_dir`. `linking` is where the crates of a
/// package's linked dependencies go, when this package is one of them: its
/// own go beside it, each package once.
fn generate_package(
    work_dir: &Path,
    overrides: &Overrides,
    dry_run: bool,
    list: bool,
    mut linking: Option<&mut Linking>,
) -> Result<()> {
    history::ensure_readable(work_dir)?;
    ui::step(format!(
        "Generating code{}{}",
        ui::at_path(work_dir),
        if dry_run {
            " - dry run, nothing written"
        } else {
            ""
        },
    ));

    let mut cfg = ComlineToml::load(work_dir)?;

    let spinner = ui::spinner("validating schemas");
    let context = build::compile_package(work_dir);

    ui::finish_spinner(spinner);

    let context = context.map_err(|e| core_err("code generation failed", e))?;
    for warning in context.rendered_warnings() {
        ui::warn(warning);
    }

    let Some(config_units) = &context.config_frozen else {
        ui::warn("no package config was produced");
        return Ok(());
    };

    // Languages the congregation declared: `rust#1.85.0` -> ("rust", "1.85.0").
    let declared: Vec<DeclaredLang> = targets::declared(config_units);
    // What each dependency declares, which every target is held to.
    let dependency_declarations = targets::dependency_declarations(&context.dependency_configs);

    let spec_version = request::spec_version(config_units);

    // The wire profiles the package and its dependencies declare, each with its
    // suggested mappings: what a target's `wire` in comline.toml
    // override, beside the official ones every package sees.
    let declared_wire = request::wire_declarations(
        config_units.iter().chain(
            context
                .dependency_configs
                .iter()
                .flat_map(|(_, units)| units),
        ),
    );

    // The working-tree schemas, used for `package_versions = "latest"`, and
    // which package each of them came from.
    let live_schemas = live_schemas(&context);
    let live_provenance = live_provenance(&context);

    // The names the package gives its dependencies, from that.
    let live_dependencies = request::dependency_names(&live_provenance);

    // A linked dependency's own generators aren't run (cli#191): they're
    // programs in its directory, which can be someone else's repository. Its
    // crate is generated with the package's generator instead, set below.
    if linking.is_some() {
        for warning in drop_own_generators(&mut cfg) {
            ui::warn(warning);
        }
    }

    // External generators, described once each. A target that names one
    // and no `language` takes the one language it offers.
    let mut externals = Externals::default();
    for t in &mut cfg.generate.targets {
        if let (Some(generator), true) = (&t.generator, t.language.is_empty()) {
            let timeout = t
                .timeout
                .map(Duration::from_secs)
                .unwrap_or(external::DEFAULT_TIMEOUT);
            let (generator, description) = externals.get(&work_dir.join(generator), timeout)?;
            t.language = external::only_language(&generator.name, description)?;
        }
    }

    let mut targets = gen_config::resolve(&cfg, &declared, work_dir, overrides)?;
    if let Some(linking) = &linking {
        for t in &mut targets {
            t.generator = linking.generator.clone();
            t.timeout = linking.timeout;
        }
    }

    let registry = generator_registry();

    let mut written = 0usize;
    for t in &targets {
        let mode = t.mode;
        for ignored in t.ignored_settings() {
            ui::warn(ignored);
        }

        let (source, ext, connections_doc) = match &t.generator {
            Some(path) => {
                let (generator, description) = externals.get(path, t.timeout)?;
                let info =
                    external::select(&generator.name, description, &t.language, &t.lang_version)?;
                if let Some(below) = targets::below_dependency(
                    &dependency_declarations,
                    &t.language,
                    &t.lang_version,
                ) {
                    return Err(miette!("target `{}`: {below}", t.language));
                }

                let ext = info.ext.clone();

                // The page the generator itself names for its connections.
                let connections_doc = info.doc(Topic::Connections).map(str::to_owned);
                (Source::External(generator), ext, connections_doc)
            }
            None => {
                // Reached for every language the congregation declares now, not only
                // for one named by a `[[generate.target]]`, so it says what to do
                // about it: `only` is how a consumer whose binary can't produce a
                // language says so on purpose.
                let resolved: Resolved = match targets::resolve(
                    &registry,
                    &dependency_declarations,
                    &t.language,
                    &t.lang_version,
                ) {
                    Ok(resolved) => resolved,
                    Err(TargetError::Unresolved(Unresolved::UnknownLanguage { .. })) => {
                        return Err(miette!(
                            "no generator for `{}` (version `{}`)\n  \
                     help: this build of comline has no {} generator. Install one that \
                     does, or narrow the set in {}:\n      \
                     [generate]\n      only = [...]",
                            t.language,
                            t.lang_version,
                            t.language,
                            gen_config::FILE_NAME,
                        ))
                    }
                    Err(e) => return Err(miette!("target `{}`: {e}", t.language)),
                };
                if let Some(diagnostic) = targets::unverified(&t.language, &resolved) {
                    match with_settings(&context, diagnostic) {
                        Ok(Some(warning)) => ui::warn(warning),
                        Ok(None) => {}
                        Err(error) => return Err(miette!("target `{}`: {error}", t.language)),
                    }
                }
                let ext = resolved.generator.ext.to_string();
                let connections_doc =
                    docs::link(resolved.generator.docs, Topic::Connections).map(str::to_owned);
                (Source::Builtin(resolved), ext, connections_doc)
            }
        };

        let live = WorkingTree {
            schemas: &live_schemas,
            dependencies: &live_dependencies,
            provenance: &live_provenance,
            config: config_units,
        };
        let versions =
            expand_versions(&t.versions, work_dir, &live).map_err(error::from_pipeline)?;
        t.check_version_count(
            versions.len(),
            versions.iter().any(|v| !v.dependencies.is_empty()),
        )?;
        let multi = versions.len() > 1;

        // Each dependency linked as its own package (`dependencies = "link"`):
        // the ones `comline.toml` points at, and the ones generated here.
        // Those are generated once this target's own output is, so a
        // generator that refuses to link leaves nothing half written.
        let mut own_linking = None;
        let linking_here: Option<&mut Linking> = match (t.link_dependencies, linking.as_deref_mut())
        {
            (false, _) => None,
            (true, Some(outer)) => Some(outer),
            (true, None) => {
                let crates = absolute(&match mode {
                    Mode::Lib => t.lib_root(),
                    Mode::Code => t.out.join(&t.language),
                })?;
                Some(own_linking.insert(Linking::new(crates.join(DEPS_DIR), t)))
            }
        };
        let (linked, to_generate) = match &linking_here {
            Some(linking) => {
                // A path in a manifest is from the crate's root; in `code`
                // mode, the note's is from `comline.toml`'s directory.
                let from = absolute(&match mode {
                    Mode::Lib => t.lib_root(),
                    Mode::Code => work_dir.to_path_buf(),
                })?;
                accept::quietly(|| plan_links(work_dir, &context, t, &from, &linking.dir))?
            }
            None => Default::default(),
        };

        let label = format!(
            "language: {}, version: {}, mode: {}",
            t.language,
            t.lang_version,
            match mode {
                Mode::Code => "code",
                Mode::Lib => "lib",
            },
        );

        ui::detail(if ui::plain() {
            label
        } else {
            format!("⚙️  {label}")
        });

        // A given-up guarantee, shown where it's given up.
        if let Some(reason) = &t.validate_on_decode_off {
            ui::note(format!(
                "target `{}`: decoding doesn't run `@validators` checks \
                 (`validate_on_decode` given up: \"{reason}\")",
                t.language
            ));
        }

        for gv in &versions {
            let package = gv.package(&context.config.name.value, &declared_wire);
            // The type each wire profile the package uses maps to in this
            // language: comline.toml's mapping, else the declaring package's
            // suggestion. One left with neither is refused here, by name.
            let mut request = match request::request(&package, t, linked.clone()) {
                Ok(request) => request,
                Err(Unmapped { request, error }) => {
                    // A built-in generator's support table is what says why it
                    // can't take this package (TypeScript has no MessagePack
                    // codec, and a tracking link for it); a wire profile it has
                    // no mapping for is that same fact, so the table's refusal
                    // comes first, worded as the generator's own.
                    if let Source::Builtin(resolved) = &source {
                        let options = features::Options::of(&request);
                        if let Some(refusal) =
                            targets::unsupported(&t.language, resolved, &request.schemas, &options)
                        {
                            return Err(miette!("`{}` generator: {refusal}", t.language));
                        }
                    }
                    return Err(miette!("target `{}`: {error}", t.language));
                }
            };
            // Wire numbers and the rest of `comline.handshake@2`'s facts, from the
            // package's history: only for a package that needs them.
            request.facts = facts_for(work_dir, &context, &request, &gv.facts)
                .map_err(|e| miette!("target `{}`: {e}", t.language))?;
            // Deliberately not `core_err`: a generator's errors are about
            // schema/package *structure* (e.g. a namespace that's both a
            // schema and a parent of deeper schemas), not source *text* -
            // they carry no span to render a snippet against, so there's
            // nothing for the multi-line branch there to do.
            // What there is to know about this target before it generates:
            // what its generator ignores (a built-in one's table is the only
            // one known here), an `async` that does nothing, and the
            // package's connection.
            let resolved = match &source {
                Source::Builtin(resolved) => Some(resolved),
                Source::External(_) => None,
            };
            for diagnostic in checks::generation(&request, resolved, connections_doc.as_deref()) {
                report(&t.language, &diagnostic)?;
            }
            // Both kinds answer the same protocol request, and either
            // response is checked whole - every path, the total size -
            // before anything below writes a file.
            let files = match &source {
                Source::Builtin(_) => external::builtin(&registry, &t.language, request)?,
                Source::External(generator) => generator.generate(request)?,
            };

            // Every destination, whether or not it gets written: the tree
            // is drawn from these once the loop is done. A dry run differs
            // only in skipping `write_file` - everything above has already
            // happened for real (the generators are pure, and `write_file`
            // is the only side effect in this command), so the tree reports
            // what *would* be written rather than guessing at it.
            let mut destinations: Vec<PathBuf> = Vec::new();

            match mode {
                // One file per schema, placed by `layout` - whichever schemas
                // the generator actually produced a file for (it may
                // legitimately omit some, e.g. a reference to an external
                // dependency it doesn't inline).
                Mode::Code => {
                    for f in &files {
                        let namespace = f
                            .path_buf()
                            .with_extension("")
                            .to_string_lossy()
                            .into_owned();
                        let dest =
                            t.dest_for(&namespace, &ext, &spec_version, &gv.package_version)?;
                        if !dry_run {
                            write_file(&dest, &f.contents)?;
                        }
                        if list {
                            // The schema each file came from, which the tree
                            // can't show - the one thing `--list` has that
                            // the default doesn't.
                            let src_name = format!("{namespace}.{SCHEMA_EXTENSION}");
                            let shown = ui::shown_path(work_dir, &dest);
                            let tag = if multi {
                                format!("[{}] ", gv.package_version)
                            } else {
                                String::new()
                            };
                            ui::detail(format!("     {tag}{src_name} {} {shown}", ui::arrow()));
                        }
                        destinations.push(dest);
                        written += 1;
                    }
                }
                // A crate at `<out>/<language>/` by default, or straight into
                // `out` with `flatten = true`; the generator owns the layout
                // inside it either way — `layout` itself never applies here.
                Mode::Lib => {
                    let root = t.lib_root();
                    for f in &files {
                        let dest = root.join(f.path_buf());
                        if !dry_run {
                            write_file(&dest, &f.contents)?;
                        }
                        if list {
                            let shown = ui::shown_path(work_dir, &dest);
                            ui::detail(format!("     {} {} {shown}", f.path, ui::arrow()));
                        }
                        destinations.push(dest);
                        written += 1;
                    }
                }
            }

            if !list {
                ui::tree(work_dir, &destinations);
            }
        }

        if let Some(linking) = linking_here {
            for dependency in to_generate {
                generate_linked(linking, dependency, &t.language, dry_run, list)?;
            }
        }
    }

    ui::success(if dry_run {
        format!("Would write {written} file(s)")
    } else {
        format!("Generated {written} file(s)")
    });
    Ok(())
}

/// Generate the crate of `krate`, a linked dependency, for `language` into
/// the directory `linking` claims for it, unless it's been generated already:
/// the same generation as the package's own, for the dependency's directory.
fn generate_linked(
    linking: &mut Linking,
    krate: LinkedCrate,
    language: &str,
    dry_run: bool,
    list: bool,
) -> Result<()> {
    let Some(out) = linking.claim(&krate)? else {
        return Ok(());
    };
    let overrides = crate_overrides(language, &out);
    generate_package(&krate.source, &overrides, dry_run, list, Some(linking))
        .wrap_err_with(|| format!("generating the crate of dependency `{}`", krate.name))
}

/// Which generator a target runs.
enum Source<'e> {
    Builtin(Resolved),
    External(&'e External),
}

/// External generators by path and timeout, each opened and described once
/// per run.
#[derive(Default)]
struct Externals {
    described: Vec<((PathBuf, Duration), (External, Description))>,
}

impl Externals {
    fn get(&mut self, path: &Path, timeout: Duration) -> Result<(&External, &Description)> {
        let key = (path.to_owned(), timeout);
        let at = match self.described.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                let generator = External::open(path, timeout)?;
                let description = generator.describe()?;
                self.described.push((key, (generator, description)));
                self.described.len() - 1
            }
        };
        let (generator, description) = &self.described[at].1;
        Ok((generator, description))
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

/// Show one of generation's checks for the target `language`, as the severity
/// its code has: a warning, a note, or an error that stops generation.
///
/// The messages are written for a reader who has the target named beside
/// them, so this puts the language in front. The diagnostic's `unit` (where
/// in the package it is) isn't shown yet; nothing here drops it before then.
fn report(language: &str, diagnostic: &Diagnostic) -> Result<()> {
    // The message of an ignored feature continues "ignores".
    let message = match diagnostic.code.id == checks::IGNORED_FEATURE.id {
        true => format!("`{language}` ignores {}", diagnostic.message),
        false => format!("`{language}`: {}", diagnostic.message),
    };

    match diagnostic.effective_severity() {
        Severity::Error => return Err(miette!("{message}")),
        Severity::Warning => ui::warn(message),
        Severity::Info | Severity::Hint => ui::note(message),
    }

    Ok(())
}
