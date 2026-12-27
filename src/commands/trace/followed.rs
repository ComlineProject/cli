//! A process that's followed, and how what it does is shown: for the commands that
//! people look at.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use comline_trace::live::Live;
use comline_trace::Header;

use super::find::process;
use crate::trace::names::Names;
use crate::trace::view::{self, Line, Process};
use crate::trace::watch::{open_connections, Event, Watch};
use crate::ui;

/// How many calls to keep for a terminal: more than it has lines.
const KEPT: usize = 300;

pub struct Followed {
    pub process: Process,
    live: Live,
    watch: Watch,

    /// Where names come from.
    package: Option<PathBuf>,

    /// The latest it did.
    latest: VecDeque<Event>,

    /// Whether it was said why calls are shown by their numbers.
    told: bool,
}

impl Followed {
    pub fn new(live: Live, package: Option<PathBuf>) -> Self {
        let names = Rc::new(RefCell::new(Names::new(package.clone())));
        Self {
            process: process(&live),
            watch: Watch::new(live.region(), names),
            live,
            package,
            latest: VecDeque::new(),
            told: false,
        }
    }

    pub fn is_running(&self) -> bool {
        self.live.is_running()
    }

    pub fn header(&self) -> Header<'_> {
        self.live.region().header()
    }

    /// What it did since the last time.
    pub fn read(&mut self) -> Vec<Event> {
        let events = self.watch.read(self.live.region());
        let new = &events[events.len().saturating_sub(KEPT)..];
        self.latest.extend(new.iter().cloned());
        let over = self.latest.len().saturating_sub(KEPT);
        self.latest.drain(..over);
        events
    }

    /// Why calls are shown by their numbers, once, if some are.
    pub fn unnamed(&mut self) -> Option<String> {
        let tell = self.watch.unnamed() && !std::mem::replace(&mut self.told, true);
        tell.then(|| unnamed(self.package.as_deref()))
    }

    /// What it all came to.
    pub fn totals(&self, running: bool) -> Vec<Line> {
        let connections = open_connections(self.live.region());
        let title = view::title(&self.process, running, connections, ui::plain());
        let mut lines = vec![title];
        lines.extend(view::table(self.watch.rows(!running)));
        lines.push(view::footnote());
        lines
    }

    /// What it does now, in `height` lines at most.
    pub fn now(&self, height: usize) -> Vec<Line> {
        let region = self.live.region();
        let mut lines = vec![
            view::title(&self.process, true, open_connections(region), false),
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
        let header = region.header();
        let newest = self.latest.iter().rev().take(left).rev();
        lines.extend(newest.map(|event| view::event(event, &header)));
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
