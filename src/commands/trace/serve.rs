//! `comline trace serve`: what every process that records does, for Prometheus to
//! collect.
//!
//! One thread reads the records and adds them up. Whoever asks is answered from
//! another, so that a slow one never holds up the reading.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use comline_trace::live::Live;
use miette::{IntoDiagnostic, Result, WrapErr};

use super::find::{
    catch_interrupts, directory, interrupted, package, paths, process, LOOK_EVERY, READ_EVERY,
};
use crate::commands::locate;
use crate::trace::metrics::{Metrics, Seen, CONTENT_TYPE};
use crate::trace::names::Names;
use crate::trace::watch::{open_connections, Reader, Watch};
use crate::ui;

/// How many are answered at the same time.
const ANSWERED: usize = 16;

/// How long one may take to ask, and the most it may say.
const PATIENCE: Duration = Duration::from_secs(5);
const REQUEST: usize = 8 * 1024;

pub fn run(
    work_dir: &Path,
    config: Option<&Path>,
    listen: SocketAddr,
    packages: Vec<PathBuf>,
    traces: Option<PathBuf>,
) -> Result<()> {
    let directory = directory(traces)?;
    let packages = match packages.is_empty() {
        true => package(work_dir, config)?.into_iter().collect(),
        false => packages
            .iter()
            .map(|dir| Ok(locate(dir, None)?.package))
            .collect::<Result<Vec<_>>>()?,
    };
    let listener = TcpListener::bind(listen)
        .into_diagnostic()
        .wrap_err_with(|| format!("failed to listen on {listen}"))?;
    let address = listener.local_addr().into_diagnostic()?;
    catch_interrupts();

    let metrics = Arc::new(Mutex::new(Metrics::default()));
    let offered = metrics.clone();
    thread::spawn(move || offer(&listener, &offered));
    ui::note(format!(
        "serving http://{address}/metrics — press Ctrl-C to stop"
    ));
    if !address.ip().is_loopback() {
        ui::warn("whoever can reach this machine can read what its programs call, and how often");
    }

    let mut reading = Reading {
        directory,
        names: Rc::new(RefCell::new(Names::new(packages))),
        followed: BTreeMap::new(),
        told: HashSet::new(),
    };
    let mut looked: Option<Instant> = None;
    while !interrupted() {
        if looked.is_none_or(|looked| looked.elapsed() >= LOOK_EVERY) {
            reading.look(&metrics)?;
            looked = Some(Instant::now());
        }
        reading.read(&metrics);
        sleep(READ_EVERY);
    }
    Ok(())
}

fn lock(metrics: &Mutex<Metrics>) -> MutexGuard<'_, Metrics> {
    metrics.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------- reading ----------

struct Reading {
    directory: PathBuf,
    names: Rc<RefCell<Names>>,

    /// By their files.
    followed: BTreeMap<PathBuf, Followed>,

    /// What was said already, and isn't said again.
    told: HashSet<String>,
}

struct Followed {
    live: Live,
    reader: Reader,
    watch: Watch,
    program: String,

    /// Who it is, to tell.
    shown: String,
}

impl Reading {
    /// Finds the processes that started, takes what all of them counted, and lets go
    /// of those that ended.
    fn look(&mut self, metrics: &Mutex<Metrics>) -> Result<()> {
        for path in paths(&self.directory)? {
            if self.followed.contains_key(&path) {
                continue;
            }
            let live = match Live::open(&path) {
                Ok(live) if live.is_running() => live,
                // It ended, now or long ago.
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    self.tell(format!("can't read `{}`: {error}", path.display()));
                    continue;
                }
            };
            let process = process(&live);
            let shown = process.to_string();
            ui::note(format!("following {shown}"));
            let mut watch = Watch::new(self.names.clone());
            let followed = Followed {
                reader: watch.follow(live.region()),
                live,
                watch,
                program: process.name.unwrap_or_else(|| "unknown".into()),
                shown,
            };
            self.followed.insert(path, followed);
        }

