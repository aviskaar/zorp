//! The Rust runtime must give the same token ids as the Python tokenizer, and (given a built
//! package) logits within fp16 noise of ONNX Runtime in Python.
//!
//! The ids test always runs. The logits test needs the 85 MB package, which is not in git:
//!   ZORP_TEST_PACKAGE=/path/to/signed-or-unsigned/package cargo test -p zorp-runtime

use serde_json::Value;
use std::path::PathBuf;
use zorp_model_pkg::manifest::Framing;
use zorp_runtime::{Classifier, Encoder};

/// `ZORP_FIXTURES` overrides the source-tree path, for running the test binary on a device.
fn fixtures() -> PathBuf {
    std::env::var("ZORP_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"))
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

/// Compares what a user sees (probability and verdict) with a loose logit backstop. fp16 kernels
/// differ by CPU: the Mac host agrees with PyTorch fp32 to 0.003 logits, an Android arm64
/// emulator to 0.05. Neither flips a verdict or moves a probability by more than 0.005.
#[test]
fn outputs_match_onnx_runtime_in_python() {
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
    let p_scam = |z: &[f32]| 1.0 / (1.0 + (z[0] - z[1]).exp());
    let (mut worst_logit, mut worst_p, mut flips) = (0f32, 0f32, 0);
    let mut all = vec![];
    for (t, w) in texts.iter().zip(want) {
        let got = c.logits(t.as_str().unwrap()).unwrap();
        let w: Vec<f32> = w
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() as f32)
            .collect();
        for (a, b) in got.iter().zip(&w) {
            worst_logit = worst_logit.max((a - b).abs());
        }
        worst_p = worst_p.max((p_scam(&got) - p_scam(&w)).abs());
        flips += ((p_scam(&got) > 0.5) != (p_scam(&w) > 0.5)) as usize;
        all.push(got);
    }
    eprintln!(
        "vs python ORT: worst logit {worst_logit}, worst p_scam {worst_p}, verdict flips {flips}"
    );
    if let Ok(out) = std::env::var("ZORP_LOGITS_OUT") {
        // Lets a device run be compared against the PyTorch reference offline.
        std::fs::write(out, serde_json::to_string(&all).unwrap()).unwrap();
    }
    assert_eq!(flips, 0, "a verdict flipped");
    assert!(worst_p < 0.01, "probability drifted: {worst_p}");
    assert!(worst_logit < 0.1, "logits drifted: {worst_logit}");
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
