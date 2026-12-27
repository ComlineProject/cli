//! Error type and process exit codes.
//!
//! Exit codes are part of the CLI's contract with CI and shell scripts, so they
//! are fixed here rather than left to `main`'s `Result` sugar:
//!
//! | code | meaning                                             |
//! |------|-----------------------------------------------------|
//! | 0    | success                                              |
//! | 1    | the command ran but failed (build error, bad diff…) |
//! | 2    | preconditions not met (not a Comline package, …)    |
//! |      | (clap also exits 2 for usage errors)                |
//!
//! `comline store migrate --check` has codes of its own, since it reports
//! rather than fails (see [`CliError::Exit`]): 0 nothing to migrate, 2 a
//! migration would run, 3 it would be refused. `comline trace run` ends with the code
//! of the command it runs, and as shells do when there's none: 128 and the signal that
//! killed it, 127 when it isn't there, 126 when it can't be started.

use std::path::PathBuf;

use comline_codegen_pipeline::{ConfigError, HistoryError};
use comline_core::package::build::cas::migrate::MigrateError;
use comline_core::package::build::cas::object_store::StoreError;
use miette::Diagnostic;
use thiserror::Error;

use crate::ui;

/// The command ran but failed (build error, unresolved diff ref, …).
pub const EXIT_FAILURE: i32 = 1;
/// A precondition was not met (not a Comline package, nothing built yet, …).
pub const EXIT_PRECONDITION: i32 = 2;

