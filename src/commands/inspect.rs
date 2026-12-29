//! `comline inspect` — what each protocol resolves to on the wire, where
//! each choice came from, and which guarantees it keeps. Read-only, like
//! `check`: nothing is written to `.comline/`.
//!
//! The model is core's (`comline_core::inspect`), shared with the language
//! server's hover. The report goes to stdout; `--json` prints the same as
//! JSON.
//!
//! It reads the package the nearest `comline.toml` generates (or
//! `--config`'s), so a consumer sees what the package it uses speaks, and
//! that file's `validate_on_decode`.

use std::io::Write as _;
use std::path::Path;

use anstyle::{AnsiColor, Color, Style};
use comline_codegen::connections;
use comline_core::compat::{self, PackageFacts};
use comline_core::inspect::{
    self, Acceptance, ChainMarker, ChainRow, Choice, ProtocolSummary, Source,
};
use comline_core::schema::ir::unverified::chain::text::MAX_SHOWN;
use miette::{IntoDiagnostic, Result};

use crate::commands::{core_err, locate};
use crate::history;
use crate::ui;
use comline_codegen_pipeline::locate::Located;

const HELD: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Green)));
const GIVEN_UP: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Yellow)));
const DIM: Style = Style::new().dimmed();
const BOLD: Style = Style::new().bold();

