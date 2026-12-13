//! Generators outside this binary: `generator = "<path>"` on a
//! `[[generate.target]]`.
//!
//! An external generator speaks the generator protocol
//! (`comline_codegen::protocol`): one CBOR [`Request`] on stdin, one CBOR
//! [`Response`] on stdout. The CLI asks it to describe itself first, refuses
//! a protocol or IR format it doesn't share, and then sends the request to
//! generate. The built-ins answer the same requests in process
//! (`comline_codegen_pipeline::generate`), so the protocol is exercised on
//! every run.
//!
//! A generator is untrusted code. A `.wasm` runs under wasmtime with no
//! preopened directories, no environment, no network and no arguments beyond
//! `argv[0]`, with its memory limited ([`WASM_MEMORY`]). A native executable
//! runs as its own process with a cleared environment - it can do anything
//! the user can, so only a `.wasm` is sandboxed. Both have a wall-time limit
//! ([`DEFAULT_TIMEOUT`], `timeout` on the target) and a stdout cap
//! ([`STDOUT_CAP`]); stderr is shown, prefixed with the generator's name, up
//! to [`STDERR_CAP`]. Every path in a response is checked
//! ([`protocol::check_path`]) before anything is written.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use comline_codegen::protocol::{
    self, Description, FileOut, GenerateRequest, RenderRequest, Request, Response,
};
use comline_codegen::Registry;
use miette::{miette, Result};

/// How long one call to a generator may take, unless the target sets
/// `timeout` (in seconds).
pub const DEFAULT_TIMEOUT: Duration = comline_codegen::config::DEFAULT_TIMEOUT;

/// The most a generator may write to stdout: one encoded response.
pub const STDOUT_CAP: usize = 256 * 1024 * 1024;

/// The most of a generator's stderr that's shown; the rest is dropped.
pub const STDERR_CAP: usize = 64 * 1024;

/// The most linear memory a `.wasm` generator may grow to.
#[cfg(feature = "gen-wasm")]
pub const WASM_MEMORY: usize = 1024 * 1024 * 1024;

/// A generator at a path, not yet run.
pub struct External {
    /// What messages call it: the file name.
    pub name: String,
    path: PathBuf,
    timeout: Duration,
    runner: Runner,
}

enum Runner {
    Native,
    #[cfg(feature = "gen-wasm")]
    Wasm(wasm::Compiled),
}

impl External {
    /// The generator at `path` (already absolute). A `.wasm` is compiled
    /// here, once, for every call after.
    pub fn open(path: &Path, timeout: Duration) -> Result<Self> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        if !path.is_file() {
            return Err(miette!(
                "generator `{}`: no such file (relative paths are relative to comline.toml's \
                 directory)",
                path.display()
            ));
        }
        let is_wasm = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("wasm"));
        let runner = if is_wasm {
            #[cfg(feature = "gen-wasm")]
            {
                Runner::Wasm(
                    wasm::Compiled::new(path).map_err(|e| miette!("generator `{name}`: {e}"))?,
                )
            }
            #[cfg(not(feature = "gen-wasm"))]
            {
                return Err(miette!(
                    "generator `{name}` is a `.wasm`, and this build of comline was built without \
                     the `gen-wasm` feature that runs one"
                ));
            }
        } else {
            Runner::Native
        };
        Ok(External {
            name,
            path: path.to_owned(),
            timeout,
            runner,
        })
    }

    /// One request, one response.
    fn call(&self, request: &Request) -> Result<Response> {
        let input = protocol::encode(request).map_err(|e| miette!("{e}"))?;
        let output = match &self.runner {
            Runner::Native => native::run(&self.path, &[], &self.name, &input, self.timeout),
            #[cfg(feature = "gen-wasm")]
            Runner::Wasm(compiled) => compiled.run(&self.name, &input, self.timeout),
        }
        .map_err(|why| miette!("generator `{}`: {why}", self.name))?;
        protocol::decode(&output).map_err(|e| {
            miette!(
                "generator `{}` answered with something that isn't a protocol response: {e}",
                self.name
            )
        })
    }

    /// What the generator handles, checked against this CLI's protocol
    /// version and IR format.
    pub fn describe(&self) -> Result<Description> {
        let description = match self.call(&Request::describe())? {
            Response::Describe(d) => d,
            Response::Error { message } => {
                return Err(miette!(
                    "generator `{}` refused to describe itself: {message}",
                    self.name
                ))
            }
            Response::Generate(_) | Response::Render(_) => {
                return Err(miette!(
                    "generator `{}` answered `Describe` with generated files",
                    self.name
                ))
            }
        };
        protocol::check_description(&self.name, &description).map_err(|e| miette!("{e}"))?;
        Ok(description)
    }

    /// Its answer to one target's request, as it gave it: the caller checks
    /// it whole ([`protocol::generated_files`]) before writing anything.
    pub fn answer(&self, request: GenerateRequest) -> Result<Response> {
        self.call(&Request::generate(request))
    }

    /// Renders documentation with the renderer `request` names, which its
    /// description must list. Checked like [`External::generate`]'s files.
    pub fn render(
        &self,
        description: &Description,
        request: RenderRequest,
    ) -> Result<Vec<FileOut>> {
        let who = format!("renderer `{}`", self.name);
        check_renderer(&who, description, &request)?;
        let response = self.call(&Request::render(request))?;
        rendered(&who, response)
    }
}

