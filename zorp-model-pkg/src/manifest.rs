//! The typed manifest (mirrors spec/manifest/v1/manifest.schema.json) and artifact checks.

use crate::{err, Kind, Result, MAX_ONNX_OPSET, RUNTIME_API_VERSION};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub sha256: String,
    pub size_bytes: u64,
    pub urls: Vec<String>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub name: String,
    pub input_type: InputType,
    pub output_renderer: Renderer,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    Text,
    File,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Renderer {
    LabelScore,
    TextStream,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub format: String,
    pub precision: Precision,
    pub onnx_opset: u32,
    pub artifact: Artifact,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Precision {
    Fp16,
    Int8,
    Fp32,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Tokenizer {
    pub kind: String,
    pub vocab_size: u64,
    pub framing: Framing,
    pub artifact: Artifact,
}

/// Special tokens put around the encoded text before inference, in this order.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Framing {
    pub prefix: Option<String>,
    pub suffix: Option<String>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum IoKind {
    Classification,
    Generation,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Io {
    pub kind: IoKind,
    pub streaming: bool,
    pub labels: Option<Vec<String>>,
    pub max_new_tokens: Option<u64>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    pub min_api_version: u32,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Parity {
    pub tolerance: f64,
    pub golden_set_sha256: String,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Budgets {
    pub latency_ms_p95: f64,
    pub memory_mb: f64,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    pub id: String,
    pub version: String,
    pub capability: Capability,
    pub model: Model,
    pub tokenizer: Tokenizer,
    pub io: Io,
    pub context_length: u64,
    pub runtime: Runtime,
    pub parity: Parity,
    pub budgets: Budgets,
    pub signature: Value,
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `^[a-z0-9][a-z0-9-]{1,62}$`. This is also what keeps an id safe to use as a directory name.
pub fn valid_id(s: &str) -> bool {
    let b = s.as_bytes();
    (2..=63).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// `MAJOR.MINOR.PATCH`, digits only. Also directory-safe.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut it = s.split('.');
    let mut n = || {
        let p = it.next()?;
        (!p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    };
    let v = (n()?, n()?, n()?);
    it.next().is_none().then_some(v)
}

impl Manifest {
    pub fn from_value(v: &Value) -> Result<Manifest> {
        let m: Manifest = serde_json::from_value(v.clone())?;
        m.validate()?;
        Ok(m)
    }

    /// Everything the JSON Schema says that serde's types do not.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| err(Kind::Malformed, m.to_string());
        if self.manifest_version != 1 {
            return bad("unsupported manifest_version");
        }
        if !valid_id(&self.id) {
            return bad("invalid id");
        }
        if parse_version(&self.version).is_none() {
            return bad("invalid version");
        }
        if self.model.format != "onnx" || self.model.onnx_opset == 0 {
            return bad("model must be onnx");
        }
        for a in [&self.model.artifact, &self.tokenizer.artifact] {
            if !is_sha256(&a.sha256) || a.size_bytes == 0 || a.urls.is_empty() {
                return bad("artifact needs sha256, size and urls");
            }
            if a.urls.iter().any(|u| !u.starts_with("https://")) {
                return bad("artifact urls must be https");
            }
        }
        if !is_sha256(&self.parity.golden_set_sha256) || self.parity.tolerance <= 0.0 {
            return bad("invalid parity block");
        }
        if self.context_length == 0
            || self.tokenizer.vocab_size == 0
            || self.tokenizer.kind.is_empty()
        {
            return bad("invalid context_length or tokenizer");
        }
        if self.runtime.min_api_version == 0
            || self.budgets.latency_ms_p95 <= 0.0
            || self.budgets.memory_mb <= 0.0
        {
            return bad("invalid runtime or budgets");
        }
        match self.io.kind {
            IoKind::Classification => {
                let labels = self.io.labels.as_deref().unwrap_or(&[]);
                let mut seen = labels.to_vec();
                seen.sort();
                seen.dedup();
                if labels.len() < 2 || seen.len() != labels.len() {
                    return bad("classification needs two or more unique labels");
                }
                if self.io.streaming {
                    return bad("a classifier cannot stream");
                }
            }
            IoKind::Generation => {
                if self.io.max_new_tokens.unwrap_or(0) == 0 {
                    return bad("generation needs max_new_tokens");
                }
            }
        }
        Ok(())
    }

    /// Install-time compatibility, never inference time.
    pub fn check_compat(&self) -> Result<()> {
        if self.runtime.min_api_version > RUNTIME_API_VERSION {
            return err(
                Kind::Compat,
                format!(
                    "needs runtime API {}, this app has {}",
                    self.runtime.min_api_version, RUNTIME_API_VERSION
                ),
            );
        }
        if self.model.onnx_opset > MAX_ONNX_OPSET {
            return err(
                Kind::Compat,
                format!(
                    "needs ONNX opset {}, this app supports {}",
                    self.model.onnx_opset, MAX_ONNX_OPSET
                ),
            );
        }
        Ok(())
    }
}

pub fn file_sha256(path: &Path) -> Result<(String, u64)> {
    let mut f = std::fs::File::open(path)?;
    let (mut h, mut buf, mut n) = (Sha256::new(), vec![0u8; 1 << 16], 0u64);
    loop {
        let r = f.read(&mut buf)?;
        if r == 0 {
            break;
        }
        h.update(&buf[..r]);
        n += r as u64;
    }
    Ok((format!("{:x}", h.finalize()), n))
}

pub const MODEL_FILE: &str = "model.onnx";
pub const TOKENIZER_FILE: &str = "tokenizer.json";
pub const MANIFEST_FILE: &str = "manifest.json";

/// Check both artifacts in `dir` against the manifest's hashes and sizes.
pub fn verify_files(dir: &Path, m: &Manifest) -> Result<()> {
    for (file, a) in [
        (MODEL_FILE, &m.model.artifact),
        (TOKENIZER_FILE, &m.tokenizer.artifact),
    ] {
        let (sha, size) = file_sha256(&dir.join(file))?;
        if sha != a.sha256 || size != a.size_bytes {
            return err(Kind::Hash, format!("{file} does not match the manifest"));
        }
    }
    Ok(())
}
