//! `comline trace watch` — a running process's calls, as they happen.
//!
//! What it reads, and how, is in [`crate::trace`]. Here a process is found, and
//! what it does is shown until it ends: redrawn on a terminal, a line for each call
//! anywhere else. The calls go to stdout, what there is to say about them to
//! stderr.

use std::path::Path;

use miette::Result;

#[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
pub fn watch(_: &Path, _: Option<&Path>, _: Option<u32>) -> Result<()> {
    Err(crate::error::CliError::TraceUnsupported.into())
}

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub fn watch(work_dir: &Path, config: Option<&Path>, process: Option<u32>) -> Result<()> {
    live::watch(work_dir, config, process)
}

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod live {
    use std::collections::VecDeque;
    use std::io::{self, IsTerminal, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use comline_trace::live::{directory, traces, Live};
    use console::Term;
    use miette::{IntoDiagnostic, Result, WrapErr};

    use crate::commands::locate;
    use crate::error::CliError;
    use crate::trace::names::Names;
    use crate::trace::view::{self, Line, Process};
    use crate::trace::watch::{open_connections, Event, Watch};
    use crate::ui;

    /// How long to leave between two looks at the records. A default ring holds far
    /// more than a busy process writes in this time.
    const READ_EVERY: Duration = Duration::from_millis(10);

    const DRAW_EVERY: Duration = Duration::from_millis(200);

    /// How often to look for a process that isn't there yet.
    const LOOK_EVERY: Duration = Duration::from_millis(200);

    /// How many calls to keep for the terminal: more than it has lines.
    const KEPT: usize = 300;

    pub fn watch(work_dir: &Path, config: Option<&Path>, id: Option<u32>) -> Result<()> {
        let directory = directory().ok_or(CliError::NoRuntimeDirectory)?;
        let package = package(work_dir, config)?;
        catch_interrupts();

        if let Some(id) = id {
            let live = open(&directory, id)?;
            return follow(&live, package);
        }
        let mut last = None;
        while let Some(live) = wait_for(&directory, last.as_ref())? {
            last = Some(process(&live));
            follow(&live, package.clone())?;
        }
        Ok(())
    }

    /// The package to take names from: `config`'s or the nearest. Without one,
    /// calls have only their numbers.
    fn package(work_dir: &Path, config: Option<&Path>) -> Result<Option<PathBuf>> {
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

    // ---------- finding a process ----------

    /// The id of the process that a trace is of, by its file's name: `4242`, or
    /// `4242-1` where that was taken.
    fn id(path: &Path) -> Option<u32> {
        let name = path.file_stem()?.to_str()?;
        name.split('-').next()?.parse().ok()
    }

    fn paths(directory: &Path) -> Result<Vec<PathBuf>> {
        traces(directory)
            .into_diagnostic()
            .wrap_err_with(|| format!("failed to look for traces in `{}`", directory.display()))
    }

    /// The trace of the process `wanted`. If it's gone, what it left.
    fn open(directory: &Path, wanted: u32) -> Result<Live> {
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
    fn running(directory: &Path) -> Result<Vec<Live>> {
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

    /// The one process that records, once there's one: the program `last` was, if
    /// it's given. `None` when interrupted.
    fn wait_for(directory: &Path, last: Option<&Process>) -> Result<Option<Live>> {
        let mut told = false;
        while !interrupted() {
            let mut running = running(directory)?;
            if let Some(Process {
                name: Some(name), ..
            }) = last
            {
                running.retain(|live| process(live).name.as_ref() == Some(name));
            }
            if running.len() > 1 {
                let processes = list(&running);
                return Err(CliError::SeveralTraces { processes }.into());
            }
            if let Some(live) = running.pop() {
                return Ok(Some(live));
            }

            if !std::mem::replace(&mut told, true) {
                let what = match last.and_then(|last| last.name.as_deref()) {
                    Some(name) => format!("{name} to start again"),
                    None => "a process that records its connections".to_string(),
                };
                ui::note(format!("waiting for {what} — press Ctrl-C to stop"));
            }
            sleep(LOOK_EVERY);
        }
        Ok(None)
    }

    fn process(live: &Live) -> Process {
        let id = live.region().header().process;
        // Its id is another's once it's gone.
        let program = live.is_running().then(|| program(id)).flatten();
        Process { id, name: program }
    }

    /// The name of the program that the process `id` runs.
    fn program(id: u32) -> Option<String> {
        let path = std::fs::read_link(format!("/proc/{id}/exe")).ok()?;
        let name = path.file_name()?.to_string_lossy();
        // What the system adds once the program was built again.
        let name = name.strip_suffix(" (deleted)").unwrap_or(&name);
        Some(name.to_string())
    }

    fn list(running: &[Live]) -> String {
        let processes = running.iter().map(process).map(|process| {
            let name = process.name.unwrap_or_default();
            format!("{} {name}", process.id).trim_end().to_string()
        });
        processes.collect::<Vec<_>>().join(", ")
    }

    // ---------- following it ----------

    /// Shows what a process does until it ends, or this is interrupted.
    fn follow(live: &Live, package: Option<PathBuf>) -> Result<()> {
        let region = live.region();
        let process = process(live);
        let mut watch = Watch::new(region, Names::new(package));
        let was_running = live.is_running();

        // What it did until now. A process that's gone has nothing else to show.
        let before = watch.read(region);
        let mut shown = match io::stdout().is_terminal() && !ui::plain() && was_running {
            true => Shown::Screen(Screen::open(&before)),
            false => {
                ui::note(match was_running {
                    true => format!("following {process} — press Ctrl-C to stop"),
                    false => format!("{process} ended: this is the last it recorded"),
                });
                if !was_running {
                    print(&before, live)?;
                }
                Shown::Lines
            }
        };

        let mut told = false;
        let mut running = was_running;
        while running && !interrupted() {
            // Asked first, so that the last records are read after it ended.
            running = live.is_running();
            let events = watch.read(region);
            match &mut shown {
                Shown::Lines => {
                    print(&events, live)?;
                    if watch.unnamed() && !std::mem::replace(&mut told, true) {
                        ui::note(unnamed(&watch));
                    }
                }
                Shown::Screen(screen) => screen.show(&events, &watch, live, &process)?,
            }
            if running {
                sleep(READ_EVERY);
            }
        }
        // The terminal is as it was before.
        drop(shown);

        let mut lines = vec![view::title(
            &process,
            running,
            open_connections(region),
            ui::plain(),
        )];
        lines.extend(view::table(watch.rows(!running)));
        lines.push(view::footnote());
        if watch.unnamed() && !told {
            ui::note(unnamed(&watch));
        }
        let mut out = anstream::stdout().lock();
        for line in lines {
            writeln!(out, "{}", line.shown(None, !ui::plain())).into_diagnostic()?;
        }
        Ok(())
    }

    /// Why calls are shown by their numbers.
    fn unnamed(watch: &Watch) -> String {
        match watch.names().package() {
            None => "calls are shown by their numbers: run this in their package's directory, or \
                     pass `--path <dir>`, to see their names"
                .to_string(),
            Some(package) => format!(
                "some calls are shown by their numbers: no version of the package in `{}` has \
                 the schemas they were built with",
                ui::from_here(package)
            ),
        }
    }

    fn print(events: &[Event], live: &Live) -> Result<()> {
        let header = live.region().header();
        let mut out = anstream::stdout().lock();
        for event in events {
            let line = view::event(event, &header).shown(None, !ui::plain());
            writeln!(out, "{line}").into_diagnostic()?;
        }
        out.flush().into_diagnostic()
    }

    enum Shown {
        /// A line for each event, as it comes.
        Lines,

        Screen(Screen),
    }

    /// The whole terminal, until it's dropped.
    struct Screen {
        terminal: Term,
        events: VecDeque<Event>,
        drawn: Option<Instant>,
    }

    impl Screen {
        fn open(before: &[Event]) -> Self {
            let terminal = Term::stdout();
            // Another screen, without a cursor.
            let _ = terminal.write_str("\x1b[?1049h\x1b[?25l");
            let mut screen = Self {
                terminal,
                events: VecDeque::new(),
                drawn: None,
            };
            screen.keep(before);
            screen
        }

        fn keep(&mut self, events: &[Event]) {
            let new = &events[events.len().saturating_sub(KEPT)..];
            self.events.extend(new.iter().cloned());
            let over = self.events.len().saturating_sub(KEPT);
            self.events.drain(..over);
        }

        fn show(
            &mut self,
            events: &[Event],
            watch: &Watch,
            live: &Live,
            process: &Process,
        ) -> Result<()> {
            self.keep(events);
            if self.drawn.is_some_and(|drawn| drawn.elapsed() < DRAW_EVERY) {
                return Ok(());
            }
            self.drawn = Some(Instant::now());

            let region = live.region();
            let mut lines = vec![
                view::title(process, true, open_connections(region), false),
                Line::default(),
            ];
            lines.extend(view::table(watch.rows(false)));
            lines.push(view::footnote());
            if watch.unnamed() {
                lines.push(Line::note(format!("  {}", unnamed(watch))));
            }
            lines.push(Line::default());

            // The newest calls get the lines that are left, and at least a few.
            let (height, width) = self.terminal.size();
            let (height, width) = (usize::from(height), usize::from(width));
            let left = height.saturating_sub(lines.len()).max(height / 3);
            lines.truncate(height - left);
            let header = region.header();
            let newest = self.events.iter().rev().take(left).rev();
            lines.extend(newest.map(|event| view::event(event, &header)));

            // Each line is written over the last one's, which doesn't flicker.
            let styled = console::colors_enabled();
            let lines = lines.iter().map(|line| line.shown(Some(width), styled));
            let lines = lines.collect::<Vec<_>>().join("\x1b[K\r\n");
            let all = format!("\x1b[H{lines}\x1b[K\x1b[J");
            self.terminal.write_str(&all).into_diagnostic()
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            let _ = self.terminal.write_str("\x1b[?25h\x1b[?1049l");
        }
    }

    // ---------- stopping ----------

    static INTERRUPTED: AtomicBool = AtomicBool::new(false);

    fn interrupted() -> bool {
        INTERRUPTED.load(Ordering::Relaxed)
    }

    extern "C" fn interrupt(_: libc::c_int) {
        INTERRUPTED.store(true, Ordering::Relaxed);
    }

    /// Makes Ctrl-C, and being asked to stop, end the watching: the terminal is put
    /// back, and the totals are shown.
    fn catch_interrupts() {
        let handler = interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: all the handler does is store to an atomic.
            unsafe { libc::signal(signal, handler) };
        }
    }
}
