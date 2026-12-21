//! What the apps call. Everything crosses the boundary as strings and plain records, so the
//! generated Kotlin and Swift stay thin and neither app re-implements verification or tokenizing.
//!
//! The root public keys are pinned by the app and passed in once. The release certificate arrives
//! with each package or revocation list from the registry and is accepted if any pinned root
//! signed it.

uniffi::setup_scaffolding!();

#[doc(hidden)]
pub mod registry;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use zorp_model_pkg::store::{Outcome, Store, Trust};
use zorp_model_pkg::trust::{self, KeyCert};
use zorp_runtime::Classifier;

#[derive(Debug, uniffi::Error)]
#[uniffi(flat_error)]
pub enum CoreError {
    /// Verification, compatibility, rollback or revocation refused something.
    Refused(String),
    /// Anything else: bad input, missing files, inference failure.
    Failed(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::Refused(m) | CoreError::Failed(m) => f.write_str(m),
        }
    }
}

impl From<zorp_model_pkg::Error> for CoreError {
    fn from(e: zorp_model_pkg::Error) -> Self {
        use zorp_model_pkg::Kind::*;
        match e.kind {
            Malformed | Io => CoreError::Failed(e.to_string()),
            _ => CoreError::Refused(e.to_string()),
        }
    }
}

pub(crate) fn failed(e: impl fmt::Display) -> CoreError {
    CoreError::Failed(e.to_string())
}

#[derive(uniffi::Record)]
pub struct LabelScore {
    pub label: String,
    pub probability: f32,
}

/// One model on this device, as the app's home screen lists it. `input_type` and `renderer` are
/// the manifest's own words (`text`, `file`; `label_score`, `text_stream`), passed as strings so
/// an app can say "needs an app update" for one it does not draw rather than failing to decode.
#[derive(uniffi::Record)]
pub struct InstalledModel {
    pub id: String,
    /// `None` when a revocation disabled the model and nothing was left to roll back to.
    pub version: Option<String>,
    pub name: String,
    pub input_type: String,
    pub renderer: String,
    /// The classifier's labels in output order; empty for a generator.
    pub labels: Vec<String>,
}

/// A model the registry offers that is not on this device, for the app's Get button. Named by
/// its signed manifest. `download_bytes` is the model plus tokenizer.
#[derive(uniffi::Record)]
pub struct AvailableModel {
    pub id: String,
    pub version: String,
    pub name: String,
    pub input_type: String,
    pub renderer: String,
    pub labels: Vec<String>,
    pub download_bytes: u64,
}

#[derive(uniffi::Object)]
pub struct ZorpCore {
    store: Store,
    roots: Vec<ed25519_key::Key>,
    /// One loaded model per (id, version). Loading maps an 85 MB file, so it is done once.
    loaded: Mutex<HashMap<(String, String), Classifier>>,
}

