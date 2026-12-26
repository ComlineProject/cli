//! Global flags and cross-cutting output behaviour (`--plain`, `--quiet`,
//! `--path`) plus `comline completions`/`comline targets`.

use predicates::prelude::*;

use crate::util::*;

#[test]
fn plain_output_has_no_color_or_symbols() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    let out = comline_cmd()
        .current_dir(&project)
        .args(["package", "build", "--plain"])
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();

    assert!(!stderr.contains('\u{1b}'), "no ANSI escapes: {stderr:?}");
    for glyph in ["•", "✓", "📦", "⬆", "🟢", "🔴"] {
        assert!(
            !stderr.contains(glyph),
            "no `{glyph}` in plain output: {stderr:?}"
        );
    }
    assert!(stderr.contains("Building package"));
    assert!(stderr.contains("Package built"));
}

/// `--version` ends with the `comline-core` commit the CLI links, as a
/// `core-rev: <40 hex>` line an editor reads, and it is the one `Cargo.toml`
/// pins.
#[test]
fn version_reports_the_core_rev_it_links() {
    let manifest = include_str!("../../Cargo.toml");
    let pinned = manifest
        .lines()
        .find(|l| l.trim_start().starts_with("comline-core"))
        .and_then(|l| l.split("rev = \"").nth(1))
        .and_then(|rest| rest.split('"').next())
        .expect("a pinned comline-core rev");

    let out = comline_cmd().arg("--version").assert().success();
    let stdout = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
    let reported = stdout
        .lines()
        .find_map(|l| l.strip_prefix("core-rev: "))
        .unwrap_or_else(|| panic!("a `core-rev:` line in {stdout:?}"));

    assert_eq!(reported.len(), 40, "{reported}");
    assert!(reported.starts_with(pinned), "{reported} vs {pinned}");
}

#[test]
fn completions_are_written_to_stdout() {
    comline_cmd()
        .args(["completions", "bash"])
        .assert()
        .success()
        .stdout(predicate::str::contains("comline"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn targets_are_written_to_stdout_as_language_hash_version() {
    comline_cmd()
        .args(["targets"])
        .assert()
        .success()
        .stdout(predicate::str::contains("rust#"))
        .stderr(predicate::str::is_empty());
}

/// Each line starts with the token `config.idp` takes, the generator's floor,
/// then the range it handles.
#[test]
fn targets_name_each_generators_floor_and_verified_range() {
    comline_cmd()
        .args(["targets"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "rust#1.85.0  (1.85.0 or later; verified up to 1.99, and newer toolchains build its output)",
        ))
        .stdout(predicate::str::contains("typescript#5.0  (5.0 or later; verified up to 5.9)"));
}

#[test]
fn targets_features_lists_each_generators_support() {
    comline_cmd()
        .args(["targets", "--features"])
        .assert()
        .success()
        .stdout(predicate::str::contains("rust#"))
        .stdout(predicate::str::contains("  supported    structs"))
        .stdout(predicate::str::contains("  unsupported  unions - "));
}

#[test]
fn targets_features_json_is_the_report() {
    let output = comline_cmd()
        .args(["targets", "--features", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert!(report["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["id"] == "unions"));
    let rust = report["generators"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "rust")
        .unwrap();
    assert_eq!(rust["support"]["unions"]["state"], "unsupported");
}

#[test]
fn targets_json_needs_features() {
    comline_cmd().args(["targets", "--json"]).assert().failure();
}

#[test]
fn targets_ignores_path_and_works_outside_any_project() {
    let temp = tempfile::tempdir().unwrap();

    comline_cmd()
        .current_dir(&temp)
        .args(["targets"])
        .assert()
        .success();
}

#[test]
fn quiet_build_is_silent_on_success() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["--quiet", "package", "build"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
}

#[test]
fn path_flag_runs_outside_the_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&temp)
        .arg("--path")
        .arg(&project)
        .args(["package", "check"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Check passed"));
}

#[test]
fn the_old_top_level_names_are_gone() {
    // `generate`, `clean`, `add` and `accept` moved under `generation` and
    // `deps`; there are no aliases left at the top level.
    for old in ["generate", "clean", "add", "accept"] {
        comline_cmd()
            .arg(old)
            .assert()
            .failure()
            .code(2)
            .stderr(predicate::str::contains(format!(
                "unrecognized subcommand '{old}'"
            )));
    }
}

#[test]
fn help_lists_the_commands_under_headings() {
    let out = comline_cmd().arg("--help").assert().success();
    let stdout = String::from_utf8_lossy(&out.get_output().stdout).into_owned();

    let headings = [
        "Package:",
        "Config:",
        "Store:",
        "Generation:",
        "Tooling:",
        "Options:",
    ];
    let mut at = 0;
    for heading in headings {
        let found = stdout[at..]
            .find(&format!("\n{heading}\n"))
            .unwrap_or_else(|| panic!("no `{heading}` after the one before it: {stdout}"));
        at += found + 1;
    }
    assert!(stdout.contains("[aliases: pkg]"), "{stdout}");
    assert!(stdout.contains("[aliases: cfg]"), "{stdout}");
    assert!(stdout.contains("[aliases: gen]"), "{stdout}");
}

#[test]
fn the_old_root_commands_are_gone() {
    for old in ["build", "check", "release", "new", "diff", "reset"] {
        comline_cmd()
            .arg(old)
            .assert()
            .failure()
            .stderr(predicate::str::contains("unrecognized subcommand"));
    }
}

#[test]
fn targets_with_no_generator_says_how_to_get_one() {
    let temp = tempfile::tempdir().unwrap();
    comline_cmd()
        .env("COMLINE_COMPONENTS", temp.path().join("none"))
        .arg("targets")
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("comline component add"));
}
