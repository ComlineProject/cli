//! `comline conformance --impl`: implementations from
//! `tests/fixtures/conformance` (built here) run against the official
//! corpus, at the runtime rev the CLI pins, and against a package's own
//! vectors.

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::OnceLock;

use predicates::prelude::*;

use crate::util::*;

/// The fixture implementations' release directory.
fn built() -> &'static PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conformance/Cargo.toml");
        let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("conformance");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = StdCommand::new(&cargo)
            .args(["package", "build", "--release", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target_dir)
            .status()
            .expect("cargo runs");
        assert!(
            status.success(),
            "building the fixture implementations failed"
        );
        target_dir.join("release")
    })
}

fn implementation(bin: &str) -> String {
    built()
        .join(format!("{bin}{}", std::env::consts::EXE_SUFFIX))
        .to_str()
        .unwrap()
        .to_string()
}

/// The runtime corpus the CLI's `comline-runtime-conformance` comes with: the
/// specification it vendors in `spec/`, in that crate's directory (from
/// `cargo metadata`).
fn corpus() -> &'static PathBuf {
    static CORPUS: OnceLock<PathBuf> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let output = StdCommand::new(cargo)
            .args(["metadata", "--format-version", "1", "--manifest-path"])
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            .output()
            .expect("cargo metadata runs");
        assert!(output.status.success());
        let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let manifest = metadata["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "comline-runtime-conformance")
            .expect("comline-runtime-conformance is a dependency")["manifest_path"]
            .as_str()
            .unwrap()
            .to_string();
        Path::new(&manifest).parent().unwrap().join("spec")
    })
}

#[test]
fn the_reference_passes_every_official_wire_profile() {
    comline_cmd()
        .args([
            "conformance",
            "--impl",
            &implementation("reference"),
            "--corpus",
        ])
        .arg(corpus())
        .assert()
        .success()
        .stderr(predicate::str::contains("comline.packed@1 (format): "))
        // Spec 0.2: the `comline.handshake@1` handshake profile's `handshake_check`
        // cases load, and the reference answers them.
        .stderr(predicate::str::contains(
            "comline.handshake@1 (handshake): ",
        ))
        .stderr(predicate::str::contains("failed").not())
        .stderr(predicate::str::contains("unproven").not())
        .stderr(predicate::str::contains(
            "proven  struct_fields: by_position",
        ))
        .stderr(predicate::str::contains("conforms to every wire profile"));
}

#[test]
fn a_flipped_byte_fails_with_a_diff() {
    comline_cmd()
        .args(["conformance", "--impl", &implementation("flipper")])
        .args(["--wire", "comline.call@1", "--corpus"])
        .arg(corpus())
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "unproven  calls: by_index — case `envelope-call1/request` failed",
        ))
        .stderr(predicate::str::contains(
            "envelope-call1/request failed: encodes wrong",
        ))
        .stderr(predicate::str::contains("expected: 03002a"))
        .stderr(predicate::str::contains("got: fc002a"))
        .stderr(predicate::str::contains("^^ byte 0 differs"));
}

/// A package declaring a namespaced envelope, with its vectors beside its
/// profile, and a stub implementing it.
#[test]
fn a_package_proves_its_own_envelope() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("conformance_package", temp.path());
    copy_dir_all(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conformance_package/profiles"),
        &project.join("profiles"),
    );

    comline_cmd()
        .current_dir(&project)
        .args(["conformance", "--impl", &implementation("lines")])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "com.acme.lines@1 (envelope): 8/8 case(s) pass",
        ))
        .stderr(predicate::str::contains("proven  calls: by_name"))
        .stderr(predicate::str::contains("proven  directions: both"))
        .stderr(predicate::str::contains("proven  errors: by_ordinal"))
        .stderr(predicate::str::contains("proven  payload: opaque"));

    // The reference doesn't implement it: every case is not implemented.
    comline_cmd()
        .current_dir(&project)
        .args(["conformance", "--impl", &implementation("reference")])
        .args(["--wire", "com.acme.lines@1"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("doesn't list `com.acme.lines@1`"))
        .stderr(predicate::str::contains("lines/request not implemented"));

    // Without vectors beside the profile, it says where they belong.
    std::fs::remove_file(project.join("profiles/lines.vectors.json")).unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["conformance", "--impl", &implementation("lines")])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "lines.vectors.json beside its profile",
        ));
}

#[test]
fn an_official_name_points_at_the_corpus() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args([
            "conformance",
            "--impl",
            "/bin/true",
            "--wire",
            "comline.packed@1",
        ])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "doesn't declare `comline.packed@1`",
        ))
        .stderr(predicate::str::contains("--corpus"));
}

#[test]
fn json_reports_a_passing_run() {
    let output = comline_cmd()
        .args([
            "conformance",
            "--impl",
            &implementation("reference"),
            "--json",
        ])
        .args(["--wire", "comline.packed@1", "--corpus"])
        .arg(corpus())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let report: serde_json::Value = serde_json::from_slice(&output).expect("stdout is JSON");
    assert_eq!(report["format"], 1);
    assert_eq!(report["verdict"], "conforms");
    assert_eq!(report["totals"]["problems"], 0);
    assert_eq!(report["totals"]["cases"], report["totals"]["passed"]);
    assert!(report["implementation"]["version"]["protocol"].is_number());
    let entry = &report["wire"][0];
    assert_eq!(entry["name"], "comline.packed@1");
    assert_eq!(entry["kind"], "format");
    assert_eq!(entry["listed_by_implementation"], true);
    assert!(entry["facts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["proven"] == true));
    assert!(entry["cases"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["outcome"] == "pass"));
}

#[test]
fn json_reports_a_failing_run_and_still_exits_1() {
    let assert = comline_cmd()
        .args([
            "conformance",
            "--impl",
            &implementation("flipper"),
            "--json",
        ])
        .args(["--wire", "comline.call@1", "--corpus"])
        .arg(corpus())
        .assert()
        .code(1);
    let report: serde_json::Value =
        serde_json::from_slice(&assert.get_output().stdout).expect("stdout is JSON");
    assert_eq!(report["format"], 1);
    assert_eq!(report["verdict"], "fails");
    assert!(report["totals"]["problems"].as_u64().unwrap() > 0);
    let entry = &report["wire"][0];
    let failed = entry["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "envelope-call1/request")
        .unwrap();
    assert_eq!(failed["outcome"], "fail");
    assert!(failed["detail"].as_str().unwrap().contains("encodes wrong"));
    assert!(entry["facts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["fact"] == "calls" && f["proven"] == false && f["reason"].is_string()));
}

fn copy_dir_all(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}
