//! Publish, poll, upgrade, tamper and revoke against a static registry on loopback.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use zorp_core::registry::{get_with_urls, poll_with_urls};
use zorp_core::{CoreError, ZorpCore};
use zorp_model_pkg::trust::{self, KeyCert};

const FIXTURE: &str =
    include_str!("../../spec/manifest/v1/fixtures/valid/scamlens-classifier.json");
const ID: &str = "scamlens-system-one";

/// Serves a directory over http on 127.0.0.1 until the process ends, counting requests under
/// `files/` (the artifacts).
fn serve(dir: PathBuf, artifact_gets: Arc<AtomicUsize>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = req
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .trim_start_matches('/')
                .to_string();
            if path.starts_with("files/") {
                artifact_gets.fetch_add(1, Ordering::SeqCst);
            }
            let body = std::fs::read(dir.join(&path))
                .ok()
                .filter(|_| !path.contains(".."));
            let head = match &body {
                Some(b) => format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    b.len()
                ),
                None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string(),
            };
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&body.unwrap_or_default());
        }
    });
    format!("http://{addr}")
}

struct World {
    _t: tempfile::TempDir,
    reg: PathBuf,
    base: String,
    root_pub: String,
    release: ed25519_dalek::SigningKey,
    cert_json: String,
    work: PathBuf,
    store_dir: PathBuf,
    artifact_gets: Arc<AtomicUsize>,
}

fn world() -> World {
    let t = tempfile::tempdir().unwrap();
    let reg = t.path().join("reg");
    std::fs::create_dir_all(reg.join("v1")).unwrap();
    let (root, _) = trust::new_key();
    let (release, _) = trust::new_key();
    let cert: KeyCert =
        trust::issue_cert(&root, "rel-1", &release.verifying_key(), u64::MAX / 2).unwrap();
    let cert_json = serde_json::to_string(&cert).unwrap();
    std::fs::write(reg.join("v1/release-cert.json"), &cert_json).unwrap();
    let artifact_gets = Arc::new(AtomicUsize::new(0));
    let base = serve(reg.clone(), artifact_gets.clone());
    World {
        artifact_gets,
        work: t.path().join("work"),
        store_dir: t.path().join("store"),
        root_pub: trust::public_b64(&root.verifying_key()),
        _t: t,
        reg,
        base,
        release,
        cert_json,
    }
}

fn sha(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}

impl World {
    fn core(&self) -> Arc<ZorpCore> {
        self.core_pinning(vec![self.root_pub.clone()])
    }

    fn core_pinning(&self, roots: Vec<String>) -> Arc<ZorpCore> {
        ZorpCore::new(self.store_dir.to_string_lossy().into(), roots).unwrap()
    }

    fn revoke(&self, version: &str) {
        let mut list = json!({"issued_at": 10, "revoked": [{"id": ID, "version": version}]});
        trust::sign_doc(trust::REVOCATIONS_DOMAIN, &self.release, "rel-1", &mut list).unwrap();
        std::fs::write(self.reg.join("v1/revocations.json"), list.to_string()).unwrap();
    }

    /// Publish `version`: files, signed manifest, and an index naming only this version.
    fn publish(&self, version: &str) {
        let (model, tok) = (
            format!("model {version}").into_bytes(),
            b"{\"t\":1}".to_vec(),
        );
        let dir = self.reg.join(format!("files/{version}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.onnx"), &model).unwrap();
        std::fs::write(dir.join("tokenizer.json"), &tok).unwrap();
        let mut m: Value = serde_json::from_str(FIXTURE).unwrap();
        m["version"] = json!(version);
        m["model"]["artifact"]["sha256"] = json!(sha(&model));
        m["model"]["artifact"]["size_bytes"] = json!(model.len());
        m["tokenizer"]["artifact"]["sha256"] = json!(sha(&tok));
        m["tokenizer"]["artifact"]["size_bytes"] = json!(tok.len());
        trust::sign_doc(trust::MANIFEST_DOMAIN, &self.release, "rel-1", &mut m).unwrap();
        std::fs::create_dir_all(self.reg.join("manifests")).unwrap();
        std::fs::write(
            self.reg.join(format!("manifests/{version}.json")),
            m.to_string(),
        )
        .unwrap();
        let index = json!({"models": [{"id": ID, "version": version,
            "manifest_url": format!("{}/manifests/{version}.json", self.base)}]});
        std::fs::write(self.reg.join("v1/index.json"), index.to_string()).unwrap();
    }

