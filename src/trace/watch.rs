//! Reading a process's records as they come, and putting its calls together.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use comline_runtime::contract::{ConnectionId, OutcomeKind};
use comline_runtime::observe::Recovery;
use comline_trace::{Clock, Error, Follower, Header, Kind, Record, Region, Section, Slot, Source};

use crate::trace::latency::{Recent, Window};
use crate::trace::names::{Names, Schemas};

/// What a process records, and what it added up to so far. It can have several traces.
pub struct Watch {
    /// When the first of them started: times count from there.
    start: Option<Start>,

    /// How many there were.
    traces: usize,

    calls: Calls,
}

/// How far one trace is read.
pub struct Reader {
    /// Which of the process's it is.
    trace: usize,

    /// One for each of the trace's sections. A connection's records are all in one.
    followers: Vec<Follower>,

    /// How many nanoseconds after the first one it started.
    later: i64,

    /// Whether it has a clock.
    timed: bool,
}

struct Start {
    clock: Clock,
    clock_id: [u8; 16],
    ticks_per_second: u64,
    ticks: u64,

    /// In nanoseconds since 1970. Zero when unknown.
    unix: u64,
}

impl Start {
    fn of(header: &Header<'_>) -> Self {
        Self {
            clock: header.clock,
            clock_id: header.clock_id,
            ticks_per_second: header.ticks_per_second,
            ticks: header.started,
            unix: header.started_unix,
        }
    }

    /// The nanoseconds from here to when the trace with `header` started.
    fn until(&self, header: &Header<'_>) -> i64 {
        // One clock is exact. The time of day can be set meanwhile, and goes on while
        // the machine sleeps, but it's all there is between two.
        let same = (self.clock, self.clock_id) == (header.clock, header.clock_id)
            && self.ticks_per_second == header.ticks_per_second;
        if let Some(before) = header.since_start(self.ticks).filter(|_| same) {
            return before.saturating_neg();
        }
        match (self.unix, header.started_unix) {
            (0, _) | (_, 0) => 0,
            (from, to) => i64::try_from(i128::from(to) - i128::from(from)).unwrap_or(0),
        }
    }
}

/// Where a record was read.
#[derive(Clone, Copy)]
struct Place {
    trace: usize,
    section: usize,

    /// Whether the trace has a clock.
    timed: bool,
}

/// Whether the process called, or was called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    Sent,
    Served,
}

/// One thing to tell of, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// In nanoseconds since the process's first trace started.
    pub at: i64,

    /// `None` for what's about no connection.
    pub connection: Option<u64>,

    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EventKind {
    Call(Call),

    /// Something went wrong with a connection itself.
    Trouble(String),

    Ended,

    /// The process wrote faster than it was read.
    Missed {
        bytes: u64,
    },

    /// What's there isn't records, so no more of them can be read.
    Unreadable,
}

/// What a call goes by.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Name {
    Known {
        protocol: String,
        function: String,
    },

    /// By its numbers, which is all a trace has. A call can lack its protocol's.
    Numbers {
        protocol: Option<u16>,
        function: u16,
    },

    /// A peer's call that this process doesn't have.
    NoSuch,

    /// It failed, and its start wasn't seen.
    NotSeen,
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Known { protocol, function } => write!(f, "{protocol}.{function}"),
            Self::Numbers { protocol, function } => match protocol {
                Some(protocol) => write!(f, "protocol {protocol} function {function}"),
                None => write!(f, "function {function}"),
            },
            Self::NoSuch => f.write_str("(no such call)"),
            Self::NotSeen => f.write_str("(unknown)"),
        }
    }
}

/// A call that came to its end.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub side: Side,
    pub name: Rc<Name>,

    /// `None` for one that failed before it got a number.
    pub request: Option<u64>,

    /// `None` for one nobody waits for, and in a trace without a clock.
    pub took: Option<Duration>,

    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ok,

    /// Sent, or handled, and there's no reply to it.
    OneWay,

    /// The reply was an error that the schema declares.
    Declared(String),

    Failed(String),
}