/// Refuses `request` before it's sent when `description` doesn't offer its
/// renderer at its model version.
fn check_renderer(who: &str, description: &Description, request: &RenderRequest) -> Result<()> {
    let Some(info) = description
        .renderers
        .iter()
        .find(|r| r.id == request.renderer)
    else {
        return Err(miette!(
            "{who} doesn't render `{}`; it offers {}",
            request.renderer,
            list(description.renderers.iter().map(|r| format!("`{}`", r.id)))
        ));
    };
    if !info.model_versions.contains(&request.model_version) {
        return Err(miette!(
            "{who} reads documentation model {}, and this comline writes model {}",
            list(info.model_versions.iter()),
            request.model_version
        ));
    }
    Ok(())
}

/// A built-in renderer's answer to `request`, through the protocol in
/// process, like [`builtin`].
pub fn builtin_render(registry: &Registry, request: RenderRequest) -> Result<Vec<FileOut>> {
    let who = format!("`{}` renderer", request.renderer);
    check_renderer(&who, &protocol::describe(registry), &request)?;
    let bytes = protocol::encode(&Request::render(request)).map_err(|e| miette!("{e}"))?;
    rendered(&who, protocol::respond(registry, &bytes))
}

/// [`files`] for a `Render` answer.
fn rendered(who: &str, response: Response) -> Result<Vec<FileOut>> {
    match response {
        Response::Render(generated) => files(who, Response::Generate(generated)),
        Response::Generate(_) => Err(miette!("{who} answered `Render` with generated code")),
        other => files(who, other),
    }
}

/// `items` as `a, b, c`, or `none`.
fn list<T: std::fmt::Display>(items: impl Iterator<Item = T>) -> String {
    let all: Vec<String> = items.map(|i| i.to_string()).collect();
    if all.is_empty() {
        "none".to_string()
    } else {
        all.join(", ")
    }
}

/// The files in `response`, after every check
/// ([`protocol::generated_files`]): an error response, a wrong answer, a bad
/// path or too much output is refused whole. What the generator says
/// alongside them is shown.
fn files(who: &str, response: Response) -> Result<Vec<FileOut>> {
    let generated = protocol::generated_files(who, response).map_err(|e| miette!("{e}"))?;
    for diagnostic in &generated.diagnostics {
        crate::ui::warn(format!("{who}: {diagnostic}"));
    }
    Ok(generated.files)
}

/// A shared, capped byte buffer: what a generator wrote to one stream.
#[derive(Clone)]
struct Capped {
    bytes: Arc<Mutex<Vec<u8>>>,
    cap: usize,
    /// Set once something past `cap` was offered.
    over: Arc<AtomicBool>,
}

