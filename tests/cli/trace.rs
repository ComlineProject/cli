//! `comline trace watch` and `serve`, following this process: the tests record what
//! a connection would. What `run` starts is this executable again, as [`a_program`].

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use comline_runtime::contract::{ConnectionId, OutcomeKind, RuntimeError};
use comline_runtime::handshake::Facts;
use comline_runtime::observe::{Observation, Observer};
use comline_runtime::trace::LiveTrace;
use expectrl::{ControlCode, Expect};
use tempfile::TempDir;

use crate::store_terminal::{finish, on_terminal};
use crate::util::*;

/// The user's runtime directory, for one test. In memory, as the real one is.
struct Runtime(TempDir);

impl Runtime {
    fn new() -> Self {
        let shm = Path::new("/dev/shm");
        Self(match shm.is_dir() {
            true => tempfile::tempdir_in(shm).unwrap(),
            false => tempfile::tempdir().unwrap(),
        })
    }

    fn traces(&self) -> PathBuf {
        self.0.path().join("comline/trace")
    }

    fn trace(&self) -> LiveTrace {
        LiveTrace::builder()
            .directory(self.traces())
            .open()
            .unwrap()
    }

    /// `comline --plain trace watch <args>` in `project`.
    fn command(&self, project: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_comline"));
        command
            .current_dir(project)
            .env("COMLINE_CACHE", test_cache())
            .env("XDG_RUNTIME_DIR", self.0.path())
            .args(args);
        command
    }

    /// `comline <global> trace run` in `project`, for a program that `does` that.
    fn run(&self, project: &Path, global: &[&str], does: &str) -> Command {
        let this = std::env::current_exe().unwrap();
        let mut command = self.command(project, global);
        command
            .args(["trace", "run", "--"])
            .arg(this)
            .args(["--exact", "trace::a_program", "--ignored", "--nocapture"])
            .env("COMLINE_TEST_PROGRAM", does)
            .env("COMLINE_TRACE_NAME", "shop");
        command
    }

    /// What runs left behind.
    fn left(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(self.traces()).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    }

    fn watch(&self, project: &Path) -> Watching {
        let id = std::process::id().to_string();
        let command = self.command(project, &["--plain", "trace", "watch", &id]);
        Watching::start(command)
    }
}

/// The command while it runs.
struct Watching {
    child: Child,
    out: Receiver<String>,
    err: Receiver<String>,
}

impl Watching {
    fn start(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = lines(child.stdout.take().unwrap());
        let err = lines(child.stderr.take().unwrap());
        Self { child, out, err }
    }

    /// The next line on stdout that has all of `parts`.
    fn line(&self, parts: &[&str]) -> String {
        next(&self.out, parts)
    }

    fn said(&self, parts: &[&str]) -> String {
        next(&self.err, parts)
    }

    /// The lines on stderr until the next that has all of `parts`, and that one.
    fn said_until(&self, parts: &[&str]) -> Vec<String> {
        until(&self.err, parts)
    }

    /// Let the program of a run go on.
    fn go(&mut self) {
        self.child.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    }

    fn code(&mut self) -> Option<i32> {
        self.child.wait().unwrap().code()
    }

    /// The rest of stdout, once it ended by itself.
    fn rest(mut self) -> Vec<String> {
        let rest = self.out.iter().collect();
        assert!(self.child.wait().unwrap().success());
        rest
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn lines(from: impl Read + Send + 'static) -> Receiver<String> {
    let (send, receive) = channel();
    thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                return;
            }
        }
    });
    receive
}

fn next(from: &Receiver<String>, parts: &[&str]) -> String {
    until(from, parts).pop().unwrap()
}

fn until(from: &Receiver<String>, parts: &[&str]) -> Vec<String> {
    let mut seen = Vec::new();
    loop {
        match from.recv_timeout(Duration::from_secs(60)) {
            Ok(line) => seen.push(line),
            Err(why) => panic!("no line with {parts:?} ({why}) in {seen:#?}"),
        }
        let last = seen.last().unwrap();
        if parts.iter().all(|part| last.contains(part)) {
            return seen;
        }
    }
}

