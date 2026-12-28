//! `comline config` — the `comline.toml` that says where and how code is
//! generated: `init` writes one, `show` says which one a run reads and what
//! it resolves to, `check` validates it.
//!
//! A package's own `comline.toml` configures it. A consumer's names the
//! package it generates (`package = "../api"`) and lives in the consumer's
//! tree (docs#217).

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use comline_codegen::config::{
    self as gen_config, Overrides, PackageRef, PackageSource, VersionSpec, FILE_NAME,
};
use comline_codegen::program::Program;
use comline_codegen::targets::{self, default_generator, Proven};
use comline_codegen::Mode;
use comline_codegen_pipeline::linking::{absolute, plain, relative};
use comline_codegen_pipeline::locate::Located;
use comline_codegen_pipeline::output;
use comline_core::package::config::is_package_path;
use comline_core::package::deps;
use miette::{miette, IntoDiagnostic, Result, WrapErr};

use crate::commands::{core_err, doc, locate, new};
use crate::error::CliError;
use crate::{components, ui};

/// Where a consumer's package comes from, as `config init` asks for it.
/// A registry can't be picked yet; it's listed so it's known it's coming
/// (cli#205 §5a).
const SOURCES: &[(&str, bool)] = &[
    ("A directory on disk", true),
    ("A git repository", true),
    ("A registry", false),
];

/// The package a consumer's `comline.toml` generates, as given on the
/// command line.
pub enum Source {
    /// `--package`: its directory, from where the command runs.
    Dir(PathBuf),
    /// `--git`, and `--commit` if given: a terminal is asked for a missing
    /// commit.
    Git { uri: String, commit: Option<String> },
}

/// A consumer's package, checked: what its `package` key is written from.
#[derive(Debug, PartialEq, Eq)]
enum Package {
    /// Its directory, absolute.
    Dir(PathBuf),
    /// A commit of a git repository holding it at its root, fetched.
    Git { uri: String, commit: String },
}

/// `comline config init`: in a package, its default `comline.toml`; anywhere
/// else, a consumer's, naming the package (`--package`, `--git`, or asked
/// for on a terminal). Never over a `comline.toml` that exists.
pub fn init(work_dir: &Path, source: Option<Source>) -> Result<()> {
    let path = work_dir.join(FILE_NAME);
    if path.exists() {
        return Err(miette!("`{}` already exists", path.display()));
    }

    if is_package_path(work_dir) {
        if let Some(source) = source {
            let named = match source {
                Source::Dir(dir) => format!("`{}`", dir.display()),
                Source::Git { uri, .. } => format!("the package in `{uri}`"),
            };
            return Err(miette!(
                help = "a package's comline.toml configures the package itself; a \
                        comline.toml that generates another package goes in the \
                        consumer's own directory",
                "`{}` is a package, so its comline.toml can't generate {named}",
                work_dir.display(),
            ));
        }
        write(&path, new::COMLINE_TOML)?;
        ui::success(format!("Wrote {}", path.display()));
        return Ok(());
    }

    if !work_dir.is_dir() {
        return Err(miette!("`{}` is not a directory", work_dir.display()));
    }
    let package = match source {
        Some(Source::Dir(dir)) => Package::Dir(resolve(&dir)?),
        Some(Source::Git {
            uri,
            commit: Some(commit),
        }) => resolve_git(&uri, &commit)?,
        Some(Source::Git { uri, commit: None }) if interactive() => {
            let (input, output) = (&mut io::stdin().lock(), &mut io::stdout().lock());
            loop {
                let commit = prompt(input, output, "Commit (its SHA): ")?;
                match resolve_git(&uri, &commit) {
                    Ok(package) => break package,
                    Err(e) => writeln!(output, "{e:?}").into_diagnostic()?,
                }
            }
        }
        Some(Source::Git { commit: None, .. }) => {
            return Err(miette!(
                help = "pass `--commit <sha>`, or run this on a terminal to be asked",
                "`--git` needs the commit to use"
            ))
        }
        None if interactive() => ask_source(&mut io::stdin().lock(), &mut io::stdout().lock())?,
        None => return Err(CliError::PackageRequired(work_dir.to_path_buf()).into()),
    };

    let written = match &package {
        // Typed from where the command runs; written from the file's directory.
        Package::Dir(dir) => toml_string(&relative(&plain(&absolute(work_dir)?), dir)),
        Package::Git { uri, commit } => {
            format!(
                "{{ git = {}, commit = {} }}",
                toml_string(uri),
                toml_string(commit)
            )
        }
    };
    write(&path, &consumer_toml(&written))?;
    ui::success(format!("Wrote {}", path.display()));
    ui::detail(format!("package = {written}"));
    ui::detail("next: comline generation");
    Ok(())
}

