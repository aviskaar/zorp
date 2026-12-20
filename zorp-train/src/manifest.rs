use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DatasetManifest {
    pub id: String,
    pub name: String,
    pub source_path: String,
    pub total_documents: usize,
    pub approx_tokens: usize,
    pub sample_documents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TokenizerConfig {
    pub name: String,
    pub vocab_size: usize,
    #[serde(default = "default_special_tokens")]
    pub special_tokens: Vec<String>,
    /// Keep combining marks inside words when pre-tokenizing. The stock
    /// byte-level split groups letters only, so in Devanagari and every
    /// other script that writes vowels as combining marks it cuts each word
    /// at every vowel sign before BPE sees it. Off by default so configs
    /// saved before this field existed train exactly as they did.
    #[serde(default)]
    pub keep_combining_marks: bool,
}

fn default_special_tokens() -> Vec<String> {
    vec![
        "<|endoftext|>".to_string(),
        "<|im_start|>".to_string(),
        "<|im_end|>".to_string(),
        "<|pad|>".to_string(),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchitectureRecipe {
    pub name: String,
    pub family: String,
    pub vocab_size: usize,
    pub max_position_embeddings: usize,
    pub hidden_size: usize,
    pub intermediate_size: usize,
    pub num_hidden_layers: usize,
    pub num_attention_heads: usize,
    pub num_key_value_heads: usize,
    pub rms_norm_eps: f64,
    pub rope_theta: f64,
    pub qk_norm: bool,
    pub tie_word_embeddings: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrainingJobConfig {
    pub run_id: String,
    pub dataset_id: String,
    pub tokenizer_name: String,
    pub recipe_name: String,
    pub batch_size: usize,
    pub gradient_accumulation_steps: usize,
    pub learning_rate: f64,
    pub warmup_steps: usize,
    pub max_tokens: usize,
    pub checkpoint_every_steps: usize,
    pub sample_every_steps: usize,
    /// Where the trained tokenizer lives. `None` means no tokenizer was
    /// given, and training falls back to synthetic tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer_dir: Option<String>,
    /// The corpus to train on. `None` means the same fallback. Both are
    /// resolved by the caller, never guessed here: a path guessed relative
    /// to the process's working directory is a different corpus depending
    /// on where the server was started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset_path: Option<String>,
    /// A checkpoint directory to carry on from, as a registry listing named
    /// it. The caller resolves it through `ModelRegistry::resolve_checkpoint`
    /// and never joins a request's string onto a path. The Python side
    /// refuses a checkpoint that saved no optimizer state, because carrying
    /// on with fresh AdamW moments and a restarted schedule is a different
    /// run that would look like the same one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_from: Option<String>,
    /// Where to keep the encoded corpus so a resumed run skips encoding it
    /// again. Reused only while the corpus file and the tokenizer's hash
    /// match what built it; `None` encodes every time, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_cache: Option<String>,
    /// Continued pretraining: a registry checkpoint's weights with a fresh
    /// optimizer, schedule and token count. Resolved like `resume_from`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init_from: Option<String>,
    /// Tokens per training window, capped by the recipe's window. The
    /// trainer's default is 512.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq_len: Option<usize>,
    /// Gradient norm clip; the trainer's default is 1.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grad_clip: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Cap on MLX's buffer cache. Uncapped evaluation once held 50 GB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_limit_gb: Option<f64>,
}

/// A fine-tuning run over a dataset built from work logs. A base model
/// (a registry checkpoint id or a local open-weight model the person points
/// at), a method, and the dataset path, which is required: a fine-tune with
/// no data is refused, never run on nothing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FineTuneJobConfig {
    pub run_id: String,
    /// `lora`, `sft` or `dpo`.
    pub method: String,
    /// A registry checkpoint id, or a path to a local open-weight model.
    pub base_model: String,
    /// The dataset the builder wrote, as JSONL. Never guessed.
    pub dataset_path: String,
    pub learning_rate: f64,
    pub batch_size: usize,
    pub iters: usize,
    pub lora_layers: usize,
    pub checkpoint_every_steps: usize,
    /// A held-out JSONL for validation loss. Empty means no validation.
    #[serde(default)]
    pub val_dataset_path: String,
    /// Rows longer than this many tokens are dropped, never truncated.
    #[serde(default = "default_max_seq_length")]
    pub max_seq_length: usize,
    /// Trade compute for memory during the backward pass.
    #[serde(default = "default_true")]
    pub grad_checkpoint: bool,
}

fn default_max_seq_length() -> usize {
    8192
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckpointMetadata {
    pub run_id: String,
    pub step: usize,
    pub loss: f64,
    pub checkpoint_dir: String,
    pub created_at_iso: String,
    /// `pretrain` for a model trained here from scratch, `finetune` for an
    /// adapter over `base_model`.
    #[serde(default = "pretrain_kind")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_model: Option<String>,
    /// Whether chat can be sent to it: every fine-tune, and a pretraining
    /// checkpoint saved with its tokenizer.
    #[serde(default)]
    pub can_chat: bool,
}

fn pretrain_kind() -> String {
    "pretrain".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TrainEvent {
    Init {
        parameters: usize,
        device: String,
        memory_total_gb: f64,
        /// `corpus` or `synthetic`, as the Python side reported it. `None`
        /// means it did not say, which is not the same as synthetic and is
        /// not rendered as it: these fields are `default` so a run that
        /// omits them loses the claim rather than the whole init event, and
        /// a dropped init event is how the page ends up showing a loss
        /// curve with nothing saying what produced it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(default)]
        corpus_tokens: usize,
        #[serde(default)]
        dropped_tokens: usize,
        /// The trainer build a fine-tune ran on. Pretraining does not send it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mlx_lm_version: Option<String>,
        /// Tokens held out of training for the validation loss. Zero means
        /// there is no validation loss for this run, not that it was perfect.
        #[serde(default)]
        val_tokens: usize,
        /// Seconds spent turning the corpus into tokens, or reading them
        /// from the token cache. Absent when the run did not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encode_seconds: Option<f64>,
        /// Whether the tokens came from the cache. Absent is not a miss.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_cache_hit: Option<bool>,
        /// The step this run carried on from, when it was resumed. Absent
        /// means a fresh run, and the page must not draw a resumed curve as
        /// if it started at step one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resumed_from_step: Option<usize>,
        /// The checkpoint directory it carried on from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resumed_from: Option<String>,
    },
    Step {
        step: usize,
        loss: f64,
        lr: f64,
        tokens: usize,
        tok_per_sec: f64,
        memory_gb: f64,
        eta_seconds: u64,
        /// Mean loss on the held-out tail of the corpus, on the steps that
        /// evaluated it. Absent on the others, and absent is not zero.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        val_loss: Option<f64>,
        /// Highest Metal memory the run has used so far, in GB. `memory_gb` is
        /// only what live arrays hold at this step; the allocator's cache and
        /// earlier peaks are invisible in it, and on a 20M run it read 0.28 GB
        /// against an 11 GB process footprint. Absent when MLX could not say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peak_memory_gb: Option<f64>,
        /// Freed buffers MLX keeps for reuse, in GB. Counts against unified memory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_memory_gb: Option<f64>,
    },
    Sample {
        step: usize,
        prompt: String,
        output: String,
    },
    Checkpoint {
        step: usize,
        loss: f64,
        path: String,
    },
    /// Loss on the held-out set, when a fine-tune was given one.
    Val {
        step: usize,
        loss: f64,
    },
    Error {
        message: String,
    },
    /// The trainer exited cleanly. Without it a page cannot tell a finished
    /// run from one still loading.
    Done,
}