pub fn run(work_dir: &Path, config: Option<&Path>, json: bool) -> Result<()> {
    let located = locate(work_dir, config)?;
    let package = located.package.as_path();
    history::ensure_readable(package)?;

    let spinner = ui::spinner("compiling schemas");
    let outcome = comline_core::package::build::compile_package(package);
    ui::finish_spinner(spinner);
    let context = outcome.map_err(|e| core_err("validation failed", e))?;

    let protocols = inspect::protocols(&context);
    let unchecked = validators_given_up(&located, &context);
    // What the latest build records for `comline.handshake@2`: each protocol's line,
    // shape hash and functions' "since". None before the first build.
    let facts = latest_facts(package);
    let mut out = anstream::stdout().lock();
    if json {
        let given_up: Vec<_> = unchecked
            .iter()
            .map(|(target, reason)| serde_json::json!({ "target": target, "reason": reason }))
            .collect();
        let report = serde_json::json!({
            "protocols": protocols,
            "facts": facts,
            "validate_on_decode_given_up": given_up,
        });
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        )
        .into_diagnostic()?;
        return Ok(());
    }

    let consumer = render_unchecked(&unchecked, ui::plain());
    if protocols.is_empty() {
        ui::note("No protocols to inspect");
        write!(out, "{consumer}").into_diagnostic()?;
        return Ok(());
    }
    let text = protocols
        .iter()
        .map(|p| {
            let mut text = render(p, ui::plain());
            if !p.dependency {
                if let Some(facts) = &facts {
                    text += &render_facts(
                        facts,
                        &compat::protocol_path(&p.schema, &p.name),
                        ui::plain(),
                    );
                }
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n");
    write!(out, "{text}").into_diagnostic()?;
    if !consumer.is_empty() {
        write!(out, "\n{consumer}").into_diagnostic()?;
    }
    Ok(())
}

/// The targets in comline.toml whose decoding doesn't run `@validators`
/// checks, with the reason each gives (`validate_on_decode = { off = "why" }`).
/// Empty without a comline.toml, or one that doesn't resolve: `generation`
/// reports that.
fn validators_given_up(
    located: &Located,
    context: &comline_core::package::config::ir::context::ProjectContext,
) -> Vec<(String, String)> {
    use comline_codegen::config::{resolve, Overrides};
    if located.file.is_none() {
        return vec![];
    }
    let (cfg, work_dir) = (&located.toml, located.dir.as_path());
    let declared = context
        .config_frozen
        .as_deref()
        .map(comline_codegen::targets::declared)
        .unwrap_or_default();
    match resolve(cfg, &declared, work_dir, &Overrides::default()) {
        Ok(targets) => targets
            .into_iter()
            .filter_map(|t| t.validate_on_decode_off.map(|reason| (t.language, reason)))
            .collect(),
        Err(_) => vec![],
    }
}

/// The given-up `validate_on_decode`s, as a consumer's guarantees.
fn render_unchecked(unchecked: &[(String, String)], plain: bool) -> String {
    let mut out = String::new();
    for (target, reason) in unchecked {
        let given_up = if plain {
            "given up".to_string()
        } else {
            format!("{GIVEN_UP}given up{GIVEN_UP:#}")
        };
        out += &format!("target {target} (comline.toml)\n");
        out += &format!("  {:<22} {given_up}\n", "validators on decode");
        out += &format!("      because \"{reason}\"\n");
    }
    out
}

/// The latest build's facts, if the package was built. Read-only: the
/// store is never created here.
fn latest_facts(work_dir: &Path) -> Option<PackageFacts> {
    use comline_core::package::build::cas::{ref_exists, REF_HEAD_MAIN_FILENAME};
    if !ref_exists(work_dir, REF_HEAD_MAIN_FILENAME) {
        return None;
    }
    compat::facts(work_dir, None).ok()
}

/// A protocol's line, shape hash and functions' "since", as the latest
/// build records them. `path` is its `namespace::Protocol`: facts are kept
/// per qualified path, so two protocols of one name stay apart.
pub fn render_facts(facts: &PackageFacts, path: &str, plain: bool) -> String {
    let Some(p) = facts.protocols.iter().find(|p| p.path == path) else {
        return String::new();
    };
    let dim = |text: &str| {
        if plain {
            text.to_string()
        } else {
            format!("{DIM}{text}{DIM:#}")
        }
    };
    let mut out = format!(
        "\n  {}\n",
        dim(&format!("{} as of build {}", p.path, facts.version))
    );
    out += &format!("  {:<10} {}\n", "line", p.line);
    out += &format!("  {:<10} {}\n", "shape", p.shape_hash);
    for f in &p.functions {
        out += &format!("  {:<10} {:<24} {}\n", "since", f.name, f.since);
    }
    out
}

/// One protocol: a header of choices, then a row per guarantee. Fits 80
/// columns: anything long goes on its own indented line.
pub fn render(p: &ProtocolSummary, plain: bool) -> String {
    let style = |s: Style, text: &str| {
        if plain {
            text.to_string()
        } else {
            format!("{s}{text}{s:#}")
        }
    };
    let mut out = String::new();

    let whose = if p.dependency {
        format!("dependency {}", p.package)
    } else {
        p.package.clone()
    };
    out += &format!(
        "{} {}\n",
        style(BOLD, &format!("protocol {}::{}", p.schema, p.name)),
        style(DIM, &format!("({whose})"))
    );
    for (key, choice) in [
        ("format", &p.format),
        ("envelope", &p.envelope),
        ("handshake", &p.handshake),
    ] {
        out += &format!(
            "  {key:<10} {:<24} {}\n",
            choice_value(choice),
            style(DIM, &source(choice.source, key, &p.envelope.value))
        );
    }
    let reason = p.guarantees.iter().find_map(|g| g.reason.as_deref());
    if p.unverified {
        match reason {
            Some(reason) => out += &format!("  {:<10} \"{reason}\"\n", "unverified"),
            None => out += &format!("  {:<10} (no reason given)\n", "unverified"),
        }
    }

    out += "\n";
    for row in &p.guarantees {
        let (mark, state) = match (row.held, plain) {
            (true, true) => ("", style(HELD, "held")),
            (true, false) => ("✓ ", style(HELD, "held")),
            (false, true) => ("", style(GIVEN_UP, "given up")),
            (false, false) => ("✗ ", style(GIVEN_UP, "given up")),
        };
        out += &format!("  {mark}{:<22} {state}\n", row.guarantee.describe());
        for cause in &row.causes {
            out += &format!("      because {cause}\n");
        }
        for trusted in &row.unproven {
            for line in wrap(trusted, WIDTH - INDENT.len()) {
                out += &format!("{INDENT}{}\n", style(DIM, &line));
            }
        }
        for line in row.chains.as_deref().map(chain_lines).unwrap_or_default() {
            for line in wrap(&line, WIDTH - INDENT.len()) {
                out += &format!("{INDENT}{line}\n");
            }
        }
        match &row.acceptance {
            Acceptance::NotNeeded => {}
            Acceptance::Unknown => {
                out += &format!(
                    "      {}\n",
                    style(DIM, "acceptance: up to each consumer's config.idp")
                );
            }
            Acceptance::Accepted(by) => out += &format!("      accepted by {by}\n"),
            Acceptance::NotAccepted => {
                out += &format!("      {}\n", style(GIVEN_UP, "not accepted"))
            }
        }
    }
    out
}

/// Where a guarantee's own lines (`because`, `accepted by`, its chains) start.
const INDENT: &str = "      ";
/// The columns a line fits.
const WIDTH: usize = 80;

/// `line` broken at its spaces to fit `width` columns, the lines after the
/// first hanging four columns in from where it starts (past its spaces and
/// arrows), so a long reason goes on under the line it belongs to.
fn wrap(line: &str, width: usize) -> Vec<String> {
    let lead = line.chars().take_while(|c| matches!(c, ' ' | '→')).count();
    let split = line
        .char_indices()
        .nth(lead)
        .map_or(line.len(), |(at, _)| at);
    let (start, rest) = line.split_at(split);
    let hang = " ".repeat(lead + 4);
    let mut lines = vec![];
    let mut current = start.to_string();
    let mut first = true;
    for word in rest.split(' ') {
        if first {
            current.push_str(word);
            first = false;
        } else if current.chars().count() + 1 + word.chars().count() <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::replace(&mut current, format!("{hang}{word}")));
        }
    }
    lines.push(current);
    lines
}

