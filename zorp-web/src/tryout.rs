//! "Test this model": `zorp-agent tryout` from the browser (ADR 0168).
//!
//! This module runs nothing of its own. The tasks, the grading, the report
//! and the block a person pastes are `zorp_agent::tryout`, the same code the
//! terminal command runs, called through its `run_all`. What is here is the
//! part a server adds: one run at a time, a way to stop it, and somewhere to
//! read the result.
//!
//! Three rules:
//!
//! - The report and its text are passed through as the library made them.
//!   They are already safe to paste, and rebuilding them here is how a URL
//!   would get out. Nothing in a response or a frame names the base URL or
//!   the key, and nothing here writes to stderr.
//! - A task the run never reached is not in the report. The response carries
//!   the names that were asked for, so a page can show those as not run
//!   rather than leave them out or call them fails.
//! - A person starts a run. No tool does; `no_tool_starts_a_tryout` in
//!   `zorp-agent/src/agent.rs` says so.

use crate::state::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use zorp_agent::tryout::{self, Progress, Report, RunResult};

/// The CLI's defaults, so a run from the button and a run from the terminal
/// mean the same thing.
const TIMEOUT_SECS: u64 = 300;
const MAX_STEPS: usize = 20;

/// The one tryout this server may have going, and how the last one ended.
pub struct Job {
    state: Mutex<JobState>,
    /// Nudges for whoever is watching. No backlog: `GET /api/tryout` is the
    /// state, and a frame only says it changed.
    tx: broadcast::Sender<Value>,
    /// Where `zorp-agent` is, when the embedder or a test knows. Otherwise it
    /// is looked for beside this program and then on `PATH`.
    exe: Option<PathBuf>,
}

#[derive(Default)]
struct JobState {
    running: bool,
    cancel: Arc<AtomicBool>,
    run: Option<Run>,
}

/// One run, in progress or finished. Lost when the server stops: the CLI
/// keeps dated files, this keeps the last one in memory.
#[derive(Clone)]
struct Run {
    /// The task names asked for, in the order they run.
    tasks: Vec<String>,
    full: bool,
    timeout_secs: u64,
    current: Option<String>,
    runs: Vec<RunResult>,
    cancelled: bool,
    report: Option<Report>,
}

impl Default for Job {
    fn default() -> Self {
        Job {
            state: Mutex::default(),
            tx: broadcast::channel(64).0,
            exe: None,
        }
    }
}

impl Job {
    pub fn with_exe(exe: PathBuf) -> Self {
        Job {
            exe: Some(exe),
            ..Job::default()
        }
    }

    pub fn running(&self) -> bool {
        self.state.lock().unwrap().running
    }

    fn agent_binary(&self) -> Option<PathBuf> {
        if let Some(exe) = &self.exe {
            return exe.is_file().then(|| exe.clone());
        }
        let name = format!("zorp-agent{}", std::env::consts::EXE_SUFFIX);
        let beside = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join(&name)));
        let on_path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .map(|dir| dir.join(&name));
        beside.into_iter().chain(on_path).find(|p| p.is_file())
    }
}

const NO_BINARY: &str = "The zorp-agent program was not found beside this one or on PATH, \
so the test cannot run from here. Install zorp-agent, or run `zorp-agent tryout` in a terminal.";

/// A refusal is one plain sentence, the way `no workspace chosen` is, so
/// both clients can show the body as it is.
fn refuse(status: StatusCode, message: &str) -> Response {
    (status, message.to_string()).into_response()
}

/// `GET /api/tryout`: what a run would be, and the run in progress or the
/// last one finished.
pub async fn status(State(state): State<AppState>) -> Json<Value> {
    let job = &state.tryout;
    let (asked, model, configured) = {
        let settings = state.settings.lock().unwrap();
        let effective = settings.effective_model();
        (
            sandbox_asked(&settings),
            tryout::model_label(&effective.model),
            effective.configured,
        )
    };
    let sandbox = tryout::sandbox_for(asked);
    let available = job.agent_binary().is_some();
    let guard = job.state.lock().unwrap();
    let run = guard.run.as_ref().map(|run| {
        json!({
            "running": guard.running,
            "tasks": run.tasks,
            "full": run.full,
            "timeout_secs": run.timeout_secs,
            "current": run.current,
            "cancelled": run.cancelled,
            // The finished report's rows once there is one, so the two can
            // never disagree.
            "runs": run.report.as_ref().map_or(&run.runs, |r| &r.runs),
            "report": run.report,
            "text": run.report.as_ref().map(tryout::render),
        })
    });
    Json(json!({
        "available": available,
        "unavailable_reason": (!available).then_some(NO_BINARY),
        "configured": configured,
        "model": model,
        "catalogue": tryout::TASKS.iter().map(|t| t.id).collect::<Vec<_>>(),
        "quick": tryout::QUICK,
        "timeout_secs": TIMEOUT_SECS,
        "max_steps": MAX_STEPS,
        "sandbox": sandbox,
        "running": guard.running,
        "run": run,
    }))
}

