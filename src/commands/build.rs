//! `comline package build` — compile, validate and freeze a new immutable version.
//!
//! Before freezing, every target declared under `code_generation.languages`
//! is proven against the generators this binary was built with
//! ([`check_declared`]): a declaration is a promise consumers rely on.

use std::path::Path;

use comline_codegen::sets;
use comline_codegen::targets::{self, Package};
use comline_codegen::Registry;
use comline_codegen_pipeline::generate::{live_provenance, live_schemas, with_settings};
use comline_core::package::build::cas::object_store::StoreError;
use comline_core::package::build::cas::objects::Commit;
use comline_core::package::build::cas::reconcile::{self, Heads};
use comline_core::package::build::cas::{
    read_ref, ref_exists, Hash, ObjectStore, REF_HEAD_MAIN_FILENAME,
};
use comline_core::package::build::{self, VersionBump};
use comline_core::package::config::ir::context::ProjectContext;
use miette::Result;

use crate::bounds_migration;
use crate::changes;
use crate::commands::{core_err, ensure_package, store};
use crate::components;
use crate::error;
use crate::offer;
use crate::ui;
use crate::watch;

pub fn run(work_dir: &Path, watching: bool, reconcile: Option<&str>) -> Result<()> {
    ensure_package(work_dir)?;

    if let Some(other) = reconcile {
        mark_diverged(work_dir, other)?;
    }
    if watching {
        watch::run(&watch::paths(work_dir, None), "build", || {
            build_once(work_dir, false)
        })
    } else {
        build_asking(work_dir)
    }
}

/// A build that, on a terminal, asks whether to run `comline store migrate`
/// when the store is one it can't use as it is, and builds again if the user
/// says yes. Without a terminal, or on a no, it fails as it always did.
fn build_asking(work_dir: &Path) -> Result<()> {
    match build_once(work_dir, true) {
        Err(report) if store::offer_migration(work_dir, &report)? => build_once(work_dir, true),
        built => built,
    }
}

/// `--reconcile <hash>`: put the dropped head back beside the current one,
/// as a Git conflict leaves them, for the build to reconcile (cli#128).
fn mark_diverged(work_dir: &Path, other: &str) -> Result<()> {
    let hash = Hash::from_hex(other.trim())
        .map_err(|e| miette::miette!("`--reconcile {other}`: not a commit hash: {e}"))?;
    reconcile::mark_diverged(work_dir, &hash)
        .map_err(|e| core_err(&format!("couldn't reconcile with {other}"), e))?;
    ui::note(format!(
        "marked {} as a second head to reconcile",
        short(&hash)
    ));
    Ok(())
}

/// The two heads a Git merge left in `.comline/refs/heads/main`, if it holds
/// two: this build reconciles them.
fn diverged_heads(work_dir: &Path) -> Option<(Hash, Hash)> {
    if !ref_exists(work_dir, REF_HEAD_MAIN_FILENAME) {
        return None;
    }
    match reconcile::read_heads(work_dir) {
        Ok(Heads::Two(ours, theirs)) => Some((ours, theirs)),
        _ => None,
    }
}

/// Say how a build joined two heads: which one the line continued from,
/// and which one it recorded as the second parent.
fn report_reconciled(work_dir: &Path, (ours, theirs): (Hash, Hash)) {
    let parents = read_ref(work_dir, REF_HEAD_MAIN_FILENAME)
        .ok()
        .and_then(|head| {
            let bytes = ObjectStore::new(work_dir).read(&head).ok()?;
            Some((head, Commit::from_bytes(&bytes).ok()?.parents))
        });
    let message = match parents {
        Some((_, parents)) if parents.len() == 2 => format!(
            "reconciled the diverged history: continued from {}, recorded {} as the second parent",
            short(&parents[0]),
            short(&parents[1])
        ),
        Some((head, _)) => format!(
            "reconciled the diverged history ({} and {}): continued from {}, nothing new to record",
            short(&ours),
            short(&theirs),
            short(&head)
        ),
        None => format!(
            "reconciled the diverged history ({} and {})",
            short(&ours),
            short(&theirs)
        ),
    };
    ui::detail(message);
}

fn short(hash: &Hash) -> String {
    hash.to_hex()[..12].to_string()
}