        // Asked before the last read, so that nothing is left unread.
        let followed = self.followed.iter();
        let ended = followed.filter(|(_, followed)| !followed.live.is_running());
        let ended: HashSet<PathBuf> = ended.map(|(path, _)| path.clone()).collect();
        self.read(metrics);
        let seen = self.followed.iter().map(|(path, followed)| {
            let region = followed.live.region();
            Seen {
                program: &followed.program,
                totals: region.totals(),
                connections: open_connections(region),
                ended: ended.contains(path),
            }
        });
        let seen: Vec<Seen> = seen.collect();
        lock(metrics).tell(seen);

        for path in ended {
            if let Some(followed) = self.followed.remove(&path) {
                ui::note(format!("{} ended", followed.shown));
            }
        }
        Ok(())
    }

    fn read(&mut self, metrics: &Mutex<Metrics>) {
        let mut unnamed = Vec::new();
        for followed in self.followed.values_mut() {
            let trace = (followed.live.region(), &mut followed.reader);
            let events = followed.watch.read([trace]);
            if !events.is_empty() {
                lock(metrics).add(&followed.program, &events);
            }
            if followed.watch.unnamed() {
                unnamed.push(followed.program.clone());
            }
        }
        for program in unnamed {
            self.tell(format!(
                "some of {program}'s calls are shown by their numbers: pass `--package <dir>` \
                 with the package they're from, at the version it was built with"
            ));
        }
    }

    fn tell(&mut self, what: String) {
        if !self.told.contains(&what) {
            ui::warn(&what);
            self.told.insert(what);
        }
    }
}

// ---------- answering ----------

fn offer(listener: &TcpListener, metrics: &Arc<Mutex<Metrics>>) {
    let answered = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Out of files, most likely, which takes a moment to pass.
            sleep(Duration::from_millis(100));
            continue;
        };
        if answered.load(Ordering::Acquire) >= ANSWERED {
            continue;
        }
        answered.fetch_add(1, Ordering::AcqRel);
        let (count, metrics) = (answered.clone(), metrics.clone());
        thread::spawn(move || {
            // Whoever left before the end has nothing to be told.
            let _ = answer(stream, &metrics);
            count.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

fn answer(mut stream: TcpStream, metrics: &Mutex<Metrics>) -> io::Result<()> {
    stream.set_write_timeout(Some(PATIENCE))?;
    let request = request(&mut stream)?;
    let mut words = request.lines().next().unwrap_or_default().split(' ');
    let (method, target) = (words.next(), words.next().unwrap_or_default());
    let path = target.split('?').next().unwrap_or_default();

    const TEXT: &str = "text/plain; charset=utf-8";
    let (status, kind, body) = match (method, path) {
        (Some("GET" | "HEAD"), "/metrics") => ("200 OK", CONTENT_TYPE, lock(metrics).text()),
        (Some("GET" | "HEAD"), "/") => (
            "200 OK",
            TEXT,
            "comline trace serve: see /metrics\n".to_string(),
        ),
        (Some("GET" | "HEAD"), _) => ("404 Not Found", TEXT, "see /metrics\n".to_string()),
        _ => (
            "405 Method Not Allowed",
            TEXT,
            "only GET and HEAD\n".to_string(),
        ),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if method != Some("HEAD") {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()
}

/// All that's asked, up to the empty line that ends it.
fn request(stream: &mut TcpStream) -> io::Result<String> {
    let started = Instant::now();
    let mut asked = Vec::new();
    let mut some = [0; 1024];
    while !asked.windows(4).any(|end| end == b"\r\n\r\n") {
        let left = PATIENCE.saturating_sub(started.elapsed());
        if left.is_zero() || asked.len() > REQUEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut some)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            read => asked.extend_from_slice(&some[..read]),
        }
    }
    Ok(String::from_utf8_lossy(&asked).into_owned())
}
