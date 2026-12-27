//! Finding the processes that record, and the package their calls are named from.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use comline_trace::live::{traces, Live};
use miette::{IntoDiagnostic, Result, WrapErr};

use crate::commands::locate;
use crate::error::CliError;
use crate::trace::view::Process;

/// How long to leave between two looks at the records. A default ring holds far
/// more than a busy process writes in this time.
pub const READ_EVERY: Duration = Duration::from_millis(10);

/// How often to look for a process that isn't there yet.
pub const LOOK_EVERY: Duration = Duration::from_millis(200);

/// The package to take names from: `config`'s or the nearest. Without one,
/// calls have only their numbers.
pub fn package(work_dir: &Path, config: Option<&Path>) -> Result<Option<PathBuf>> {
    match locate(work_dir, config) {
        Ok(located) => Ok(Some(located.package)),
        Err(error)
            if matches!(
                error.downcast_ref::<CliError>(),
                Some(CliError::NothingFound(_))
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Where to look for traces: `given`, or where processes put them unless they're
/// told otherwise.
pub fn directory(given: Option<PathBuf>) -> Result<PathBuf> {
    let directory = given.or_else(comline_trace::live::directory);
    Ok(directory.ok_or(CliError::NoRuntimeDirectory)?)
}

/// The id of the process that a trace is of, by its file's name: `4242`, or
/// `4242-1` where that was taken.
fn id(path: &Path) -> Option<u32> {
    let name = path.file_stem()?.to_str()?;
    name.split('-').next()?.parse().ok()
}

pub fn paths(directory: &Path) -> Result<Vec<PathBuf>> {
    traces(directory)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to look for traces in `{}`", directory.display()))
}

/// The trace of the process `wanted`. If it's gone, what it left.
pub fn open(directory: &Path, wanted: u32) -> Result<Live> {
    let mut paths = paths(directory)?;
    paths.retain(|path| id(path) == Some(wanted));
    let mut found = None;
    for path in &paths {
        let live = Live::open(path)
            .into_diagnostic()
            .wrap_err_with(|| format!("failed to read the trace in `{}`", path.display()))?;
        // One that was killed can have had the same id.
        if live.is_running() {
            return Ok(live);
        }
        found = Some(live);
    }
    if let Some(live) = found {
        return Ok(live);
    }

    let running = running(directory)?;
    let others = match running.is_empty() {
        true => "none on this machine has one now. A process has to record its connections: \
                 see `comline trace --help`"
            .to_string(),
        false => format!("these do: {}", list(&running)),
    };
    Err(CliError::NoTrace {
        process: wanted,
        others,
    }
    .into())
}

/// The processes that record now, with the first trace of each.
pub fn running(directory: &Path) -> Result<Vec<Live>> {
    let mut paths = paths(directory)?;
    paths.sort_by_key(|path| id(path));
    let mut running: Vec<Live> = Vec::new();
    let mut last = None;
    for path in &paths {
        if last.is_some() && last == id(path) {
            continue;
        }
        // One can end between being listed and being opened.
        let Ok(live) = Live::open(path) else {
            continue;
        };
        if live.is_running() {
            running.push(live);
            last = id(path);
        }
    }
    Ok(running)
}

/// Which process a trace is of, by the name its program gives itself. A trace from
/// before they had one goes by what the process runs.
pub fn process(live: &Live) -> Process {
    let header = live.region().header();
    let id = header.process;
    // It's any text, and is shown on terminals.
    let name = header
        .program
        .map(|name| name.replace(char::is_control, "?"));
    // Its id is another's once it's gone.
    let runs = || live.is_running().then(|| executable(id)).flatten();
    Process {
        id,
        name: name.or_else(runs),
    }
}

/// The file name of what the process `id` runs.
fn executable(id: u32) -> Option<String> {
    let path = std::fs::read_link(format!("/proc/{id}/exe")).ok()?;
    let name = path.file_name()?.to_string_lossy();
    // What the system adds once the program was built again.
    let name = name.strip_suffix(" (deleted)").unwrap_or(&name);
    Some(name.to_string())
}

pub fn list(running: &[Live]) -> String {
    let processes = running.iter().map(process).map(|process| {
        let name = process.name.unwrap_or_default();
        format!("{} {name}", process.id).trim_end().to_string()
    });
    processes.collect::<Vec<_>>().join(", ")
}

// ---------- stopping ----------

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

/// Makes Ctrl-C, and being asked to stop, end the watching: the terminal is put
/// back, and the totals are shown.
pub fn catch_interrupts() {
    let handler = interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: all the handler does is store to an atomic.
        unsafe { libc::signal(signal, handler) };
    }
}
