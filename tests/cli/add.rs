//! `comline deps add`

use std::fs;
use std::path::Path;

use predicates::prelude::*;

use comline_core::package::config::dependency::git_checkout_dir;

use crate::util::*;

fn check(project: &Path) -> assert_cmd::assert::Assert {
    comline_cmd()
        .current_dir(project)
        .args(["package", "check"])
        .assert()
}

#[test]
fn adds_a_path_dependency_pinned_and_importable() {
    let temp = tempfile::tempdir().unwrap();
    let project = project_with_sibling(temp.path());
    let before = fs::read_to_string(project.join("config.idp")).unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["deps", "add", "../shared"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Added shared to config.idp"))
        .stderr(predicate::str::contains("pinned: hash = \"blake3:"))
        .stderr(predicate::str::contains("trusting").not());

    let after = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(
        after.starts_with(before.trim_end()),
        "the rest is left as written:\n{after}"
    );
    assert!(after.contains("dependencies = {\n    shared = {\n        path = \"../shared\"\n        hash = \"blake3:"), "{after}");

    uses_thing_from(&project, "shared");
    check(&project).success();

    // The pin catches a change to the dependency.
    fs::write(
        temp.path().join("shared/src/models.ids"),
        "struct Thing {\n    id: u64\n    name: string\n}\n",
    )
    .unwrap();
    check(&project)
        .failure()
        .stderr(predicate::str::contains("hash mismatch"));
}

#[test]
fn the_name_is_the_packages_own_not_its_directorys() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    write_package(&temp.path().join("shared-types"), "shared_types");

    comline_cmd()
        .current_dir(&project)
        .args(["deps", "add", "../shared-types"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Added shared_types to config.idp"));

    let config = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(
        config.contains("    shared_types = {\n        path = \"../shared-types\"\n"),
        "{config}"
    );
    uses_thing_from(&project, "shared_types");
    check(&project).success();
}

#[test]
fn no_hash_leaves_it_unpinned() {
    let temp = tempfile::tempdir().unwrap();
    let project = project_with_sibling(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["deps", "add", "../shared", "--no-hash"])
        .assert()
        .success()
        .stderr(predicate::str::contains("not pinned"));

    assert!(!fs::read_to_string(project.join("config.idp"))
        .unwrap()
        .contains("hash ="));
    fs::write(
        temp.path().join("shared/src/models.ids"),
        "struct Thing {\n    id: u64\n    name: string\n}\n",
    )
    .unwrap();
    uses_thing_from(&project, "shared");
    check(&project).success();
}

#[test]
fn refuses_what_it_cant_add_and_leaves_config_idp_alone() {
    let temp = tempfile::tempdir().unwrap();
    let project = project_with_sibling(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args(["deps", "add", "../shared"])
        .assert()
        .success();
    // Named `other`, like the fixture's own `src/other.ids`.
    write_package(&temp.path().join("other"), "other");
    let before = fs::read_to_string(project.join("config.idp")).unwrap();

    for (args, message) in [
        (
            vec!["deps", "add", "../shared"],
            "`shared` is already a dependency",
        ),
        (
            vec!["deps", "add", "../nowhere"],
            "`../nowhere` isn't a Comline package",
        ),
        (
            vec!["deps", "add", "../other"],
            "already has a `other` namespace",
        ),
    ] {
        comline_cmd()
            .current_dir(&project)
            .args(&args)
            .assert()
            .failure()
            .code(1)
            .stderr(predicate::str::contains(message));
        assert_eq!(
            fs::read_to_string(project.join("config.idp")).unwrap(),
            before,
            "{args:?}"
        );
    }
}

#[test]
fn a_package_that_doesnt_compile_isnt_added() {
    let temp = tempfile::tempdir().unwrap();
    let project = project_with_sibling(temp.path());
    fs::write(temp.path().join("shared/src/models.ids"), "struct Broken {").unwrap();
    let before = fs::read_to_string(project.join("config.idp")).unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["deps", "add", "../shared"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("couldn't resolve the dependency"));
    assert_eq!(
        fs::read_to_string(project.join("config.idp")).unwrap(),
        before
    );
}

#[test]
fn git_needs_a_commit_and_a_version() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["deps", "add", "--git", "https://example.test/net"])
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("--commit"));
}

