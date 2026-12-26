//! `comline component`: the generators and renderers installed on a machine.

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;
use serde_json::Value;

use crate::external::{built, tree};
use crate::util::*;

/// `comline component <args>` with the store in `temp`.
pub fn component(temp: &Path, args: &[&str]) -> Command {
    let mut command = comline_cmd();
    command
        .current_dir(temp)
        .env("COMLINE_COMPONENTS", temp.join("components"))
        .env("COMLINE_TRUST", temp.join("trust.json"))
        .arg("component")
        .args(args);
    command
}

/// The fixture `bin` as a `.wasm` in `temp`.
pub fn wasm(temp: &Path, bin: &str) -> PathBuf {
    let file = temp.join(format!("{bin}.wasm"));
    fs::copy(built().1.join(format!("{bin}.wasm")), &file).unwrap();
    file
}

pub fn listed(temp: &Path) -> Value {
    let output = component(temp, &["list", "--json"]).output().unwrap();
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}

/// `wasm` with a custom section at its end, which changes the file and not what
/// it does.
pub fn with_section(file: &Path, name: &str, contents: &[u8]) {
    let mut bytes = fs::read(file).unwrap();
    bytes.extend([0, (1 + name.len() + contents.len()) as u8, name.len() as u8]);
    bytes.extend(name.as_bytes());
    bytes.extend(contents);
    fs::write(file, bytes).unwrap();
}

#[test]
fn a_generator_is_added_listed_and_removed() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    component(temp, &["list"])
        .assert()
        .success()
        .stdout("")
        .stderr(contains("No components installed"));
    wasm(temp, "real");

    let add = ["add", "real.wasm", "--name", "comline/rust"];
    component(temp, &add)
        .assert()
        .success()
        .stderr(contains("Installed comline/rust 0.1.0"))
        .stderr(contains("generates rust 1.85.0 or later"))
        .stderr(contains("--symbols"));
    component(temp, &add)
        .assert()
        .success()
        .stderr(contains("comline/rust 0.1.0 is already installed"));

    component(temp, &["list"]).assert().success().stdout(
        predicate::str::is_match(
            r"^comline/rust  0\.1\.0  blake3:[0-9a-f]{12}  generates rust 1\.85\.0 or later  unsafe\n$",
        )
        .unwrap(),
    );
    let report = listed(temp);
    let one = &report["components"][0];
    assert_eq!(one["kind"], "generator");
    assert_eq!(one["description"]["languages"][0]["id"], "rust");
    assert_eq!(one["symbols_installed"], false);
    assert!(Path::new(one["path"].as_str().unwrap()).is_dir());

    component(temp, &["remove", "comline/rust"])
        .assert()
        .success()
        .stderr(contains("Removed comline/rust 0.1.0"));
    assert_eq!(listed(temp)["components"], serde_json::json!([]));
    component(temp, &["remove", "comline/rust"])
        .assert()
        .code(1)
        .stderr(contains("`comline/rust` isn't installed"));
}

#[test]
fn a_renderer_is_a_component_too() {
    let temp = tempfile::tempdir().unwrap();
    wasm(temp.path(), "renderer");
    component(
        temp.path(),
        &["add", "renderer.wasm", "--name", "acme/docs"],
    )
    .assert()
    .success()
    .stderr(contains("renders markdown"));
    assert_eq!(listed(temp.path())["components"][0]["kind"], "renderer");
}