/// Errors the CLI raises itself (as opposed to errors bubbled up from
/// `comline-core`). Kept small on purpose — most failures are just
/// `miette::miette!(...)`.
#[derive(Debug, Error, Diagnostic)]
pub enum CliError {
    #[error("`{}` is not a Comline package (no config.idp)", .0.display())]
    #[diagnostic(help(
        "run `comline package new <name>` to scaffold one, or pass `--path <dir>`"
    ))]
    NotAPackage(PathBuf),

    /// A command that changes a package, run in a consumer's directory: its
    /// `comline.toml` generates a package that lives elsewhere (docs#217).
    /// Each path as typed from the current directory.
    #[error("`{dir}` is not a package: `{file}` generates the package in `{package}`")]
    #[diagnostic(help("run this in `{package}`, or pass `--path {package}`"))]
    NotThePackage {
        dir: String,
        file: String,
        package: String,
    },

    /// A command that reads `comline.toml` found neither it nor a package,
    /// from where it ran up.
    #[error("no comline.toml or config.idp in `{}` or above", .0.display())]
    #[diagnostic(help(
        "run this in a package or a directory with a comline.toml, or pass `--path <dir>`. \
         To start one here: `comline package init` makes this directory a package, \
         `comline config init --package <dir>` writes a comline.toml that generates one"
    ))]
    NothingFound(PathBuf),

    /// `comline config init` outside a package, with no terminal to ask on
    /// and no `--package` or `--git`.
    #[error("`{}` is not a package, so its comline.toml has to name the package it generates", .0.display())]
    #[diagnostic(help(
        "pass `--package <dir>`, or `--git <uri> --commit <sha>`, or run this on a terminal to be \
         asked; in a package's own directory, it writes that package's comline.toml"
    ))]
    PackageRequired(PathBuf),

    /// A `comline.toml` whose package has no `config.idp`.
    /// Each path as typed from the current directory.
    #[error("`{file}` generates the package in `{package}`, which has no config.idp")]
    #[diagnostic(help("fix its `package`, or create the package there"))]
    NoPackage { file: String, package: String },

    #[error("no builds found in `{}` — run `comline package build` first", .0.display())]
    NothingBuilt(PathBuf),

    /// The store in `.comline/` can't be used by this comline: another IR
    /// format, no stamp, a stamp that isn't one, or a migration or reset
    /// that was interrupted. Core's own message, which says nothing was
    /// changed, and names the command that fixes it where there is one.
    /// No command changes the store to get past this: only the user's
    /// `comline store migrate` and `comline store reset` do.
    #[error("{0}")]
    #[diagnostic(help(
        "no command changes `.comline/` to get past this. `comline store status` says what \
         there is; `comline store migrate` (`--check` shows what it would do first) migrates \
         it, and `comline store reset` moves it aside to start a new history, deleting \
         nothing"
    ))]
    Store(StoreError),

    /// The engine refused a `comline store` command, and said why in its own
    /// words: nothing to reset, a store that is never reset, a prune with
    /// nothing verified to replace the backups, an option that doesn't apply,
    /// an earlier attempt still on disk. Nothing was changed.
    #[error("{0}")]
    StoreRefused(MigrateError),

    /// Not a failure to print: the exit code `comline store migrate --check`
    /// reports (what it found was already printed), or that of the command
    /// `comline trace run` ran.
    #[error("exit {0}")]
    Exit(i32),

    #[error("refusing to remove the backups without confirmation")]
    #[diagnostic(help(
        "re-run in a terminal to be asked, or pass `--force`. Only the backups a migration or a \
         reset left are removed, and only if the store that replaced them verifies"
    ))]
    PruneConfirmationRequired,

    #[error("refusing to reset the version history without confirmation")]
    #[diagnostic(help(
        "re-run in a terminal to be asked, or pass `--force`. Nothing is deleted either way: \
         the store is moved aside until `comline store prune`"
    ))]
    ResetConfirmationRequired,

    #[error(
        "refusing to accept unverified protocols without confirmation: re-run in a terminal \
         to be asked, or pass `{flag}` to accept them"
    )]
    AcceptanceRequired { flag: &'static str },

    #[error("refusing to add a git dependency without confirmation: it's somebody else's code")]
    #[diagnostic(help(
        "re-run in a terminal to be asked, or pass `--yes` once you've looked at the repository"
    ))]
    GitDependencyUnconfirmed,

    #[error(
        "refusing to {what} without confirmation: re-run in a terminal to be asked, or pass \
         `--yes`"
    )]
    ReleaseConfirmationRequired { what: &'static str },

    /// A program that `comline.toml` names by its path, not trusted yet.
    #[error("`{path}` isn't trusted: this project's comline.toml names it as its {what}")]
    #[diagnostic(help(
        "run this in a terminal to be asked, once for this project, or pass `--allow-unsafe \
         {path}` to run it in this command only"
    ))]
    PathNotTrusted { path: String, what: &'static str },

    /// One of Comline's own components, which could be installed and isn't.
    #[error("{why}")]
    #[diagnostic(help(
        "install it with `comline component add {name}{version}`, or run this in a terminal to be \
         asked. Without a network, carry its archive over from {repository}/releases and add that"
    ))]
    ComponentMissing {
        why: String,
        name: String,
        /// ` --version <version>`, when one is asked for.
        version: String,
        repository: String,
    },

    /// `comline trace watch <process>` for one that has no trace.
    #[error("process {process} has no trace to follow")]
    #[diagnostic(help("{others}"))]
    #[cfg_attr(
        not(all(target_os = "linux", target_pointer_width = "64")),
        allow(dead_code)
    )]
    NoTrace { process: u32, others: String },

    /// The command of `comline trace run`.
    #[error("failed to start `{command}`: {error}")]
    #[cfg_attr(
        not(all(target_os = "linux", target_pointer_width = "64")),
        allow(dead_code)
    )]
    NotStarted {
        command: String,
        error: std::io::Error,
    },

    /// `comline trace watch` when it could follow several.
    #[error("several processes can be followed: say which, by its id")]
    #[diagnostic(help("{processes}"))]
    #[cfg_attr(
        not(all(target_os = "linux", target_pointer_width = "64")),
        allow(dead_code)
    )]
    SeveralTraces { processes: String },

    /// `comline trace watch` where processes have nowhere to put a trace.
    #[error("this user has no runtime directory, where processes share their traces")]
    #[diagnostic(help(
        "`XDG_RUNTIME_DIR` names it. A login session sets it; `su` and some containers \
         don't. `--directory` names another place"
    ))]
    #[cfg_attr(
        not(all(target_os = "linux", target_pointer_width = "64")),
        allow(dead_code)
    )]
    NoRuntimeDirectory,

    /// `comline trace watch` on a system it wasn't built for.
    #[error("following a process works on 64-bit Linux only, for now")]
    #[cfg_attr(
        all(target_os = "linux", target_pointer_width = "64"),
        allow(dead_code)
    )]
    TraceUnsupported,

    /// A component that isn't Comline's own or the user's, not trusted yet.
    #[error("`{name}` {version} is unsafe: nobody has trusted it on this machine")]
    #[diagnostic(help(
        "run this in a terminal to be asked. Elsewhere, `comline component trust {name} --hash \
         {hash}` trusts exactly this file, and `--allow-unsafe {name}` on `generation` or `doc` \
         uses it in that command only.{official}"
    ))]
    ComponentUnsafe {
        name: String,
        version: String,
        hash: String,
        /// What else to know of one with a name of Comline's own.
        official: String,
    },
}

