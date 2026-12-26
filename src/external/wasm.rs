//! Runs a `.wasm` generator in wasmi, an interpreter: nothing is compiled to
//! machine code, so a generator starts at once.
//!
//! The guest gets WASI preview 1's stdio, clocks, random numbers and
//! `argv[0]`. Every other call of it answers with an error, as it would for a
//! file or a socket that isn't there: there are no directories, no environment
//! and no network to reach.

use std::time::SystemTime;

use comline_core::package::build::cas::storage::Hash;
use wasmi::errors::HostError;
use wasmi::{
    Caller, Config, Engine, Error, Extern, ExternType, Linker, Module, Store, StoreLimits,
    StoreLimitsBuilder, TypedResumableCall, Val, ValType,
};

use super::*;

const WASI: &str = "wasi_snapshot_preview1";

/// The fuel the guest gets between two looks at the clock. A unit is about
/// one instruction, so this is a fraction of a second.
const FUEL_SLICE: u64 = 20_000_000;

/// How deep the guest's calls may nest, and how much their values may take.
/// wasmi keeps both on the heap, so neither can overflow the CLI's own stack.
const CALL_DEPTH: usize = 50_000;
const VALUE_STACK: usize = 16 * 1024 * 1024;

/// A validated module, run once per call.
pub struct Compiled {
    engine: Engine,
    module: Module,
    /// Of the bytes it was made from.
    pub hash: Hash,
}

struct State {
    name: String,
    input: Vec<u8>,
    /// How much of `input` the guest has read.
    read: usize,
    stdout: Capped,
    stderr: Capped,
    limits: StoreLimits,
    started: Instant,
    deadline: Instant,
}

/// The guest's time was up while it waited in a host call.
#[derive(Debug)]
struct TimedOut;

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("out of time")
    }
}

impl HostError for TimedOut {}

impl Compiled {
    pub fn new(path: &Path) -> std::result::Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("couldn't read it: {e}"))?;
        Compiled::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> std::result::Result<Self, String> {
        let mut config = Config::default();
        config
            // The wall-time limit: the guest pauses each time its fuel runs
            // out, and goes on only while there is time left.
            .consume_fuel(true)
            .set_max_recursion_depth(CALL_DEPTH)
            .set_max_stack_height(VALUE_STACK);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes)
            .map_err(|e| format!("isn't a WebAssembly module wasmi can run: {e}"))?;
        Ok(Compiled {
            engine,
            module,
            hash: Hash::from_bytes(bytes),
        })
    }

    /// Runs the module's `_start` with `input` on stdin, and returns its
    /// stdout once it exits successfully.
    pub fn run(
        &self,
        name: &str,
        input: &[u8],
        timeout: Duration,
    ) -> std::result::Result<Vec<u8>, String> {
        let stdout = Capped::new(STDOUT_CAP);
        let stderr = Capped::new(STDERR_CAP);
        let started = Instant::now();
        let mut store = Store::new(
            &self.engine,
            State {
                name: name.to_string(),
                input: input.to_vec(),
                read: 0,
                stdout: stdout.clone(),
                stderr: stderr.clone(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(WASM_MEMORY)
                    .instances(1)
                    .build(),
                started,
                deadline: started + timeout,
            },
        );
        store.limiter(|s| &mut s.limits);

        let result = start(&mut store, &self.module);
        show_stderr(name, &stderr.take(), stderr.over());
        if stdout.over() {
            return Err(too_much_output());
        }
        match result {
            Ok(()) => Ok(stdout.take()),
            Err(e) => match e.i32_exit_status() {
                Some(0) => Ok(stdout.take()),
                Some(code) => Err(format!("exited with code {code}; nothing was written")),
                None if e.downcast_ref::<TimedOut>().is_some() => Err(timed_out(timeout)),
                None => Err(format!("failed: {e}; nothing was written")),
            },
        }
    }
}