/// A native program is refused whatever it's named, and never started.
#[test]
fn only_a_wasm_is_run() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let native = built()
        .0
        .join(format!("real{}", std::env::consts::EXE_SUFFIX));
    for name in ["native", "native.wasm"] {
        fs::copy(&native, temp.join(name)).unwrap();
        component(temp, &["add", name, "--name", "acme/rust"])
            .assert()
            .code(1)
            .stderr(contains("isn't a WebAssembly module"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = temp.join("script");
        fs::write(&script, "#!/bin/sh\ntouch ran\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        component(temp, &["add", "./script", "--name", "acme/rust"])
            .assert()
            .code(1);
        assert!(!temp.join("ran").exists());
    }
    assert!(!temp.join("components").exists(), "nothing was installed");
}

#[test]
fn what_cannot_be_used_is_not_installed() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let real = wasm(temp, "real");
    component(temp, &["add", "real.wasm", "--name", "rust"])
        .assert()
        .code(1)
        .stderr(contains("isn't a component's name"));
    component(temp, &["add", "missing.wasm", "--name", "acme/rust"])
        .assert()
        .code(1)
        .stderr(contains("couldn't read `missing.wasm`"));
    let args = ["add", "real.wasm", "--name", "acme/rust", "--symbols", "no"];
    component(temp, &args)
        .assert()
        .code(1)
        .stderr(contains("couldn't read `no`"));
    // A generator that speaks another protocol: its name is its mode.
    wasm(temp, "hostile");
    component(temp, &["add", "hostile.wasm", "--name", "acme/mismatch"])
        .assert()
        .code(1)
        .stderr(contains("speaks generator protocol 7"));
    assert!(!temp.join("components").exists(), "nothing was installed");

    // Another file at an installed version, until that one is removed.
    let add = ["add", "real.wasm", "--name", "acme/rust"];
    component(temp, &add).assert().success();
    with_section(&real, "more", b"x");
    component(temp, &add)
        .assert()
        .code(1)
        .stderr(contains("already installed as another file"))
        .stderr(contains("comline component remove acme/rust"));
}

#[test]
fn symbols_are_installed_when_they_belong_to_it() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let real = wasm(temp, "real");
    with_section(&real, "build_id", b"one");
    let symbols = temp.join("symbols.wasm");
    fs::copy(&real, &symbols).unwrap();
    with_section(&symbols, ".debug_line", b"lines");
    let other = temp.join("other.wasm");
    fs::copy(built().1.join("real.wasm"), &other).unwrap();
    with_section(&other, "build_id", b"two");

    let add = |symbols: &str| {
        let args = [
            "add",
            "real.wasm",
            "--name",
            "acme/rust",
            "--symbols",
            symbols,
        ];
        component(temp, &args)
    };
    add("other.wasm")
        .assert()
        .code(1)
        .stderr(contains("their build ids differ"))
        .stderr(contains("the component itself is installed"));
    assert_eq!(listed(temp)["components"][0]["symbols_installed"], false);
    add("symbols.wasm")
        .assert()
        .success()
        .stderr(contains("with its debug symbols"));
    assert_eq!(listed(temp)["components"][0]["symbols_installed"], true);
    component(temp, &["list"])
        .assert()
        .success()
        .stdout(contains("with symbols"));
}

/// An entry that can't be read is reported, and hides nothing.
#[test]
fn a_damaged_entry_is_a_warning() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    wasm(temp, "real");
    component(temp, &["add", "real.wasm", "--name", "comline/rust"])
        .assert()
        .success();
    let broken = temp.join("components").join("0".repeat(64));
    fs::create_dir(&broken).unwrap();
    fs::write(broken.join("component.json"), "{").unwrap();
    component(temp, &["list"])
        .assert()
        .success()
        .stdout(contains("comline/rust"))
        .stderr(contains("isn't a component's manifest"));
    assert_eq!(listed(temp)["problems"].as_array().unwrap().len(), 1);
}

pub fn add(temp: &Path, bin: &str, name: &str) {
    wasm(temp, bin);
    let file = format!("{bin}.wasm");
    component(temp, &["add", &file, "--name", name])
        .assert()
        .success();
    trust(&temp.join("components"), &temp.join("trust.json"), name);
}

/// `comline <args>` in the project in `temp`, with the store in `temp`.
pub fn in_project(temp: &Path, args: &[&str]) -> Command {
    let mut command = comline_cmd();
    command
        .current_dir(temp.join("proj"))
        .env("COMLINE_COMPONENTS", temp.join("components"))
        .env("COMLINE_TRUST", temp.join("trust.json"))
        .args(args);
    command
}

#[test]
fn comlines_installed_generator_is_the_default() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    add(temp, "real", "comline/rust");
    in_project(temp, &["generation"])
        .assert()
        .success()
        .stderr(contains("rust: installed generator comline/rust 0.1.0"));
    assert!(!tree(&project.join("generated")).is_empty());
    in_project(temp, &["config", "show"])
        .assert()
        .success()
        .stderr(contains("generator: comline/rust 0.1.0 (installed)"));
}