/// The sandbox mode the person chose, or `None` when they chose nothing and
/// the tryout picks its own default. Read under the settings lock;
/// `tryout::sandbox_for` runs `srt` to see if it is there, so it is called
/// after the lock is gone.
fn sandbox_asked(settings: &crate::settings::SettingsState) -> Option<String> {
    let (mode, source) = settings.sandbox_resolved();
    (source != crate::settings::Source::Default).then_some(mode)
}

#[derive(Deserialize, Default)]
pub struct StartBody {
    /// Every task rather than the quick subset.
    #[serde(default)]
    pub full: bool,
    /// Seconds one task may take. The CLI's `--timeout`.
    pub timeout_secs: Option<u64>,
}

/// `POST /api/tryout/start`. Answers once the run has begun, not when it
/// ends: progress is on `/api/tryout/events` and the result on
/// `GET /api/tryout`.
pub async fn start(State(state): State<AppState>, Json(body): Json<StartBody>) -> Response {
    let job = state.tryout.clone();
    let (effective, asked) = {
        let settings = state.settings.lock().unwrap();
        (settings.effective_model(), sandbox_asked(&settings))
    };
    let sandbox = tryout::sandbox_for(asked);
    if effective.model.trim().is_empty() {
        return refuse(StatusCode::CONFLICT, "No model is set. Connect one first.");
    }
    let Some(exe) = job.agent_binary() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, NO_BINARY);
    };
    let names: Vec<String> = if body.full {
        Vec::new()
    } else {
        tryout::QUICK.iter().map(|n| n.to_string()).collect()
    };
    let tasks = match tryout::select(&names) {
        Ok(tasks) => tasks,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, &e),
    };
    let timeout_secs = body.timeout_secs.unwrap_or(TIMEOUT_SECS).clamp(1, 3600);
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = job.state.lock().unwrap();
        if guard.running {
            return refuse(
                StatusCode::CONFLICT,
                "A test is already running. Wait for it or cancel it.",
            );
        }
        guard.running = true;
        guard.cancel = cancel.clone();
        guard.run = Some(Run {
            tasks: tasks.iter().map(|t| t.id.to_string()).collect(),
            full: body.full,
            timeout_secs,
            current: None,
            runs: Vec::new(),
            cancelled: false,
            report: None,
        });
    }
    let options = tryout::Options {
        base_url: effective.base_url,
        model: effective.model,
        provider: effective.provider.name(),
        sandbox,
        max_steps: MAX_STEPS,
        timeout: Duration::from_secs(timeout_secs),
        api_key: effective.api_key,
    };
    let total = tasks.len();
    let _ = job
        .tx
        .send(json!({ "type": "tryout_started", "total": total }));
    std::thread::spawn(move || {
        let report = tryout::run_all(&exe, &tasks, 1, &options, &cancel, |progress| {
            let mut guard = job.state.lock().unwrap();
            let Some(run) = guard.run.as_mut() else {
                return;
            };
            let frame = match progress {
                Progress::Started { index, total, task } => {
                    run.current = Some(task.to_string());
                    json!({ "type": "tryout_task_started", "task": task, "index": index, "total": total })
                }
                Progress::Finished(result) => {
                    run.current = None;
                    run.runs.push(result.clone());
                    json!({ "type": "tryout_task_finished", "run": result })
                }
            };
            drop(guard);
            let _ = job.tx.send(frame);
        });
        let mut guard = job.state.lock().unwrap();
        guard.running = false;
        if let Some(run) = guard.run.as_mut() {
            run.cancelled = cancel.load(Ordering::SeqCst);
            run.current = None;
            run.report = Some(report);
        }
        drop(guard);
        let _ = job.tx.send(json!({ "type": "tryout_done" }));
    });
    (StatusCode::ACCEPTED, Json(json!({ "total": total }))).into_response()
}

/// `POST /api/tryout/cancel`. Raises the flag the library polls, which kills
/// the running task's whole process group within a moment. The tasks
/// already finished keep their results.
pub async fn cancel(State(state): State<AppState>) -> Response {
    let guard = state.tryout.state.lock().unwrap();
    if !guard.running {
        return refuse(StatusCode::CONFLICT, "No test is running.");
    }
    guard.cancel.store(true, Ordering::SeqCst);
    Json(json!({ "cancelling": true })).into_response()
}

/// `GET /api/tryout/events`: one frame whenever a run starts, a task starts
/// or finishes, or the run ends. The shape `/api/dev/train/stream` has.
pub async fn events(
    State(state): State<AppState>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let stream = BroadcastStream::new(state.tryout.tx.subscribe())
        .filter_map(|frame| frame.ok().map(|f| Ok(Event::default().data(f.to_string()))));
    Sse::new(stream).keep_alive(KeepAlive::default())
}
