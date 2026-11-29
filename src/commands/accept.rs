//! `comline deps accept` — accept what a dependency's `@unverified` protocols give
//! up, by writing `accept_unverified` into its `config.idp` entry.
//!
//! What's written is pinned to the chain to each cause (core#317): so that a
//! new cause behind a guarantee already accepted asks again. Accepting is a
//! choice the consumer writes down, so it's never silent: what each protocol
//! gives up, why, and through which chains is shown first, the new ones marked,
//! and on a terminal the user is asked (default no). Without a terminal there's
//! nobody to ask, and it takes a flag. `comline deps add` and `comline deps pin`
//! use the same steps.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

use comline_core::package::config::dependency::{DependencyConfig, DEPS_CACHE_DIR};
use comline_core::package::deps;
use comline_core::schema::ir::frozen::unit::Guarantee;
use comline_core::schema::ir::unverified;
use comline_core::schema::ir::unverified::chain::text;
use comline_core::schema::ir::unverified::pin::{self, written_pins, Acceptance, Live, Pins};
use miette::{IntoDiagnostic, Result, WrapErr};

use crate::commands::add::{
    declared_dependencies, dependencies_block, indent_of, tokens, unit, Token,
};
use crate::commands::{core_err, ensure_project};
use crate::error::CliError;
use crate::ui;

/// One `@unverified` protocol in a dependency, as its own build froze it.
#[derive(Debug, Clone)]
pub struct Unverified {
    pub protocol: String,
    pub set: Vec<Guarantee>,
    pub reason: Option<String>,
    /// The chains to its causes, as the consumer pins them: `None` where the
    /// build computed none.
    pub live: Option<Live>,
    /// Why it can't be accepted, where it can't: no chains to pin, a part of
    /// them the build can't see, or more than a protocol can have pinned. A
    /// build never accepts what it can't judge.
    pub blocked: Option<String>,
}

impl Unverified {
    /// What `config.idp` would hold for it: each guarantee with its chains.
    pub fn pins(&self) -> Pins {
        self.live.as_ref().map(Live::pins).unwrap_or_default()
    }

    /// The entry to write for it.
    pub fn entry(&self) -> Acceptance {
        Acceptance::Pinned(self.pins())
    }
}

/// What a dependency's package gives up: every `@unverified` protocol in it,
/// compiled as its own package (with its own settings and defaults), with the
/// chains to each cause named as the consumer names the dependency (`alias`).
pub fn unverified_in(package_dir: &Path, alias: &str) -> Result<Vec<Unverified>> {
    let compile = || comline_core::package::build::compile_package(package_dir);
    let context = quietly(compile).map_err(|e| core_err("couldn't compile the dependency", e))?;
    let mut found = Vec::new();
    for schema in &context.schema_contexts {
        let schema = schema.borrow();
        let frozen = schema.frozen_schema.borrow();
        let Some(units) = frozen.as_ref() else {
            continue;
        };
        for (protocol, set, reason) in unverified::protocols(units) {
            let chains = context.protocol_chains_as(&schema.namespace, protocol, Some(alias));
            let live = chains.as_ref().map(|chains| pin::live(chains, alias));
            // Judged against its own pins, core has something to say only of
            // what can't be pinned: nothing to see, too many, unseen.
            let own = live.as_ref().map(Live::pins).unwrap_or_default();
            let blocked = pin::judge(alias, protocol, set, chains.as_ref(), &own).refusal;
            found.push(Unverified {
                protocol: protocol.to_string(),
                set: set.to_vec(),
                reason,
                live,
                blocked,
            });
        }
    }
    Ok(found)
}

/// Run `f` with core's tracing warnings (an unpinned dependency, say) kept
/// out of a normal run.
pub fn quietly<T>(f: impl FnOnce() -> T) -> T {
    if ui::verbose() {
        f()
    } else {
        tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), f)
    }
}

