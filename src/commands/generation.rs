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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::commands::{accept, core_err, ensure_project};
use crate::external::{self, External};
use crate::gen_config::Destination;
use crate::lang_targets::{self, TargetError};
use crate::{history, ui, watch};

use comline_codegen::config::{
    self as gen_config, ComlineToml, DeclaredLang, DependencySource, Overrides, VersionSpec,
};
use comline_codegen::docs::{self, Topic};
use comline_codegen::protocol::{Description, Provenance, TargetLanguage};
use comline_codegen::versions::LangVersion;
use comline_codegen::{
    checks, features, GenerateRequest, LinkedPackage, Mode, PackageMeta, PackageSource, Registry,
    Resolved, Unresolved,
};
use comline_core::diagnostics::{Diagnostic, Severity};
use comline_core::package::build::{self, cas::ObjectStore};
use comline_core::package::config::dependency::{DependencyConfig, DEPS_CACHE_DIR};
use comline_core::package::config::ir::context::ProjectContext;
use comline_core::package::config::ir::frozen::{self, FrozenUnit as ConfigUnit};
use comline_core::package::deps;
use comline_core::schema::idl::constants::SCHEMA_EXTENSION;
use comline_core::schema::ir::frozen::unit::{schema_namespace, FrozenUnit};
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

/// One package version to emit: its version string and the schemas it had.
struct GenVersion {
    package_version: String,
    schemas: Vec<(String, Vec<FrozenUnit>)>, // (canonical namespace, frozen units)

    /// The names the version gives its dependencies. A dependency's schemas
    /// are among `schemas`, under its name as the namespace's first segment.
    /// Filled for a generator that reads names instead of `provenance`.
    dependencies: Vec<String>,

    /// Which package each of `schemas` came from, by namespace: how a
    /// generator tells a dependency's from the package's own. A working
    /// tree's is the compile's, a built version's is worked out from what its
    /// store kept of it (`StoredProvenance`).
    provenance: BTreeMap<String, Provenance>,

    /// The version's own `wire.format`: a built version keeps the format it
    /// was built with.
    wire_format: String,

    /// Where its facts come from (`comline_core::compat`), for a package that
    /// needs them: a built version's, or the working tree's.
    facts: FactsSource,
}

/// Where a generated version's facts come from.
enum FactsSource {
    /// This commit's.
    Commit(comline_core::package::build::cas::storage::Hash),

    /// The working tree's, as its next build would record them.
    WorkingTree,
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
    let declared: Vec<DeclaredLang> = lang_targets::declared(config_units);

    let spec_version = config_units
        .iter()
        .find_map(|u| match u {
            ConfigUnit::SpecificationVersion(v) => Some(v.to_string()),
            _ => None,
        })
        .unwrap_or_default();

    // The wire profiles the package and its dependencies declare, each with its
    // suggested mappings: what a target's `wire` in comline.toml
    // override, beside the official ones every package sees.
    let declared_wire: Vec<ConfigUnit> = config_units
        .iter()
        .chain(
            context
                .dependency_configs
                .iter()
                .flat_map(|(_, units)| units),
        )
        .filter(|u| matches!(u, ConfigUnit::WireDeclaration { .. }))
        .cloned()
        .collect();

    // Crate / package name for a `lib`-mode manifest — the congregation name,
    // `::` flattened to `-` so it is a valid crate name.
    let package_name = context.config.name.value.replace("::", "-");

    // The working-tree schemas, used for `package_versions = "latest"`, by
    // their canonical namespace (`a::b`, as the IR and the facts have it).
    let live_schemas: Vec<(String, Vec<FrozenUnit>)> = context
        .schema_contexts
        .iter()
        .filter_map(|sc| {
            let sc = sc.borrow();
            let units = sc.frozen_schema.borrow().clone()?;
            Some((sc.namespace_joined(), units))
        })
        .collect();

    // Which package each of them came from, as the compile stamped it.
    let live_provenance: BTreeMap<String, Provenance> = context
        .schema_contexts
        .iter()
        .map(|sc| {
            let sc = sc.borrow();
            (sc.namespace_joined(), sc.provenance.clone().into())
        })
        .collect();

