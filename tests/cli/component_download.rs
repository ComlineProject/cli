//! `comline component add` from a release: one served from this machine, laid
//! out as the shared release workflow publishes a generator.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use predicates::prelude::*;
use predicates::str::contains;
use serde_json::{json, Value};

use crate::component::{component, listed, wasm, with_section};

const BIN: &str = "comline-gen-rust";

/// A repository's releases, over HTTP for as long as the tests run.
pub struct Repository {
    address: String,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Repository {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let files = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (served, log) = (Arc::clone(&files), Arc::clone(&asked));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(Ok(request)) = lines.next() else {
                    continue;
                };
                // The headers, up to the empty line.
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let path = request.split([' ', '?']).nth(1).unwrap_or_default();
                log.lock().unwrap().push(path.to_string());
                let file = served.lock().unwrap().get(path).cloned();
                let status = if file.is_some() {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let body = file.unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        let repository = Repository {
            address: format!("http://127.0.0.1:{port}/acme/comline-rust"),
            files,
            asked,
        };
        repository.put("info/refs", vec![]);
        repository.put("HEAD", b"ref: refs/heads/main\n".to_vec());
        repository
    }

    fn put(&self, path: &str, contents: Vec<u8>) {
        let path = format!("/acme/comline-rust/{path}");
        self.files.lock().unwrap().insert(path, contents);
    }

    /// The address its owner's repositories are under.
    pub fn owner(&self) -> &str {
        self.address.strip_suffix("/comline-rust").unwrap()
    }

    /// Tags `version`, as `git` lists a repository's tags.
    fn tag(&self, version: &str) {
        let mut files = self.files.lock().unwrap();
        let refs = files.get_mut("/acme/comline-rust/info/refs").unwrap();
        let line = format!("{}\trefs/tags/generator-v{version}\n", "1".repeat(40));
        refs.extend(line.as_bytes());
    }

    /// Publishes a file of the release `version`.
    fn publish(&self, version: &str, file: &str, contents: Vec<u8>) {
        let path = format!("releases/download/generator-v{version}/{file}");
        self.put(&path, contents);
    }

    /// How often a file with this end was asked for.
    pub fn asked_for(&self, end: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|path| path.ends_with(end)).count()
    }

    /// Tags and publishes a generator as `version`, and returns its `.json`.
    pub fn release(&self, built: &Built, version: &str) -> Value {
        let mut release = built.manifest.clone();
        release["version"] = json!(version);
        release["archives"] = json!({
            "component": { "file": format!("{BIN}.tar.gz"), "size": built.archive.len() },
            "symbols": { "file": format!("{BIN}-symbols.tar.gz"), "size": built.symbols.len() },
        });
        self.tag(version);
        self.publish(version, &format!("{BIN}.json"), encoded(&release));
        self.publish(version, &format!("{BIN}.tar.gz"), built.archive.clone());
        let symbols = format!("{BIN}-symbols.tar.gz");
        self.publish(version, &symbols, built.symbols.clone());
        release
    }
}

/// What the release workflow makes of the fixture generator, which states
/// version 0.1.0.
pub struct Built {
    manifest: Value,
    archive: Vec<u8>,
    symbols: Vec<u8>,
}

impl Built {
    pub fn new(temp: &Path, name: &str) -> Self {
        let temp = temp.join("build");
        fs::create_dir(&temp).unwrap();
        let generator = wasm(&temp, "real");
        with_section(&generator, "build_id", b"one");
        let symbols = temp.join("symbols.wasm");
        fs::copy(&generator, &symbols).unwrap();
        with_section(&symbols, ".debug_line", b"lines");
        let args = [
            "add",
            "real.wasm",
            "--name",
            name,
            "--symbols",
            "symbols.wasm",
        ];
        component(&temp, &args).assert().success();
        // What the store wrote is what a release says.
        let dir = PathBuf::from(listed(&temp)["components"][0]["path"].as_str().unwrap());
        let manifest = fs::read(dir.join("component.json")).unwrap();
        let wasm = fs::read(&generator).unwrap();
        Built {
            archive: archive(&[
                (format!("{BIN}/README.md"), b"Read me"),
                (format!("{BIN}/{BIN}.wasm"), &wasm),
                (format!("{BIN}/component.json"), &manifest),
            ]),
            symbols: archive(&[(
                format!("{BIN}-symbols/{BIN}.wasm"),
                &fs::read(&symbols).unwrap(),
            )]),
            manifest: serde_json::from_slice(&manifest).unwrap(),
        }
    }

