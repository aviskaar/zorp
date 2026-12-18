//! Run an installed classifier package (ADR 0154). The caller has already installed it through
//! `zorp_model_pkg::store::Store`, which is where the signature and hashes are checked; this
//! crate reads the manifest again only to learn the input rule and the labels.

use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use tokenizers::Tokenizer;
use zorp_model_pkg::manifest::{
    Framing, IoKind, Manifest, MANIFEST_FILE, MODEL_FILE, TOKENIZER_FILE,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Turns text into model input ids exactly as the manifest says: special-token framing, then
/// truncation to the context from the end.
pub struct Encoder {
    tok: Tokenizer,
    context: usize,
    prefix: Option<u32>,
    suffix: Option<u32>,
}

impl Encoder {
    pub fn new(tok: Tokenizer, framing: &Framing, context: usize) -> Result<Encoder> {
        let id = |t: &Option<String>| -> Result<Option<u32>> {
            match t {
                None => Ok(None),
                Some(s) => Ok(Some(
                    tok.token_to_id(s)
                        .ok_or_else(|| format!("tokenizer has no token {s}"))?,
                )),
            }
        };
        let (prefix, suffix) = (id(&framing.prefix)?, id(&framing.suffix)?);
        Ok(Encoder {
            tok,
            context,
            prefix,
            suffix,
        })
    }

    pub fn encode(&self, text: &str) -> Result<Vec<i64>> {
        let enc = self.tok.encode(text, true)?;
        let mut ids: Vec<i64> = self.prefix.iter().map(|&i| i as i64).collect();
        ids.extend(enc.get_ids().iter().map(|&i| i as i64));
        ids.extend(self.suffix.iter().map(|&i| i as i64));
        ids.truncate(self.context);
        Ok(ids)
    }
}

pub struct Classifier {
    enc: Encoder,
    session: Session,
    _env: ort::environment::Environment,
    labels: Vec<String>,
}

impl Classifier {
    pub fn load(dir: &Path) -> Result<Classifier> {
        let doc = serde_json::from_str(&std::fs::read_to_string(dir.join(MANIFEST_FILE))?)?;
        let m = Manifest::from_value(&doc)?;
        if !matches!(m.io.kind, IoKind::Classification) {
            return Err("not a classifier package".into());
        }
        let tok = Tokenizer::from_file(dir.join(TOKENIZER_FILE))?;
        let enc = Encoder::new(tok, &m.tokenizer.framing, m.context_length as usize)?;
        let env = ort::environment::init().with_name("zorp").build()?;
        let mut builder = Session::builder(&env)?;
        // Emulators on Apple silicon report SME but trap it, which kills ONNX Runtime's KleidiAI
        // kernels with SIGILL. This switch exists for testing there; real phones keep the kernels.
        if std::env::var_os("ZORP_ORT_DISABLE_KLEIDIAI").is_some() {
            builder = builder
                .with_config_entry("mlas.disable_kleidiai", "1")
                .map_err(|e| e.to_string())?;
        }
        let session = builder.commit_from_file(dir.join(MODEL_FILE))?;
        Ok(Classifier {
            enc,
            session,
            _env: env,
            labels: m.io.labels.unwrap_or_default(),
        })
    }

    pub fn encode(&self, text: &str) -> Result<Vec<i64>> {
        self.enc.encode(text)
    }

    pub fn logits(&mut self, text: &str) -> Result<Vec<f32>> {
        let ids = self.encode(text)?;
        let n = ids.len();
        let out = self.session.run(ort::inputs![
            "input_ids" => Tensor::from_array(([1usize, n], ids))?,
            "lengths" => Tensor::from_array(([1usize], vec![n as i64]))?,
        ])?;
        let (_, data) = out["logits"].try_extract_tensor::<f32>()?;
        Ok(data.to_vec())
    }

    /// Probability per label, in the manifest's label order.
    pub fn classify(&mut self, text: &str) -> Result<Vec<(String, f32)>> {
        let z = self.logits(text)?;
        let max = z.iter().cloned().fold(f32::MIN, f32::max);
        let e: Vec<f32> = z.iter().map(|v| (v - max).exp()).collect();
        let sum: f32 = e.iter().sum();
        Ok(self
            .labels
            .iter()
            .cloned()
            .zip(e.iter().map(|v| v / sum))
            .collect())
    }
}