/// What one call adds up to.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub side: Side,
    pub name: Rc<Name>,
    pub recent: Recent,

    /// Errors that the schema declares, and other failures: all since the watching
    /// started, unlike what's recent.
    pub declared: u64,
    pub failed: u64,
}

/// Everything but the followers, which lend out what they read.
struct Calls {
    names: Rc<RefCell<Names>>,

    /// Whether some connection's schemas aren't in the package.
    unnamed: bool,

    /// By the trace they're in, too: a program with two versions of the runtime in it
    /// has two connections with the same number.
    connections: HashMap<(usize, ConnectionId), Connection>,
    rows: BTreeMap<(Rc<Name>, Side), Counted>,

    /// The time now, by the traces' clocks.
    clock: Now,

    /// When the first record that was read is from, and the last.
    since: Option<i64>,
    last: Option<i64>,

    /// The sections that can't be read any more, each with its trace.
    unreadable: HashSet<(usize, usize)>,
}

#[derive(Default)]
struct Connection {
    section: usize,
    schemas: Option<Rc<Schemas>>,
    open: HashMap<(Side, u64), Open>,
}

/// A call that hasn't ended.
struct Open {
    at: i64,
    protocol: Option<u16>,
    function: Option<u16>,
    name: Rc<Name>,

    /// What went wrong with it already.
    trouble: Option<String>,
}

#[derive(Default)]
struct Counted {
    window: Window,
    declared: u64,
    failed: u64,
}

/// The time now by a clock that only the records tell.
struct Now {
    told: i64,
    at: Instant,

    /// Whether `told` is when a record was written that came while watching. Until
    /// then it's an estimate.
    exact: bool,
}

impl Now {
    /// An estimate, for a trace that started then.
    fn since(started_unix: u64) -> Self {
        let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH);
        let since_1970 = since_1970.map_or(0, |since| since.as_nanos() as u64);
        let told = match started_unix {
            0 => 0,
            started => i64::try_from(since_1970.saturating_sub(started)).unwrap_or(0),
        };
        Self {
            told,
            at: Instant::now(),
            exact: false,
        }
    }

    fn get(&self) -> i64 {
        let passed = i64::try_from(self.at.elapsed().as_nanos()).unwrap_or(i64::MAX);
        self.told.saturating_add(passed)
    }
}

impl Watch {
    pub fn new(names: Rc<RefCell<Names>>) -> Self {
        Self {
            start: None,
            traces: 0,
            calls: Calls {
                names,
                unnamed: false,
                connections: HashMap::new(),
                rows: BTreeMap::new(),
                clock: Now {
                    told: 0,
                    at: Instant::now(),
                    exact: false,
                },
                since: None,
                last: None,
                unreadable: HashSet::new(),
            },
        }
    }

    /// Takes one more trace of the process, to be read from the oldest record that's
    /// still there.
    pub fn follow<S: Source>(&mut self, region: &Region<S>) -> Reader {
        let header = region.header();
        let later = match &self.start {
            Some(first) => first.until(&header),
            None => {
                self.start = Some(Start::of(&header));
                self.calls.clock = Now::since(header.started_unix);
                0
            }
        };
        let trace = self.traces;
        self.traces += 1;
        Reader {
            trace,
            followers: region.follow(),
            later,
            timed: header.since_start(header.started).is_some(),
        }
    }

    /// Lets go of a trace that nothing more comes from. What it added up to stays.
    pub fn close(&mut self, reader: &Reader) {
        let connections = &mut self.calls.connections;
        connections.retain(|(trace, _), _| *trace != reader.trace);
    }