    fn hash(&self) -> &str {
        self.manifest["hash"].as_str().unwrap()
    }
}

fn encoded(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

fn archive(files: &[(String, &[u8])]) -> Vec<u8> {
    let compressed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut archive = tar::Builder::new(compressed);
    for (path, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        archive.append_data(&mut header, path, *contents).unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

#[test]
fn the_newest_published_release_is_downloaded() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let built = Built::new(temp, "acme/rust");
    let repository = Repository::new();
    repository.release(&built, "0.1.0");
    repository.release(&built, "0.2.0-rc.1");
    // Tagged, with its release still a draft.
    repository.tag("0.3.0");
    // For a comline to come.
    let mut newer = built.manifest.clone();
    newer["version"] = json!("0.4.0");
    newer["description"]["protocols"] = json!([7, 9]);
    newer["archives"] = json!({ "component": { "file": "x.tar.gz", "size": 1 } });
    repository.tag("0.4.0");
    repository.publish("0.4.0", &format!("{BIN}.json"), encoded(&newer));

    let from = ["add", "acme/rust", "--from", &repository.address];
    let add = |more: &[&str]| component(temp, &[&from[..], more].concat());
    // It isn't Comline's own, and there's nobody to ask.
    add(&[])
        .assert()
        .code(2)
        .stderr(contains("it isn't one of Comline's own"))
        .stderr(contains(format!("--hash {}", built.hash())));
    assert_eq!(repository.asked_for(".tar.gz"), 0, "nothing was downloaded");
    assert!(!temp.join("components").exists());

    let accepted = ["--hash", built.hash()];
    add(&accepted)
        .assert()
        .success()
        .stderr(contains("this comline can't use 0.4.0"))
        .stderr(contains("Installed acme/rust 0.1.0"))
        .stderr(contains("no debug symbols"));
    let one = &listed(temp)["components"][0];
    assert_eq!(one["hash"], built.manifest["hash"]);
    assert_eq!(one["symbols"], built.manifest["symbols"]);
    assert_eq!(one["symbols_installed"], false);

    // Its symbols alone, and no question about what's installed already.
    add(&["--symbols"])
        .assert()
        .success()
        .stderr(contains("acme/rust 0.1.0 is already installed"))
        .stderr(contains("with its debug symbols"));
    assert_eq!(repository.asked_for(&format!("{BIN}.tar.gz")), 1);
    assert_eq!(listed(temp)["components"][0]["symbols_installed"], true);
}

#[test]
fn what_is_not_as_its_release_says_is_not_installed() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let built = Built::new(temp, "acme/rust");
    let repository = Repository::new();
    let release = repository.release(&built, "0.1.0");
    let add = |more: &[&str]| {
        let args = ["add", "acme/rust", "--from", &repository.address];
        component(temp, &[&args[..], more].concat())
    };
    let accepted = ["--hash", built.hash()];
    let refused = |why: &str| {
        add(&accepted).assert().code(1).stderr(contains(why));
        assert!(!temp.join("components").exists(), "{why}");
    };
    let json = format!("{BIN}.json");
    let tar = format!("{BIN}.tar.gz");

    // Another hash than the one accepted.
    let other = format!("blake3:{}", "0".repeat(64));
    add(&["--hash", &other])
        .assert()
        .code(1)
        .stderr(contains("that `--hash` asks for"));
    // Other files, larger or not.
    let wasm = fs::read(temp.join("build/symbols.wasm")).unwrap();
    let swapped = archive(&[(format!("{BIN}/{BIN}.wasm"), &wasm)]);
    let mut resized = release.clone();
    resized["archives"]["component"]["size"] = json!(swapped.len());
    repository.publish("0.1.0", &json, encoded(&resized));
    repository.publish("0.1.0", &tar, swapped);
    refused("isn't what its release says: its hash is");
    let mut small = release.clone();
    small["archives"]["component"]["size"] = json!(10);
    repository.publish("0.1.0", &json, encoded(&small));
    refused("is larger than the 10 bytes it can be");
    // The right file, described wrongly.
    repository.publish("0.1.0", &tar, built.archive.clone());
    let mut boast = release.clone();
    boast["description"]["languages"][0]["versions"]["floor"] = json!("1.0.0");
    repository.publish("0.1.0", &json, encoded(&boast));
    refused("isn't what its release says it is");
    // A file elsewhere, another component, a format to come.
    for (key, value, why) in [
        (
            "archives",
            json!({ "component": { "file": "../x", "size": 1 } }),
            "isn't a file's name",
        ),
        ("name", json!("acme/go"), "it's for `acme/go`"),
        ("manifest", json!(99), "a newer comline is needed"),
    ] {
        let mut wrong = release.clone();
        wrong[key] = value;
        repository.publish("0.1.0", &json, encoded(&wrong));
        refused(why);
    }
}

#[test]
fn what_is_not_there_is_an_error_that_says_so() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let repository = Repository::new();
    let add = |args: &[&str]| component(temp, &[&["add"], args].concat());
    let from = ["acme/rust", "--from", &repository.address];
    add(&from)
        .assert()
        .code(1)
        .stderr(contains("has no release of `acme/rust` yet"));
    add(&[&from[..], &["--version", "1.0.0"]].concat())
        .assert()
        .code(1)
        .stderr(contains("has no release of `acme/rust` 1.0.0"));
    let nowhere = repository.address.replace("comline-rust", "nothing");
    add(&["acme/rust", "--from", &nowhere])
        .assert()
        .code(1)
        .stderr(contains("couldn't list the versions in"));

    // Before anything is asked of anyone.
    let before = repository.asked.lock().unwrap().len();
    for (args, why) in [
        (vec!["acme/rust"], "--from <https address>"),
        (
            vec!["comline/rust", "--from", &repository.address],
            "a name for Comline's own",
        ),
        (
            vec!["acme/rust", "--from", "http://example.com/a/b"],
            "https address",
        ),
        (
            vec!["acme/rust", "--name", "acme/go"],
            "installed from a file",
        ),
        (vec!["./x.wasm", "--version", "1.0.0"], "isn't one"),
    ] {
        // Long messages are wrapped, so a part that isn't.
        let words = why.split(' ').next_back().unwrap().to_string();
        add(&args).assert().code(1).stderr(contains(words));
    }
    assert_eq!(repository.asked.lock().unwrap().len(), before);
}

