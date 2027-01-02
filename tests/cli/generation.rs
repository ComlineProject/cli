//! `comline generation`

use std::fs;

use predicates::prelude::*;

use crate::util::*;

#[test]
fn writes_one_file_per_schema_under_the_default_layout() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains("language: rust, version:"))
        // Drawn as a tree, the same way `--dry-run` reports.
        .stderr(predicate::str::contains("generated/rust/"))
        .stderr(predicate::str::contains("├─ api.rs").or(predicate::str::contains("└─ api.rs")))
        .stderr(predicate::str::contains("Generated"));

    // default layout: generated/{language}/{namespace}.{ext}
    assert!(project.join("generated/rust/api.rs").exists());
    assert!(project.join("generated/rust/other.rs").exists());
    // and it does NOT freeze a version
    assert!(!project.join(".comline").exists());
}

#[test]
fn honours_out_flag_and_a_flat_layout() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args([
            "generation",
            "--target",
            "rust",
            "--out",
            "bindings",
            "--layout",
            "{{namespace}}.{{ext}}",
        ])
        .assert()
        .success();

    assert!(project.join("bindings/api.rs").exists());
    assert!(project.join("bindings/other.rs").exists());
    assert!(!project.join("generated").exists());
}

#[test]
fn reads_out_from_comline_toml() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(project.join("comline.toml"), "[generate]\nout = \"gen\"\n").unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    assert!(project.join("gen/rust/api.rs").exists());
}

#[test]
fn env_out_overrides_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(project.join("comline.toml"), "[generate]\nout = \"gen\"\n").unwrap();

    comline_cmd()
        .current_dir(&project)
        .env("COMLINE_GENERATE_OUT", "envgen")
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    assert!(project.join("envgen/rust/api.rs").exists());
    assert!(!project.join("gen").exists());
}

#[test]
fn out_flag_beats_env_out() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .env("COMLINE_GENERATE_OUT", "envgen")
        .args(["generation", "--target", "rust", "--out", "flaggen"])
        .assert()
        .success();

    assert!(project.join("flaggen/rust/api.rs").exists());
    assert!(!project.join("envgen").exists());
}

#[test]
fn env_out_applies_in_a_multi_target_config() {
    // `--out` alone would error here (see out_flag_needs_target_when_several…);
    // the env var does not — it applies to every target.
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    declare_two_languages(&project);
    fs::write(
        project.join("comline.toml"),
        "[[generate.target]]\nlanguage = \"rust\"\nlang_version = \"1.85.0\"\n\n\
         [[generate.target]]\nlanguage = \"python\"\nlang_version = \"3.11.0\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .env("COMLINE_GENERATE_OUT", "envgen")
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    assert!(project.join("envgen/rust/api.rs").exists());
}

#[test]
fn plain_uses_ascii_output() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    // The default tree, drawn with ASCII branches.
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--plain"])
        .assert()
        .success()
        .stderr(predicate::str::contains("|- api.rs").or(predicate::str::contains("\\- api.rs")))
        .stderr(predicate::str::contains('├').not())
        .stderr(predicate::str::contains('⚙').not());

    // And `--list`'s arrow.
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--plain", "--list"])
        .assert()
        .success()
        .stderr(predicate::str::contains("api.ids -> generated/rust/api.rs"))
        .stderr(predicate::str::contains('→').not());
}

#[test]
fn out_flag_needs_target_when_several_are_configured() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    declare_two_languages(&project);
    fs::write(
        project.join("comline.toml"),
        "[[generate.target]]\nlanguage = \"rust\"\nlang_version = \"1.85.0\"\n\n\
         [[generate.target]]\nlanguage = \"python\"\nlang_version = \"3.11.0\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--out", "x"])
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("need `--target"));
}

#[test]
fn gen_is_short_for_generation() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["gen", "--target", "rust"])
        .assert()
        .success();

    assert!(project.join("generated/rust/api.rs").exists());
}

#[test]
fn rejects_an_unconfigured_target() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "python"])
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains(
            "no code-generation target matches `python`",
        ));
}

// -------- lib mode --------

#[test]
fn config_idp_wire_envelope_reaches_the_rust_generator() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("chat_project", temp.path());
    add_to_config(&project, "wire = { envelope = \"jsonrpc@1\" }");

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    // `protocol Chat` has no `@envelope` of its own, so it picks up the
    // package's: the JSON-RPC stack, not the call one.
    let chat = fs::read_to_string(project.join("generated/rust/chat.rs")).unwrap();
    assert!(
        chat.contains("comline_runtime::envelope::JsonRpcEnvelope"),
        "{chat}"
    );
    assert!(chat.contains("Client::connect_with_envelope"), "{chat}");
}

#[test]
fn config_idp_wire_format_reaches_the_rust_generator() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("chat_project", temp.path());
    add_to_config(&project, "wire = { format = \"json@1\" }");

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    // The package's wire format is defined once, in `connection.rs`; the
    // protocol files re-export it.
    let connection = fs::read_to_string(project.join("generated/rust/connection.rs")).unwrap();
    assert!(
        connection.contains("pub type Format = comline_runtime::format::Json;"),
        "{connection}"
    );
}

#[test]
fn without_a_wire_key_a_protocol_is_on_a_packed_connection() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("chat_project", temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    let chat = fs::read_to_string(project.join("generated/rust/chat.rs")).unwrap();
    // `Format` is defined once, in `connection.rs`, and re-exported here.
    assert!(
        chat.contains("pub use crate::connection::{CONNECTION_IR_HASH, Format};"),
        "{chat}"
    );
    assert!(
        chat.contains("pub struct ChatDispatcher<S>(pub S);"),
        "{chat}"
    );
    assert!(!chat.contains("JsonRpcEnvelope"), "{chat}");
    // The package's `Services` and `serve`, beside the schemas.
    let connection = fs::read_to_string(project.join("generated/rust/connection.rs")).unwrap();
    assert!(
        connection.contains("pub type Format = comline_runtime::format::Packed;"),
        "{connection}"
    );
    assert!(connection.contains("pub struct Services<"), "{connection}");
}

/// Two protocols on connections of different envelopes can't share one, so
/// the package `serve` is left out, and generate says why.
#[test]
fn protocols_on_different_envelopes_get_no_package_serve() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let config = fs::read_to_string(project.join("config.idp")).unwrap();
    fs::write(
        project.join("config.idp"),
        with_setting(&config, "annotations = { envelope = { allowed = true } }"),
    )
    .unwrap();
    fs::write(
        project.join("src/link.ids"),
        "protocol Link {\n    function send(n: u32) -> u32;\n}\n\n\
         @provider = Client\n@envelope = \"jsonrpc\"\nprotocol Push {\n    function ping();\n}\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains("no package `serve` / `connect`"))
        .stderr(predicate::str::contains(
            "`link::Link` is on a `comline.call@3` connection",
        ));
    assert!(!project.join("generated/rust/connection.rs").exists());
}

/// Protocols that are all server-provided on `comline.call@1` are on no
/// connection, so there is no package `serve`; generate says why, rather than
/// leaving it looking forgotten.
#[test]
fn protocols_on_no_connection_say_why_there_is_no_package_serve() {
    let temp = tempfile::tempdir().unwrap();
    let project = lockstep_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "no package `Services` / `serve` / `connect`",
        ))
        // The envelope's title in the catalog, and why it's lockstep.
        .stderr(predicate::str::contains(
            "every protocol is server-provided on comline.call@1 (its frames go one way",
        ))
        .stderr(predicate::str::contains(
            "(https://comlineproject.github.io/docs/languages/rust/connections/#when-theyre-generated)",
        ));
    assert!(!project.join("generated/rust/connection.rs").exists());
}