/// The chat package, built, and what a process has that was generated from it.
struct Chat {
    project: PathBuf,

    /// What generated code passes to its handshake.
    digest: u64,

    protocol: u16,
    send: u16,
    note: u16,
}

impl Chat {
    fn new(temp: &Path) -> Self {
        let project = copy_fixture("chat_project", temp);
        for args in [["package", "build"], ["generation", "--plain"]] {
            comline_cmd()
                .current_dir(&project)
                .args(args)
                .assert()
                .success();
        }

        let inspect = comline_cmd()
            .current_dir(&project)
            .args(["inspect", "--json"])
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
        let protocol = &report["facts"]["protocols"][0];
        let number = |of: &serde_json::Value| of["number"].as_u64().unwrap() as u16;
        let function = |name| {
            let functions = protocol["functions"].as_array().unwrap();
            number(functions.iter().find(|f| f["name"] == name).unwrap())
        };
        Self {
            digest: digest(&project.join("generated")).expect("generated code has a digest"),
            protocol: number(protocol),
            send: function("send"),
            note: function("note"),
            project,
        }
    }
}

/// The digest in the generated code under `directory`.
fn digest(directory: &Path) -> Option<u64> {
    let paths = fs::read_dir(directory).unwrap().map(|e| e.unwrap().path());
    paths.into_iter().find_map(|path| {
        if path.is_dir() {
            return digest(&path);
        }
        let code = fs::read_to_string(&path).ok()?;
        let (_, after) = code.split_once("CONNECTION_IR_HASH: u64 = 0x")?;
        let (digits, _) = after.split_once(';')?;
        u64::from_str_radix(&digits.replace('_', ""), 16).ok()
    })
}

const CONNECTION: ConnectionId = ConnectionId(7);

fn open(recording: &mut impl Observer, digest: u64) {
    let started = Observation::HandshakeStarted {
        name: "comline.handshake@2",
        local: &Facts::new(digest, "comline.packed@1", "comline.call@3"),
        package: None,
    };
    recording.observe(CONNECTION, &started);
}

fn send(recording: &mut impl Observer, protocol: u16, call: u16, request_id: u64) {
    let sent = Observation::CallSent {
        request_id,
        protocol: Some(protocol),
        call,
        one_way: false,
        len: 21,
    };
    recording.observe(CONNECTION, &sent);
}

fn reply(recording: &mut impl Observer, request_id: u64, outcome: OutcomeKind) {
    let replied = Observation::ReplyReceived {
        request_id,
        outcome,
    };
    recording.observe(CONNECTION, &replied);
}

