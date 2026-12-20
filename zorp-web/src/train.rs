//! Developer Mode pretraining and local MLX supervision API.

use axum::extract::{Path as AxumPath, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::Json;
use axum::routing::{get, post};
use axum::Router;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use zorp_train::environment::TrainingEnvironment;
use zorp_train::manifest::{TokenizerConfig, TrainingJobConfig};
use zorp_train::recipe::{builtin_recipes, calculate_parameters};
use zorp_train::registry::ModelRegistry;
use zorp_train::supervisor::TrainingSupervisor;

pub struct DevState {
    pub env: TrainingEnvironment,
    pub supervisor: TrainingSupervisor,
    pub registry: ModelRegistry,
}

impl Default for DevState {
    fn default() -> Self {
        let env_dir = TrainingEnvironment::default_dir();
        let models_dir = env_dir
            .parent()
            .unwrap_or(&env_dir)
            .join("training")
            .join("models");
        Self {
            env: TrainingEnvironment::new(env_dir),
            supervisor: TrainingSupervisor::new(),
            registry: ModelRegistry::new(models_dir),
        }
    }
}

pub fn router<S>(state: Arc<DevState>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/status", get(get_status))
        .route("/environment/setup", post(setup_environment))
        .route("/recipes", get(get_recipes))
        .route("/tokenizer/train", post(train_tokenizer))
        .route("/tokenizer/inspect", post(inspect_tokenizer))
        .route("/train/start", post(start_train))
        .route("/train/pause", post(pause_train))
        .route("/train/resume", post(resume_train))
        .route("/train/stop", post(stop_train))
        .route("/models", get(list_models))
        .route("/models/:id/serve", post(serve_model))
        .route("/train/stream", get(train_stream))
        // RL Studio: the work log a person's feedback builds, the dataset it
        // becomes, and the fine-tune round that trains on it.
        .route("/worklog", get(list_worklog).post(record_worklog))
        .route("/worklog/:id/feedback", post(worklog_feedback))
        .route("/dataset/preview", post(dataset_preview))
        .route("/finetune/start", post(start_finetune))
        .with_state(state)
}

/// Record one work-log entry. A person's feedback action is what calls this;
/// no model reaches it. The answer is stored verbatim and labelled
/// model-authored wherever it surfaces; it never reaches `messages`, the
/// recall index, or the memory block (ADR 0063).
async fn record_worklog(Json(body): Json<serde_json::Value>) -> Json<serde_json::Value> {
    let field = |k: &str| {
        body.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let tool_calls: Vec<zorp_agent::WorkLogToolCall> = body
        .get("tool_calls")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let entry = zorp_agent::WorkLogEntry {
        id: zorp_agent::new_session_id(),
        session_id: field("session_id"),
        model: field("model"),
        prompt: field("prompt"),
        answer: field("answer"),
        tool_calls,
    };
    let store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return Json(serde_json::json!({ "status": "error", "error": e.to_string() })),
    };
    match store.record_work_log(&entry) {
        Ok(()) => Json(serde_json::json!({ "status": "ok", "id": entry.id })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e.to_string() })),
    }
}

/// Set the person's thumbs and/or edited "better answer" on an entry.
async fn worklog_feedback(
    AxumPath(id): AxumPath<String>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let feedback = body.get("feedback").and_then(|v| v.as_str());
    let edited = body.get("edited_answer").and_then(|v| v.as_str());
    let store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return Json(serde_json::json!({ "status": "error", "error": e.to_string() })),
    };
    match store.set_work_log_feedback(&id, feedback, edited) {
        Ok(()) => Json(serde_json::json!({ "status": "ok" })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e.to_string() })),
    }
}

/// The work log and its counts, for the RL Studio page to read before
/// building a dataset.
async fn list_worklog() -> Json<serde_json::Value> {
    let store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return Json(serde_json::json!({ "status": "error", "error": e.to_string() })),
    };
    let rows = store.list_work_log(500).unwrap_or_default();
    let counts = store.work_log_counts().unwrap_or_default();
    Json(serde_json::json!({ "status": "ok", "counts": counts, "rows": rows }))
}