/// JSON-RPC's frames go both ways but don't name the protocol, so with no
/// protocol client-provided it's lockstep too: the note names its title and
/// that reason, not the envelope's spelling in the schema.
#[test]
fn the_no_connection_note_gives_json_rpc_its_title_and_reason() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(
        project.join("src/link.ids"),
        "protocol Link {\n    function send(n: u32) -> u32;\n}\n",
    )
    .unwrap();
    add_to_config(&project, "wire = { envelope = \"jsonrpc@1\" }");

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "every protocol is server-provided on JSON-RPC (its frames don't name the protocol",
        ))
        .stderr(predicate::str::contains(
            "none of its protocols is client-provided",
        ))
        .stderr(predicate::str::contains("and none is on a connection"));
}

/// The TypeScript generator names its own page too: the link comes from the
/// generator, not from the language's name.
#[test]
fn the_typescript_generator_links_its_own_connections_page() {
    let temp = tempfile::tempdir().unwrap();
    let project = lockstep_project(temp.path());
    let config = project.join("config.idp");
    let idp = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        idp.replace(
            "rust#1.85.0 = {}",
            "rust#1.85.0 = {}\n        typescript#5.0 = {}",
        ),
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "typescript"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "no package `Services` / `serve` / `connect`",
        ))
        .stderr(predicate::str::contains(
            "(https://comlineproject.github.io/docs/languages/typescript/connections/#when-theyre-generated)",
        ));
}

/// No protocols at all: nothing to serve, so nothing is said.
#[test]
fn a_package_without_protocols_gets_no_serve_note() {
    let temp = tempfile::tempdir().unwrap();
    // The fixture declares structs and enums only.
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains("`Services` / `serve`").not())
        .stderr(predicate::str::contains("no package").not());
}

#[test]
fn comline_toml_default_envelope_says_it_moved() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("chat_project", temp.path());
    fs::write(
        project.join("comline.toml"),
        "[generate]\ndefault_envelope = \"jsonrpc\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`default_envelope` moved from comline.toml to config.idp",
        ))
        .stderr(predicate::str::contains(
            "wire = { envelope = \"jsonrpc@1\" }",
        ));
}

#[test]
fn lib_mode_flatten_skips_the_language_directory() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(
        project.join("comline.toml"),
        "[[generate.target]]\n\
         language = \"rust\"\n\
         mode = \"lib\"\n\
         out = \"crate-out\"\n\
         flatten = true\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation"])
        .assert()
        .success();

    let crate_dir = project.join("crate-out");
    assert!(crate_dir.join("Cargo.toml").exists());
    assert!(crate_dir.join("src/lib.rs").exists());
    // not nested under an extra `rust/`
    assert!(!crate_dir.join("rust").exists());
}

#[test]
fn lib_mode_warns_that_layout_has_no_effect() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(
        project.join("comline.toml"),
        "[[generate.target]]\n\
         language = \"rust\"\n\
         mode = \"lib\"\n\
         layout = \"{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "`layout` (`{{namespace}}.{{ext}}`) has no effect in `lib` mode",
        ));
}

#[test]
fn dylib_mode_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--mode", "dylib"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("mode `dylib` is not supported"));
}

// -------- multi-version (package_versions) --------

/// Release twice with a schema change between, so the CAS chain has the
/// releases 0.1.0 and 0.1.1 (a new struct is a minor: before 1.0, the patch).
fn built_twice(project: &std::path::Path) {
    comline_cmd()
        .current_dir(project)
        .args(["package", "release"])
        .assert()
        .success();
    let schema = project.join("src/api.ids");
    let mut text = fs::read_to_string(&schema).unwrap();
    text.push_str("\nstruct Added {\n    x: string\n}\n");
    fs::write(&schema, text).unwrap();
    comline_cmd()
        .current_dir(project)
        .args(["package", "release"])
        .assert()
        .success();
}

#[test]
fn latest_stamps_the_last_committed_version() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args(["package", "build"])
        .assert()
        .success();
    fs::write(
        project.join("comline.toml"),
        "[generate]\nlayout = \"{{language}}/{{package_version}}/{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    assert!(project.join("generated/rust/0.1.0-dev.1/api.rs").exists());
}

/// The tree shows where files land; only `--list` shows which schema each
/// came from, which is the reason to keep it.
#[test]
fn list_names_the_schema_each_file_came_from() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--list"])
        .assert()
        .success()
        .stderr(predicate::str::contains("api.ids → generated/rust/api.rs"))
        .stderr(predicate::str::contains(
            "other.ids → generated/rust/other.rs",
        ))
        .stderr(predicate::str::contains('├').not());

    assert!(project.join("generated/rust/api.rs").exists());
}

/// `--dry-run` and `--list` are independent: one decides whether anything is
/// written, the other how it is reported.
#[test]
fn dry_run_and_list_combine() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--dry-run", "--list"])
        .assert()
        .success()
        .stderr(predicate::str::contains("api.ids → generated/rust/api.rs"))
        .stderr(predicate::str::contains('├').not())
        .stderr(predicate::str::contains("Would write"));

    assert!(
        !project.join("generated").exists(),
        "a dry run writes nothing"
    );
}

#[test]
fn package_versions_all_generates_every_release() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    built_twice(&project);
    fs::write(
        project.join("comline.toml"),
        "[generate]\npackage_versions = \"all\"\n\
         layout = \"{{language}}/{{package_version}}/{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        // One tree per version. `layout` has to carry `{{package_version}}`
        // for multi-version output, so each tree's root names its version -
        // no `[0.1.0]` tag needed to tell them apart.
        .stderr(predicate::str::contains("generated/rust/0.1.0/"))
        .stderr(predicate::str::contains("generated/rust/0.1.1/"));

    assert!(project.join("generated/rust/0.1.0/api.rs").exists());
    assert!(project.join("generated/rust/0.1.1/api.rs").exists());
    // Releases only: not the builds that led to them.
    assert!(!project.join("generated/rust/0.1.0-dev.1").exists());

    // `--list` tags each line with the version it belongs to.
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--list"])
        .assert()
        .success()
        .stderr(predicate::str::contains("[0.1.0]"))
        .stderr(predicate::str::contains("[0.1.1]"));
}

#[test]
fn package_versions_list_generates_only_the_named_versions() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    built_twice(&project);
    fs::write(
        project.join("comline.toml"),
        "[generate]\npackage_versions = [\"0.1.0\"]\n\
         layout = \"{{language}}/{{package_version}}/{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    assert!(project.join("generated/rust/0.1.0/api.rs").exists());
    assert!(!project.join("generated/rust/0.1.1").exists());
}

#[test]
fn multiple_versions_need_package_version_in_the_layout() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    built_twice(&project);
    fs::write(
        project.join("comline.toml"),
        "[generate]\npackage_versions = \"all\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("package_version"));
}

#[test]
fn package_versions_all_without_a_build_errors() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(
        project.join("comline.toml"),
        "[generate]\npackage_versions = \"all\"\n\
         layout = \"{{package_version}}/{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "run `comline package build` first",
        ));
}

/// Declare a second language in the congregation, so a test can configure
/// two targets. A `[[generate.target]]` only configures a language
/// `config.idp` declares — it can't introduce one.
fn declare_two_languages(project: &std::path::Path) {
    fs::write(
        project.join("config.idp"),
        with_bounds(
            "congregation simple_project\nspecification_version = 1\n\n\
             code_generation = {\n    languages = {\n        rust#1.85.0 = {}\n\
             \x20       python#3.11.0 = {}\n    }\n}\n",
        ),
    )
    .unwrap();
}