#[test]
fn calls_are_shown_by_name_as_they_happen() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let chat = Chat::new(temp.path());
    let trace = runtime.trace();
    let mut recording = trace.recording();
    open(&mut recording, chat.digest);

    // Done before it's watched: in the totals, and not told of.
    send(&mut recording, chat.protocol, chat.send, 0);
    reply(&mut recording, 0, OutcomeKind::Ok);

    let watching = runtime.watch(&chat.project);
    watching.said(&["following ", &format!("(process {})", std::process::id())]);

    send(&mut recording, chat.protocol, chat.send, 1);
    reply(&mut recording, 1, OutcomeKind::Ok);
    let first = watching.line(&["#7", "sent", "Chat.send"]);
    assert!(first.contains("request 1 "), "{first}");
    assert!(first.ends_with(" ok"), "{first}");

    // An error that the schema declares, and a failure.
    send(&mut recording, chat.protocol, chat.send, 2);
    reply(&mut recording, 2, OutcomeKind::Err(1));
    watching.line(&["Chat.send", "request 2 ", "TooLong"]);
    send(&mut recording, chat.protocol, chat.send, 3);
    let timed_out = Observation::CallFailed {
        request_id: Some(3),
        error: RuntimeError::Timeout,
    };
    recording.observe(CONNECTION, &timed_out);
    watching.line(&["Chat.send", "request 3 ", "timed out"]);

    // The peer's, which nobody waits for.
    let received = Observation::RequestReceived {
        request_id: 1,
        protocol: Some(chat.protocol),
        call: Some(chat.note),
    };
    let handled = Observation::Handled {
        request_id: 1,
        outcome: OutcomeKind::None,
    };
    recording.observe(CONNECTION, &received);
    recording.observe(CONNECTION, &handled);
    watching.line(&["served", "Chat.note", "one-way"]);

    // It ends with the process, and says what it all came to.
    drop(recording);
    drop(trace);
    let rest = watching.rest();
    assert!(rest[0].contains("connection ended"), "{rest:#?}");
    assert!(rest[1].contains(" - ended - 0 connections"), "{rest:#?}");
    let row = |name: &str| {
        let row = rest[2..].iter().find(|line| line.contains(name)).unwrap();
        row.split_whitespace().collect::<Vec<_>>()
    };
    assert_eq!(row("Chat.send")[1], "sent");
    assert_eq!(
        row("Chat.send")[8..],
        ["1", "1"],
        "one declared, one failed"
    );
    assert_eq!(row("Chat.note")[1], "served");
    assert_eq!(row("Chat.note")[8..], ["0", "0"]);
}

/// A process keeps the names it was built with, whatever the package does since.
#[test]
fn names_come_from_the_history() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let chat = Chat::new(temp.path());
    let schema = chat.project.join("src/chat.ids");
    let changed = fs::read_to_string(&schema)
        .unwrap()
        .replace("function send", "function post");
    fs::write(&schema, changed).unwrap();

    let trace = runtime.trace();
    let mut recording = trace.recording();
    open(&mut recording, chat.digest);
    let watching = runtime.watch(&chat.project);
    watching.said(&["following "]);
    send(&mut recording, chat.protocol, chat.send, 1);
    reply(&mut recording, 1, OutcomeKind::Ok);
    watching.line(&["Chat.send", "ok"]);

    // Schemas that no version has: any name would be a guess.
    let mut other = trace.recording();
    let started = Observation::HandshakeStarted {
        name: "comline.handshake@2",
        local: &Facts::new(!chat.digest, "comline.packed@1", "comline.call@3"),
        package: None,
    };
    other.observe(ConnectionId(8), &started);
    let sent = Observation::CallSent {
        request_id: 1,
        protocol: Some(chat.protocol),
        call: chat.send,
        one_way: true,
        len: 21,
    };
    other.observe(ConnectionId(8), &sent);
    let numbers = format!("protocol {} function {}", chat.protocol, chat.send);
    watching.line(&["#8", &numbers, "one-way"]);
    watching.said(&["no version of the package in"]);
}

#[test]
fn without_a_package_calls_have_their_numbers() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let trace = runtime.trace();
    let mut recording = trace.recording();
    open(&mut recording, 1);
    let watching = runtime.watch(temp.path());
    watching.said(&["following "]);
    send(&mut recording, 2, 5, 1);
    reply(&mut recording, 1, OutcomeKind::Fault);
    watching.line(&[
        "protocol 2 function 5",
        "request 1 ",
        "the peer couldn't answer",
    ]);
    watching.said(&["shown by their numbers", "--path <dir>"]);
}

