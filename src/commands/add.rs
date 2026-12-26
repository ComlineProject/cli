//! `comline deps add` — declare a dependency in `config.idp`, resolved and pinned.
//!
//! The entry is named by the dependency itself, the `congregation` in its own
//! `config.idp`: that's the namespace its schemas are imported under.
//!
//! The dependency is resolved first, the way `comline package check` resolves it (a
//! git pin is fetched into the shared cache, then compiled), so an entry
//! that wouldn't resolve is never written. Its entry then goes into
//! `config.idp` as a text edit, in the file's own indentation, leaving every
//! other line as written, and with `hash` pinned to the content just compiled.
//!
//! A git dependency is someone else's, so the user is shown where it comes from
//! and which other git dependencies it brings, and is asked once (docs:
//! proposals/component-trust). From then on its pin protects it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use comline_core::package::config::dependency::{DependencyConfig, DependencySource};
use comline_core::package::config::edit::{self, ACCEPT_UNVERIFIED};
use comline_core::package::config::idl::grammar as config_grammar;
use comline_core::package::deps;
use comline_core::package::layout::SCHEMAS_DIR;
use miette::{IntoDiagnostic, Result, WrapErr};

use crate::bounds_migration::interactive;
use crate::commands::store::ask;
use crate::commands::{accept, core_err, ensure_package};
use crate::error::CliError;
use crate::ui;

/// Where the dependency comes from.
pub enum Source {
    /// A package on disk, relative to this one.
    Path(PathBuf),
    /// A commit of a git repository, and the version it stands for.
    Git {
        uri: String,
        commit: String,
        version: String,
    },
}

impl Source {
    /// From the command line: a `DIR`, or `--git` with its `--commit` and
    /// `--version` (clap enforces which combinations get here).
    pub fn from_args(
        dir: Option<PathBuf>,
        git: Option<String>,
        commit: Option<String>,
        version: Option<String>,
    ) -> Result<Self> {
        match (dir, git, commit, version) {
            (Some(dir), None, None, None) => Ok(Source::Path(dir)),
            (None, Some(uri), Some(commit), Some(version)) => Ok(Source::Git {
                uri,
                commit,
                version,
            }),
            _ => Err(miette::miette!(
                "give either a DIR, or --git with --commit and --version"
            )),
        }
    }
}

/// What the command line said about it.
pub struct Options {
    /// Whether to pin its content hash.
    pub pin: bool,
    /// Whether a git dependency is added without asking.
    pub yes: bool,
    pub accept_unverified: bool,
}

