//! How a process's calls are written out: a table of what they add up to, and a line
//! for each.

use std::time::Duration;

use anstyle::{AnsiColor, Color, Style};

use crate::release::shown_size;
use crate::trace::latency::SECONDS;
use crate::trace::watch::{Call, Event, EventKind, Outcome, Row, Side};

const BOLD: Style = Style::new().bold();
const DIM: Style = Style::new().dimmed();
const RED: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Red)));
const YELLOW: Style = Style::new().fg_color(Some(Color::Ansi(AnsiColor::Yellow)));

/// The columns a call's name gets at least, and at most.
const NAME: (usize, usize) = (16, 40);

/// A line of text in parts, so that it can be cut before it's styled.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line(Vec<(Style, String)>);

impl Line {
    fn new(style: Style, text: impl Into<String>) -> Self {
        Self::default().then(style, text)
    }

    /// What there is to say beside the numbers.
    pub fn note(text: impl Into<String>) -> Self {
        Self::new(YELLOW, text)
    }

    fn plain(text: impl Into<String>) -> Self {
        Self::new(Style::new(), text)
    }

    fn then(mut self, style: Style, text: impl Into<String>) -> Self {
        // Some of it comes from another process, and mustn't steer the terminal.
        let text: String = text.into();
        let text = text.replace(char::is_control, " ");
        self.0.push((style, text));
        self
    }

    /// The line, cut to `width` columns if there is such, in color if it's wanted.
    pub fn shown(&self, width: Option<usize>, styled: bool) -> String {
        let mut left = width.unwrap_or(usize::MAX);
        let mut shown = String::new();
        for (style, text) in &self.0 {
            let text: String = text.chars().take(left).collect();
            left -= text.chars().count();
            match styled {
                true => shown += &format!("{style}{text}{style:#}"),
                false => shown += &text,
            }
        }
        match styled {
            true => shown,
            false => shown.trim_end().to_string(),
        }
    }
}

/// The process that's followed.
#[derive(Debug, Clone)]
pub struct Process {
    pub id: u32,

    /// Its program's. `None` when the trace doesn't say and the process is gone.
    pub name: Option<String>,
}

impl std::fmt::Display for Process {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{name} (process {})", self.id),
            None => write!(f, "process {}", self.id),
        }
    }
}

/// `shop-server · process 4242 · running · 3 connections`.
pub fn title(process: &Process, running: bool, connections: usize, plain: bool) -> Line {
    let dot = if plain { " - " } else { " · " };
    let mut line = Line::default();
    if let Some(name) = &process.name {
        line = line.then(BOLD, name).then(DIM, dot);
    }
    line = line.then(Style::new(), format!("process {}", process.id));
    line = line.then(DIM, dot);
    line = line.then(Style::new(), if running { "running" } else { "ended" });
    let connections = match connections {
        1 => "1 connection".to_string(),
        n => format!("{n} connections"),
    };
    line.then(DIM, dot).then(Style::new(), connections)
}

/// What each call adds up to, busiest first.
pub fn table(mut rows: Vec<Row>) -> Vec<Line> {
    rows.sort_by(|a, b| b.recent.per_second.total_cmp(&a.recent.per_second));
    let longest = rows.iter().map(|row| row.name.to_string().chars().count());
    let longest = longest.max();
    let wide = longest.unwrap_or(0).clamp(NAME.0, NAME.1);

    let heading = format!(
        "  {:<wide$}  {:<6}  {:>9}  {:>7}  {:>7}  {:>6}  {:>6}",
        "CALL", "", "RATE", "p50", "p99", "ERRORS", "FAILED"
    );
    let mut lines = vec![Line::new(DIM, heading)];
    for row in &rows {
        let took = |took: Option<Duration>| took.map_or("-".to_string(), shown_time);
        let numbers = format!(
            "  {:<wide$}  {:<6}  {:>9}  {:>7}  {:>7}",
            cut(&row.name.to_string(), wide),
            shown_side(row.side),
            shown_rate(row.recent.per_second),
            took(row.recent.p50),
            took(row.recent.p99),
        );
        let count = |count: u64, style: Style| match count {
            0 => (DIM, format!("  {count:>6}")),
            _ => (style, format!("  {count:>6}")),
        };
        let (declared, failed) = (count(row.declared, YELLOW), count(row.failed, RED));
        let line = Line::plain(numbers).then(declared.0, declared.1);
        lines.push(line.then(failed.0, failed.1));
    }
    lines
}

/// What the table's numbers are over.
pub fn footnote() -> Line {
    let over = format!("  rates and times are of the last {SECONDS} seconds");
    Line::new(DIM, over)
}

/// `12:04:31.207  #3  served  Orders.find  request 42  94 us  ok`. Its time counts from
/// `started`, in nanoseconds since 1970.
pub fn event(event: &Event, started: u64) -> Line {
    let connection = event
        .connection
        .map_or(String::new(), |id| format!("#{id}"));
    let line = Line::new(DIM, format!("  {}  ", shown_clock(event.at, started)));
    let line = line.then(Style::new(), format!("{connection:<4}  "));
    match &event.kind {
        EventKind::Call(call) => shown_call(line, call),
        EventKind::Trouble(what) => line.then(RED, what),
        EventKind::Ended => line.then(DIM, "connection ended"),
        EventKind::Missed { bytes } => {
            let what = format!(
                "missed {} of records: the process writes faster than they're read here",
                shown_size(*bytes)
            );
            line.then(YELLOW, what)
        }
        EventKind::Unreadable => line.then(
            RED,
            "some of the trace can't be read: another comline may know its format",
        ),
    }
}

