//! What the user lets run on this machine (docs: proposals/component-trust).
//!
//! - **Comline's own components**, downloaded from its repositories: no question.
//! - **A linked build** (`comline component link`): the user's own, no question.
//! - **Any other component** is unsafe until the user trusts it, as exactly that
//!   file. It's sandboxed, but the code it writes runs in the user's programs.
//! - **A program a project names by its path** is asked about once per project.
//!   The project chooses what it is, and a native one can do anything the user
//!   can. A rebuild isn't asked about again.
//!
//! What's trusted already is in [`comline_components::trust`], which the language
//! server reads too. Here is what's asked, and what's done with the answers.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub use comline_components::trust::Standing;
use comline_components::trust::{default_file, Trusted, TrustedComponent, TrustedPath, TRUST_ENV};
use comline_components::{Error, Installed, Manifest, Name};
use miette::{miette, IntoDiagnostic, Result, WrapErr};

use crate::bounds_migration::interactive;
use crate::commands::component::{offers, title};
use crate::commands::store::ask;
use crate::error::CliError;
use crate::external::is_wasm;
use crate::ui;

/// The file the answers are in.
fn file() -> Result<PathBuf> {
    default_file().ok_or_else(|| {
        miette!(
            help = format!("set {TRUST_ENV} to the file to use"),
            "there's nowhere to keep what you trust: no home directory is known"
        )
    })
}

fn load() -> Result<Trusted> {
    Trusted::read(&file()?).map_err(|e| match e {
        Error::Trust { .. } => miette!(
            help = "it holds what you've trusted: repair it, or remove it to be asked again",
            "{e}"
        ),
        e => miette!("{e}"),
    })
}

fn save(trusted: &Trusted) -> Result<()> {
    trusted.write(&file()?).into_diagnostic()
}

/// Whether `component` may run, and why.
pub fn standing(component: &Installed) -> Result<Standing> {
    Ok(load()?.standing(component))
}

/// A command's use of a program from outside this binary.
pub struct Use<'a> {
    /// The directory of the `comline.toml` that may name the program.
    pub project: &'a Path,
    /// What it's used as: a generator, or a renderer.
    pub what: &'static str,
    /// The paths and components that `--allow-unsafe` lets this command run.
    pub allowed: &'a [String],
}

impl Use<'_> {
    /// Makes sure that the project may run the program at `path`.
    pub fn path(&self, path: &Path) -> Result<()> {
        /// What was turned down, so that `--watch` doesn't ask at every change.
        static DECLINED: Mutex<BTreeSet<TrustedPath>> = Mutex::new(BTreeSet::new());

        let Use { project, what, .. } = *self;
        // One that isn't there can't run, and whoever opens it says so.
        let Ok(found) = path.canonicalize() else {
            return Ok(());
        };
        let is_it = |allowed: &Path| allowed.canonicalize().is_ok_and(|a| a == found);
        let mut allowed = self.allowed.iter().map(Path::new);
        if allowed.any(|a| is_it(a) || is_it(&project.join(a))) {
            return Ok(());
        }
        let named = TrustedPath {
            project: project
                .canonicalize()
                .into_diagnostic()
                .wrap_err_with(|| format!("couldn't read `{}`", project.display()))?,
            program: found,
        };
        let mut trusted = load()?;
        if trusted.paths.contains(&named) {
            return Ok(());
        }

        let shown = ui::shown_path(project, path);
        let refused = || CliError::PathNotTrusted {
            path: shown.clone(),
            what,
        };
        let mut declined = DECLINED.lock().unwrap_or_else(|e| e.into_inner());
        if !interactive() || declined.contains(&named) {
            return Err(refused().into());
        }
        ui::warn(format!(
            "this project runs a {what} of its own, which Comline hasn't checked"
        ));
        ui::detail(format!("project: {}", named.project.display()));
        ui::detail(format!("{what}: {shown}"));
        ui::detail(if is_wasm(path) {
            "it runs in a sandbox, but you'd use what it writes"
        } else {
            "it's a native program, and can do anything you can"
        });
        let question = format!("Run it, now and whenever this project does (as {shown})?");
        let stdin = io::stdin();
        if !ask(&mut stdin.lock(), &mut io::stderr(), &question)? {
            declined.insert(named);
            return Err(refused().into());
        }
        trusted.paths.insert(named);
        save(&trusted)?;
        ui::note(format!("remembered: `{}` takes it back", untrust(&shown)));
        Ok(())
    }

    /// Makes sure that the installed or linked `component` may be used.
    pub fn component(&self, component: &Installed) -> Result<()> {
        /// What this command was told already: `--watch` doesn't ask again.
        static TOLD: Mutex<BTreeMap<TrustedComponent, bool>> = Mutex::new(BTreeMap::new());

        let manifest = &component.manifest;
        let mut trusted = load()?;
        let allowed = self.allowed.iter().any(|a| a == manifest.name.as_str());
        if allowed || trusted.standing(component) != Standing::Unsafe {
            return Ok(());
        }
        if let Some(file) = &component.linked {
            return Err(miette!(
                help = format!(
                    "if it's your build, link it again: `comline component link {} --name {}`",
                    file.display(),
                    manifest.name
                ),
                "`{}` is linked to a build, and not by you",
                manifest.name
            ));
        }
        let this = TrustedComponent::from(manifest);
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        match told.get(&this) {
            Some(true) => return Ok(()),
            Some(false) => return Err(refused(manifest).into()),
            None if !interactive() => return Err(refused(manifest).into()),
            None => {}
        }
        show(manifest, &trusted);
        let question = format!(
            "Type `{}` to trust exactly this version, `once` to use it this one time, or press \
             Enter to stop:",
            manifest.name
        );
        let answer = answer(&mut io::stdin().lock(), &mut io::stderr(), &question)?;
        told.insert(this, answer == "once");
        if answer == "once" {
            return Ok(());
        }
        if answer != manifest.name.as_str() {
            return Err(refused(manifest).into());
        }
        trust(&mut trusted, manifest)
    }
}