/// Whichever it opens, and whenever. Each has a connection and requests with the same
/// numbers, as two versions of the runtime in one program would.
#[test]
fn all_the_traces_of_a_process_are_followed() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let (one, unused) = (runtime.trace(), runtime.trace());
    let mut first = one.recording();
    open(&mut first, 1);
    let watching = runtime.watch(temp.path());
    watching.said(&["following "]);
    send(&mut first, 2, 5, 1);
    reply(&mut first, 1, OutcomeKind::Ok);
    watching.line(&["function 5", "request 1 ", " ok"]);

    let two = runtime.trace();
    let mut second = two.recording();
    open(&mut second, 1);
    send(&mut first, 2, 5, 2);
    send(&mut second, 2, 6, 2);
    reply(&mut first, 2, OutcomeKind::Ok);
    reply(&mut second, 2, OutcomeKind::Fault);
    // The one that was just opened is found a little later.
    watching.line(&["function 5", "request 2 ", " ok"]);
    watching.line(&["function 6", "request 2 ", "the peer couldn't answer"]);

    // It goes on until the last is closed.
    drop((first, one, unused));
    watching.line(&["connection ended"]);
    send(&mut second, 2, 6, 3);
    reply(&mut second, 3, OutcomeKind::Ok);
    watching.line(&["function 6", "request 3 ", " ok"]);
    drop((second, two));
    let rest = watching.rest();
    let title = rest.iter().position(|line| line.contains(" - ended - "));
    let table = rest[title.unwrap()..].join("\n");
    assert!(table.contains("0 connections"), "{table}");
    assert!(table.contains("function 5"), "{table}");
    assert!(table.contains("function 6"), "{table}");
}

/// What a killed process leaves is its file, without the lock. Two that had the same id
/// aren't taken for one.
#[test]
fn the_last_of_a_process_that_was_killed_is_shown() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    for (request, name) in [(2, "stock"), (1, "shop")] {
        let builder = LiveTrace::builder().directory(runtime.traces());
        let trace = builder.program(name).open().unwrap();
        let mut recording = trace.recording();
        open(&mut recording, 1);
        send(&mut recording, 2, 5, request);
        reply(&mut recording, request, OutcomeKind::Ok);
        let left = runtime.traces().join(format!("1-{request}.ctrace"));
        fs::copy(trace.path(), &left).unwrap();
    }

    let output = runtime
        .command(temp.path(), &["--plain", "trace", "watch", "1"])
        .output()
        .unwrap();
    let (out, err) = (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    );
    assert!(output.status.success(), "{err}");
    assert!(err.contains("this is the last it recorded"), "{err}");
    // By when they recorded.
    let mut lines = out.lines();
    for (request, name) in [("request 2 ", "stock"), ("request 1 ", "shop")] {
        let mut from = lines.by_ref().skip_while(|line| !line.contains(request));
        assert!(from.next().unwrap().ends_with(" ok"), "{out}");
        let title = from.next().unwrap();
        assert!(title.starts_with(&format!("{name} - process ")), "{out}");
        assert!(title.contains(" - ended - "), "{out}");
    }
}

#[test]
fn which_process_has_to_be_clear() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let refused = |args: &[&str]| {
        let output = runtime.command(temp.path(), args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    };

    let err = refused(&["--plain", "trace", "watch", "1"]);
    assert!(err.contains("process 1 has no trace"), "{err}");
    assert!(err.contains("none on this machine has one now"), "{err}");

    let trace = runtime.trace();
    let this = std::process::id().to_string();
    let err = refused(&["--plain", "trace", "watch", "1"]);
    assert!(err.contains(&format!("these do: {this} ")), "{err}");

    // Another one, that runs too.
    let another = runtime.traces().join("1.ctrace");
    fs::copy(trace.path(), &another).unwrap();
    let another = fs::File::open(&another).unwrap();
    // SAFETY: it's an open file.
    let locked = unsafe {
        use std::os::fd::AsRawFd;
        libc::flock(another.as_raw_fd(), libc::LOCK_EX)
    };
    assert_eq!(locked, 0);
    let err = refused(&["--plain", "trace", "watch"]);
    assert!(err.contains("several processes can be followed"), "{err}");
    assert!(err.contains(&this), "{err}");
}

#[test]
fn there_has_to_be_a_place_for_traces() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let output = runtime
        .command(temp.path(), &["--plain", "trace", "watch"])
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(err.contains("XDG_RUNTIME_DIR"), "{err}");
}

