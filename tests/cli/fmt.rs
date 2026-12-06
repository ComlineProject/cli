//! `comline fmt`

use std::fs;

use predicates::prelude::*;

use crate::util::*;

const MESSY: &str = "struct   Messy {   id:u64\n  nickname :  string }\n";
const TIDY: &str = "struct Messy {\n    id: u64\n    nickname: string\n}\n";

#[test]
fn formats_the_projects_files_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(project.join("src/messy.ids"), MESSY).unwrap();

    comline_cmd()
        .current_dir(&project)
        .arg("fmt")
        .assert()
        .success()
        .stderr(predicate::str::contains("messy.ids"));
    assert_eq!(
        fs::read_to_string(project.join("src/messy.ids")).unwrap(),
        TIDY
    );

    // Formatting again changes nothing.
    comline_cmd()
        .current_dir(&project)
        .arg("fmt")
        .assert()
        .success()
        .stderr(predicate::str::contains("0 of"));
}

#[test]
fn check_writes_nothing_and_fails_when_a_file_isnt_formatted() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["fmt", "--check"])
        .assert()
        .success();

    fs::write(project.join("src/messy.ids"), MESSY).unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["fmt", "--check"])
        .assert()
        .failure()
        .code(1)
        .stderr(
            predicate::str::contains("messy.ids").and(predicate::str::contains("aren't formatted")),
        );
    assert_eq!(
        fs::read_to_string(project.join("src/messy.ids")).unwrap(),
        MESSY
    );
}

#[test]
fn a_file_that_doesnt_parse_is_left_alone_and_the_rest_formatted() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let broken = "struct Broken {\n    a u8\n}\n";
    fs::write(project.join("src/broken.ids"), broken).unwrap();
    fs::write(project.join("src/messy.ids"), MESSY).unwrap();

    comline_cmd()
        .current_dir(&project)
        .arg("fmt")
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("broken.ids: doesn't parse"));
    assert_eq!(
        fs::read_to_string(project.join("src/broken.ids")).unwrap(),
        broken
    );
    assert_eq!(
        fs::read_to_string(project.join("src/messy.ids")).unwrap(),
        TIDY
    );
}

#[test]
fn the_nearest_config_file_sets_the_style() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(project.join("src/messy.ids"), MESSY).unwrap();
    fs::write(
        project.join("format.idf"),
        "indent = tabs\nfields = aligned\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["fmt", "src/messy.ids"])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(project.join("src/messy.ids")).unwrap(),
        "struct Messy {\n\tid:       u64\n\tnickname: string\n}\n"
    );

    comline_cmd()
        .current_dir(&project)
        .args(["fmt", "--print-config"])
        .assert()
        .success()
        .stdout(
            predicate::str::contains("// format.idf")
                .and(predicate::str::contains("indent = tabs")),
        );
}

#[test]
fn a_broken_config_file_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(project.join("comline-format.kdl"), "max_witdh 80\n").unwrap();

    comline_cmd()
        .current_dir(&project)
        .arg("fmt")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "comline-format.kdl:1:1: unknown setting `max_witdh`",
        ));
}

#[test]
fn without_a_project_or_paths_fails_with_precondition_code() {
    let temp = tempfile::tempdir().unwrap();
    comline_cmd()
        .current_dir(&temp)
        .arg("fmt")
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("is not a Comline project"));

    // A file can be formatted outside a project.
    fs::write(temp.path().join("loose.ids"), MESSY).unwrap();
    comline_cmd()
        .current_dir(&temp)
        .args(["fmt", "loose.ids"])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(temp.path().join("loose.ids")).unwrap(),
        TIDY
    );
}
