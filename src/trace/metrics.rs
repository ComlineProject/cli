//! What processes do, added up for Prometheus.
//!
//! Every new value of a label is a series that Prometheus keeps, so none of them is
//! something that never stops coming: a connection, a request or a process id.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use comline_trace::Totals;

use crate::trace::watch::{Call, Event, EventKind, Name, Outcome, Side};

/// What [`Metrics::text`] is, for HTTP.
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// The seconds up to which each bucket of a histogram counts.
const BUCKETS: [f64; 19] = [
    0.00001, 0.000025, 0.00005, 0.0001, 0.00025, 0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05,
    0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

/// The outcomes of a call, in the order they're counted in.
const OUTCOMES: [&str; 4] = ["ok", "one_way", "error", "failed"];

/// A counter that the process keeps itself: exact, whatever records were missed.
struct Total {
    name: &'static str,
    help: &'static str,

    /// Its labels beside the program's, as they're written.
    labels: &'static str,
    of: fn(&Totals) -> u64,
}

const TOTALS: [Total; 14] = [
    Total {
        name: "comline_calls_started_total",
        help: "Calls the program made, as it counted them itself.",
        labels: "",
        of: |totals| totals.calls,
    },
    Total {
        name: "comline_replies_received_total",
        help: "Replies the program got, as it counted them itself.",
        labels: "",
        of: |totals| totals.replies,
    },
    Total {
        name: "comline_calls_unanswered_total",
        help: "Calls the program made that failed or were abandoned, as it counted them itself.",
        labels: "",
        of: |totals| totals.calls_failed,
    },
    Total {
        name: "comline_requests_received_total",
        help: "Calls the program was asked to answer, as it counted them itself.",
        labels: "",
        of: |totals| totals.requests,
    },
    Total {
        name: "comline_requests_recovered_total",
        help: "Requests that went wrong here and were answered with a fault, or not at all.",
        labels: "",
        of: |totals| totals.recovered,
    },
    Total {
        name: "comline_frames_total",
        help: "Frames that crossed the program's connections.",
        labels: ",direction=\"sent\"",
        of: |totals| totals.frames_sent,
    },
    Total {
        name: "comline_frames_total",
        help: "",
        labels: ",direction=\"received\"",
        of: |totals| totals.frames_received,
    },
    Total {
        name: "comline_frame_bytes_total",
        help: "Bytes of the frames that crossed the program's connections.",
        labels: ",direction=\"sent\"",
        of: |totals| totals.bytes_sent,
    },
    Total {
        name: "comline_frame_bytes_total",
        help: "",
        labels: ",direction=\"received\"",
        of: |totals| totals.bytes_received,
    },
    Total {
        name: "comline_frames_refused_total",
        help: "Frames that couldn't be read, by either end.",
        labels: "",
        of: |totals| totals.refused,
    },
    Total {
        name: "comline_handshakes_failed_total",
        help: "Connections that were refused, or failed before they were open.",
        labels: "",
        of: |totals| totals.handshakes_failed,
    },
    Total {
        name: "comline_transport_failures_total",
        help: "Times a connection's transport failed.",
        labels: "",
        of: |totals| totals.transport_failures,
    },
    Total {
        name: "comline_trace_undescribed_connections_total",
        help: "Connections the trace had no room to describe: their calls have only numbers.",
        labels: "",
        of: |totals| totals.undescribed,
    },
    Total {
        name: "comline_trace_skipped_records_total",
        help: "Records that were too long for the trace.",
        labels: "",
        of: |totals| totals.skipped,
    },
];

/// Everything there is to say to Prometheus.
#[derive(Debug, Default)]
pub struct Metrics {
    programs: BTreeMap<String, Program>,
}

/// All the processes of one program, those that ended included: a counter never goes
/// back.
#[derive(Debug, Default)]
struct Program {
    processes: u64,
    connections: u64,

    /// What the processes that ended had counted, and what those that run have.
    ended: [u64; TOTALS.len()],
    running: [u64; TOTALS.len()],

    calls: BTreeMap<Labels, Counted>,
    missed: u64,
    unreadable: u64,
}

/// What tells one call from another.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Labels {
    side: Side,
    protocol: String,
    call: String,
}