/// Build the SFT and preference datasets from the work log, so the person can
/// read every row before training on any of it. Nothing is written or
/// trained here; this only previews.
async fn dataset_preview() -> Json<serde_json::Value> {
    let store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return Json(serde_json::json!({ "status": "error", "error": e.to_string() })),
    };
    let rows = store.list_work_log(100_000).unwrap_or_default();
    let build = zorp_agent::rl_dataset::build(&rows);
    Json(serde_json::json!({
        "status": "ok",
        "sft_count": build.sft_count(),
        "preference_count": build.preference_count(),
        "sft": build.sft,
        "preference": build.preference,
    }))
}

/// Start a fine-tune round over a dataset built from the work log. The
/// dataset is written to disk first and its path handed to the supervisor,
/// never guessed; a build with no examples refuses rather than training on
/// nothing.
async fn start_finetune(
    State(state): State<Arc<DevState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    use zorp_train::manifest::FineTuneJobConfig;
    let config: FineTuneJobConfig = match body.get("config") {
        Some(c) => match serde_json::from_value(c.clone()) {
            Ok(cfg) => cfg,
            Err(e) => {
                return Json(serde_json::json!({
                    "status": "error",
                    "error": format!("invalid fine-tune config: {e}")
                }))
            }
        },
        None => return Json(serde_json::json!({ "status": "error", "error": "missing config" })),
    };
    let run_dir = run_dir_for(&state, &body, &config.run_id);
    // The rows come from the current work log, so a run trains on what the page
    // showed, or from files the person named (ADR 0156). Either way they are
    // written under the run directory before anything starts.
    let external = body.get("external_dataset").and_then(|v| v.as_str());
    let external_val = body.get("external_val_dataset").and_then(|v| v.as_str());
    let loaded = match (external, external_val) {
        (None, Some(_)) => Err("external_val_dataset needs external_dataset".to_string()),
        (Some(train), val) => load_external(Path::new(train)).and_then(|train| {
            let val = val.map(|v| load_external(Path::new(v))).transpose()?;
            Ok((train, val.map(|(jsonl, _)| jsonl)))
        }),
        (None, None) => from_work_log(&config.method).map(|train| (train, None)),
    };
    let ((jsonl, count), val_jsonl) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => return Json(serde_json::json!({ "status": "error", "error": e })),
    };
    if let Err(e) = std::fs::create_dir_all(&run_dir) {
        return Json(serde_json::json!({ "status": "error", "error": e.to_string() }));
    }
    let mut config = config;
    let dataset_path = run_dir.join("dataset.jsonl");
    if let Err(e) = std::fs::write(&dataset_path, jsonl) {
        return Json(serde_json::json!({ "status": "error", "error": e.to_string() }));
    }
    config.dataset_path = dataset_path.to_string_lossy().into_owned();
    // Like dataset_path, a path named inside the config is never used.
    config.val_dataset_path = String::new();
    if let Some(jsonl) = val_jsonl {
        let path = run_dir.join("val_dataset.jsonl");
        if let Err(e) = std::fs::write(&path, jsonl) {
            return Json(serde_json::json!({ "status": "error", "error": e.to_string() }));
        }
        config.val_dataset_path = path.to_string_lossy().into_owned();
    }
    match state
        .supervisor
        .start_finetune(&state.env, &config, &run_dir)
        .await
    {
        Ok(_) => Json(serde_json::json!({
            "status": "ok",
            "dataset_path": config.dataset_path,
            "examples": count,
            "source": if external.is_some() { "external" } else { "work_log" }
        })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

/// Where a run writes. A run the request does not place at an absolute path
/// goes under the model registry, as `<models>/<run_id>`, so what it saves is
/// listed and can be served. Never relative to the server's working
/// directory: an app opened from Finder works in `/`, which is read-only.
/// Only the last component of `run_id` is used, so it cannot walk out.
fn run_dir_for(state: &DevState, body: &serde_json::Value, run_id: &str) -> PathBuf {
    match body
        .get("run_dir")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
    {
        Some(dir) if dir.is_absolute() => dir,
        _ => {
            let name = Path::new(run_id)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "run".to_string());
            state.registry.models_dir().join(name)
        }
    }
}

/// The work log's examples for `method`, as JSONL and a row count.
fn from_work_log(method: &str) -> Result<(String, usize), String> {
    let store = zorp_agent::Store::open_default().map_err(|e| e.to_string())?;
    let rows = store.list_work_log(100_000).unwrap_or_default();
    let build = zorp_agent::rl_dataset::build(&rows);
    let examples = if method == "dpo" {
        serde_json::to_value(&build.preference).unwrap_or_default()
    } else {
        serde_json::to_value(&build.sft).unwrap_or_default()
    };
    let lines: Vec<String> = examples
        .as_array()
        .map(|a| a.iter().map(|row| format!("{row}\n")).collect())
        .unwrap_or_default();
    if lines.is_empty() {
        return Err("no examples to fine-tune on: give feedback on some answers first".into());
    }
    Ok((lines.concat(), lines.len()))
}

/// A person-supplied JSONL, unchanged, and its row count. Every row must be
/// chat `messages` ending in an assistant answer, or a `prompt` and
/// `completion`. Errors name the line, never
/// its contents.
fn load_external(path: &Path) -> Result<(String, usize), String> {
    let name = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {name}: {e}"))?;
    let mut count = 0;
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let row: serde_json::Value = serde_json::from_str(line)
            .map_err(|_| format!("{name} line {}: not JSON", index + 1))?;
        let chat = row["messages"]
            .as_array()
            .and_then(|m| m.last())
            .is_some_and(|m| m["role"] == "assistant" && m["content"].is_string());
        let pair = row["prompt"].is_string() && row["completion"].is_string();
        if !chat && !pair {
            return Err(format!(
                "{name} line {}: needs messages ending in an answer, or prompt and completion",
                index + 1
            ));
        }
        count += 1;
    }
    if count == 0 {
        return Err(format!("{name} has no rows"));
    }
    Ok((text, count))
}