#[test]
fn adds_a_git_dependency_at_a_pinned_commit() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    // Named by its `config.idp`, not by the repository.
    let repo = temp.path().join("net-repo");
    write_package(&repo, "net");
    let (uri, commit) = commit_repository(&repo);

    comline_cmd()
        .current_dir(&project)
        .args([
            "deps",
            "add",
            "--git",
            &uri,
            "--commit",
            &commit,
            "--version",
            "1.0.0",
            "--yes",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("{uri} at {commit}")))
        .stderr(predicate::str::contains("depends on others").not())
        .stderr(predicate::str::contains("fetched into"));

    let config = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(
        config.contains(&format!(
            "    net = {{\n        version = \"1.0.0\"\n        uri = \"{uri}\"\n        commit = \"{commit}\"\n        hash = \"blake3:"
        )),
        "{config}"
    );
    assert!(git_checkout_dir(&test_cache(), &uri, &commit)
        .join("config.idp")
        .is_file());
    assert!(
        !project.join(".comline/deps-cache").exists(),
        "nothing in the package"
    );

    uses_thing_from(&project, "net");
    check(&project).success();
}

/// `net`, which has a git dependency through a package in its own repository:
/// `net` -> `inner` (a path) -> `dns` (git). What `deps add` takes for it, and
/// the URI of `dns`.
fn net_with_dns(temp: &Path) -> (Vec<String>, String) {
    let dns = temp.join("dns-repo");
    write_package(&dns, "dns");
    let (dns_uri, dns_commit) = commit_repository(&dns);
    let net = temp.join("net-repo");
    write_package(&net, "net");
    write_package(&net.join("inner"), "inner");
    add_to_config(
        &net.join("inner"),
        &format!(
            "dependencies = {{\n    dns = {{\n        version = \"1.0.0\"\n        uri = \"{dns_uri}\"\n        commit = \"{dns_commit}\"\n    }}\n}}"
        ),
    );
    add_to_config(
        &net,
        "dependencies = {\n    inner = {\n        path = \"inner\"\n    }\n}",
    );
    let (uri, commit) = commit_repository(&net);
    let args = ["deps", "add", "--git", &uri, "--commit", &commit];
    let args = args.into_iter().chain(["--version", "1.0.0"]);
    (args.map(String::from).collect(), dns_uri)
}

#[test]
fn a_git_dependency_is_not_added_unasked() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let (add, dns) = net_with_dns(temp.path());
    let before = fs::read_to_string(project.join("config.idp")).unwrap();

    // Nobody to ask, so nothing is fetched either.
    comline_cmd()
        .current_dir(&project)
        .args(&add)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("somebody else's code"))
        .stderr(predicate::str::contains("--yes"));
    assert!(!git_checkout_dir(&test_cache(), &add[3], &add[5]).exists());
    let config = || fs::read_to_string(project.join("config.idp")).unwrap();
    assert_eq!(config(), before);

    // Whoever says yes beforehand still sees what it brings along.
    comline_cmd()
        .current_dir(&project)
        .args(&add)
        .arg("--yes")
        .assert()
        .success()
        .stderr(predicate::str::contains("depends on others"))
        .stderr(predicate::str::contains(format!("dns: {dns} at ")))
        .stderr(predicate::str::contains("(for inner)"));
    assert!(config().contains("    net = {"), "{}", config());
}

#[test]
fn a_path_dependency_takes_no_yes() {
    let temp = tempfile::tempdir().unwrap();
    let project = project_with_sibling(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args(["deps", "add", "../shared", "--yes"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--git"));
}

#[cfg(unix)]
#[test]
fn on_a_terminal_a_git_dependency_is_asked_about_once() {
    use crate::store_terminal::{finish, on_terminal};
    use expectrl::Expect;

    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let (add, dns) = net_with_dns(temp.path());
    let config = || fs::read_to_string(project.join("config.idp")).unwrap();
    for (answer, added) in [("", false), ("y", true)] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_comline"));
        command
            .current_dir(&project)
            .env("COMLINE_CACHE", test_cache())
            .args(&add);
        let mut session = on_terminal(command);
        let asked = session.expect("Add net to config.idp? [y/N]").unwrap();
        let asked = String::from_utf8_lossy(asked.before()).into_owned();
        assert!(asked.contains(&dns), "{asked}");
        session.send_line(answer).unwrap();
        let (output, code) = finish(session);
        assert_eq!(code, 0, "{answer:?}: {output}");
        assert_eq!(config().contains("    net = {"), added, "{answer:?}");
    }
    // Its pin is what protects it now.
    check(&project)
        .success()
        .stderr(predicate::str::contains("Add net").not());
}