#[derive(Debug, Default)]
struct Counted {
    outcomes: [u64; OUTCOMES.len()],

    /// How many took how long. The last is of those over every bucket's.
    took: [u64; BUCKETS.len() + 1],
    all_took: Duration,
}

/// A process that runs, or did until now.
pub struct Seen<'a> {
    pub program: &'a str,
    pub totals: Totals,
    pub connections: usize,

    /// Whether it ended: it's told of this once more, and never again.
    pub ended: bool,
}

impl Metrics {
    /// Adds what was read of one of `program`'s processes.
    pub fn add(&mut self, program: &str, events: &[Event]) {
        if events.is_empty() {
            return;
        }
        let program = self.programs.entry(program.into()).or_default();
        for event in events {
            match &event.kind {
                EventKind::Call(call) => program.add(call),
                EventKind::Missed { bytes } => program.missed += bytes,
                EventKind::Unreadable => program.unreadable += 1,
                EventKind::Trouble(_) | EventKind::Ended => {}
            }
        }
    }

    /// Takes what every process counted itself.
    pub fn tell<'a>(&mut self, processes: impl IntoIterator<Item = Seen<'a>>) {
        for program in self.programs.values_mut() {
            program.processes = 0;
            program.connections = 0;
            program.running = Default::default();
        }
        for process in processes {
            let program = self.programs.entry(process.program.into()).or_default();
            let counted = match process.ended {
                true => &mut program.ended,
                false => {
                    program.processes += 1;
                    program.connections += process.connections as u64;
                    &mut program.running
                }
            };
            for (counted, total) in counted.iter_mut().zip(&TOTALS) {
                *counted = counted.wrapping_add((total.of)(&process.totals));
            }
        }
    }

    /// All of it, in Prometheus' text format.
    pub fn text(&self) -> String {
        let mut text = String::new();
        // Writing to a string doesn't fail.
        let _ = self.write(&mut text);
        text
    }

    fn write(&self, out: &mut String) -> std::fmt::Result {
        let programs = || self.programs.iter().map(|(name, of)| (escaped(name), of));

        head(
            out,
            "comline_processes",
            "gauge",
            "Processes of the program that record now.",
        )?;
        for (name, program) in programs() {
            let count = program.processes;
            writeln!(out, "comline_processes{{program=\"{name}\"}} {count}")?;
        }
        head(
            out,
            "comline_connections",
            "gauge",
            "Connections that are open, of those the trace has room to describe.",
        )?;
        for (name, program) in programs() {
            let count = program.connections;
            writeln!(out, "comline_connections{{program=\"{name}\"}} {count}")?;
        }

        head(
            out,
            "comline_calls_total",
            "counter",
            "Calls that ended. Those in what was missed aren't among them.",
        )?;
        for (name, program) in programs() {
            for (labels, counted) in &program.calls {
                for (outcome, count) in OUTCOMES.iter().zip(counted.outcomes) {
                    if count > 0 {
                        writeln!(
                            out,
                            "comline_calls_total{{program=\"{name}\",{},outcome=\"{outcome}\"}} \
                             {count}",
                            labels.shown()
                        )?;
                    }
                }
            }
        }

        const TOOK: &str = "comline_call_duration_seconds";
        head(
            out,
            TOOK,
            "histogram",
            "How long calls took: sent ones until the reply, served ones until they were handled.",
        )?;
        for (name, program) in programs() {
            for (labels, counted) in &program.calls {
                let all: u64 = counted.took.iter().sum();
                // A one-way call has no reply to wait for: its line would stay empty.
                if all == 0 {
                    continue;
                }

                let labels = format!("program=\"{name}\",{}", labels.shown());
                let mut so_far = 0;
                for (upto, count) in BUCKETS.iter().zip(counted.took) {
                    so_far += count;
                    writeln!(out, "{TOOK}_bucket{{{labels},le=\"{upto}\"}} {so_far}")?;
                }
                writeln!(out, "{TOOK}_bucket{{{labels},le=\"+Inf\"}} {all}")?;
                let seconds = counted.all_took.as_secs_f64();
                writeln!(out, "{TOOK}_sum{{{labels}}} {seconds}")?;
                writeln!(out, "{TOOK}_count{{{labels}}} {all}")?;
            }
        }

        for (index, total) in TOTALS.iter().enumerate() {
            // One without help goes on from the one before.
            if !total.help.is_empty() {
                head(out, total.name, "counter", total.help)?;
            }
            for (name, program) in programs() {
                let count = program.ended[index].wrapping_add(program.running[index]);
                let (metric, labels) = (total.name, total.labels);
                writeln!(out, "{metric}{{program=\"{name}\"{labels}}} {count}")?;
            }
        }

        const MISSED: &str = "comline_trace_missed_bytes_total";
        head(
            out,
            MISSED,
            "counter",
            "Bytes of records that were gone before they were read here.",
        )?;
        for (name, program) in programs() {
            writeln!(out, "{MISSED}{{program=\"{name}\"}} {}", program.missed)?;
        }
        const UNREADABLE: &str = "comline_trace_unreadable_sections_total";
        head(
            out,
            UNREADABLE,
            "counter",
            "Parts of a trace that held something else than records, and aren't read any more.",
        )?;
        for (name, program) in programs() {
            let count = program.unreadable;
            writeln!(out, "{UNREADABLE}{{program=\"{name}\"}} {count}")?;
        }
        Ok(())
    }
}

