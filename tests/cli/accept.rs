//! `comline deps accept`, and `comline deps add` on a dependency with `@unverified`
//! protocols.

use std::fs;
use std::path::Path;

use predicates::prelude::*;

use crate::util::*;

const PRECONDITION: i32 = 2;

/// A package at `dir` whose listed protocols run no handshake, each marked.
fn write_unverified_package(dir: &Path, protocols: &[&str]) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("config.idp"),
        "congregation billing\nspecification_version = 1\n\
         settings = { annotations = { unverified = { allowed = true } } }\n",
    )
    .unwrap();
    let schema: String = protocols
        .iter()
        .map(|p| {
            format!(
                "@handshake = \"none\"\n@unverified = \"the 2009 gateway\"\n\
                 protocol {p} {{\n    function ping();\n}}\n\n"
            )
        })
        .collect();
    fs::write(dir.join("src/api.ids"), schema).unwrap();
}

fn comline(project: &Path, args: &[&str]) -> assert_cmd::assert::Assert {
    comline_cmd().current_dir(project).args(args).assert()
}

#[test]
fn add_shows_what_is_given_up_and_needs_it_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    write_unverified_package(&temp.path().join("billing"), &["Billing"]);
    let before = fs::read_to_string(project.join("config.idp")).unwrap();

    // No terminal to ask: refused, with what it gives up and the way through.
    comline(&project, &["deps", "add", "billing", "../billing"])
        .failure()
        .code(PRECONDITION)
        .stderr(predicate::str::contains(
            "Billing gives up schema agreement and encoding agreement: \"the 2009 gateway\"",
        ))
        .stderr(predicate::str::contains("--accept-unverified"));
    assert_eq!(
        fs::read_to_string(project.join("config.idp")).unwrap(),
        before
    );

    comline(
        &project,
        &[
            "deps",
            "add",
            "billing",
            "../billing",
            "--accept-unverified",
        ],
    )
    .success()
    .stderr(predicate::str::contains("Added billing to config.idp"));
    let after = fs::read_to_string(project.join("config.idp")).unwrap();
    // Pinned to the chain behind each guarantee: the protocol's own `@handshake`.
    assert!(
        after.contains(
            "        accept_unverified = {\n            Billing = {\n                \
             schema_agreement = [[\"@handshake = none\"]]\n                \
             encoding_agreement = [[\"@handshake = none\"]]\n            }\n        }\n"
        ),
        "{after}"
    );
    comline(&project, &["check"]).success();
}

#[test]
fn accept_takes_in_what_an_update_gives_up() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let billing = temp.path().join("billing");
    write_unverified_package(&billing, &["Billing"]);
    comline(
        &project,
        &[
            "deps",
            "add",
            "billing",
            "../billing",
            "--no-hash",
            "--accept-unverified",
        ],
    )
    .success();

    // The dependency now gives up more: the build stops until it's accepted.
    write_unverified_package(&billing, &["Billing", "Ledger"]);
    comline(&project, &["check"])
        .failure()
        .stderr(predicate::str::contains("protocol `Ledger` is unverified"));

    comline(&project, &["deps", "accept", "billing"])
        .failure()
        .code(PRECONDITION)
        .stderr(predicate::str::contains("Ledger gives up"))
        .stderr(predicate::str::contains(
            "schema_agreement: \"@handshake = none\"",
        ))
        .stderr(predicate::str::contains("Billing gives up").not())
        .stderr(predicate::str::contains("--yes"));

    comline(&project, &["deps", "accept", "billing", "--yes"])
        .success()
        .stderr(predicate::str::contains("Accepted Ledger from billing"));
    let manifest = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(
        manifest.contains(
            "accept_unverified = {\n            Billing = {\n                \
             schema_agreement = [[\"@handshake = none\"]]\n                \
             encoding_agreement = [[\"@handshake = none\"]]\n            }\n            \
             Ledger = {\n                \
             schema_agreement = [[\"@handshake = none\"]]\n                \
             encoding_agreement = [[\"@handshake = none\"]]\n            }\n        }"
        ),
        "{manifest}"
    );
    comline(&project, &["check"]).success();

    comline(&project, &["deps", "accept", "billing::Ledger", "--yes"])
        .success()
        .stderr(predicate::str::contains("Nothing to accept"));
}