pub fn run(work_dir: &Path, source: Source, options: Options) -> Result<()> {
    let Options {
        pin,
        yes,
        accept_unverified,
    } = options;
    ensure_package(work_dir)?;

    let manifest_path = work_dir.join("config.idp");
    let manifest = std::fs::read_to_string(&manifest_path)
        .into_diagnostic()
        .wrap_err("failed to read config.idp")?;
    let declared = declared_dependencies(&manifest)?;

    if let Source::Path(dir) = &source {
        if !work_dir.join(dir).join("config.idp").exists() {
            return Err(miette::miette!(
                "`{}` isn't a Comline package (no config.idp there); a dependency's path is \
                 relative to this package's directory",
                dir.display()
            ));
        }
    }

    let mut dependency = DependencyConfig {
        // The package's own name, known once it's on disk: a git one is named
        // by its URI until it's fetched.
        name: match &source {
            Source::Path(dir) => package_name(&work_dir.join(dir))?,
            Source::Git { uri, .. } => uri.clone(),
        },
        accept_unverified: Default::default(),
        source: match &source {
            Source::Path(dir) => DependencySource::Path {
                path: dir.clone(),
                hash: None,
            },
            Source::Git {
                uri,
                commit,
                version,
            } => DependencySource::Git {
                version: version.clone(),
                uri: uri.clone(),
                commit: commit.clone(),
                hash: None,
            },
        },
    };
    if let Source::Path(_) = source {
        check_name(work_dir, &declared, &dependency.name)?;
    }
    // Before fetching anything: the entry has to be writable, and somebody has
    // to be there to ask.
    entry_fields(&dependency)?;
    let asks = matches!(source, Source::Git { .. }) && !yes;
    if asks && !interactive() {
        return Err(CliError::GitDependencyUnconfirmed.into());
    }

    ui::step(match &source {
        Source::Path(_) => format!("Resolving dependency '{}'", dependency.name),
        Source::Git { uri, .. } => format!("Resolving dependency at {uri}"),
    });

    let spinner = ui::spinner(match source {
        Source::Path(_) => "compiling",
        Source::Git { .. } => "fetching and compiling",
    });
    // `resolve` warns that an entry without a hash is trusted and suggests
    // the very pin this command writes next: keep that out of a normal run.
    let resolve =
        |dependency: &DependencyConfig| accept::quietly(|| deps::resolve(dependency, work_dir));

    let mut resolved = resolve(&dependency);

    ui::finish_spinner(spinner);

    // Fetched: now it has a name. Its resolution doesn't depend on it.
    if let Source::Git { .. } = source {
        let checkout = dependency
            .package_dir(work_dir)
            .filter(|dir| dir.join("config.idp").exists());
        let Some(checkout) = checkout else {
            return Err(match resolved {
                Err(e) => core_err("couldn't resolve the dependency", e),
                Ok(_) => {
                    miette::miette!("the fetched commit isn't a Comline package (no config.idp)")
                }
            });
        };
        dependency.name = package_name(&checkout)?;
        check_name(work_dir, &declared, &dependency.name)?;
    }
    let name = dependency.name.clone();
    let name = name.as_str();

    // A dependency with `@unverified` protocols resolves only once they're
    // accepted.
    let unverified = match dependency.package_dir(work_dir) {
        Some(dir) if resolved.is_err() && dir.join("config.idp").exists() => {
            accept::unverified_in(&dir, name).unwrap_or_default()
        }
        _ => vec![],
    };
    let unresolved = |e| core_err("couldn't resolve the dependency", e);
    if resolved.is_err() && unverified.is_empty() {
        // One that can't be added isn't worth a question.
        return resolved.map(drop).map_err(unresolved);
    }
    if let Source::Git { uri, commit, .. } = &source {
        ui::note(format!("{name} comes from a git repository:"));
        ui::detail(format!("{uri} at {commit}"));
        let brought = brought_along(&dependency, work_dir);
        if !brought.is_empty() {
            ui::note("and depends on others:");
            brought.iter().for_each(ui::detail);
        }
        let question = format!("Add {name} to config.idp?");
        if asks
            && !ask(
                &mut std::io::stdin().lock(),
                &mut std::io::stderr(),
                &question,
            )?
        {
            ui::note(format!("{name} wasn't added"));
            return Ok(());
        }
    }

    // Show what the protocols give up and ask, then try again.
    if !unverified.is_empty() {
        let held = Default::default();
        if !accept::decide(
            name,
            &unverified,
            &held,
            accept_unverified,
            "--accept-unverified",
        )? {
            ui::note(format!("Not accepted: {name} wasn't added"));
            return Ok(());
        }
        dependency.accept_unverified = unverified
            .into_iter()
            .map(|p| {
                let entry = p.entry();
                (p.protocol, entry)
            })
            .collect();
        resolved = resolve(&dependency);
    }
    let resolved = resolved.map_err(unresolved)?;

    let hash = pin.then(|| format!("blake3:{}", resolved.content_hash.to_hex()));
    match &mut dependency.source {
        DependencySource::Path { hash: h, .. } | DependencySource::Git { hash: h, .. } => {
            *h = hash.clone()
        }
        DependencySource::Registry { .. } => {
            unreachable!("`comline deps add` never builds a registry source")
        }
    }

    let fields = entry_fields(&dependency)?;
    let updated = edit::with_dependency(&manifest, name, &fields);
    verify(&updated, &declared, &dependency).map_err(|problem| {
        miette::miette!(
            "couldn't add the entry to config.idp safely ({problem}); add it by hand:\n{}",
            entry_lines(name, &fields, "    ", "    ").join("\n")
        )
    })?;
    std::fs::write(&manifest_path, updated)
        .into_diagnostic()
        .wrap_err("failed to write config.idp")?;

    ui::success(format!("Added {name} to config.idp"));
    match &hash {
        Some(hash) => ui::detail(format!("pinned: hash = \"{hash}\"")),
        None => ui::note("not pinned (--no-hash): a change to it won't fail the build"),
    }
    if let Source::Git { .. } = source {
        ui::detail(format!("fetched into {}", resolved.resolved_path.display()));
    }
    ui::detail(format!("import its schemas as `use {name}::…`"));
    Ok(())
}