/// Show what `dependency` gives up, then decide: `yes` accepts; otherwise a
/// terminal is asked (default no), and anything else is refused with
/// [`CliError::AcceptanceRequired`]. `Ok(false)` when the user declines.
///
/// `accepted` is what `config.idp` holds now: a chain it doesn't pin is shown
/// as new, an entry in the set form says it is pinned from now on, and a pin
/// for a chain no longer given up says it is dropped. What can't be accepted
/// at all ([`Unverified::blocked`]) is refused before anyone is asked.
pub fn decide(
    dependency: &str,
    protocols: &[Unverified],
    accepted: &BTreeMap<String, Acceptance>,
    yes: bool,
    flag: &'static str,
) -> Result<bool> {
    if let Some(reason) = protocols.iter().find_map(|p| p.blocked.as_deref()) {
        return Err(miette::miette!("{dependency} can't be accepted: {reason}"));
    }
    ui::warn(format!(
        "{dependency} has {} unverified protocol{}:",
        protocols.len(),
        if protocols.len() == 1 { "" } else { "s" }
    ));
    for p in protocols {
        let reason = p
            .reason
            .as_deref()
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        ui::detail(format!(
            "{} gives up {}{reason}",
            p.protocol,
            unverified::describe(&p.set)
        ));
        for line in chain_lines(p, accepted.get(&p.protocol)) {
            ui::detail(format!("  {line}"));
        }
    }
    if yes {
        return Ok(true);
    }
    if !io::stdin().is_terminal() {
        return Err(CliError::AcceptanceRequired { flag }.into());
    }
    let names: Vec<&str> = protocols.iter().map(|p| p.protocol.as_str()).collect();
    print!("Accept {}? [y/N] ", names.join(", "));
    io::stdout().flush().into_diagnostic()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line).into_diagnostic()?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// The most chains shown for one protocol; the rest are counted.
const SHOWN: usize = text::MAX_SHOWN;

/// The chains `p` gives up through, as they will be written, under what it
/// gives up: each with its guarantee, the new ones marked where `held` (what
/// `config.idp` holds) pins others, and what the entry says about itself.
fn chain_lines(p: &Unverified, held: Option<&Acceptance>) -> Vec<String> {
    let Some(live) = &p.live else {
        return vec![];
    };
    let pinned = match held {
        Some(Acceptance::Pinned(pins)) => Some(pins),
        _ => None,
    };
    let mut lines = vec![];
    if matches!(held, Some(Acceptance::Set(_))) {
        let n = live.pins.len();
        lines.push(format!(
            "accepted as a set; will be pinned to {n} chain{}",
            if n == 1 { "" } else { "s" }
        ));
    }
    let is_new = |pin: &pin::LivePin| {
        pinned.is_some_and(|pins| {
            !pins
                .get(&pin.guarantee)
                .is_some_and(|set| set.contains(&pin.pin))
        })
    };
    // The new ones first, so a long list doesn't hide them.
    let mut shown: Vec<&pin::LivePin> = live.pins.iter().collect();
    shown.sort_by_key(|pin| !is_new(pin));
    for pin in shown.iter().take(SHOWN) {
        let mark = if is_new(pin) { "  (new)" } else { "" };
        lines.push(format!(
            "{}: {}{mark}",
            pin.guarantee.name(),
            pin.pin.shown()
        ));
        if is_new(pin) {
            let mut cause = text::cause(&pin.chain.cause);
            if let Some(origin) = pin.chain.links.iter().find(|link| link.origin) {
                cause.push_str(&format!(
                    ", in `{}`",
                    text::package(&pin.chain, &origin.package, "")
                ));
            }
            if let Some(reason) = pin.chain.origin_reason() {
                cause.push_str(&format!(": \"{reason}\""));
            }
            lines.push(format!("  {cause}"));
        }
    }
    if shown.len() > SHOWN {
        lines.push(format!("and {} more", shown.len() - SHOWN));
    }
    if let Some(pins) = pinned {
        let live_pins = p.pins();
        for (guarantee, chains) in pins {
            for chain in chains {
                if !live_pins
                    .get(guarantee)
                    .is_some_and(|set| set.contains(chain))
                {
                    lines.push(format!(
                        "no longer given up, dropped: {}: {}",
                        guarantee.name(),
                        chain.shown()
                    ));
                }
            }
        }
    }
    lines
}

