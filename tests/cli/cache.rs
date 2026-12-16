//! `comline cache`: the shared cache git dependencies are fetched into
//! (core#346).

use std::fs;

use predicates::prelude::*;

use crate::util::*;

#[test]
fn dir_prints_the_cache_and_clean_empties_it() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");

    comline_cmd()
        .env("COMLINE_CACHE", &cache)
        .args(["cache", "dir"])
        .assert()
        .success()
        .stdout(format!("{}\n", cache.display()));

    comline_cmd()
        .env("COMLINE_CACHE", &cache)
        .args(["cache", "clean"])
        .assert()
        .success()
        .stderr(predicate::str::contains("The cache is empty"));

    let checkout = cache.join("git/checkouts/x/config.idp");
    fs::create_dir_all(checkout.parent().unwrap()).unwrap();
    fs::write(&checkout, "").unwrap();
    fs::write(cache.join("kept"), "").unwrap();
    comline_cmd()
        .env("COMLINE_CACHE", &cache)
        .args(["cache", "clean"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Removed"));
    assert!(!cache.join("git").exists());
    assert!(cache.join("kept").exists(), "only what comline keeps there");
}