/// The git dependencies that `dependency` has itself, however deep, once it's
/// fetched: each with where it comes from and which package names it.
fn brought_along(dependency: &DependencyConfig, work_dir: &Path) -> Vec<String> {
    let mut found = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut packages: Vec<(String, PathBuf)> = Vec::new();
    let place = |dependency: &DependencyConfig, root: &Path| {
        let dir = dependency.package_dir(root)?;
        Some((dependency.name.clone(), dir))
    };
    packages.extend(place(dependency, work_dir));
    while let Some((name, dir)) = packages.pop() {
        if !seen.insert(dir.canonicalize().unwrap_or_else(|_| dir.clone())) {
            continue;
        }
        // It resolved, so its config and those of its dependencies are there.
        let manifest = std::fs::read_to_string(dir.join("config.idp")).unwrap_or_default();
        for inner in declared_dependencies(&manifest).unwrap_or_default() {
            if let DependencySource::Git { uri, commit, .. } = &inner.source {
                let from = format!("{}: {uri} at {commit} (for {name})", inner.name);
                // Somebody else wrote it, and a terminal obeys what it's sent.
                found.insert(from.replace(char::is_control, "?"));
            }
            packages.extend(place(&inner, &dir));
        }
    }
    found.into_iter().collect()
}

/// The name the package at `dir` declares (`congregation NAME`), which it's
/// imported under.
fn package_name(dir: &Path) -> Result<String> {
    let manifest = std::fs::read_to_string(dir.join("config.idp"))
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to read {}", dir.join("config.idp").display()))?;
    let congregation = config_grammar::parse(&manifest).map_err(|_| {
        miette::miette!(
            "{} doesn't parse, so the dependency's name can't be read from it",
            dir.join("config.idp").display()
        )
    })?;
    Ok(congregation.name.value)
}

/// That a dependency called `name` can be added next to what's declared.
fn check_name(work_dir: &Path, declared: &[DependencyConfig], name: &str) -> Result<()> {
    if declared.iter().any(|d| d.name == name) {
        return Err(miette::miette!(
            "`{name}` is already a dependency in config.idp"
        ));
    }
    // A dependency's schemas merge in under its name, next to the package's own.
    let schemas = work_dir.join(SCHEMAS_DIR);
    if schemas.join(format!("{name}.ids")).exists() || schemas.join(name).is_dir() {
        return Err(miette::miette!(
            "this package already has a `{name}` namespace in {SCHEMAS_DIR}/, and the \
             dependency is named `{name}` (its `congregation`), so `use {name}::…` would mean both"
        ));
    }
    Ok(())
}

pub(crate) fn declared_dependencies(manifest: &str) -> Result<Vec<DependencyConfig>> {
    let congregation = config_grammar::parse(manifest).map_err(|_| {
        miette::miette!("config.idp doesn't parse; fix it before adding a dependency")
    })?;
    let declared = DependencyConfig::parse_dependencies(&congregation.assignments)
        .map_err(|e| miette::miette!("config.idp: {e}"))?;
    // By name: the map has no order of its own.
    let mut declared: Vec<_> = declared.into_values().collect();
    declared.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(declared)
}

/// The declared dependency called `name`, or an error that lists the ones
/// that are declared.
pub(crate) fn declared_named<'a>(
    declared: &'a [DependencyConfig],
    name: &str,
) -> Result<&'a DependencyConfig> {
    declared.iter().find(|d| d.name == name).ok_or_else(|| {
        let names: Vec<&str> = declared.iter().map(|d| d.name.as_str()).collect();
        miette::miette!(
            "`{name}` isn't a dependency in config.idp; {}",
            match names.as_slice() {
                [] => "it declares none".to_string(),
                names => format!("it declares: {}", names.join(", ")),
            }
        )
    })
}