/// Whether `accepted` already pins exactly the chains `p` gives up through:
/// nothing to write. An entry in the set form isn't that (it is rewritten as
/// pins), and neither is one with a pin the protocol no longer needs (it is
/// trimmed).
pub fn already_accepted(accepted: &BTreeMap<String, Acceptance>, p: &Unverified) -> bool {
    p.live.is_some()
        && matches!(accepted.get(&p.protocol), Some(Acceptance::Pinned(pins)) if *pins == p.pins())
}

/// Whether what `accepted` holds is enough for the build as it stands: the
/// set `p` gives up, or a pin for each of its chains. Not the same as
/// [`already_accepted`]: a set that matches builds, and a stale pin does too.
pub fn satisfied(accepted: &BTreeMap<String, Acceptance>, p: &Unverified) -> bool {
    match accepted.get(&p.protocol) {
        Some(Acceptance::Set(set)) => *set == p.set,
        Some(Acceptance::Pinned(pins)) => {
            p.live.is_some()
                && p.pins().iter().all(|(guarantee, chains)| {
                    pins.get(guarantee)
                        .is_some_and(|held| chains.iter().all(|chain| held.contains(chain)))
                })
        }
        None => false,
    }
}

/// `{ A = ["schema_agreement"] B = [...] }`, as `config.idp` reads it; one
/// that has a pinned entry is a block, indented from `indent`.
pub fn render(accepted: &BTreeMap<String, Acceptance>, indent: &str) -> String {
    written_pins(accepted, indent, unit(indent))
}

/// `comline deps accept DEPENDENCY[::PROTOCOL]`.
pub fn run(work_dir: &Path, target: &str, yes: bool) -> Result<()> {
    ensure_project(work_dir)?;
    let (name, only) = match target.split_once("::") {
        Some((name, protocol)) => (name, Some(protocol)),
        None => (target, None),
    };

    let manifest_path = work_dir.join("config.idp");
    let manifest = std::fs::read_to_string(&manifest_path)
        .into_diagnostic()
        .wrap_err("failed to read config.idp")?;
    let declared = declared_dependencies(&manifest)?;
    let Some(dependency) = declared.iter().find(|d| d.name == name) else {
        return Err(miette::miette!("`{name}` isn't a dependency in config.idp"));
    };
    let Some(dir) = dependency
        .package_dir(work_dir)
        .filter(|d| d.join("config.idp").exists())
    else {
        return Err(miette::miette!(
            "`{name}` isn't fetched yet; run `comline check` to fetch it first"
        ));
    };

    ui::step(format!("Checking {name}{}", ui::at_path(work_dir)));
    let mut wanted = unverified_in(&dir, name)?;
    if let Some(protocol) = only {
        wanted.retain(|p| p.protocol == protocol);
        if wanted.is_empty() {
            return Err(miette::miette!(
                "`{name}` has no unverified protocol `{protocol}`"
            ));
        }
    }
    wanted.retain(|p| !already_accepted(&dependency.accept_unverified, p));
    if wanted.is_empty() {
        ui::success(format!(
            "Nothing to accept: {target} is already accepted as it stands"
        ));
        return Ok(());
    }

    if !decide(name, &wanted, &dependency.accept_unverified, yes, "--yes")? {
        ui::note("Not accepted: config.idp is unchanged");
        return Ok(());
    }

    // Each protocol asked about is written as pins, whatever it held: nothing,
    // the set form, or pins of what it gave up before. The others stay as
    // written.
    let mut accepted = dependency.accept_unverified.clone();
    for p in &wanted {
        accepted.insert(p.protocol.clone(), p.entry());
    }
    let updated = with_acceptance(&manifest, name, &accepted)
        .and_then(|updated| verify(&updated, &declared, name, &accepted).map(|()| updated))
        .map_err(|problem| {
            miette::miette!(
                "couldn't write the acceptance into config.idp safely ({problem}); add it to \
                 `{name}`'s entry by hand:\n    accept_unverified = {}",
                render(&accepted, "    ")
            )
        })?;

    // The edit reads back; check it now resolves as the build will.
    let mut check = dependency.clone();
    check.accept_unverified = accepted.clone();
    let cache_dir = work_dir.join(DEPS_CACHE_DIR);
    quietly(|| deps::resolve(&check, work_dir, &cache_dir))
        .map_err(|e| core_err("the dependency still doesn't resolve", e))?;

    std::fs::write(&manifest_path, updated)
        .into_diagnostic()
        .wrap_err("failed to write config.idp")?;
    let names: Vec<&str> = wanted.iter().map(|p| p.protocol.as_str()).collect();
    ui::success(format!(
        "Accepted {} from {name} in config.idp",
        names.join(", ")
    ));
    Ok(())
}