fn build_once(work_dir: &Path, offer_migration: bool) -> Result<()> {
    ui::step(format!("Building package{}", ui::at_path(work_dir)));
    // Every package has an id (its identity for `comline.handshake@2`); one without
    // gets it here, as one line in config.idp.
    match comline_core::package::id::ensure_in_config(work_dir) {
        Ok(Some(id)) => ui::note(format!(
            "config.idp had no `id`: added `id = \"{id}\"`. Keep it when renaming the \
             package, and change it in a copy"
        )),
        Ok(None) => {}
        Err(e) => return Err(core_err("couldn't add an id to config.idp", e)),
    }
    let diverged = diverged_heads(work_dir);
    let spinner = ui::spinner("compiling schemas");
    let mut target_warnings = Vec::new();
    let mut missing = None;
    let result = build::build_with(work_dir, |context| {
        let config = context.config_frozen.as_deref().unwrap_or_default();
        for declared in targets::declared(config) {
            // A question isn't asked over a spinner.
            let ready = spinner.suspend(|| offer::for_language(&declared.language));
            if let Err(e) = ready {
                missing = Some(e);
                eyre::bail!("a generator is missing");
            }
        }
        target_warnings = check_declared(context, &components::generators())?;
        Ok(())
    });
    ui::finish_spinner(spinner);
    if let Some(missing) = missing {
        return Err(missing);
    }

    let result = match result {
        Ok(result) => result,
        // A store core refuses (another IR format, no stamp) is a
        // precondition, reported as core words it, with nothing written.
        Err(e) if e.downcast_ref::<StoreError>().is_some() => {
            return Err(error::from_core("build failed", e));
        }
        Err(e) => {
            let detail = format!("{e:#}");
            let unbounded = bounds_migration::Unbounded::of(&detail);
            if unbounded.is_empty() {
                return Err(core_err("build failed", e));
            }
            if !(offer_migration && bounds_migration::interactive()) {
                let hint = bounds_migration::hint(&unbounded);
                return Err(miette::miette!("build failed:\n\n{detail}\n{hint}"));
            }
            // Errors first, then the question.
            ui::error(format!("build failed:\n\n{detail}"));
            ui::note(bounds_migration::hint(&unbounded));
            if bounds_migration::offer(work_dir, &unbounded) {
                return build_once(work_dir, false);
            }
            return Err(miette::miette!(
                "build failed: {} values without a maximum",
                unbounded.total()
            ));
        }
    };
    for warning in result
        .context
        .rendered_warnings()
        .into_iter()
        .chain(target_warnings)
    {
        ui::warn(warning);
    }

    ui::success("Package built");
    if let Some(heads) = diverged {
        report_reconciled(work_dir, heads);
    }

    if result.is_initial_build() {
        ui::detail(pkg(format!("initial build {}", result.current_version)));
        next_release_line(&result);
        return Ok(());
    }

    let has_changes = result
        .schema_changes
        .as_ref()
        .map(|c| !c.is_empty())
        .unwrap_or(false)
        || !result.dependency_changes.is_empty()
        || !result.config_changes.is_empty()
        || !result.unseen.is_empty();

    if !has_changes {
        ui::detail(pkg(format!(
            "version {} (no changes)",
            result.current_version
        )));
        next_release_line(&result);
        return Ok(());
    }

    if let Some(version_change) = result.version_change() {
        ui::detail(pkg(version_change));
    }
    if let Some(changes) = &result.schema_changes {
        changes::render(changes);
    }
    for dependency in &result.dependency_changes {
        ui::group(format!("In dependency `{}`:", dependency.name));
        changes::render(&dependency.changes);
    }
    changes::render_config(&result.config_changes);
    changes::render_unseen(&result.unseen);
    ui::detail(changes::bump_line(result.version_bump));
    next_release_line(&result);

    Ok(())
}

/// What `comline package release` would make now: the release this build leads to.
/// Nothing when the latest commit is itself a release.
fn next_release_line(result: &build::BuildResult) {
    // A build's version is the release it leads to plus `-dev.N`.
    let Some((next, _)) = result.current_version.split_once('-') else {
        return;
    };
    let since = match &result.last_release {
        Some(last) => format!(" ({} since {last})", bump_word(result.release_bump)),
        None => " (the first release)".to_string(),
    };
    ui::detail(format!(
        "next release: {next}{since} — run `comline package release`"
    ));
}

fn bump_word(bump: VersionBump) -> &'static str {
    match bump {
        VersionBump::Major => "breaking changes",
        VersionBump::Minor => "new features",
        VersionBump::Patch => "modifications",
        VersionBump::None => "nothing that calls for a bump",
    }
}

/// A `📦`-prefixed package line, or plain text (with an ASCII arrow) under `--plain`.
fn pkg(body: String) -> String {
    if ui::plain() {
        body.replace(" → ", " -> ")
    } else {
        format!("📦 {body}")
    }
}

/// Every language `context` declares, proven at its declared version. Returns
/// the warnings to print; every problem is gathered into one error, so a
/// package with several sees them all at once.
fn check_declared(context: &ProjectContext, registry: &Registry) -> eyre::Result<Vec<String>> {
    let schemas = live_schemas(context);
    let provenance = live_provenance(context);
    let findings = targets::check_declared(
        registry,
        &Package {
            config: context.config_frozen.as_deref().unwrap_or_default(),
            dependency_configs: &context.dependency_configs,
            schemas: &schemas,
            provenance: &provenance,
            connection_sets: &sets::live(context),
        },
    );
    let mut problems = findings.problems;
    let mut warnings = Vec::new();
    for diagnostic in findings.unverified {
        match with_settings(context, diagnostic) {
            Ok(Some(warning)) => warnings.push(warning),
            Ok(None) => {}
            Err(error) => problems.push(error),
        }
    }
    if problems.is_empty() {
        Ok(warnings)
    } else {
        Err(eyre::eyre!(
            "the package's declared targets don't hold (config.idp, `code_generation.languages`):\n\n{}",
            problems.join("\n\n")
        ))
    }
}
