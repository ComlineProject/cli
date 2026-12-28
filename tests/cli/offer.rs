//! A generator that's needed and isn't installed: offered on a terminal, and
//! elsewhere an error that says what to run.

use std::fs;
use std::path::Path;

use predicates::prelude::*;
use predicates::str::contains;

use crate::component::in_project;
use crate::component_download::{Built, Repository};
use crate::util::*;

/// The fixture project with a target that names Comline's own Rust generator.
fn naming(temp: &Path, version: &str) {
    let target = format!(
        "[[generate.target]]\nlanguage = \"rust\"\ngenerator = {{ name = \"comline/rust\"{version} }}\n"
    );
    fs::write(fixture_project(temp).join("comline.toml"), target).unwrap();
}

/// Comline's own releases on this machine, with the Rust generator 0.1.0.
fn released(temp: &Path) -> Repository {
    let repository = Repository::new();
    repository.release(&Built::new(temp, "comline/rust"), "0.1.0");
    repository
}

#[test]
fn without_a_terminal_it_says_what_to_run() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let repository = Repository::new();
    for (version, command) in [
        ("", "comline component add comline/rust`"),
        (", version = \"0.1.0\"", "add comline/rust --version 0.1.0`"),
    ] {
        naming(temp, version);
        in_project(temp, &["generation"])
            .env("COMLINE_TEST_REPOSITORIES", repository.owner())
            .assert()
            .code(2)
            .stderr(contains("isn't installed"))
            .stderr(predicate::function(|text: &str| {
                // Long lines are wrapped.
                let words: Vec<_> = text.split_whitespace().filter(|w| *w != "│").collect();
                words.join(" ").contains(command)
            }));
    }
    assert_eq!(repository.asked_for(""), 0, "nothing was looked up");
    assert!(!temp.join("components").exists());
}

#[cfg(unix)]
mod on_a_terminal {
    use super::*;
    use crate::component::listed;
    use crate::store_terminal::{finish, on_terminal};
    use expectrl::session::OsSession;
    use expectrl::Expect;

    fn start(temp: &Path, repository: &Repository, dir: &str, args: &[&str]) -> OsSession {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_comline"));
        command
            .current_dir(temp.join(dir))
            .env("COMLINE_COMPONENTS", temp.join("components"))
            .env("COMLINE_CACHE", test_cache())
            .env("COMLINE_TEST_REPOSITORIES", repository.owner())
            .args(args);
        on_terminal(command)
    }

    /// Waits for the offer, and returns what was said before it.
    fn offered(session: &mut OsSession) -> String {
        let before = session.expect("[Y/n]").unwrap();
        let before = String::from_utf8_lossy(before.before()).into_owned();
        assert!(before.contains("isn't installed"), "{before}");
        assert!(before.contains("Install comline/rust 0.1.0 ("), "{before}");
        before
    }

    #[test]
    fn a_no_installs_nothing_and_enter_installs_it() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path();
        naming(temp, "");
        let repository = released(temp);

        let mut session = start(temp, &repository, "proj", &["generation"]);
        offered(&mut session);
        session.send_line("n").unwrap();
        let (output, code) = finish(session);
        assert_eq!(code, 2, "{output}");
        assert!(output.contains("comline component add"), "{output}");
        assert_eq!(repository.asked_for(".tar.gz"), 0);
        assert!(!temp.join("components").exists());

        let mut session = start(temp, &repository, "proj", &["generation"]);
        offered(&mut session);
        session.send_line("").unwrap();
        let (output, code) = finish(session);
        assert_eq!(code, 0, "{output}");
        assert!(output.contains("Installed comline/rust 0.1.0"), "{output}");
        assert!(temp.join("proj/generated/rust/api.rs").exists());
        assert_eq!(listed(temp)["components"][0]["name"], "comline/rust");
    }

    #[test]
    fn the_version_a_package_was_proven_with_is_offered() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path();
        let project = fixture_project(temp);
        let config = fs::read_to_string(project.join("config.idp")).unwrap();
        let named = format!(
            "rust#1.85.0 = {{ generator = {{ name = \"comline/rust\" version = \"0.1.0\" hash = \"blake3:{}\" }} }}",
            "0".repeat(64)
        );
        let config = config.replace("rust#1.85.0 = {}", &named);
        fs::write(project.join("config.idp"), config).unwrap();
        let repository = released(temp);
        repository.release(&Built::at(temp, "comline/rust", "0.2.0"), "0.2.0");

        let mut session = start(temp, &repository, "proj", &["generation"]);
        assert!(offered(&mut session).contains("was proven with"));
        session.send_line("y").unwrap();
        let (output, code) = finish(session);
        assert_eq!(code, 0, "{output}");
        assert_eq!(listed(temp)["components"][0]["version"], "0.1.0");
        // Its release isn't the file the package names.
        assert!(output.contains("isn't what these packages"), "{output}");
    }

    #[test]
    fn a_failed_lookup_says_how_else_to_get_it() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path();
        naming(temp, "");
        let repository = Repository::new();
        let session = start(temp, &repository, "proj", &["generation"]);
        let (output, code) = finish(session);
        assert_eq!(code, 2, "{output}");
        assert!(output.contains("no release"), "{output}");
        assert!(output.contains("Without a network"), "{output}");
    }

    #[test]
    fn a_package_that_declares_rust_is_enough() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path();
        let repository = released(temp);

        // Made anyway after a no, and asked again when it's built.
        let mut session = start(temp, &repository, "", &["package", "new", "one"]);
        offered(&mut session);
        session.send_line("n").unwrap();
        let (output, code) = finish(session);
        assert_eq!(code, 0, "{output}");
        assert!(output.contains("comline component add"), "{output}");
        assert!(temp.join("one/config.idp").exists());

        let mut session = start(temp, &repository, "one", &["package", "build"]);
        offered(&mut session);
        session.send_line("n").unwrap();
        let (output, code) = finish(session);
        assert_eq!(code, 2, "{output}");
        assert!(!output.contains("build failed"), "{output}");
        assert!(!temp.join("one/.comline/refs/heads/main").exists());

        let mut session = start(temp, &repository, "one", &["package", "build"]);
        offered(&mut session);
        session.send_line("y").unwrap();
        let (output, code) = finish(session);
        assert_eq!(code, 0, "{output}");
        assert!(temp.join("one/.comline/refs/heads/main").exists());

        let session = start(temp, &repository, "one", &["generation"]);
        let (output, code) = finish(session);
        assert_eq!(code, 0, "{output}");
    }
}

/// The same without a terminal, as in CI.
#[test]
fn a_package_that_declares_rust_does_not_build_without_it() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    fixture_project(temp);
    for args in [&["package", "build"][..], &["generation"]] {
        in_project(temp, args)
            .assert()
            .code(2)
            .stderr(contains("generates Rust"))
            .stderr(contains("comline component add"));
    }
}