/// `manifest` with `name`'s entry carrying `accept_unverified = accepted`,
/// replacing one already there. Every other byte is left as written.
pub fn with_acceptance(
    manifest: &str,
    name: &str,
    accepted: &BTreeMap<String, Acceptance>,
) -> Result<String, String> {
    let (block_open, block_close) =
        dependencies_block(manifest).ok_or("no `dependencies` block")?;
    let (entry_open, entry_close) = entry(manifest, block_open, block_close, name)
        .ok_or_else(|| format!("no `{name} = {{ ... }}` entry in it"))?;
    let close_indent = indent_of(manifest, entry_close);
    let field_indent = format!("{close_indent}{}", unit(close_indent));

    if let Some((start, end)) = existing(manifest, entry_open, entry_close) {
        let line = format!(
            "accept_unverified = {}",
            render(accepted, indent_of(manifest, start))
        );
        return Ok(format!(
            "{}{line}{}",
            &manifest[..start],
            &manifest[end + 1..]
        ));
    }

    let line = format!("accept_unverified = {}", render(accepted, &field_indent));
    Ok(with_line(manifest, entry_close, &line))
}

/// `manifest` with `line` added as the last line of the entry whose `}` is at
/// `entry_close`, in the indentation of the fields above it; an entry written
/// on one line stays on one line.
pub(crate) fn with_line(manifest: &str, entry_close: usize, line: &str) -> String {
    let line_start = manifest[..entry_close].rfind('\n').map_or(0, |i| i + 1);
    if manifest[line_start..entry_close].trim().is_empty() {
        // `}` on its own line: a new line before it, indented like the fields.
        let close_indent = indent_of(manifest, entry_close);
        // The line above, if it's a field further in than the `}`, sets it.
        let above = manifest[..line_start].trim_end_matches('\n');
        let above = &above[above.rfind('\n').map_or(0, |i| i + 1)..];
        let above_indent = &above[..above.len() - above.trim_start_matches([' ', '\t']).len()];
        let field_indent = match above.trim().is_empty() || above_indent.len() <= close_indent.len()
        {
            true => format!("{close_indent}{}", unit(close_indent)),
            false => above_indent.to_string(),
        };
        format!(
            "{}{field_indent}{line}\n{}",
            &manifest[..line_start],
            &manifest[line_start..]
        )
    } else {
        // A one-line entry (`a = { path = "../a" }`): keep it on one line.
        format!(
            "{} {line} {}",
            manifest[..entry_close].trim_end(),
            &manifest[entry_close..]
        )
    }
}

/// The `{` and `}` of `name = { ... }` directly inside the block.
pub(crate) fn entry(
    manifest: &str,
    open: usize,
    close: usize,
    name: &str,
) -> Option<(usize, usize)> {
    entry_at(manifest, open, close, name).map(|(_, open, close)| (open, close))
}

