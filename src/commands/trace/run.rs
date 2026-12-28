//! `comline trace run`: a command, and what it does on its connections from the
//! first call on.
//!
//! The command's stdout stays its own. All there is to say goes to stderr: drawn
//! below what the command prints on a terminal, a line for each call anywhere else.

mod area;
mod directory;
mod signals;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::mpsc::{sync_channel, Receiver};
use std::thread;
use std::time::Duration;

use comline_trace::live::Live;
use miette::{IntoDiagnostic, Result, WrapErr};

use super::find::{self, process, READ_EVERY};
use super::followed::Followed;
use crate::error::CliError;
use crate::trace::view::{self, Line};
use crate::ui;
use area::Area;
use directory::Directory;

pub fn run(
    work_dir: &Path,
    config: Option<&Path>,
    command: Vec<OsString>,
    traces: Option<PathBuf>,
) -> Result<()> {
    let package = find::package(work_dir, config)?;
    let traces = find::directory(traces)?;
    let mut directory = Directory::create(&traces)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to make a directory in `{}`", traces.display()))?;
    signals::catch();

    let name = command[0].to_string_lossy().into_owned();
    let draws = io::stderr().is_terminal() && !ui::plain();
    let (mut child, view) = match start(&command, directory.path(), draws) {
        Ok(started) => started,
        Err(error) => {
            directory.close(false);
            return Err(CliError::NotStarted {
                command: name,
                error,
            }
            .into());
        }
    };

    let place = directory.path().to_path_buf();
    let mut run = Run::new(view, package, place.clone());
    let status = loop {
        // Asked first, so that the last it did is read after it ended.
        let ended = child.try_wait().into_diagnostic()?;
        let wait = match ended {
            Some(_) => Duration::ZERO,
            None => READ_EVERY,
        };
        match ended {
            Some(_) => run.take_rest(),
            None => {
                signals::pass_on(&child);
                run.take_output();
            }
        }
        run.follow(directory.arrived(wait));
        if let Some(status) = ended {
            break status;
        }
        run.draw();
    };
    let shown = run.end();

    let stopped = signals::asked();
    let used = directory.used;
    // Who stops a program knows why it ended. A crash is worth looking into.
    for left in directory.close(!status.success() && !stopped) {
        let watch = watch(left.process.id, &place);
        ui::note(match left.running {
            true => format!("{} still runs: `{watch}` follows it", left.process),
            false => format!(
                "{} ended without closing its trace: `{watch}` shows the last it recorded",
                left.process
            ),
        });
    }
    if !shown {
        ui::note(match used {
            true => "a trace was made, but it was gone or couldn't be read here",
            false => {
                "nothing recorded its connections: a debug build does by itself, and a release \
                 build with the observer `FromEnv`, see `comline trace --help`"
            }
        });
    }
    ended(&name, status, stopped)
}

/// What this ends with: the same as the command.
fn ended(name: &str, status: ExitStatus, stopped: bool) -> Result<()> {
    if status.success() {
        return Ok(());
    }
    // As shells have it.
    let code = status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    if status.code().is_none() && !stopped {
        ui::note(format!("`{name}` was killed ({status})"));
    }
    Err(CliError::Exit(code).into())
}

/// The command that shows a process of this run.
fn watch(process: u32, directory: &Path) -> String {
    let directory = directory.display();
    format!("comline trace watch {process} --directory {directory}")
}

/// Starts `command`, to record in `traces`. What it prints on the terminal goes
/// through here when that's `drawn` on. Otherwise it has this process's own.
fn start(command: &[OsString], traces: &Path, drawn: bool) -> io::Result<(Child, View)> {
    let mut started = Command::new(&command[0]);
    started.args(&command[1..]).env("COMLINE_TRACE", traces);
    if !drawn {
        return Ok((started.spawn()?, View::Lines));
    }

    // One pipe for both, which keeps them in order.
    let (output, input) = io::pipe()?;
    if io::stdout().is_terminal() {
        started.stdout(input.try_clone()?);
    }
    started.stderr(input);
    let child = started.spawn()?;
    // With this process's own ends of the pipe: it's closed once the command's are.
    drop(started);
    Ok((child, View::Area(Area::open(pieces(output)))))
}

