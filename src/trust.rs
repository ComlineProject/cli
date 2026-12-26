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
//! The answers are in the user's own configuration: never in the project or the
//! component store, which could then vouch for themselves.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::{fs, io};

use comline_components::{Installed, Manifest, Name};
use miette::{miette, IntoDiagnostic, Result, WrapErr};
use serde::{Deserialize, Serialize};

use crate::bounds_migration::interactive;
use crate::commands::component::{offers, title};
use crate::commands::store::ask;
use crate::error::CliError;
use crate::external::is_wasm;
use crate::release::is_official;
use crate::ui;

/// The variable that names the file to use instead (see [`file`]).
const TRUST_ENV: &str = "COMLINE_TRUST";
/// The file's format. A higher one was written by a newer comline.
const FORMAT: u32 = 1;

/// The file, as JSON.
#[derive(Serialize, Deserialize)]
struct Trusted {
    format: u32,
    #[serde(default)]
    paths: BTreeSet<Named>,
    #[serde(default)]
    components: BTreeSet<Component>,
    /// The builds the user linked, by the component's name.
    #[serde(default)]
    links: BTreeMap<String, PathBuf>,
}

/// A program that a project names. Both paths are absolute, with no links in
/// them.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Named {
    /// The directory of the `comline.toml` that names it.
    project: PathBuf,
    program: PathBuf,
}

/// One version of a component, as exactly this file.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Component {
    name: String,
    version: String,
    hash: String,
}

impl Component {
    fn of(manifest: &Manifest) -> Self {
        Component {
            name: manifest.name.to_string(),
            version: manifest.version.to_string(),
            hash: manifest.hash.to_string(),
        }
    }
}

/// Why a component may run, or that it may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Standing {
    /// Comline's own.
    Official,
    /// The user's own build.
    Linked,
    /// The user trusts this version.
    Trusted,
    Unsafe,
}

impl Trusted {
    fn load() -> Result<Self> {
        read(&file()?)
    }

    fn save(&self) -> Result<()> {
        write(&file()?, self)
    }

    fn standing(&self, component: &Installed) -> Standing {
        let manifest = &component.manifest;
        if let Some(linked) = &component.linked {
            // The store says what's linked, and only this file that it was the
            // user who did it.
            let by_user = self.links.get(manifest.name.as_str()) == Some(linked);
            return if by_user {
                Standing::Linked
            } else {
                Standing::Unsafe
            };
        }
        if is_official(manifest) {
            Standing::Official
        } else if self.components.contains(&Component::of(manifest)) {
            Standing::Trusted
        } else {
            Standing::Unsafe
        }
    }
}

/// Whether `component` may run, and why.
pub fn standing(component: &Installed) -> Result<Standing> {
    Ok(Trusted::load()?.standing(component))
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
        static DECLINED: Mutex<BTreeSet<Named>> = Mutex::new(BTreeSet::new());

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
        let named = Named {
            project: project
                .canonicalize()
                .into_diagnostic()
                .wrap_err_with(|| format!("couldn't read `{}`", project.display()))?,
            program: found,
        };
        let mut trusted = Trusted::load()?;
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
        trusted.save()?;
        ui::note(format!("remembered: `{}` takes it back", untrust(&shown)));
        Ok(())
    }

    /// Makes sure that the installed or linked `component` may be used.
    pub fn component(&self, component: &Installed) -> Result<()> {
        /// What this command was told already: `--watch` doesn't ask again.
        static TOLD: Mutex<BTreeMap<Component, bool>> = Mutex::new(BTreeMap::new());

        let manifest = &component.manifest;
        let mut trusted = Trusted::load()?;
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
        let this = Component::of(manifest);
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
    let mut trusted = Trusted::load()?;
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
    trusted.components.insert(Component::of(manifest));
    trusted.save()?;
    let (name, version) = (&manifest.name, &manifest.version);
    ui::success(format!("Trusted {name} {version}, on this machine"));
    ui::note(format!("  `{}` takes it back", untrust(name.as_str())));
    Ok(())
}