/// [`entry`], and where its name starts too.
pub(crate) fn entry_at(
    manifest: &str,
    open: usize,
    close: usize,
    name: &str,
) -> Option<(usize, usize, usize)> {
    let toks: Vec<_> = tokens(manifest)
        .into_iter()
        .filter(|&(_, at)| at > open && at < close)
        .collect();
    let mut depth = 0usize;
    for (i, &(token, at)) in toks.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => depth = depth.saturating_sub(1),
            Token::Word(word) if depth == 0 && word == name => {
                if let [(Token::Equals, _), (Token::Open, entry_open), ..] = toks[i + 1..] {
                    return matching(&toks[i + 2..])
                        .map(|entry_close| (at, entry_open, entry_close));
                }
            }
            _ => {}
        }
    }
    None
}

/// The span of an `accept_unverified = { ... }` directly inside an entry:
/// from the key to its closing `}`.
fn existing(manifest: &str, open: usize, close: usize) -> Option<(usize, usize)> {
    let toks: Vec<_> = tokens(manifest)
        .into_iter()
        .filter(|&(_, at)| at > open && at < close)
        .collect();
    let mut depth = 0usize;
    for (i, &(token, at)) in toks.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => depth = depth.saturating_sub(1),
            Token::Word("accept_unverified") if depth == 0 => {
                if let [(Token::Equals, _), (Token::Open, _), ..] = toks[i + 1..] {
                    return matching(&toks[i + 2..]).map(|end| (at, end));
                }
            }
            _ => {}
        }
    }
    None
}

