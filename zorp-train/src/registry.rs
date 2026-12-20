use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::environment::TrainingEnvironment;
use crate::manifest::CheckpointMetadata;

const MLX_SERVE_PY: &str = include_str!("../python/mlx_serve.py");
const MLX_SERVE_LORA_PY: &str = include_str!("../python/mlx_serve_lora.py");
/// The model class a pretraining checkpoint was trained with, written beside
/// mlx_serve.py so the server builds the same model.
const MLX_TRAIN_PY: &str = include_str!("../python/mlx_train.py");

/// Whether a pretraining checkpoint can write text: it needs the tokenizer
/// its run saved beside the weights. A synthetic-token run has none.
pub fn pretrain_can_chat(dir: &Path) -> bool {
    dir.join("tokenizer.json").exists()
}

const NO_TOKENIZER: &str = "this checkpoint has no tokenizer saved with it (it was trained on synthetic tokens, or before checkpoints kept their tokenizer), so it cannot write text";

#[derive(serde::Deserialize)]
struct CheckpointJson {
    run_id: Option<String>,
    step: Option<usize>,
    loss: Option<f64>,
    created_at_iso: Option<String>,
    /// `finetune` for an adapter `mlx_finetune.py` saved; absent for a
    /// pretraining checkpoint.
    kind: Option<String>,
    base_model: Option<String>,
}

fn read_checkpoint_json(dir: &Path) -> Option<CheckpointJson> {
    let content = std::fs::read_to_string(dir.join("checkpoint.json")).ok()?;
    serde_json::from_str(&content).ok()
}

pub struct ModelRegistry {
    models_dir: PathBuf,
    active_server: Mutex<Option<Child>>,
    active_port: Mutex<Option<u16>>,
    active_script: Mutex<Option<tempfile::TempDir>>,
}

impl Drop for ModelRegistry {
    fn drop(&mut self) {
        let _ = self.stop_server();
    }
}