/// Runs `_start` to its end, a slice of fuel at a time.
fn start(store: &mut Store<State>, module: &Module) -> std::result::Result<(), Error> {
    let mut linker = Linker::new(module.engine());
    wasi(&mut linker, module)?;
    store.set_fuel(FUEL_SLICE)?;
    let instance = linker.instantiate_and_start(&mut *store, module)?;
    let start = instance.get_typed_func::<(), ()>(&*store, "_start")?;
    let mut call = start.call_resumable(&mut *store, ())?;
    loop {
        call = match call {
            TypedResumableCall::Finished(()) => return Ok(()),
            // Only `proc_exit` and a wait past the deadline stop the guest.
            TypedResumableCall::HostTrap(stopped) => {
                return Err(match stopped.host_error().i32_exit_status() {
                    Some(code) => Error::i32_exit(code),
                    None => Error::host(TimedOut),
                })
            }
            TypedResumableCall::OutOfFuel(paused) => {
                if Instant::now() >= store.data().deadline {
                    return Err(Error::host(TimedOut));
                }
                store.set_fuel(FUEL_SLICE.max(paused.required_fuel()))?;
                paused.resume(&mut *store)?
            }
        };
    }
}

/// A WASI error number.
type Errno = i32;
const SUCCESS: Errno = 0;
const BADF: Errno = 8;
const FAULT: Errno = 21;
const INVAL: Errno = 28;
const IO: Errno = 29;
const NOSYS: Errno = 52;
const SPIPE: Errno = 70;

type Wasi<T = ()> = std::result::Result<T, Errno>;

/// The guest's memory. Every access is checked against its size.
struct Memory<'a>(&'a mut [u8]);

impl Memory<'_> {
    fn slice(&mut self, at: u32, len: u32) -> Wasi<&mut [u8]> {
        let at = at as usize;
        let end = at.checked_add(len as usize).ok_or(FAULT)?;
        self.0.get_mut(at..end).ok_or(FAULT)
    }

    fn read<const N: usize>(&mut self, at: u32) -> Wasi<[u8; N]> {
        Ok(self.slice(at, N as u32)?.try_into().expect("N bytes"))
    }

    fn u32(&mut self, at: u32) -> Wasi<u32> {
        self.read(at).map(u32::from_le_bytes)
    }

    fn u64(&mut self, at: u32) -> Wasi<u64> {
        self.read(at).map(u64::from_le_bytes)
    }

    fn write(&mut self, at: u32, bytes: &[u8]) -> Wasi {
        self.slice(at, bytes.len() as u32)?.copy_from_slice(bytes);
        Ok(())
    }

    /// The `i`th buffer of a list of (pointer, length) pairs.
    fn buffer(&mut self, list: u32, i: u32) -> Wasi<&mut [u8]> {
        let entry = offset(list, i, 8)?;
        let (at, len) = (self.u32(entry)?, self.u32(offset(entry, 1, 4)?)?);
        self.slice(at, len)
    }
}

/// Where entry `i` of a list of `size`-byte entries at `at` is.
fn offset(at: u32, i: u32, size: u32) -> Wasi<u32> {
    i.checked_mul(size)
        .and_then(|o| at.checked_add(o))
        .ok_or(FAULT)
}

/// Runs `f` on the guest's memory and state, and returns its error number.
fn host(mut caller: Caller<'_, State>, f: impl FnOnce(Memory, &mut State) -> Wasi) -> Errno {
    let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory) else {
        return FAULT;
    };
    let (bytes, state) = memory.data_and_store_mut(&mut caller);
    match f(Memory(bytes), state) {
        Ok(()) => SUCCESS,
        Err(errno) => errno,
    }
}

impl State {
    /// What the clock `id` says, in nanoseconds.
    fn clock(&self, id: u32) -> Wasi<u64> {
        let time = match id {
            0 => SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default(),
            1 => self.started.elapsed(),
            _ => return Err(INVAL),
        };
        Ok(time.as_nanos() as u64)
    }
}