/// A `comline-core` error as the CLI reports it: a store core refused
/// ([`StoreError`], which core carries in the `eyre` report) becomes
/// [`CliError::Store`], and an engine refusal that is a precondition
/// ([`MigrateError`]: nothing to reset, a store that is never reset, a prune
/// refused) becomes [`CliError::StoreRefused`], both exit 2 with core's
/// message as it is; anything else is `context` plus the detail, as
/// [`crate::commands::core_err`] has it.
pub fn from_core(context: &str, e: eyre::Report) -> miette::Report {
    if let Some(store) = e.downcast_ref::<StoreError>() {
        return CliError::Store(store.clone()).into();
    }
    match e.downcast_ref::<MigrateError>() {
        Some(
            refused @ (MigrateError::NothingToReset
            | MigrateError::ResetRefused { .. }
            | MigrateError::PruneRefused { .. }
            | MigrateError::Assume { .. }
            | MigrateError::Leftover { .. }),
        ) => CliError::StoreRefused(refused.clone()).into(),
        _ => crate::commands::core_err(context, e),
    }
}

/// A `comline-codegen-pipeline` error as the CLI reports it: its
/// preconditions ([`HistoryError`]) become [`CliError::NothingBuilt`] and
/// [`CliError::Store`], exit 2 with the store's help; anything else as it is.
pub fn from_pipeline(report: miette::Report) -> miette::Report {
    match report.downcast::<HistoryError>() {
        Ok(HistoryError::NothingBuilt(path)) => CliError::NothingBuilt(path).into(),
        Ok(HistoryError::Store(store)) => CliError::Store(store).into(),
        Err(report) => report,
    }
}

/// A [`locate`](comline_codegen_pipeline::locate) error as the CLI reports
/// it: [`CliError::NothingFound`] and [`CliError::NoPackage`], exit 2, with
/// what to do; anything else (a `comline.toml` that doesn't parse) as it is.
pub fn from_locate(report: miette::Report) -> miette::Report {
    match report.downcast::<ConfigError>() {
        Ok(ConfigError::NotFound(dir)) => CliError::NothingFound(dir).into(),
        Ok(ConfigError::NoPackage { file, package }) => CliError::NoPackage {
            file: ui::from_here(&file),
            package: ui::from_here(&package),
        }
        .into(),
        // Says what failed and what was asked for; nothing to add.
        Ok(git @ ConfigError::GitPackage { .. }) => git.into(),
        Err(report) => report,
    }
}

/// Map a finished-command error to its process exit code.
pub fn exit_code_for(report: &miette::Report) -> i32 {
    match report.downcast_ref::<CliError>() {
        Some(CliError::NotAPackage(_)) => EXIT_PRECONDITION,
        Some(CliError::NotThePackage { .. }) => EXIT_PRECONDITION,
        Some(CliError::NothingFound(_)) => EXIT_PRECONDITION,
        Some(CliError::NoPackage { .. }) => EXIT_PRECONDITION,
        Some(CliError::PackageRequired(_)) => EXIT_PRECONDITION,
        Some(CliError::NothingBuilt(_)) => EXIT_PRECONDITION,
        Some(CliError::Store(_)) => EXIT_PRECONDITION,
        Some(CliError::StoreRefused(_)) => EXIT_PRECONDITION,
        Some(CliError::Exit(code)) => *code,
        Some(CliError::ResetConfirmationRequired) => EXIT_PRECONDITION,
        Some(CliError::PruneConfirmationRequired) => EXIT_PRECONDITION,
        Some(CliError::AcceptanceRequired { .. }) => EXIT_PRECONDITION,
        Some(CliError::GitDependencyUnconfirmed) => EXIT_PRECONDITION,
        Some(CliError::ReleaseConfirmationRequired { .. }) => EXIT_PRECONDITION,
        Some(CliError::ComponentUnsafe { .. }) => EXIT_PRECONDITION,
        Some(CliError::ComponentMissing { .. }) => EXIT_PRECONDITION,
        Some(CliError::PathNotTrusted { .. }) => EXIT_PRECONDITION,
        Some(CliError::NoTrace { .. }) => EXIT_PRECONDITION,
        Some(CliError::NotStarted { error, .. }) => match error.kind() {
            std::io::ErrorKind::NotFound => 127,
            _ => 126,
        },
        Some(CliError::SeveralTraces { .. }) => EXIT_PRECONDITION,
        Some(CliError::NoRuntimeDirectory) => EXIT_PRECONDITION,
        Some(CliError::TraceUnsupported) => EXIT_PRECONDITION,
        None => EXIT_FAILURE,
    }
}