fn add_std_reference(project: &std::path::Path) {
    fs::write(
        project.join("src/uses_std.ids"),
        "use std::http::Request\n\nstruct Exchange {\n    request: Request\n}\n",
    )
    .unwrap();
}

#[test]
fn external_std_flag_qualifies_the_reference_and_omits_stds_own_file() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    add_std_reference(&project);

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--external-std"])
        .assert()
        .success();

    let src = fs::read_to_string(project.join("generated/rust/uses_std.rs")).unwrap();
    assert!(
        src.contains("pub request: comline_std::http::Request,"),
        "got: {src}"
    );
    assert!(
        src.contains("// comline_std = { git ="),
        "code mode has no manifest to add the dependency to: {src}"
    );
    assert!(!project.join("generated/rust/std/http.rs").exists());
}

#[test]
fn external_std_off_by_default_still_inlines_std() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    add_std_reference(&project);

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    let src = fs::read_to_string(project.join("generated/rust/uses_std.rs")).unwrap();
    assert!(
        src.contains("pub request: crate::std::http::Request,"),
        "got: {src}"
    );
    assert!(project.join("generated/rust/std/http.rs").exists());
}

#[test]
fn external_std_lib_mode_adds_the_comline_std_dependency() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    add_std_reference(&project);

    comline_cmd()
        .current_dir(&project)
        .args([
            "generation",
            "--target",
            "rust",
            "--mode",
            "lib",
            "--external-std",
        ])
        .assert()
        .success();

    let crate_dir = project.join("generated/rust");
    let cargo = fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("comline_std = { git ="), "got: {cargo}");
    assert!(!crate_dir.join("src/std/http.rs").exists());
}

#[test]
fn comline_toml_external_std_is_honoured_without_the_flag() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    add_std_reference(&project);
    fs::write(
        project.join("comline.toml"),
        "[generate]\nexternal_std = true\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    let src = fs::read_to_string(project.join("generated/rust/uses_std.rs")).unwrap();
    assert!(src.contains("comline_std::http::Request"), "got: {src}");
}

#[test]
fn env_external_std_beats_comline_toml() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    add_std_reference(&project);
    fs::write(
        project.join("comline.toml"),
        "[generate]\nexternal_std = false\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .env("COMLINE_GENERATE_EXTERNAL_STD", "true")
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    let src = fs::read_to_string(project.join("generated/rust/uses_std.rs")).unwrap();
    assert!(src.contains("comline_std::http::Request"), "got: {src}");
}

/// Which mode a target is being generated as was invisible — the only way
/// to tell `code` from `lib` was to look at what landed.
#[test]
fn the_target_line_names_the_mode() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "language: rust, version: 1.85.0, mode: code",
        ));

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--mode", "lib"])
        .assert()
        .success()
        .stderr(predicate::str::contains("mode: lib"));
}

/// The generators are pure and `write_file` is the only side effect, so a
/// dry run is the real run with the write suppressed — what it prints is
/// what would be written, not a prediction of it.
#[test]
fn dry_run_prints_the_tree_and_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());

    comline_cmd()
        .current_dir(&project)
        .args([
            "generation",
            "--target",
            "rust",
            "--mode",
            "lib",
            "--dry-run",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("dry run, nothing written"))
        .stderr(predicate::str::contains("Cargo.toml"))
        .stderr(predicate::str::contains("src/"))
        .stderr(predicate::str::contains("api.rs"))
        .stderr(predicate::str::contains(".comline-generated.toml"))
        .stderr(predicate::str::contains("Would write 5 file(s)"));

    assert!(
        !project.join("generated").exists(),
        "a dry run must write nothing"
    );
}

/// `lib` mode writes the package manifest, so it can add `comline_std` to
/// it — every `lib` crate used to carry its own private copy of std
/// instead, drifting from everyone else's.
#[test]
fn lib_mode_links_comline_std_instead_of_inlining_it() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    add_std_reference(&project);

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust", "--mode", "lib"])
        .assert()
        .success();

    let crate_dir = project.join("generated/rust");
    let cargo = fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("comline_std = { git"), "{cargo}");
    assert!(cargo.contains("rust-version = \"1.85.0\""), "{cargo}");
    assert!(
        !crate_dir.join("src/std.rs").exists(),
        "std should not be inlined"
    );
    assert!(
        !crate_dir.join("src/std").exists(),
        "std should not be inlined"
    );
}

/// `code` mode has no manifest to add a dependency to, so it keeps
/// inlining — and `--no-external-std` puts `lib` back to that too.
#[test]
fn code_mode_still_inlines_std_and_the_flag_overrides_lib() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    add_std_reference(&project);

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();
    assert!(
        project.join("generated/rust/std/http.rs").exists(),
        "code mode inlines std"
    );

    comline_cmd()
        .current_dir(&project)
        .args([
            "generation",
            "--target",
            "rust",
            "--mode",
            "lib",
            "--no-external-std",
        ])
        .assert()
        .success();
    assert!(
        project.join("generated/rust/src/std/http.rs").exists(),
        "--no-external-std inlines"
    );
}

/// A generator that ignores a feature the schema uses still generates, and
/// says so: TypeScript gets `@validators`' types, not the checks.
#[test]
fn an_ignored_feature_is_a_warning() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("validated_project", temp.path());
    let config = project.join("config.idp");
    let idp = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        idp.replace(
            "rust#1.85.0 = {}",
            "rust#1.85.0 = {}\n        typescript#5.0 = {}",
        ),
    )
    .unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "typescript"])
        .assert()
        .success()
        .stderr(predicate::str::contains("`typescript` ignores validators: the types are generated; the checks aren't run yet (core#96)"))
        .stderr(predicate::str::contains("used by schema 'accounts', type alias 'Handle'"));
}

/// `async = true` in `comline.toml`: a protocol on a connection is generated
/// for the async driver; without it, the blocking one.
#[test]
fn async_generates_connection_protocols_for_the_async_driver() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(
        project.join("src/link.ids"),
        "protocol Link {\n    function send(n: u32) -> u32;\n}\n",
    )
    .unwrap();
    // On a connection by default.
    let generate = |project: &std::path::Path| {
        comline_cmd()
            .current_dir(project)
            .args(["generation", "--target", "rust"])
            .assert()
            .success();
        fs::read_to_string(project.join("generated/rust/link.rs")).unwrap()
    };

    let blocking = generate(&project);
    assert!(
        blocking.contains("pub struct LinkDispatcher<S>(pub S);"),
        "{blocking}"
    );
    assert!(!blocking.contains("Async"), "{blocking}");

    fs::write(project.join("comline.toml"), "[generate]\nasync = true\n").unwrap();
    let asynchronous = generate(&project);
    assert!(
        asynchronous.contains("pub struct LinkAsyncDispatcher<S>(pub S);"),
        "{asynchronous}"
    );
    assert!(
        asynchronous.contains("pub struct LinkAsyncSender<'p, P: AsyncPeer>(pub &'p P);"),
        "{asynchronous}"
    );
    assert!(
        asynchronous.contains("features = [\"async\"]"),
        "the code-mode note names the runtime feature"
    );
}