/// Defines the WASI calls the guest may make.
fn wasi(linker: &mut Linker<State>, module: &Module) -> std::result::Result<(), Error> {
    type C<'a> = Caller<'a, State>;

    // First an error for each WASI call this module imports: files,
    // directories and sockets, none of which exist here. The calls that do
    // something replace theirs below.
    linker.allow_shadowing(true);
    for import in module.imports().filter(|i| i.module() == WASI) {
        let (name, ExternType::Func(ty)) = (import.name(), import.ty()) else {
            continue;
        };
        if ty.results() != [ValType::I32] {
            continue;
        }
        let errno = match name.split('_').next() {
            Some("fd" | "path" | "sock") => BADF,
            _ => NOSYS,
        };
        linker.func_new(WASI, name, ty.clone(), move |_, _, results| {
            results[0] = Val::I32(errno);
            Ok(())
        })?;
    }

    linker.func_wrap(WASI, "args_sizes_get", |c: C, count: u32, size: u32| {
        host(c, |mut m, s| {
            m.write(count, &1u32.to_le_bytes())?;
            m.write(size, &(s.name.len() as u32 + 1).to_le_bytes())
        })
    })?;
    linker.func_wrap(WASI, "args_get", |c: C, list: u32, text: u32| {
        host(c, |mut m, s| {
            m.write(list, &text.to_le_bytes())?;
            m.write(text, &[s.name.as_bytes(), b"\0"].concat())
        })
    })?;
    linker.func_wrap(WASI, "environ_sizes_get", |c: C, count: u32, size: u32| {
        host(c, |mut m, _| {
            m.write(count, &[0; 4])?;
            m.write(size, &[0; 4])
        })
    })?;
    linker.func_wrap(WASI, "environ_get", |_: C, _: u32, _: u32| SUCCESS)?;

    linker.func_wrap(
        WASI,
        "fd_read",
        |c: C, fd: u32, list: u32, len: u32, read: u32| {
            host(c, |mut m, s| {
                if fd != 0 {
                    return Err(BADF);
                }
                let before = s.read;
                for i in 0..len {
                    let buffer = m.buffer(list, i)?;
                    let rest = &s.input[s.read..];
                    let n = rest.len().min(buffer.len());
                    buffer[..n].copy_from_slice(&rest[..n]);
                    s.read += n;
                }
                m.write(read, &((s.read - before) as u32).to_le_bytes())
            })
        },
    )?;
    linker.func_wrap(
        WASI,
        "fd_write",
        |c: C, fd: u32, list: u32, len: u32, written: u32| {
            host(c, |mut m, s| {
                let mut total = 0u32;
                for i in 0..len {
                    let buffer = m.buffer(list, i)?;
                    match fd {
                        // Past the cap, stdout fails the write (the generator
                        // can't finish a response that won't be read), and
                        // stderr drops it.
                        1 if !s.stdout.push(buffer) => return Err(IO),
                        1 => {}
                        2 => {
                            s.stderr.push(buffer);
                        }
                        _ => return Err(BADF),
                    }
                    total = total.wrapping_add(buffer.len() as u32);
                }
                m.write(written, &total.to_le_bytes())
            })
        },
    )?;
    linker.func_wrap(WASI, "fd_fdstat_get", |c: C, fd: u32, stat: u32| {
        host(c, |mut m, _| {
            // The type (unknown: not a terminal), no flags, and the one right
            // the stream has: to read or to write.
            let right: u64 = match fd {
                0 => 1 << 1,
                1 | 2 => 1 << 6,
                _ => return Err(BADF),
            };
            m.write(stat, &[0; 24])?;
            m.write(offset(stat, 1, 8)?, &right.to_le_bytes())
        })
    })?;
    linker.func_wrap(WASI, "fd_filestat_get", |c: C, fd: u32, stat: u32| {
        host(c, |mut m, _| match fd {
            0..=2 => m.write(stat, &[0; 64]),
            _ => Err(BADF),
        })
    })?;
    linker.func_wrap(WASI, "fd_close", |_: C, fd: u32| match fd {
        0..=2 => SUCCESS,
        _ => BADF,
    })?;
    linker.func_wrap(
        WASI,
        "fd_seek",
        |_: C, fd: u32, _: i64, _: u32, _: u32| match fd {
            0..=2 => SPIPE,
            _ => BADF,
        },
    )?;

    linker.func_wrap(WASI, "clock_res_get", |c: C, id: u32, out: u32| {
        host(c, |mut m, s| {
            s.clock(id)?;
            m.write(out, &1u64.to_le_bytes())
        })
    })?;
    linker.func_wrap(WASI, "clock_time_get", |c: C, id: u32, _: u64, out: u32| {
        host(c, |mut m, s| m.write(out, &s.clock(id)?.to_le_bytes()))
    })?;
    linker.func_wrap(WASI, "random_get", |c: C, at: u32, len: u32| {
        host(c, |mut m, _| {
            getrandom::fill(m.slice(at, len)?).map_err(|_| IO)
        })
    })?;
    linker.func_wrap(WASI, "sched_yield", |_: C| SUCCESS)?;
    linker.func_wrap(
        WASI,
        "poll_oneoff",
        |c: C, subscriptions: u32, events: u32, len: u32, count: u32| {
            let mut out_of_time = false;
            let errno = host(c, |m, s| {
                out_of_time = poll(m, s, subscriptions, events, len, count)?;
                Ok(())
            });
            if out_of_time {
                return Err(Error::host(TimedOut));
            }
            Ok(errno)
        },
    )?;
    linker.func_wrap(
        WASI,
        "proc_exit",
        |_: C, code: i32| -> std::result::Result<(), Error> { Err(Error::i32_exit(code)) },
    )?;
    Ok(())
}

