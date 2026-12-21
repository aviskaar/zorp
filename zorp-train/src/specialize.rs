//! Specialize: turn a person's dataset and goal into a model that is shown
//! to beat the base model on held-out rows, or say that it did not.
//!
//! After Model Specializer (arXiv 2612.25603, ADR 0158). What makes it
//! sound is code, not a model: each step runs only when the files the steps
//! before it must have written are on disk, the split keeps every group in
//! one split, the base model and the tuned one are scored on the same test
//! file (its hash is checked), and a tuned model that scores lower than the
//! base is not kept. A model proposes the plan; this module checks it and a
//! person approves it.
//!
//! A session is a directory. Its stage is read from the files in it, never
//! stored, so it cannot disagree with them.

use crate::environment::TrainingEnvironment;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DATA_PY: &str = include_str!("../python/specialize_data.py");
pub const SCORE_PY: &str = include_str!("../python/specialize_score.py");

/// What the person says yes to, in order: the data summary, the plan, and
/// (having seen the baseline) training.
pub const APPROVALS: [&str; 3] = ["data", "plan", "train"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Session {
    pub id: String,
    pub goal: String,
    pub data_path: String,
    pub created_at_unix: u64,
    #[serde(default)]
    pub approvals: Vec<String>,
    /// The step running in the background, if any.
    #[serde(default)]
    pub running: Option<String>,
    /// The last step's failure, in its own words.
    #[serde(default)]
    pub error: Option<String>,
    /// The fine-tune run this session started.
    #[serde(default)]
    pub run_id: Option<String>,
    /// What the agent said about the plan, after the audit let it through.
    #[serde(default)]
    pub agent_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    /// `classify` or `generate`.
    pub task: String,
    pub text_column: String,
    pub target_column: String,
    #[serde(default)]
    pub group_column: Option<String>,
    /// For `classify`: every value the target column takes.
    #[serde(default)]
    pub labels: Vec<String>,
    /// `macro_f1` for classify; `token_f1` or `rouge_l` for generate.
    pub metric: String,
    pub base_model: String,
    /// Put in front of every row's text, in training and in scoring.
    pub instruction: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Created,
    Profiled,
    Planned,
    Split,
    Baselined,
    Trained,
    Evaluated,
}

pub fn sessions_dir(env: &TrainingEnvironment) -> PathBuf {
    env.env_dir()
        .parent()
        .unwrap_or(env.env_dir())
        .join("training")
        .join("specialize")
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

pub fn load(dir: &Path) -> Option<Session> {
    read_json(&dir.join("session.json"))
}

pub fn save(dir: &Path, session: &Session) -> Result<(), String> {
    let text = serde_json::to_string_pretty(session).map_err(|e| e.to_string())?;
    let tmp = dir.join("session.json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("session.json")).map_err(|e| e.to_string())
}

fn sha(dir: &Path, file: &str) -> Option<String> {
    read_json::<serde_json::Value>(&dir.join(file))?
        .get("test_sha256")?
        .as_str()
        .map(str::to_string)
}

fn approved(session: &Session, what: &str) -> bool {
    session.approvals.iter().any(|a| a == what)
}

/// Where a session's fine-tune writes its adapter.
pub fn adapter_dir(models_dir: &Path, run_id: &str) -> PathBuf {
    models_dir.join(run_id).join("adapters")
}

/// What is missing before `to` may run. Empty means it may.
pub fn missing_for(dir: &Path, session: &Session, models_dir: &Path, to: Stage) -> Vec<String> {
    let mut missing = Vec::new();
    let mut need = |ok: bool, what: &str| {
        if !ok {
            missing.push(what.to_string());
        }
    };
    let file = |name: &str| dir.join(name).is_file();
    match to {
        Stage::Created | Stage::Profiled => {}
        Stage::Planned => need(file("eda.json"), "eda.json"),
        Stage::Split => {
            need(file("plan.json"), "plan.json");
            need(approved(session, "data"), "approval of the data summary");
            need(approved(session, "plan"), "approval of the plan");
        }
        Stage::Baselined => {
            for f in ["split/train.jsonl", "split/val.jsonl", "split/test.jsonl"] {
                need(file(f), f);
            }
            let overlap: Option<serde_json::Value> = read_json(&dir.join("split/overlap.json"));
            let clean = overlap
                .as_ref()
                .and_then(|o| o.get("overlap"))
                .and_then(|o| o.as_object())
                .is_some_and(|o| o.values().all(|v| v.as_u64() == Some(0)));
            need(
                clean,
                "a split with no group in two splits (split/overlap.json)",
            );
        }
        Stage::Trained => {
            need(file("baseline.json"), "baseline.json");
            let same = sha(dir, "baseline.json").is_some()
                && sha(dir, "baseline.json") == sha(dir, "split/overlap.json");
            need(same, "a baseline scored on this test split");
            need(approved(session, "train"), "approval to train");
        }
        Stage::Evaluated => {
            let trained = session
                .run_id
                .as_deref()
                .is_some_and(|r| adapter_dir(models_dir, r).join("checkpoint.json").is_file());
            need(trained, "a finished fine-tune");
        }
    }
    missing
}

/// The furthest stage whose files are all there.
pub fn stage(dir: &Path, session: &Session, models_dir: &Path) -> Stage {
    let file = |name: &str| dir.join(name).is_file();
    if file("final.json") {
        Stage::Evaluated
    } else if missing_for(dir, session, models_dir, Stage::Evaluated).is_empty() {
        Stage::Trained
    } else if file("baseline.json") {
        Stage::Baselined
    } else if file("split/overlap.json") {
        Stage::Split
    } else if file("plan.json") {
        Stage::Planned
    } else if file("eda.json") {
        Stage::Profiled
    } else {
        Stage::Created
    }
}

/// Why `plan` cannot be used with this data. Empty means it can.
pub fn check_plan(plan: &Plan, eda: &serde_json::Value, base_models: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    let columns = eda.get("columns").and_then(|c| c.as_object());
    let has = |c: &str| columns.is_some_and(|cols| cols.contains_key(c));
    for (what, col) in [("text", &plan.text_column), ("target", &plan.target_column)] {
        if !has(col) {
            problems.push(format!("the {what} column {col:?} is not in the data"));
        }
    }
    if plan.text_column == plan.target_column {
        problems.push("the text and the target are the same column".to_string());
    }
    if let Some(g) = plan.group_column.as_deref().filter(|g| !g.is_empty()) {
        if !has(g) {
            problems.push(format!("the group column {g:?} is not in the data"));
        }
        if g == plan.target_column {
            problems.push("the group column cannot be the target".to_string());
        }
    }
    match plan.task.as_str() {
        "classify" => {
            if plan.metric != "macro_f1" {
                problems.push("a classification is scored by macro_f1".to_string());
            }
            let found: Option<BTreeSet<String>> = columns
                .and_then(|c| c.get(&plan.target_column))
                .and_then(|c| c.get("label_counts"))
                .and_then(|c| c.as_object())
                .map(|c| c.keys().cloned().collect());
            match found {
                None if has(&plan.target_column) => problems.push(format!(
                    "{:?} has too many distinct values to be a label",
                    plan.target_column
                )),
                Some(found) if found != plan.labels.iter().cloned().collect() => {
                    problems.push(format!(
                        "the labels must be exactly the values in {:?}: {}",
                        plan.target_column,
                        found.into_iter().collect::<Vec<_>>().join(", ")
                    ))
                }
                _ => {}
            }
            // The paper's commonest silent failure: an instruction asking for
            // an answer the targets never contain.
            let instruction = plan.instruction.to_lowercase();
            for label in &plan.labels {
                if !instruction.contains(&label.to_lowercase()) {
                    problems.push(format!("the instruction never names the label {label:?}"));
                }
            }
        }
        "generate" => {
            if plan.metric != "token_f1" && plan.metric != "rouge_l" {
                problems.push("a generation is scored by token_f1 or rouge_l".to_string());
            }
        }
        other => problems.push(format!("unknown task {other:?}: classify or generate")),
    }
    if plan.instruction.trim().is_empty() {
        problems.push("the instruction is empty".to_string());
    }
    if !base_models.contains(&plan.base_model) {
        problems.push(format!(
            "{:?} is not a base model on this machine: {}",
            plan.base_model,
            base_models.join(", ")
        ));
    }
    problems
}

/// Text models from mlx-community already in the Hugging Face cache. A plan
/// may only name one of these: the name decides what this machine downloads
/// and runs, so it is not taken from a model's reply as is.
pub fn local_base_models() -> Vec<String> {
    let hub = std::env::var_os("HF_HUB_CACHE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HF_HOME").map(|h| PathBuf::from(h).join("hub")))
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/huggingface/hub"))
        });
    let Some(Ok(entries)) = hub.map(std::fs::read_dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|n| {
            n.strip_prefix("models--mlx-community--")
                .map(str::to_string)
        })
        .filter(|n| !n.to_lowercase().contains("whisper"))
        .map(|n| format!("mlx-community/{n}"))
        .collect();
    out.sort();
    out
}