impl ModelRegistry {
    pub fn new(models_dir: PathBuf) -> Self {
        Self {
            models_dir,
            active_server: Mutex::new(None),
            active_port: Mutex::new(None),
            active_script: Mutex::new(None),
        }
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    pub fn is_serving(&self) -> bool {
        self.active_server
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    pub fn active_port(&self) -> Option<u16> {
        self.active_port.lock().ok().and_then(|g| *g)
    }

    pub fn list_checkpoints(&self) -> Vec<CheckpointMetadata> {
        let mut checkpoints = Vec::new();
        if !self.models_dir.exists() {
            return checkpoints;
        }

        scan_dir_for_checkpoints(&self.models_dir, 0, &self.models_dir, &mut checkpoints);
        checkpoints.sort_by(|a, b| a.checkpoint_dir.cmp(&b.checkpoint_dir));
        checkpoints
    }

    /// The directory a request's checkpoint id names, or `None`.
    ///
    /// A lookup in the listing and never a path join. `serve_checkpoint`
    /// starts a Python process pointed at whatever it is handed, so an id
    /// joined onto `models_dir` lets `../` walk out of it, and an id taken
    /// as a path lets an absolute one skip it entirely. Matching against
    /// the checkpoints this registry actually found means a name a request
    /// invented can only ever name a directory the listing already offered.
    ///
    /// The id is either the `checkpoint_dir` a listing printed, which is
    /// what the browser sends back, or that directory's path relative to
    /// `models_dir`.
    pub fn resolve_checkpoint(&self, id: &str) -> Option<PathBuf> {
        if id.is_empty() {
            return None;
        }
        let wanted = Path::new(id);
        self.list_checkpoints().into_iter().find_map(|c| {
            let dir = PathBuf::from(&c.checkpoint_dir);
            let listed_relative = dir.strip_prefix(&self.models_dir).ok();
            if c.checkpoint_dir == id || listed_relative == Some(wanted) {
                Some(dir)
            } else {
                None
            }
        })
    }

    pub async fn serve_checkpoint(
        &self,
        env: &TrainingEnvironment,
        checkpoint_dir: &Path,
    ) -> Result<u16, String> {
        self.stop_server()?;

        // A fine-tune is an adapter over its base model and is served by
        // mlx-lm, which loads the model on the first request, so it gets
        // longer to come up. Anything else is a pretraining checkpoint.
        let finetune =
            read_checkpoint_json(checkpoint_dir).filter(|c| c.kind.as_deref() == Some("finetune"));
        let (script, args, wait_secs): (&str, Vec<std::ffi::OsString>, u64) = match finetune {
            Some(c) => {
                let base = c
                    .base_model
                    .filter(|b| !b.is_empty())
                    .ok_or("this fine-tune does not say which base model it was trained on")?;
                let name = c.run_id.unwrap_or_else(|| "finetune".to_string());
                (
                    MLX_SERVE_LORA_PY,
                    vec![
                        "--model".into(),
                        base.into(),
                        "--adapter-path".into(),
                        checkpoint_dir.into(),
                        "--name".into(),
                        name.into(),
                    ],
                    60,
                )
            }
            None => {
                if !pretrain_can_chat(checkpoint_dir) {
                    return Err(NO_TOKENIZER.to_string());
                }
                let meta = extract_checkpoint_metadata(checkpoint_dir, &self.models_dir);
                (
                    MLX_SERVE_PY,
                    vec![
                        "--checkpoint".into(),
                        checkpoint_dir.into(),
                        "--port".into(),
                        "0".into(),
                        "--name".into(),
                        format!("{}-step{}", meta.run_id, meta.step).into(),
                    ],
                    10,
                )
            }
        };

        // A folder of its own, so the script's imports find mlx_train.py and
        // nothing is written into the checkpoint.
        let temp_script = tempfile::Builder::new()
            .prefix("zorp_mlx_serve_")
            .tempdir()
            .map_err(|e| format!("failed to create a folder for mlx_serve: {e}"))?;
        let script_path = temp_script.path().join("serve.py");
        std::fs::write(&script_path, script.as_bytes())
            .and_then(|_| std::fs::write(temp_script.path().join("mlx_train.py"), MLX_TRAIN_PY))
            .map_err(|e| format!("failed to write mlx_serve: {e}"))?;
        let py = env.python_path();

        let mut child = Command::new(py)
            .arg(&script_path)
            .args(&args)
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to start mlx_serve: {e}"))?;

        // Drain stderr in the background, keeping what it said. A start that
        // fails says why there and nowhere else, and a caller told only that
        // it timed out has nothing to act on.
        let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let draining = child.stderr.take().map(|stderr| {
            let errors = Arc::clone(&errors);
            tokio::spawn(async move {
                let mut err_reader = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = err_reader.next_line().await {
                    tracing::debug!(target: "zorp_train::registry::mlx_serve", "{line}");
                    if let Ok(mut held) = errors.lock() {
                        if held.len() < 20 {
                            held.push(line);
                        }
                    }
                }
            })
        });

        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut reader = BufReader::new(stdout).lines();

        let timeout_duration = std::time::Duration::from_secs(wait_secs);
        let wait_result = tokio::time::timeout(timeout_duration, async {
            while let Ok(Some(line)) = reader.next_line().await {
                if let Some(port_str) = line.strip_prefix("SERVER_BOUND:") {
                    if let Ok(p) = port_str.trim().parse::<u16>() {
                        return Ok(p);
                    }
                }
            }
            Err("server exited without reporting SERVER_BOUND:<port>".to_string())
        })
        .await;

        let port = match wait_result {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                let _ = child.start_kill();
                drained(draining).await;
                return Err(with_stderr(&e, &errors));
            }
            Err(_) => {
                let _ = child.start_kill();
                drained(draining).await;
                return Err(with_stderr(
                    "timeout waiting for mlx_serve to bind",
                    &errors,
                ));
            }
        };

        // Drain remaining stdout in background
        tokio::spawn(async move { while let Ok(Some(_)) = reader.next_line().await {} });

        *self.active_server.lock().map_err(|e| e.to_string())? = Some(child);
        *self.active_port.lock().map_err(|e| e.to_string())? = Some(port);
        *self.active_script.lock().map_err(|e| e.to_string())? = Some(temp_script);

        Ok(port)
    }

    pub fn stop_server(&self) -> Result<(), String> {
        let mut guard = self.active_server.lock().map_err(|e| e.to_string())?;
        if let Some(mut child) = guard.take() {
            let _ = child.start_kill();
        }
        if let Ok(mut port_guard) = self.active_port.lock() {
            *port_guard = None;
        }
        if let Ok(mut script_guard) = self.active_script.lock() {
            *script_guard = None;
        }
        Ok(())
    }
}

/// Wait, briefly, for the stderr reader to finish. The child has been killed
/// by now, so its stderr closes and the task ends; the bound is there in case
/// it does not.
async fn drained(task: Option<tokio::task::JoinHandle<()>>) {
    if let Some(task) = task {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
    }
}

/// The reason with whatever mlx_serve printed on its way out.
fn with_stderr(reason: &str, errors: &Arc<Mutex<Vec<String>>>) -> String {
    let said = errors
        .lock()
        .map(|held| held.join("; "))
        .unwrap_or_default();
    if said.is_empty() {
        reason.to_string()
    } else {
        format!("{reason}: {said}")
    }
}

fn scan_dir_for_checkpoints(
    dir: &Path,
    depth: usize,
    root_models_dir: &Path,
    out: &mut Vec<CheckpointMetadata>,
) {
    if depth > 5 {
        return;
    }

    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            // An adapter dir counts once its run finished and wrote
            // checkpoint.json; mid-run adapters have no base model on record.
            let finished_adapter =
                p.join("adapters.safetensors").exists() && p.join("checkpoint.json").exists();
            if p.join("model.safetensors").exists() || finished_adapter {
                out.push(extract_checkpoint_metadata(&p, root_models_dir));
            } else {
                scan_dir_for_checkpoints(&p, depth + 1, root_models_dir, out);
            }
        }
    }
}

