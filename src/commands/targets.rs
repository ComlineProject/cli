//! `comline targets` — print every `language#version` the installed generators
//! can generate, to stdout: each generator's floor, then the versions it
//! handles and has verified. With `--features`, what each of them supports, and
//! from which version.
//!
//! Reflects what's installed on this machine, not any particular package —
//! ignores `--path` entirely, same as `completions`.

use std::io::Write as _;

use comline_codegen::features::{self, Column, Feature};
use comline_codegen::versions::Versions;
use miette::{IntoDiagnostic, Result};
use serde_json::{json, Map, Value};

use crate::components;
use crate::ui;

pub fn run(with_features: bool, json: bool) -> Result<()> {
    let registry = components::generators();
    let mut out = std::io::stdout().lock();

    if json {
        let columns: Vec<Column> = registry
            .targets()
            .into_iter()
            .filter_map(|t| {
                let resolved = registry.resolve(t.name, t.version).ok()?;
                Some(Column {
                    generator: t.name,
                    versions: t.versions,
                    support: resolved.generator.support,
                })
            })
            .collect();
        let report = report(&columns);
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        )
        .into_diagnostic()?;
        return Ok(());
    }

    if registry.targets().is_empty() {
        ui::note("No generators are installed: get one with `comline component add comline/rust`");
    }
    for t in registry.targets() {
        // `name#floor` first: the token `config.idp` takes, so anything
        // reading the first word keeps working. Then the range.
        writeln!(out, "{}#{}  {}", t.name, t.version, range(&t.versions)).into_diagnostic()?;
        let Some(resolved) = registry
            .resolve(t.name, t.version)
            .ok()
            .filter(|_| with_features)
        else {
            continue;
        };
        for &feature in Feature::ALL {
            let s = features::support_for(resolved.generator.support, feature);
            let mut line = format!("  {:<11}  {}", s.state.id(), feature.id());
            if let Some(since) = s.since {
                line.push_str(&format!(
                    " from {} (below it, unsupported: {})",
                    since.version, since.why
                ));
            }
            if let Some(note) = s.note {
                line.push_str(&format!(" - {note}"));
            }
            if let Some(tracking) = s.tracking {
                line.push_str(&format!(" ({tracking})"));
            }
            writeln!(out, "{line}").into_diagnostic()?;
        }
    }
    Ok(())
}

/// What `--features --json` prints: `{ "features": [...], "generators": [...] }`,
/// each generator's `support` keyed by feature id. Not the claims report
/// `features::claims` makes for the Observatory, which has neither the
/// features' titles nor the version one is supported from. `proven_by` is
/// empty: the fixtures that prove a feature are in the generators' own reports.
fn report(columns: &[Column]) -> Value {
    let features: Vec<Value> = Feature::ALL
        .iter()
        .map(|f| json!({ "id": f.id(), "title": f.title(), "description": f.description() }))
        .collect();
    let generators: Vec<Value> = columns
        .iter()
        .map(|c| {
            let support: Map<String, Value> = Feature::ALL
                .iter()
                .map(|&feature| {
                    let s = features::support_for(c.support, feature);
                    let since = s
                        .since
                        .map(|since| json!({ "version": since.version, "why": since.why }));
                    (
                        feature.id().to_string(),
                        json!({
                            "state": s.state.id(),
                            "note": s.note,
                            "tracking": s.tracking,
                            "since": since,
                            "proven_by": [],
                        }),
                    )
                })
                .collect();
            json!({
                "name": c.generator,
                // The floor: what a target declaring the oldest version gets.
                "version": c.versions.floor,
                "versions": {
                    "floor": c.versions.floor,
                    "changes": c.versions.changes,
                    "verified_up_to": c.versions.verified_up_to,
                    "forward_compatible": c.versions.forward_compatible,
                },
                "support": support,
            })
        })
        .collect();
    json!({ "features": features, "generators": generators })
}

/// The versions a generator handles, as a reader wants them: from its floor
/// on, where its output changes, and how far it's verified.
fn range(versions: &Versions) -> String {
    let mut s = format!("{} or later", versions.floor);
    if !versions.changes.is_empty() {
        s.push_str(&format!(", changes at {}", versions.changes.join(", ")));
    }
    s.push_str(&format!("; verified up to {}", versions.verified_up_to));
    if versions.forward_compatible {
        s.push_str(", and newer toolchains build its output");
    }
    format!("({s})")
}
