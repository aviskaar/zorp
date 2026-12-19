//! The on-device model store: verified install, downgrade refusal, rollback, revocation.
//!
//! Layout: `<root>/models/<id>/<version>/{manifest.json,model.onnx,tokenizer.json}`
//! plus `active` and `previous` pointer files, and `<root>/revoked.json`.

use crate::manifest::{
    file_sha256, parse_version, valid_id, verify_files, Manifest, MANIFEST_FILE, MODEL_FILE,
    TOKENIZER_FILE,
};
use crate::trust::{self, KeyCert};
use crate::{err, Kind, Result};
use ed25519_dalek::VerifyingKey;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// What the app pins and what the registry served. A certificate signed by any of the roots is
/// accepted, so losing one root does not strand installed apps.
pub struct Trust<'a> {
    pub roots: &'a [VerifyingKey],
    pub cert: &'a KeyCert,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    RolledBack { to: String },
    Disabled,
    Unaffected,
}

pub struct Store {
    root: PathBuf,
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Store {
        Store { root: root.into() }
    }

    fn model_dir(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return err(Kind::Malformed, "invalid model id");
        }
        Ok(self.root.join("models").join(id))
    }

    fn pointer(&self, id: &str, name: &str) -> Option<String> {
        let s = fs::read_to_string(self.model_dir(id).ok()?.join(name)).ok()?;
        let s = s.trim().to_string();
        parse_version(&s).map(|_| s)
    }

    pub fn active(&self, id: &str) -> Option<String> {
        self.pointer(id, "active")
    }

    pub fn active_dir(&self, id: &str) -> Option<PathBuf> {
        let v = self.active(id)?;
        Some(self.model_dir(id).ok()?.join(v))
    }

    fn revoked_doc(&self) -> Option<Value> {
        serde_json::from_str(&fs::read_to_string(self.root.join("revoked.json")).ok()?).ok()
    }

    pub fn is_revoked(&self, id: &str, version: &str) -> bool {
        self.revoked_doc()
            .and_then(|d| d["revoked"].as_array().cloned())
            .is_some_and(|l| l.iter().any(|r| r["id"] == id && r["version"] == version))
    }

    /// Verify a staged package and make it the active version. The staged directory is copied
    /// to a private location first and the copy is what gets verified, so changing the staged
    /// files after the check cannot change what is installed.
    pub fn install(&self, staged: &Path, t: &Trust, now: u64) -> Result<String> {
        let doc: Value = serde_json::from_str(&fs::read_to_string(staged.join(MANIFEST_FILE))?)?;
        let m = Manifest::from_value(&doc)?;
        let rel = trust::open_cert(t.roots, t.cert, now)?;
        trust::verify_doc(trust::MANIFEST_DOMAIN, &rel, &t.cert.key_id, &doc)?;
        m.check_compat()?;
        if self.is_revoked(&m.id, &m.version) {
            return err(Kind::Revoked, format!("{} {} is revoked", m.id, m.version));
        }
        let new_v = parse_version(&m.version).expect("validated");
        let old = self.active(&m.id);
        if let Some(o) = &old {
            if parse_version(o).is_some_and(|ov| new_v <= ov) {
                return err(
                    Kind::Downgrade,
                    format!("{} is not newer than installed {o}", m.version),
                );
            }
        }
        let dir = self.model_dir(&m.id)?;
        let dest = dir.join(&m.version);
        let tmp = dir.join(format!(".tmp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;
        let result = (|| {
            for f in [MANIFEST_FILE, MODEL_FILE, TOKENIZER_FILE] {
                fs::copy(staged.join(f), tmp.join(f))?;
            }
            verify_files(&tmp, &m)?;
            let _ = fs::remove_dir_all(&dest);
            fs::rename(&tmp, &dest)?;
            if let Some(o) = &old {
                write_atomic(&dir.join("previous"), o)?;
            }
            write_atomic(&dir.join("active"), &m.version)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&tmp);
        }
        result.map(|_| m.version)
    }

    /// Make the previous verified version active again. It can only be done once.
    pub fn rollback(&self, id: &str) -> Result<String> {
        let dir = self.model_dir(id)?;
        let Some(prev) = self.pointer(id, "previous") else {
            return err(Kind::NoPrevious, "no previous version to roll back to");
        };
        if self.is_revoked(id, &prev) {
            return err(Kind::Revoked, "previous version is revoked");
        }
        let pdir = dir.join(&prev);
        let m = Manifest::from_value(&serde_json::from_str(&fs::read_to_string(
            pdir.join(MANIFEST_FILE),
        )?)?)?;
        verify_files(&pdir, &m)?;
        write_atomic(&dir.join("active"), &prev)?;
        let _ = fs::remove_file(dir.join("previous"));
        Ok(prev)
    }

    /// Apply a signed revocation list. A list older than the one already held is refused.
    /// An active revoked version rolls back if it can and is disabled if it cannot.
    pub fn apply_revocations(
        &self,
        list: &Value,
        t: &Trust,
        now: u64,
    ) -> Result<Vec<(String, Outcome)>> {
        let rel = trust::open_cert(t.roots, t.cert, now)?;
        trust::verify_doc(trust::REVOCATIONS_DOMAIN, &rel, &t.cert.key_id, list)?;
        let issued = list["issued_at"]
            .as_u64()
            .ok_or(())
            .or_else(|_| err(Kind::Malformed, "no issued_at"))?;
        if self
            .revoked_doc()
            .is_some_and(|d| d["issued_at"].as_u64().unwrap_or(0) > issued)
        {
            return err(
                Kind::Downgrade,
                "revocation list is older than the one held",
            );
        }
        fs::create_dir_all(&self.root)?;
        write_atomic(&self.root.join("revoked.json"), &list.to_string())?;
        let mut out = vec![];
        let Ok(rd) = fs::read_dir(self.root.join("models")) else {
            return Ok(out);
        };
        for e in rd.flatten() {
            let id = e.file_name().to_string_lossy().to_string();
            let Some(active) = self.active(&id) else {
                continue;
            };
            let dir = self.model_dir(&id)?;
            if let Some(p) = self.pointer(&id, "previous") {
                if self.is_revoked(&id, &p) {
                    let _ = fs::remove_file(dir.join("previous"));
                }
            }
            let outcome = if !self.is_revoked(&id, &active) {
                Outcome::Unaffected
            } else if let Ok(to) = self.rollback(&id) {
                Outcome::RolledBack { to }
            } else {
                let _ = fs::remove_file(dir.join("active"));
                Outcome::Disabled
            };
            out.push((id, outcome));
        }
        Ok(out)
    }
}

impl Store {
    /// Every model held on this device, sorted by id: its active version, or `None` when a
    /// revocation disabled it, and the manifest of that version (the newest one held when
    /// disabled, so the app can still name what it lost). Read from the installed copies, which
    /// were verified at install, and never from the unsigned registry index.
    pub fn models(&self) -> Vec<(String, Option<String>, Manifest)> {
        let Ok(rd) = fs::read_dir(self.root.join("models")) else {
            return vec![];
        };
        let mut out: Vec<_> = rd
            .flatten()
            .filter_map(|e| {
                let id = e.file_name().to_string_lossy().to_string();
                let dir = self.model_dir(&id).ok()?;
                let active = self.active(&id);
                let shown = active.clone().or_else(|| {
                    fs::read_dir(&dir)
                        .ok()?
                        .flatten()
                        .filter_map(|v| v.file_name().into_string().ok())
                        .filter(|v| parse_version(v).is_some())
                        .max_by_key(|v| parse_version(v))
                })?;
                let text = fs::read_to_string(dir.join(&shown).join(MANIFEST_FILE)).ok()?;
                let m = Manifest::from_value(&serde_json::from_str(&text).ok()?).ok()?;
                Some((id, active, m))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

/// Used by the CLI to report what is on disk without trusting it.
pub fn describe(dir: &Path) -> Result<String> {
    let (sha, size) = file_sha256(&dir.join(MODEL_FILE))?;
    Ok(format!("{MODEL_FILE} {size} bytes sha256 {sha}"))
}