impl Capped {
    fn new(cap: usize) -> Self {
        Capped {
            bytes: Arc::default(),
            cap,
            over: Arc::default(),
        }
    }

    /// Keeps what fits; `false` once anything didn't.
    fn push(&self, data: &[u8]) -> bool {
        let mut bytes = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        let room = self.cap.saturating_sub(bytes.len());
        bytes.extend_from_slice(&data[..data.len().min(room)]);
        if data.len() > room {
            self.over.store(true, Ordering::SeqCst);
            return false;
        }
        true
    }

    fn over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Shows a generator's stderr, each line prefixed with its name.
fn show_stderr(name: &str, stderr: &[u8], truncated: bool) {
    let text = String::from_utf8_lossy(stderr);
    let mut out = std::io::stderr().lock();
    for line in text.lines() {
        let _ = writeln!(out, "  [{name}] {line}");
    }
    if truncated {
        let _ = writeln!(
            out,
            "  [{name}] ... (stderr past {STDERR_CAP} bytes not shown)"
        );
    }
}

fn too_much_output() -> String {
    format!("its output passed the {STDOUT_CAP}-byte limit; nothing was written")
}

fn timed_out(timeout: Duration) -> String {
    format!(
        "didn't finish within {}s and was stopped (raise `timeout` on the target if it needs \
         longer); nothing was written",
        timeout.as_secs_f64()
    )
}

pub(crate) mod native {
    use super::*;

    /// Runs the executable at `path` with `args` and `input` on stdin, and
    /// returns its stdout once it exits successfully.
    ///
    /// The environment is cleared. `PATH` isn't kept: a generator gets its
    /// request on stdin and has no reason to find other programs. On
    /// Windows, `SYSTEMROOT` is kept, without which a process can't load the
    /// system libraries every program needs.
    pub fn run(
        path: &Path,
        args: &[String],
        name: &str,
        input: &[u8],
        timeout: Duration,
    ) -> std::result::Result<Vec<u8>, String> {
        let mut command = Command::new(path);
        command
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SYSTEMROOT") {
            command.env("SYSTEMROOT", root);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("couldn't start it: {e}"))?;

        let mut stdin = child.stdin.take().expect("piped");
        let input = input.to_vec();
        // A generator that never reads stdin would otherwise block this
        // write, and with it the timeout.
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });

        let stdout = Capped::new(STDOUT_CAP);
        let reader = drain(child.stdout.take().expect("piped"), stdout.clone());
        let stderr = Capped::new(STDERR_CAP);
        let errors = drain(child.stderr.take().expect("piped"), stderr.clone());

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if stdout.over() || Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => return Err(format!("couldn't wait for it: {e}")),
            }
        };
        let _ = writer.join();
        let _ = reader.join();
        let _ = errors.join();
        show_stderr(name, &stderr.take(), stderr.over());

        if stdout.over() {
            return Err(too_much_output());
        }
        match status {
            None => Err(timed_out(timeout)),
            Some(status) if !status.success() => {
                Err(format!("exited with {status}; nothing was written"))
            }
            Some(_) => Ok(stdout.take()),
        }
    }

    /// Reads `from` into `into` until it ends, or until `into` is full.
    fn drain(mut from: impl Read + Send + 'static, into: Capped) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut chunk = [0u8; 64 * 1024];
            loop {
                match from.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        // Past the cap, stderr keeps draining (and dropping)
                        // so the generator doesn't block on a full pipe;
                        // stdout stops, and the generator is killed.
                        if !into.push(&chunk[..n]) && into.cap == STDOUT_CAP {
                            return;
                        }
                    }
                }
            }
        })
    }
}

#[cfg(feature = "gen-wasm")]
mod wasm {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use wasmtime::{Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};
    use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
    use wasmtime_wasi::p1::{self, WasiP1Ctx};
    use wasmtime_wasi::p2::pipe::MemoryInputPipe;
    use wasmtime_wasi::{I32Exit, WasiCtxBuilder};

