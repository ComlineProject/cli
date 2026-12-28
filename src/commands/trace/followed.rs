//! A process that's followed, and how what it does is shown: for the commands that
//! people look at.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use comline_trace::live::Live;

use super::find::process;
use crate::trace::names::Names;
use crate::trace::view::{self, Line, Process};
use crate::trace::watch::{open_connections, Event, Reader, Watch};
use crate::ui;

/// How many calls to keep for a terminal: more than it has lines.
const KEPT: usize = 300;

pub struct Followed {
    pub process: Process,

    /// All that it has, as far as they were found.
    traces: Vec<Trace>,

    watch: Watch,

    /// Where names come from.
    package: Option<PathBuf>,

    /// The latest it did.
    latest: VecDeque<Event>,

    /// Whether it was said why calls are shown by their numbers.
    told: bool,
}

struct Trace {
    live: Live,
    reader: Reader,

    /// Whether the process closed it, and is done with its connections.
    closed: bool,
}

impl Trace {
    fn connections(&self) -> usize {
        open_connections(self.live.region())
    }
}

impl Followed {
    /// The process whose first trace is `live`.
    pub fn new(live: Live, package: Option<PathBuf>) -> Self {
        let names = Rc::new(RefCell::new(Names::new(package.clone())));
        let mut followed = Self {
            process: process(&live),
            traces: Vec::new(),
            watch: Watch::new(names),
            package,
            latest: VecDeque::new(),
            told: false,
        };
        followed.take(live);
        followed
    }

    /// Follow one more trace of the process, unless it's followed already.
    pub fn take(&mut self, live: Live) {
        // It has no two that started at the same time.
        let started = |live: &Live| {
            let header = live.region().header();
            (header.started, header.started_unix)
        };
        let new = started(&live);
        if self.traces.iter().all(|trace| started(&trace.live) != new) {
            self.traces.push(Trace {
                reader: self.watch.follow(live.region()),
                live,
                closed: false,
            });
        }
    }

    pub fn is_running(&self) -> bool {
        self.traces.iter().any(|trace| trace.live.is_running())
    }

    /// When it began to record: what the times of what it did count from.
    pub fn started(&self) -> u64 {
        self.watch.started()
    }

    /// What it did since the last time.
    pub fn read(&mut self) -> Vec<Event> {
        // Asked first, so that the last there is in one is read.
        for trace in &mut self.traces {
            trace.closed = !trace.live.is_running() && trace.connections() == 0;
        }
        let traces = self.traces.iter_mut();
        let traces = traces.map(|trace| (trace.live.region(), &mut trace.reader));
        let events = self.watch.read(traces);
        self.let_go();

        let new = &events[events.len().saturating_sub(KEPT)..];
        self.latest.extend(new.iter().cloned());
        // A trace that was found just now has some from before.
        self.latest.make_contiguous().sort_by_key(|event| event.at);
        let over = self.latest.len().saturating_sub(KEPT);
        self.latest.drain(..over);
        events
    }

    /// Close what the process closed: their memory is only there for this one now.
    fn let_go(&mut self) {
        if self.traces.iter().all(|trace| trace.closed) {
            return;
        }
        let watch = &mut self.watch;
        self.traces.retain(|trace| {
            if trace.closed {
                watch.close(&trace.reader);
            }
            !trace.closed
        });
    }

    /// How many connections are open.
    fn connections(&self) -> usize {
        self.traces.iter().map(Trace::connections).sum()
    }

    /// Why calls are shown by their numbers, once, if some are.
    pub fn unnamed(&mut self) -> Option<String> {
        let tell = self.watch.unnamed() && !std::mem::replace(&mut self.told, true);
        tell.then(|| unnamed(self.package.as_deref()))
    }

    /// What it all came to.
    pub fn totals(&self, running: bool) -> Vec<Line> {
        let title = view::title(&self.process, running, self.connections(), ui::plain());
        let mut lines = vec![title];
        lines.extend(view::table(self.watch.rows(!running)));
        lines.push(view::footnote());
        lines
    }

    /// What it does now, in `height` lines at most.
    pub fn now(&self, height: usize) -> Vec<Line> {
        let mut lines = vec![
            view::title(&self.process, true, self.connections(), false),
            Line::default(),
        ];
        lines.extend(view::table(self.watch.rows(false)));
        lines.push(view::footnote());
        if self.watch.unnamed() {
            let why = unnamed(self.package.as_deref());
            lines.push(Line::note(format!("  {why}")));
        }
        lines.push(Line::default());

        // The newest calls get the lines that are left, and at least a few.
        let left = height.saturating_sub(lines.len()).max(height / 3);
        lines.truncate(height - left);
        let newest = self.latest.iter().rev().take(left).rev();
        lines.extend(newest.map(|event| view::event(event, self.started())));
        lines
    }
}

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
