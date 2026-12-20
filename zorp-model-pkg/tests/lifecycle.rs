//! Every guarantee in ADR 0155's trust and install rules, each with a case that tries to break it.

use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use zorp_model_pkg::store::{Outcome, Store, Trust};
use zorp_model_pkg::trust::{self, KeyCert};
use zorp_model_pkg::Kind;

const NOW: u64 = 1_000;
const FIXTURE: &str =
    include_str!("../../spec/manifest/v1/fixtures/valid/scamlens-classifier.json");

struct Keys {
    root: SigningKey,
    release: SigningKey,
    cert: KeyCert,
}

fn keys() -> Keys {
    let root = trust::new_key().0;
    let release = trust::new_key().0;
    let cert = trust::issue_cert(&root, "rel-1", &release.verifying_key(), 5_000).unwrap();
    Keys {
        root,
        release,
        cert,
    }
}

fn sha(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}

/// A signed package directory for `version`, with `min_api` as its runtime requirement.
fn package(parent: &Path, k: &Keys, version: &str, min_api: u32) -> PathBuf {
    package_as(parent, k, ID, version, min_api)
}

fn package_as(parent: &Path, k: &Keys, id: &str, version: &str, min_api: u32) -> PathBuf {
    let dir = parent.join(format!("pkg-{id}-{version}-{min_api}"));
    fs::create_dir_all(&dir).unwrap();
    let (model, tok) = (
        format!("model bytes {version}").into_bytes(),
        b"{\"tok\":1}".to_vec(),
    );
    fs::write(dir.join("model.onnx"), &model).unwrap();
    fs::write(dir.join("tokenizer.json"), &tok).unwrap();
    let mut m: Value = serde_json::from_str(FIXTURE).unwrap();
    m["id"] = json!(id);
    m["version"] = json!(version);
    m["runtime"]["min_api_version"] = json!(min_api);
    m["model"]["artifact"]["sha256"] = json!(sha(&model));
    m["model"]["artifact"]["size_bytes"] = json!(model.len());
    m["tokenizer"]["artifact"]["sha256"] = json!(sha(&tok));
    m["tokenizer"]["artifact"]["size_bytes"] = json!(tok.len());
    trust::sign_doc(trust::MANIFEST_DOMAIN, &k.release, "rel-1", &mut m).unwrap();
    fs::write(dir.join("manifest.json"), m.to_string()).unwrap();
    dir
}

fn revocations(k: &Keys, issued_at: u64, items: &[(&str, &str)]) -> Value {
    let mut d = json!({"issued_at": issued_at,
        "revoked": items.iter().map(|(i, v)| json!({"id": i, "version": v})).collect::<Vec<_>>()});
    trust::sign_doc(trust::REVOCATIONS_DOMAIN, &k.release, "rel-1", &mut d).unwrap();
    d
}

fn setup() -> (tempfile::TempDir, Keys, Store) {
    let t = tempfile::tempdir().unwrap();
    let store = Store::new(t.path().join("store"));
    (t, keys(), store)
}

fn trust_of(k: &Keys) -> Trust<'_> {
    // The root is pinned in the app, so the verifying key is built once from the root key.
    Trust {
        roots: Box::leak(Box::new([k.root.verifying_key()])),
        cert: &k.cert,
    }
}

fn kind<T>(r: zorp_model_pkg::Result<T>) -> Kind {
    r.err().expect("expected an error").kind
}

const ID: &str = "scamlens-system-one";

#[test]
fn installs_a_signed_package() {
    let (t, k, s) = setup();
    let v = s
        .install(&package(t.path(), &k, "1.0.0", 1), &trust_of(&k), NOW)
        .unwrap();
    assert_eq!(v, "1.0.0");
    assert_eq!(s.active(ID).as_deref(), Some("1.0.0"));
    assert!(s.active_dir(ID).unwrap().join("model.onnx").exists());
}

