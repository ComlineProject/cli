//! The last lines of the terminal, drawn over and over, with everything else
//! scrolling by above them.

use std::io::{self, Write};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use console::Term;

use crate::trace::view::Line;

/// How often to draw when the command prints nothing.
const DRAW_EVERY: Duration = Duration::from_millis(200);

/// How often when it does.
const PRINT_EVERY: Duration = Duration::from_millis(50);

/// How much of the command's output to take at a time, in the pieces it's read in.
const TAKEN: usize = 64;

/// How long to wait for the rest of the output once the command ended, and how long
/// nothing may come. What it left running can keep the output open.
const REST: Duration = Duration::from_secs(1);
const SILENCE: Duration = Duration::from_millis(100);

pub struct Area {
    terminal: Term,

    /// What the command prints, as it comes.
    output: Receiver<Vec<u8>>,

    above: Above,

    /// The lines that are drawn now, by how many columns each has.
    lines: Vec<usize>,

    drawn: Option<Instant>,
}

/// What goes above the area the next time it's drawn.
#[derive(Default)]
struct Above {
    lines: Vec<u8>,

    /// The command's last line, while it isn't one yet: a question, say.
    unfinished: Vec<u8>,
}

impl Area {
    pub fn open(output: Receiver<Vec<u8>>) -> Self {
        write(b"\x1b[?25l");
        Self {
            terminal: Term::stderr(),
            output,
            above: Above::default(),
            lines: Vec::new(),
            drawn: None,
        }
    }

    /// Print `line` above.
    pub fn print(&mut self, line: &Line) {
        let line = line.shown(None, console::colors_enabled_stderr());
        self.above.lines.extend(line.as_bytes());
        self.above.lines.push(b'\n');
    }

    /// Take what the command printed.
    pub fn take_output(&mut self) {
        for bytes in self.output.try_iter().take(TAKEN) {
            self.above.add(&bytes);
        }
    }

    /// Take the rest of what it printed, once it ended.
    pub fn take_rest(&mut self) {
        let until = Instant::now() + REST;
        while Instant::now() < until {
            match self.output.recv_timeout(SILENCE) {
                Ok(bytes) => self.above.add(&bytes),
                Err(_) => return,
            }
        }
    }

    /// Draw what `lines` makes of the terminal's height, if it's time to.
    pub fn draw(&mut self, lines: impl FnOnce(usize) -> Vec<Line>) {
        let every = match self.above.lines.is_empty() {
            true => DRAW_EVERY,
            false => PRINT_EVERY,
        };
        if self.drawn.is_some_and(|drawn| drawn.elapsed() < every) {
            return;
        }
        self.drawn = Some(Instant::now());
        let (height, width) = self.terminal.size();
        self.redraw(&lines(height.into()), width.into());
    }

    /// Print what's left, and nothing below it.
    pub fn close(mut self) {
        self.above.end_line();
        let (_, width) = self.terminal.size();
        self.redraw(&[], width.into());
    }

    fn redraw(&mut self, lines: &[Line], width: usize) {
        // Shown at once, by the terminals that know how: nothing flickers.
        let mut all = b"\x1b[?2026h".to_vec();
        // Row by row: some terminals keep what's on a screen that's cleared at once.
        all.extend(b"\r\x1b[2K");
        for _ in 0..rows(&self.lines, width) {
            all.extend(b"\x1b[1A\x1b[2K");
        }

        let above = std::mem::take(&mut self.above.lines);
        all.extend(&above);
        if above.contains(&0x1b) {
            // Whatever style it left on isn't the area's.
            all.extend(b"\x1b[0m");
        }

        let styled = console::colors_enabled_stderr();
        let unfinished = self.above.unfinished(width);
        let lines = lines.iter().map(|line| line.shown(Some(width), styled));
        self.lines.clear();
        for line in unfinished.into_iter().chain(lines) {
            all.extend(line.as_bytes());
            all.push(b'\n');
            self.lines.push(console::measure_text_width(&line));
        }
        all.extend(b"\x1b[?2026l");
        write(&all);
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        write(b"\x1b[?25h");
    }
}

