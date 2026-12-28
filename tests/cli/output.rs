//! Which directories a target's `out` can be (cli#258): `generation`
//! overwrites files in it and `generation clean` removes it whole, so neither
//! may start on one that holds something else of the project's.

use std::fs;
use std::path::{Path, PathBuf};

use predicates::prelude::*;

use crate::external::tree;
use crate::util::*;

/// The fixture package at `<temp>/proj`, built once, and `<temp>/client`, an
/// application that generates it, with code of its own.
fn package_and_client(temp: &Path) -> (PathBuf, PathBuf) {
    let package = fixture_project(temp);
    comline_cmd()
        .current_dir(&package)
        .args(["package", "build"])
        .assert()
        .success();
    let client = temp.join("client");
    fs::create_dir_all(client.join("src")).unwrap();
    fs::write(client.join("src/main.rs"), "fn main() {}\n").unwrap();
    (package, client)
}

fn write_config(dir: &Path, toml: &str) {
    fs::write(dir.join("comline.toml"), toml).unwrap();
}

/// Runs `args` in `dir`, which is refused with `why`, and changes nothing
/// under `temp`.
#[track_caller]
fn refused(temp: &Path, dir: &Path, args: &[&str], why: &str) {
    let before = tree(temp);
    comline_cmd()
        .current_dir(dir)
        .args(args)
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains(why));
    assert!(before == tree(temp), "{args:?} changed something");
}

/// Every command that writes to a target's `out`, removes it or checks it.
const COMMANDS: [&[&str]; 4] = [
    &["generation"],
    &["generation", "clean"],
    &["generation", "clean", "--target", "rust"],
    &["config", "check"],
];

#[test]
fn a_package_keeps_its_history_schemas_and_directory() {
    let temp = tempfile::tempdir().unwrap();
    let (package, _) = package_and_client(temp.path());
    for (out, why) in [
        (".comline", "version history"),
        (".comline/generated", "version history"),
        ("src", "for its schemas"),
        ("src/generated", "for its schemas"),
        (".", "the project's own directory"),
        ("..", "the project's own directory"),
    ] {
        write_config(&package, &format!("[generate]\nout = \"{out}\"\n"));
        for command in COMMANDS {
            refused(temp.path(), &package, command, why);
        }
        write_config(&package, "");
        refused(temp.path(), &package, &["generation", "--out", out], why);
    }
}

#[test]
fn an_application_keeps_its_directory_and_its_packages() {
    let temp = tempfile::tempdir().unwrap();
    let (_, client) = package_and_client(temp.path());
    for (out, why) in [
        (".", "the project's own directory"),
        ("../proj", "the directory of the package"),
        ("../proj/src/generated", "for its schemas"),
        ("../proj/.comline/rust", "version history"),
    ] {
        write_config(
            &client,
            &format!("package = \"../proj\"\n[generate]\nout = \"{out}\"\n"),
        );
        for command in COMMANDS {
            refused(temp.path(), &client, command, why);
        }
    }
}

/// An application has no schemas in its `src`, and its code often has to be
/// there.
#[test]
fn an_application_generates_into_a_directory_in_its_src() {
    let temp = tempfile::tempdir().unwrap();
    let (_, client) = package_and_client(temp.path());
    write_config(
        &client,
        "package = \"../proj\"\n[generate]\nout = \"src/generated\"\n",
    );
    comline_cmd()
        .current_dir(&client)
        .args(["config", "check"])
        .assert()
        .success();
    comline_cmd()
        .current_dir(&client)
        .arg("generation")
        .assert()
        .success();
    assert!(client.join("src/generated/rust/api.rs").is_file());
    comline_cmd()
        .current_dir(&client)
        .args(["generation", "clean"])
        .assert()
        .success();
    assert!(!client.join("src/generated").exists());
    assert!(client.join("src/main.rs").is_file());
}

#[test]
fn the_environments_out_is_checked_too() {
    let temp = tempfile::tempdir().unwrap();
    let (package, _) = package_and_client(temp.path());
    let before = tree(temp.path());
    for command in COMMANDS {
        comline_cmd()
            .current_dir(&package)
            .env("COMLINE_GENERATE_OUT", ".comline")
            .args(command)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("version history"));
    }
    assert!(before == tree(temp.path()));
}

#[test]
fn a_layout_stays_in_out() {
    let temp = tempfile::tempdir().unwrap();
    let (package, _) = package_and_client(temp.path());
    write_config(
        &package,
        "[generate]\nlayout = \"../src/{{namespace}}.{{ext}}\"\n",
    );
    for command in COMMANDS {
        refused(temp.path(), &package, command, "files go under `out`");
    }
}

/// A package that was never built has no version, so this layout would start
/// at the root of the file system.
#[test]
fn a_layout_starting_with_a_version_there_isnt_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let package = fixture_project(temp.path());
    write_config(
        &package,
        "[generate]\nlayout = \"{{package_version}}/{{namespace}}.{{ext}}\"\n",
    );
    refused(
        temp.path(),
        &package,
        &["generation", "--dry-run"],
        "files go under `out`",
    );
}

#[test]
fn documentation_stays_out_of_the_history() {
    let temp = tempfile::tempdir().unwrap();
    let (package, _) = package_and_client(temp.path());
    let why = "documentation can't go to";
    refused(
        temp.path(),
        &package,
        &["doc", "--out", ".comline/docs"],
        why,
    );
    write_config(&package, "[doc]\nout = \".comline\"\n");
    refused(temp.path(), &package, &["doc"], why);
    refused(temp.path(), &package, &["config", "check"], why);
}

/// `config show` still shows what the file says, with what's wrong with it.
#[test]
fn config_show_warns() {
    let temp = tempfile::tempdir().unwrap();
    let (package, _) = package_and_client(temp.path());
    write_config(&package, "[generate]\nout = \"src/generated\"\n");
    comline_cmd()
        .current_dir(&package)
        .args(["config", "show"])
        .assert()
        .success()
        .stderr(
            predicate::str::contains("src/generated")
                .and(predicate::str::contains("for its schemas")),
        );
}