#[test]
fn a_flipped_model_byte_is_refused() {
    let (t, k, s) = setup();
    let p = package(t.path(), &k, "1.0.0", 1);
    let mut b = fs::read(p.join("model.onnx")).unwrap();
    b[0] ^= 1;
    fs::write(p.join("model.onnx"), b).unwrap();
    assert_eq!(kind(s.install(&p, &trust_of(&k), NOW)), Kind::Hash);
    assert_eq!(s.active(ID), None);
}

#[test]
fn an_edited_manifest_breaks_the_signature() {
    let (t, k, s) = setup();
    let p = package(t.path(), &k, "1.0.0", 1);
    let mut m: Value =
        serde_json::from_str(&fs::read_to_string(p.join("manifest.json")).unwrap()).unwrap();
    m["budgets"]["memory_mb"] = json!(1);
    fs::write(p.join("manifest.json"), m.to_string()).unwrap();
    assert_eq!(kind(s.install(&p, &trust_of(&k), NOW)), Kind::Signature);
}

#[test]
fn a_release_key_the_root_never_certified_is_refused() {
    let (t, k, s) = setup();
    let p = package(t.path(), &k, "1.0.0", 1);
    let (a, b) = (keys(), keys());
    let forged = Trust {
        roots: &[a.root.verifying_key(), b.root.verifying_key()],
        cert: &k.cert,
    };
    assert_eq!(kind(s.install(&p, &forged, NOW)), Kind::Signature);
    let none = Trust {
        roots: &[],
        cert: &k.cert,
    };
    assert_eq!(kind(s.install(&p, &none, NOW)), Kind::Signature);
}

#[test]
fn a_release_key_certified_by_the_second_pinned_root_is_accepted() {
    let (t, k, s) = setup();
    let p = package(t.path(), &k, "1.0.0", 1);
    let first = keys(); // the other hardware root, which did not sign this certificate
    let both = Trust {
        roots: &[first.root.verifying_key(), k.root.verifying_key()],
        cert: &k.cert,
    };
    assert_eq!(s.install(&p, &both, NOW).unwrap(), "1.0.0");
}

#[test]
fn a_manifest_signed_by_an_uncertified_key_is_refused() {
    let (t, k, s) = setup();
    let mut stranger = keys();
    stranger.cert = k.cert.clone(); // right certificate, wrong signer
    let p = package(t.path(), &stranger, "1.0.0", 1);
    assert_eq!(kind(s.install(&p, &trust_of(&k), NOW)), Kind::Signature);
}

#[test]
fn an_expired_release_key_is_refused() {
    let (t, k, s) = setup();
    let p = package(t.path(), &k, "1.0.0", 1);
    assert_eq!(kind(s.install(&p, &trust_of(&k), 5_001)), Kind::Expired);
}

#[test]
fn a_package_needing_a_newer_runtime_is_refused_at_install() {
    let (t, k, s) = setup();
    assert_eq!(
        kind(s.install(&package(t.path(), &k, "1.0.0", 2), &trust_of(&k), NOW)),
        Kind::Compat
    );
}

#[test]
fn same_or_older_versions_are_refused() {
    let (t, k, s) = setup();
    let tr = trust_of(&k);
    s.install(&package(t.path(), &k, "1.2.0", 1), &tr, NOW)
        .unwrap();
    assert_eq!(
        kind(s.install(&package(t.path(), &k, "1.2.0", 1), &tr, NOW)),
        Kind::Downgrade
    );
    assert_eq!(
        kind(s.install(&package(t.path(), &k, "1.1.9", 1), &tr, NOW)),
        Kind::Downgrade
    );
    assert_eq!(s.active(ID).as_deref(), Some("1.2.0"));
}

