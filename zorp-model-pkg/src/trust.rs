//! Keys, certificates and detached-in-place signatures.

use crate::{err, Kind, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MANIFEST_DOMAIN: &[u8] = b"zorp-manifest-v1\n";
pub const CERT_DOMAIN: &[u8] = b"zorp-release-cert-v1\n";
pub const REVOCATIONS_DOMAIN: &[u8] = b"zorp-revocations-v1\n";

/// A release key, certified by the root until `not_after` (unix seconds).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct KeyCert {
    pub key_id: String,
    pub public_key: String,
    pub not_after: u64,
    pub sig: String,
}

fn cert_body(c: &KeyCert) -> Value {
    json!({"key_id": c.key_id, "public_key": c.public_key, "not_after": c.not_after})
}

fn bytes_to_sign(domain: &[u8], v: &Value) -> Result<Vec<u8>> {
    let mut b = domain.to_vec();
    b.extend(serde_jcs::to_vec(v)?);
    Ok(b)
}

pub fn public_b64(vk: &VerifyingKey) -> String {
    B64.encode(vk.as_bytes())
}

pub fn parse_public(s: &str) -> Result<VerifyingKey> {
    let bytes: [u8; 32] = B64
        .decode(s)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| crate::Error {
            kind: Kind::Malformed,
            msg: "bad public key".into(),
        })?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| crate::Error {
        kind: Kind::Malformed,
        msg: e.to_string(),
    })
}

pub fn seed_to_key(seed_b64: &str) -> Result<SigningKey> {
    let bytes: [u8; 32] = B64
        .decode(seed_b64.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| crate::Error {
            kind: Kind::Malformed,
            msg: "bad key seed".into(),
        })?;
    Ok(SigningKey::from_bytes(&bytes))
}

pub fn new_key() -> (SigningKey, String) {
    let sk = SigningKey::generate(&mut rand_core::OsRng);
    let seed = B64.encode(sk.to_bytes());
    (sk, seed)
}

fn unsigned_cert(key_id: &str, release: &VerifyingKey, not_after: u64) -> KeyCert {
    KeyCert {
        key_id: key_id.into(),
        public_key: public_b64(release),
        not_after,
        sig: String::new(),
    }
}

pub fn issue_cert(
    root: &SigningKey,
    key_id: &str,
    release: &VerifyingKey,
    not_after: u64,
) -> Result<KeyCert> {
    let tbs = cert_tbs(key_id, release, not_after)?;
    attach_cert_sig(
        &root.verifying_key(),
        key_id,
        release,
        not_after,
        &root.sign(&tbs).to_bytes(),
    )
}

/// The exact bytes the root signs to certify `release`, for a signer outside this process
/// (a hardware token). Pure Ed25519 over the whole message, no prehash.
pub fn cert_tbs(key_id: &str, release: &VerifyingKey, not_after: u64) -> Result<Vec<u8>> {
    bytes_to_sign(
        CERT_DOMAIN,
        &cert_body(&unsigned_cert(key_id, release, not_after)),
    )
}

/// Build a cert from an externally made raw 64-byte signature over [`cert_tbs`], refusing it
/// unless it verifies under `root`.
pub fn attach_cert_sig(
    root: &VerifyingKey,
    key_id: &str,
    release: &VerifyingKey,
    not_after: u64,
    sig: &[u8],
) -> Result<KeyCert> {
    let mut c = unsigned_cert(key_id, release, not_after);
    c.sig = B64.encode(sig);
    open_cert(std::slice::from_ref(root), &c, 0)?;
    Ok(c)
}

/// Check that any pinned root signed the certificate, check the expiry, and return the release key.
pub fn open_cert(roots: &[VerifyingKey], c: &KeyCert, now: u64) -> Result<VerifyingKey> {
    let sig = decode_sig(&c.sig)?;
    let body = bytes_to_sign(CERT_DOMAIN, &cert_body(c))?;
    if !roots.iter().any(|r| r.verify_strict(&body, &sig).is_ok()) {
        return err(
            Kind::Signature,
            "release key not certified by any pinned root",
        );
    }
    if now > c.not_after {
        return err(Kind::Expired, format!("release key {} expired", c.key_id));
    }
    parse_public(&c.public_key)
}

fn decode_sig(s: &str) -> Result<Signature> {
    let bytes: [u8; 64] = B64
        .decode(s)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| crate::Error {
            kind: Kind::Malformed,
            msg: "bad signature encoding".into(),
        })?;
    Ok(Signature::from_bytes(&bytes))
}

fn without_signature(doc: &Value) -> Value {
    let mut d = doc.clone();
    if let Some(o) = d.as_object_mut() {
        o.remove("signature");
    }
    d
}

/// Sign `doc` in place: sets `signature` over the canonical form of everything else.
pub fn sign_doc(domain: &[u8], sk: &SigningKey, key_id: &str, doc: &mut Value) -> Result<()> {
    let sig = sk.sign(&doc_tbs(domain, doc)?);
    attach_doc_sig(domain, &sk.verifying_key(), key_id, doc, &sig.to_bytes())
}

/// The exact bytes a key signs for `doc` (any existing `signature` member is ignored).
pub fn doc_tbs(domain: &[u8], doc: &Value) -> Result<Vec<u8>> {
    bytes_to_sign(domain, &without_signature(doc))
}

/// Set `doc`'s signature from an externally made raw 64-byte signature over [`doc_tbs`],
/// leaving `doc` untouched unless it verifies under `vk`.
pub fn attach_doc_sig(
    domain: &[u8],
    vk: &VerifyingKey,
    key_id: &str,
    doc: &mut Value,
    sig: &[u8],
) -> Result<()> {
    let mut signed = without_signature(doc);
    signed["signature"] = json!({"key_id": key_id, "alg": "ed25519", "sig": B64.encode(sig)});
    verify_doc(domain, vk, key_id, &signed)?;
    *doc = signed;
    Ok(())
}

pub fn verify_doc(domain: &[u8], vk: &VerifyingKey, key_id: &str, doc: &Value) -> Result<()> {
    let s = &doc["signature"];
    if s["alg"] != "ed25519" || s["key_id"] != key_id {
        return err(
            Kind::Signature,
            "signature names a different key or algorithm",
        );
    }
    let sig = decode_sig(s["sig"].as_str().unwrap_or(""))?;
    vk.verify_strict(&bytes_to_sign(domain, &without_signature(doc))?, &sig)
        .map_err(|_| crate::Error {
            kind: Kind::Signature,
            msg: "signature does not match the document".into(),
        })
}