#[test]
fn accept_refuses_what_it_cant_find() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    write_unverified_package(&temp.path().join("billing"), &["Billing"]);
    comline(
        &project,
        &[
            "deps",
            "add",
            "billing",
            "../billing",
            "--accept-unverified",
        ],
    )
    .success();

    comline(&project, &["deps", "accept", "nope", "--yes"])
        .failure()
        .stderr(predicate::str::contains("`nope` isn't a dependency"));
    comline(&project, &["deps", "accept", "billing::Nope", "--yes"])
        .failure()
        .stderr(predicate::str::contains("no unverified protocol `Nope`"));
}

#[test]
fn accept_rewrites_a_set_entry_as_pins_for_the_protocol_it_is_run_on() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    write_unverified_package(&temp.path().join("billing"), &["Billing", "Ledger"]);
    // Both accepted as sets, as format 3 wrote them.
    add_to_config(
        &project,
        "dependencies = {\n    billing = {\n        path = \"../billing\"\n        \
         accept_unverified = { Billing = [\"schema_agreement\", \"encoding_agreement\"] \
         Ledger = [\"schema_agreement\", \"encoding_agreement\"] }\n    }\n}",
    );
    comline(&project, &["check"]).success();

    comline(&project, &["deps", "accept", "billing::Billing", "--yes"])
        .success()
        .stderr(predicate::str::contains(
            "accepted as a set; will be pinned to 2 chains",
        ))
        .stderr(predicate::str::contains("Ledger gives up").not())
        .stderr(predicate::str::contains("Accepted Billing from billing"));
    let manifest = fs::read_to_string(project.join("config.idp")).unwrap();
    // The one named is pinned; the other stays as it was written.
    assert!(
        manifest.contains(
            "            Billing = {\n                \
             schema_agreement = [[\"@handshake = none\"]]\n                \
             encoding_agreement = [[\"@handshake = none\"]]\n            }\n"
        ),
        "{manifest}"
    );
    assert!(
        manifest.contains("Ledger = [\"schema_agreement\", \"encoding_agreement\"]"),
        "{manifest}"
    );
    comline(&project, &["check"]).success();

    // Run again, it has nothing to write; run on the other, it pins that too.
    comline(&project, &["deps", "accept", "billing::Billing", "--yes"])
        .success()
        .stderr(predicate::str::contains("Nothing to accept"));
    comline(&project, &["deps", "accept", "billing", "--yes"])
        .success()
        .stderr(predicate::str::contains("Accepted Ledger from billing"));
    let manifest = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(
        !manifest.contains("Ledger = [\"schema_agreement\""),
        "{manifest}"
    );
    comline(&project, &["check"]).success();
}

