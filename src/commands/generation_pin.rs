//! `comline generation pin` — name, in `config.idp`, the generator each declared
//! language was proven with (docs: proposals/components).
//!
//! The installed generator runs over the package first, with nothing written, so
//! the entry says what happened and not only what a support table promises. It is
//! written once every language that was asked for worked: nobody copies a hash
//! by hand, and `comline package build` never edits the file.

use std::path::Path;

use comline_codegen::program;
use comline_codegen::versions::LangVersion;
use comline_components::Installed;
use comline_core::package::build::compile_package;
use comline_core::package::config::edit::with_generator;
use comline_core::package::config::ir::frozen::{
    FrozenUnit as ConfigUnit, LanguageDetails, ProvenGenerator,
};
use miette::{miette, IntoDiagnostic, Result, WrapErr};

use crate::commands::{core_err, ensure_package, generation};
use crate::{components, offer, ui};

pub struct Flags {
    /// Only this language.
    pub target: Option<String>,
    /// `<name>` or `<name>@<version>`, in place of the default generator.
    pub generator: Option<String>,
    pub dry_run: bool,
    /// Generators that may run without a question.
    pub allow_unsafe: Vec<String>,
}

pub fn run(work_dir: &Path, flags: &Flags) -> Result<()> {
    ensure_package(work_dir)?;
    let file = work_dir.join("config.idp");
    let source = std::fs::read_to_string(&file)
        .into_diagnostic()
        .wrap_err("failed to read config.idp")?;
    let context =
        compile_package(work_dir).map_err(|e| core_err("the package doesn't compile", e))?;
    let config = context.config_frozen.as_deref().unwrap_or_default();

    let named = flags
        .generator
        .as_deref()
        .map(|named| components::installed(&parse(named)))
        .transpose()?;
    let languages = selected(config, flags.target.as_deref(), named.as_ref())?;

    let mut updated = source.clone();
    for details in languages {
        let language = language_of(details);
        let generator = match &named {
            Some(named) => named.clone(),
            None => {
                offer::for_language(language)?;
                components::default_installed(language)?.ok_or_else(|| {
                    miette!(
                        help = "install one with `comline component add`",
                        "there's no {language} generator to prove `{}` with",
                        details.name
                    )
                })?
            }
        };
        let proven = proven_generator(&generator)?;
        let shown = format!("{} {}", proven.name, proven.version);

        ui::step(format!("Generating {} with {shown}", details.name));
        generation::prove(work_dir, language, &generator, &flags.allow_unsafe).wrap_err_with(
            || {
                format!(
                    "{shown} can't generate this package for `{}`, so config.idp is unchanged",
                    details.name
                )
            },
        )?;
        if details.generator.as_ref() == Some(&proven) {
            ui::detail(format!("{}: already proven with {shown}", details.name));
            continue;
        }
        if let Some(before) = &details.generator {
            compare(details, before, &generator)?;
        }
        updated = with_generator(&updated, &details.name, &proven)
            .and_then(|updated| {
                // Read back: the entry is there, whole, and says this.
                match with_generator(&updated, &details.name, &proven)? == updated {
                    true => Ok(updated),
                    false => Err("the edited file doesn't read back".to_string()),
                }
            })
            .map_err(|problem| {
                miette!(
                    "couldn't write the generator into config.idp safely ({problem}); set it in \
                     `{}`'s entry by hand:\n    generator = {{ name = \"{}\" version = \"{}\" \
                     hash = \"{}\" }}",
                    details.name,
                    proven.name,
                    proven.version,
                    proven.hash
                )
            })?;
        ui::detail(match &details.generator {
            Some(before) => format!(
                "{}: {} {} {} {shown}",
                details.name,
                before.name,
                before.version,
                ui::arrow()
            ),
            None => format!("{}: proven with {shown}", details.name),
        });
    }

    if updated == source {
        ui::success("config.idp already names them: it's unchanged");
        return Ok(());
    }
    if flags.dry_run {
        ui::success("Would update config.idp");
        return Ok(());
    }
    std::fs::write(&file, updated)
        .into_diagnostic()
        .wrap_err("failed to write config.idp")?;
    ui::success("Updated config.idp");
    ui::note(
        "It's part of the package: the next release is at least a patch, and whoever pins this \
         package by hash pins it again",
    );
    Ok(())
}

/// `<name>` or `<name>@<version>`.
fn parse(named: &str) -> program::Installed {
    let (name, version) = match named.split_once('@') {
        Some((name, version)) => (name, Some(version.to_string())),
        None => (named, None),
    };
    program::Installed {
        name: name.to_string(),
        version,
    }
}

/// `rust` of `rust#1.85.0`.
fn language_of(details: &LanguageDetails) -> &str {
    details.name.split('#').next().unwrap_or_default()
}