async fn get_status(State(state): State<Arc<DevState>>) -> Json<serde_json::Value> {
    let s = state.env.status();
    Json(serde_json::json!({
        "environment_status": s,
        "python_path": state.env.python_path(),
    }))
}

async fn setup_environment(State(state): State<Arc<DevState>>) -> Json<serde_json::Value> {
    let res = tokio::task::spawn_blocking(move || state.env.bootstrap())
        .await
        .unwrap_or_else(|e| Err(format!("task join error: {e}")));
    match res {
        Ok(()) => Json(serde_json::json!({ "status": "ok" })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

async fn get_recipes() -> Json<serde_json::Value> {
    let recipes = builtin_recipes();
    let breakdown = calculate_parameters(&recipes[0]);
    Json(serde_json::json!({
        "recipes": recipes,
        "default_breakdown": breakdown,
    }))
}

async fn inspect_tokenizer(
    State(state): State<Arc<DevState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let text = body.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let path = PathBuf::from(
        body.get("tokenizer_dir")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    match zorp_train::tokenizer::inspect_tokens(&state.env, &path, text) {
        Ok(res) => Json(serde_json::json!({ "result": res })),
        Err(e) => Json(serde_json::json!({ "error": e })),
    }
}

async fn train_tokenizer(
    State(state): State<Arc<DevState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let dataset = PathBuf::from(
        body.get("dataset_path")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let output = PathBuf::from(
        body.get("output_dir")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );
    let config: TokenizerConfig = match body.get("config") {
        Some(c) => match serde_json::from_value(c.clone()) {
            Ok(cfg) => cfg,
            Err(e) => {
                return Json(
                    serde_json::json!({ "status": "error", "error": format!("invalid tokenizer config: {e}") }),
                )
            }
        },
        None => TokenizerConfig {
            name: "default".to_string(),
            vocab_size: 4096,
            special_tokens: vec![
                "<|endoftext|>".to_string(),
                "<|im_start|>".to_string(),
                "<|im_end|>".to_string(),
                "<|pad|>".to_string(),
            ],
            keep_combining_marks: false,
        },
    };
    let res = tokio::task::spawn_blocking(move || {
        zorp_train::tokenizer::train_tokenizer(&state.env, &config, &dataset, &output)
    })
    .await
    .unwrap_or_else(|e| Err(format!("task join error: {e}")));
    match res {
        Ok(()) => Json(serde_json::json!({ "status": "ok" })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

async fn start_train(
    State(state): State<Arc<DevState>>,
    Json(body): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let mut config: TrainingJobConfig = match body.get("config") {
        Some(c) => match serde_json::from_value(c.clone()) {
            Ok(cfg) => cfg,
            Err(e) => {
                return Json(
                    serde_json::json!({ "status": "error", "error": format!("invalid training job config: {e}") }),
                )
            }
        },
        None => return Json(serde_json::json!({ "status": "error", "error": "missing config" })),
    };
    let run_dir = run_dir_for(&state, &body, &config.run_id);
    // A resume names a checkpoint the registry listed, the same rule serving
    // one follows: the request's string is looked up, never used as a path,
    // so it cannot point the run at weights outside the models directory.
    if let Some(id) = config.resume_from.take() {
        let Some(dir) = state.registry.resolve_checkpoint(&id) else {
            return Json(serde_json::json!({ "status": "error", "error": NO_SUCH_CHECKPOINT }));
        };
        config.resume_from = Some(dir.to_string_lossy().into_owned());
    }
    if let Some(id) = config.init_from.take() {
        let Some(dir) = state.registry.resolve_checkpoint(&id) else {
            return Json(serde_json::json!({ "status": "error", "error": NO_SUCH_CHECKPOINT }));
        };
        config.init_from = Some(dir.to_string_lossy().into_owned());
    }
    // A client that sends only the recipe's name (the Mac app) gets the
    // recipe of that name; an unknown name is refused rather than starting a
    // run that dies on a missing field.
    let recipe = match body.get("recipe").cloned() {
        Some(recipe) => recipe,
        None => match builtin_recipes()
            .into_iter()
            .find(|r| r.name == config.recipe_name)
        {
            Some(recipe) => serde_json::to_value(recipe).unwrap_or_default(),
            None => {
                return Json(serde_json::json!({
                "status": "error",
                    "error": format!("no recipe named {:?}", config.recipe_name)
                }))
            }
        },
    };
    match state
        .supervisor
        .start_job(&state.env, &config, &run_dir, recipe)
        .await
    {
        Ok(_) => Json(serde_json::json!({ "status": "ok" })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

async fn pause_train(State(state): State<Arc<DevState>>) -> Json<serde_json::Value> {
    match state.supervisor.pause() {
        Ok(()) => Json(serde_json::json!({ "status": "ok" })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

async fn resume_train(State(state): State<Arc<DevState>>) -> Json<serde_json::Value> {
    match state.supervisor.resume() {
        Ok(()) => Json(serde_json::json!({ "status": "ok" })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

async fn stop_train(State(state): State<Arc<DevState>>) -> Json<serde_json::Value> {
    match state.supervisor.stop() {
        Ok(()) => Json(serde_json::json!({ "status": "ok" })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

async fn list_models(State(state): State<Arc<DevState>>) -> Json<serde_json::Value> {
    let models = state.registry.list_checkpoints();
    Json(serde_json::json!({ "models": models }))
}

/// What a request naming a checkpoint the registry never listed gets.
const NO_SUCH_CHECKPOINT: &str = "no such checkpoint in the registry";

/// Serve a checkpoint the registry listed, and only one it listed.
///
/// The id is resolved by looking it up in the listing rather than by
/// joining it onto the models directory. Serving starts a Python process
/// pointed at the directory, so a joined id would let `../` walk out of
/// the models directory and an id taken as a path would let an absolute
/// one skip it altogether, which is a request choosing what this machine
/// runs inference over.
async fn serve_model(
    State(state): State<Arc<DevState>>,
    AxumPath(id): AxumPath<String>,
) -> Json<serde_json::Value> {
    let Some(p) = state.registry.resolve_checkpoint(&id) else {
        return Json(serde_json::json!({ "status": "error", "error": NO_SUCH_CHECKPOINT }));
    };
    // The name chat sends as the model: a fine-tune answers only to its run
    // id, while the pretraining server takes any name.
    let model = state
        .registry
        .list_checkpoints()
        .into_iter()
        .find(|c| Path::new(&c.checkpoint_dir) == p)
        .map(|c| match c.kind.as_str() {
            "finetune" => c.run_id,
            _ => format!("{}-step{}", c.run_id, c.step),
        });
    match state.registry.serve_checkpoint(&state.env, &p).await {
        Ok(port) => Json(serde_json::json!({
            "status": "ok",
            "port": port,
            "base_url": format!("http://127.0.0.1:{port}/v1"),
            "model": model,
        })),
        Err(e) => Json(serde_json::json!({ "status": "error", "error": e })),
    }
}

async fn train_stream(
    State(state): State<Arc<DevState>>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let rx = state.supervisor.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|res| {
        res.ok().and_then(|event| {
            serde_json::to_string(&event)
                .ok()
                .map(|data| Ok(Event::default().data(data)))
        })
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