/// Training settings from the split's size, not from a model: about 3
/// passes over a small train split, fewer over a large one, never below the
/// learning-rate floor the paper's sweep found safe.
pub fn training_settings(train_rows: usize) -> (usize, usize, f64, usize) {
    let batch = 4.min(train_rows.max(1));
    let epochs = if train_rows < 500 {
        3
    } else if train_rows < 5000 {
        2
    } else {
        1
    };
    let iters = (epochs * train_rows.div_ceil(batch)).clamp(10, 2000);
    let checkpoint_every = (iters / 6).max(5);
    (batch, iters, 1e-4, checkpoint_every)
}

/// Baseline retention: the tuned model is kept only when it is no worse.
/// Returns (`base` or `tuned`, the gain floored at zero).
pub fn verdict(base: f64, tuned: f64) -> (&'static str, f64) {
    if tuned >= base {
        ("tuned", tuned - base)
    } else {
        ("base", 0.0)
    }
}

/// Numbers in `text` that appear in none of the session's files. A reply
/// quoting a number no step wrote is a reply that made it up.
///
/// Integers up to 10 are let through: "three labels" and "2 columns" are
/// counting, not results. A number matches a file's number at the text's own
/// precision, and a percentage matches a fraction in the files.
pub fn audit(text: &str, dir: &Path) -> Vec<String> {
    let mut known = Vec::new();
    for f in [
        "eda.json",
        "plan.json",
        "split/overlap.json",
        "baseline.json",
        "final.json",
    ] {
        if let Some(v) = read_json::<serde_json::Value>(&dir.join(f)) {
            collect_numbers(&v, &mut known);
        }
    }
    let mut unsupported = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let starts = chars[i].is_ascii_digit()
            && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_'));
        if !starts {
            i += 1;
            continue;
        }
        let begin = i;
        while i < chars.len()
            && (chars[i].is_ascii_digit()
                || chars[i] == ','
                || (chars[i] == '.' && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())))
        {
            i += 1;
        }
        let raw: String = chars[begin..i].iter().filter(|c| **c != ',').collect();
        let percent = chars.get(i) == Some(&'%');
        let Ok(value) = raw.parse::<f64>() else {
            continue;
        };
        let decimals = raw.split('.').nth(1).map_or(0, str::len) as i32;
        if !percent && decimals == 0 && value <= 10.0 {
            continue;
        }
        let round = |x: f64| (x * 10f64.powi(decimals)).round();
        let target = round(value);
        let found = known
            .iter()
            .any(|k| round(*k) == target || (percent && round(k * 100.0) == target));
        if !found {
            unsupported.push(format!("{raw}{}", if percent { "%" } else { "" }));
        }
    }
    unsupported
}

