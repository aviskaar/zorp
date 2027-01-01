//! The Assistant's routes and its scheduler (ADR 0159).
//!
//! The thread is the ordinary session [`SESSION_ID`]: typing in it is
//! `POST /api/sessions/assistant/turn` like any other conversation. What is
//! here is the part no other conversation has: the task list, the jobs, the
//! pings, and the loop that starts a job's run when it comes due.

use crate::state::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use zorp_agent::assistant::{self, SESSION_ID};

/// How often the scheduler looks for due jobs.
const TICK_SECS: u64 = 30;

/// Make sure the pinned session exists in this process, so the event stream
/// and the turn route find it before its first message.
pub fn ensure_session(state: &AppState) {
    if state.get(SESSION_ID).is_none() {
        state.create(SESSION_ID);
    }
}

/// Anthropic's `max_tokens` for a summary call. The summary is asked for in
/// 120 words and `summary::MAX_CHARS` is the real bound.
const SUMMARY_MAX_TOKENS: u32 = 1024;

/// Bring the thread's running summary up to date, on its own thread, after a
/// turn has ended (ADR 0178). Does nothing for any other conversation, and
/// nothing until enough is new. Every failure keeps the old summary.
pub fn spawn_summary(session_id: &str, settings: crate::state::SettingsHandle) {
    // One at a time: with a slow model, a few quick turns would otherwise
    // each ask about the same messages.
    static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if session_id != SESSION_ID {
        return;
    }
    std::thread::spawn(move || {
        let Ok(_busy) = BUSY.try_lock() else {
            return None;
        };
        let store = zorp_agent::Store::open_default().ok()?;
        zorp_agent::summary::refresh_in(&store, SESSION_ID, |messages| {
            crate::title::ask(&settings, SESSION_ID, messages, SUMMARY_MAX_TOKENS)
        })
    });
}

/// Everything the tab draws besides the thread itself.
pub async fn get(State(state): State<AppState>) -> impl IntoResponse {
    ensure_session(&state);
    let running = state
        .get(SESSION_ID)
        .map(|s| s.lock().unwrap().running)
        .unwrap_or(false);
    let (book, summary) = tokio::task::spawn_blocking(|| {
        let summary = zorp_agent::Store::open_default()
            .and_then(|s| s.session_summary(SESSION_ID))
            .ok()
            .flatten()
            .map(|(text, _)| text);
        (assistant::load(), summary)
    })
    .await
    .unwrap_or_default();
    Json(json!({
        "session_id": SESSION_ID,
        "running": running,
        "workspace": state.workspace_root().is_some(),
        "now": assistant::now(),
        "summary": summary,
        "tasks": book.tasks,
        "jobs": book.jobs.iter().map(|j| json!({
            "id": j.id,
            "prompt": j.prompt,
            "schedule": j.schedule,
            "describe": j.schedule.describe(),
            "remind": j.remind,
            "next_run": j.next_run,
            "last_run": j.last_run,
        })).collect::<Vec<_>>(),
        "pings": book.pings,
    }))
}

fn refused(e: String) -> axum::response::Response {
    (StatusCode::NOT_FOUND, e).into_response()
}

pub async fn cancel_job(Path(id): Path<u64>) -> impl IntoResponse {
    match assistant::update(|b| b.cancel_job(id)) {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => refused(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

#[derive(Deserialize)]
pub struct TaskBody {
    done: bool,
}

pub async fn set_task(Path(id): Path<u64>, Json(body): Json<TaskBody>) -> impl IntoResponse {
    match assistant::update(|b| b.set_task_done(id, body.done)) {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => refused(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

pub async fn delete_task(Path(id): Path<u64>) -> impl IntoResponse {
    match assistant::update(|b| b.remove_task(id)) {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => refused(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

/// The scheduler. Runs while the server does, which in the Mac app means
/// while Zorp is open. With no jobs it reads one small file every tick and
/// does nothing else.
pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(TICK_SECS));
        // The job whose run is going now, to ping when it ends.
        let mut running: Option<Running> = None;
        loop {
            ticker.tick().await;
            let st = state.clone();
            running = tokio::task::spawn_blocking(move || tick(&st, running))
                .await
                .unwrap_or(None);
        }
    });
}

/// A scheduled run in progress, and whether its wait for approval has
/// been pinged yet.
struct Running {
    job: assistant::Job,
    asked: bool,
}

/// One pass. Returns the job still running, if any.
fn tick(state: &AppState, mut running: Option<Running>) -> Option<Running> {
    let now = assistant::now();
    ensure_session(state);
    let session = state.get(SESSION_ID)?;
    let (busy, waiting) = {
        let s = session.lock().unwrap();
        (
            s.running,
            s.approver.as_ref().is_some_and(|a| a.is_waiting()),
        )
    };

    // An unattended run stopped for a person: say so once. Nobody answering
    // is a no after the approval timeout, so the thread never stays stuck.
    if let Some(r) = running.as_mut() {
        if busy && waiting && !r.asked {
            r.asked = true;
            let minutes = crate::approval::APPROVAL_TIMEOUT.as_secs() / 60;
            let _ = assistant::update(|b| {
                b.ping(
                    format!(
                        "Job #{} needs your approval in the Assistant tab (declined in {minutes} min): {}",
                        r.job.id, r.job.prompt
                    ),
                    Some(r.job.id),
                    now,
                )
            });
        }
    }

    // A job's run ended since the last tick: say how it went.
    if !busy {
        if let Some(Running { job, .. }) = running.take() {
            let status = zorp_agent::Store::open_default()
                .ok()
                .and_then(|s| s.session_status(SESSION_ID).ok().flatten())
                .unwrap_or_else(|| "done".into());
            let word = match status.as_str() {
                "error" => "failed",
                "cancelled" => "was stopped",
                "step-limit" | "repeated" | "blocked" | "unverified" => "stopped early",
                _ => "finished",
            };
            let _ = assistant::update(|b| {
                b.ping(
                    format!("Job #{} {word}: {}", job.id, job.prompt),
                    Some(job.id),
                    now,
                )
            });
        }
    }

    // Reminders need no model and no free thread.
    let _ = assistant::update(|b| {
        while let Some(job) = b.take_due(now, true) {
            b.ping(format!("Reminder: {}", job.prompt), Some(job.id), now);
        }
    });

    // A run waits for the thread to be free; it never interleaves.
    if busy || running.is_some() {
        return running;
    }
    // With no model set up the run itself fails, and the ping after it
    // says so. With no workspace a turn cannot start at all.
    let workspace = state.workspace_root();
    let job = assistant::update(|b| {
        let job = b.take_due(now, false)?;
        if workspace.is_none() {
            b.ping(
                format!(
                    "Job #{} skipped, no workspace is chosen: {}",
                    job.id, job.prompt
                ),
                Some(job.id),
                now,
            );
            return None;
        }
        Some(job)
    })
    .ok()
    .flatten()?;
    let workspace = workspace?;

    #[cfg(feature = "recall")]
    let recall_indexer = state.recall_indexer.clone();
    #[cfg(not(feature = "recall"))]
    let recall_indexer = ();
    crate::turn::spawn_turn(
        session,
        SESSION_ID.to_string(),
        assistant::scheduled_message(&job),
        Vec::new(),
        false,
        None,
        None,
        workspace,
        state.settings.clone(),
        state.own_port,
        recall_indexer,
    );
    Some(Running { job, asked: false })
}