/// `async = true` with no protocol on a connection changes nothing, so
/// generate says so; with one (the default), it doesn't.
#[test]
fn async_without_a_connection_protocol_warns() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    fs::write(
        project.join("src/link.ids"),
        "protocol Link {\n    function send(n: u32) -> u32;\n}\n",
    )
    .unwrap();
    let warning = "`async = true`, but no protocol runs on a connection";
    fs::write(project.join("comline.toml"), "[generate]\nasync = true\n").unwrap();
    let config = fs::read_to_string(project.join("config.idp")).unwrap();

    // Every protocol lockstep: nothing for `async` to change. The warning
    // names the envelope's title and why it keeps a protocol off a connection.
    add_to_config(&project, "wire = { envelope = \"comline.call@1\" }");
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains(warning))
        .stderr(predicate::str::contains(
            "every protocol here is lockstep: on comline.call@1 (its frames go one way",
        ));

    // The same on JSON-RPC, whose frames don't name the protocol.
    fs::write(project.join("config.idp"), &config).unwrap();
    add_to_config(&project, "wire = { envelope = \"jsonrpc@1\" }");
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains(warning))
        .stderr(predicate::str::contains(
            "every protocol here is lockstep: on JSON-RPC (its frames don't name the protocol",
        ));

    // The default: on a connection.
    fs::write(project.join("config.idp"), config).unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains(warning).not());
}

/// The profile `acme` ships for its envelope.
const LINES_PROFILE: &str = r#"{
  "name": "com.acme.lines@1",
  "kind": "envelope",
  "facts": {
    "calls": { "value": "by_name", "proven_by": ["lines/request"] },
    "directions": { "value": "both", "proven_by": ["lines/request"] },
    "errors": { "value": "by_name", "proven_by": ["lines/error"] },
    "payload": { "value": "opaque", "proven_by": ["lines/request"] },
    "protocol": { "value": "unnamed", "proven_by": ["lines/request"] }
  }
}"#;

/// `acme`, declaring the envelope `com.acme.lines@1` with `map` as its
/// suggested mappings, and `app`, depending on it with a protocol over that
/// envelope. Returns `app`'s directory.
fn acme_and_app(root: &std::path::Path, map: &str) -> std::path::PathBuf {
    let acme = root.join("acme");
    fs::create_dir_all(acme.join("src")).unwrap();
    fs::write(
        acme.join("config.idp"),
        with_bounds(&format!(
            "congregation acme\nspecification_version = 1\n\n\
             wire = {{\n    declares = {{\n        \"com.acme.lines@1\" = {{\n            kind = \"envelope\"\n            \
             profile = \"lines.json\"\n            map = {{ {map} }}\n        }}\n    }}\n}}\n"
        )),
    )
    .unwrap();
    fs::write(acme.join("lines.json"), LINES_PROFILE).unwrap();
    // Vectors beside the profile: without them, a protocol over the envelope
    // gives up wire conformance and needs `@unverified` (core#148).
    fs::write(
        acme.join("lines.vectors.json"),
        include_str!("../fixtures/conformance_package/profiles/lines.vectors.json"),
    )
    .unwrap();
    fs::write(
        acme.join("src/models.ids"),
        "struct Line {\n    text: string\n}\n",
    )
    .unwrap();

    let app = root.join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(
        app.join("config.idp"),
        with_bounds(
            "congregation app\nspecification_version = 1\n\n\
             code_generation = {\n    languages = {\n        rust#1.85.0 = {}\n    }\n}\n\n\
             settings = { annotations = { envelope = { allowed = true } } }\n\n\
             dependencies = {\n    acme = { path = \"../acme\" }\n}\n",
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/api.ids"),
        "@envelope = \"com.acme.lines@1\"\nprotocol Echo {\n    function echo(text: string) -> string;\n}\n",
    )
    .unwrap();
    app
}

fn generated_api(app: &std::path::Path) -> String {
    fs::read_to_string(app.join("generated/rust/api.rs")).unwrap()
}

/// A dependency's envelope that writes JSON encodes with JSON, by what its
/// profile states: the request carries it from the declaration.
#[test]
fn a_dependencys_envelope_writing_json_encodes_with_json() {
    let temp = tempfile::tempdir().unwrap();
    let app = acme_and_app(
        temp.path(),
        "rust = { type = \"acme::LinesEnvelope\" package = \"acme\" }",
    );
    let generate = || {
        comline_cmd()
            .current_dir(&app)
            .args(["generation", "--target", "rust"])
            .assert()
            .success();
    };
    generate();
    assert!(
        generated_api(&app).contains("pub type Format"),
        "{}",
        generated_api(&app)
    );

    fs::write(
        temp.path().join("acme/lines.json"),
        LINES_PROFILE.replace("\"opaque\"", "\"json\""),
    )
    .unwrap();
    generate();
    assert!(
        !generated_api(&app).contains("pub type Format"),
        "{}",
        generated_api(&app)
    );
}

/// A dependency's envelope: the declaring package's suggested mapping when
/// comline.toml says nothing, and comline.toml's (the target's over
/// `[generate]`'s) when it does.
#[test]
fn a_dependencys_envelope_generates_its_mapped_type() {
    let temp = tempfile::tempdir().unwrap();
    let app = acme_and_app(
        temp.path(),
        "rust = { type = \"acme::LinesEnvelope\" package = \"acme\" }",
    );
    let generate = || {
        comline_cmd()
            .current_dir(&app)
            .args(["generation", "--target", "rust"])
            .assert()
    };

    generate().success();
    let api = generated_api(&app);
    assert!(api.contains("use acme::LinesEnvelope;\n"), "{api}");
    assert!(api.contains("let envelope = LinesEnvelope;"), "{api}");

    fs::write(
        app.join("comline.toml"),
        "[generate]\nwire = { \"com.acme.lines@1\" = \"section::Lines\" }\n",
    )
    .unwrap();
    generate().success();
    let api = generated_api(&app);
    assert!(api.contains("use section::Lines;\n"), "{api}");
    assert!(api.contains("let envelope = Lines;"), "{api}");

    fs::write(
        app.join("comline.toml"),
        "[generate]\nwire = { \"com.acme.lines@1\" = \"section::Lines\" }\n\n\
         [[generate.target]]\nlanguage = \"rust\"\n\
         wire = { \"com.acme.lines@1\" = { type = \"mine::Lines\", package = \"mine\", version = \"1\" } }\n",
    )
    .unwrap();
    generate().success();
    let api = generated_api(&app);
    assert!(api.contains("use mine::Lines;\n"), "{api}");
    assert!(api.contains("let envelope = Lines;"), "{api}");
    assert!(!api.contains("section::Lines"), "{api}");
}

#[test]
fn an_unmapped_dependency_envelope_is_an_error_naming_it() {
    let temp = tempfile::tempdir().unwrap();
    // A suggestion for TypeScript only: nothing for Rust.
    let app = acme_and_app(temp.path(), "typescript = { type = \"LinesEnvelope\" }");
    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "wire entry `com.acme.lines@1` has no rust mapping",
        ))
        .stderr(predicate::str::contains(
            "wire = { \"com.acme.lines@1\" = \"<type>\" }",
        ));
    assert!(!app.join("generated").exists(), "nothing was written");
}

#[test]
fn a_bad_comline_toml_wire_entry_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let app = acme_and_app(temp.path(), "rust = { type = \"acme::LinesEnvelope\" }");
    fs::write(
        app.join("comline.toml"),
        "[generate]\nwire = { \"com.acme.lines@1\" = { ty = \"x::Lines\" } }\n",
    )
    .unwrap();
    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust"])
        .assert()
        .failure();
}