    /// What was recorded in `traces`, all that the process has, since the last time.
    pub fn read<'t, S: Source + 't>(
        &mut self,
        traces: impl IntoIterator<Item = (&'t Region<S>, &'t mut Reader)>,
    ) -> Vec<Event> {
        let now = self.calls.clock.get();
        let mut events = Vec::new();
        let mut newest = None;
        for (region, reader) in traces {
            newest = newest.max(self.calls.take(region, reader, now, &mut events));
        }
        self.calls.tell(newest);
        // Each section's are in order already.
        events.sort_by_key(|event| event.at);
        events
    }

    /// When the first trace started, in nanoseconds since 1970: what an event's time
    /// counts from. Zero when unknown.
    pub fn started(&self) -> u64 {
        self.start.as_ref().map_or(0, |start| start.unix)
    }

    /// What each call adds up to. `ended` when the process did, and nothing
    /// happened since.
    pub fn rows(&self, ended: bool) -> Vec<Row> {
        let calls = &self.calls;
        let now = match ended {
            true => calls.last.unwrap_or(calls.clock.told),
            false => calls.clock.get(),
        };
        let since = calls.since.unwrap_or(now);
        let rows = calls.rows.iter().map(|((name, side), counted)| Row {
            side: *side,
            name: name.clone(),
            recent: counted.window.recent(now, since),
            declared: counted.declared,
            failed: counted.failed,
        });
        rows.collect()
    }

    /// Whether some calls are shown by their numbers.
    pub fn unnamed(&self) -> bool {
        self.calls.unnamed
    }
}

/// How many connections are open, of those there's room to describe.
pub fn open_connections<S: Source>(region: &Region<S>) -> usize {
    let open = |slot: &Slot| {
        matches!(
            slot,
            Slot::Used {
                closed_at: None,
                ..
            }
        )
    };
    let sections = region.sections();
    sections.map(|s| s.slots().filter(open).count()).sum()
}