/// How a sealed network gets one: the release's files, carried there.
#[test]
fn a_releases_archive_is_installed_from_a_file() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let built = Built::new(temp, "acme/rust");
    fs::write(temp.join("rust.tar.gz"), &built.archive).unwrap();
    fs::write(temp.join("symbols.tar.gz"), &built.symbols).unwrap();
    component(temp, &["add", "rust.tar.gz", "--symbols", "symbols.tar.gz"])
        .assert()
        .success()
        .stderr(contains("Installed acme/rust 0.1.0"))
        .stderr(contains("with its debug symbols"));
    assert_eq!(
        listed(temp)["components"][0]["hash"],
        built.manifest["hash"]
    );

    for (contents, why) in [
        (archive(&[]), "it has no `.wasm`"),
        (built.archive[..500].to_vec(), "couldn't unpack it"),
    ] {
        fs::write(temp.join("bad.tar.gz"), contents).unwrap();
        component(temp, &["add", "bad.tar.gz"])
            .assert()
            .code(1)
            .stderr(contains(why).and(contains("bad.tar.gz")));
    }
}

/// On a terminal, someone else's is asked about.
#[cfg(unix)]
#[test]
fn someone_elses_is_installed_after_a_yes() {
    use crate::store_terminal::{finish, on_terminal, question};
    use expectrl::Expect;

    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let built = Built::new(temp, "acme/rust");
    let repository = Repository::new();
    repository.release(&built, "0.1.0");
    for (answer, says) in [("n", "Cancelled"), ("y", "Installed acme/rust 0.1.0")] {
        assert!(!temp.join("components").exists());
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_comline"));
        command
            .current_dir(temp)
            .env("COMLINE_COMPONENTS", temp.join("components"))
            .args([
                "component",
                "add",
                "acme/rust",
                "--from",
                &repository.address,
            ]);
        let mut session = on_terminal(command);
        let asked = question(&mut session);
        assert!(asked.contains("isn't one of Comline's own"), "{asked}");
        assert!(asked.contains(built.hash()), "{asked}");
        session.send_line(answer).unwrap();
        let (output, code) = finish(session);
        assert!(output.contains(says), "{output}");
        assert_eq!(code, 0);
    }
}