/// `comline component trust`, of the installed component with this `manifest`.
/// `sure`: its hash was given, in place of an answer.
pub fn trust_component(component: &Installed, sure: bool) -> Result<()> {
    let manifest = &component.manifest;
    let title = title(component);
    let mut trusted = load()?;
    match trusted.standing(component) {
        Standing::Unsafe => {}
        Standing::Trusted => {
            ui::success(format!("{title} is trusted already"));
            return Ok(());
        }
        Standing::Official | Standing::Linked => {
            ui::success(format!("{title} needs no trust: it's Comline's own"));
            return Ok(());
        }
    }
    if !sure {
        if !interactive() {
            return Err(refused(manifest).into());
        }
        show(manifest, &trusted);
        let question = format!(
            "Type `{}` to trust exactly this version, or press Enter to stop:",
            manifest.name
        );
        let answer = answer(&mut io::stdin().lock(), &mut io::stderr(), &question)?;
        if answer != manifest.name.as_str() {
            ui::note("Cancelled: it's still unsafe");
            return Ok(());
        }
    }
    trust(&mut trusted, manifest)
}

fn trust(trusted: &mut Trusted, manifest: &Manifest) -> Result<()> {
    trusted.components.insert(TrustedComponent::from(manifest));
    save(trusted)?;
    let (name, version) = (&manifest.name, &manifest.version);
    ui::success(format!("Trusted {name} {version}, on this machine"));
    ui::note(format!("  `{}` takes it back", untrust(name.as_str())));
    Ok(())
}

/// `comline component untrust <name|path>`: every version of a component, or the
/// program at a path in every project. A name can also be read as a path, and
/// then it's both.
pub fn untrust_named(what: &str) -> Result<()> {
    let mut trusted = load()?;
    let before = trusted.components.len() + trusted.paths.len();
    trusted.components.retain(|c| c.name != what);
    // A program that's gone has no canonical path, but had one.
    let path = Path::new(what);
    let path = path
        .canonicalize()
        .or_else(|_| std::path::absolute(path))
        .into_diagnostic()?;
    let here = |named: &TrustedPath| {
        named.program == path
            || named.project.join(what).canonicalize().ok().as_ref() == Some(&named.program)
    };
    trusted.paths.retain(|named| !here(named));
    if trusted.components.len() + trusted.paths.len() == before {
        let mut known: Vec<String> = trusted.components.iter().map(|c| c.name.clone()).collect();
        known.dedup();
        known.extend(
            trusted
                .paths
                .iter()
                .map(|p| p.program.display().to_string()),
        );
        let known = match known.as_slice() {
            [] => "nothing is trusted on this machine".to_string(),
            known => format!("trusted: {}", known.join(", ")),
        };
        return Err(miette!(help = known, "`{what}` isn't trusted"));
    }
    save(&trusted)?;
    ui::success(format!("`{what}` isn't trusted any more"));
    Ok(())
}

/// Records that the user linked `name` to the build at `file`, or, with none,
/// that it's no longer linked.
pub fn link(name: &Name, file: Option<&Path>) -> Result<()> {
    let mut trusted = load()?;
    let name = name.to_string();
    match file {
        Some(file) => trusted.links.insert(name, file.to_path_buf()),
        None => trusted.links.remove(&name),
    };
    save(&trusted)
}

/// What's known of a component that nobody has trusted yet.
fn show(manifest: &Manifest, trusted: &Trusted) {
    ui::warn(format!(
        "`{}` {} is unsafe. Comline hasn't checked it, and it writes code that will run in your \
         programs",
        manifest.name, manifest.version
    ));
    let from = manifest.repository.as_deref().unwrap_or("a file");
    ui::detail(format!("from: {from}"));
    ui::detail(format!("hash: {}", manifest.hash));
    ui::detail(offers(&manifest.description));
    let name = manifest.name.as_str();
    if manifest.name.is_official() {
        ui::detail(format!(
            "it has a name of Comline's own, but wasn't downloaded from Comline: `comline \
             component add {name}` makes sure of it"
        ));
    }
    let before: Vec<&str> = trusted
        .components
        .iter()
        .filter(|c| c.name == name)
        .map(|c| c.version.as_str())
        .collect();
    if !before.is_empty() {
        ui::detail(format!("trusted before: {}", before.join(", ")));
    }
}

fn refused(manifest: &Manifest) -> CliError {
    let name = &manifest.name;
    let official = if name.is_official() {
        format!(
            " It has a name of Comline's own, but wasn't downloaded from Comline: `comline \
             component add {name}` makes sure of it."
        )
    } else {
        String::new()
    };
    CliError::ComponentUnsafe {
        name: name.to_string(),
        version: manifest.version.to_string(),
        hash: manifest.hash.to_string(),
        official,
    }
}

fn untrust(what: &str) -> String {
    format!("comline component untrust {what}")
}

/// Puts `question` to the user, and returns what they typed.
fn answer(input: &mut impl BufRead, output: &mut impl Write, question: &str) -> Result<String> {
    write!(output, "{question} ").into_diagnostic()?;
    output.flush().into_diagnostic()?;
    let mut line = String::new();
    input.read_line(&mut line).into_diagnostic()?;
    Ok(line.trim().to_string())
}
