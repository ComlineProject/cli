//! `comline component add` from a release: one served from this machine, laid
//! out as the shared release workflow publishes a generator.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use assert_cmd::Command;
use predicates::prelude::*;
use predicates::str::contains;
use serde_json::{json, Value};

use crate::component::{component, in_project, listed, wasm, with_section};
use crate::external::tree;
use crate::util::*;

const BIN: &str = "comline-gen-rust";
const HTML: &str = "comline-doc-html";

/// A repository's releases, over HTTP for as long as the tests run.
pub struct Repository {
    address: String,
    /// What its tags have before the version.
    tag: &'static str,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Repository {
    /// `comline-rust`, which releases a generator.
    pub fn new() -> Self {
        Self::at("comline-rust", "generator-v")
    }

    /// `generation`, which releases Comline's renderers.
    pub fn of_renderers() -> Self {
        Self::at("generation", "doc-html-v")
    }

    fn at(repository: &str, tag: &'static str) -> Self {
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
            address: format!("http://127.0.0.1:{port}/acme/{repository}"),
            tag,
            files,
            asked,
        };
        repository.put("info/refs", vec![]);
        repository.put("HEAD", b"ref: refs/heads/main\n".to_vec());
        repository
    }

    fn put(&self, path: &str, contents: Vec<u8>) {
        let path = format!("{}/{path}", self.path());
        self.files.lock().unwrap().insert(path, contents);
    }

    /// The address its owner's repositories are under.
    pub fn owner(&self) -> &str {
        self.address.rsplit_once('/').unwrap().0
    }

    /// Its address on this server.
    fn path(&self) -> String {
        let name = self.address.rsplit('/').next().unwrap();
        format!("/acme/{name}")
    }

    /// Tags `version`, as `git` lists a repository's tags.
    fn tag(&self, version: &str) {
        let mut files = self.files.lock().unwrap();
        let refs = format!("{}/info/refs", self.path());
        let refs = files.get_mut(&refs).unwrap();
        let line = format!("{}\trefs/tags/{}{version}\n", "1".repeat(40), self.tag);
        refs.extend(line.as_bytes());
    }

    /// Publishes a file of the release `version`.
    fn publish(&self, version: &str, file: &str, contents: Vec<u8>) {
        let path = format!("releases/download/{}{version}/{file}", self.tag);
        self.put(&path, contents);
    }

    /// How often a file with this end was asked for.
    pub fn asked_for(&self, end: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|path| path.ends_with(end)).count()
    }

    /// Tags and publishes a component as `version`, and returns its `.json`.
    pub fn release(&self, built: &Built, version: &str) -> Value {
        let bin = built.bin;
        let mut release = built.manifest.clone();
        release["version"] = json!(version);
        release["archives"] = json!({
            "component": { "file": format!("{bin}.tar.gz"), "size": built.archive.len() },
            "symbols": { "file": format!("{bin}-symbols.tar.gz"), "size": built.symbols.len() },
        });
        self.tag(version);
        self.publish(version, &format!("{bin}.json"), encoded(&release));
        self.publish(version, &format!("{bin}.tar.gz"), built.archive.clone());
        let symbols = format!("{bin}-symbols.tar.gz");
        self.publish(version, &symbols, built.symbols.clone());
        release
    }
}

/// What the release workflow makes of a fixture generator or renderer, which
/// states version 0.1.0.
pub struct Built {
    /// What its files are called.
    bin: &'static str,
    manifest: Value,
    archive: Vec<u8>,
    symbols: Vec<u8>,
}

impl Built {
    pub fn new(temp: &Path, name: &str) -> Self {
        Self::at(temp, name, "0.1.0")
    }

    /// The same, stating another `version`, which has to be as long.
    pub fn at(temp: &Path, name: &str, version: &str) -> Self {
        Self::of(temp, name, version, "real", BIN)
    }

    /// Comline's HTML renderer.
    pub fn renderer(temp: &Path) -> Self {
        Self::of(temp, "comline/doc-html", "0.1.0", "renderer-html", HTML)
    }