impl Calls {
    /// Takes what's new in one trace. When its newest record is from.
    fn take<S: Source>(
        &mut self,
        region: &Region<S>,
        reader: &mut Reader,
        now: i64,
        events: &mut Vec<Event>,
    ) -> Option<i64> {
        let header = region.header();
        let mut newest = None;
        let sections = region.sections().zip(&mut reader.followers).enumerate();
        for (index, (section, follower)) in sections {
            let place = Place {
                trace: reader.trace,
                section: index,
                timed: reader.timed,
            };
            let batch = follower.read(region);
            // Without a clock, a record is from when it's read.
            let at = |record: &Record<'_>| {
                let since = header.since_start(record.time);
                since.map_or(now, |since| since.saturating_add(reader.later))
            };
            if batch.lost > 0 {
                self.forget(place);
                events.push(Event {
                    at: batch.records().next().as_ref().map_or(now, at),
                    connection: None,
                    kind: EventKind::Missed { bytes: batch.lost },
                });
            }
            for record in batch.records() {
                let at = at(&record);
                newest = newest.max(Some(at));
                self.record(place, &section, &record, at, events);
            }
            if batch.gave_up && self.unreadable.insert((place.trace, place.section)) {
                events.push(Event {
                    at: now,
                    connection: None,
                    kind: EventKind::Unreadable,
                });
            }
        }
        newest
    }

    fn record<S: Source>(
        &mut self,
        place: Place,
        section: &Section<'_, S>,
        record: &Record<'_>,
        at: i64,
        events: &mut Vec<Event>,
    ) {
        let Some(id) = record.connection else {
            return;
        };
        let this = (place.trace, id);
        self.since = Some(self.since.map_or(at, |since| since.min(at)));
        if let Kind::Opened(opened) = &record.kind {
            self.describe(id, place, Some(opened.ir_hash));
            return;
        }
        if !self.connections.contains_key(&this) {
            self.describe_all(place, section);
        }
        let connection = self.connections.entry(this).or_insert_with(|| {
            // There was no room to say what it speaks.
            self.unnamed = true;
            Connection {
                section: place.section,
                ..Connection::default()
            }
        });

        let mut push = |kind| {
            events.push(Event {
                at,
                connection: Some(id.0),
                kind,
            })
        };
        let trouble = |what: &str, error| EventKind::Trouble(format!("{what}: {}", said(error)));
        let ended = match record.kind {
            Kind::CallSent {
                request_id,
                protocol,
                call,
                one_way,
                ..
            } => {
                let open = connection.start(at, protocol, Some(call));
                if !one_way {
                    connection.open.insert((Side::Sent, request_id), open);
                    return;
                }
                Some((Side::Sent, Some(request_id), Some(open), Outcome::OneWay))
            }
            Kind::RequestReceived {
                request_id,
                protocol,
                call,
            } => {
                let open = connection.start(at, protocol, call);
                connection.open.insert((Side::Served, request_id), open);
                None
            }

            Kind::ReplyReceived {
                request_id,
                outcome,
            } => connection.finish(Side::Sent, request_id, outcome),
            Kind::Handled {
                request_id,
                outcome,
            } => connection.finish(Side::Served, request_id, outcome),

            Kind::Recovered {
                request_id,
                recovery,
            } => {
                match connection.open.get_mut(&(Side::Served, request_id)) {
                    // It's handled next, with a fault that doesn't say why.
                    Some(open) => {
                        open.trouble = Some(recovered(recovery, &open.name));
                        if recovery == Recovery::UnknownCall {
                            // A peer can make up any number of these.
                            open.name = Name::NoSuch.into();
                        }
                    }
                    // It was handled already.
                    None => {
                        let what = recovered(recovery, &Name::NotSeen);
                        push(EventKind::Trouble(format!("request {request_id}: {what}")));
                    }
                }
                None
            }
            Kind::CallFailed { request_id, error } => {
                let open = request_id.and_then(|id| connection.open.remove(&(Side::Sent, id)));
                let failed = Outcome::Failed(said(error));
                Some((Side::Sent, request_id, open, failed))
            }
            Kind::CallAbandoned { request_id } => {
                let open = connection.open.remove(&(Side::Sent, request_id));
                let failed = Outcome::Failed("nobody waited for the reply".into());
                Some((Side::Sent, Some(request_id), open, failed))
            }

            Kind::HandshakeFailed { error } => {
                push(trouble("handshake failed", error));
                None
            }
            Kind::TransportFailed {
                error, os_error, ..
            } => {
                push(match os_error {
                    None => EventKind::Trouble(said(error)),
                    Some(os_error) => {
                        let reason = std::io::Error::from_raw_os_error(os_error);
                        EventKind::Trouble(format!("{} ({reason})", said(error)))
                    }
                });
                None
            }
            Kind::FrameRefused { error } => {
                push(trouble("couldn't read a frame", error));
                None
            }
            Kind::CutOff { error } => {
                push(trouble("cut off", error));
                None
            }
            Kind::Ended => {
                push(EventKind::Ended);
                self.connections.remove(&this);
                None
            }
            _ => None,
        };

        let Some((side, request, open, outcome)) = ended else {
            return;
        };
        let one_way = outcome == Outcome::OneWay && side == Side::Sent;
        let (name, began) = match open {
            Some(open) => (open.name, Some(open.at)),
            None => (Name::NotSeen.into(), None),
        };
        let took = began.filter(|_| place.timed && !one_way);
        let took = took.map(|began| Duration::from_nanos(at.saturating_sub(began).max(0) as u64));

        let counted = self.rows.entry((name.clone(), side)).or_default();
        counted.window.add(at, took);
        match outcome {
            Outcome::Ok | Outcome::OneWay => {}
            Outcome::Declared(_) => counted.declared += 1,
            Outcome::Failed(_) => counted.failed += 1,
        }
        push(EventKind::Call(Call {
            side,
            name,
            request,
            took,
            outcome,
        }));
    }

    /// Notes what the connections in a section speak.
    fn describe_all<S: Source>(&mut self, place: Place, section: &Section<'_, S>) {
        for slot in section.slots() {
            for record in slot.records() {
                let (Some(id), Kind::Opened(opened)) = (record.connection, &record.kind) else {
                    continue;
                };
                if !self.connections.contains_key(&(place.trace, id)) {
                    self.describe(id, place, Some(opened.ir_hash));
                }
            }
        }
    }

    fn describe(&mut self, id: ConnectionId, place: Place, ir_hash: Option<u64>) {
        let schemas = ir_hash.and_then(|hash| self.names.borrow_mut().find(hash));
        self.unnamed |= schemas.is_none();
        let connection = self.connections.entry((place.trace, id)).or_default();
        connection.section = place.section;
        connection.schemas = schemas;
    }

    /// Forgets the calls whose end may be among what was missed.
    fn forget(&mut self, place: Place) {
        for ((trace, _), connection) in &mut self.connections {
            if (*trace, connection.section) == (place.trace, place.section) {
                connection.open.clear();
            }
        }
    }

    /// Sets the clock by the newest record that was read.
    fn tell(&mut self, newest: Option<i64>) {
        // The first ones are from before this was watching, by who knows how much.
        let first = !std::mem::replace(&mut self.clock.exact, true);
        self.last = self.last.max(newest);
        if let Some(newest) = newest {
            if !first || newest > self.clock.get() {
                self.clock.told = newest;
                self.clock.at = Instant::now();
            }
        }
    }
}