/// Someone else's runs only when it's named; `plain` writes one file, `x`.
#[test]
fn another_generator_runs_only_when_it_is_named() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    let api = project.join("generated/rust/api.rs");
    add(temp, "hostile", "acme/plain");
    add(temp, "real", "comline/rust");
    in_project(temp, &["generation"])
        .assert()
        .success()
        .stderr(contains("installed generator comline/rust"));
    assert_ne!(fs::read(&api).unwrap(), b"x");

    let name = |generator: &str| {
        let target = format!("[[generate.target]]\nlanguage = \"rust\"\ngenerator = {generator}\n");
        fs::write(project.join("comline.toml"), target).unwrap();
        in_project(temp, &["generation"])
    };
    name("{ name = \"acme/plain\" }").assert().success();
    assert_eq!(fs::read(&api).unwrap(), b"x");
    name("{ name = \"acme/plain\", version = \"0.0.0\" }")
        .assert()
        .success();

    name("{ name = \"acme/plain\", version = \"0.0.1\" }")
        .assert()
        .code(1)
        .stderr(contains("`acme/plain 0.0.1` isn't installed"))
        .stderr(contains("comline component add"));
    name("{ name = \"plain\" }")
        .assert()
        .code(1)
        .stderr(contains("isn't a component's name"));
}

/// Its hash is checked before each run, and nothing is generated instead.
#[test]
fn a_changed_component_does_not_run() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    add(temp, "real", "comline/rust");
    let dir = PathBuf::from(listed(temp)["components"][0]["path"].as_str().unwrap());
    with_section(&dir.join("component.wasm"), "more", b"x");
    in_project(temp, &["generation"])
        .assert()
        .code(1)
        .stderr(contains("has changed since it was installed"))
        .stderr(contains("add it again to repair it"));
    assert!(!project.join("generated").exists());

    add(temp, "real", "comline/rust");
    in_project(temp, &["generation"]).assert().success();
}

#[test]
fn an_installed_renderer_is_used_by_default_and_by_name() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    let docs = project.join("site");
    let render = || in_project(temp, &["doc", "--out", "site", "--format", "markdown"]);
    let pages = || {
        let mut pages = tree(&docs);
        // Beside the pages: what each was rendered with.
        pages.retain(|(path, _)| path.extension().is_some_and(|e| e == "md"));
        fs::remove_dir_all(&docs).unwrap();
        pages
    };
    render().assert().success();
    let builtin = pages();
    assert!(!builtin.is_empty());

    add(temp, "renderer", "comline/markdown");
    render()
        .assert()
        .success()
        .stderr(contains("markdown: installed renderer comline/markdown"));
    assert!(builtin == pages());

    let named = "[doc]\nrenderer = { name = \"comline/markdown\" }\n";
    fs::write(project.join("comline.toml"), named).unwrap();
    render().assert().success();
    assert!(builtin == pages());
}

const NAMED: &str =
    "[[generate.target]]\nlanguage = \"rust\"\ngenerator = { name = \"acme/plain\" }\n";

/// What isn't Comline's own is installed, and not used, until it's trusted.
#[test]
fn a_component_is_unsafe_until_it_is_trusted() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    fs::write(project.join("comline.toml"), NAMED).unwrap();
    wasm(temp, "hostile");
    component(temp, &["add", "hostile.wasm", "--name", "acme/plain"])
        .assert()
        .success()
        .stderr(contains("`acme/plain` is unsafe"));
    let one = listed(temp)["components"][0].clone();
    assert_eq!(one["trust"], "unsafe");
    let hash = one["hash"].as_str().unwrap();

    let refused = |args: &[&str]| {
        in_project(temp, args)
            .assert()
            .code(2)
            .stderr(contains("`acme/plain` 0.0.0 is unsafe"))
            .stderr(contains(hash));
        assert!(!project.join("generated").exists());
    };
    refused(&["generation"]);
    refused(&["generation", "--allow-unsafe", "acme/other"]);
    in_project(temp, &["generation", "--allow-unsafe", "acme/plain"])
        .assert()
        .success();
    fs::remove_dir_all(project.join("generated")).unwrap();
    assert!(!temp.join("trust.json").exists(), "a flag isn't remembered");

    component(temp, &["trust", "acme/plain"]).assert().code(2);
    let other = format!("blake3:{}", "0".repeat(64));
    component(temp, &["trust", "acme/plain", "--hash", &other])
        .assert()
        .code(1)
        .stderr(contains("that `--hash` asks for"));
    component(temp, &["trust", "acme/plain", "--hash", hash])
        .assert()
        .success()
        .stderr(contains("Trusted acme/plain 0.0.0"));
    assert_eq!(listed(temp)["components"][0]["trust"], "trusted");
    in_project(temp, &["generation"]).assert().success();
    fs::remove_dir_all(project.join("generated")).unwrap();

    component(temp, &["untrust", "acme/plain"])
        .assert()
        .success();
    refused(&["generation"]);
    component(temp, &["untrust", "acme/plain"])
        .assert()
        .code(1)
        .stderr(contains("nothing is trusted"));
}

