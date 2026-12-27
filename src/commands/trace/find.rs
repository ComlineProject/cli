//! Finding the processes that record, and the package their calls are named from.

use std::collections::BTreeMap;
use std::io;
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

/// How often to look for a process, or a trace of one, that isn't there yet.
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

/// The traces of the process `wanted`, together. If it's gone, what it left, each by
/// itself: others can have had the same id, as all that a container starts have.
pub fn open(directory: &Path, wanted: u32) -> Result<Vec<Vec<Live>>> {
    let mut paths = paths(directory)?;
    paths.retain(|path| id(path) == Some(wanted));
    let mut found = Vec::new();
    for path in &paths {
        match Live::open(path) {
            // It can close one between it being listed and opened.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            live => {
                found.push(live.into_diagnostic().wrap_err_with(|| {
                    format!("failed to read the trace in `{}`", path.display())
                })?)
            }
        }
    }
    let (running, left): (Vec<_>, Vec<_>) = found.into_iter().partition(Live::is_running);
    if !running.is_empty() {
        return Ok(vec![in_order(running)]);
    }
    if !left.is_empty() {
        return Ok(in_order(left).into_iter().map(|live| vec![live]).collect());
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

/// In the order they were opened.
fn in_order(mut traces: Vec<Live>) -> Vec<Live> {
    traces.sort_by_key(|live| live.region().header().started_unix);
    traces
}

/// The processes that record now, each with all its traces.
pub fn running(directory: &Path) -> Result<Vec<Vec<Live>>> {
    let mut running: BTreeMap<Option<u32>, Vec<Live>> = BTreeMap::new();
    for path in paths(directory)? {
        // One can end between being listed and being opened.
        let Ok(live) = Live::open(&path) else {
            continue;
        };
        if live.is_running() {
            running.entry(id(&path)).or_default().push(live);
        }
    }
    Ok(running.into_values().map(in_order).collect())
}

/// The traces that the process `wanted` has now.
pub fn of(directory: &Path, wanted: u32) -> Vec<Live> {
    let paths = traces(directory).unwrap_or_default();
    let its = paths.iter().filter(|path| id(path) == Some(wanted));
    let its = its.flat_map(|path| Live::open(path));
    in_order(its.filter(Live::is_running).collect())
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

pub fn list(running: &[Vec<Live>]) -> String {
    let processes = running.iter().flat_map(|traces| traces.first());
    let processes = processes.map(process).map(|process| {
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