/// The declared languages to prove: `target`'s, and those `generator`
/// generates, when they're given.
fn selected<'a>(
    config: &'a [ConfigUnit],
    target: Option<&str>,
    generator: Option<&Installed>,
) -> Result<Vec<&'a LanguageDetails>> {
    let declared: Vec<&LanguageDetails> = config
        .iter()
        .filter_map(|unit| match unit {
            ConfigUnit::CodeGeneration(details) => Some(details),
            _ => None,
        })
        .collect();
    if declared.is_empty() {
        return Err(miette!(
            help = "declare one, like `code_generation = { languages = { rust#1.85.0 = {} } }`",
            "config.idp declares no language to generate"
        ));
    }
    let names: Vec<&str> = declared.iter().map(|d| d.name.as_str()).collect();
    let names = names.join(", ");
    let mut selected = declared;
    if let Some(target) = target {
        selected.retain(|d| language_of(d).eq_ignore_ascii_case(target));
        if selected.is_empty() {
            return Err(miette!(
                "config.idp doesn't declare `{target}`: it declares {names}"
            ));
        }
    }
    if let Some(generator) = generator {
        let languages = &generator.manifest.description.languages;
        let generates = |language: &str| {
            let mut ids = languages.iter().map(|l| l.id.as_str());
            ids.any(|id| id.eq_ignore_ascii_case(language))
        };
        selected.retain(|d| generates(language_of(d)));
        if selected.is_empty() {
            return Err(miette!(
                "{} generates none of what was asked for: config.idp declares {names}",
                generator.manifest.name
            ));
        }
    }
    Ok(selected)
}

/// What `config.idp` says about `generator`. Not of a linked build: it changes
/// with every compile, and nobody else has it.
fn proven_generator(generator: &Installed) -> Result<ProvenGenerator> {
    let manifest = &generator.manifest;
    if generator.linked.is_some() {
        return Err(miette!(
            help = format!(
                "`comline component unlink {0}`, then install a release of it, or name another \
                 with `--generator`",
                manifest.name
            ),
            "{} is your local build, which nobody else can get: a package can't name it",
            manifest.name
        ));
    }
    Ok(ProvenGenerator {
        name: manifest.name.to_string(),
        version: manifest.version.to_string(),
        hash: manifest.hash.to_string(),
    })
}

/// Says what `after` supports less of than `before` did, for `details`'
/// version of the language. The package works without it, but what it uses
/// next might not.
fn compare(details: &LanguageDetails, before: &ProvenGenerator, after: &Installed) -> Result<()> {
    let Some(old) = components::with_hash(&before.hash)? else {
        ui::note(format!(
            "{} {} isn't installed, so what the two support wasn't compared",
            before.name, before.version
        ));
        return Ok(());
    };
    let version = details.name.split('#').nth(1).and_then(LangVersion::parse);
    let less = lost(
        &support(&old, language_of(details), version.as_ref()),
        &support(after, language_of(details), version.as_ref()),
    );
    if !less.is_empty() {
        ui::warn(format!(
            "{} {} supports less for {} than {} {} did: {}",
            after.manifest.name,
            after.manifest.version,
            details.name,
            before.name,
            before.version,
            less.join(", ")
        ));
    }
    Ok(())
}

/// Each feature `generator` states for `language`, with its state's id at
/// `version`: `unsupported` before the version it starts at.
fn support(
    generator: &Installed,
    language: &str,
    version: Option<&LangVersion>,
) -> Vec<(String, String)> {
    let description = &generator.manifest.description;
    let floor = |l: &comline_codegen::protocol::LanguageInfo| LangVersion::parse(&l.versions.floor);
    // One with several floors has an entry for each: the newest this version
    // reaches.
    let entry = description
        .languages
        .iter()
        .filter(|l| l.id.eq_ignore_ascii_case(language))
        .filter(|l| version.is_none() || floor(l).as_ref() <= version)
        .max_by_key(|l| floor(l));
    let support = entry.map(|l| l.support.as_slice()).unwrap_or_default();
    support
        .iter()
        .map(|s| {
            let since = s.since.as_ref().and_then(|(v, _)| LangVersion::parse(v));
            let state = match (since, version) {
                (Some(since), Some(version)) if *version < since => "unsupported",
                _ => s.state.as_str(),
            };
            (s.feature.clone(), state.to_string())
        })
        .collect()
}

/// What `after` supports less of than `before`, each with both states.
fn lost(before: &[(String, String)], after: &[(String, String)]) -> Vec<String> {
    let rank = |state: &str| match state {
        "supported" => 3,
        "partial" => 2,
        "ignored" => 1,
        _ => 0,
    };
    before
        .iter()
        .filter_map(|(feature, old)| {
            let new = after
                .iter()
                .find(|(f, _)| f == feature)
                .map_or("unsupported", |(_, state)| state);
            (rank(new) < rank(old)).then(|| format!("{feature} (was {old}, now {new})"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generator_is_named_with_or_without_its_version() {
        assert_eq!(parse("acme/go").version, None);
        let named = parse("acme/go@1.2.0");
        assert_eq!(
            (named.name.as_str(), named.version.as_deref()),
            ("acme/go", Some("1.2.0"))
        );
    }

    #[test]
    fn only_what_got_worse_is_lost() {
        let states = |states: &[(&str, &str)]| -> Vec<(String, String)> {
            let owned = |(f, s): &(&str, &str)| (f.to_string(), s.to_string());
            states.iter().map(owned).collect()
        };
        let before = states(&[
            ("a", "supported"),
            ("b", "supported"),
            ("c", "partial"),
            ("d", "unsupported"),
            ("e", "supported"),
        ]);
        let after = states(&[
            ("a", "supported"),
            ("b", "partial"),
            ("c", "supported"),
            ("f", "unsupported"),
        ]);
        assert_eq!(
            lost(&before, &after),
            [
                "b (was supported, now partial)",
                "e (was supported, now unsupported)"
            ]
        );
    }
}