/// The name alone doesn't make a file Comline's own.
#[test]
fn a_file_with_a_name_of_comlines_own_is_unsafe_too() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    wasm(temp, "real");
    component(temp, &["add", "real.wasm", "--name", "comline/rust"])
        .assert()
        .success()
        .stderr(contains("`comline/rust` is unsafe"));
    in_project(temp, &["generation"])
        .assert()
        .code(2)
        .stderr(contains("wasn't downloaded from Comline"));
    assert!(!project.join("generated").exists());
}

/// Used from where it's built, as whatever was built last, with no question.
#[test]
fn a_linked_build_is_used_as_it_is_built() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    fs::write(project.join("comline.toml"), NAMED).unwrap();
    let api = project.join("generated/rust/api.rs");
    let build = wasm(temp, "hostile");
    let link = ["link", "hostile.wasm", "--name", "acme/plain"];
    component(temp, &["link", "hostile.wasm", "--name", "comline/plain"])
        .assert()
        .code(1)
        .stderr(contains("a name for Comline's own"));
    component(temp, &link)
        .assert()
        .success()
        .stderr(contains("Linked acme/plain 0.0.0"));
    let generation = || in_project(temp, &["generation"]);
    generation()
        .assert()
        .success()
        .stderr(contains("acme/plain: your local build"));
    assert_eq!(fs::read(&api).unwrap(), b"x");
    component(temp, &["list"])
        .assert()
        .success()
        .stdout(contains("local build: "));
    assert_eq!(listed(temp)["components"][0]["trust"], "linked");

    // Built again, as something else.
    fs::copy(built().1.join("real.wasm"), &build).unwrap();
    generation().assert().success();
    assert_ne!(fs::read(&api).unwrap(), b"x");
    assert_eq!(listed(temp)["components"][0]["version"], "0.1.0");

    for (args, says) in [
        (&["update"][..], "acme/plain is your local build"),
        (&["trust", "acme/plain"], "needs no trust"),
    ] {
        component(temp, args)
            .assert()
            .success()
            .stderr(contains(says));
    }
    component(temp, &["remove", "acme/plain"])
        .assert()
        .code(1)
        .stderr(contains("component unlink acme/plain"));

    // A store that says it's linked isn't the user saying so.
    fs::rename(temp.join("trust.json"), temp.join("kept.json")).unwrap();
    generation()
        .assert()
        .code(1)
        .stderr(contains("and not by you"));
    fs::rename(temp.join("kept.json"), temp.join("trust.json")).unwrap();

    fs::remove_file(&build).unwrap();
    generation()
        .assert()
        .code(1)
        .stderr(contains("build it again"));
    component(temp, &["unlink", "acme/plain"])
        .assert()
        .success();
    component(temp, &["unlink", "acme/plain"])
        .assert()
        .code(1)
        .stderr(contains("isn't linked"));
    generation()
        .assert()
        .code(1)
        .stderr(contains("isn't installed"));
}

#[cfg(unix)]
#[test]
fn on_a_terminal_its_name_is_typed_to_trust_it() {
    use crate::store_terminal::{finish, on_terminal};
    use expectrl::Expect;

    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    fs::write(project.join("comline.toml"), NAMED).unwrap();
    wasm(temp, "hostile");
    component(temp, &["add", "hostile.wasm", "--name", "acme/plain"])
        .assert()
        .success();
    let trusted = || listed(temp)["components"][0]["trust"] == "trusted";
    for (answer, code, remembered) in [
        ("", 2, false),
        ("y", 2, false),
        ("once", 0, false),
        ("acme/plain", 0, true),
    ] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_comline"));
        command
            .current_dir(&project)
            .env("COMLINE_COMPONENTS", temp.join("components"))
            .env("COMLINE_TRUST", temp.join("trust.json"))
            .arg("generation");
        let mut session = on_terminal(command);
        let asked = session.expect("to stop:").unwrap();
        let asked = String::from_utf8_lossy(asked.before()).into_owned();
        assert!(asked.contains("is unsafe"), "{asked}");
        assert!(asked.contains("from: a file"), "{asked}");
        session.send_line(answer).unwrap();
        let (output, found) = finish(session);
        assert_eq!(found, code, "{answer:?}: {output}");
        assert_eq!(trusted(), remembered, "{answer:?}");
    }
    in_project(temp, &["generation"]).assert().success();
}