    fn poll(&self, core: &ZorpCore) -> Vec<String> {
        self.poll_with(core, true)
    }

    /// A manifest may only name https urls, so artifacts are redirected to the loopback copy.
    fn urls(&self) -> impl Fn(&zorp_model_pkg::manifest::Artifact, &str) -> Vec<String> + '_ {
        let base = self.base.clone();
        move |a: &zorp_model_pkg::manifest::Artifact, file: &str| {
            let _ = a;
            let v = std::fs::read_dir(self.reg.join("files"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string());
            // newest published directory wins; the tests publish in increasing order
            let mut vs: Vec<String> = v.collect();
            vs.sort();
            vec![format!("{base}/files/{}/{file}", vs.last().unwrap())]
        }
    }

    fn poll_with(&self, core: &ZorpCore, allow_downloads: bool) -> Vec<String> {
        poll_with_urls(
            core,
            &self.base,
            Path::new(&self.work),
            &self.urls(),
            allow_downloads,
        )
        .unwrap()
    }

    /// The person pressed Get.
    fn get(&self, core: &ZorpCore) -> Result<String, CoreError> {
        get_with_urls(core, &self.base, Path::new(&self.work), ID, &self.urls())
    }
}

#[test]
fn a_poll_never_installs_a_new_model_and_get_does() {
    let w = world();
    w.publish("1.0.0");
    let c = w.core();
    assert!(w.poll(&c).is_empty());
    assert_eq!(c.active_version(ID.into()), None);
    assert_eq!(w.artifact_gets.load(Ordering::SeqCst), 0);

    let offered = c.available(w.base.clone()).unwrap();
    assert_eq!(offered.len(), 1);
    let o = &offered[0];
    assert_eq!(
        (o.id.as_str(), o.version.as_str(), o.name.as_str()),
        (ID, "1.0.0", "Scam detection")
    );
    assert_eq!(
        (o.input_type.as_str(), o.renderer.as_str()),
        ("text", "label_score")
    );
    assert_eq!(
        o.download_bytes,
        ("model 1.0.0".len() + "{\"t\":1}".len()) as u64
    );
    assert_eq!(
        w.artifact_gets.load(Ordering::SeqCst),
        0,
        "listing downloads nothing"
    );

    assert_eq!(w.get(&c).unwrap(), "1.0.0");
    assert!(c.available(w.base.clone()).unwrap().is_empty(), "held now");
    assert!(w.poll(&c).is_empty(), "nothing newer, nothing to do");
}

#[test]
fn a_manifest_whose_signature_fails_is_not_offered() {
    let w = world();
    w.publish("1.0.0");
    let path = w.reg.join("manifests/1.0.0.json");
    let mut m: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    m["capability"]["name"] = json!("Free money");
    std::fs::write(&path, m.to_string()).unwrap();
    assert!(w.core().available(w.base.clone()).unwrap().is_empty());
}

#[test]
fn get_names_an_id_the_registry_does_not_have() {
    let w = world();
    w.publish("1.0.0");
    let c = w.core();
    let r = get_with_urls(&c, &w.base, Path::new(&w.work), "nope", &w.urls());
    assert!(matches!(r, Err(CoreError::Refused(_))));
}

#[test]
fn a_newer_release_upgrades_and_keeps_the_old_one_for_rollback() {
    let w = world();
    let c = w.core();
    w.publish("1.0.0");
    w.get(&c).unwrap();
    w.publish("1.1.0");
    assert_eq!(w.poll(&c), vec![format!("{ID}: installed 1.1.0")]);
    assert_eq!(c.rollback(ID.into()).unwrap(), "1.0.0");
}