fn collect_numbers(v: &serde_json::Value, out: &mut Vec<f64>) {
    match v {
        serde_json::Value::Number(n) => out.extend(n.as_f64()),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_numbers(x, out)),
        serde_json::Value::Object(o) => {
            for (k, x) in o {
                // A label count keyed by a number ("4": 12) counts its key too.
                out.extend(k.parse::<f64>().ok());
                collect_numbers(x, out);
            }
        }
        _ => {}
    }
}

/// Run one of the Specialize scripts to completion and return its `done`
/// result, or its `error` message. Both scripts are written beside each
/// other: the scorer imports the data module.
pub fn run_script(
    env: &TrainingEnvironment,
    dir: &Path,
    script: &str,
    args: &[&std::ffi::OsStr],
) -> Result<serde_json::Value, String> {
    let scripts = dir.join("scripts");
    std::fs::create_dir_all(&scripts).map_err(|e| e.to_string())?;
    std::fs::write(scripts.join("specialize_data.py"), DATA_PY).map_err(|e| e.to_string())?;
    std::fs::write(scripts.join("specialize_score.py"), SCORE_PY).map_err(|e| e.to_string())?;
    let output = Command::new(env.python_path())
        .arg(scripts.join(script))
        .args(args)
        .env("PYTHONUNBUFFERED", "1")
        .output()
        .map_err(|e| format!("could not start {script}: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let last = stdout
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok());
    match last {
        Some(v) if v.get("type").and_then(|t| t.as_str()) == Some("done") => {
            Ok(v.get("result").cloned().unwrap_or_default())
        }
        Some(v) if v.get("type").and_then(|t| t.as_str()) == Some("error") => Err(v
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("failed")
            .to_string()),
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(5).collect();
            Err(format!(
                "{script} failed: {}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            ))
        }
    }
}