/// The package at `dir`, as typed (from the current directory): absolute,
/// and refused unless it has a `config.idp`.
fn resolve(dir: &Path) -> Result<PathBuf> {
    let package = plain(&absolute(dir)?);
    if !is_package_path(&package) {
        return Err(CliError::NotAPackage(dir.to_path_buf()).into());
    }
    Ok(package)
}

/// The package in `uri` at `commit`: fetched into the shared cache, and
/// refused unless the commit has a `config.idp` at the repository's root.
/// A commit is named by its SHA: the cache keeps a checkout by the name it's
/// fetched by, and a branch or tag moves on.
fn resolve_git(uri: &str, commit: &str) -> Result<Package> {
    if !(7..=64).contains(&commit.len()) || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(miette!(
            help = "a branch or tag moves on, and the package would change under the \
                    comline.toml; `git rev-parse <name>` gives its commit",
            "`{commit}` isn't a commit's SHA"
        ));
    }
    let spinner = ui::spinner("fetching");
    let checkout = deps::git_checkout(uri, commit);
    ui::finish_spinner(spinner);
    let checkout =
        checkout.map_err(|e| core_err(&format!("couldn't fetch `{uri}` at {commit}"), e))?;
    if !is_package_path(&checkout) {
        return Err(miette!(
            "`{uri}` at {commit} has no config.idp at the repository's root, so it isn't a Comline package"
        ));
    }
    Ok(Package::Git {
        uri: uri.to_string(),
        commit: commit.to_string(),
    })
}

/// Ask where the package is: the menu of [`SOURCES`], then its details.
/// A source that isn't available yet, or an answer that isn't a package,
/// is said and asked again; the end of input stops.
fn ask_source(input: &mut impl BufRead, output: &mut impl Write) -> Result<Package> {
    loop {
        writeln!(output, "Where is the package?").into_diagnostic()?;
        for (n, (source, available)) in SOURCES.iter().enumerate() {
            let note = if *available {
                ""
            } else {
                " (not available yet)"
            };
            writeln!(output, "  {}) {source}{note}", n + 1).into_diagnostic()?;
        }
        let answer = prompt(input, output, "> ")?;
        let chosen = answer
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|n| *n < SOURCES.len());
        match chosen.map(|n| (n, SOURCES[n])) {
            Some((0, _)) => loop {
                let dir = prompt(input, output, "Path to the package: ")?;
                if dir.is_empty() {
                    continue;
                }
                match resolve(Path::new(&dir)) {
                    Ok(package) => return Ok(Package::Dir(package)),
                    Err(e) => writeln!(output, "{e}").into_diagnostic()?,
                }
            },
            Some((1, _)) => loop {
                let uri = prompt(input, output, "Git repository: ")?;
                if uri.is_empty() {
                    continue;
                }
                let commit = prompt(input, output, "Commit (its SHA): ")?;
                match resolve_git(&uri, &commit) {
                    Ok(package) => return Ok(package),
                    Err(e) => writeln!(output, "{e:?}").into_diagnostic()?,
                }
            },
            Some((_, (source, _))) => {
                writeln!(output, "{source} isn't available yet\n").into_diagnostic()?;
            }
            None => {
                writeln!(output, "Pick 1 to {}\n", SOURCES.len()).into_diagnostic()?;
            }
        }
    }
}

/// `value` as a TOML string, quoted and escaped.
fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_string()).to_string()
}

/// One answer, trimmed. The end of input is an error: nothing was written.
fn prompt(input: &mut impl BufRead, output: &mut impl Write, question: &str) -> Result<String> {
    write!(output, "{question}").into_diagnostic()?;
    output.flush().into_diagnostic()?;
    let mut line = String::new();
    if input.read_line(&mut line).into_diagnostic()? == 0 {
        return Err(miette!("no answer; nothing was written"));
    }
    Ok(line.trim().to_string())
}

/// Whether there is a person to ask: stdin and stdout are both a terminal.
fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// A consumer's `comline.toml`: the package it generates (`package`, as
/// TOML), then the settings a package's own file has, all commented out.
fn consumer_toml(package: &str) -> String {
    let (header, settings) = new::COMLINE_TOML
        .split_once("#\n# [generate]")
        .expect("the default comline.toml has a [generate] section");
    let schema = header.lines().next().unwrap_or_default();
    // A package's `src` is for its schemas. A consumer's has none, and is often
    // where its code has to be.
    let settings = settings.replace("out = \"bindings\"", "out = \"src/generated\"");
    format!(
        "{schema}
# comline.toml — generates the package named below into this directory:
# `comline generation` writes code here, from the package's schemas.
#
# Which languages are generated comes from that package's `config.idp`
# (`code_generation.languages`); this file says where each one lands.

package = {package}
#
# [generate]{settings}"
    )
}