/// How many rows `lines` take, by the columns of each, where there are `width` now.
/// A terminal that was made narrower wrapped them.
fn rows(lines: &[usize], width: usize) -> usize {
    let rows = lines
        .iter()
        .map(|columns| columns.div_ceil(width.max(1)).max(1));
    rows.sum()
}

impl Above {
    /// A line that's longer than this is one, ended or not.
    const LONG: usize = 64 * 1024;

    fn add(&mut self, output: &[u8]) {
        self.unfinished.extend(output);
        match self.unfinished.iter().rposition(|&byte| byte == b'\n') {
            Some(last) => self.lines.extend(self.unfinished.drain(..=last)),
            None if self.unfinished.len() > Self::LONG => self.end_line(),
            None => {}
        }
    }

    fn end_line(&mut self) {
        if !self.unfinished.is_empty() {
            self.lines.append(&mut self.unfinished);
            self.lines.push(b'\n');
        }
    }

    /// What can be shown of the unfinished line in `width` columns: its end, which
    /// is what's waited at.
    fn unfinished(&self, width: usize) -> Option<String> {
        let text = String::from_utf8_lossy(&self.unfinished);
        let text = console::strip_ansi_codes(&text);
        // Each carriage return starts it over.
        let text = text.trim_end_matches('\r').rsplit('\r').next()?;
        if text.is_empty() {
            return None;
        }

        // Some characters take two columns. That few others do is no harm.
        let columns = |c: char| if c.is_ascii() { 1 } else { 2 };
        let mut left = width;
        let fits = text.chars().rev().take_while(|&c| {
            let fits = columns(c) <= left;
            left = left.saturating_sub(columns(c));
            fits
        });
        let mut shown: Vec<char> = fits.collect();
        shown.reverse();
        let shown = shown.into_iter();
        Some(
            shown
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect(),
        )
    }
}

/// Writes to the terminal. One that's gone is no reason to leave the command alone.
fn write(bytes: &[u8]) {
    let _ = io::stderr().lock().write_all(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_lines_scroll() {
        let mut above = Above::default();
        above.add(b"one\ntw");
        assert_eq!(above.lines, b"one\n");
        assert_eq!(above.unfinished(80).as_deref(), Some("tw"));

        above.add(b"o\nthree\n");
        assert_eq!(above.lines, b"one\ntwo\nthree\n");
        assert_eq!(above.unfinished(80), None);

        above.add(b"Name: ");
        above.end_line();
        above.end_line();
        assert_eq!(above.lines, b"one\ntwo\nthree\nName: \n");
    }

    #[test]
    fn what_was_drawn_is_found_in_a_narrower_terminal() {
        assert_eq!(rows(&[0, 80, 41, 40], 80), 4);
        assert_eq!(rows(&[0, 80, 41, 40], 40), 6);
        assert_eq!(rows(&[], 40), 0);
    }

    #[test]
    fn an_unfinished_line_stays_one_line() {
        let shown = |output: &[u8], width| {
            let mut above = Above::default();
            above.add(output);
            above.unfinished(width)
        };
        assert_eq!(shown(b"10%\r20%\r", 80).as_deref(), Some("20%"));
        assert_eq!(
            shown(b"\x1b[1mName\x1b[0m:\t", 80).as_deref(),
            Some("Name: ")
        );
        assert_eq!(shown(b"abcdef", 4).as_deref(), Some("cdef"));
        assert_eq!(shown("a語".as_bytes(), 2).as_deref(), Some("語"));
        assert_eq!(shown(b"", 80), None);
    }

    /// A program that prints no newlines isn't kept in memory for good.
    #[test]
    fn a_line_without_an_end_is_printed() {
        let mut above = Above::default();
        above.add(&[b'x'; Above::LONG + 1]);
        assert!(above.unfinished.is_empty());
        assert_eq!(above.lines.len(), Above::LONG + 2);
    }
}