/// On a terminal it takes the whole screen, and gives it back.
#[test]
fn a_terminal_is_drawn_on_and_put_back() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let mut session = on_terminal(runtime.command(temp.path(), &["trace", "watch"]));
    session.expect("waiting for a process").unwrap();

    // One that starts while it waits.
    let trace = runtime.trace();
    session.expect("\x1b[?1049h").unwrap();
    session.expect("running").unwrap();
    let mut recording = trace.recording();
    open(&mut recording, 1);
    send(&mut recording, 2, 5, 1);
    reply(&mut recording, 1, OutcomeKind::Ok);
    session.expect("1 connection").unwrap();
    session.expect("request 1").unwrap();

    session.send(ControlCode::EndOfText).unwrap();
    session.expect("\x1b[?1049l").unwrap();
    let (rest, code) = finish(session);
    assert_eq!(code, 0);
    assert!(rest.contains("protocol 2 function 5"), "{rest}");
}

/// `comline trace serve` on a free port, and where that is.
fn serving(runtime: &Runtime, project: &Path, more: &[&str]) -> (Watching, String) {
    let mut args = vec!["--plain", "trace", "serve", "--listen", "127.0.0.1:0"];
    args.extend(more);
    let serving = Watching::start(runtime.command(project, &args));
    let said = serving.said(&["serving http://"]);
    let (_, address) = said.split_once("http://").unwrap();
    let (address, _) = address.split_once("/metrics").unwrap();
    (serving, address.to_string())
}

/// Everything that's answered to `request`.
fn ask(address: &str, request: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(stream, "{request} HTTP/1.1\r\nHost: {address}\r\n\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

/// The metrics, once they have all of `lines`.
fn metrics(address: &str, lines: &[String]) -> String {
    let started = Instant::now();
    loop {
        let answer = ask(address, "GET /metrics");
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        let (head, text) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("text/plain; version=0.0.4"), "{head}");
        assert!(head.contains(&format!("Content-Length: {}", text.len())));
        let missing = lines.iter().find(|line| !text.lines().any(|l| l == *line));
        let Some(missing) = missing else {
            return text.to_string();
        };
        let waited = started.elapsed();
        assert!(waited < Duration::from_secs(60), "no {missing}\n{text}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn what_processes_do_is_offered_to_prometheus() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let chat = Chat::new(temp.path());
    let package = chat.project.to_str().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let (serving, address) = serving(&runtime, elsewhere.path(), &["--package", package]);
    let program = std::env::current_exe().unwrap();
    let program = program.file_name().unwrap().to_str().unwrap();
    let program = format!("program=\"{program}\"");

    // One that starts after it, with a call for each way to end.
    let trace = runtime.trace();
    serving.said(&["following "]);
    let mut recording = trace.recording();
    open(&mut recording, chat.digest);
    for (request, outcome) in (0..).zip([
        OutcomeKind::Ok,
        OutcomeKind::Ok,
        OutcomeKind::Err(0),
        OutcomeKind::Fault,
    ]) {
        send(&mut recording, chat.protocol, chat.send, request);
        reply(&mut recording, request, outcome);
    }
    let send = format!("{program},side=\"sent\",protocol=\"Chat\",call=\"send\"");
    let calls = [
        format!("comline_calls_total{{{send},outcome=\"ok\"}} 2"),
        format!("comline_calls_total{{{send},outcome=\"error\"}} 1"),
        format!("comline_calls_total{{{send},outcome=\"failed\"}} 1"),
        format!("comline_call_duration_seconds_count{{{send}}} 4"),
        format!("comline_calls_started_total{{{program}}} 4"),
    ];
    let running = [
        format!("comline_processes{{{program}}} 1"),
        format!("comline_connections{{{program}}} 1"),
    ];
    metrics(&address, &[&calls[..], &running[..]].concat());

    // It counts on once the process ended.
    drop(recording);
    drop(trace);
    serving.said(&[" ended"]);
    let ended = [
        format!("comline_processes{{{program}}} 0"),
        format!("comline_connections{{{program}}} 0"),
    ];
    metrics(&address, &[&calls[..], &ended[..]].concat());

    let head = ask(&address, "HEAD /metrics?all");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.ends_with("\r\n\r\n"), "{head}");
    assert!(ask(&address, "GET /").contains("see /metrics"));
    assert!(ask(&address, "GET /metric").starts_with("HTTP/1.1 404 "));
    assert!(ask(&address, "POST /metrics").starts_with("HTTP/1.1 405 "));
}

/// Two of one executable are two programs, when they say so.
#[test]
fn programs_go_by_the_names_they_give_themselves() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let named = |name: &str| {
        let builder = LiveTrace::builder().directory(runtime.traces());
        builder.program(name).open().unwrap()
    };
    let (_shop, _stock) = (named("shop"), named("stock \"2\"\x1b[2J"));
    let (serving, address) = serving(&runtime, temp.path(), &[]);
    serving.said(&["following stock \"2\"?[2J (process "]);
    let processes = [
        "comline_processes{program=\"shop\"} 1".to_string(),
        "comline_processes{program=\"stock \\\"2\\\"?[2J\"} 1".to_string(),
    ];
    metrics(&address, &processes);
}

/// As a trace is that was made before they had names.
#[test]
fn a_program_without_a_name_goes_by_its_executable() {
    use std::os::unix::fs::FileExt;

    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let trace = LiveTrace::builder().directory(runtime.traces());
    let trace = trace.program("shop").open().unwrap();
    // The length of its name.
    let file = fs::File::options().write(true).open(trace.path()).unwrap();
    file.write_all_at(&[0; 2], 68).unwrap();

    let program = std::env::current_exe().unwrap();
    let program = program.file_name().unwrap().to_str().unwrap();
    let watching = runtime.watch(temp.path());
    watching.said(&[&format!("following {program} (process ")]);
}

/// A system service has no runtime directory, and neither may who follows it.
#[test]
fn processes_can_record_in_another_directory() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let elsewhere = runtime.0.path().join("shop");
    let directory = elsewhere.to_str().unwrap();
    let trace = LiveTrace::builder().directory(&elsewhere);
    let _trace = trace.program("shop").open().unwrap();

    for command in [&["watch"][..], &["serve", "--listen", "127.0.0.1:0"]] {
        let args = [&["--plain", "trace"], command, &["--directory", directory]].concat();
        let mut command = runtime.command(temp.path(), &args);
        command.env_remove("XDG_RUNTIME_DIR");
        Watching::start(command).said(&["following shop (process "]);
    }
}