/// What comes `from` a pipe. Whoever writes to it waits when it isn't taken.
fn pieces(mut from: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (send, receive) = sync_channel(64);
    thread::spawn(move || {
        let mut buffer = [0; 8192];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => return,
                Ok(read) => {
                    if send.send(buffer[..read].to_vec()).is_err() {
                        return;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    });
    receive
}

enum View {
    /// A line for each call, as it comes.
    Lines,

    Area(Area),
}

impl View {
    fn print(&mut self, lines: &[Line]) {
        match self {
            Self::Lines => {
                let mut err = anstream::stderr().lock();
                for line in lines {
                    // The command goes on, even if nobody reads this.
                    let _ = writeln!(err, "{}", line.shown(None, !ui::plain()));
                }
            }
            Self::Area(area) => lines.iter().for_each(|line| area.print(line)),
        }
    }

    fn say(&mut self, what: String) {
        match self {
            Self::Lines => ui::note(what),
            Self::Area(area) if !ui::quiet() => area.print(&Line::note(what)),
            Self::Area(_) => {}
        }
    }
}

/// Whether the process that has `traces` runs.
fn is_running(traces: &[Live]) -> bool {
    traces.iter().any(Live::is_running)
}

/// Whether `traces` are the process `id`'s.
fn is_of(traces: &[Live], id: u32) -> bool {
    let first = traces.first();
    first.is_some_and(|live| live.region().header().process == id)
}

/// The processes of a run, one of which is shown at a time.
struct Run {
    view: View,
    package: Option<PathBuf>,
    directory: PathBuf,

    shown: Option<Followed>,

    /// Those to show next, each with its traces.
    next: VecDeque<Vec<Live>>,

    /// Those that recorded while another one was shown.
    others: Vec<Vec<Live>>,

    /// Whether there was any to show.
    any: bool,
}

impl Run {
    fn new(view: View, package: Option<PathBuf>, directory: PathBuf) -> Self {
        Self {
            view,
            package,
            directory,
            shown: None,
            next: VecDeque::new(),
            others: Vec::new(),
            any: false,
        }
    }

    /// Show what the process did since the last time. When it ended, the next one's.
    fn follow(&mut self, arrived: Vec<Live>) {
        for live in arrived {
            self.any = true;
            let process = process(&live);
            // One more of a process that's there already.
            let shown = self.shown.as_mut();
            if let Some(shown) = shown.filter(|shown| shown.process.id == process.id) {
                shown.take(live);
                continue;
            }
            let mut there = self.next.iter_mut().chain(&mut self.others);
            if let Some(traces) = there.find(|traces| is_of(traces, process.id)) {
                traces.push(live);
                continue;
            }

            let shown = self.shown.as_ref().is_some_and(Followed::is_running);
            if !shown && !self.next.iter().any(|traces| is_running(traces)) {
                self.next.push_back(vec![live]);
                continue;
            }
            let watch = watch(process.id, &self.directory);
            self.view
                .say(format!("{process} records too: `{watch}` shows it"));
            self.others.push(vec![live]);
        }

        loop {
            if let Some(mut followed) = self.shown.take() {
                // Asked first, so that the last records are read after it ended.
                let running = followed.is_running();
                self.tell(&mut followed);
                if running {
                    self.shown = Some(followed);
                    return;
                }
                self.totals(&mut followed, false);
            }

            let mut traces = self.pick().into_iter().flatten();
            let Some(first) = traces.next() else {
                return;
            };
            let mut followed = Followed::new(first, self.package.clone());
            traces.for_each(|live| followed.take(live));
            if matches!(self.view, View::Lines) {
                self.view.say(format!("following {}", followed.process));
            }
            self.shown = Some(followed);
        }
    }

    fn pick(&mut self) -> Option<Vec<Live>> {
        self.next.pop_front().or_else(|| {
            let running = self.others.iter().position(|traces| is_running(traces))?;
            Some(self.others.remove(running))
        })
    }

    fn tell(&mut self, followed: &mut Followed) {
        let events = followed.read();
        // Drawn, they're in the area.
        if matches!(self.view, View::Lines) {
            let lines = events.iter();
            let lines = lines.map(|event| view::event(event, followed.started()));
            self.view.print(&lines.collect::<Vec<_>>());
            if let Some(why) = followed.unnamed() {
                self.view.say(why);
            }
        }
    }

    fn totals(&mut self, followed: &mut Followed, running: bool) {
        if let Some(why) = followed.unnamed() {
            self.view.say(why);
        }
        if matches!(self.view, View::Area(_)) {
            self.view.print(&[Line::default()]);
        }
        self.view.print(&followed.totals(running));
    }

    fn draw(&mut self) {
        let View::Area(area) = &mut self.view else {
            return;
        };
        let shown = self.shown.as_ref();
        area.draw(|height| {
            let mut lines = vec![Line::default()];
            match shown {
                // The other half is for what the command prints.
                Some(followed) => lines.extend(followed.now(height / 2)),
                None => lines.push(Line::note("  no process records its connections now")),
            }
            lines
        });
    }

    /// Take what the command printed, before what's told of its processes.
    fn take_output(&mut self) {
        if let View::Area(area) = &mut self.view {
            area.take_output();
        }
    }

    /// The command ended: take all that it printed.
    fn take_rest(&mut self) {
        if let View::Area(area) = &mut self.view {
            area.take_rest();
        }
    }

    /// Print what's left. Whether any process was shown.
    fn end(mut self) -> bool {
        if let Some(mut followed) = self.shown.take() {
            self.totals(&mut followed, true);
        }
        if let View::Area(area) = self.view {
            area.close();
        }
        self.any
    }
}
