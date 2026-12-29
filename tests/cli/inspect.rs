//! `comline inspect`

use std::fs;
use std::path::Path;

use predicates::prelude::*;

use crate::util::*;

fn package(dir: &Path, config: &str, schema: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    let name = dir.file_name().unwrap().to_str().unwrap();
    fs::write(
        dir.join("config.idp"),
        format!("congregation {name}\nspecification_version = 1\n{config}"),
    )
    .unwrap();
    fs::write(dir.join("src/api.ids"), schema).unwrap();
}

const ALLOW: &str = "settings = { annotations = { unverified = { allowed = true } envelope = { allowed = true } } }\n";

fn shop(temp: &Path) -> std::path::PathBuf {
    let shop = temp.join("shop");
    package(
        &shop,
        &format!("wire = {{ envelope = \"comline.call@1\" }}\n{ALLOW}"),
        "protocol Orders {\n    function place(id: u64) -> bool;\n}\n\n\
         @envelope = { name = \"jsonrpc\", method_names = \"qualified\" }\n\
         @handshake = \"none\"\n\
         @unverified = \"the 2009 gateway can't run a handshake\"\n\
         protocol Legacy {\n    function ping();\n}\n",
    );
    shop
}

#[test]
fn shows_each_choice_its_source_and_every_guarantee() {
    let temp = tempfile::tempdir().unwrap();
    let shop = shop(temp.path());

    let out = comline_cmd()
        .current_dir(&shop)
        .args(["--plain", "inspect"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    let expected = "\
protocol api::Orders (shop)
  format     comline.packed@1         core's default
  envelope   comline.call@1           from config.idp `wire.envelope`
  handshake  comline.handshake@1      core's default

  schema agreement       held
  wire agreement         held
  wire conformance       held
  version honesty        held
  bounded size           held

protocol api::Legacy (shop)
  format     json@1                   JSON-RPC's format
  envelope   jsonrpc@1 (method_names = qualified) from @envelope
  handshake  none                     from @handshake
  unverified \"the 2009 gateway can't run a handshake\"

  schema agreement       given up
      because handshake `none`
      through 1 chain:
          `shop`: acknowledged by protocol `Legacy`: \"the 2009 gateway can't run
              a handshake\"
          ends at: the protocol's `@handshake = \"none\"`
      acceptance: up to each consumer's config.idp
  wire agreement         given up
      because handshake `none`
      through 1 chain:
          `shop`: acknowledged by protocol `Legacy`: \"the 2009 gateway can't run
              a handshake\"
          ends at: the protocol's `@handshake = \"none\"`
      acceptance: up to each consumer's config.idp
  wire conformance       held
  version honesty        held
  bounded size           held
";
    assert_eq!(out, expected);
    assert!(out.lines().all(|l| l.chars().count() <= 80), "{out}");
    assert!(
        !shop.join(".comline").exists(),
        "inspect must not create the CAS store"
    );
}

/// Vectors keep wire conformance, and the report says they're all there is: a
/// run of an implementation isn't recorded anywhere.
#[test]
fn conformance_held_by_vectors_alone_says_so() {
    let temp = tempfile::tempdir().unwrap();
    let lines = temp.path().join("lines");
    package(
        &lines,
        &format!(
            "wire = {{ declares = {{\n    \"com.acme.lines@1\" = {{ kind = \"envelope\" \
             profile = \"profiles/lines.json\" }}\n}} }}\n{ALLOW}"
        ),
        "@envelope = \"com.acme.lines@1\"\nprotocol Orders {\n    function place(id: u64) -> bool;\n}\n",
    );
    fs::create_dir_all(lines.join("profiles")).unwrap();
    for (name, contents) in [
        (
            "lines.json",
            include_str!("../fixtures/conformance_package/profiles/lines.json"),
        ),
        (
            "lines.vectors.json",
            include_str!("../fixtures/conformance_package/profiles/lines.vectors.json"),
        ),
    ] {
        fs::write(lines.join("profiles").join(name), contents).unwrap();
    }

    let out = comline_cmd()
        .current_dir(&lines)
        .args(["--plain", "inspect"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    let row = "  wire conformance       held
      envelope `com.acme.lines@1` ships vectors, and no run of an implementation
          is recorded
  version honesty        held
";
    assert!(out.contains(row), "{out}");
    assert!(out.lines().all(|l| l.chars().count() <= 80), "{out}");
}

#[test]
fn json_carries_the_same() {
    let temp = tempfile::tempdir().unwrap();
    let shop = shop(temp.path());

    let out = comline_cmd()
        .current_dir(&shop)
        .args(["inspect", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let legacy = &json["protocols"][1];
    assert_eq!(legacy["name"], "Legacy");
    assert_eq!(legacy["envelope"]["source"], "annotation");
    assert_eq!(legacy["envelope"]["params"]["method_names"], "qualified");
    assert_eq!(legacy["format"]["source"], "envelope");
    assert_eq!(
        json["protocols"][0]["envelope"]["source"],
        "package_default"
    );
    assert_eq!(json["protocols"][0]["format"]["source"], "core_default");
    let row = &legacy["guarantees"][0];
    assert_eq!(row["guarantee"], "schema_agreement");
    assert_eq!(row["held"], false);
    assert_eq!(row["causes"], serde_json::json!(["handshake `none`"]));
    assert_eq!(row["reason"], "the 2009 gateway can't run a handshake");
    assert_eq!(row["acceptance"], serde_json::json!({ "state": "unknown" }));
    assert_eq!(
        legacy["guarantees"][3]["acceptance"],
        serde_json::json!({ "state": "not_needed" })
    );
}

#[test]
fn a_dependencys_protocol_shows_who_accepted_it() {
    let temp = tempfile::tempdir().unwrap();
    package(
        &temp.path().join("billing"),
        &format!("wire = {{ handshake = \"none\" }}\n{ALLOW}"),
        "@unverified = \"checked out of band\"\nprotocol Billing {\n    function charge();\n}\n",
    );
    let app = temp.path().join("app");
    package(
        &app,
        "dependencies = {\n    billing = {\n        path = \"../billing\"\n        \
         accept_unverified = { Billing = [\"schema_agreement\", \"wire_agreement\"] }\n    }\n}\n",
        "struct A {\n    x: u32\n}\n",
    );

    comline_cmd()
        .current_dir(&app)
        .args(["--plain", "inspect"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "protocol billing::api::Billing (dependency billing)",
        ))
        .stdout(predicate::str::contains(
            "handshake  none                     from config.idp `wire.handshake`",
        ))
        .stdout(predicate::str::contains(
            "      because handshake `none`\n      through 1 chain:\n          \
             `billing`: acknowledged by protocol `Billing`: \"checked out of band\"\n          \
             ends at: the package setting `wire.handshake = \"none\"`\n      accepted by app\n",
        ));
}

#[test]
fn a_project_without_protocols_says_so() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    package(&app, "", "struct A {\n    x: u32\n}\n");

    comline_cmd()
        .current_dir(&app)
        .args(["--plain", "inspect"])
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains("No protocols to inspect"));
}

#[test]
fn reports_a_broken_schema() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(project.join("src/api.ids"), "struct Broken {").unwrap();

    comline_cmd()
        .current_dir(&project)
        .arg("inspect")
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("validation failed"));
}

/// A package with an `id`, as the ones whose chains are told apart by it.
fn identified(dir: &Path, id: u8, config: &str, schema: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    let name = dir.file_name().unwrap().to_str().unwrap();
    fs::write(
        dir.join("config.idp"),
        format!("congregation {name}\nid = \"{id:032x}\"\nspecification_version = 1\n{config}"),
    )
    .unwrap();
    fs::write(dir.join("src/api.ids"), schema).unwrap();
}

/// `a`'s value has no maximum, `b` passes it on and `c`'s `Orders` reaches it.
fn three(temp: &Path, c: &str) -> std::path::PathBuf {
    identified(
        &temp.join("a"),
        1,
        ALLOW,
        "@unverified(bounded_size = \"legacy gateway, sized by the gateway\")\n\
         type Blob = u8[]\n",
    );
    identified(
        &temp.join("b"),
        2,
        &format!("dependencies = {{\n    a = {{ path = \"../a\" }}\n}}\n{ALLOW}"),
        "use a::api::Blob\n\nstruct Upload {\n    \
         @unverified(bounded_size = \"uploads pass through whatever a gives us\")\n    \
         data: Blob\n}\n",
    );
    let c_dir = temp.join("c");
    identified(
        &c_dir,
        3,
        &format!("dependencies = {{\n    b = {{ path = \"../b\" }}\n}}\n{ALLOW}"),
        c,
    );
    c_dir
}

const ORDERS: &str = "use b::api::Upload\n\nstruct Order {\n    \
     @unverified(bounded_size = \"orders carry uploads as they are\")\n    \
     blob: Upload\n}\n\n\
     protocol Orders {\n    function send(o: Order);\n}\n";

#[test]
fn a_given_up_guarantee_shows_the_chain_to_its_cause() {
    let temp = tempfile::tempdir().unwrap();
    let c = three(temp.path(), ORDERS);

    let out = comline_cmd()
        .current_dir(&c)
        .args(["--plain", "inspect"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    // The wording of the note of a diagnostic about the same chain, under the
    // guarantee it is about.
    // Core's note of the chain, broken to fit 80 columns: a line that is too
    // long hangs four columns in from where it starts.
    let chain = [
        "      through 1 chain, from `Orders.send(o)`:",
        "          c::api::Order.blob    `c`: acknowledged by field `blob` of `Order`:",
        "              \"orders carry uploads as they are\"",
        "        → b::api::Upload.data   `b`: not asked; marker on field `data` of",
        "              `Upload`: \"uploads pass through whatever a gives us\"",
        "        → a::api::Blob          `a` (origin): `u8[]` has no maximum; type",
        "              `Blob`: \"legacy gateway, sized by the gateway\"",
        "",
    ]
    .join("\n");
    assert!(out.contains(&chain), "{out}");
    assert!(out.lines().all(|l| l.chars().count() <= 80), "{out}");
    assert!(
        out.contains("  bounded size           given up\n"),
        "the chain is under the guarantee it is about: {out}"
    );
    // Only the guarantee that is given up has one.
    assert_eq!(out.matches("through 1 chain").count(), 1, "{out}");
}

#[test]
fn json_carries_the_chains_of_a_given_up_guarantee() {
    let temp = tempfile::tempdir().unwrap();
    let c = three(temp.path(), ORDERS);

    let out = comline_cmd()
        .current_dir(&c)
        .args(["inspect", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let rows = json["protocols"][0]["guarantees"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|row| row["guarantee"] == "bounded_size")
        .unwrap();
    assert_eq!(row["chains"][0]["hops"][2], "a::api::Blob");
    assert_eq!(row["chains"][0]["cause"]["type"], "u8[]");
    let held = rows
        .iter()
        .find(|row| row["guarantee"] == "schema_agreement")
        .unwrap();
    assert!(held.get("chains").is_none(), "{held}");
}