type Finished = (Side, Option<u64>, Option<Open>, Outcome);

impl Connection {
    fn start(&self, at: i64, protocol: Option<u16>, function: Option<u16>) -> Open {
        let schemas = self.schemas.as_deref();
        let name = function.and_then(|function| schemas?.call(protocol, function));
        let name = name.unwrap_or(match function {
            Some(function) => Name::Numbers { protocol, function },
            None => Name::NoSuch,
        });
        Open {
            at,
            protocol,
            function,
            name: name.into(),
            trouble: None,
        }
    }

    /// `None` when its start wasn't seen: there's nothing to say of it then.
    fn finish(&mut self, side: Side, request: u64, outcome: OutcomeKind) -> Option<Finished> {
        let mut open = self.open.remove(&(side, request))?;
        let outcome = match (open.trouble.take(), outcome) {
            (Some(trouble), _) => Outcome::Failed(trouble),
            (None, OutcomeKind::Ok) => Outcome::Ok,
            (None, OutcomeKind::None) => Outcome::OneWay,
            (None, OutcomeKind::Err(number)) => {
                let schemas = self.schemas.as_deref();
                let name = open
                    .function
                    .and_then(|function| schemas?.error(open.protocol, function, number));
                Outcome::Declared(name.map_or_else(|| format!("error {number}"), str::to_string))
            }
            (None, OutcomeKind::Fault) => Outcome::Failed(match side {
                Side::Sent => "the peer couldn't answer it".into(),
                Side::Served => "it couldn't be answered".into(),
            }),
        };
        Some((side, Some(request), Some(open), outcome))
    }
}

fn said(error: Error) -> String {
    match error {
        Error::Known(error) => error.to_string(),
        Error::Unknown([code, ..]) => format!("error {code}, which this comline doesn't know"),
    }
}