    /// A compiled module, run once per call.
    pub struct Compiled {
        engine: Engine,
        module: Module,
    }

    struct State {
        wasi: WasiP1Ctx,
        limits: StoreLimits,
    }

    impl Compiled {
        pub fn new(path: &Path) -> std::result::Result<Self, String> {
            let mut config = Config::new();
            // The wall-time limit: the epoch is bumped once the time is up,
            // which traps the guest at its next loop header or call.
            config.epoch_interruption(true);
            let engine =
                Engine::new(&config).map_err(|e| format!("couldn't set up wasmtime: {e:#}"))?;
            let module = Module::from_file(&engine, path)
                .map_err(|e| format!("isn't a WebAssembly module wasmtime can run: {e:#}"))?;
            Ok(Compiled { engine, module })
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
            // Nothing beyond stdio: no preopened directories, no
            // environment, no arguments past `argv[0]`, no sockets.
            let wasi = WasiCtxBuilder::new()
                .stdin(MemoryInputPipe::new(input.to_vec()))
                .stdout(Stream {
                    into: stdout.clone(),
                    fail_past_cap: true,
                })
                .stderr(Stream {
                    into: stderr.clone(),
                    fail_past_cap: false,
                })
                .arg(name)
                .allow_tcp(false)
                .allow_udp(false)
                .allow_ip_name_lookup(false)
                .build_p1();
            let limits = StoreLimitsBuilder::new()
                .memory_size(WASM_MEMORY)
                .instances(1)
                .build();
            let mut store = Store::new(&self.engine, State { wasi, limits });
            store.limiter(|s| &mut s.limits);
            store.set_epoch_deadline(1);

            let mut linker: Linker<State> = Linker::new(&self.engine);
            p1::add_to_linker_sync(&mut linker, |s| &mut s.wasi).map_err(|e| format!("{e:#}"))?;
            let module = self.module.clone();

            // The guest runs on its own thread, so a host call that blocks
            // (a WASI sleep) can't hold the timeout up either.
            let (done, finished) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let result = linker
                    .instantiate(&mut store, &module)
                    .and_then(|instance| instance.get_typed_func::<(), ()>(&mut store, "_start"))
                    .and_then(|start| start.call(&mut store, ()));
                let _ = done.send(result);
            });
            let result = match finished.recv_timeout(timeout) {
                Ok(result) => result,
                Err(_) => {
                    self.engine.increment_epoch();
                    show_stderr(name, &stderr.take(), stderr.over());
                    return Err(timed_out(timeout));
                }
            };
            show_stderr(name, &stderr.take(), stderr.over());
            if stdout.over() {
                return Err(too_much_output());
            }
            match result {
                Ok(()) => Ok(stdout.take()),
                Err(e) => match e.downcast_ref::<I32Exit>() {
                    Some(I32Exit(0)) => Ok(stdout.take()),
                    Some(I32Exit(code)) => {
                        Err(format!("exited with code {code}; nothing was written"))
                    }
                    None if e.downcast_ref::<Trap>() == Some(&Trap::Interrupt) => {
                        Err(timed_out(timeout))
                    }
                    None => Err(format!("failed: {e:#}; nothing was written")),
                },
            }
        }
    }

    /// stdout or stderr, into a [`Capped`] buffer. Past the cap, stdout
    /// fails the write (the generator can't finish a response that won't be
    /// read), and stderr drops it.
    struct Stream {
        into: Capped,
        fail_past_cap: bool,
    }

    impl IsTerminal for Stream {
        fn is_terminal(&self) -> bool {
            false
        }
    }

    impl StdoutStream for Stream {
        fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
            Box::new(Stream {
                into: self.into.clone(),
                fail_past_cap: self.fail_past_cap,
            })
        }
    }

    impl tokio::io::AsyncWrite for Stream {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            if !self.into.push(buf) && self.fail_past_cap {
                return Poll::Ready(Err(std::io::Error::other("output limit reached")));
            }
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
}