/// cli#81: an envelope nothing declares used to generate as the call
/// envelope. It's an error, before anything is generated.
#[test]
fn an_unknown_envelope_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture_project(temp.path());
    let config = fs::read_to_string(project.join("config.idp")).unwrap();
    fs::write(
        project.join("config.idp"),
        with_setting(&config, "annotations = { envelope = { allowed = true } }"),
    )
    .unwrap();
    fs::write(
        project.join("src/pigeon.ids"),
        "@envelope = \"com.acme.pigeon@1\"\nprotocol Coo {\n    function coo();\n}\n",
    )
    .unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("com.acme.pigeon@1"));
    assert!(!project.join("generated").exists());
}

/// A format a built-in generator doesn't support is refused with its support
/// table's message and tracking link, not the wire resolution's "no
/// typescript mapping" (which is true, but not the reason or the way out).
#[test]
fn an_unsupported_format_gives_the_support_tables_message() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("chat_project", temp.path());
    let config = project.join("config.idp");
    let idp = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        idp.replace(
            "rust#1.85.0 = {}",
            "rust#1.85.0 = {}\n        typescript#5.0 = {}",
        ),
    )
    .unwrap();
    add_to_config(&project, "wire = { format = \"msgpack@1\" }");

    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "typescript"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "the typescript generator doesn't support the `msgpack@1` format (format-msgpack): \
             `@comline/runtime` has no MessagePack codec yet",
        ))
        .stderr(predicate::str::contains("no typescript mapping").not());
    assert!(!project.join("generated").exists(), "nothing was written");
}

/// Validators run on decode by default (`collect`); turning them off is a
/// give-up with its reason, which generate and inspect show. A bare `"off"`
/// is refused with the fix (core#98).
#[test]
fn validate_on_decode_off_needs_a_reason_and_is_shown() {
    let temp = tempfile::tempdir().unwrap();
    let project = copy_fixture("validated_project", temp.path());

    fs::write(
        project.join("comline.toml"),
        "[generate]\nvalidate_on_decode = \"off\"\n",
    )
    .unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "write `validate_on_decode = { off = \"why\" }` in comline.toml",
        ));

    fs::write(
        project.join("comline.toml"),
        "[generate]\nvalidate_on_decode = { off = \"checked by the gateway\" }\n",
    )
    .unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "target `rust`: decoding doesn't run `@validators` checks \
             (`validate_on_decode` given up: \"checked by the gateway\")",
        ));
    let generated = fs::read_to_string(project.join("generated/rust/accounts.rs")).unwrap();
    assert!(!generated.contains("try_from"), "{generated}");

    comline_cmd()
        .current_dir(&project)
        .args(["--plain", "inspect"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "target rust (comline.toml)\n  validators on decode   given up\n      because \"checked by the gateway\"\n",
        ));

    // Without the setting: collect, the default.
    fs::remove_file(project.join("comline.toml")).unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains("given up").not());
    let generated = fs::read_to_string(project.join("generated/rust/accounts.rs")).unwrap();
    assert!(generated.contains("try_from"), "{generated}");
}

/// A generator from before connection sets isn't sent a package with them: it
/// would put every protocol on one connection. Building the package refuses its
/// declared language for the same reason.
#[test]
fn connection_sets_need_a_generator_that_supports_them() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("chat");
    comline_cmd()
        .current_dir(temp.path())
        .args(["package", "new", "chat"])
        .assert()
        .success();
    add_to_config(
        &project,
        "wire = {\n    format = \"comline.packed@1\"\n    envelope = \"comline.call@3\"\n    \
         handshake = { name = \"comline.handshake@2\" }\n}",
    );
    fs::write(
        project.join("src/chat.ids"),
        "@connection = [admin, public]\nprotocol Chat {\n    \
         function send(text: char[max 64]) -> bool;\n}\n\n\
         @connection = admin\nprotocol Admin {\n    function kick(user: u32);\n}\n",
    )
    .unwrap();

    for command in [
        &["generation", "--target", "rust"][..],
        &["package", "build"],
    ] {
        comline_cmd()
            .current_dir(&project)
            .args(command)
            .assert()
            .failure()
            .stderr(predicate::str::contains("connection-sets"))
            .stderr(predicate::str::contains("connection set `admin`"));
    }
    assert!(!project.join("generated").exists());
}

/// A package choosing `comline.call@3` and `comline.handshake@2` takes its wire numbers
/// and the rest of its facts from its build history: generating before a
/// build, or after the schemas changed since one, is refused with what to
/// run, never numbered by position.
#[test]
fn call3_and_handshake2_take_their_facts_from_the_last_build() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("chat");
    comline_cmd()
        .current_dir(temp.path())
        .args(["package", "new", "chat"])
        .assert()
        .success();
    let config = fs::read_to_string(project.join("config.idp"))
        .unwrap()
        .replace(
            "// wire = { format = \"comline.packed@1\" envelope = \"comline.call@3\" }",
            "wire = {\n    format = \"comline.packed@1\"\n    envelope = \"comline.call@3\"\n    \
         handshake = { name = \"comline.handshake@2\" newer_consumer = \"refuse\" }\n}",
        );
    fs::write(project.join("config.idp"), config).unwrap();
    let chat = |functions: &str| {
        fs::write(
            project.join("src/chat.ids"),
            format!("protocol Chat {{\n{functions}}}\n"),
        )
        .unwrap();
    };
    chat("    function hello(name: char[max 32]) -> u32;\n    function shout(text: char[max 32]) -> u32;\n");
    let generate = || {
        comline_cmd()
            .current_dir(&project)
            .args(["generation", "--target", "rust"])
            .assert()
    };

    // Never built: the facts a first build would record, nothing written.
    generate().success();
    assert!(!project.join(".comline").exists());
    let never_built = fs::read_to_string(project.join("generated/rust/connection.rs")).unwrap();

    comline_cmd()
        .current_dir(&project)
        .args(["package", "build"])
        .assert()
        .success();
    comline_cmd()
        .current_dir(&project)
        .args(["package", "release"])
        .assert()
        .success();
    generate().success();
    let module = fs::read_to_string(project.join("generated/rust/connection.rs")).unwrap();
    for code in [&never_built, &module] {
        for entry in [
            "pub const PACKAGE: per_protocol::PackageFacts<'static> = per_protocol::PackageFacts {",
            "pub const P_CHAT_CHAT: per_protocol::ProtocolEntry<'static> = per_protocol::ProtocolEntry {",
        ] {
            assert!(code.contains(entry), "missing `{entry}` in:\n{code}");
        }
    }
    assert!(
        module.contains(
            "const HANDSHAKE_PARAMS: &[(&str, &str)] = &[(\"newer_consumer\", \"refuse\")];"
        ),
        "{module}"
    );

    // Reordered and one added: refused until it's built, then each function
    // keeps the number 0.1.0 gave it.
    chat(
        "    function shout(text: char[max 32]) -> u32;\n    function whisper(text: char[max 32]) -> u32;\n    \
         function hello(name: char[max 32]) -> u32;\n",
    );
    // Changed since the build: numbered as the next build would number it,
    // the same as after that build.
    generate().success();
    let unbuilt = fs::read_to_string(project.join("generated/rust/chat.rs")).unwrap();
    comline_cmd()
        .current_dir(&project)
        .args(["package", "build"])
        .assert()
        .success();
    generate().success();
    let code = fs::read_to_string(project.join("generated/rust/chat.rs")).unwrap();
    assert_eq!(unbuilt, code);
    for call in [
        "Call::new(1, \"shout\")",
        "Call::new(2, \"whisper\")",
        "Call::new(0, \"hello\")",
    ] {
        assert!(code.contains(call), "missing `{call}` in:\n{code}");
    }
}

