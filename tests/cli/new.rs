//! `comline package new`, `comline package init` and `comline config init`

use std::fs;

use predicates::prelude::*;

use crate::util::*;

#[test]
fn scaffolds_a_buildable_project() {
    let temp = tempfile::tempdir().unwrap();

    comline_cmd()
        .current_dir(&temp)
        .args(["package", "new", "my_api"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Created"));

    let root = temp.path().join("my_api");
    assert!(root.join("config.idp").exists());
    // An editor validates comline.toml against its schema from the first line.
    let comline_toml = fs::read_to_string(root.join("comline.toml")).unwrap();
    assert_eq!(
        comline_toml.lines().next(),
        Some("#:schema https://comlineproject.github.io/docs/schemas/comline-toml/0.x.json"),
        "{comline_toml}"
    );
    assert!(root.join("src/greeting.ids").exists());
    // The version history is committed; only fetched dependencies are ignored.
    let gitignore = fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(
        gitignore.lines().any(|l| l == ".comline/deps-cache/"),
        "{gitignore}"
    );
    assert!(!gitignore.lines().any(|l| l == ".comline/"), "{gitignore}");
    // What a migration or a reset sets aside is not the history: it shows in
    // `git status` until `comline store prune`, but is never committed by
    // accident.
    assert!(
        gitignore.lines().any(|l| l == ".comline.*.bak/"),
        "{gitignore}"
    );
    assert!(
        gitignore.lines().any(|l| l == "docs/api/html/"),
        "{gitignore}"
    );

    let config = fs::read_to_string(root.join("config.idp")).unwrap();
    assert!(config.contains("congregation my_api"));
    // The package's identity, random, on the line after its name.
    let id = config.lines().nth(1).unwrap();
    assert!(
        id.starts_with("id = \"") && id.len() == "id = \"\"".len() + 32,
        "{config}"
    );
    assert!(config.contains("code_generation"));
    // The widest promise: the Rust generator's floor.
    assert!(config.contains("rust#1.85.0 = {}"), "{config}");

    // the scaffold must actually build
    comline_cmd()
        .current_dir(&root)
        .args(["package", "build"])
        .assert()
        .success();
}

#[test]
fn refuses_an_existing_directory() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("taken")).unwrap();

    comline_cmd()
        .current_dir(&temp)
        .args(["package", "new", "taken"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already exists"));
}

#[test]
fn sanitizes_a_hyphenated_name_into_a_valid_package() {
    let temp = tempfile::tempdir().unwrap();

    comline_cmd()
        .current_dir(&temp)
        .args(["package", "new", "my-api"])
        .assert()
        .success();

    let root = temp.path().join("my-api");
    assert!(root.is_dir(), "directory keeps the original name");

    let config = fs::read_to_string(root.join("config.idp")).unwrap();
    assert!(config.contains("congregation my_api"));

    // the sanitized scaffold must still build
    comline_cmd()
        .current_dir(&root)
        .args(["package", "build"])
        .assert()
        .success();
}

#[test]
fn init_makes_the_current_directory_a_package() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("my-api");
    fs::create_dir(&root).unwrap();

    comline_cmd()
        .current_dir(&root)
        .args(["package", "init"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Created package my_api"));

    // Named after the directory, the way `new` names it.
    let config = fs::read_to_string(root.join("config.idp")).unwrap();
    assert!(config.contains("congregation my_api"), "{config}");
    assert!(root.join("src/greeting.ids").exists());
    assert!(root.join("comline.toml").exists());
    assert!(root.join(".gitignore").exists());

    comline_cmd()
        .current_dir(&root)
        .args(["package", "build"])
        .assert()
        .success();
}

#[test]
fn init_takes_a_name() {
    let temp = tempfile::tempdir().unwrap();

    comline_cmd()
        .current_dir(&temp)
        .args(["package", "init", "--name", "greeter"])
        .assert()
        .success();

    let config = fs::read_to_string(temp.path().join("config.idp")).unwrap();
    assert!(config.contains("congregation greeter"), "{config}");
}

#[test]
fn init_leaves_what_exists_as_it_is() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("src")).unwrap();
    fs::write(temp.path().join("src/mine.ids"), "struct Mine {}\n").unwrap();
    fs::write(temp.path().join("comline.toml"), "# mine\n").unwrap();

    comline_cmd()
        .current_dir(&temp)
        .args(["package", "init", "--name", "mine"])
        .assert()
        .success()
        .stderr(predicate::str::contains("left src/ as it is"))
        .stderr(predicate::str::contains("left comline.toml as it is"));

    assert!(!temp.path().join("src/greeting.ids").exists());
    assert_eq!(
        fs::read_to_string(temp.path().join("comline.toml")).unwrap(),
        "# mine\n"
    );
    assert!(temp.path().join(".gitignore").exists());
}

#[test]
fn init_refuses_a_package() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let before = fs::read_to_string(project.join("config.idp")).unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["package", "init"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already a Comline package"));

    assert_eq!(
        fs::read_to_string(project.join("config.idp")).unwrap(),
        before
    );
}

#[test]
fn init_doesnt_nest_a_git_repository() {
    let temp = tempfile::tempdir().unwrap();
    let initialized = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&temp)
        .status()
        .is_ok_and(|status| status.success());
    if !initialized {
        return; // no `git` here
    }
    let root = temp.path().join("api");
    fs::create_dir(&root).unwrap();

    comline_cmd()
        .current_dir(&root)
        .args(["package", "init", "--git"])
        .assert()
        .success()
        .stderr(predicate::str::contains("already inside a git repository"));

    assert!(!root.join(".git").exists());
}

#[test]
fn pkg_is_package() {
    let temp = tempfile::tempdir().unwrap();

    comline_cmd()
        .current_dir(&temp)
        .args(["pkg", "new", "my_api"])
        .assert()
        .success();

    assert!(temp.path().join("my_api/config.idp").exists());
}

#[test]
fn config_init_writes_the_default_comline_toml() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let _ = fs::remove_file(project.join("comline.toml"));

    comline_cmd()
        .current_dir(&project)
        .args(["config", "init"])
        .assert()
        .success();

    let comline_toml = fs::read_to_string(project.join("comline.toml")).unwrap();
    assert!(
        comline_toml.starts_with("#:schema https://comlineproject.github.io/"),
        "{comline_toml}"
    );

    // Everything in it is commented out, so generating still works.
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--dry-run"])
        .assert()
        .success();
}

#[test]
fn config_init_refuses_an_existing_comline_toml() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(project.join("comline.toml"), "# mine\n").unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["cfg", "init"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already exists"));

    assert_eq!(
        fs::read_to_string(project.join("comline.toml")).unwrap(),
        "# mine\n"
    );
}

#[test]
fn config_init_outside_a_package_needs_one_named() {
    let temp = tempfile::tempdir().unwrap();

    // No terminal to ask on, and no `--package`.
    comline_cmd()
        .current_dir(&temp)
        .args(["config", "init"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("pass `--package <dir>`"));

    assert!(!temp.path().join("comline.toml").exists());
}