/// `poll_oneoff`: stdio is always ready, and a clock is once its time has
/// come, which this waits for. `true` when the guest's own time ran out first.
fn poll(
    mut m: Memory,
    s: &State,
    subscriptions: u32,
    events: u32,
    len: u32,
    count: u32,
) -> Wasi<bool> {
    if len == 0 {
        return Err(INVAL);
    }
    /// How long after `now` (what each clock says) a subscription is ready.
    fn wait(m: &mut Memory, now: [u64; 2], subscription: u32) -> Wasi<u64> {
        if m.read::<1>(offset(subscription, 1, 8)?)? != [0] {
            return Ok(0);
        }
        let clock = m.u32(offset(subscription, 2, 8)?)?;
        let time = m.u64(offset(subscription, 3, 8)?)?;
        let absolute = m.read::<1>(offset(subscription, 5, 8)?)?[0] & 1 == 1;
        let now = now.get(clock as usize).ok_or(INVAL)?;
        Ok(if absolute {
            time.saturating_sub(*now)
        } else {
            time
        })
    }

    let now = [s.clock(0)?, s.clock(1)?];
    let mut shortest = u64::MAX;
    for i in 0..len {
        shortest = shortest.min(wait(&mut m, now, offset(subscriptions, i, 48)?)?);
    }
    let left = s.deadline.saturating_duration_since(Instant::now());
    let pause = Duration::from_nanos(shortest);
    std::thread::sleep(pause.min(left));
    if pause >= left {
        return Ok(true);
    }

    let mut ready = 0;
    for i in 0..len {
        let subscription = offset(subscriptions, i, 48)?;
        let kind = m.read::<1>(offset(subscription, 1, 8)?)?[0];
        if wait(&mut m, now, subscription)? > shortest {
            continue;
        }
        let mut event = [0u8; 32];
        event[..8].copy_from_slice(&m.read::<8>(subscription)?);
        event[10] = kind;
        if kind != 0 {
            event[16] = 1; // at least a byte to read, or room for one
        }
        m.write(offset(events, ready, 32)?, &event)?;
        ready += 1;
    }
    m.write(count, &ready.to_le_bytes())?;
    Ok(false)
}