/// The dashboard asks only for what's there.
#[test]
fn the_dashboard_shows_what_is_offered() {
    let output = comline_cmd().args(["trace", "dashboard"]).output().unwrap();
    assert!(output.status.success());
    let dashboard: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(dashboard["title"], "Comline");

    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let trace = runtime.trace();
    let mut recording = trace.recording();
    open(&mut recording, 1);
    send(&mut recording, 2, 5, 1);
    reply(&mut recording, 1, OutcomeKind::Ok);
    let (serving, address) = serving(&runtime, temp.path(), &[]);
    serving.said(&["following "]);
    serving.said(&["shown by their numbers", "--package <dir>"]);
    let offered = metrics(&address, &[]);

    let mut asked = 0;
    for panel in dashboard["panels"].as_array().unwrap() {
        for target in panel["targets"].as_array().unwrap() {
            let query = target["expr"].as_str().unwrap();
            let words = query.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            for metric in words.filter(|word| word.starts_with("comline_")) {
                asked += 1;
                let sample = format!("\n{metric}{{");
                assert!(offered.contains(&sample), "{metric}\n{offered}");
            }
        }
    }
    assert!(asked >= 12, "{asked}");
}

/// Not a test, but what those of `run` start.
#[test]
#[ignore = "a program that other tests run"]
fn a_program() {
    let Ok(does) = std::env::var("COMLINE_TEST_PROGRAM") else {
        return;
    };
    let trace = || {
        let trace = LiveTrace::builder().open_from_env().unwrap();
        trace.expect("it's asked for")
    };
    let call = |trace: &LiveTrace, request| {
        let mut recording = trace.recording();
        open(&mut recording, 1);
        send(&mut recording, 2, 5, request);
        reply(&mut recording, request, OutcomeKind::Ok);
        recording
    };
    let wait = || {
        std::io::stdin().read_line(&mut String::new()).unwrap();
    };

    match does.as_str() {
        "calls" => {
            let trace = trace();
            let recording = call(&trace, 1);
            println!("\nprinted");
            eprintln!("\ncomplained");
            wait();
            drop((recording, trace));
            std::process::exit(7);
        }
        "serves" => {
            let trace = trace();
            let _recording = call(&trace, 1);
            println!("\nready");
            loop {
                thread::sleep(Duration::from_secs(1));
            }
        }
        "crashes" => {
            let trace = trace();
            let _recording = call(&trace, 1);
            std::process::abort();
        }
        "has several traces" => {
            let (_unused, one) = (trace(), trace());
            let _first = call(&one, 1);
            wait();
            let two = trace();
            let _second = call(&two, 2);
            wait();
        }
        // Until there's a file with its name.
        "waits" => {
            let trace = trace();
            let _recording = call(&trace, 1);
            let name = std::env::var("COMLINE_TRACE_NAME").unwrap();
            while !Path::new(&name).exists() {
                thread::sleep(Duration::from_millis(10));
            }
        }
        _ => {}
    }
}