/// What went wrong with a peer's call, which goes by `name`.
fn recovered(recovery: Recovery, name: &Name) -> String {
    match recovery {
        Recovery::ParamsRefused(error) => format!("its arguments were refused: {error}"),
        Recovery::HandlerFailed(error) => format!("its handler failed: {error}"),
        Recovery::HandlerPanicked => "its handler panicked".into(),
        Recovery::UnknownCall => format!("there's no {name} here"),
        Recovery::ReplyTooLarge { len } => {
            format!("its reply was over the limit, with {len} bytes")
        }
        Recovery::NestedTooDeep => "too many calls were inside one another".into(),
        Recovery::TooManyUnanswered => "too many calls were waiting".into(),
        _ => "it couldn't be answered".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    use comline_runtime::observe::{Observation, Observer};
    use comline_runtime::trace::{Clock, Header, Layout, Recorder, Recorders, Region as Written};

    use super::*;

    const HEADER: Header<'static> = Header {
        region: true,
        payloads: false,
        process: 1,
        clock: Clock::None,
        clock_id: [0; 16],
        ticks_per_second: 0,
        started: 0,
        started_unix: 0,
        runtime: "test",
        runtime_version: "0",
        program: None,
    };

    const LAYOUT: Layout = Layout {
        sections: 1,
        slots: 4,
        slot_size: 256,
        ring_size: 1 << 12,
    };

    /// What was seen after each of two times that a connection recorded, and the totals.
    fn seen(
        mut first: impl FnMut(&mut dyn FnMut(Observation<'_>)),
        mut then: impl FnMut(&mut dyn FnMut(Observation<'_>)),
    ) -> (Vec<Event>, Vec<Event>, Vec<Row>) {
        let words = LAYOUT.words(&HEADER).unwrap();
        let memory: Arc<[AtomicU64]> = (0..words).map(|_| AtomicU64::new(0)).collect();
        let written = Written::new(memory.clone(), &HEADER, LAYOUT).unwrap();
        let recorders = Recorders::new(&written, |section| Recorder::new(section, || 0)).unwrap();
        let mut recording = recorders.recording();
        let mut observe =
            |observation: Observation<'_>| recording.observe(ConnectionId(1), &observation);

        let region = Region::new(&memory[..]).unwrap();
        let mut watch = Watch::new(Rc::default());
        let mut reader = watch.follow(&region);
        first(&mut observe);
        let one = watch.read([(&region, &mut reader)]);
        then(&mut observe);
        let two = watch.read([(&region, &mut reader)]);
        (one, two, watch.rows(false))
    }

    fn sent(request_id: u64) -> Observation<'static> {
        Observation::CallSent {
            request_id,
            protocol: Some(0),
            call: 1,
            one_way: false,
            len: 21,
        }
    }

    fn replied(request_id: u64) -> Observation<'static> {
        Observation::ReplyReceived {
            request_id,
            outcome: OutcomeKind::Ok,
        }
    }

    #[test]
    fn what_was_missed_is_told_and_its_calls_are_forgotten() {
        let (one, two, rows) = seen(
            |observe| observe(sent(0)),
            |observe| {
                for request_id in 1..1000 {
                    observe(sent(request_id));
                    observe(replied(request_id));
                }
                // Its start was read, but anything may have happened to it since.
                observe(replied(0));
            },
        );
        assert_eq!(one, []);

        assert!(
            matches!(two[0].kind, EventKind::Missed { bytes } if bytes > 0),
            "{:?}",
            two[0]
        );
        let calls: Vec<_> = two[1..]
            .iter()
            .map(|event| match &event.kind {
                EventKind::Call(call) => call.request.unwrap(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(calls.last(), Some(&999));
        assert!(calls.len() > 10 && calls.len() < 100, "{calls:?}");
        assert!(calls.windows(2).all(|two| two[0] + 1 == two[1]));
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn calls_there_are_none_of_share_a_row() {
        let (one, _, rows) = seen(
            |observe| {
                for request_id in 0..20 {
                    observe(Observation::RequestReceived {
                        request_id,
                        protocol: Some(9),
                        call: Some(request_id as u16),
                    });
                    observe(Observation::Recovered {
                        request_id,
                        recovery: Recovery::UnknownCall,
                    });
                    observe(Observation::Handled {
                        request_id,
                        outcome: OutcomeKind::Fault,
                    });
                }
            },
            |_| {},
        );
        assert_eq!(rows.len(), 1);
        assert_eq!((&*rows[0].name, rows[0].failed), (&Name::NoSuch, 20));
        let EventKind::Call(call) = &one[3].kind else {
            panic!("{:?}", one[3]);
        };
        let why = "there's no protocol 9 function 3 here";
        assert_eq!(call.outcome, Outcome::Failed(why.into()));
        assert_eq!(call.took, None, "the trace has no clock");
    }

    /// Each has the same connection's number, and the same request's.
    #[test]
    fn a_process_s_traces_are_read_as_one() {
        use std::sync::atomic::Ordering::Relaxed;

        // One clock, which the second trace started 4 us after the first by.
        let clock = AtomicU64::new(0);
        let headers = [1_000, 5_000].map(|started| Header {
            clock: Clock::Monotonic,
            ticks_per_second: 1_000_000_000,
            started,
            started_unix: 1_700_000_000_000_000_000,
            ..HEADER
        });
        let memories = headers.map(|header| {
            let words = LAYOUT.words(&header).unwrap();
            let memory: Arc<[AtomicU64]> = (0..words).map(|_| AtomicU64::new(0)).collect();
            memory
        });
        let recorders: Vec<_> = headers
            .iter()
            .zip(&memories)
            .map(|(header, memory)| {
                let written = Written::new(memory.clone(), header, LAYOUT).unwrap();
                let now = |section| Recorder::new(section, || clock.load(Relaxed));
                Recorders::new(&written, now).unwrap()
            })
            .collect();
        let mut recordings = recorders.iter().map(Recorders::recording);
        let mut recordings: [_; 2] = std::array::from_fn(|_| recordings.next().unwrap());
        let steps = [
            (0, 2_000, sent(1)),
            (1, 6_000, sent(1)),
            (0, 7_000, replied(1)),
            (1, 9_000, replied(1)),
            (0, 9_500, sent(2)),
        ];
        for (which, at, observation) in steps {
            clock.store(at, Relaxed);
            recordings[which].observe(ConnectionId(1), &observation);
        }

        let regions = memories.each_ref().map(|m| Region::new(&m[..]).unwrap());
        let mut watch = Watch::new(Rc::default());
        let mut readers = regions.each_ref().map(|region| watch.follow(region));
        let events = watch.read(regions.iter().zip(&mut readers));
        let calls: Vec<_> = events
            .iter()
            .map(|event| match &event.kind {
                EventKind::Call(call) => (event.at, call.took.unwrap().as_nanos()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(calls, [(6_000, 5_000), (8_000, 3_000)]);
        assert_eq!(watch.rows(true).len(), 1, "they're the same call");

        // What's left of the first one goes, and nothing else.
        assert_eq!(watch.calls.connections.len(), 2);
        watch.close(&readers[0]);
        assert_eq!(watch.calls.connections.len(), 1);
    }

    /// The time of day is what two clocks have in common.
    #[test]
    fn traces_with_other_clocks_are_put_in_order_by_the_time_of_day() {
        let of = |clock, ticks_per_second, started, started_unix| comline_trace::Header {
            region: true,
            payloads: false,
            process: 1,
            clock,
            clock_id: [0; 16],
            ticks_per_second,
            started,
            started_unix,
            runtime: "test",
            runtime_version: "0",
            program: None,
        };
        let (monotonic, cpu) = (comline_trace::Clock::Monotonic, comline_trace::Clock::Cpu);
        let first = Start::of(&of(monotonic, 1_000_000_000, 500, 10_000));
        assert_eq!(first.until(&of(monotonic, 1_000_000_000, 800, 99_000)), 300);
        assert_eq!(first.until(&of(cpu, 3_000_000_000, 800, 12_000)), 2_000);
        assert_eq!(first.until(&of(cpu, 3_000_000_000, 800, 7_000)), -3_000);
        assert_eq!(first.until(&of(cpu, 3_000_000_000, 800, 0)), 0, "unknown");
    }
}
