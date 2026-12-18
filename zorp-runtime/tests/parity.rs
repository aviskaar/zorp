//! The Rust runtime must give the same token ids as the Python tokenizer, and (given a built
//! package) logits within fp16 noise of ONNX Runtime in Python.
//!
//! The ids test always runs. The logits test needs the 85 MB package, which is not in git:
//!   ZORP_TEST_PACKAGE=/path/to/signed-or-unsigned/package cargo test -p zorp-runtime

use serde_json::Value;
use std::path::PathBuf;
use zorp_model_pkg::manifest::Framing;
use zorp_runtime::{Classifier, Encoder};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn expected() -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixtures().join("expected.json")).unwrap())
        .unwrap()
}

#[test]
fn token_ids_match_python_exactly() {
    let e = expected();
    let tok = tokenizers::Tokenizer::from_file(fixtures().join("scamlens-tokenizer.json")).unwrap();
    let framing = Framing {
        prefix: Some("<|endoftext|>".into()),
        suffix: Some("<|endoftext|>".into()),
    };
    let enc = Encoder::new(tok, &framing, e["context"].as_u64().unwrap() as usize).unwrap();
    let (texts, ids) = (e["texts"].as_array().unwrap(), e["ids"].as_array().unwrap());
    assert!(texts.len() >= 30);
    for (t, want) in texts.iter().zip(ids) {
        let want: Vec<i64> = want
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        let text = t.as_str().unwrap();
        assert_eq!(enc.encode(text).unwrap(), want, "ids differ for {text:?}");
    }
}

#[test]
fn logits_match_onnx_runtime_in_python() {
    let Ok(dir) = std::env::var("ZORP_TEST_PACKAGE") else {
        eprintln!("skipped: set ZORP_TEST_PACKAGE to a built package directory");
        return;
    };
    let e = expected();
    let mut c = Classifier::load(&PathBuf::from(dir)).unwrap();
    let (texts, want) = (
        e["texts"].as_array().unwrap(),
        e["logits"].as_array().unwrap(),
    );
    let mut worst = 0f32;
    for (t, w) in texts.iter().zip(want) {
        let text = t.as_str().unwrap();
        let got = c.logits(text).unwrap();
        let w: Vec<f32> = w
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() as f32)
            .collect();
        for (a, b) in got.iter().zip(&w) {
            worst = worst.max((a - b).abs());
        }
    }
    eprintln!("worst logit difference vs python ORT: {worst}");
    assert!(worst < 1e-2, "logits drifted: {worst}");
}

#[test]
fn classify_orders_labels_and_sums_to_one() {
    let Ok(dir) = std::env::var("ZORP_TEST_PACKAGE") else {
        return;
    };
    let mut c = Classifier::load(&PathBuf::from(dir)).unwrap();
    let scam = c
        .classify("Your KYC is pending, click http://bit.ly/x to avoid account block")
        .unwrap();
    let safe = c.classify("Hi, dinner at 8 tonight?").unwrap();
    let p = |v: &[(String, f32)], l: &str| v.iter().find(|(k, _)| k == l).unwrap().1;
    assert!((scam.iter().map(|x| x.1).sum::<f32>() - 1.0).abs() < 1e-5);
    assert!(
        p(&scam, "scam") > 0.9 && p(&safe, "safe") > 0.9,
        "{scam:?} {safe:?}"
    );
}