#[test]
fn bytes_that_do_not_match_the_manifest_are_refused_and_nothing_changes() {
    let w = world();
    let c = w.core();
    w.publish("1.0.0");
    w.get(&c).unwrap();
    w.publish("1.1.0");
    std::fs::write(
        w.reg.join("files/1.1.0/model.onnx"),
        b"model 1.1.0 but swapped",
    )
    .unwrap();
    let out = w.poll(&c);
    assert!(out[0].contains("not installed"), "{out:?}");
    assert_eq!(c.active_version(ID.into()).as_deref(), Some("1.0.0"));
}

#[test]
fn a_signed_revocation_rolls_back_and_the_bad_version_is_not_reinstalled() {
    let w = world();
    let c = w.core();
    w.publish("1.0.0");
    w.get(&c).unwrap();
    w.publish("1.1.0");
    w.poll(&c);
    w.revoke("1.1.0");
    let out = w.poll(&c);
    assert!(
        out.iter().any(|l| l.contains("revocations applied")),
        "{out:?}"
    );
    assert_eq!(c.active_version(ID.into()).as_deref(), Some("1.0.0"));
    // the index still offers 1.1.0, but it is revoked and 1.0.0 is not older than itself
    assert!(w.poll(&c).iter().all(|l| !l.contains("installed 1.1.0")));
    assert_eq!(c.active_version(ID.into()).as_deref(), Some("1.0.0"));
}

#[test]
fn a_registry_served_certificate_the_root_never_signed_installs_nothing() {
    let w = world();
    w.publish("1.0.0");
    let stranger = || trust::public_b64(&trust::new_key().0.verifying_key());
    let other = w.core_pinning(vec![stranger(), stranger()]);
    assert!(w.get(&other).is_err());
    assert!(other.available(w.base.clone()).is_err());
    assert_eq!(other.active_version(ID.into()), None);
    let _ = &w.cert_json;
}

#[test]
fn a_certificate_signed_by_the_second_pinned_root_installs() {
    let w = world();
    w.publish("1.0.0");
    let backup = trust::public_b64(&trust::new_key().0.verifying_key());
    let c = w.core_pinning(vec![backup, w.root_pub.clone()]);
    assert_eq!(w.get(&c).unwrap(), "1.0.0");
}

#[test]
fn a_version_the_held_revocation_list_names_is_never_downloaded() {
    let w = world();
    w.publish("1.0.0");
    w.revoke("1.0.0");
    let c = w.core();
    // the first get applies the list, so the second already holds it
    for _ in 0..2 {
        assert!(matches!(w.get(&c), Err(CoreError::Refused(_))));
    }
    assert_eq!(w.artifact_gets.load(Ordering::SeqCst), 0);
    assert!(c.available(w.base.clone()).unwrap().is_empty());
    assert_eq!(c.active_version(ID.into()), None);
}

#[test]
fn a_metered_poll_applies_revocations_but_downloads_nothing() {
    let w = world();
    let c = w.core();
    w.publish("1.0.0");
    w.get(&c).unwrap();
    w.publish("1.1.0");
    w.poll(&c);
    w.revoke("1.1.0");
    w.publish("1.2.0");
    let before = w.artifact_gets.load(Ordering::SeqCst);
    let out = w.poll_with(&c, false);
    assert_eq!(w.artifact_gets.load(Ordering::SeqCst), before, "{out:?}");
    assert_eq!(
        c.active_version(ID.into()).as_deref(),
        Some("1.0.0"),
        "rolled back"
    );
    assert_eq!(
        out.last().unwrap(),
        &format!("{ID}: 1.2.0 available, waiting for an unmetered network")
    );
    assert_eq!(
        w.poll(&c).last().unwrap(),
        &format!("{ID}: installed 1.2.0")
    );
}