fn write(path: &Path, contents: &str) -> Result<()> {
    std::fs::write(path, contents)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to write `{}`", path.display()))
}

/// `comline config show`: which `comline.toml` a run here reads, the
/// package it generates, and what each target and `[doc]` resolve to.
pub fn show(work_dir: &Path, config: Option<&Path>) -> Result<()> {
    let located = locate(work_dir, config)?;
    let (targets, declared_error) = targets(&located);

    ui::step(match &located.file {
        Some(file) => format!("Config {}", ui::from_here(file)),
        None => format!(
            "No comline.toml: the package in {} with the defaults",
            ui::from_here(&located.package)
        ),
    });
    let package = match located.toml.package.as_ref().map(PackageRef::source) {
        Some(Ok(PackageSource::Git { uri, commit })) => {
            format!("{uri} at {commit} (in {})", located.package.display())
        }
        _ => relative(&located.dir, &located.package),
    };
    ui::detail(format!("package: {package}"));

    match (targets, declared_error) {
        (Some(targets), _) if targets.is_empty() => ui::detail("targets: none"),
        (Some(targets), _) => {
            for Shown { target: t, proven } in &targets {
                ui::group(format!("target {}#{}", t.language, t.lang_version));
                ui::detail(format!("out: {}", ui::shown_path(&located.dir, &t.out)));
                if let Err(e) = output::check(t, &located.dir, &located.package) {
                    ui::warn(format!("{e}"));
                }
                match t.mode {
                    Mode::Code => {
                        ui::detail("mode: code");
                        ui::detail(format!("layout: {}", t.layout));
                    }
                    Mode::Lib => ui::detail("mode: lib"),
                }
                ui::detail(format!("package_versions: {}", versions(&t.versions)));
                match generator(&located, t, proven) {
                    Ok(Some(generator)) => ui::detail(format!("generator: {generator}")),
                    Ok(None) => {}
                    Err(e) => ui::warn(format!("generator: {e}")),
                }
                if let Some(reason) = &t.validate_on_decode_off {
                    ui::detail(format!("validate_on_decode: off ({reason})"));
                }
            }
        }
        (None, Some(e)) => ui::warn(format!("targets: {e}")),
        (None, None) => {}
    }

    let (out, formats) =
        doc::out_and_formats(&located.dir, &located.toml.doc, &doc::Flags::default())?;
    ui::group("doc");
    ui::detail(format!("out: {}", ui::shown_path(&located.dir, &out)));
    ui::detail(format!("formats: {}", formats.join(", ")));
    Ok(())
}

/// `comline config check`: the `comline.toml` a run here reads parses, its
/// package exists and compiles, and every target and `[doc]` resolve
/// against it, each to somewhere it may write. `package check` validates the
/// package itself.
pub fn check(work_dir: &Path, config: Option<&Path>) -> Result<()> {
    let located = locate(work_dir, config)?;
    ui::step(match &located.file {
        Some(file) => format!("Checking {}", ui::from_here(file)),
        None => format!(
            "Checking the defaults of the package in {}",
            ui::from_here(&located.package)
        ),
    });
    let targets = match targets(&located) {
        (Some(targets), _) => targets,
        (None, Some(e)) => return Err(e),
        (None, None) => unreachable!("targets returns one of the two"),
    };
    for Shown { target, .. } in &targets {
        output::check(target, &located.dir, &located.package)?;
    }
    let (out, _) = doc::out_and_formats(&located.dir, &located.toml.doc, &doc::Flags::default())?;
    output::check_doc(&out, &located.dir, &located.package)?;
    ui::success("Config is valid");
    Ok(())
}

/// What a target's code comes from: the generator it names, the one its
/// packages were proven with, or the installed one.
fn generator(
    located: &Located,
    target: &gen_config::ResolvedTarget,
    proven: &[Proven],
) -> Result<Option<String>> {
    let program = match &target.generator {
        Some(Program::Path(path)) => return Ok(Some(ui::shown_path(&located.dir, path))),
        Some(installed) => Some(installed.clone()),
        None => match default_generator(&target.language, proven).map_err(|e| miette!("{e}"))? {
            Some(proven) => {
                let state = match components::with_hash(&proven.hash)? {
                    Some(_) => "installed",
                    None => "not installed",
                };
                return Ok(Some(format!(
                    "{} {} (proven with it, {state})",
                    proven.name, proven.version
                )));
            }
            None => components::default_generator(&target.language)?,
        },
    };
    Ok(program.map(|installed| format!("{installed} (installed)")))
}

/// A target, and what its packages were proven with.
struct Shown {
    target: gen_config::ResolvedTarget,
    proven: Vec<Proven>,
}

