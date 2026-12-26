//! `comline generation pin`: the generator a package was proven with, written in
//! its `config.idp`.

use std::fs;
use std::path::Path;

use predicates::prelude::*;
use predicates::str::contains;

use crate::component::{add, component, in_project, listed, wasm, with_section};
use crate::util::*;

fn config(temp: &Path) -> String {
    fs::read_to_string(temp.join("proj/config.idp")).unwrap()
}

/// The installed component's hash.
fn hash(temp: &Path) -> String {
    let hash = &listed(temp)["components"][0]["hash"];
    hash.as_str().unwrap().to_string()
}

/// The fixture's entry for Rust, naming the generator with `hash`.
fn entry(hash: &str) -> String {
    format!(
        "        rust#1.85.0 = {{\n            generator = {{\n                name = \"comline/rust\"\n                \
         version = \"0.1.0\"\n                hash = \"{hash}\"\n            }}\n        }}\n"
    )
}

/// Another file of the same generator, in place of the one installed.
fn install_another_file(temp: &Path) {
    let file = wasm(temp, "real");
    with_section(&file, "again", b"2");
    component(temp, &["remove", "comline/rust"])
        .assert()
        .success();
    component(temp, &["add", "real.wasm", "--name", "comline/rust"])
        .assert()
        .success();
    let (store, record) = (temp.join("components"), temp.join("trust.json"));
    trust(&store, &record, "comline/rust");
}

#[test]
fn the_installed_generator_is_named_once_it_worked() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    add(temp, "real", "comline/rust");
    let before = config(temp);

    in_project(temp, &["generation", "pin", "--dry-run"])
        .assert()
        .success()
        .stderr(contains("Would update config.idp"));
    assert_eq!(config(temp), before);

    in_project(temp, &["generation", "pin"])
        .assert()
        .success()
        .stderr(contains("rust#1.85.0: proven with comline/rust 0.1.0"));
    let pinned = before.replace("        rust#1.85.0 = {}\n", &entry(&hash(temp)));
    assert_eq!(config(temp), pinned);
    assert!(!project.join("generated").exists(), "nothing is generated");
    assert!(!project.join(".comline").exists(), "nothing is built");

    in_project(temp, &["generation", "pin"])
        .assert()
        .success()
        .stderr(contains("already names them"));
    assert_eq!(config(temp), pinned);
    in_project(temp, &["generation"])
        .assert()
        .success()
        .stderr(contains("installed generator comline/rust 0.1.0"))
        .stderr(contains("isn't what").not());
}

/// The version that's installed doesn't stand in for the one it was proven
/// with, unless `comline.toml` says so.
#[test]
fn generation_takes_what_the_package_was_proven_with() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    add(temp, "real", "comline/rust");
    in_project(temp, &["generation", "pin"]).assert().success();
    let installed = hash(temp);
    let of_another = |version: &str| {
        let other = format!("blake3:{}", "0".repeat(64));
        let config = config(temp).replace(&installed, &other);
        config.replace("version = \"0.1.0\"", &format!("version = \"{version}\""))
    };
    let pinned = config(temp);

    // The same version from another file: used, and told.
    fs::write(project.join("config.idp"), of_another("0.1.0")).unwrap();
    in_project(temp, &["generation"])
        .assert()
        .success()
        .stderr(contains(
            "comline/rust 0.1.0 isn't what these packages were proven",
        ))
        .stderr(contains(
            "simple_project: comline/rust 0.1.0 (blake3:000000000000)",
        ));

    fs::write(project.join("config.idp"), pinned).unwrap();
    fs::write(project.join("config.idp"), of_another("0.2.0")).unwrap();
    fs::remove_dir_all(project.join("generated")).unwrap();
    in_project(temp, &["generation"])
        .assert()
        .code(2)
        .stderr(contains("proven with the rust generator"))
        .stderr(contains("--version 0.2.0"));
    assert!(!project.join("generated").exists());
    in_project(temp, &["config", "show"])
        .assert()
        .success()
        .stderr(contains(
            "comline/rust 0.2.0 (proven with it, not installed)",
        ));

    let chosen =
        "[[generate.target]]\nlanguage = \"rust\"\ngenerator = { name = \"comline/rust\" }\n";
    fs::write(project.join("comline.toml"), chosen).unwrap();
    in_project(temp, &["generation"])
        .assert()
        .success()
        .stderr(contains("simple_project: comline/rust 0.2.0"));
    assert!(project.join("generated/rust/api.rs").exists());

    // Pinned again with what's installed, whatever it said.
    fs::remove_file(project.join("comline.toml")).unwrap();
    in_project(temp, &["generation", "pin"])
        .assert()
        .success()
        .stderr(contains("isn't what").not());
    in_project(temp, &["generation"]).assert().success();
}

