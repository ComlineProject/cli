//! `generator = "<path>"`: external generators, native and `.wasm`.
//!
//! The generators come from `tests/fixtures/generators`, built once per run
//! for the host and for `wasm32-wasip1` (which must be installed:
//! `rustup target add wasm32-wasip1`). `real` is the official Rust generator
//! behind the generator protocol; `hostile` misbehaves in the way its file
//! name says.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::OnceLock;

use predicates::prelude::*;

use crate::util::*;

/// The fixture generators' build directories: (native, wasm32-wasip1).
pub fn built() -> &'static (PathBuf, PathBuf) {
    // A failure is kept too: every test needs these, and none should retry.
    static BUILT: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    let built = BUILT.get_or_init(|| {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/generators/Cargo.toml");
        let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("generators");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        for target in [None, Some("wasm32-wasip1")] {
            let mut build = StdCommand::new(&cargo);
            build
                .args(["build", "--release", "--manifest-path"])
                .arg(&manifest)
                .arg("--target-dir")
                .arg(&target_dir);
            if let Some(target) = target {
                build.args(["--target", target]);
            }
            if !build.status().expect("cargo runs").success() {
                return None;
            }
        }
        Some((
            target_dir.join("release"),
            target_dir.join("wasm32-wasip1/release"),
        ))
    });
    built.as_ref().expect(
        "the fixture generators build: they need `rustup target add wasm32-wasip1`, for the \
         toolchain in use",
    )
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Native,
    Wasm,
}

/// Copies fixture binary `bin` into `project` as `name` (plus the kind's
/// extension), returning the file name to put in `comline.toml`.
fn install(project: &Path, kind: Kind, bin: &str, name: &str) -> String {
    let (native, wasm) = built();
    let (from, file) = match kind {
        Kind::Native => (
            native.join(format!("{bin}{}", std::env::consts::EXE_SUFFIX)),
            format!("{name}{}", std::env::consts::EXE_SUFFIX),
        ),
        Kind::Wasm => (wasm.join(format!("{bin}.wasm")), format!("{name}.wasm")),
    };
    fs::copy(&from, project.join(&file)).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
    file
}

/// Every file under `dir`, relative, with its contents.
pub fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((
                    path.strip_prefix(dir).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                ));
            }
        }
    }
    out.sort();
    out
}

/// The installed Rust generator's output for the fixture, in `mode`.
fn installed_output(mode: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--mode", mode])
        .assert()
        .success();
    tree(&project.join("generated"))
}

fn matches_installed(kind: Kind) {
    for mode in ["code", "lib"] {
        let temp = tempfile::tempdir().unwrap();
        let project = fixture_project(temp.path());
        let file = install(&project, kind, "real", "comline-gen-rust");
        // No `language`: the generator offers only `rust`.
        fs::write(
            project.join("comline.toml"),
            format!("[[generate.target]]\ngenerator = \"{file}\"\nmode = \"{mode}\"\n"),
        )
        .unwrap();
        comline_cmd()
            .current_dir(&project)
            .args(["generation", "--allow-unsafe", &file])
            .assert()
            .success();
        let external = tree(&project.join("generated"));
        assert!(!external.is_empty());
        assert!(
            external == installed_output(mode),
            "{kind:?} {mode}: the external output differs from the installed one's"
        );
    }
}

#[cfg(feature = "gen-wasm")]
#[test]
fn a_wasm_generator_writes_what_the_installed_one_does() {
    matches_installed(Kind::Wasm);
}

#[test]
fn a_native_generator_writes_what_the_installed_one_does() {
    matches_installed(Kind::Native);
}