#[test]
fn upgrade_then_rollback_once() {
    let (t, k, s) = setup();
    let tr = trust_of(&k);
    assert_eq!(kind(s.rollback(ID)), Kind::NoPrevious);
    s.install(&package(t.path(), &k, "1.0.0", 1), &tr, NOW)
        .unwrap();
    assert_eq!(kind(s.rollback(ID)), Kind::NoPrevious);
    s.install(&package(t.path(), &k, "1.1.0", 1), &tr, NOW)
        .unwrap();
    assert_eq!(s.rollback(ID).unwrap(), "1.0.0");
    assert_eq!(s.active(ID).as_deref(), Some("1.0.0"));
    assert_eq!(kind(s.rollback(ID)), Kind::NoPrevious);
}

#[test]
fn a_failed_upgrade_leaves_the_active_version_alone() {
    let (t, k, s) = setup();
    let tr = trust_of(&k);
    s.install(&package(t.path(), &k, "1.0.0", 1), &tr, NOW)
        .unwrap();
    let bad = package(t.path(), &k, "1.1.0", 1);
    fs::write(bad.join("tokenizer.json"), b"tampered").unwrap();
    assert_eq!(kind(s.install(&bad, &tr, NOW)), Kind::Hash);
    assert_eq!(s.active(ID).as_deref(), Some("1.0.0"));
}

#[test]
fn revoking_the_active_version_rolls_back() {
    let (t, k, s) = setup();
    let tr = trust_of(&k);
    s.install(&package(t.path(), &k, "1.0.0", 1), &tr, NOW)
        .unwrap();
    s.install(&package(t.path(), &k, "1.1.0", 1), &tr, NOW)
        .unwrap();
    let out = s
        .apply_revocations(&revocations(&k, 10, &[(ID, "1.1.0")]), &tr, NOW)
        .unwrap();
    assert_eq!(
        out,
        vec![(ID.to_string(), Outcome::RolledBack { to: "1.0.0".into() })]
    );
    assert_eq!(s.active(ID).as_deref(), Some("1.0.0"));
}

#[test]
fn revoking_the_only_version_disables_the_capability() {
    let (t, k, s) = setup();
    let tr = trust_of(&k);
    s.install(&package(t.path(), &k, "1.0.0", 1), &tr, NOW)
        .unwrap();
    let out = s
        .apply_revocations(&revocations(&k, 10, &[(ID, "1.0.0")]), &tr, NOW)
        .unwrap();
    assert_eq!(out[0].1, Outcome::Disabled);
    assert_eq!(s.active(ID), None);
}

#[test]
fn models_lists_every_id_and_keeps_a_disabled_one() {
    let (t, k, s) = setup();
    let tr = trust_of(&k);
    assert!(s.models().is_empty());
    // A refused install leaves nothing that could be listed under a name nobody signed.
    let bad = package(t.path(), &k, "0.9.0", 1);
    fs::write(bad.join("model.onnx"), b"tampered").unwrap();
    assert!(s.install(&bad, &tr, NOW).is_err());
    assert!(s.models().is_empty());
    s.install(&package(t.path(), &k, "1.0.0", 1), &tr, NOW)
        .unwrap();
    s.install(&package_as(t.path(), &k, "doclens", "2.0.0", 1), &tr, NOW)
        .unwrap();
    let got: Vec<_> = s
        .models()
        .into_iter()
        .map(|(i, v, m)| (i, v, m.version))
        .collect();
    assert_eq!(
        got,
        vec![
            ("doclens".into(), Some("2.0.0".into()), "2.0.0".into()),
            (ID.into(), Some("1.0.0".into()), "1.0.0".into()),
        ]
    );
    s.apply_revocations(&revocations(&k, 10, &[(ID, "1.0.0")]), &tr, NOW)
        .unwrap();
    let m = s.models();
    assert_eq!((m[1].0.as_str(), m[1].1.as_deref()), (ID, None));
    assert_eq!(m[1].2.capability.name, "Scam detection");
}