    // The names the package gives its dependencies, from that.
    let live_dependencies: Vec<String> = live_provenance
        .values()
        .filter_map(|p| match p {
            Provenance::Dependency(name) => Some(name.clone()),
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    // A linked dependency's own generators aren't run (cli#191): they're
    // programs in its directory, which can be someone else's repository. Its
    // crate is generated with the package's generator instead, set below.
    if linking.is_some() {
        drop_own_generators(&mut cfg);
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
        let mode = match t.mode.as_str() {
            "code" => Mode::Code,
            "lib" => Mode::Lib,
            other => {
                return Err(miette!(
                    "target `{}`: mode `{other}` is not supported (available: `code`, `lib`)",
                    t.language
                ))
            }
        };

        if mode == Mode::Lib && t.layout != gen_config::DEFAULT_LAYOUT {
            let lands_at = if t.flatten {
                "<out>/".to_string()
            } else {
                format!("<out>/{}/", t.language)
            };
            ui::warn(format!(
                "target `{}`: `layout` (`{}`) has no effect in `lib` mode — the \
                 crate lands at `{lands_at}`",
                t.language, t.layout,
            ));
        }
        if mode == Mode::Code && t.flatten {
            ui::warn(format!(
                "target `{}`: `flatten` has no effect in `code` mode — it only \
                 changes where a `lib`-mode crate lands",
                t.language
            ));
        }

        let (source, ext, connections_doc) = match &t.generator {
            Some(path) => {
                let (generator, description) = externals.get(path, t.timeout)?;
                let info =
                    external::select(&generator.name, description, &t.language, &t.lang_version)?;
                if let Some((dependency, written, minimum)) =
                    lang_targets::dependency_minimum(&context, &t.language)
                {
                    if LangVersion::parse(&t.lang_version).is_some_and(|v| v < minimum) {
                        return Err(miette!(
                            "target `{}`: `{}#{}` is older than dependency `{dependency}` allows: \
                             it declares `{}#{written}`",
                            t.language,
                            t.language,
                            t.lang_version,
                            t.language,
                        ));
                    }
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
                let resolved: Resolved = match lang_targets::resolve(
                    &registry,
                    &context,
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
                match lang_targets::unverified(&context, &t.language, &resolved) {
                    Ok(Some(warning)) => ui::warn(warning),
                    Ok(None) => {}
                    Err(error) => return Err(miette!("target `{}`: {error}", t.language)),
                }
                let ext = resolved.generator.ext.to_string();
                let connections_doc =
                    docs::link(resolved.generator.docs, Topic::Connections).map(str::to_owned);
                (Source::Builtin(resolved), ext, connections_doc)
            }
        };

        let versions = expand_versions(
            &t.versions,
            work_dir,
            &live_schemas,
            &live_dependencies,
            &live_provenance,
            config_units,
        )?;
        if mode == Mode::Lib && versions.len() > 1 {
            return Err(miette!(
                "target `{}`: `lib` mode does not support multiple package versions yet",
                t.language
            ));
        }
        if mode == Mode::Code && versions.len() > 1 && !t.layout.contains("{{package_version}}") {
            return Err(miette!(
                "target `{}` selects {} versions but its `layout` has no \
                 `{{{{package_version}}}}` — every version would write to the same paths",
                t.language,
                versions.len()
            ));
        }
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
                    Mode::Lib => lib_root(t),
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
                    Mode::Lib => lib_root(t),
                    Mode::Code => work_dir.to_path_buf(),
                })?;
                plan_links(work_dir, &context, t, &from, &linking.dir)?
            }
            None => Default::default(),
        };

        let label = format!(
            "language: {}, version: {}, mode: {}",
            t.language, t.lang_version, t.mode,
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
            let mut request = GenerateRequest {
                mode,
                schemas: gv.schemas.clone(),
                package: PackageMeta {
                    name: package_name.clone(),
                    // An unbuilt working tree has no version yet; `0.0.0` keeps
                    // the generated manifest valid.
                    version: if gv.package_version.is_empty() {
                        "0.0.0".to_string()
                    } else {
                        gv.package_version.clone()
                    },
                },
                target: TargetLanguage {
                    language: t.language.clone(),
                    version: t.lang_version.clone(),
                },
                wire_format: gv.wire_format.clone(),
                external_std: t.external_std,
                async_api: t.async_api,
                validate_on_decode: t.validate_on_decode,
                // Filled just below.
                wire: Default::default(),
                facts: None,
                dependencies: gv.dependencies.clone(),
                provenance: gv.provenance.clone(),
                linked: linked.clone(),
            };
            // The type each wire profile the package uses maps to in this
            // language: comline.toml's mapping, else the declaring package's
            // suggestion. One left with neither is refused here, by name.
            if let Err(e) = comline_codegen::wire::fill(
                &mut request,
                comline_core::wire::official::units(),
                &declared_wire,
                &t.wire,
            ) {
                // A built-in generator's support table is what says why it
                // can't take this package (TypeScript has no MessagePack
                // codec, and a tracking link for it); a wire profile it has no
                // mapping for is that same fact, so the table's refusal comes
                // first, worded as the generator's own.
                if let Source::Builtin(resolved) = &source {
                    let options = features::Options::of(&request);
                    if let Some(refusal) =
                        lang_targets::unsupported(&t.language, resolved, &request.schemas, &options)
                    {
                        return Err(miette!("`{}` generator: {refusal}", t.language));
                    }
                }
                return Err(miette!("target `{}`: {e}", t.language));
            }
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
                    let root = lib_root(t);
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
                linking.generate(dependency, &t.language, dry_run, list)?;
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

/// Where a `lib` target's crate lands: `<out>/<language>/`, or `out` itself
/// with `flatten = true`. The generator owns the layout inside it.
fn lib_root(t: &gen_config::ResolvedTarget) -> PathBuf {
    if t.flatten {
        t.out.clone()
    } else {
        t.out.join(&t.language)
    }
}

/// The directory a package's linked dependencies' crates are generated into,
/// beside its own output: `<crate>/deps/<package>/`.
const DEPS_DIR: &str = "deps";

/// The crates generated for linked dependencies under one directory: a
/// package's own, and theirs in turn, each once.
struct Linking {
    /// Where each crate goes, as `<dir>/<package>/`.
    dir: PathBuf,
    /// The generator each crate is generated with: the package's own for the
    /// target (`None`, the built-in), never a dependency's.
    generator: Option<PathBuf>,
    /// The package's wall-time limit for `generator`.
    timeout: Duration,
    /// Each package generated so far, by its crate name, with the directory
    /// it was generated from.
    generated: BTreeMap<String, PathBuf>,
}

/// A linked dependency's crate to generate.
struct LinkedCrate {
    /// The name the package gives the dependency.
    name: String,
    /// The crate's name: the dependency's congregation name.
    package: String,
    /// The dependency's directory: its own, or its git checkout.
    source: PathBuf,
}

impl Linking {
    /// Crates under `dir`, generated with the package's target `t`'s
    /// generator.
    fn new(dir: PathBuf, t: &gen_config::ResolvedTarget) -> Self {
        Self {
            dir,
            generator: t.generator.clone(),
            timeout: t.timeout,
            generated: BTreeMap::new(),
        }
    }

    /// Generate `krate`'s crate for `language` into `<dir>/<package>/`, as a
    /// `lib` crate of its working tree that links its own dependencies
    /// beside it, unless it's been generated already.
    fn generate(
        &mut self,
        krate: LinkedCrate,
        language: &str,
        dry_run: bool,
        list: bool,
    ) -> Result<()> {
        let source = std::fs::canonicalize(&krate.source).unwrap_or_else(|_| krate.source.clone());
        match self.generated.get(&krate.package) {
            Some(done) if *done == source => return Ok(()),
            Some(done) => {
                return Err(miette!(
                    "two dependencies would be generated as `{}/{}`: the packages at `{}` and `{}` \
                     - link one of them to a package of its own with `dependency.<name>` in {}, \
                     or inline them (`dependencies = \"inline\"`)",
                    DEPS_DIR,
                    krate.package,
                    done.display(),
                    source.display(),
                    gen_config::FILE_NAME,
                ))
            }
            None => {}
        }
        self.generated.insert(krate.package.clone(), source);

        let out = self.dir.join(&krate.package);
        let out = out
            .to_str()
            .ok_or_else(|| miette!("`{}` isn't a path generation can write to", out.display()))?;
        let overrides = Overrides {
            target: Some(language),
            out: Some(out),
            mode: Some("lib"),
            dependencies: Some("link"),
            flatten: Some(true),
            package_versions: Some(VersionSpec::Latest),
            ..Default::default()
        };
        generate_package(&krate.source, &overrides, dry_run, list, Some(self))
            .wrap_err_with(|| format!("generating the crate of dependency `{}`", krate.name))
    }
}

/// Drop every `generator` a linked dependency's `comline.toml` names, saying
/// so: they aren't run. A target that names one and no `language` is dropped
/// whole, as its language would come from running it; a declared language
/// then takes the `[generate]` defaults.
fn drop_own_generators(cfg: &mut ComlineToml) {
    cfg.generate.targets.retain_mut(|t| {
        let Some(generator) = t.generator.take() else {
            return true;
        };
        let language = match t.language.is_empty() {
            true => "its language".to_string(),
            false => format!("`{}`", t.language),
        };
        ui::warn(format!(
            "the dependency's `generator = \"{generator}\"` for {language} isn't run: a linked \
             dependency's crate is generated with the package's own generator (cli#191)"
        ));
        t.timeout = None;
        !t.language.is_empty()
    });
}

/// For each dependency the package declares, the package it's linked to,
/// by the name the package gives it: the one the target's
/// `dependency.<name>` points at, or else the crate generated for it under
/// `dir`, which is returned to generate. Paths are written from `from`.
fn plan_links(
    work_dir: &Path,
    context: &ProjectContext,
    t: &gen_config::ResolvedTarget,
    from: &Path,
    dir: &Path,
) -> Result<(BTreeMap<String, LinkedPackage>, Vec<LinkedCrate>)> {
    let declared = DependencyConfig::parse_dependencies(&context.config.assignments)
        .map_err(|e| miette!("config.idp's dependencies: {e}"))?;
    let cache_dir = work_dir.join(DEPS_CACHE_DIR);

    let mut linked = BTreeMap::new();
    let mut to_generate = Vec::new();
    for (name, dependency) in declared.into_iter().collect::<BTreeMap<_, _>>() {
        if let Some(package) = t.dependency_packages.get(&name) {
            let source = match &package.source {
                DependencySource::Path(path) => {
                    PackageSource::Path(relative(from, &absolute(path)?))
                }
                DependencySource::Git { url, rev } => PackageSource::Git {
                    url: url.clone(),
                    rev: rev.clone(),
                },
            };
            let package = package.package.clone().unwrap_or_else(|| name.clone());
            linked.insert(name, LinkedPackage { package, source });
            continue;
        }

        let resolved = accept::quietly(|| deps::resolve(&dependency, work_dir, &cache_dir))
            .map_err(|e| core_err(&format!("dependency `{name}` doesn't resolve"), e))?;
        // Its crate's name, as its own generation names it.
        let package = resolved.context.config.name.value.replace("::", "-");
        let source = PackageSource::Path(relative(from, &dir.join(&package)));
        linked.insert(
            name.clone(),
            LinkedPackage {
                package: package.clone(),
                source,
            },
        );
        to_generate.push(LinkedCrate {
            name,
            package,
            source: resolved.resolved_path,
        });
    }

    Ok((linked, to_generate))
}

/// `path` made absolute against the current directory, as written.
fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path)
        .into_diagnostic()
        .wrap_err_with(|| format!("`{}` can't be made absolute", path.display()))
}

/// The path from the directory `from` to `to`, both absolute, `/`-separated
/// as a manifest writes it on every platform.
fn relative(from: &Path, to: &Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n("..".to_string(), from.len() - common);
    let down = to[common..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    let path: Vec<String> = up.chain(down).collect();
    match path.is_empty() {
        true => ".".to_string(),
        false => path.join("/"),
    }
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

/// Turn a [`VersionSpec`] into the concrete list of versions to emit.
///
/// `Latest` is the working tree (`live`), stamped with the last committed
/// version if there is one. `All` / `List` read the CAS chain and require the
/// project to have been built.
fn expand_versions(
    spec: &VersionSpec,
    work_dir: &Path,
    live: &[(String, Vec<FrozenUnit>)],
    live_dependencies: &[String],
    live_provenance: &BTreeMap<String, Provenance>,
    live_config: &[ConfigUnit],
) -> Result<Vec<GenVersion>> {
    match spec {
        VersionSpec::Latest => {
            let head = history::load(work_dir)
                .ok()
                .and_then(|chain| chain.into_iter().next());
            let package_version = head
                .as_ref()
                .map(|e| e.commit.version.clone())
                .unwrap_or_default();
            let wire_format = frozen::wire_format(live_config).to_string();
            Ok(vec![GenVersion {
                package_version,
                schemas: live.to_vec(),
                dependencies: live_dependencies.to_vec(),
                provenance: live_provenance.clone(),
                wire_format,
                facts: FactsSource::WorkingTree,
            }])
        }
        VersionSpec::All => {
            // Every release: what consumers see. The builds between them
            // are named one by one when wanted.
            let chain = history::load(work_dir)?;
            let store = history::open_store(work_dir)?;
            let releases: Vec<_> = chain.iter().filter(|e| e.commit.is_release()).collect();
            if releases.is_empty() {
                return Err(miette!(
                    "`package_versions = \"all\"` generates every release, and there's none yet; \
                     run `comline release`, or name the builds to generate"
                ));
            }
            releases
                .iter()
                .map(|e| gen_version_from_commit(&store, &e.commit.version, &e.commit, &e.hash))
                .collect()
        }
        VersionSpec::List(specs) => {
            let chain = history::load(work_dir)?;
            let store = history::open_store(work_dir)?;
            specs
                .iter()
                .map(|s| {
                    let commit = history::resolve(&chain, s)?;
                    let entry = chain
                        .iter()
                        .find(|e| std::ptr::eq(&e.commit, commit))
                        .expect("resolve gives a commit of the chain");
                    gen_version_from_commit(&store, &commit.version, commit, &entry.hash)
                })
                .collect()
        }
    }
}

fn gen_version_from_commit(
    store: &ObjectStore,
    version: &str,
    commit: &comline_core::package::build::cas::objects::Commit,
    hash: &comline_core::package::build::cas::storage::Hash,
) -> Result<GenVersion> {
    // Each schema by its canonical namespace, and the package it came from,
    // worked out from the `dep_<name>` entries the version stored.
    let stored = history::load_provenance(store, commit)?;
    let mut provenance: BTreeMap<String, Provenance> = BTreeMap::new();
    let schemas = history::load_schemas(store, commit)?
        .into_iter()
        .map(|units| {
            let ns = schema_namespace(&units).unwrap_or_default().to_string();
            provenance.insert(ns.clone(), stored.of_schema(&units).into());
            (ns, units)
        })
        .collect();

    let config = history::load_config(store, commit)?;
    // The dependencies the build vendored, by the names it stored them under.
    let configs = history::load_stored_configs(store, commit)?;
    let mut dependencies: Vec<String> = configs
        .dependencies
        .into_iter()
        .map(|(name, _)| name)
        .chain(configs.unstored)
        .collect();
    dependencies.sort();
    dependencies.dedup();
    Ok(GenVersion {
        package_version: version.to_owned(),
        schemas,
        dependencies,
        provenance,
        wire_format: frozen::wire_format(&config).to_string(),
        facts: FactsSource::Commit(*hash),
    })
}

/// The facts `request` needs, if it needs any: wire numbers for an envelope
/// that calls by number (`comline.call@3`), and everything `comline.handshake@2` checks.
///
/// They come from the package's build history, never from the schemas
/// alone: a build numbers what it adds against the last release, so numbers
/// read off the current schemas would be positions, and a peer of another
/// version would call the wrong function. For the working tree they're
/// what its next build would record, worked out without writing anything:
/// the head build's own where nothing changed since, and provisional until
/// a release, as a build's are.
fn facts_for(
    work_dir: &Path,
    context: &comline_core::package::config::ir::context::ProjectContext,
    request: &GenerateRequest,
    source: &FactsSource,
) -> Result<Option<comline_codegen::facts::PackageFacts>> {
    if !comline_codegen::facts::needed_in(request) {
        return Ok(None);
    }
    let facts = match source {
        FactsSource::Commit(hash) => {
            let store = history::open_store(work_dir)?;
            comline_core::compat::facts_of_commit(&store, hash)
        }
        FactsSource::WorkingTree => comline_core::compat::facts_of_working_tree(work_dir, context),
    }
    .map_err(|e| crate::error::from_core("working out the package's facts", e))?;
    // The same fields under the same names: the generator protocol's mirror.

    let facts = serde_json::to_value(&facts)
        .and_then(serde_json::from_value)
        .into_diagnostic()
        .wrap_err("the package's facts")?;

    Ok(Some(facts))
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