/// Runs hostile generator `mode` as `kind`, expecting a failure whose
/// message contains `expected`, and nothing written.
fn refused(kind: Kind, mode: &str, extra: &str, expected: &str) -> String {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let file = install(&project, kind, "hostile", mode);
    fs::write(
        project.join("comline.toml"),
        format!("[[generate.target]]\nlanguage = \"rust\"\ngenerator = \"{file}\"\n{extra}"),
    )
    .unwrap();
    let output = comline_cmd()
        .current_dir(&project)
        .args(["generation", "--allow-unsafe", &file])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains(expected),
        "{kind:?} {mode}: expected `{expected}` in:\n{stderr}"
    );
    assert!(
        stderr.contains(&format!("generator `{file}`")),
        "{kind:?} {mode}: the generator isn't named:\n{stderr}"
    );
    assert!(
        !project.join("generated").exists(),
        "{kind:?} {mode}: something was written"
    );
    assert!(!temp.path().join("escape.rs").exists() && !project.join("escape.rs").exists());
    stderr
}

/// Runs `test` for a `.wasm` (when this build runs them) and a native
/// generator.
fn both(test: impl Fn(Kind)) {
    if cfg!(feature = "gen-wasm") {
        test(Kind::Wasm);
    }
    test(Kind::Native);
}

#[test]
fn a_parent_path_is_refused() {
    both(|kind| {
        refused(
            kind,
            "dotdot",
            "",
            "returned the path `../escape.rs`, which isn't normalized",
        );
    });
}

#[test]
fn an_absolute_path_is_refused() {
    both(|kind| {
        refused(
            kind,
            "absolute",
            "",
            "which is absolute; nothing was written",
        );
        assert!(!Path::new("/tmp/comline-hostile-absolute.rs").exists());
    });
}

#[test]
fn oversized_output_is_refused() {
    both(|kind| {
        refused(
            kind,
            "oversized",
            "",
            "its output passed the 268435456-byte limit",
        );
    });
}

#[test]
fn a_generator_that_never_finishes_is_stopped() {
    both(|kind| {
        refused(
            kind,
            "timeout",
            "timeout = 2\n",
            "didn't finish within 2s and was stopped",
        );
    });
}

#[test]
fn a_generator_that_only_waits_is_stopped() {
    both(|kind| {
        refused(
            kind,
            "sleep",
            "timeout = 2\n",
            "didn't finish within 2s and was stopped",
        );
    });
}

#[cfg(feature = "gen-wasm")]
#[test]
fn a_wasm_generators_memory_is_limited() {
    refused(Kind::Wasm, "memory", "", "couldn't get the memory");
}

#[test]
fn a_protocol_mismatch_names_both_sides() {
    both(|kind| {
        refused(
            kind,
            "mismatch",
            "",
            "speaks generator protocol 7, and this comline speaks protocol 0",
        );
    });
}

#[cfg(feature = "gen-wasm")]
#[test]
fn a_wasm_generator_cannot_read_the_filesystem() {
    let stderr = refused(Kind::Wasm, "readfs", "", "couldn't read the filesystem");
    assert!(!stderr.contains("simple_project"));
}

#[test]
fn stderr_is_shown_prefixed_and_capped() {
    both(|kind| {
        let stderr = refused(kind, "stderr", "", "refusing after the noise");
        let name = match kind {
            Kind::Wasm => "stderr.wasm".to_string(),
            Kind::Native => format!("stderr{}", std::env::consts::EXE_SUFFIX),
        };
        assert!(
            stderr.contains(&format!("  [{name}] hello from the generator")),
            "{stderr}"
        );
        assert!(
            stderr.contains("(stderr past 65536 bytes not shown)"),
            "{stderr}"
        );
    });
}

#[test]
fn a_language_the_generator_does_not_offer_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let file = install(&project, Kind::Native, "hostile", "future");
    fs::write(
        project.join("comline.toml"),
        format!("[[generate.target]]\ngenerator = \"{file}\"\n"),
    )
    .unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--allow-unsafe", &file])
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "generator `{file}` handles `rust` from `9.0.0` on, not `1.85.0`"
        )));
}

