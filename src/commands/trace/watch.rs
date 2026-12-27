//! `comline trace watch`: a running process's calls, as they happen. Redrawn on a
//! terminal, a line for each call anywhere else. The calls go to stdout, what there
//! is to say about them to stderr.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use comline_trace::live::Live;
use console::Term;
use miette::{IntoDiagnostic, Result};

use super::find::{
    catch_interrupts, directory, interrupted, list, open, package, process, running, LOOK_EVERY,
    READ_EVERY,
};
use super::followed::Followed;
use crate::error::CliError;
use crate::trace::view::{self, Process};
use crate::trace::watch::Event;
use crate::ui;

const DRAW_EVERY: Duration = Duration::from_millis(200);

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
        return follow(live, package);
    }
    let mut last = None;
    while let Some(live) = wait_for(&directory, last.as_ref())? {
        last = Some(process(&live));
        follow(live, package.clone())?;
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
fn follow(live: Live, package: Option<PathBuf>) -> Result<()> {
    let was_running = live.is_running();
    let mut followed = Followed::new(live, package);

    // What it did until now. A process that's gone has nothing else to show.
    let before = followed.read();
    let mut screen = None;
    if io::stdout().is_terminal() && !ui::plain() && was_running {
        screen = Some(Screen::open());
    } else {
        let process = &followed.process;
        ui::note(match was_running {
            true => format!("following {process} — press Ctrl-C to stop"),
            false => format!("{process} ended: this is the last it recorded"),
        });
        if !was_running {
            print(&before, &followed)?;
        }
    }

    let mut running = was_running;
    while running && !interrupted() {
        // Asked first, so that the last records are read after it ended.
        running = followed.is_running();
        let events = followed.read();
        match &mut screen {
            Some(screen) => screen.show(&followed)?,
            None => {
                print(&events, &followed)?;
                if let Some(why) = followed.unnamed() {
                    ui::note(why);
                }
            }
        }
        if running {
            sleep(READ_EVERY);
        }
    }
    // The terminal is as it was before.
    drop(screen);

    if let Some(why) = followed.unnamed() {
        ui::note(why);
    }
    let mut out = anstream::stdout().lock();
    for line in followed.totals(running) {
        writeln!(out, "{}", line.shown(None, !ui::plain())).into_diagnostic()?;
    }
    Ok(())
}

fn print(events: &[Event], followed: &Followed) -> Result<()> {
    let header = followed.header();
    let mut out = anstream::stdout().lock();
    for event in events {
        let line = view::event(event, &header).shown(None, !ui::plain());
        writeln!(out, "{line}").into_diagnostic()?;
    }
    out.flush().into_diagnostic()
}

/// The whole terminal, until it's dropped.
struct Screen {
    terminal: Term,
    drawn: Option<Instant>,
}

impl Screen {
    fn open() -> Self {
        let terminal = Term::stdout();
        // Another screen, without a cursor.
        let _ = terminal.write_str("\x1b[?1049h\x1b[?25l");
        Self {
            terminal,
            drawn: None,
        }
    }

    fn show(&mut self, followed: &Followed) -> Result<()> {
        if self.drawn.is_some_and(|drawn| drawn.elapsed() < DRAW_EVERY) {
            return Ok(());
        }
        self.drawn = Some(Instant::now());

        // Each line is written over the last one's, which doesn't flicker.
        let (height, width) = self.terminal.size();
        let styled = console::colors_enabled();
        let lines = followed.now(height.into());
        let lines = lines
            .iter()
            .map(|line| line.shown(Some(width.into()), styled));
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