/// Given tokens starting at an opening bracket, the offset of its match.
fn matching(toks: &[(Token<'_>, usize)]) -> Option<usize> {
    let mut depth = 0usize;
    for &(token, at) in toks {
        match token {
            Token::Open => depth += 1,
            Token::Close if depth == 1 => return Some(at),
            Token::Close => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether `updated` declares the same dependencies as before, with only
/// `name`'s acceptance changed to `accepted`.
fn verify(
    updated: &str,
    before: &[DependencyConfig],
    name: &str,
    accepted: &BTreeMap<String, Acceptance>,
) -> Result<(), String> {
    let after = declared_dependencies(updated).map_err(|e| e.to_string())?;
    if after.len() != before.len() {
        return Err("other entries changed".to_string());
    }
    for old in before {
        let Some(new) = after.iter().find(|d| d.name == old.name) else {
            return Err(format!("`{}` isn't read back", old.name));
        };
        let expected = if old.name == name {
            accepted
        } else {
            &old.accept_unverified
        };
        if &new.accept_unverified != expected
            || format!("{:?}", new.source) != format!("{:?}", old.source)
        {
            return Err(format!("`{}` reads back differently", old.name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "congregation app\nspecification_version = 1\n";

    fn both() -> BTreeMap<String, Acceptance> {
        BTreeMap::from([(
            "Billing".to_string(),
            Acceptance::Set(vec![
                Guarantee::SchemaAgreement,
                Guarantee::EncodingAgreement,
            ]),
        )])
    }

    fn check(manifest: &str, expected: &str) {
        let before = declared_dependencies(manifest).unwrap();
        let updated = with_acceptance(manifest, "billing", &both()).unwrap();
        assert_eq!(updated, expected);
        assert_eq!(
            verify(&updated, &before, "billing", &both()),
            Ok(()),
            "{updated}"
        );
    }

    #[test]
    fn a_line_goes_before_the_entrys_closing_brace() {
        check(
            &format!("{HEAD}dependencies = {{\n    billing = {{\n        path = \"../billing\"\n    }}\n    other = {{\n        path = \"../o\"\n    }}\n}}\n"),
            &format!("{HEAD}dependencies = {{\n    billing = {{\n        path = \"../billing\"\n        accept_unverified = {{ Billing = [\"schema_agreement\", \"encoding_agreement\"] }}\n    }}\n    other = {{\n        path = \"../o\"\n    }}\n}}\n"),
        );
    }

    #[test]
    fn a_one_line_entry_stays_on_one_line() {
        check(
            &format!("{HEAD}dependencies = {{\n    billing = {{ path = \"../billing\" }}\n}}\n"),
            &format!("{HEAD}dependencies = {{\n    billing = {{ path = \"../billing\" accept_unverified = {{ Billing = [\"schema_agreement\", \"encoding_agreement\"] }} }}\n}}\n"),
        );
    }

    #[test]
    fn an_existing_acceptance_is_replaced_in_place() {
        check(
            &format!("{HEAD}dependencies = {{\n    billing = {{\n        accept_unverified = {{ Billing = [\"schema_agreement\"] }} // old\n        path = \"../billing\"\n    }}\n}}\n"),
            &format!("{HEAD}dependencies = {{\n    billing = {{\n        accept_unverified = {{ Billing = [\"schema_agreement\", \"encoding_agreement\"] }} // old\n        path = \"../billing\"\n    }}\n}}\n"),
        );
    }

    use comline_core::schema::ir::unverified::chain::{
        Chain, ChainCause, Chains, Hop, PackageLink, PackageRef,
    };

    /// A protocol of `billing` that gives up `bounded_size` through a field of
    /// `Order` for each name in `members`, and `schema_agreement` through the
    /// package's handshake where `handshake`.
    fn gives_up(members: &[&str], handshake: bool) -> Unverified {
        let link = |origin| PackageLink {
            package: PackageRef::named("billing", None),
            asked: true,
            acknowledged_by: vec![],
            origin,
        };
        let mut chains = Chains::default();
        for member in members {
            chains.add(Chain {
                guarantee: Guarantee::BoundedSize,
                entries: vec!["Orders.send(o)".to_string()],
                hops: vec![Hop {
                    package: PackageRef::named("billing", None),
                    namespace: "api".to_string(),
                    ty: "Order".to_string(),
                    member: Some(member.to_string()),
                }],
                cause: ChainCause::Unbounded {
                    ty: "string".to_string(),
                },
                links: vec![link(true)],
            });
        }
        let mut set = vec![];
        if handshake {
            set.push(Guarantee::SchemaAgreement);
            chains.add(Chain {
                guarantee: Guarantee::SchemaAgreement,
                entries: vec![],
                hops: vec![],
                cause: ChainCause::PackageSetting {
                    key: "handshake".to_string(),
                    value: "none".to_string(),
                },
                links: vec![link(false)],
            });
        }
        if !members.is_empty() {
            set.push(Guarantee::BoundedSize);
        }
        Unverified {
            protocol: "Orders".to_string(),
            set,
            reason: Some("\"the gateway\"".to_string()),
            live: Some(pin::live(&chains, "billing")),
            blocked: None,
        }
    }

    fn held(entry: Acceptance) -> BTreeMap<String, Acceptance> {
        BTreeMap::from([("Orders".to_string(), entry)])
    }

    #[test]
    fn a_pinned_entry_is_written_as_a_block_in_the_entrys_indentation() {
        let p = gives_up(&["note", "memo"], true);
        let accepted = held(p.entry());
        let before = format!(
            "{HEAD}dependencies = {{\n    billing = {{\n        path = \"../billing\"\n    }}\n}}\n"
        );
        let updated = with_acceptance(&before, "billing", &accepted).unwrap();
        assert_eq!(
            updated,
            format!(
                "{HEAD}dependencies = {{\n    billing = {{\n        path = \"../billing\"\n        accept_unverified = {{\n            Orders = {{\n                schema_agreement = [[\"handshake = none\"]]\n                bounded_size = [\n                    [billing::api::Order.memo],\n                    [billing::api::Order.note]\n                ]\n            }}\n        }}\n    }}\n}}\n"
            )
        );
        // What is written reads back as what was meant, and a second write
        // replaces it in place.
        let declared = declared_dependencies(&before).unwrap();
        verify(&updated, &declared, "billing", &accepted).unwrap();
        let again = with_acceptance(&updated, "billing", &accepted).unwrap();
        assert_eq!(again, updated);
    }

    #[test]
    fn a_set_entry_is_rewritten_as_pins_and_the_others_stay_as_they_were() {
        let p = gives_up(&["note"], false);
        let mut accepted = held(Acceptance::Set(vec![Guarantee::BoundedSize]));
        accepted.insert(
            "Ledger".to_string(),
            Acceptance::Set(vec![Guarantee::SchemaAgreement]),
        );
        accepted.insert(p.protocol.clone(), p.entry());
        let before = format!(
            "{HEAD}dependencies = {{\n    billing = {{\n        path = \"../billing\"\n        accept_unverified = {{ Orders = [\"bounded_size\"] Ledger = [\"schema_agreement\"] }}\n    }}\n}}\n"
        );
        let updated = with_acceptance(&before, "billing", &accepted).unwrap();
        assert_eq!(
            updated,
            format!(
                "{HEAD}dependencies = {{\n    billing = {{\n        path = \"../billing\"\n        accept_unverified = {{\n            Ledger = [\"schema_agreement\"]\n            Orders = {{\n                bounded_size = [[billing::api::Order.note]]\n            }}\n        }}\n    }}\n}}\n"
            )
        );
        let declared = declared_dependencies(&before).unwrap();
        verify(&updated, &declared, "billing", &accepted).unwrap();
    }

    #[test]
    fn what_needs_writing_is_what_the_entry_does_not_pin_exactly() {
        let p = gives_up(&["note"], true);
        let exact = held(p.entry());
        assert!(already_accepted(&exact, &p));
        assert!(satisfied(&exact, &p));

        // The set form builds while it matches, and is still rewritten.
        let set = held(Acceptance::Set(p.set.clone()));
        assert!(!already_accepted(&set, &p));
        assert!(satisfied(&set, &p));
        let wrong = held(Acceptance::Set(vec![Guarantee::SchemaAgreement]));
        assert!(!satisfied(&wrong, &p));
        assert!(!satisfied(&BTreeMap::new(), &p));

        // A new cause: neither.
        let more = gives_up(&["note", "memo"], true);
        assert!(!already_accepted(&exact, &more));
        assert!(!satisfied(&exact, &more));
        // A pin the protocol no longer needs: it builds, and is trimmed.
        assert!(satisfied(&held(more.entry()), &p));
        assert!(!already_accepted(&held(more.entry()), &p));
    }

    #[test]
    fn the_chains_are_shown_with_the_new_ones_marked_and_the_stale_dropped() {
        let before = gives_up(&["note", "gone"], true);
        let now = gives_up(&["note", "memo"], true);
        let lines = chain_lines(&now, Some(&before.entry()));
        assert_eq!(
            lines,
            [
                "bounded_size: billing::api::Order.memo  (new)",
                "  `string` has no maximum, in `billing`",
                "bounded_size: billing::api::Order.note",
                "schema_agreement: \"handshake = none\"",
                "no longer given up, dropped: bounded_size: billing::api::Order.gone",
            ]
        );
        // Nothing held: every chain is listed, none marked.
        let lines = chain_lines(&now, None);
        assert!(lines.iter().all(|l| !l.contains("(new)")), "{lines:?}");
        assert_eq!(lines.len(), 3);
        // The set form says it is being pinned.
        let lines = chain_lines(&now, Some(&Acceptance::Set(now.set.clone())));
        assert_eq!(lines[0], "accepted as a set; will be pinned to 3 chains");
    }

    #[test]
    fn what_cant_be_accepted_is_refused_before_anyone_is_asked() {
        let mut p = gives_up(&["note"], false);
        p.blocked = Some("protocol `Orders` of `billing` has more than 256 chains".to_string());
        let error = decide("billing", &[p], &BTreeMap::new(), true, "--yes").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("billing can't be accepted: protocol `Orders`"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_entry_is_reported() {
        let manifest = format!("{HEAD}dependencies = {{\n    other = {{ path = \"../o\" }}\n}}\n");
        assert_eq!(
            with_acceptance(&manifest, "billing", &both()),
            Err("no `billing = { ... }` entry in it".to_string())
        );
        // A key of that name nested deeper isn't the entry.
        let nested = format!("{HEAD}dependencies = {{\n    other = {{ billing = {{}} }}\n}}\n");
        assert!(with_acceptance(&nested, "billing", &both()).is_err());
    }
}