/// The entry's `key = "value"` lines, in the order the docs write them.
fn entry_fields(dependency: &DependencyConfig) -> Result<Vec<(&'static str, String)>> {
    let mut fields = match &dependency.source {
        // `/` works as a separator everywhere, and a `\` would need escaping
        // that `config.idp` strings don't undo.
        DependencySource::Path { path, .. } => {
            vec![("path", path.to_string_lossy().replace('\\', "/"))]
        }
        DependencySource::Git {
            version,
            uri,
            commit,
            ..
        } => {
            vec![
                ("version", version.clone()),
                ("uri", uri.clone()),
                ("commit", commit.clone()),
            ]
        }
        DependencySource::Registry { .. } => {
            unreachable!("`comline deps add` never builds a registry source")
        }
    };
    if let Some(hash) = dependency.declared_hash() {
        fields.push(("hash", hash.to_string()));
    }
    let checked = fields.clone();
    if !dependency.accept_unverified.is_empty() {
        fields.push((
            ACCEPT_UNVERIFIED,
            edit::acceptance(&dependency.accept_unverified, ""),
        ));
    }
    if let Some((key, _)) = checked
        .iter()
        .find(|(_, value)| value.contains(['"', '\\']))
    {
        return Err(miette::miette!(
            "the dependency's `{key}` can't contain `\"` or `\\`"
        ));
    }
    Ok(fields)
}

/// The entry for `name` as lines to paste by hand, when the edit couldn't be
/// made safely.
fn entry_lines(name: &str, fields: &[(&str, String)], indent: &str, step: &str) -> Vec<String> {
    let mut lines = vec![format!("{indent}{name} = {{")];
    lines.extend(fields.iter().map(|(key, value)| match *key {
        // A pinned entry is a block: its lines are indented from the field's.
        ACCEPT_UNVERIFIED => format!(
            "{indent}{step}{key} = {}",
            value.replace('\n', &format!("\n{indent}{step}"))
        ),
        _ => format!("{indent}{step}{key} = \"{value}\""),
    }));
    lines.push(format!("{indent}}}"));
    lines
}

/// Whether `updated` declares exactly what was declared before plus
/// `dependency`, as `comline package check` will read it.
fn verify(
    updated: &str,
    before: &[DependencyConfig],
    dependency: &DependencyConfig,
) -> Result<(), String> {
    let after = declared_dependencies(updated).map_err(|e| e.to_string())?;
    let Some(added) = after.iter().find(|d| d.name == dependency.name) else {
        return Err("the new entry isn't read back".to_string());
    };
    if after.len() != before.len() + 1 {
        return Err("other entries changed".to_string());
    }
    let same = match (&added.source, &dependency.source) {
        (DependencySource::Path { path: a, .. }, DependencySource::Path { path: b, .. }) => {
            a.to_string_lossy().replace('\\', "/") == b.to_string_lossy().replace('\\', "/")
        }
        (
            DependencySource::Git {
                version: va,
                uri: ua,
                commit: ca,
                ..
            },
            DependencySource::Git {
                version: vb,
                uri: ub,
                commit: cb,
                ..
            },
        ) => (va, ua, ca) == (vb, ub, cb),
        _ => false,
    };
    match same
        && added.declared_hash() == dependency.declared_hash()
        && added.accept_unverified == dependency.accept_unverified
    {
        true => Ok(()),
        false => Err("the entry reads back differently".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "congregation app\nspecification_version = 1\n";

    #[test]
    fn every_edit_reads_back_with_cores_parser() {
        for manifest in [
            HEAD.to_string(),
            format!("{HEAD}dependencies = {{}}\n"),
            format!("{HEAD}\ndependencies = {{\n    net = {{\n        version = \"1.0.0\"\n        uri = \"x\"\n        commit = \"c\"\n    }}\n}}\n"),
        ] {
            let before = declared_dependencies(&manifest).unwrap();
            let dependency = DependencyConfig {
                name: "shared".to_string(),
                accept_unverified: Default::default(),
                source: DependencySource::Path { path: "../shared".into(), hash: Some("blake3:abc".to_string()) },
            };
            let updated = edit::with_dependency(&manifest, "shared", &entry_fields(&dependency).unwrap());
            assert_eq!(verify(&updated, &before, &dependency), Ok(()), "{updated}");
        }
    }
}
