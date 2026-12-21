//! The Rust parser and the JSON Schema must agree on spec/manifest/v1/fixtures.

use std::fs;
use zorp_model_pkg::manifest::Manifest;

fn run(kind: &str, want_ok: bool) {
    let dir = format!(
        "{}/../spec/manifest/v1/fixtures/{kind}",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut n = 0;
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        let v = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(Manifest::from_value(&v).is_ok(), want_ok, "{}", p.display());
        n += 1;
    }
    assert!(n > 0, "no {kind} fixtures");
}

#[test]
fn valid_fixtures_parse() {
    run("valid", true);
}

#[test]
fn invalid_fixtures_are_rejected() {
    run("invalid", false);
}