/// `[doc] renderer`: an official renderer (`bin`, rendering `format`) run as
/// an external one writes what the built-in writes, byte for byte.
fn renderer_matches_builtin(kind: Kind, bin: &str, format: &str) {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args(["doc", "--out", "builtin", "--format", format])
        .assert()
        .success();
    let file = install(&project, kind, bin, &format!("comline-doc-{format}"));
    fs::write(
        project.join("comline.toml"),
        format!("[doc]\nrenderer = \"{file}\"\nout = \"external\"\nformats = [\"{format}\"]\n"),
    )
    .unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["doc", "--allow-unsafe", &file])
        .assert()
        .success();
    // The cache manifests differ by design: each names its renderer.
    for out in ["builtin", "external"] {
        fs::remove_file(project.join(out).join(format).join(".comline-doc.json")).unwrap();
    }
    let external = tree(&project.join("external"));
    assert!(!external.is_empty());
    assert!(
        external == tree(&project.join("builtin")),
        "{kind:?}: the external renderer's pages differ from the built-in's"
    );
}

#[cfg(feature = "gen-wasm")]
#[test]
fn a_wasm_renderer_writes_what_the_builtin_does() {
    renderer_matches_builtin(Kind::Wasm, "renderer", "markdown");
}

#[test]
fn a_native_renderer_writes_what_the_builtin_does() {
    renderer_matches_builtin(Kind::Native, "renderer", "markdown");
}

#[cfg(feature = "gen-wasm")]
#[test]
fn a_wasm_html_renderer_writes_what_the_builtin_does() {
    renderer_matches_builtin(Kind::Wasm, "renderer-html", "html");
}

#[test]
fn a_native_html_renderer_writes_what_the_builtin_does() {
    renderer_matches_builtin(Kind::Native, "renderer-html", "html");
}

#[test]
fn a_generator_that_offers_no_renderer_is_refused_as_one() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let file = install(&project, Kind::Native, "real", "comline-gen-rust");
    fs::write(
        project.join("comline.toml"),
        format!("[doc]\nrenderer = \"{file}\"\n"),
    )
    .unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["doc", "--allow-unsafe", &file])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "doesn't render `markdown`; it offers none",
        ));
}

/// The note that a package has no connection links to the page the external
/// generator's own description names for connections.
#[test]
fn an_external_generators_connections_link_is_shown() {
    let temp = tempfile::tempdir().unwrap();
    let project = lockstep_project(temp.path());
    let file = install(&project, Kind::Native, "hostile", "docs");
    fs::write(
        project.join("comline.toml"),
        format!("[[generate.target]]\nlanguage = \"rust\"\ngenerator = \"{file}\"\n"),
    )
    .unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--allow-unsafe", &file])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "no package `Services` / `serve` / `connect`",
        ))
        .stderr(predicate::str::contains(
            "(https://hostile.example/connections#generated)",
        ));
}

/// A generator that names no connections page gets the note without a link,
/// whatever its language is called.
#[test]
fn an_external_generator_without_a_connections_link_gets_none() {
    let temp = tempfile::tempdir().unwrap();
    let project = lockstep_project(temp.path());
    let file = install(&project, Kind::Native, "hostile", "plain");
    fs::write(
        project.join("comline.toml"),
        format!("[[generate.target]]\nlanguage = \"rust\"\ngenerator = \"{file}\"\n"),
    )
    .unwrap();
    let output = comline_cmd()
        .current_dir(&project)
        .args(["generation", "--allow-unsafe", &file])
        .assert()
        .success()
        .stderr(predicate::str::contains("and none is on a connection"))
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("http"), "{stderr}");
}

