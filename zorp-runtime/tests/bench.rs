//! Tier 1 latency and memory benchmark against the manifest budgets. Off unless asked for, and
//! only meaningful in a release build on a real phone (scripts/android-device-tests.sh --bench):
//!   ZORP_BENCH=1 ZORP_TEST_PACKAGE=/path/to/package cargo test --release -p zorp-runtime --test bench
//! It runs alone in its own binary so peak RSS is this classifier's, not other tests'.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Instant;
use zorp_runtime::Classifier;

#[test]
fn latency_and_memory_within_manifest_budgets() {
    let (Some(_), Ok(dir)) = (
        std::env::var_os("ZORP_BENCH"),
        std::env::var("ZORP_TEST_PACKAGE"),
    ) else {
        eprintln!("skipped: set ZORP_BENCH=1 and ZORP_TEST_PACKAGE");
        return;
    };
    let fixtures = std::env::var("ZORP_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"));
    let golden: Value =
        serde_json::from_str(&std::fs::read_to_string(fixtures.join("golden_v1.json")).unwrap())
            .unwrap();
    let msgs: Vec<&str> = golden["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{dir}/manifest.json")).unwrap())
            .unwrap();
    let budget_ms = manifest["budgets"]["latency_ms_p95"].as_f64().unwrap();
    let budget_mb = manifest["budgets"]["memory_mb"].as_f64().unwrap();
    let rounds: usize = std::env::var("ZORP_BENCH_ROUNDS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(10);

    let t = Instant::now();
    let mut c = Classifier::load(&PathBuf::from(&dir)).unwrap();
    let load_ms = t.elapsed().as_secs_f64() * 1e3;
    for m in &msgs {
        c.classify(m).unwrap(); // warm up
    }
    let mut ms = vec![];
    for _ in 0..rounds {
        for m in &msgs {
            let t = Instant::now();
            c.classify(m).unwrap();
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
    }
    ms.sort_by(f64::total_cmp);
    let pct = |p: f64| ms[((ms.len() - 1) as f64 * p).round() as usize];
    let (p50, p95) = (pct(0.50), pct(0.95));

    // Peak RSS of the whole process. Linux and Android only; macOS has no /proc.
    let peak_mb = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        })
        .map(|kb| kb / 1024.0);
    if peak_mb.is_none() {
        eprintln!("note: no /proc/self/status here, memory not measured");
    }

    let env = |k: &str| std::env::var(k).ok();
    println!(
        "ZORP_BENCH {}",
        json!({
            "device_model": env("ZORP_DEVICE_MODEL"),
            "hardware": env("ZORP_DEVICE_HARDWARE"),
            "package": manifest["id"],
            "messages": msgs.len(),
            "samples": ms.len(),
            "load_ms": load_ms,
            "p50_ms": p50,
            "p95_ms": p95,
            "peak_rss_mb": peak_mb,
            "budget_latency_ms_p95": budget_ms,
            "budget_memory_mb": budget_mb,
        })
    );
    assert!(
        p95 <= budget_ms,
        "p95 {p95:.2} ms over budget {budget_ms} ms"
    );
    if let Some(mb) = peak_mb {
        assert!(
            mb <= budget_mb,
            "peak RSS {mb:.1} MB over budget {budget_mb} MB"
        );
    }
}