/// The chains behind a given-up guarantee, one line each, worded as core
/// words the note of a diagnostic about them (`chain/text.rs`): what the
/// protocol gives up goes through how many chains and how many aren't
/// acknowledged in the package being inspected, then each chain, its hops
/// outward from the consumer and the state of each package on the last hop
/// of its own. Core's text is made from the chains of the build, which
/// `inspect` doesn't have, only the rows built from them; so this is the same
/// text from the rows. At most core's `MAX_SHOWN` are shown; `--json` has all.
fn chain_lines(chains: &[ChainRow]) -> Vec<String> {
    let total = chains.len();
    if total == 0 {
        return vec![];
    }
    // The column the packages' states start in, the same for every chain.
    let width = chains
        .iter()
        .take(MAX_SHOWN)
        .flat_map(|chain| &chain.hops)
        .map(|hop| hop.chars().count())
        .max()
        .unwrap_or(0);
    let from = |chain: &ChainRow| {
        chain
            .from
            .iter()
            .map(|entry| format!("`{entry}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if total == 1 {
        let from = from(&chains[0]);
        let mut lines = vec![if from.is_empty() {
            "through 1 chain:".to_string()
        } else {
            format!("through 1 chain, from {from}:")
        }];
        lines.extend(
            one_chain(&chains[0], width)
                .into_iter()
                .map(|line| format!("  {line}")),
        );
        return lines;
    }
    let first = |chain: &ChainRow| chain.packages.first().cloned();
    let unacknowledged = chains
        .iter()
        .filter(|chain| first(chain).is_some_and(|p| p.asked && p.acknowledged_by.is_empty()))
        .count();
    let built = first(&chains[0]).map(|p| p.package).unwrap_or_default();
    let counted = if unacknowledged == 0 {
        format!("all acknowledged in `{built}`")
    } else {
        format!("{unacknowledged} not acknowledged in `{built}`")
    };
    let mut lines = vec![format!("through {total} chains, {counted}:")];
    for (index, chain) in chains.iter().take(MAX_SHOWN).enumerate() {
        let from = from(chain);
        lines.push(if from.is_empty() {
            format!("  {}.", index + 1)
        } else {
            format!("  {}. from {from}", index + 1)
        });
        lines.extend(
            one_chain(chain, width)
                .into_iter()
                .map(|line| format!("   {line}")),
        );
    }
    if total > MAX_SHOWN {
        lines.push(format!("  and {} more", total - MAX_SHOWN));
    }
    lines
}

/// One line for each hop of the chain, with the state of each package on the
/// last hop of its own, in a column `width` wide. A hop is in the package its
/// text starts with (`c::api::Order.blob`).
fn one_chain(chain: &ChainRow, width: usize) -> Vec<String> {
    let package_of = |hop: &str| {
        chain.packages.iter().position(|p| {
            hop.strip_prefix(p.package.as_str())
                .is_some_and(|rest| rest.starts_with("::"))
        })
    };
    let mut lines = vec![];
    if chain.hops.is_empty() {
        for package in 0..chain.packages.len() {
            lines.push(format!("  {}", package_state(chain, package)));
        }
    } else {
        for (index, hop) in chain.hops.iter().enumerate() {
            let package = package_of(hop);
            let last_of_package = chain
                .hops
                .get(index + 1)
                .is_none_or(|next| package_of(next) != package);
            let prefix = if index == 0 { "  " } else { "→ " };
            lines.push(match package.filter(|_| last_of_package) {
                Some(package) => {
                    format!("{prefix}{hop:<width$}   {}", package_state(chain, package))
                }
                None => format!("{prefix}{hop}"),
            });
        }
        // A package on the chain that no hop is in.
        for package in 0..chain.packages.len() {
            if !chain
                .hops
                .iter()
                .any(|hop| package_of(hop) == Some(package))
            {
                lines.push(format!("  {}", package_state(chain, package)));
            }
        }
    }
    if !chain.packages.iter().any(|p| p.origin) {
        lines.push(format!("  ends at: {}", cause(chain)));
    }
    lines
}

/// Where a chain ends, in words.
fn cause(chain: &ChainRow) -> String {
    let cause = &chain.cause;
    match (cause.kind.as_str(), &cause.ty, &cause.detail) {
        (_, _, Some(detail)) => detail.clone(),
        ("unbounded_depth", Some(ty), None) => {
            format!("`{ty}` can contain itself, with no depth limit")
        }
        (_, Some(ty), None) => format!("`{ty}` has no maximum"),
        (kind, None, None) => kind.to_string(),
    }
}

/// What one package says about a chain.
fn package_state(chain: &ChainRow, index: usize) -> String {
    let package = &chain.packages[index];
    let name = format!("`{}`", package.package);
    let acks = package
        .acknowledged_by
        .iter()
        .map(|marker| format!("{}: \"{}\"", marker_site(marker), marker.reason))
        .collect::<Vec<_>>()
        .join("; ");
    if package.origin {
        let head = format!("{name} (origin): {}", cause(chain));
        return match (package.asked, acks.is_empty()) {
            (true, true) => format!("{head}; NOT acknowledged"),
            (true, false) => format!("{head}; acknowledged by {acks}"),
            (false, true) => head,
            (false, false) => format!("{head}; {acks}"),
        };
    }
    match (package.asked, acks.is_empty()) {
        (true, true) => format!("{name}: NOT acknowledged"),
        (true, false) => format!("{name}: acknowledged by {acks}"),
        (false, true) => format!("{name}: not asked"),
        (false, false) => format!("{name}: not asked; marker on {acks}"),
    }
}

/// Where a marker sits, in words: `field `data` of `Upload``.
fn marker_site(marker: &ChainMarker) -> String {
    let path = &marker.path;
    match marker.scope.as_str() {
        "package" => "the package's `unverified`".to_string(),
        "protocol" => format!("protocol `{path}`"),
        "function" => format!("function `{path}`"),
        "argument" => match path.split_once('(') {
            Some((function, rest)) => {
                format!("argument `{}` of `{function}`", rest.trim_end_matches(')'))
            }
            None => format!("argument `{path}`"),
        },
        "field" => match path.rsplit_once('.') {
            Some((ty, field)) => format!("field `{field}` of `{ty}`"),
            None => format!("field `{path}`"),
        },
        _ => format!("type `{path}`"),
    }
}

/// `jsonrpc (method_names = qualified)`.
fn choice_value(choice: &Choice) -> String {
    if choice.params.is_empty() {
        return choice.value.clone();
    }
    let params: Vec<String> = choice
        .params
        .iter()
        .map(|(k, v)| format!("{k} = {v}"))
        .collect();
    format!("{} ({})", choice.value, params.join(", "))
}

/// Where a choice came from, for the header. `envelope` is the protocol's
/// envelope, which a format it implies is named after.
fn source(source: Source, key: &str, envelope: &str) -> String {
    match source {
        Source::Annotation => format!("from @{key}"),
        Source::PackageDefault => format!("from config.idp `wire.{key}`"),
        Source::CoreDefault => "core's default".to_string(),
        Source::Envelope => format!("{}'s format", connections::envelope_title(envelope)),
    }
}