/// Re-export so the facade need not name the dalek type in its public surface.
mod ed25519_key {
    pub type Key = zorp_model_pkg::VerifyingKey;
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A manifest enum as the manifest spells it (`LabelScore` -> `label_score`).
fn word(v: &impl fmt::Debug) -> String {
    let mut out = String::new();
    for (i, c) in format!("{v:?}").chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

#[cfg(test)]
#[test]
fn manifest_words_are_spelled_as_the_schema_spells_them() {
    use zorp_model_pkg::manifest::{InputType, Renderer};
    assert_eq!(word(&Renderer::LabelScore), "label_score");
    assert_eq!(word(&Renderer::TextStream), "text_stream");
    assert_eq!(word(&InputType::Text), "text");
    assert_eq!(word(&InputType::File), "file");
}

fn cert(json: &str) -> Result<KeyCert, CoreError> {
    serde_json::from_str(json).map_err(failed)
}

#[uniffi::export]
impl ZorpCore {
    #[uniffi::constructor]
    pub fn new(
        store_dir: String,
        root_public_keys: Vec<String>,
    ) -> Result<Arc<ZorpCore>, CoreError> {
        if root_public_keys.is_empty() {
            return Err(CoreError::Refused("no trusted root pinned".into()));
        }
        Ok(Arc::new(ZorpCore {
            store: Store::new(store_dir),
            roots: root_public_keys
                .iter()
                .map(|k| trust::parse_public(k))
                .collect::<Result<_, _>>()?,
            loaded: Mutex::new(HashMap::new()),
        }))
    }

    /// Verify and install a downloaded package directory. Returns the installed version.
    pub fn install(
        &self,
        package_dir: String,
        release_cert_json: String,
    ) -> Result<String, CoreError> {
        let c = cert(&release_cert_json)?;
        Ok(self.store.install(
            package_dir.as_ref(),
            &Trust {
                roots: &self.roots,
                cert: &c,
            },
            now(),
        )?)
    }

    /// Every model on this device, sorted by id, including disabled ones.
    pub fn installed(&self) -> Vec<InstalledModel> {
        self.store
            .models()
            .into_iter()
            .map(|(id, version, m)| InstalledModel {
                id,
                version,
                name: m.capability.name,
                input_type: word(&m.capability.input_type),
                renderer: word(&m.capability.output_renderer),
                labels: m.io.labels.unwrap_or_default(),
            })
            .collect()
    }

    pub fn active_version(&self, id: String) -> Option<String> {
        self.store.active(&id)
    }

    pub fn rollback(&self, id: String) -> Result<String, CoreError> {
        Ok(self.store.rollback(&id)?)
    }

    /// Apply a signed revocation list. One line per installed model: `id: rolled back to X`,
    /// `id: disabled` or `id: unaffected`.
    pub fn apply_revocations(
        &self,
        list_json: String,
        release_cert_json: String,
    ) -> Result<Vec<String>, CoreError> {
        let c = cert(&release_cert_json)?;
        let list = serde_json::from_str(&list_json).map_err(failed)?;
        let out = self.store.apply_revocations(
            &list,
            &Trust {
                roots: &self.roots,
                cert: &c,
            },
            now(),
        )?;
        Ok(out
            .into_iter()
            .map(|(id, o)| match o {
                Outcome::RolledBack { to } => format!("{id}: rolled back to {to}"),
                Outcome::Disabled => format!("{id}: disabled"),
                Outcome::Unaffected => format!("{id}: unaffected"),
            })
            .collect())
    }

    /// Poll `registry_base` and update the models already on this device to anything newer.
    /// A model that is not on the device is never installed here: `available` lists it and
    /// `get_model` installs it when the person asks. `work_dir` is scratch space for downloads. Returns one line per thing done or refused; a refusal does not stop
    /// the others. Call it on launch and from a background job. With `allow_downloads` false
    /// (a metered network) only the small files are fetched: revocations still apply, and a newer
    /// version is reported as available but not downloaded.
    pub fn check_for_updates(
        &self,
        registry_base: String,
        work_dir: String,
        allow_downloads: bool,
    ) -> Result<Vec<String>, CoreError> {
        std::fs::create_dir_all(&work_dir).map_err(failed)?;
        registry::poll(
            &self.store,
            &self.roots,
            &registry_base,
            work_dir.as_ref(),
            &registry::manifest_urls,
            now(),
            allow_downloads,
        )
    }

    /// The registry's models that are not on this device, sorted by id. Fetches the index and
    /// each offered manifest (small files), never an artifact.
    pub fn available(&self, registry_base: String) -> Result<Vec<AvailableModel>, CoreError> {
        Ok(
            registry::available(&self.store, &self.roots, &registry_base, now())?
                .into_iter()
                .map(|o| AvailableModel {
                    id: o.manifest.id,
                    version: o.manifest.version,
                    name: o.manifest.capability.name,
                    input_type: word(&o.manifest.capability.input_type),
                    renderer: word(&o.manifest.capability.output_renderer),
                    labels: o.manifest.io.labels.unwrap_or_default(),
                    download_bytes: o.download_bytes,
                })
                .collect(),
        )
    }

    /// Download and install model `id` from the registry, because the person asked for it.
    /// Returns the installed version.
    pub fn get_model(
        &self,
        registry_base: String,
        work_dir: String,
        id: String,
    ) -> Result<String, CoreError> {
        std::fs::create_dir_all(&work_dir).map_err(failed)?;
        registry::get_model(
            &self.store,
            &self.roots,
            &registry_base,
            work_dir.as_ref(),
            &id,
            &registry::manifest_urls,
            now(),
        )
    }

    /// Probability per label for the active version of `id`, in the manifest's label order.
    pub fn classify(&self, id: String, text: String) -> Result<Vec<LabelScore>, CoreError> {
        let (Some(version), Some(dir)) = (self.store.active(&id), self.store.active_dir(&id))
        else {
            return Err(CoreError::Refused(format!(
                "{id} is not installed or has been disabled"
            )));
        };
        let mut loaded = self
            .loaded
            .lock()
            .map_err(|_| failed("model lock poisoned"))?;
        loaded.retain(|(i, v), _| i != &id || v == &version); // drop stale versions of this model
        let key = (id, version);
        let model = match loaded.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(Classifier::load(&dir).map_err(failed)?)
            }
        };
        let scores = model.classify(&text).map_err(failed)?;
        Ok(scores
            .into_iter()
            .map(|(label, probability)| LabelScore { label, probability })
            .collect())
    }
}