#[test]
fn another_generator_is_a_patch_release() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    fixture_project(temp);
    add(temp, "real", "comline/rust");
    let run = |args: &[&str]| in_project(temp, args).assert().success();
    run(&["package", "build"]);
    run(&["package", "release"]);

    run(&["generation", "pin"]).stderr(contains("at least a patch"));
    run(&["package", "build"])
        .stderr(contains("`rust#1.85.0` is proven with comline/rust 0.1.0"))
        .stderr(contains("patch version bump"));
    run(&["package", "release"]).stderr(contains("0.1.1"));

    let first = hash(temp);
    install_another_file(temp);
    assert_ne!(hash(temp), first);
    run(&["generation", "pin"]).stderr(contains("wasn't compared"));
    assert!(config(temp).contains(&entry(&hash(temp))));
    run(&["package", "build"]).stderr(contains("another file of comline/rust 0.1.0"));
}

/// A package that the generator can't generate, and generators that can't be
/// named: `config.idp` stays as it is.
#[test]
fn what_doesnt_work_changes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    let project = fixture_project(temp);
    add(temp, "real", "comline/rust");
    let before = config(temp);
    let refused = |args: &[&str], why: &str| {
        in_project(temp, args)
            .assert()
            .failure()
            .stderr(predicate::function(|text: &str| {
                // Long lines are wrapped.
                let words: Vec<_> = text.split_whitespace().filter(|w| *w != "│").collect();
                words.join(" ").contains(why)
            }));
        assert_eq!(config(temp), before);
    };
    refused(
        &["generation", "pin", "--target", "go"],
        "doesn't declare `go`: it declares rust#1.85.0",
    );
    refused(
        &["generation", "pin", "--generator", "acme/go"],
        "`acme/go` isn't installed",
    );

    // Someone else's isn't used until it's trusted.
    wasm(temp, "hostile");
    component(temp, &["add", "hostile.wasm", "--name", "acme/plain"])
        .assert()
        .success();
    let named = ["generation", "pin", "--generator", "acme/plain"];
    refused(&named, "acme/plain");

    // A local build is nobody else's.
    component(temp, &["link", "hostile.wasm", "--name", "acme/linked"])
        .assert()
        .success();
    refused(
        &["generation", "pin", "--generator", "acme/linked"],
        "is your local build",
    );

    // The generator runs, and what it says stops it.
    let broken = project.join("src/broken.ids");
    fs::write(&broken, "struct Broken {\n    a: Missing\n}\n").unwrap();
    refused(&["generation", "pin"], "doesn't compile");
    fs::remove_file(&broken).unwrap();
    fs::write(
        project.join("config.idp"),
        before.replace("1.85.0", "1.0.0"),
    )
    .unwrap();
    let old = config(temp);
    in_project(temp, &["generation", "pin"])
        .assert()
        .failure()
        .stderr(contains("config.idp is unchanged"));
    assert_eq!(config(temp), old);
}

#[test]
fn a_generator_can_be_chosen_by_name() {
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path();
    fixture_project(temp);
    add(temp, "real", "comline/rust");
    wasm(temp, "hostile");
    component(temp, &["add", "hostile.wasm", "--name", "acme/plain"])
        .assert()
        .success();
    in_project(
        temp,
        &[
            "generation",
            "pin",
            "--generator",
            "acme/plain",
            "--allow-unsafe",
            "acme/plain",
        ],
    )
    .assert()
    .success();
    assert!(
        config(temp).contains("name = \"acme/plain\""),
        "{}",
        config(temp)
    );
}
