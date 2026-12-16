//! Consumer configs (docs#217): a `comline.toml` that names the package it
//! generates, in the consumer's own directory. The commands that read a
//! `comline.toml` find the nearest one and follow its `package`; the ones
//! that change a package say where it is.

use std::fs;
use std::path::{Path, PathBuf};

use predicates::prelude::*;

use crate::util::*;

/// The fixture package at `<temp>/proj`, and `<temp>/client`, a consumer
/// whose `comline.toml` generates it.
fn consumer(temp: &Path) -> (PathBuf, PathBuf) {
    let package = fixture_project(temp);
    let client = temp.join("client");
    fs::create_dir_all(client.join("src")).unwrap();
    fs::write(client.join("comline.toml"), "package = \"../proj\"\n").unwrap();
    (package, client)
}

#[test]
fn a_consumer_generates_the_package_into_its_own_tree() {
    let temp = tempfile::tempdir().unwrap();
    let (package, client) = consumer(temp.path());

    // From a directory below the consumer's: the nearest comline.toml.
    comline_cmd()
        .current_dir(client.join("src"))
        .arg("generation")
        .assert()
        .success();

    assert!(client.join("generated/rust").is_dir());
    assert!(!package.join("generated").exists());
    assert!(!client.join("src/generated").exists());

    comline_cmd()
        .current_dir(&client)
        .args(["generation", "clean"])
        .assert()
        .success();
    assert!(!client.join("generated").exists());
}