fn extract_checkpoint_metadata(path: &Path, root_models_dir: &Path) -> CheckpointMetadata {
    let mut run_id = None;
    let mut step = None;
    let mut loss = None;
    let mut created_at_iso = None;
    let mut kind = None;
    let mut base_model = None;

    if let Some(cfg) = read_checkpoint_json(path) {
        run_id = cfg.run_id;
        step = cfg.step;
        loss = cfg.loss;
        created_at_iso = cfg.created_at_iso;
        kind = cfg.kind;
        base_model = cfg.base_model;
    }

    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();

    // Infer step if not in checkpoint.json
    let resolved_step = step.unwrap_or_else(|| {
        if let Some(suffix) = file_name.strip_prefix("step_") {
            suffix.parse::<usize>().unwrap_or(0)
        } else if let Some(suffix) = file_name.strip_prefix("step-") {
            suffix.parse::<usize>().unwrap_or(0)
        } else if let Some(suffix) = file_name.strip_prefix("checkpoint_") {
            suffix.parse::<usize>().unwrap_or(0)
        } else if let Some(suffix) = file_name.strip_prefix("checkpoint-") {
            suffix.parse::<usize>().unwrap_or(0)
        } else {
            file_name.parse::<usize>().unwrap_or(0)
        }
    });

    // Infer run_id if not in checkpoint.json
    let resolved_run_id = run_id.unwrap_or_else(|| {
        let is_step_or_ckpt_dir = file_name.starts_with("step_")
            || file_name.starts_with("step-")
            || file_name.starts_with("checkpoint_")
            || file_name.starts_with("checkpoint-")
            || file_name.chars().all(|c| c.is_ascii_digit());

        if is_step_or_ckpt_dir {
            if let Some(parent) = path.parent() {
                let p_name = parent
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                if p_name == "checkpoints" {
                    if let Some(grandparent) = parent.parent() {
                        return grandparent
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or(file_name.clone());
                    }
                } else if parent != root_models_dir && !p_name.is_empty() {
                    return p_name;
                }
            }
        }
        file_name
    });

    CheckpointMetadata {
        run_id: resolved_run_id,
        step: resolved_step,
        loss: loss.unwrap_or(0.0),
        checkpoint_dir: path.to_string_lossy().to_string(),
        created_at_iso: created_at_iso.unwrap_or_else(|| "2026-09-14T00:00:00Z".to_string()),
        can_chat: kind.as_deref() == Some("finetune") || pretrain_can_chat(path),
        kind: kind.unwrap_or_else(|| "pretrain".to_string()),
        base_model,
    }
}