// -------- a dependency's protocols the package doesn't reach (generation#143) --------

/// A package `app` that uses only the types of its dependency `greeting`,
/// which declares a protocol under `comline.call@3` and `comline.handshake@2`. Returns
/// `app`'s directory, declaring Rust and TypeScript.
fn app_using_a_dependencys_types(root: &std::path::Path) -> std::path::PathBuf {
    let greeting = root.join("greeting");
    comline_cmd()
        .current_dir(root)
        .args(["package", "new", "greeting"])
        .assert()
        .success();
    let config = fs::read_to_string(greeting.join("config.idp"))
        .unwrap()
        .replace(
            "// wire = { format = \"comline.packed@1\" envelope = \"comline.call@3\" }",
            "wire = {\n    format = \"comline.packed@1\"\n    envelope = \"comline.call@3\"\n    \
         handshake = { name = \"comline.handshake@2\" newer_consumer = \"refuse\" }\n}",
        );
    fs::write(greeting.join("config.idp"), config).unwrap();
    fs::write(
        greeting.join("src/greeting.ids"),
        "struct Hello {\n    name: char[max 32]\n}\n\n\
         protocol Greeter {\n    function greet(name: char[max 32]) -> u32;\n}\n",
    )
    .unwrap();

    let app = fixture_project(root);
    let config = fs::read_to_string(app.join("config.idp")).unwrap().replace(
        "rust#1.85.0 = {}",
        "rust#1.85.0 = {}\n        typescript#5.0 = {}",
    );
    fs::write(app.join("config.idp"), config).unwrap();
    add_to_config(
        &app,
        "dependencies = {\n    greeting = { path = \"../greeting\" }\n}",
    );
    fs::write(
        app.join("src/holder.ids"),
        "use greeting::greeting::Hello\n\nstruct Holder {\n    hello: Hello\n}\n",
    )
    .unwrap();
    app
}

fn generate_for(app: &std::path::Path, target: &str) {
    comline_cmd()
        .current_dir(app)
        .args(["generation", "--target", target])
        .assert()
        .success();
}

/// The dependency's protocol isn't on the package's connection, and nothing
/// of it is addressed: the package has none of its own, so there's no
/// facts to take from a build either.
#[test]
fn a_dependencys_protocol_the_package_does_not_reach_is_left_alone() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_using_a_dependencys_types(temp.path());

    for target in ["rust", "typescript"] {
        generate_for(&app, target);
    }
    assert!(app.join("generated/rust/holder.rs").exists());
}

/// The same from a built version: the package's dependencies come from the
/// configs the build stored.
#[test]
fn a_built_versions_dependency_protocol_is_left_alone_too() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_using_a_dependencys_types(temp.path());
    comline_cmd()
        .current_dir(&app)
        .args(["package", "build"])
        .assert()
        .success();
    comline_cmd()
        .current_dir(&app)
        .args(["package", "release"])
        .assert()
        .success();
    fs::write(
        app.join("comline.toml"),
        "[generate]\npackage_versions = \"all\"\n\
         layout = \"{{language}}/{{package_version}}/{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    for target in ["rust", "typescript"] {
        generate_for(&app, target);
    }
    assert!(app.join("generated/rust/0.1.0/holder.rs").exists());
}

// -------- protocols in nested schemas (generation#148) --------

/// A package with no dependencies, on the defaults (`comline.call@3` and
/// `comline.handshake@2`), whose protocol is in `src/chat/admin.ids`: its namespace is
/// `chat/admin` in the generation request and `chat::admin` in the facts the
/// build recorded, and the two have to meet. Declares Rust and TypeScript.
fn package_with_a_nested_protocol(root: &std::path::Path) -> std::path::PathBuf {
    comline_cmd()
        .current_dir(root)
        .args(["package", "new", "chat"])
        .assert()
        .success();
    let project = root.join("chat");
    let config = fs::read_to_string(project.join("config.idp"))
        .unwrap()
        .replace(
            "// wire = { format = \"comline.packed@1\" envelope = \"comline.call@3\" }",
            "wire = {\n    format = \"comline.packed@1\"\n    envelope = \"comline.call@3\"\n    \
         handshake = { name = \"comline.handshake@2\" newer_consumer = \"refuse\" }\n}",
        )
        .replace(
            "rust#1.85.0 = {}",
            "rust#1.85.0 = {}\n        typescript#5.0 = {}",
        );
    fs::write(project.join("config.idp"), config).unwrap();
    fs::create_dir_all(project.join("src/chat")).unwrap();
    fs::write(
        project.join("src/chat/admin.ids"),
        "protocol Admin {\n    function kick(user: char[max 32]) -> u32;\n    \
         function ban(user: char[max 32]) -> u32;\n}\n",
    )
    .unwrap();
    project
}

/// The protocol is addressed by the facts the build recorded for
/// `chat::admin`, found from the request's `chat/admin`: before
/// generation#148 this was "the package's facts have none for it".
#[test]
fn a_protocol_in_a_nested_schema_finds_its_facts() {
    let temp = tempfile::tempdir().unwrap();
    let project = package_with_a_nested_protocol(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args(["package", "build"])
        .assert()
        .success();

    for target in ["rust", "typescript"] {
        generate_for(&project, target);
    }
    let rust = fs::read_to_string(project.join("generated/rust/chat/admin.rs")).unwrap();
    for call in ["Call::new(0, \"kick\")", "Call::new(1, \"ban\")"] {
        assert!(rust.contains(call), "missing `{call}` in:\n{rust}");
    }
    assert!(project.join("generated/typescript/chat/admin.ts").exists());
}

/// The same from a built version: the facts come from the version's own
/// record.
#[test]
fn a_built_versions_nested_protocol_finds_its_facts_too() {
    let temp = tempfile::tempdir().unwrap();
    let project = package_with_a_nested_protocol(temp.path());
    comline_cmd()
        .current_dir(&project)
        .args(["package", "build"])
        .assert()
        .success();
    comline_cmd()
        .current_dir(&project)
        .args(["package", "release"])
        .assert()
        .success();
    fs::write(
        project.join("comline.toml"),
        "[generate]\npackage_versions = \"all\"\n\
         layout = \"{{language}}/{{package_version}}/{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    for target in ["rust", "typescript"] {
        generate_for(&project, target);
    }
    assert!(project.join("generated/rust/0.1.0/chat/admin.rs").exists());
    assert!(project
        .join("generated/typescript/0.1.0/chat/admin.ts")
        .exists());
}

// -------- dependencies linked as their own crates (generation#175) --------

/// A package `app` → `shared` → `base`: `shared`'s `Point` holds `base`'s
/// `Coord`, and `app`'s `Drawing` holds a `Point`. Returns `app`'s directory,
/// declaring Rust and TypeScript.
fn app_with_a_chain_of_dependencies(root: &std::path::Path) -> std::path::PathBuf {
    for (name, schema, file) in [
        ("base", "struct Coord {\n    v: u32\n}\n", "units.ids"),
        (
            "shared",
            "use base::units::Coord\n\nstruct Point {\n    c: Coord\n}\n",
            "geo.ids",
        ),
    ] {
        comline_cmd()
            .current_dir(root)
            .args(["package", "new", name])
            .assert()
            .success();
        let src = root.join(name).join("src");
        for entry in fs::read_dir(&src).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        fs::write(src.join(file), schema).unwrap();
    }
    add_to_config(
        &root.join("shared"),
        "dependencies = {\n    base = { path = \"../base\" }\n}",
    );

    let app = fixture_project(root);
    let config = fs::read_to_string(app.join("config.idp")).unwrap().replace(
        "rust#1.85.0 = {}",
        "rust#1.85.0 = {}\n        typescript#5.0 = {}",
    );
    fs::write(app.join("config.idp"), config).unwrap();
    add_to_config(
        &app,
        "dependencies = {\n    shared = { path = \"../shared\" }\n}",
    );
    fs::write(
        app.join("src/drawing.ids"),
        "use shared::geo::Point\n\nstruct Drawing {\n    at: Point\n}\n",
    )
    .unwrap();
    app
}

/// Linked, each dependency is a crate of its own under `deps/`, its own
/// dependencies' beside it, and the package's crate depends on it by path
/// and names its types from it.
#[test]
fn linked_dependencies_are_generated_as_crates_of_their_own() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());

    comline_cmd()
        .current_dir(&app)
        .args([
            "generation",
            "--target",
            "rust",
            "--mode",
            "lib",
            "--dependencies",
            "link",
        ])
        .assert()
        .success();

    let rust = app.join("generated/rust");
    let read =
        |path: &str| fs::read_to_string(rust.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    assert!(
        read("Cargo.toml").contains("shared = { path = \"deps/shared\" }"),
        "{}",
        read("Cargo.toml")
    );
    assert!(
        read("src/drawing.rs").contains("pub at: ::shared::geo::Point,"),
        "{}",
        read("src/drawing.rs")
    );
    assert!(
        !rust.join("src/shared").exists(),
        "a linked dependency isn't inlined too"
    );

    assert!(
        read("deps/shared/Cargo.toml").contains("base = { path = \"../base\" }"),
        "{}",
        read("deps/shared/Cargo.toml")
    );
    assert!(
        read("deps/shared/src/geo.rs").contains("pub c: ::base::units::Coord,"),
        "{}",
        read("deps/shared/src/geo.rs")
    );
    assert!(read("deps/base/src/units.rs").contains("pub struct Coord"));
}