#[test]
fn config_reads_a_file_by_another_name() {
    let temp = tempfile::tempdir().unwrap();
    let (_, client) = consumer(temp.path());
    let ci = temp.path().join("ci");
    fs::create_dir_all(&ci).unwrap();
    fs::write(
        ci.join("comline.server.toml"),
        "package = \"../proj\"\n[generate]\nout = \"server\"\n",
    )
    .unwrap();

    // `--config` reads the given file, wherever the command runs.
    comline_cmd()
        .current_dir(&client)
        .args(["--config", "../ci/comline.server.toml", "generation"])
        .assert()
        .success();
    assert!(ci.join("server/rust").is_dir());
    assert!(!client.join("generated").exists());

    comline_cmd()
        .current_dir(&client)
        .args(["--config", "x.toml", "--path", "."])
        .arg("generation")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn a_command_that_changes_the_package_says_where_it_is() {
    let temp = tempfile::tempdir().unwrap();
    let (_, client) = consumer(temp.path());

    for args in [
        &["package", "build"][..],
        &["package", "check"],
        &["deps", "remove", "x"],
        &["store", "status"],
    ] {
        comline_cmd()
            .current_dir(&client)
            .args(args)
            .assert()
            .code(2)
            .stderr(predicate::str::contains("is not a package"))
            .stderr(predicate::str::contains("generates the package in"))
            .stderr(predicate::str::contains("proj"));
    }
}

#[test]
fn reading_commands_follow_the_package() {
    let temp = tempfile::tempdir().unwrap();
    let (package, client) = consumer(temp.path());
    add_to_config(
        &package,
        "dependencies = {\n    shared = { path = \"../shared\" }\n}",
    );

    // The package's dependencies, from the consumer's directory.
    comline_cmd()
        .current_dir(&client)
        .args(["deps", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shared"));
}

#[test]
fn inspect_reads_the_package_from_a_consumer() {
    let temp = tempfile::tempdir().unwrap();
    let (_, client) = consumer(temp.path());

    comline_cmd()
        .current_dir(&client)
        .args(["inspect", "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"protocols\""));
}

#[test]
fn neither_file_found_says_both_ways_forward() {
    let temp = tempfile::tempdir().unwrap();

    comline_cmd()
        .current_dir(&temp)
        .arg("generation")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no comline.toml or config.idp"))
        .stderr(predicate::str::contains("comline package init"))
        .stderr(predicate::str::contains("comline config init --package"));
}

#[test]
fn a_file_naming_no_package_is_an_error_on_the_file() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("comline.toml"),
        "package = \"../nowhere\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&temp)
        .arg("generation")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("which has no config.idp"));
}

#[test]
fn config_init_writes_a_consumer_file_from_where_it_ran() {
    let temp = tempfile::tempdir().unwrap();
    fixture_project(temp.path());
    let client = temp.path().join("apps/client");
    fs::create_dir_all(&client).unwrap();

    // `--package` from the current directory, written from the file's.
    comline_cmd()
        .current_dir(temp.path())
        .args([
            "config",
            "init",
            "--path",
            "apps/client",
            "--package",
            "proj",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("package = \"../../proj\""));

    let written = fs::read_to_string(client.join("comline.toml")).unwrap();
    assert!(
        written.contains("\npackage = \"../../proj\"\n"),
        "{written}"
    );

    comline_cmd()
        .current_dir(&client)
        .args(["config", "check"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Config is valid"));
    comline_cmd()
        .current_dir(&client)
        .arg("generation")
        .assert()
        .success();
    assert!(client.join("generated/rust").is_dir());
}

#[test]
fn config_init_refuses_what_isnt_a_package_or_isnt_a_consumer() {
    let temp = tempfile::tempdir().unwrap();
    let package = fixture_project(temp.path());
    let client = temp.path().join("client");
    fs::create_dir_all(&client).unwrap();

    comline_cmd()
        .current_dir(&client)
        .args(["config", "init", "--package", "."])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("is not a Comline package"));
    assert!(!client.join("comline.toml").exists());

    // A package's own comline.toml configures itself.
    let _ = fs::remove_file(package.join("comline.toml"));
    comline_cmd()
        .current_dir(&package)
        .args(["config", "init", "--package", "../client"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is a package"));
    assert!(!package.join("comline.toml").exists());
}

#[test]
fn config_init_names_a_package_in_a_git_repository() {
    let temp = tempfile::tempdir().unwrap();
    let package = fixture_project(temp.path());
    let (uri, commit) = commit_repository(&package);
    let client = temp.path().join("client");
    fs::create_dir_all(&client).unwrap();

    comline_cmd()
        .current_dir(&client)
        .args(["config", "init", "--git", &uri, "--commit", &commit])
        .assert()
        .success();
    let written = fs::read_to_string(client.join("comline.toml")).unwrap();
    assert!(
        written.contains(&format!(
            "\npackage = {{ git = \"{uri}\", commit = \"{commit}\" }}\n"
        )),
        "{written}"
    );

    comline_cmd()
        .current_dir(&client)
        .args(["config", "show"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "package: {uri} at {commit}"
        )));
    // Generating reads the checkout and writes only here: run twice, the
    // checkout is reused as it is.
    for _ in 0..2 {
        comline_cmd()
            .current_dir(&client)
            .args(["-v", "generation"])
            .assert()
            .success()
            .stderr(predicate::str::contains("restoring").not());
    }
    assert!(client.join("generated/rust").is_dir());
}

#[test]
fn config_init_asks_for_a_git_commit_by_its_sha() {
    let temp = tempfile::tempdir().unwrap();
    let client = temp.path().join("client");
    fs::create_dir_all(&client).unwrap();

    // Without a terminal, a missing answer names its flag.
    comline_cmd()
        .current_dir(&client)
        .args(["config", "init", "--git", "https://example.test/api"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--commit"));
    comline_cmd()
        .current_dir(&client)
        .args([
            "config",
            "init",
            "--git",
            "https://example.test/api",
            "--commit",
            "main",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("`main` isn't a commit's SHA"));
    assert!(!client.join("comline.toml").exists());
}

#[test]
fn config_show_says_what_a_run_reads() {
    let temp = tempfile::tempdir().unwrap();
    let (_, client) = consumer(temp.path());

    comline_cmd()
        .current_dir(&client)
        .args(["--plain", "config", "show"])
        .assert()
        .success()
        .stderr(predicate::str::contains("comline.toml"))
        .stderr(predicate::str::contains("package: ../proj"))
        .stderr(predicate::str::contains("target rust#1.85.0"))
        .stderr(predicate::str::contains("out: generated"));
}

#[test]
fn config_check_fails_a_target_the_package_doesnt_declare() {
    let temp = tempfile::tempdir().unwrap();
    let (_, client) = consumer(temp.path());
    fs::write(
        client.join("comline.toml"),
        "package = \"../proj\"\n[[generate.target]]\nlanguage = \"typescript\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&client)
        .args(["config", "check"])
        .assert()
        .failure();
}