/// `a` has a type without a maximum, `b` a type holding it (and, with `thumb`,
/// two), `c` a protocol that sends `b`'s: the consumer accepts `c`'s `Orders`,
/// through `a` and `b`, which hold types and no protocol.
fn write_chain_packages(root: &Path, thumb: bool) {
    let write = |name: &str, deps: &str, schema: &str| {
        let dir = root.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("config.idp"),
            format!(
                "congregation {name}\nspecification_version = 1\n\
                 settings = {{ annotations = {{ unverified = {{ allowed = true }} }} }}\n{deps}"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/api.ids"), schema).unwrap();
    };
    write(
        "a",
        "",
        "@unverified(bounded_size = \"legacy gateway, sized by the gateway\")\ntype Blob = u8[]\n",
    );
    let thumb = if thumb {
        "    @unverified(bounded_size = \"thumbnails come from the same gateway\")\n    thumb: Blob\n"
    } else {
        ""
    };
    write(
        "b",
        "dependencies = {\n    a = { path = \"../a\" }\n}\n",
        &format!(
            "use a::api::Blob\n\nstruct Upload {{\n    \
             @unverified(bounded_size = \"uploads pass through whatever a gives us\")\n    \
             data: Blob\n{thumb}}}\n"
        ),
    );
    write(
        "c",
        "dependencies = {\n    b = { path = \"../b\" }\n}\n",
        "use b::api::Upload\n\nstruct Order {\n    blob: Upload\n}\n\n\
         @unverified = \"orders carry uploads as they are\"\n\
         protocol Orders {\n    function send(o: Order);\n}\n",
    );
}

#[test]
fn a_new_cause_behind_an_accepted_guarantee_is_shown_as_a_chain_before_it_is_written() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    write_chain_packages(temp.path(), false);

    comline(
        &project,
        &[
            "deps",
            "add",
            "c",
            "../c",
            "--no-hash",
            "--accept-unverified",
        ],
    )
    .success()
    .stderr(predicate::str::contains("Orders gives up bounded size"))
    .stderr(predicate::str::contains(
        "bounded_size: c::api::Order.blob → b::api::Upload.data → a::api::Blob",
    ));
    let manifest = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(
        manifest.contains(
            "            Orders = {\n                \
             bounded_size = [[c::api::Order.blob, b::api::Upload.data, a::api::Blob]]\n            }\n"
        ),
        "{manifest}"
    );
    comline(&project, &["check"]).success();

    // `b` gets a second field of the same type: the same guarantee, a new
    // cause, which a set would have accepted without a word.
    write_chain_packages(temp.path(), true);
    comline(&project, &["check"])
        .failure()
        .stderr(predicate::str::contains(
            "protocol `Orders` of `c` now gives up bounded_size",
        ))
        .stderr(predicate::str::contains(
            "NEW  c::api::Order.blob → b::api::Upload.thumb → a::api::Blob",
        ));

    // Without a terminal nothing is written, and the chain is shown first:
    // the new one marked, the one already accepted not.
    let before = manifest;
    comline(&project, &["deps", "accept", "c"])
        .failure()
        .code(PRECONDITION)
        .stderr(predicate::str::contains(
            "bounded_size: c::api::Order.blob → b::api::Upload.thumb → a::api::Blob  (new)",
        ))
        .stderr(predicate::str::contains("`u8[]` has no maximum, in `a`"))
        .stderr(predicate::str::contains("Upload.data → a::api::Blob  (new)").not())
        .stderr(predicate::str::contains("--yes"));
    assert_eq!(
        fs::read_to_string(project.join("config.idp")).unwrap(),
        before
    );

    comline(&project, &["deps", "accept", "c", "--yes"])
        .success()
        .stderr(predicate::str::contains("Accepted Orders from c"));
    let after = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(
        after.contains(
            "                bounded_size = [\n                    \
             [c::api::Order.blob, b::api::Upload.data, a::api::Blob],\n                    \
             [c::api::Order.blob, b::api::Upload.thumb, a::api::Blob]\n                ]\n"
        ),
        "{after}"
    );
    comline(&project, &["check"]).success();
}

#[test]
fn a_chain_that_is_no_longer_given_up_is_dropped_when_the_protocol_is_accepted_again() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    write_chain_packages(temp.path(), true);
    comline(
        &project,
        &[
            "deps",
            "add",
            "c",
            "../c",
            "--no-hash",
            "--accept-unverified",
        ],
    )
    .success();

    // `thumb` goes: the entry pins a chain that is gone, which builds.
    write_chain_packages(temp.path(), false);
    comline(&project, &["check"]).success();
    comline(&project, &["deps", "accept", "c", "--yes"])
        .success()
        .stderr(predicate::str::contains(
            "no longer given up, dropped: bounded_size: c::api::Order.blob → b::api::Upload.thumb → a::api::Blob",
        ));
    let manifest = fs::read_to_string(project.join("config.idp")).unwrap();
    assert!(!manifest.contains("Upload.thumb"), "{manifest}");
    comline(&project, &["check"]).success();
}

#[test]
fn probe_terminal_output() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    write_chain_packages(temp.path(), false);
    let mut report = String::new();
    let mut run = |label: &str, args: &[&str]| {
        let out = comline_cmd().current_dir(&project).args(args).output().unwrap();
        report.push_str(&format!(
            "PROBE$ comline {}\nPROBE[exit {}]\n{}{}\n",
            label,
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).lines().map(|l| format!("PROBE| {l}\n")).collect::<String>(),
            String::from_utf8_lossy(&out.stdout).lines().map(|l| format!("PROBE| {l}\n")).collect::<String>(),
        ));
    };
    run("deps add c ../c --no-hash --accept-unverified", &["deps", "add", "c", "../c", "--no-hash", "--accept-unverified"]);
    write_chain_packages(temp.path(), true);
    run("check", &["check"]);
    run("deps accept c", &["deps", "accept", "c"]);
    run("deps accept c --yes", &["deps", "accept", "c", "--yes"]);
    run("deps accept c", &["deps", "accept", "c"]);
    let manifest = fs::read_to_string(project.join("config.idp")).unwrap();
    report.push_str(&manifest.lines().skip_while(|l| !l.starts_with("dependencies")).map(|l| format!("PROBE| {l}\n")).collect::<String>());
    panic!("\n{report}");
}