/// Linked, each crate records how it was generated (generation#180): a
/// `.comline-generated.toml` beside its files, a `GENERATION_FINGERPRINT` at
/// its root, and the package checks its dependency's beside the `IR_HASH`.
#[test]
fn linked_crates_record_and_check_how_they_were_generated() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());

    comline_cmd()
        .current_dir(&app)
        .args([
            "generation",
            "--target",
            "rust",
            "--mode",
            "lib",
            "--dependencies",
            "link",
        ])
        .assert()
        .success();

    let rust = app.join("generated/rust");
    let read =
        |path: &str| fs::read_to_string(rust.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    for record in [
        ".comline-generated.toml",
        "deps/shared/.comline-generated.toml",
    ] {
        let text = read(record);
        assert!(text.contains("generator = \"rust\""), "{record}: {text}");
        assert!(text.contains("[parts]"), "{record}: {text}");
    }
    assert!(
        read("deps/shared/src/lib.rs").contains("pub const GENERATION_FINGERPRINT: u64 = 0x"),
        "{}",
        read("deps/shared/src/lib.rs")
    );
    assert!(
        read("src/drawing.rs").contains("::shared::GENERATION_FINGERPRINT == 0x"),
        "{}",
        read("src/drawing.rs")
    );
}

/// A dependency whose own `comline.toml` generates its crate differently from
/// the package is refused, naming what differs, before anything is written:
/// the two crates share its types.
#[test]
fn a_linked_crate_generated_differently_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());
    fs::write(
        temp.path().join("shared/comline.toml"),
        "[generate]\nexternal_std = false\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&app)
        .args([
            "generation",
            "--target",
            "rust",
            "--mode",
            "lib",
            "--dependencies",
            "link",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("dependency `shared`"))
        .stderr(predicate::str::contains(
            "`external_std`: `true` and `false`",
        ));
    assert!(!app.join("generated").exists(), "nothing is written");
}

/// Pointed at a crate of its own, a dependency is linked to it rather than
/// generated: the manifest names it, from the crate's root.
#[test]
fn a_linked_dependency_can_be_a_crate_given_in_comline_toml() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());
    fs::write(
        app.join("comline.toml"),
        "[[generate.target]]\nlanguage = \"rust\"\nmode = \"lib\"\ndependencies = \"link\"\n\n\
         [generate.target.dependency.shared]\npackage = \"shared-rs\"\npath = \"../shared-rs\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();

    let cargo = fs::read_to_string(app.join("generated/rust/Cargo.toml")).unwrap();
    assert!(
        cargo.contains("shared = { package = \"shared-rs\", path = \"../../../shared-rs\" }"),
        "{cargo}"
    );
    assert!(
        !app.join("generated/rust/deps").exists(),
        "a given crate isn't generated"
    );
}

/// A linked dependency's own `generator` isn't run (cli#191): it's a program
/// from the dependency's directory. Its crate is generated with the package's
/// generator, the built-in here, and the run says what it left out - a target
/// with no `language` too, whose language only running it would tell.
#[cfg(unix)]
#[test]
fn a_linked_dependencys_own_generator_isnt_run() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());
    let ran = temp.path().join("ran.txt");
    for (dependency, target) in [
        ("shared", "language = \"rust\"\ngenerator = \"./gen.sh\"\n"),
        ("base", "generator = \"./gen.sh\"\n"),
    ] {
        let dir = temp.path().join(dependency);
        let script = dir.join("gen.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\necho {dependency} >> '{}'\n", ran.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            dir.join("comline.toml"),
            format!("[[generate.target]]\n{target}"),
        )
        .unwrap();
    }

    comline_cmd()
        .current_dir(&app)
        .args([
            "generation",
            "--target",
            "rust",
            "--mode",
            "lib",
            "--dependencies",
            "link",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "the dependency's `generator = \"./gen.sh\"` for `rust` isn't run",
        ))
        .stderr(predicate::str::contains(
            "the dependency's `generator = \"./gen.sh\"` for its language isn't run",
        ));

    assert!(
        !ran.exists(),
        "a dependency's generator ran: {}",
        fs::read_to_string(&ran).unwrap_or_default()
    );
    let rust = app.join("generated/rust");
    assert!(rust.join("deps/shared/src/geo.rs").exists());
    assert!(rust.join("deps/base/src/units.rs").exists());
}

/// A generator that can't link refuses, and leaves no dependency crate
/// written either.
#[test]
fn a_generator_that_cant_link_refuses_before_anything_is_written() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());

    comline_cmd()
        .current_dir(&app)
        .args([
            "generation",
            "--target",
            "typescript",
            "--dependencies",
            "link",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("linked dependencies"));
    assert!(!app.join("generated").exists());
}

