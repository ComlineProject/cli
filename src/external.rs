//! Generators outside this binary: `generator = "<path>"` on a
//! `[[generate.target]]`, or an installed component ([`crate::components`]).
//!
//! An external generator speaks the generator protocol
//! (`comline_codegen::protocol`): one CBOR [`Request`] on stdin, one CBOR
//! [`Response`] on stdout. The CLI asks it to describe itself first, refuses
//! a protocol or IR format it doesn't share, and then sends the request to
//! generate. The built-ins answer the same requests in process
//! (`comline_codegen_pipeline::generate`), so the protocol is exercised on
//! every run.
//!
//! A generator is untrusted code. A `.wasm` runs in wasmi with no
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

use comline_codegen::program::Program;
use comline_codegen::protocol::{
    self, Description, FileOut, GenerateRequest, RenderRequest, Request, Response,
};
use comline_codegen::Registry;
use comline_core::package::build::cas::storage::Hash;
use miette::{miette, IntoDiagnostic, Result, WrapErr};

use crate::trust::Use;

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

/// A generator or renderer outside this binary, not yet run.
pub struct External {
    /// What messages call it: the file name, or the component's name.
    pub name: String,
    path: PathBuf,
    timeout: Duration,
    runner: Runner,
}

/// Whether the program at `path` is run as WebAssembly, in the sandbox.
pub fn is_wasm(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wasm"))
}

enum Runner {
    Native,
    #[cfg(feature = "gen-wasm")]
    Wasm(wasm::Compiled),
}

impl External {
    /// The generator or renderer `program`, by its path (already absolute) or
    /// by its name as an installed component. A `.wasm` is read and validated
    /// here, once, for every call after. First, `usage` has to be allowed.
    pub fn open(program: &Program, timeout: Duration, usage: &Use) -> Result<Self> {
        match program {
            Program::Path(path) => {
                usage.path(path)?;
                External::file(path, timeout)
            }
            Program::Installed(named) => crate::components::open(named, timeout, usage),
        }
    }

    fn file(path: &Path, timeout: Duration) -> Result<Self> {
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
        let runner = if is_wasm(path) {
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

    /// The generator or renderer in `bytes`, which has to be WebAssembly:
    /// whatever else it is, it never runs.
    #[cfg_attr(not(feature = "gen-wasm"), allow(unused_variables))]
    pub fn wasm(name: &str, bytes: &[u8], timeout: Duration) -> Result<Self> {
        #[cfg(feature = "gen-wasm")]
        {
            let compiled =
                wasm::Compiled::from_bytes(bytes).map_err(|e| miette!("`{name}` {e}"))?;
            Ok(External {
                name: name.to_string(),
                path: PathBuf::new(),
                timeout,
                runner: Runner::Wasm(compiled),
            })
        }
        #[cfg(not(feature = "gen-wasm"))]
        Err(miette!(
            "this build of comline can't run `{name}`: it was built without the `gen-wasm` feature"
        ))
    }

    /// Its file's hash, hex digits only.
    pub fn hash(&self) -> Result<String> {
        match &self.runner {
            Runner::Native => std::fs::read(&self.path)
                .map(|bytes| Hash::from_bytes(&bytes).to_hex())
                .into_diagnostic()
                .wrap_err_with(|| format!("failed to read `{}`", self.path.display())),
            #[cfg(feature = "gen-wasm")]
            Runner::Wasm(compiled) => Ok(compiled.hash.to_hex()),
        }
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
        let response = self.call(&Request::describe())?;
        protocol::description(&self.name, response).map_err(|e| miette!("{e}"))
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
mod wasm;
