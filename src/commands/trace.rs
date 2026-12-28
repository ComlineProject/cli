//! `comline trace`: what running processes do on their connections.
//!
//! How a trace is read is in [`crate::trace`]. Here are the commands: each finds the
//! processes that record ([`find`]) and shows what they do ([`watch`]), or offers it
//! to Prometheus ([`serve`]). `run` starts one itself.

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod find;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod followed;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod run;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod serve;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod watch;

use std::path::Path;

use miette::{IntoDiagnostic, Result};

use crate::cli::TraceCommand;

/// The Grafana dashboard for what `serve` offers.
const DASHBOARD: &str = include_str!("trace/dashboard.json");

pub fn run(work_dir: &Path, config: Option<&Path>, command: TraceCommand) -> Result<()> {
    use std::io::Write as _;
    match command {
        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        TraceCommand::Run { directory, command } => run::run(work_dir, config, command, directory),

        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        TraceCommand::Watch { process, directory } => {
            watch::run(work_dir, config, process, directory)
        }

        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        TraceCommand::Serve {
            listen,
            packages,
            directory,
        } => serve::run(work_dir, config, listen, packages, directory),

        #[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
        TraceCommand::Run { .. } | TraceCommand::Watch { .. } | TraceCommand::Serve { .. } => {
            let _ = (work_dir, config);
            Err(crate::error::CliError::TraceUnsupported.into())
        }

        TraceCommand::Dashboard => std::io::stdout()
            .write_all(DASHBOARD.as_bytes())
            .into_diagnostic(),
    }
}