fn shown_call(line: Line, call: &Call) -> Line {
    let request = call
        .request
        .map_or(String::new(), |id| format!("request {id}"));
    let took = call.took.map_or(String::new(), shown_time);
    let line = line.then(DIM, format!("{:<6}  ", shown_side(call.side)));
    let line = line.then(
        Style::new(),
        format!("{:<1$}  ", call.name.to_string(), NAME.0),
    );
    let line = line.then(DIM, format!("{request:<11}  "));
    let line = line.then(Style::new(), format!("{took:>7}  "));
    match &call.outcome {
        Outcome::Ok => line.then(Style::new(), "ok"),
        Outcome::OneWay => line.then(Style::new(), "one-way"),
        Outcome::Declared(error) => line.then(YELLOW, error),
        Outcome::Failed(why) => line.then(RED, why),
    }
}

fn shown_side(side: Side) -> &'static str {
    match side {
        Side::Sent => "sent",
        Side::Served => "served",
    }
}

/// `text` in at most `columns`, saying where it was cut.
fn cut(text: &str, columns: usize) -> String {
    match text.chars().count() <= columns {
        true => text.to_string(),
        false => text.chars().take(columns - 2).chain("..".chars()).collect(),
    }
}

/// `820 ns`, `94 us`, `2.1 ms`, `12 s`.
fn shown_time(took: Duration) -> String {
    let nanos = took.as_nanos() as f64;
    let (value, unit) = match nanos {
        n if n < 999.5 => return format!("{n} ns"),
        n if n < 999.5e3 => (n / 1e3, "us"),
        n if n < 999.5e6 => (n / 1e6, "ms"),
        n => (n / 1e9, "s"),
    };
    match value < 9.95 {
        true => format!("{value:.1} {unit}"),
        false => format!("{value:.0} {unit}"),
    }
}

/// `0.4 /s`, `120 /s`.
fn shown_rate(per_second: f64) -> String {
    match per_second {
        0.0 => "-".to_string(),
        n if n < 9.95 => format!("{n:.1} /s"),
        n => format!("{n:.0} /s"),
    }
}

/// The time of day here, or how long the trace had been going when its process
/// didn't know the time.
fn shown_clock(at: i64, started: u64) -> String {
    let started = i64::try_from(started).unwrap_or(0);
    let unix = started.saturating_add(at);
    let millis = unix.rem_euclid(1_000_000_000) / 1_000_000;
    let local = (started > 0).then(|| local_time(unix.div_euclid(1_000_000_000)));
    match local.flatten() {
        Some((hour, minute, second)) => format!("{hour:02}:{minute:02}:{second:02}.{millis:03}"),
        None => format!("{:+12.3}", at as f64 / 1e9),
    }
}

/// The hour, minute and second here, `unix` seconds after 1970 began (UTC).
fn local_time(unix: i64) -> Option<(i32, i32, i32)> {
    let unix: libc::time_t = unix;
    let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: both point to what they should, and `localtime_r` fills `time` in when
    // it doesn't return null.
    let time = unsafe {
        if libc::localtime_r(&unix, time.as_mut_ptr()).is_null() {
            return None;
        }
        time.assume_init()
    };
    Some((time.tm_hour, time.tm_min, time.tm_sec))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::trace::latency::Recent;
    use crate::trace::watch::Name;

    #[test]
    fn times_and_rates_are_short() {
        let shown = |nanos| shown_time(Duration::from_nanos(nanos));
        assert_eq!(shown(820), "820 ns");
        assert_eq!(shown(1_000), "1.0 us");
        assert_eq!(shown(94_100), "94 us");
        assert_eq!(shown(999_800), "1.0 ms");
        assert_eq!(shown(2_140_000), "2.1 ms");
        assert_eq!(shown(12_000_000_000), "12 s");

        assert_eq!(shown_rate(0.0), "-");
        assert_eq!(shown_rate(0.4), "0.4 /s");
        assert_eq!(shown_rate(119.7), "120 /s");
    }

    #[test]
    fn the_busiest_call_is_first() {
        let row = |function: &str, per_second, failed| Row {
            side: Side::Served,
            name: Rc::new(Name::Known {
                protocol: "Orders".into(),
                function: function.into(),
            }),
            recent: Recent {
                per_second,
                p50: Some(Duration::from_micros(90)),
                p99: None,
            },
            declared: 0,
            failed,
        };
        let lines = table(vec![row("find", 48.0, 2), row("place", 120.0, 0)]);
        let lines: Vec<String> = lines.iter().map(|line| line.shown(None, false)).collect();
        assert_eq!(
            lines,
            [
                "  CALL                           RATE      p50      p99  ERRORS  FAILED",
                "  Orders.place      served     120 /s    90 us        -       0       0",
                "  Orders.find       served      48 /s    90 us        -       0       2",
            ]
        );
    }

    #[test]
    fn a_line_is_cut_and_cant_steer_the_terminal() {
        let line = Line::plain("a\x1b[2Jb").then(RED, "\ncd");
        assert_eq!(line.shown(None, false), "a [2Jb cd");
        assert_eq!(line.shown(Some(8), false), "a [2Jb c");
        assert_eq!(
            line.shown(Some(8), true),
            format!("a [2Jb{RED} c{RED:#}"),
            "nothing of a style is cut"
        );
    }
}