/// The command keeps its own output and exit code, and nothing of it is left.
#[test]
fn a_command_is_followed_from_its_first_call() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let mut running = Watching::start(runtime.run(temp.path(), &["--plain"], "calls"));
    running.line(&["printed"]);
    running.said(&["protocol 2 function 5", "request 1 ", " ok"]);
    running.go();
    running.said(&["shop - process ", " - ended - 0 connections"]);
    running.said(&["protocol 2 function 5", "sent"]);
    assert_eq!(running.code(), Some(7));
    let more: Vec<String> = running.out.iter().collect();
    assert!(!more.iter().any(|line| line.contains("function 5")));
    assert_eq!(runtime.left(), [] as [PathBuf; 0]);
}

/// As with `cargo run`, or a script.
#[test]
fn what_the_command_starts_is_followed() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let this = std::env::current_exe().unwrap();
    let mut command = runtime.command(temp.path(), &["--plain", "trace", "run", "sh", "-c"]);
    let script = "\"$0\" --exact trace::a_program --ignored --nocapture; exit 3";
    command.arg(script).arg(this);
    command.env("COMLINE_TEST_PROGRAM", "calls");
    let mut running = Watching::start(command);
    running.said(&["request 1 ", " ok"]);
    running.go();
    running.said(&[" - ended - "]);
    assert_eq!(running.code(), Some(3));
}

/// Below what the command prints, until Ctrl-C ends both.
#[test]
fn a_commands_calls_are_drawn_below_its_output() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let mut session = on_terminal(runtime.run(temp.path(), &[], "serves"));
    session.expect("\x1b[?25l").unwrap();
    session.expect("ready").unwrap();
    session.expect("1 connection").unwrap();
    session.expect("request 1").unwrap();

    session.send(ControlCode::EndOfText).unwrap();
    session.expect("ended").unwrap();
    session.expect("\x1b[?25h").unwrap();
    let (rest, code) = finish(session);
    assert_eq!(code, 128 + libc::SIGINT, "{rest}");
    assert!(!rest.contains("was killed"), "{rest}");
    assert_eq!(runtime.left(), [] as [PathBuf; 0]);
}

/// What only `comline` is sent, unlike Ctrl-C on a terminal.
#[test]
fn a_command_is_stopped_with_its_run() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let mut running = Watching::start(runtime.run(temp.path(), &["--plain"], "serves"));
    running.said(&["request 1 "]);
    // SAFETY: it's this test's own, and still there.
    unsafe { libc::kill(running.child.id() as libc::pid_t, libc::SIGTERM) };
    running.said(&[" - ended - "]);
    assert_eq!(running.code(), Some(128 + libc::SIGTERM));
    assert_eq!(runtime.left(), [] as [PathBuf; 0]);
}

