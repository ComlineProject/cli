//! `comline trace watch`: a running process's calls, as they happen. Redrawn on a
//! terminal, a line for each call anywhere else. The calls go to stdout, what there
//! is to say about them to stderr.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use comline_trace::live::Live;
use console::Term;
use miette::{IntoDiagnostic, Result};

use super::find::{
    catch_interrupts, directory, interrupted, list, open, package, process, running, LOOK_EVERY,
    READ_EVERY,
};
use crate::error::CliError;
use crate::trace::names::Names;
use crate::trace::view::{self, Line, Process};
use crate::trace::watch::{open_connections, Event, Watch};
use crate::ui;

const DRAW_EVERY: Duration = Duration::from_millis(200);

/// How many calls to keep for the terminal: more than it has lines.
const KEPT: usize = 300;

pub fn run(
    work_dir: &Path,
    config: Option<&Path>,
    id: Option<u32>,
    traces: Option<PathBuf>,
) -> Result<()> {
    let directory = directory(traces)?;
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

/// Shows what a process does until it ends, or this is interrupted.
fn follow(live: &Live, package: Option<PathBuf>) -> Result<()> {
    let region = live.region();
    let process = process(live);
    let names = Rc::new(RefCell::new(Names::new(package.clone())));
    let mut watch = Watch::new(region, names);
    let package = package.as_deref();
    let was_running = live.is_running();

    // What it did until now. A process that's gone has nothing else to show.
    let before = watch.read(region);
    let mut shown = match io::stdout().is_terminal() && !ui::plain() && was_running {
        true => Shown::Screen(Screen::open(&before, package)),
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
                    ui::note(unnamed(package));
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
        ui::note(unnamed(package));
    }
    let mut out = anstream::stdout().lock();
    for line in lines {
        writeln!(out, "{}", line.shown(None, !ui::plain())).into_diagnostic()?;
    }
    Ok(())
}

/// Why calls are shown by their numbers.
fn unnamed(package: Option<&Path>) -> String {
    match package {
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
    package: Option<PathBuf>,
    events: VecDeque<Event>,
    drawn: Option<Instant>,
}

impl Screen {
    fn open(before: &[Event], package: Option<&Path>) -> Self {
        let terminal = Term::stdout();
        // Another screen, without a cursor.
        let _ = terminal.write_str("\x1b[?1049h\x1b[?25l");
        let mut screen = Self {
            terminal,
            package: package.map(Path::to_path_buf),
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
            lines.push(Line::note(format!(
                "  {}",
                unnamed(self.package.as_deref())
            )));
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