fn head(out: &mut String, name: &str, kind: &str, help: &str) -> std::fmt::Result {
    writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}")
}

impl Program {
    fn add(&mut self, call: &Call) {
        let (protocol, function) = match &*call.name {
            Name::Known { protocol, function } => (protocol.clone(), function.clone()),
            Name::Numbers { protocol, function } => (
                protocol.map_or(String::new(), |protocol| protocol.to_string()),
                function.to_string(),
            ),
            Name::NoSuch | Name::NotSeen => (String::new(), "unknown".into()),
        };
        let labels = Labels {
            side: call.side,
            protocol,
            call: function,
        };

        let counted = self.calls.entry(labels).or_default();
        let outcome = match call.outcome {
            Outcome::Ok => 0,
            Outcome::OneWay => 1,
            Outcome::Declared(_) => 2,
            Outcome::Failed(_) => 3,
        };
        counted.outcomes[outcome] += 1;
        if let Some(took) = call.took {
            counted.took[bucket(took)] += 1;
            counted.all_took = counted.all_took.saturating_add(took);
        }
    }
}

/// The first bucket that `took` is in.
fn bucket(took: Duration) -> usize {
    let seconds = took.as_secs_f64();
    BUCKETS.partition_point(|&upto| upto < seconds)
}

impl Labels {
    fn shown(&self) -> String {
        let side = match self.side {
            Side::Sent => "sent",
            Side::Served => "served",
        };
        let (protocol, call) = (escaped(&self.protocol), escaped(&self.call));
        format!("side=\"{side}\",protocol=\"{protocol}\",call=\"{call}\"")
    }
}