/// The newest three, so that a program that keeps crashing doesn't fill the memory.
#[test]
fn the_traces_of_commands_that_crash_are_kept() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let mut show = String::new();
    for _ in 0..4 {
        let mut command = runtime.run(temp.path(), &["--plain"], "crashes");
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(128 + libc::SIGABRT));
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(err.contains("request 1 "), "{err}");
        assert!(err.contains("was killed (signal: 6 (SIGABRT)"), "{err}");
        let told = err.lines().find(|line| line.contains("without closing"));
        let told = told.unwrap_or_else(|| panic!("{err}"));
        assert!(told.starts_with("shop (process "), "{told}");
        show = told.split('`').nth(1).unwrap().to_string();
    }
    assert_eq!(runtime.left().len(), 3);

    let mut args = vec!["--plain"];
    args.extend(show.split(' ').skip(1));
    let output = runtime.command(temp.path(), &args).output().unwrap();
    assert!(output.status.success(), "{show}");
    let out = String::from_utf8(output.stdout).unwrap();
    assert!(out.contains("request 1 "), "{out}");
}

#[test]
fn one_process_of_a_run_is_shown_at_a_time() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let mut command = runtime.command(temp.path(), &["--plain", "trace", "run", "sh", "-c"]);
    let program = "\"$0\" --exact trace::a_program --ignored --nocapture";
    let script =
        format!("COMLINE_TRACE_NAME=shop {program} & COMLINE_TRACE_NAME=stock {program}; wait");
    command.arg(script).arg(std::env::current_exe().unwrap());
    command.env("COMLINE_TEST_PROGRAM", "waits");
    let mut running = Watching::start(command);
    let other = running.said(&["records too: `comline trace watch "]);
    let (first, second) = match other.contains("shop (process ") {
        true => ("stock", "shop"),
        false => ("shop", "stock"),
    };
    for name in [first, second] {
        fs::write(temp.path().join(name), "").unwrap();
        running.said(&[&format!("{name} - process "), " - ended - "]);
        running.said(&["function 5"]);
        if name == first {
            // It's only shown if it still runs then.
            running.said(&["following ", second]);
        }
    }
    assert_eq!(running.code(), Some(0));
}

#[test]
fn all_the_traces_of_a_commands_process_are_shown() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let command = runtime.run(temp.path(), &["--plain"], "has several traces");
    let mut running = Watching::start(command);
    let mut said = running.said_until(&["request 1 ", " ok"]);
    running.go();
    said.extend(running.said_until(&["request 2 ", " ok"]));
    running.go();
    said.extend(running.said_until(&["shop - process ", " - ended - "]));
    assert_eq!(running.code(), Some(0));

    let of_others = said.iter().filter(|line| line.contains("records too"));
    assert_eq!(of_others.count(), 0, "{said:#?}");
    let followed = said.iter().filter(|line| line.contains("following "));
    assert_eq!(followed.count(), 1, "{said:#?}");
}

#[test]
fn a_command_that_records_nothing_is_told_how() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let mut command = runtime.run(temp.path(), &["--plain"], "nothing");
    let output = command.output().unwrap();
    assert!(output.status.success());
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(err.contains("nothing recorded its connections"), "{err}");
    assert!(err.contains("`FromEnv`"), "{err}");
}

#[test]
fn a_command_that_isnt_there_is_told_of() {
    let (temp, runtime) = (tempfile::tempdir().unwrap(), Runtime::new());
    let args = [
        "--plain",
        "trace",
        "run",
        "--",
        "./no-such-server",
        "--port",
    ];
    let output = runtime.command(temp.path(), &args).output().unwrap();
    assert_eq!(output.status.code(), Some(127));
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(err.contains("failed to start `./no-such-server`"), "{err}");
    assert_eq!(runtime.left(), [] as [PathBuf; 0]);
}