/// Every target `located`'s file resolves to, against the languages its
/// package declares: what `generation` would generate. The error when the
/// package doesn't compile or a target doesn't resolve.
fn targets(located: &Located) -> (Option<Vec<Shown>>, Option<miette::Report>) {
    let spinner = ui::spinner("compiling the package");
    let compiled = comline_core::package::build::compile_package(&located.package);
    ui::finish_spinner(spinner);
    let context = match compiled {
        Ok(context) => context,
        Err(e) => return (None, Some(core_err("the package doesn't compile", e))),
    };
    let declared = context
        .config_frozen
        .as_deref()
        .map(comline_codegen::targets::declared)
        .unwrap_or_default();
    match gen_config::resolve(
        &located.toml,
        &declared,
        &located.dir,
        &Overrides::default(),
    ) {
        Ok(targets) => {
            let own = context.config_frozen.as_deref().unwrap_or_default();
            let own = (context.config.name.value.as_str(), own);
            let dependencies = &context.dependency_configs;
            let shown = targets.into_iter().map(|target| {
                let dependencies = dependencies.iter().map(|(n, c)| (n.as_str(), c.as_slice()));
                let packages = std::iter::once(own).chain(dependencies);
                let proven = targets::proven(packages, &target.language);
                Shown { target, proven }
            });
            (Some(shown.collect()), None)
        }
        Err(e) => (None, Some(e)),
    }
}

fn versions(spec: &VersionSpec) -> String {
    match spec {
        VersionSpec::Latest => "latest".to_string(),
        VersionSpec::All => "all".to_string(),
        VersionSpec::List(list) => list.join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(answers: &str) -> (Result<Package>, String) {
        let mut output = Vec::new();
        let result = ask_source(&mut answers.as_bytes(), &mut output);
        (result, String::from_utf8(output).unwrap())
    }

    #[test]
    fn the_menu_lists_every_source_and_asks_again_for_one_not_available() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("config.idp"), "").unwrap();
        let dir = temp.path().display().to_string();

        let (result, output) = asked(&format!("3\n9\n1\n{dir}\n"));
        assert_eq!(
            result.unwrap(),
            Package::Dir(plain(&absolute(temp.path()).unwrap()))
        );
        assert!(output.contains("1) A directory on disk\n"), "{output}");
        assert!(output.contains("2) A git repository\n"), "{output}");
        assert!(
            output.contains("3) A registry (not available yet)"),
            "{output}"
        );
        assert!(
            output.contains("A registry isn't available yet"),
            "{output}"
        );
        assert!(output.contains("Pick 1 to 3"), "{output}");
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn a_git_repository_is_asked_for_with_its_commit_and_fetched() {
        use comline_core::package::config::dependency::with_cache_root;
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("api");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(
            repo.join("config.idp"),
            "congregation api\nspecification_version = 1\n",
        )
        .unwrap();
        std::fs::write(repo.join("src/api.ids"), "").unwrap();
        git(&repo, &["init", "--quiet"]);
        git(&repo, &["config", "user.email", "test@example.test"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "initial"]);
        let sha = git(&repo, &["rev-parse", "HEAD"]);
        let uri = repo.to_string_lossy().replace('\\', "/");

        // A branch name is refused, and asked again.
        let (result, output) = with_cache_root(&temp.path().join("cache"), || {
            asked(&format!("2\n{uri}\nmain\n{uri}\n{sha}\n"))
        });
        assert_eq!(result.unwrap(), Package::Git { uri, commit: sha });
        assert!(output.contains("`main` isn't a commit's SHA"), "{output}");
        assert_eq!(output.matches("Git repository: ").count(), 2, "{output}");
    }

    #[test]
    fn a_directory_that_isnt_a_package_is_asked_again() {
        let temp = tempfile::tempdir().unwrap();
        let (result, output) = asked(&format!("1\n{}\n", temp.path().display()));
        assert!(result.is_err(), "no more answers");
        assert!(output.contains("is not a Comline package"), "{output}");
        assert_eq!(
            output.matches("Path to the package: ").count(),
            2,
            "{output}"
        );
    }

    #[test]
    fn a_consumer_file_names_its_package_and_comments_the_rest() {
        let written = consumer_toml(&toml_string("../api"));
        assert!(written.starts_with("#:schema "), "{written}");
        assert!(written.contains("\npackage = \"../api\"\n"), "{written}");
        assert!(written.contains("\n# [generate]\n"), "{written}");
        assert!(
            written.contains("\n# out = \"src/generated\"\n"),
            "{written}"
        );
        assert!(!new::COMLINE_TOML.contains("src/generated"));
        let parsed = gen_config::ComlineToml::parse(&written).unwrap();
        assert_eq!(parsed.package.unwrap().path(), Some("../api"));
    }
}
