//! A component that a command needs and that isn't installed: say so, and offer
//! to install it (docs: proposals/components). No generator is built in, so
//! that's every first use of one. The renderers are, so one of those is only
//! needed where `comline.toml` names it.
//!
//! Only Comline's own are offered. Nothing is installed without a yes: with no
//! terminal to ask on, as in CI, the command stops and says what to run.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::sync::Mutex;

use comline_components::Name;
use miette::{IntoDiagnostic, Result};
use semver::Version;

use crate::bounds_migration::interactive;
use crate::commands::component;
use crate::components;
use crate::error::CliError;
use crate::release::{shown_size, Source};
use crate::ui;

/// The languages Comline releases a generator for, as they're declared: what a
/// reader calls each, and its component.
const RELEASED: [(&str, &str, &str); 2] = [
    ("rust", "Rust", "comline/rust"),
    ("typescript", "TypeScript", "comline/typescript"),
];

/// The documentation renderers Comline releases.
const RELEASED_RENDERERS: [&str; 1] = ["comline/doc-html"];

/// Whether Comline releases the component `name`.
fn is_released(name: &str) -> bool {
    RELEASED.iter().any(|(.., own)| *own == name) || RELEASED_RENDERERS.contains(&name)
}

/// Makes sure there's a generator for `language`, offering Comline's when there
/// is none. `Ok` too when Comline has none to offer: what needs it then says so.
pub fn for_language(language: &str) -> Result<()> {
    let known = |g: &comline_codegen::Generator| g.language == language;
    if components::generators().generators().any(known) {
        return Ok(());
    }
    let Some((_, title, name)) = RELEASED.iter().find(|(id, ..)| *id == language) else {
        return Ok(());
    };
    let name = name.parse().expect("a component's name");
    let why = format!("this package generates {title}, and its generator isn't installed");
    component(&name, None, why).map(drop)
}

/// Offers the component `name`, which isn't installed: exactly `version`, or the
/// newest. `why` says what needs it. Whether it's installed now: `false` when
/// it isn't one Comline releases, and an error when it isn't wanted.
pub fn component(name: &Name, version: Option<&Version>, why: String) -> Result<bool> {
    /// What was turned down, so that `--watch` doesn't ask at every change.
    static DECLINED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

    if !is_released(name.as_str()) || !cfg!(feature = "gen-wasm") {
        return Ok(false);
    }
    let source = Source::of(name, None)?;
    let missing = |why: String| CliError::ComponentMissing {
        why,
        name: name.to_string(),
        version: version
            .map(|v| format!(" --version {v}"))
            .unwrap_or_default(),
        repository: source.to_string(),
    };
    let mut declined = DECLINED.lock().unwrap_or_else(|e| e.into_inner());
    if !interactive() || declined.contains(name.as_str()) {
        return Err(missing(why).into());
    }

    let looking = ui::spinner(format!("looking for {name} in {source}"));
    let release = source.release(version);
    ui::finish_spinner(looking);
    let release = release.map_err(|e| missing(format!("{why}, and can't be now: {e}")))?;

    ui::note(sentence(&why));
    let question = format!(
        "Install {name} {} ({})?",
        release.manifest.version,
        shown_size(release.size())
    );
    let stdin = std::io::stdin();
    if !yes(&mut stdin.lock(), &mut std::io::stderr(), &question)? {
        declined.insert(name.to_string());
        return Err(missing(why).into());
    }
    component::download(release, false)?;
    Ok(true)
}

/// An error's text, said on its own.
pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

/// Puts `question` to the user. Enter alone is a yes; no answer at all isn't.
fn yes(input: &mut impl BufRead, output: &mut impl Write, question: &str) -> Result<bool> {
    write!(output, "{question} [Y/n] ").into_diagnostic()?;
    output.flush().into_diagnostic()?;
    let mut line = String::new();
    let read = input.read_line(&mut line).into_diagnostic()?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(read > 0 && matches!(answer.as_str(), "" | "y" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_is_a_yes_and_silence_is_not() {
        let answer =
            |text: &str| yes(&mut text.as_bytes(), &mut Vec::new(), "Install it?").unwrap();
        for text in ["\n", "y\n", "YES\n"] {
            assert!(answer(text), "{text:?}");
        }
        for text in ["", "n\n", "no\n", "what\n"] {
            assert!(!answer(text), "{text:?}");
        }
    }

    #[test]
    fn what_is_released_has_a_repository() {
        let generators = RELEASED.iter().map(|(.., name)| name);
        for name in generators.chain(&RELEASED_RENDERERS) {
            assert!(is_released(name));
            assert!(Source::of(&name.parse().unwrap(), None).is_ok());
        }
        assert!(!is_released("comline/doc-other"));
    }
}
