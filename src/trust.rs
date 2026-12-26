//! What the user lets run on this machine (docs: proposals/component-trust).
//!
//! So far the programs a project names by their path: `generator = "<path>"` on
//! a target, `renderer = "<path>"` under `[doc]`. The project chooses what they
//! are, and a native one can do anything the user can, so the first use in each
//! project is asked about. The answer is for that path there, whatever the file
//! becomes: a rebuild isn't asked about again.
//!
//! The answers are in the user's own configuration, never in the project, which
//! could then trust itself.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::{fs, io};

use comline_codegen::program::Program;
use miette::{miette, IntoDiagnostic, Result, WrapErr};
use serde::{Deserialize, Serialize};

use crate::bounds_migration::interactive;
use crate::commands::store::ask;
use crate::error::CliError;
use crate::external::is_wasm;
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
}

/// A program that a project names. Both paths are absolute, with no links in
/// them.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Named {
    /// The directory of the `comline.toml` that names it.
    project: PathBuf,
    program: PathBuf,
}

/// Makes sure that `program` may run, when `project`'s `comline.toml` names it by
/// its path as its `what`: a generator, or a renderer. `allowed` is what the
/// command line allows, for this command only.
pub fn named_by_project(
    project: &Path,
    program: &Program,
    what: &'static str,
    allowed: &[PathBuf],
) -> Result<()> {
    /// What was turned down, so that `--watch` doesn't ask at every change.
    static DECLINED: Mutex<BTreeSet<Named>> = Mutex::new(BTreeSet::new());

    let Program::Path(path) = program else {
        return Ok(());
    };
    // One that isn't there can't run, and whoever opens it says so.
    let Ok(found) = path.canonicalize() else {
        return Ok(());
    };
    let is_it = |allowed: &Path| allowed.canonicalize().is_ok_and(|a| a == found);
    if allowed.iter().any(|a| is_it(a) || is_it(&project.join(a))) {
        return Ok(());
    }
    let named = Named {
        project: project
            .canonicalize()
            .into_diagnostic()
            .wrap_err_with(|| format!("couldn't read `{}`", project.display()))?,
        program: found,
    };
    let file = file()?;
    let mut trusted = read(&file)?;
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
    write(&file, &trusted)?;
    ui::note(format!("remembered in {}", file.display()));
    Ok(())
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
