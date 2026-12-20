//! The calls the apps make, in the order the apps make them.
//!
//! Error paths always run. The full flow needs the 85 MB package, which is not in git:
//!   ZORP_TEST_PACKAGE=/path/to/package cargo test -p zorp-core

use serde_json::json;
use std::fs;
use std::path::Path;
use zorp_core::{CoreError, ZorpCore};
use zorp_model_pkg::trust;

fn core(dir: &Path, root_pub: &str) -> std::sync::Arc<ZorpCore> {
    ZorpCore::new(
        dir.join("store").to_string_lossy().into(),
        vec![root_pub.into()],
    )
    .unwrap()
}

#[test]
fn a_bad_root_key_or_certificate_is_a_clean_error() {
    let t = tempfile::tempdir().unwrap();
    assert!(matches!(
        ZorpCore::new("x".into(), vec!["not-a-key".into()]),
        Err(CoreError::Failed(_))
    ));
    assert!(matches!(
        ZorpCore::new("x".into(), vec![]),
        Err(CoreError::Refused(_))
    ));
    let (sk, _) = trust::new_key();
    let c = core(t.path(), &trust::public_b64(&sk.verifying_key()));
    assert!(matches!(
        c.install("nowhere".into(), "{not json".into()),
        Err(CoreError::Failed(_))
    ));
    assert!(matches!(
        c.classify("scamlens-system-one".into(), "hi".into()),
        Err(CoreError::Refused(_))
    ));
    assert!(matches!(
        c.rollback("scamlens-system-one".into()),
        Err(CoreError::Refused(_))
    ));
    assert_eq!(c.active_version("scamlens-system-one".into()), None);
    assert!(c.installed().is_empty());
}

#[test]
fn install_classify_then_revoke_disables() {
    let Ok(pkg) = std::env::var("ZORP_TEST_PACKAGE") else {
        eprintln!("skipped: set ZORP_TEST_PACKAGE to a built package directory");
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let (root, _) = trust::new_key();
    let (release, _) = trust::new_key();
    let cert = trust::issue_cert(&root, "rel-1", &release.verifying_key(), u64::MAX / 2).unwrap();
    let cert_json = serde_json::to_string(&cert).unwrap();

    // Re-sign a copy of the package with this test's own keys.
    let staged = t.path().join("staged");
    fs::create_dir_all(&staged).unwrap();
    for f in ["model.onnx", "tokenizer.json", "manifest.json"] {
        fs::copy(Path::new(&pkg).join(f), staged.join(f)).unwrap();
    }
    let mut m: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(staged.join("manifest.json")).unwrap()).unwrap();
    trust::sign_doc(trust::MANIFEST_DOMAIN, &release, "rel-1", &mut m).unwrap();
    fs::write(staged.join("manifest.json"), m.to_string()).unwrap();

    let c = core(t.path(), &trust::public_b64(&root.verifying_key()));
    assert_eq!(
        c.install(staged.to_string_lossy().into(), cert_json.clone())
            .unwrap(),
        "1.0.0"
    );
    assert_eq!(
        c.active_version("scamlens-system-one".into()).as_deref(),
        Some("1.0.0")
    );
    let m = &c.installed()[0];
    assert_eq!(
        (m.name.as_str(), m.input_type.as_str(), m.renderer.as_str()),
        ("Scam detection", "text", "label_score")
    );
    assert_eq!(m.labels, ["safe", "scam"]);

    let p = |text: &str, label: &str| {
        c.classify("scamlens-system-one".into(), text.into())
            .unwrap()
            .into_iter()
            .find(|s| s.label == label)
            .unwrap()
            .probability
    };
    assert!(
        p(
            "Your KYC is pending, click http://bit.ly/x to avoid account block",
            "scam"
        ) > 0.9
    );
    assert!(p("Hi, dinner at 8 tonight?", "safe") > 0.9);

    let mut list =
        json!({"issued_at": 10, "revoked": [{"id": "scamlens-system-one", "version": "1.0.0"}]});
    trust::sign_doc(trust::REVOCATIONS_DOMAIN, &release, "rel-1", &mut list).unwrap();
    let out = c.apply_revocations(list.to_string(), cert_json).unwrap();
    assert_eq!(out, vec!["scamlens-system-one: disabled"]);
    assert!(matches!(
        c.classify("scamlens-system-one".into(), "hi".into()),
        Err(CoreError::Refused(_))
    ));
}