/// cli#192: linked, each version links the `shared` it was released against:
/// the newer, the crate of `shared`'s working tree; the older, a copy of
/// `shared` as its release then had it, under a name of its own.
#[test]
fn several_versions_link_the_dependency_they_were_built_against() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());
    let shared = temp.path().join("shared");
    let release = |dir: &std::path::Path| {
        comline_cmd()
            .current_dir(dir)
            .args(["package", "release"])
            .assert()
            .success();
    };
    release(&shared);
    release(&app);
    fs::write(
        shared.join("src/geo.ids"),
        "use base::units::Coord\n\nstruct Point {\n    c: Coord\n    n: u32\n}\n",
    )
    .unwrap();
    release(&shared);
    let schema = app.join("src/drawing.ids");
    let mut text = fs::read_to_string(&schema).unwrap();
    text.push_str("\nstruct Added {\n    x: u32\n}\n");
    fs::write(&schema, text).unwrap();
    release(&app);
    fs::write(
        app.join("comline.toml"),
        "[generate]\npackage_versions = \"all\"\ndependencies = \"link\"\n\
         layout = \"{{language}}/{{package_version}}/{{namespace}}.{{ext}}\"\n",
    )
    .unwrap();

    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust"])
        .assert()
        .success()
        .stderr(predicate::str::contains("links a copy of `shared`"));

    let rust = app.join("generated/rust");
    let mut versions: Vec<String> = fs::read_dir(&rust)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "deps")
        .collect();
    versions.sort();
    assert_eq!(versions.len(), 2, "{versions:?}");
    let copy = fs::read_dir(rust.join("deps"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .find(|name| name.starts_with("shared-"))
        .expect("a copy of `shared`");
    let hash = copy.trim_start_matches("shared-");
    assert!(rust.join("deps/shared/src/geo.rs").exists());

    let drawing =
        |version: &str| fs::read_to_string(rust.join(version).join("drawing.rs")).unwrap();
    let (old, new) = (drawing(&versions[0]), drawing(&versions[1]));
    assert!(
        old.contains(&format!("pub at: ::shared_{hash}::geo::Point,")),
        "{old}"
    );
    assert!(new.contains("pub at: ::shared::geo::Point,"), "{new}");
    assert!(
        !fs::read_to_string(rust.join("deps").join(&copy).join("src/geo.rs"))
            .unwrap()
            .contains("pub n: u32"),
        "the copy is `shared` as it was"
    );
}

const LINKED: &str =
    "[[generate.target]]\nlanguage = \"rust\"\nmode = \"lib\"\ndependencies = \"link\"\n";

/// The chain, with `app` and `shared` each generating a linked crate of
/// their own (cli#189).
fn app_and_shared_linking(root: &std::path::Path) -> std::path::PathBuf {
    let app = app_with_a_chain_of_dependencies(root);
    fs::write(app.join("comline.toml"), LINKED).unwrap();
    fs::write(root.join("shared/comline.toml"), LINKED).unwrap();
    app
}

fn generate_rust(dir: &std::path::Path) -> assert_cmd::assert::Assert {
    comline_cmd()
        .current_dir(dir)
        .args(["generation", "--target", "rust"])
        .assert()
}

/// A path dependency generating a crate of its own is linked to that crate,
/// not copied under `deps/`, once it's been generated.
#[test]
fn a_path_dependency_links_to_its_own_crate() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_and_shared_linking(temp.path());
    let shared = temp.path().join("shared");

    generate_rust(&shared).success();
    generate_rust(&app).success();

    let rust = app.join("generated/rust");
    let cargo = fs::read_to_string(rust.join("Cargo.toml")).unwrap();
    assert!(
        cargo.contains("shared = { path = \"../../../shared/generated/rust\" }"),
        "{cargo}"
    );
    assert!(!rust.join("deps/shared").exists(), "no copy of `shared`");
}

/// A file configuring a dependency, named in `comline.toml`
/// (`dependency.<name>.config`) or with `--dependency-config`, is how it's
/// generated and what's linked of it.
#[test]
fn a_dependency_is_linked_as_the_file_named_for_it_configures_it() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_and_shared_linking(temp.path());
    let shared = temp.path().join("shared");
    fs::write(
        shared.join("comline.async.toml"),
        format!("{LINKED}out = \"generated/async\"\npackage_name = \"shared-async\"\n"),
    )
    .unwrap();
    comline_cmd()
        .current_dir(&shared)
        .args([
            "generation",
            "--config",
            "comline.async.toml",
            "--target",
            "rust",
        ])
        .assert()
        .success();

    let app_toml = fs::read_to_string(app.join("comline.toml")).unwrap();
    fs::write(
        app.join("comline.toml"),
        format!(
            "{app_toml}\n[generate.target.dependency.shared]\nconfig = \"../shared/comline.async.toml\"\n"
        ),
    )
    .unwrap();
    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust"])
        .assert()
        .success();
    let cargo = fs::read_to_string(app.join("generated/rust/Cargo.toml")).unwrap();
    assert!(
        cargo.contains(
            "shared = { package = \"shared-async\", path = \"../../../shared/generated/async/rust\" }"
        ),
        "{cargo}"
    );

    // The same, for one run, from the current directory
    fs::write(app.join("comline.toml"), &app_toml).unwrap();
    fs::remove_dir_all(app.join("generated")).unwrap();
    comline_cmd()
        .current_dir(&app)
        .args([
            "generation",
            "--target",
            "rust",
            "--dependency-config",
            "shared=../shared/comline.async.toml",
        ])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(app.join("generated/rust/Cargo.toml")).unwrap(),
        cargo
    );

    comline_cmd()
        .current_dir(&app)
        .args([
            "generation",
            "--target",
            "rust",
            "--dependency-config",
            "nope=../shared/comline.async.toml",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "a configuration is named for `nope`",
        ));
    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--dependency-config", "shared"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("isn't `<dependency>=<file.toml>`"));
}

/// Not generated yet, or edited since, the dependency's crate is refused,
/// saying where to generate it, and nothing is written.
#[test]
fn a_path_dependencys_crate_not_generated_or_edited_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_and_shared_linking(temp.path());
    let shared = temp.path().join("shared");

    generate_rust(&app)
        .failure()
        .stderr(predicate::str::contains("dependency `shared`"))
        .stderr(predicate::str::contains("hasn't been generated"))
        .stderr(predicate::str::contains("--generate-deps"));
    assert!(!app.join("generated").exists(), "nothing is written");

    generate_rust(&shared).success();
    let geo = shared.join("generated/rust/src/geo.rs");
    fs::write(&geo, "// edited\n").unwrap();
    generate_rust(&app)
        .failure()
        .stderr(predicate::str::contains("changed since it was generated"))
        .stderr(predicate::str::contains("geo.rs"));
    assert!(!app.join("generated").exists(), "nothing is written");
}

/// `--generate-deps` generates the dependency's crate again, in place, with
/// the package's.
#[test]
fn generate_deps_generates_a_path_dependencys_crate_again() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_and_shared_linking(temp.path());
    let geo = temp.path().join("shared/generated/rust/src/geo.rs");

    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust", "--generate-deps"])
        .assert()
        .success();
    assert!(fs::read_to_string(&geo)
        .unwrap()
        .contains("pub struct Point"));

    fs::write(&geo, "// edited\n").unwrap();
    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust", "--generate-deps"])
        .assert()
        .success();
    assert!(fs::read_to_string(&geo)
        .unwrap()
        .contains("pub struct Point"));
    generate_rust(&app).success();
}

/// A copy under `deps/` an earlier run left, once the dependency links to
/// its own crate, is removed (only listed on a dry run) when it's unedited.
#[test]
fn a_copy_an_earlier_run_left_is_removed() {
    let temp = tempfile::tempdir().unwrap();
    let app = app_with_a_chain_of_dependencies(temp.path());
    fs::write(app.join("comline.toml"), LINKED).unwrap();
    let copy = app.join("generated/rust/deps/shared");

    generate_rust(&app).success();
    assert!(copy.join("src/geo.rs").exists());

    let shared = temp.path().join("shared");
    fs::write(shared.join("comline.toml"), LINKED).unwrap();
    generate_rust(&shared).success();

    comline_cmd()
        .current_dir(&app)
        .args(["generation", "--target", "rust", "--dry-run"])
        .assert()
        .success()
        .stderr(predicate::str::contains("would remove"));
    assert!(copy.exists(), "a dry run removes nothing");

    generate_rust(&app).success();
    assert!(!copy.exists(), "the copy is removed");
}