#[test]
fn a_revoked_version_cannot_be_installed_and_an_old_list_cannot_undo_it() {
    let (t, k, s) = setup();
    let tr = trust_of(&k);
    s.apply_revocations(&revocations(&k, 10, &[(ID, "1.0.0")]), &tr, NOW)
        .unwrap();
    assert_eq!(
        kind(s.install(&package(t.path(), &k, "1.0.0", 1), &tr, NOW)),
        Kind::Revoked
    );
    // replaying an older, emptier list must not lift the revocation
    assert_eq!(
        kind(s.apply_revocations(&revocations(&k, 5, &[]), &tr, NOW)),
        Kind::Downgrade
    );
    assert_eq!(
        kind(s.install(&package(t.path(), &k, "1.0.0", 1), &tr, NOW)),
        Kind::Revoked
    );
}

#[test]
fn signatures_are_not_interchangeable_between_document_kinds() {
    let k = keys();
    let mut d = json!({"issued_at": 1, "revoked": []});
    trust::sign_doc(trust::MANIFEST_DOMAIN, &k.release, "rel-1", &mut d).unwrap();
    let vk = k.release.verifying_key();
    assert!(trust::verify_doc(trust::MANIFEST_DOMAIN, &vk, "rel-1", &d).is_ok());
    assert_eq!(
        kind(trust::verify_doc(
            trust::REVOCATIONS_DOMAIN,
            &vk,
            "rel-1",
            &d
        )),
        Kind::Signature
    );
}

#[test]
fn an_unsafe_id_never_reaches_the_filesystem() {
    let (_t, _k, s) = setup();
    assert_eq!(kind(s.rollback("../../etc")), Kind::Malformed);
    assert_eq!(s.active("../x"), None);
}

#[test]
fn an_external_signature_is_attached_only_if_it_verifies() {
    // Stands in for a hardware token: the private key signs the to-be-signed bytes elsewhere.
    use ed25519_dalek::Signer;
    let (t, k, store) = setup();
    let rel = k.release.verifying_key();

    let tbs = trust::cert_tbs("rel-1", &rel, 5_000).unwrap();
    let sig = k.root.sign(&tbs).to_bytes();
    let root_vk = k.root.verifying_key();
    let cert = trust::attach_cert_sig(&root_vk, "rel-1", &rel, 5_000, &sig).unwrap();
    assert_eq!(
        cert.sig, k.cert.sig,
        "same bytes as an in-process signature"
    );
    let wrong = k.release.sign(&tbs).to_bytes();
    assert_eq!(
        kind(trust::attach_cert_sig(
            &root_vk, "rel-1", &rel, 5_000, &wrong
        )),
        Kind::Signature
    );
    assert_eq!(
        kind(trust::attach_cert_sig(&root_vk, "rel-1", &rel, 5_001, &sig)),
        Kind::Signature
    );
    assert_eq!(
        kind(trust::attach_cert_sig(
            &root_vk,
            "rel-1",
            &rel,
            5_000,
            &sig[..63]
        )),
        Kind::Malformed
    );

    let mut doc = json!({"issued_at": 1, "revoked": []});
    let tbs = trust::doc_tbs(trust::REVOCATIONS_DOMAIN, &doc).unwrap();
    let before = doc.clone();
    let bad = k.root.sign(&tbs).to_bytes();
    assert_eq!(
        kind(trust::attach_doc_sig(
            trust::REVOCATIONS_DOMAIN,
            &rel,
            "rel-1",
            &mut doc,
            &bad
        )),
        Kind::Signature
    );
    assert_eq!(doc, before, "a refused signature leaves the document alone");
    let good = k.release.sign(&tbs).to_bytes();
    trust::attach_doc_sig(trust::REVOCATIONS_DOMAIN, &rel, "rel-1", &mut doc, &good).unwrap();
    trust::verify_doc(trust::REVOCATIONS_DOMAIN, &rel, "rel-1", &doc).unwrap();

    // A token-signed cert is accepted by install like any other.
    let k2 = Keys { cert, ..k };
    let dir = package(t.path(), &k2, "1.0.0", 1);
    store.install(&dir, &trust_of(&k2), NOW).unwrap();
}