/// What a project names by its path runs only once the user says so.
#[test]
fn a_program_a_project_names_is_not_run_unasked() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let generator = install(&project, Kind::Native, "real", "gen");
    let renderer = install(&project, Kind::Native, "renderer", "render");
    fs::write(
        project.join("comline.toml"),
        format!("[doc]\nrenderer = \"{renderer}\"\n\n[[generate.target]]\ngenerator = \"{generator}\"\n"),
    )
    .unwrap();
    // The file this run would remember it in, if it could.
    let trust = temp.path().join("trust.json");
    let run = |dir: &Path, args: &[&str]| {
        let mut command = comline_cmd();
        command
            .current_dir(dir)
            .env("COMLINE_TRUST", &trust)
            .args(args);
        command.assert()
    };
    for (command, file) in [("generation", &generator), ("doc", &renderer)] {
        for args in [&[command][..], &[command, "--allow-unsafe", "comline.toml"]] {
            run(&project, args)
                .code(2)
                .stderr(predicate::str::contains(format!("`{file}` isn't trusted")))
                .stderr(predicate::str::contains("--allow-unsafe"));
        }
        // Relative to where it's run, or to `comline.toml`.
        run(&project, &[command, "--allow-unsafe", file]).success();
        run(&project.join("src"), &[command, "--allow-unsafe", file]).success();
        run(&project, &[command]).code(2);
    }
    assert!(!trust.exists(), "a flag isn't remembered");

    // One that can't be read trusts nothing, and stays as it is.
    fs::write(&trust, "{").unwrap();
    run(&project, &["generation"])
        .code(1)
        .stderr(predicate::str::contains("trust.json"));
    assert_eq!(fs::read_to_string(&trust).unwrap(), "{");
}

/// On a terminal it's asked once for each project, whatever the file becomes.
#[cfg(unix)]
#[test]
fn a_projects_program_is_asked_about_once() {
    use crate::store_terminal::{finish, on_terminal, question};
    use expectrl::Expect;

    let temp = tempfile::tempdir().unwrap();
    let trust = temp.path().join("config/trust.json");
    let named = |owner: &str| {
        let dir = temp.path().join(owner);
        fs::create_dir(&dir).unwrap();
        let project = fixture_project(&dir);
        let file = install(&project, Kind::Native, "real", "gen");
        let target = format!("[[generate.target]]\ngenerator = \"{file}\"\n");
        fs::write(project.join("comline.toml"), target).unwrap();
        (project, file)
    };
    let start = |project: &Path| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_comline"));
        command
            .current_dir(project)
            .env("COMLINE_COMPONENTS", test_components())
            .env("COMLINE_TRUST", &trust)
            .arg("generation");
        on_terminal(command)
    };
    let (one, file) = named("one");

    let mut session = start(&one);
    let asked = question(&mut session);
    assert!(asked.contains("can do anything you can"), "{asked}");
    session.send_line("").unwrap();
    let (output, code) = finish(session);
    assert_eq!(code, 2, "{output}");
    assert!(!trust.exists() && !one.join("generated").exists());

    let mut session = start(&one);
    question(&mut session);
    session.send_line("y").unwrap();
    let (output, code) = finish(session);
    assert_eq!(code, 0, "{output}");
    assert!(one.join("generated").exists());

    // Rebuilt: another file at the same path.
    let rebuilt = one.join(&file);
    let mut bytes = fs::read(&rebuilt).unwrap();
    bytes.extend(b"another build");
    fs::write(&rebuilt, bytes).unwrap();
    let (output, code) = finish(start(&one));
    assert_eq!(code, 0, "{output}");
    assert!(!output.contains("[y/N]"), "{output}");

    // Taken back, by its path from where it's run or from the project.
    let untrust = || {
        comline_cmd()
            .current_dir(&one)
            .env("COMLINE_TRUST", &trust)
            .args(["component", "untrust", &file])
            .assert()
    };
    untrust().success();
    untrust().code(1);
    comline_cmd()
        .current_dir(&one)
        .env("COMLINE_TRUST", &trust)
        .arg("generation")
        .assert()
        .code(2);

    // The same path in another project is another program.
    let mut session = start(&named("two").0);
    question(&mut session);
    session.send_line("n").unwrap();
    assert_eq!(finish(session).1, 2);
}