    fn of(temp: &Path, name: &str, version: &str, fixture: &str, bin: &'static str) -> Self {
        let temp = temp.join(format!("build-{}-{version}", name.replace('/', "-")));
        fs::create_dir(&temp).unwrap();
        let generator = wasm(&temp, fixture);
        let mut bytes = fs::read(&generator).unwrap();
        for at in 0..bytes.len() - version.len() {
            if bytes[at..].starts_with(b"0.1.0") {
                bytes[at..at + version.len()].copy_from_slice(version.as_bytes());
            }
        }
        fs::write(&generator, bytes).unwrap();
        with_section(&generator, "build_id", name.as_bytes());
        let symbols = temp.join("symbols.wasm");
        fs::copy(&generator, &symbols).unwrap();
        with_section(&symbols, ".debug_line", b"lines");
        let args = [
            "add",
            &format!("{fixture}.wasm"),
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
            bin,
            archive: archive(&[
                (format!("{bin}/README.md"), b"Read me"),
                (format!("{bin}/{bin}.wasm"), &wasm),
                (format!("{bin}/component.json"), &manifest),
            ]),
            symbols: archive(&[(
                format!("{bin}-symbols/{bin}.wasm"),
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
    add(&[])
        .assert()
        .success()
        .stderr(contains("this comline can't use 0.4.0"))
        .stderr(contains("Installed acme/rust 0.1.0"))
        .stderr(contains("no debug symbols"))
        .stderr(contains("`acme/rust` is unsafe"));
    let one = &listed(temp)["components"][0];
    assert_eq!(one["hash"], built.manifest["hash"]);
    assert_eq!(one["symbols"], built.manifest["symbols"]);
    assert_eq!(one["symbols_installed"], false);

    // Its symbols alone.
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
    let wasm = fs::read(temp.join("build-acme-rust-0.1.0/symbols.wasm")).unwrap();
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

/// Comline's HTML renderer comes from `generation`, by its name alone. It's used
/// without a question, and renders what the built-in one does.
#[test]
fn comlines_renderer_is_downloaded_and_takes_the_built_in_ones_place() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let repository = Repository::of_renderers();
    repository.release(&Built::renderer(temp), "0.1.0");
    let project = fixture_project(temp);
    let run = |mut command: Command| {
        command.env("COMLINE_TEST_REPOSITORIES", repository.owner());
        command.assert()
    };
    let doc = || {
        run(in_project(
            temp,
            &["doc", "--out", "site", "--format", "html"],
        ))
    };
    let pages = || {
        let mut pages = tree(&project.join("site"));
        // Beside the pages: what each was rendered with.
        pages.retain(|(path, _)| path.extension().is_some_and(|e| e != "json"));
        fs::remove_dir_all(project.join("site")).unwrap();
        pages
    };
    doc().success();
    let builtin = pages();
    assert!(!builtin.is_empty());

    // Named and missing: what to run needs no `--from`.
    let named = "[doc]\nrenderer = { name = \"comline/doc-html\" }\n";
    fs::write(project.join("comline.toml"), named).unwrap();
    doc()
        .code(2)
        .stderr(contains("comline component add comline/doc-html"))
        .stderr(contains("--from").not());
    fs::remove_file(project.join("comline.toml")).unwrap();

    run(component(temp, &["add", "comline/doc-html"]))
        .success()
        .stderr(contains("Installed comline/doc-html 0.1.0"))
        .stderr(contains("unsafe").not());
    let list = run(component(temp, &["list", "--json"]));
    let list: Value = serde_json::from_slice(&list.get_output().stdout).unwrap();
    assert_eq!(list["components"][0]["trust"], "official");

    doc()
        .success()
        .stderr(contains("html: installed renderer comline/doc-html"));
    assert!(builtin == pages());
}

/// `name version` of each installed component.
fn installed(temp: &Path) -> Vec<String> {
    let listed = listed(temp);
    let shown = |c: &Value| {
        let text = |key: &str| c[key].as_str().unwrap().to_string();
        format!("{} {}", text("name"), text("version"))
    };
    let components = listed["components"].as_array().unwrap();
    components.iter().map(shown).collect()
}

#[test]
fn an_update_installs_the_newest_release_beside_the_old_one() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let old = Built::new(temp, "acme/rust");
    let new = Built::at(temp, "acme/rust", "0.2.0");
    let repository = Repository::new();
    repository.release(&old, "0.1.0");
    let add = ["add", "acme/rust", "--symbols", "--from"];
    let add = [&add[..], &[&repository.address, "--hash", old.hash()]].concat();
    component(temp, &add).assert().success();
    assert_eq!(
        listed(temp)["components"][0]["repository"],
        json!(repository.address)
    );
    component(temp, &["update"])
        .assert()
        .success()
        .stderr(contains("acme/rust 0.1.0 is the newest"));

    repository.release(&new, "0.2.0");
    let trust = ["trust", "acme/rust", "--hash", old.hash()];
    component(temp, &trust).assert().success();
    let other = component(temp, &["update", "acme/rust", "--hash", old.hash()]);
    { other }.assert().failure().stderr(contains(new.hash()));
    assert_eq!(installed(temp), ["acme/rust 0.1.0"]);

    component(temp, &["update", "acme/rust", "--hash", new.hash()])
        .assert()
        .success()
        .stderr(contains("Installed acme/rust 0.2.0"))
        .stderr(contains("with its debug symbols"))
        .stderr(contains("remove acme/rust --version 0.1.0"))
        .stderr(contains("`acme/rust` is unsafe"));
    assert_eq!(installed(temp), ["acme/rust 0.2.0", "acme/rust 0.1.0"]);
    let trust: Vec<_> = (0..2)
        .map(|i| listed(temp)["components"][i]["trust"].clone())
        .collect();
    assert_eq!(trust, ["unsafe", "trusted"], "one version is trusted");
    component(temp, &["update"])
        .assert()
        .success()
        .stderr(contains("acme/rust 0.2.0 is the newest"));
}

#[test]
fn an_update_goes_on_past_what_it_cannot_update() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let (acme, own) = (Repository::new(), Repository::new());
    let update = |args: &[&str]| {
        let mut command = component(temp, &[&["update"], args].concat());
        command.env("COMLINE_TEST_REPOSITORIES", own.owner());
        command
    };
    update(&[])
        .assert()
        .success()
        .stderr(contains("No components installed"));
    update(&["comline/rust"])
        .assert()
        .failure()
        .stderr(contains("`comline/rust` isn't installed"));

    let theirs = Built::new(temp, "acme/rust");
    acme.release(&theirs, "0.1.0");
    let add = ["add", "acme/rust", "--from", &acme.address, "--hash"];
    let add = [&add[..], &[theirs.hash()]].concat();
    component(temp, &add).assert().success();
    // A release that isn't what its `.json` says.
    let mut wrong = theirs.manifest.clone();
    wrong["version"] = json!("0.3.0");
    wrong["archives"] = json!({ "component": { "file": "../x", "size": 1 } });
    acme.tag("0.3.0");
    acme.publish("0.3.0", &format!("{BIN}.json"), encoded(&wrong));

    // From files: Comline's own is found all the same, anyone else's isn't.
    for name in ["acme/filed", "comline/rust"] {
        let file = wasm(temp, "real");
        with_section(&file, "build_id", name.as_bytes());
        let add = ["add", "real.wasm", "--name", name];
        component(temp, &add).assert().success();
    }
    own.release(&Built::at(temp, "comline/rust", "0.2.0"), "0.2.0");

    update(&[])
        .assert()
        .code(1)
        .stderr(contains("acme/filed was installed from a file: skipped"))
        .stderr(contains("isn't a file's name"))
        .stderr(contains("Installed comline/rust 0.2.0"));
    let after = [
        "acme/filed 0.1.0",
        "acme/rust 0.1.0",
        "comline/rust 0.2.0",
        "comline/rust 0.1.0",
    ];
    assert_eq!(installed(temp), after);
    assert_eq!(own.asked_for("-symbols.tar.gz"), 0, "it had none");
    let mut list = component(temp, &["list", "--json"]);
    list.env("COMLINE_TEST_REPOSITORIES", own.owner());
    let list: Value = serde_json::from_slice(&list.output().unwrap().stdout).unwrap();
    let trust = |i: usize| list["components"][i]["trust"].clone();
    assert_eq!((trust(2), trust(3)), (json!("official"), json!("unsafe")));
    update(&["acme/filed"])
        .assert()
        .failure()
        .stderr(contains("component add acme/filed"));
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