/// A label's value as the format has it.
fn escaped(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(function: &str, took: Option<u64>, outcome: Outcome) -> Event {
        Event {
            at: 0,
            connection: Some(1),
            kind: EventKind::Call(Call {
                side: Side::Served,
                name: std::rc::Rc::new(Name::Known {
                    protocol: "Orders".into(),
                    function: function.into(),
                }),
                request: Some(1),
                took: took.map(Duration::from_micros),
                outcome,
            }),
        }
    }

    fn seen(program: &str, calls: u64, ended: bool) -> Seen<'_> {
        Seen {
            program,
            totals: Totals {
                calls,
                ..Totals::default()
            },
            connections: 2,
            ended,
        }
    }

    #[test]
    fn calls_are_counted_by_outcome_and_by_how_long_they_took() {
        let mut metrics = Metrics::default();
        let events = [
            call("find", Some(10), Outcome::Ok),
            call("find", Some(11), Outcome::Ok),
            call(
                "find",
                Some(20_000_000),
                Outcome::Failed("timed out".into()),
            ),
        ];
        metrics.add("shop", &events);

        let text = metrics.text();
        let labels = "program=\"shop\",side=\"served\",protocol=\"Orders\",call=\"find\"";
        for line in [
            format!("comline_calls_total{{{labels},outcome=\"ok\"}} 2"),
            format!("comline_calls_total{{{labels},outcome=\"failed\"}} 1"),
            format!("comline_call_duration_seconds_bucket{{{labels},le=\"0.00001\"}} 1"),
            format!("comline_call_duration_seconds_bucket{{{labels},le=\"0.000025\"}} 2"),
            format!("comline_call_duration_seconds_bucket{{{labels},le=\"10\"}} 2"),
            format!("comline_call_duration_seconds_bucket{{{labels},le=\"+Inf\"}} 3"),
            format!("comline_call_duration_seconds_sum{{{labels}}} 20.000021"),
            format!("comline_call_duration_seconds_count{{{labels}}} 3"),
        ] {
            assert!(text.lines().any(|found| found == line), "{line}\n{text}");
        }
        assert!(!text.contains("outcome=\"error\""), "there was none");
    }

    /// Its quantiles would be no number.
    #[test]
    fn a_call_that_was_never_timed_has_no_histogram() {
        let mut metrics = Metrics::default();
        metrics.add("shop", &[call("tell", None, Outcome::OneWay)]);
        let text = metrics.text();
        assert!(text.contains("outcome=\"one_way\"} 1"), "{text}");
        assert!(!text.contains("comline_call_duration_seconds_"), "{text}");
    }

    /// A counter that went back would look like a restart, and count twice.
    #[test]
    fn a_process_that_ended_still_counts() {
        let mut metrics = Metrics::default();
        let line = |metrics: &Metrics, name: &str| {
            let start = format!("{name}{{program=\"shop\"}} ");
            let text = metrics.text();
            let found = text.lines().find_map(|line| line.strip_prefix(&start));
            found.unwrap().parse::<u64>().unwrap()
        };
        metrics.tell([seen("shop", 5, false), seen("shop", 7, false)]);
        assert_eq!(line(&metrics, "comline_calls_started_total"), 12);
        assert_eq!(line(&metrics, "comline_processes"), 2);

        metrics.tell([seen("shop", 6, true), seen("shop", 7, false)]);
        assert_eq!(line(&metrics, "comline_calls_started_total"), 13);
        assert_eq!(line(&metrics, "comline_processes"), 1);

        metrics.tell([seen("shop", 8, false)]);
        assert_eq!(line(&metrics, "comline_calls_started_total"), 14);
        assert_eq!(line(&metrics, "comline_connections"), 2);

        metrics.tell([]);
        assert_eq!(line(&metrics, "comline_processes"), 0);
    }

    /// Each metric is described once, right before its samples.
    #[test]
    fn a_metric_is_described_once() {
        let mut metrics = Metrics::default();
        metrics.add("a \"b\"\\\n", &[call("find", None, Outcome::OneWay)]);
        let text = metrics.text();
        assert!(text.contains(r#"program="a \"b\"\\\n""#), "{text}");

        let mut described = Vec::new();
        for line in text.lines() {
            if let Some(kind) = line.strip_prefix("# TYPE ") {
                let name = kind.split(' ').next().unwrap();
                assert!(!described.contains(&name), "{name} twice");
                described.push(name);
            } else if !line.starts_with('#') {
                let name = described.last().unwrap();
                assert!(line.starts_with(name), "{line} under {name}");
            }
        }
        assert_eq!(described.len(), 4 + 12 + 2);
    }
}
