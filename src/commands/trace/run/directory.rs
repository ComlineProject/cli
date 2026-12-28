//! The directory where the programs of one run put their traces. What's there was
//! started by the run, however many steps away.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use comline_trace::live::{traces, Live};

use crate::commands::trace::find::process;
use crate::trace::view::Process;

/// What its name starts with, before the id of the process that made it.
const PREFIX: &str = "comline-run-";

/// How many runs' directories stay for what killed programs left there: the newest.
const KEPT: usize = 3;

/// How many names to try.
const NAMES: u32 = 64;

pub struct Directory {
    path: PathBuf,

    /// The directory itself, locked for as long as the run goes on.
    lock: File,

    news: Option<News>,

    /// The traces that were there the last time, by their files' numbers.
    seen: HashSet<u64>,

    /// Whether any trace was made there.
    pub used: bool,
}

/// A process with a trace that's still there at the end.
pub struct Left {
    pub process: Process,
    pub running: bool,
}

impl Directory {
    /// A new one in `parent`, which is made if it isn't there.
    pub fn create(parent: &Path) -> io::Result<Self> {
        let mut private = DirBuilder::new();
        private.mode(0o700).recursive(true).create(parent)?;
        private.recursive(false);
        // Programs are only told of absolute ones.
        let parent = fs::canonicalize(parent)?;

        let this = std::process::id();
        for number in 0..NAMES {
            let name = match number {
                0 => format!("{PREFIX}{this}"),
                _ => format!("{PREFIX}{this}-{number}"),
            };
            let path = parent.join(name);
            match private.create(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
            // Another run that cleans up may have been quicker.
            if let Some(lock) = hold(&path)? {
                return Ok(Self {
                    news: News::of(&path),
                    path,
                    lock,
                    seen: HashSet::new(),
                    used: false,
                });
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The traces that are new, once there are some, or after `time`.
    pub fn arrived(&mut self, time: Duration) -> Vec<Live> {
        match &self.news {
            Some(news) => {
                if !news.wait(time) {
                    return Vec::new();
                }
                self.used = true;
            }
            None => std::thread::sleep(time),
        }

        let mut there = HashSet::new();
        let mut arrived = Vec::new();
        for path in traces(&self.path).unwrap_or_default() {
            // One can be gone again already.
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            there.insert(metadata.ino());
            if self.seen.contains(&metadata.ino()) {
                continue;
            }
            self.used = true;
            arrived.extend(Live::open(&path));
        }
        self.seen = there;
        arrived.sort_by_key(|live| live.region().header().started_unix);
        arrived
    }

    /// Done with it: it's removed, unless a process still records there or, to
    /// `keep` them, some that ended left their traces. Which those are.
    pub fn close(self, keep: bool) -> Vec<Left> {
        let paths = traces(&self.path).unwrap_or_default();
        let lives = paths.iter().flat_map(|path| Live::open(path));
        let mut left: Vec<Left> = lives
            .map(|live| Left {
                process: process(&live),
                running: live.is_running(),
            })
            .collect();
        left.retain(|left| left.running || keep);
        // The traces of one are next to each other.
        left.dedup_by_key(|left| left.process.id);

        if left.is_empty() {
            let _ = remove(&self.path);
        }
        drop(self.lock);
        if let Some(parent) = self.path.parent() {
            let _ = clean(parent);
        }
        left
    }
}

/// The directory at `path`, locked. `None` when it isn't there any more.
fn hold(path: &Path) -> io::Result<Option<File>> {
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    let directory = match File::open(path) {
        Err(error) if gone(&error) => return Ok(None),
        directory => directory?,
    };
    directory.lock()?;

    let named = match fs::symlink_metadata(path) {
        Err(error) if gone(&error) => return Ok(None),
        named => named?,
    };
    let held = directory.metadata()?;
    let same = (held.dev(), held.ino()) == (named.dev(), named.ino());
    Ok(same.then_some(directory))
}

/// Remove what runs that are over left in `parent`, but for the newest few with
/// something in them.
fn clean(parent: &Path) -> io::Result<()> {
    let mut over = Vec::new();
    for entry in fs::read_dir(parent)? {
        let path = entry?.path();
        if is_a_runs(&path) {
            over.extend(is_over(&path).map(|(made, lock)| (made, path, lock)));
        }
    }
    over.sort_by_key(|(made, ..)| Reverse(*made));

    let mut kept = 0;
    for (_, path, _lock) in over {
        if kept < KEPT && !traces(&path)?.is_empty() {
            kept += 1;
        } else {
            let _ = remove(&path);
        }
    }
    Ok(())
}

fn is_a_runs(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    let number = name.and_then(|name| name.strip_prefix(PREFIX));
    number.is_some_and(|number| {
        number.starts_with(|c: char| c.is_ascii_digit())
            && number.chars().all(|c| c.is_ascii_digit() || c == '-')
    })
}

/// When the last trace came to a run's directory and the directory, locked, unless
/// the run goes on or something still records there.
fn is_over(path: &Path) -> Option<(std::time::SystemTime, File)> {
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    directory.try_lock().ok()?;
    let mut lives = traces(path)
        .ok()?
        .into_iter()
        .flat_map(|path| Live::open(&path));
    if lives.any(|live| live.is_running()) {
        return None;
    }
    let made = directory.metadata().ok()?.modified().ok()?;
    Some((made, directory))
}

/// Remove a run's directory. With anything but traces in it, it stays as it is.
fn remove(directory: &Path) -> io::Result<()> {
    let traces = traces(directory)?;
    if fs::read_dir(directory)?.count() != traces.len() {
        return Err(io::ErrorKind::DirectoryNotEmpty.into());
    }
    for trace in traces {
        fs::remove_file(trace)?;
    }
    fs::remove_dir(directory)
}

/// Tells when a trace is made. A program can be done in less than the time between
/// two looks at the directory.
struct News(OwnedFd);

impl News {
    /// `None` when the system has no more of these to give.
    fn of(directory: &Path) -> Option<Self> {
        let directory = CString::new(directory.as_os_str().as_bytes()).ok()?;
        // SAFETY: it takes any flags, and gives a file that nothing else owns.
        let notify = unsafe {
            match libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) {
                -1 => return None,
                notify => OwnedFd::from_raw_fd(notify),
            }
        };
        // SAFETY: both are valid for the call.
        let watched = unsafe {
            libc::inotify_add_watch(notify.as_raw_fd(), directory.as_ptr(), libc::IN_CREATE)
        };
        (watched != -1).then_some(Self(notify))
    }

    /// Wait for a trace, for `time` at most. Whether there was one.
    fn wait(&self, time: Duration) -> bool {
        let mut waited = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = libc::c_int::try_from(time.as_millis()).unwrap_or(libc::c_int::MAX);
        // SAFETY: it's one, as it says.
        if unsafe { libc::poll(&mut waited, 1, millis) } < 1 {
            return false;
        }

        // Which it was, the directory says.
        let mut told = false;
        let mut events = [0_u8; 4096];
        // SAFETY: it writes no more than there's room for.
        while unsafe { libc::read(waited.fd, events.as_mut_ptr().cast(), events.len()) } > 0 {
            told = true;
        }
        told
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever else is there isn't this command's to remove.
    #[test]
    fn only_runs_directories_are_cleaned_up() {
        for name in ["comline-run-4242", "comline-run-4242-1"] {
            assert!(is_a_runs(&Path::new("/run").join(name)), "{name}");
        }
        for name in [
            "comline-run-",
            "comline-run-last",
            "comline-run--1",
            "run-1",
        ] {
            assert!(!is_a_runs(&Path::new("/run").join(name)), "{name}");
        }
    }

    #[test]
    fn runs_that_are_over_leave_the_newest_with_traces() {
        let parent = tempfile::tempdir().unwrap();
        let run = |number: u32| parent.path().join(format!("{PREFIX}{number}"));
        for number in 0..7 {
            fs::create_dir(run(number)).unwrap();
        }
        fs::write(run(0).join("notes"), "mine").unwrap();
        for number in 0..6 {
            // Nothing holds it.
            fs::write(run(number).join("1.ctrace"), "").unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        let goes_on = hold(&run(1)).unwrap().unwrap();

        clean(parent.path()).unwrap();
        assert!(run(0).join("1.ctrace").exists(), "there's more in it");
        assert!(run(1).join("1.ctrace").exists(), "it goes on");
        assert!(!run(2).exists(), "three are newer");
        for number in 3..6 {
            assert!(run(number).join("1.ctrace").exists(), "{number}");
        }
        assert!(!run(6).exists(), "nothing was in it");
        drop(goes_on);
    }
}