/// `comline component untrust <name|path>`: every version of a component, or the
/// program at a path in every project. A name can also be read as a path, and
/// then it's both.
pub fn untrust_named(what: &str) -> Result<()> {
    let mut trusted = Trusted::load()?;
    let before = trusted.components.len() + trusted.paths.len();
    trusted.components.retain(|c| c.name != what);
    // A program that's gone has no canonical path, but had one.
    let path = Path::new(what);
    let path = path
        .canonicalize()
        .or_else(|_| std::path::absolute(path))
        .into_diagnostic()?;
    let here = |named: &Named| {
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
    trusted.save()?;
    ui::success(format!("`{what}` isn't trusted any more"));
    Ok(())
}

/// Records that the user linked `name` to the build at `file`, or, with none,
/// that it's no longer linked.
pub fn link(name: &Name, file: Option<&Path>) -> Result<()> {
    let mut trusted = Trusted::load()?;
    let name = name.to_string();
    match file {
        Some(file) => trusted.links.insert(name, file.to_path_buf()),
        None => trusted.links.remove(&name),
    };
    trusted.save()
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

/// Where the answers are: `COMLINE_TRUST` when it's set, else
/// `comline/trust.json` in the platform's configuration directory:
/// `$XDG_CONFIG_HOME` (or `~/.config`) on Linux and other Unixes,
/// `~/Library/Application Support` on macOS, `%APPDATA%` on Windows.
fn file() -> Result<PathBuf> {
    file_from(|name| std::env::var_os(name)).ok_or_else(|| {
        miette!(
            help = format!("set {TRUST_ENV} to the file to use"),
            "there's nowhere to keep what you trust: no home directory is known"
        )
    })
}

fn file_from(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let var = |name| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(file) = var(TRUST_ENV) {
        return Some(file);
    }
    let base = if cfg!(windows) {
        var("APPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        // The XDG spec ignores a relative `XDG_CONFIG_HOME`.
        var("XDG_CONFIG_HOME")
            .filter(|dir| dir.is_absolute())
            .or_else(|| var("HOME").map(|home| home.join(".config")))
    };
    base.map(|base| base.join("comline/trust.json"))
}

/// What's in `file`, or nothing trusted when there's none. One that can't be
/// read is an error, not an empty one, which the next answer would overwrite.
fn read(file: &Path) -> Result<Trusted> {
    let text = match fs::read(file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Trusted {
                format: FORMAT,
                paths: BTreeSet::new(),
                components: BTreeSet::new(),
                links: BTreeMap::new(),
            })
        }
        Err(e) => return Err(miette!("couldn't read `{}`: {e}", file.display())),
    };
    let bad = |e: serde_json::Error| {
        miette!(
            help = "it holds what you've trusted: repair it, or remove it to be asked again",
            "`{}` can't be read: {e}",
            file.display()
        )
    };
    /// First, since a newer file may have none of the rest.
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    let Format { format } = serde_json::from_slice(&text).map_err(bad)?;
    if format > FORMAT {
        return Err(miette!(
            "`{}` was written by a newer comline",
            file.display()
        ));
    }
    serde_json::from_slice(&text).map_err(bad)
}

/// Writes `file` through another beside it, so that it's never half written.
fn write(file: &Path, trusted: &Trusted) -> Result<()> {
    let mut text = serde_json::to_string_pretty(trusted).into_diagnostic()?;
    text.push('\n');
    let partial = file.with_extension(format!("{}.tmp", std::process::id()));
    let dir = file.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)
        .and_then(|()| fs::write(&partial, text))
        .and_then(|()| fs::rename(&partial, file))
        .map_err(|e| {
            let _ = fs::remove_file(&partial);
            miette!("couldn't write `{}`: {e}", file.display())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_the_users_own_unless_it_is_named() {
        let from = |vars: &[(&str, &str)]| {
            file_from(|name| {
                let found = vars.iter().find(|(n, _)| *n == name);
                found.map(|(_, value)| value.into())
            })
        };
        assert_eq!(
            from(&[(TRUST_ENV, "/t.json"), ("HOME", "/me")]),
            Some("/t.json".into())
        );
        assert_eq!(from(&[]), None);
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let home = Some("/me/.config/comline/trust.json".into());
            assert_eq!(from(&[("HOME", "/me")]), home);
            assert_eq!(from(&[("HOME", "/me"), ("XDG_CONFIG_HOME", "rel")]), home);
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new/trust.json");
        let mut trusted = read(&file).unwrap();
        assert!(trusted.paths.is_empty());
        trusted.paths.insert(Named {
            project: "/a".into(),
            program: "/a/gen".into(),
        });
        write(&file, &trusted).unwrap();
        assert_eq!(read(&file).unwrap().paths.len(), 1);
        assert_eq!(fs::read_dir(dir.path().join("new")).unwrap().count(), 1);

        for text in ["", "{}", "{\"format\": 2}", "{\"format\": 1, \"paths\": 3}"] {
            fs::write(&file, text).unwrap();
            assert!(read(&file).is_err(), "{text}");
        }
    }
}
