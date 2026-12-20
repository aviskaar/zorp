//! The Assistant: one long-running conversation with a task list, scheduled
//! jobs and pings (ADR 0158).
//!
//! This module is the part both the tools and the server read: a small JSON
//! file beside the session store holding the person's tasks, the jobs
//! waiting to run, and the pings the app turns into notifications. The
//! thread itself is an ordinary session with a fixed id, [`SESSION_ID`], so
//! it rides the same turn, store, compaction and event-stream paths every
//! conversation does.
//!
//! Three rules shape it.
//!
//! - A job's prompt can be written by a model, through the `schedule` tool,
//!   so it is labelled as such when it reaches the thread, and `schedule` is
//!   gated at Ask: a person sees and approves every job before it exists.
//! - The scheduler runs a job, it never widens what a run may do. A
//!   scheduled turn goes through the same policy and approver as a typed
//!   one, so a call that needs approval waits for a person and is denied
//!   when nobody answers.
//! - Missed slots collapse. A job that came due while the app was closed
//!   runs once when it next can, never once per missed slot.

use crate::tools::{Context, Tool, ToolError, ToolOutput, ToolResult};
use chrono::{Local, NaiveDateTime, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The one conversation the Assistant tab shows.
pub const SESSION_ID: &str = "assistant";

/// The shortest interval a repeating job may have. A job that fires every
/// minute is a model loop on a timer, not an assistant.
pub const MIN_EVERY_MINUTES: u32 = 5;

/// How many jobs may wait at once. A cap, so a run that keeps scheduling
/// cannot grow the list without bound.
pub const MAX_JOBS: usize = 50;

/// How many pings are kept. Older ones fall off the front.
pub const MAX_PINGS: usize = 100;

const TASK_TEXT_MAX: usize = 500;
const PROMPT_MAX: usize = 2_000;

/// When a job runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    /// Once, at a unix time in seconds.
    Once { at: i64 },
    /// Every N minutes, counted from the last run.
    Every { minutes: u32 },
    /// Every day at a local `HH:MM`.
    Daily { time: String },
}

impl Schedule {
    /// The first time at or after `now` this schedule wants to run, or
    /// `None` for a one-shot that has already passed.
    pub fn next_after(&self, now: i64) -> Option<i64> {
        match self {
            Schedule::Once { at } => Some(*at),
            Schedule::Every { minutes } => Some(now + i64::from(*minutes) * 60),
            Schedule::Daily { time } => {
                let t = parse_hhmm(time)?;
                let now_local = Local.timestamp_opt(now, 0).single()?;
                let today = now_local.date_naive().and_time(t);
                let mut at = Local.from_local_datetime(&today).earliest()?.timestamp();
                if at <= now {
                    let tomorrow = today + chrono::Duration::days(1);
                    at = Local.from_local_datetime(&tomorrow).earliest()?.timestamp();
                }
                Some(at)
            }
        }
    }

    /// A short phrase for a list: "once at 2026-12-20 17:00", "every 30 min",
    /// "daily at 08:00".
    pub fn describe(&self) -> String {
        match self {
            Schedule::Once { at } => format!("once at {}", local_label(*at)),
            Schedule::Every { minutes } => format!("every {minutes} min"),
            Schedule::Daily { time } => format!("daily at {time}"),
        }
    }
}

fn parse_hhmm(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

/// A unix time as local `YYYY-MM-DD HH:MM`.
pub fn local_label(at: i64) -> String {
    Local
        .timestamp_opt(at, 0)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| at.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: u64,
    pub text: String,
    pub done: bool,
    pub created: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    /// What the run is asked to do, or, for a reminder, what the ping says.
    pub prompt: String,
    pub schedule: Schedule,
    /// A reminder pings and runs no model. Works with no model set up.
    #[serde(default)]
    pub remind: bool,
    pub next_run: i64,
    #[serde(default)]
    pub last_run: Option<i64>,
    pub created: i64,
}

/// Something the app should tell the person about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ping {
    pub id: u64,
    pub at: i64,
    pub text: String,
    #[serde(default)]
    pub job_id: Option<u64>,
}

/// Everything the Assistant keeps between launches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    #[serde(default)]
    pub next_id: u64,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub jobs: Vec<Job>,
    #[serde(default)]
    pub pings: Vec<Ping>,
}

impl Book {
    fn fresh_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn add_task(&mut self, text: &str, now: i64) -> Result<Task, String> {
        let text = clean(text, TASK_TEXT_MAX);
        if text.is_empty() {
            return Err("a task needs some text".into());
        }
        let task = Task {
            id: self.fresh_id(),
            text,
            done: false,
            created: now,
        };
        self.tasks.push(task.clone());
        Ok(task)
    }

    pub fn set_task_done(&mut self, id: u64, done: bool) -> Result<(), String> {
        let task = self
            .tasks
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("no task {id}"))?;
        task.done = done;
        Ok(())
    }

    pub fn remove_task(&mut self, id: u64) -> Result<(), String> {
        let before = self.tasks.len();
        self.tasks.retain(|t| t.id != id);
        if self.tasks.len() == before {
            return Err(format!("no task {id}"));
        }
        Ok(())
    }

    pub fn add_job(
        &mut self,
        prompt: &str,
        schedule: Schedule,
        remind: bool,
        now: i64,
    ) -> Result<Job, String> {
        let prompt = clean(prompt, PROMPT_MAX);
        if prompt.is_empty() {
            return Err("a job needs a prompt".into());
        }
        if self.jobs.len() >= MAX_JOBS {
            return Err(format!(
                "{MAX_JOBS} jobs are already waiting; cancel one first"
            ));
        }
        match &schedule {
            Schedule::Every { minutes } if *minutes < MIN_EVERY_MINUTES => {
                return Err(format!(
                    "the shortest repeat is every {MIN_EVERY_MINUTES} minutes"
                ));
            }
            Schedule::Once { at } if *at < now - 60 => {
                return Err(format!("{} is in the past", local_label(*at)));
            }
            Schedule::Daily { time } if parse_hhmm(time).is_none() => {
                return Err(format!("{time:?} is not a 24-hour HH:MM time"));
            }
            _ => {}
        }
        let next_run = schedule
            .next_after(now)
            .ok_or("could not work out when that runs")?;
        let job = Job {
            id: self.fresh_id(),
            prompt,
            schedule,
            remind,
            next_run,
            last_run: None,
            created: now,
        };
        self.jobs.push(job.clone());
        Ok(job)
    }

    pub fn cancel_job(&mut self, id: u64) -> Result<(), String> {
        let before = self.jobs.len();
        self.jobs.retain(|j| j.id != id);
        if self.jobs.len() == before {
            return Err(format!("no job {id}"));
        }
        Ok(())
    }

    /// Take the earliest due job of the wanted kind and move it on: a
    /// one-shot is removed, a repeating job gets its next run counted from
    /// `now`, which is what collapses missed slots into one run.
    pub fn take_due(&mut self, now: i64, remind: bool) -> Option<Job> {
        let idx = self
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| j.remind == remind && j.next_run <= now)
            .min_by_key(|(_, j)| j.next_run)
            .map(|(i, _)| i)?;
        let job = self.jobs[idx].clone();
        match job.schedule {
            Schedule::Once { .. } => {
                self.jobs.remove(idx);
            }
            _ => {
                let j = &mut self.jobs[idx];
                j.last_run = Some(now);
                j.next_run = j.schedule.next_after(now).unwrap_or(i64::MAX);
            }
        }
        Some(job)
    }

    pub fn ping(&mut self, text: impl Into<String>, job_id: Option<u64>, now: i64) -> Ping {
        let ping = Ping {
            id: self.fresh_id(),
            at: now,
            text: clean(&text.into(), PROMPT_MAX),
            job_id,
        };
        self.pings.push(ping.clone());
        if self.pings.len() > MAX_PINGS {
            let extra = self.pings.len() - MAX_PINGS;
            self.pings.drain(..extra);
        }
        ping
    }
}

/// One line, control and bidirectional characters out, capped.
fn clean(s: &str, max: usize) -> String {
    let s: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control() && !is_bidi(*c))
        .collect();
    let s = s.trim();
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

fn is_bidi(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}')
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Where the book lives: beside the session store.
pub fn default_path() -> PathBuf {
    crate::trust::state_path("ZORP_ASSISTANT_FILE", "assistant.json")
}

/// Serializes every read-modify-write in this process: the tools run on
/// agent threads and the scheduler on its own.
static LOCK: Mutex<()> = Mutex::new(());

pub fn load_from(path: &Path) -> Book {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_to(path: &Path, book: &Book) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(book).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Read the book.
pub fn load() -> Book {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_from(&default_path())
}

/// Change the book and write it back, under the one lock.
pub fn update<R>(f: impl FnOnce(&mut Book) -> R) -> Result<R, String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = default_path();
    let mut book = load_from(&path);
    let out = f(&mut book);
    save_to(&path, &book)?;
    Ok(out)
}

/// The zorp-authored line put in front of an Assistant turn, so the model
/// knows what thread it is in and what time it is. Never stored.
pub fn turn_preamble(now: i64) -> String {
    format!(
        "This is the Assistant thread: one long conversation with the person. \
         Local time is {}. Keep their task list with the `tasks` tool, and when they ask \
         to be reminded or for something to happen later or on a repeat, use the \
         `schedule` tool. Use remind=true for a plain reminder that needs no work.",
        local_label(now)
    )
}

/// What a scheduled run puts in the thread as its message. Labelled, since
/// the prompt may have been written by a model through `schedule`.
pub fn scheduled_message(job: &Job) -> String {
    format!(
        "[Scheduled job #{} ({}), set up earlier in this thread] {}",
        job.id,
        job.schedule.describe(),
        job.prompt
    )
}

// ---- tools -------------------------------------------------------------

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn arg_id(args: &Value) -> Result<u64, ToolError> {
    args.get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| ToolError::new("'id' is required"))
}

fn list_tasks(book: &Book) -> String {
    if book.tasks.is_empty() {
        return "No tasks.".into();
    }
    book.tasks
        .iter()
        .map(|t| format!("#{} [{}] {}", t.id, if t.done { "x" } else { " " }, t.text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn list_jobs(book: &Book) -> String {
    if book.jobs.is_empty() {
        return "No scheduled jobs.".into();
    }
    book.jobs
        .iter()
        .map(|j| {
            format!(
                "#{} {}{}, next {}: {}",
                j.id,
                j.schedule.describe(),
                if j.remind { " (reminder)" } else { "" },
                local_label(j.next_run),
                j.prompt
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_err(e: String) -> ToolError {
    ToolError::new(e)
}

/// The person's task list.
pub struct TasksTool;

impl Tool for TasksTool {
    fn name(&self) -> &str {
        "tasks"
    }
    fn description(&self) -> &str {
        "Keep the person's task list in the Assistant thread: add, list, done, undo or remove."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["add", "list", "done", "undo", "remove"]},
                "text": {"type": "string", "description": "the task, for add"},
                "id": {"type": "integer", "description": "the task number, for done, undo and remove"}
            },
            "required": ["action"]
        })
    }
    fn run(&self, args: &Value, _cx: &mut Context) -> ToolResult {
        let action = arg_str(args, "action").unwrap_or("list");
        let now = now();
        let out = match action {
            "add" => {
                let text = arg_str(args, "text")
                    .ok_or_else(|| ToolError::new("tasks add: 'text' is required"))?;
                let task = update(|b| b.add_task(text, now))
                    .map_err(tool_err)?
                    .map_err(tool_err)?;
                format!("Added task #{}: {}", task.id, task.text)
            }
            "done" | "undo" => {
                let id = arg_id(args)?;
                update(|b| b.set_task_done(id, action == "done"))
                    .map_err(tool_err)?
                    .map_err(tool_err)?;
                format!(
                    "Task #{id} marked {}",
                    if action == "done" { "done" } else { "not done" }
                )
            }
            "remove" => {
                let id = arg_id(args)?;
                update(|b| b.remove_task(id))
                    .map_err(tool_err)?
                    .map_err(tool_err)?;
                format!("Removed task #{id}")
            }
            "list" => list_tasks(&load()),
            other => return Err(ToolError::new(format!("tasks: unknown action {other:?}"))),
        };
        Ok(ToolOutput::new(out.clone(), out))
    }
}

/// Jobs that run later or on a repeat.
pub struct ScheduleTool;

impl ScheduleTool {
    fn parse_schedule(args: &Value, now: i64) -> Result<Schedule, ToolError> {
        if let Some(m) = args.get("in_minutes").and_then(Value::as_i64) {
            if m < 0 {
                return Err(ToolError::new("in_minutes must not be negative"));
            }
            return Ok(Schedule::Once { at: now + m * 60 });
        }
        if let Some(at) = arg_str(args, "at") {
            let dt = NaiveDateTime::parse_from_str(at.trim(), "%Y-%m-%d %H:%M")
                .map_err(|_| ToolError::new("'at' must be local time as YYYY-MM-DD HH:MM"))?;
            let at = Local
                .from_local_datetime(&dt)
                .earliest()
                .ok_or_else(|| ToolError::new("that local time does not exist"))?
                .timestamp();
            return Ok(Schedule::Once { at });
        }
        if let Some(m) = args.get("every_minutes").and_then(Value::as_u64) {
            return Ok(Schedule::Every {
                minutes: u32::try_from(m).unwrap_or(u32::MAX),
            });
        }
        if let Some(t) = arg_str(args, "daily_at") {
            return Ok(Schedule::Daily {
                time: t.trim().to_string(),
            });
        }
        Err(ToolError::new(
            "say when: one of in_minutes, at, every_minutes or daily_at",
        ))
    }
}

impl Tool for ScheduleTool {
    fn name(&self) -> &str {
        "schedule"
    }
    fn description(&self) -> &str {
        "Schedule work or a reminder in the Assistant thread, list what is scheduled, or cancel a job. \
         A job runs as a new message in this thread while the Zorp app is open."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["add", "list", "cancel"]},
                "prompt": {"type": "string", "description": "what to do when it runs, or the reminder text"},
                "remind": {"type": "boolean", "description": "true for a plain reminder: ping the person, run no model"},
                "in_minutes": {"type": "integer", "description": "run once, this many minutes from now"},
                "at": {"type": "string", "description": "run once at this local time, YYYY-MM-DD HH:MM"},
                "every_minutes": {"type": "integer", "description": "repeat every N minutes (at least 5)"},
                "daily_at": {"type": "string", "description": "repeat every day at this local time, HH:MM"},
                "id": {"type": "integer", "description": "the job number, for cancel"}
            },
            "required": ["action"]
        })
    }
    fn guideline(&self) -> Option<&str> {
        Some("Use `schedule` for anything the person wants later or on a repeat; use remind=true for plain reminders.")
    }
    fn run(&self, args: &Value, _cx: &mut Context) -> ToolResult {
        let action = arg_str(args, "action").unwrap_or("list");
        let now = now();
        let out = match action {
            "add" => {
                let prompt = arg_str(args, "prompt")
                    .ok_or_else(|| ToolError::new("schedule add: 'prompt' is required"))?;
                let schedule = Self::parse_schedule(args, now)?;
                let remind = args.get("remind").and_then(Value::as_bool).unwrap_or(false);
                let job = update(|b| b.add_job(prompt, schedule, remind, now))
                    .map_err(tool_err)?
                    .map_err(tool_err)?;
                format!(
                    "Scheduled job #{} ({}{}), first at {}: {}",
                    job.id,
                    job.schedule.describe(),
                    if job.remind { ", reminder" } else { "" },
                    local_label(job.next_run),
                    job.prompt
                )
            }
            "cancel" => {
                let id = arg_id(args)?;
                update(|b| b.cancel_job(id))
                    .map_err(tool_err)?
                    .map_err(tool_err)?;
                format!("Cancelled job #{id}")
            }
            "list" => list_jobs(&load()),
            other => {
                return Err(ToolError::new(format!(
                    "schedule: unknown action {other:?}"
                )))
            }
        };
        Ok(ToolOutput::new(out.clone(), out))
    }
}

/// The tools only the Assistant thread gets.
pub fn tools() -> Vec<Box<dyn Tool>> {
    vec![Box::new(TasksTool), Box::new(ScheduleTool)]
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000;

    #[test]
    fn a_one_shot_fires_once_and_is_gone() {
        let mut b = Book::default();
        let job = b
            .add_job("check the build", Schedule::Once { at: T0 + 60 }, false, T0)
            .unwrap();
        assert!(b.take_due(T0, false).is_none(), "not due yet");
        assert_eq!(b.take_due(T0 + 60, false).unwrap().id, job.id);
        assert!(b.jobs.is_empty());
        assert!(b.take_due(T0 + 120, false).is_none());
    }

    #[test]
    fn missed_repeats_collapse_into_one_run() {
        let mut b = Book::default();
        b.add_job("tidy", Schedule::Every { minutes: 10 }, false, T0)
            .unwrap();
        // The app was closed for five hours: thirty slots went by.
        let later = T0 + 5 * 3600;
        assert!(b.take_due(later, false).is_some());
        assert!(
            b.take_due(later, false).is_none(),
            "only one run, not thirty"
        );
        assert_eq!(b.jobs[0].next_run, later + 600);
        assert_eq!(b.jobs[0].last_run, Some(later));
    }

    #[test]
    fn reminders_and_runs_are_taken_separately() {
        let mut b = Book::default();
        b.add_job("stand up", Schedule::Once { at: T0 }, true, T0)
            .unwrap();
        assert!(b.take_due(T0, false).is_none());
        assert!(b.take_due(T0, true).is_some());
    }

    #[test]
    fn bad_schedules_are_refused() {
        let mut b = Book::default();
        assert!(b
            .add_job("x", Schedule::Every { minutes: 1 }, false, T0)
            .is_err());
        assert!(b
            .add_job("x", Schedule::Once { at: T0 - 3600 }, false, T0)
            .is_err());
        assert!(b
            .add_job(
                "x",
                Schedule::Daily {
                    time: "25:00".into()
                },
                false,
                T0
            )
            .is_err());
        assert!(b
            .add_job("   ", Schedule::Once { at: T0 }, false, T0)
            .is_err());
        for _ in 0..MAX_JOBS {
            b.add_job("x", Schedule::Every { minutes: 5 }, false, T0)
                .unwrap();
        }
        assert!(b
            .add_job("one too many", Schedule::Every { minutes: 5 }, false, T0)
            .is_err());
    }

    #[test]
    fn daily_runs_in_the_next_day_when_today_has_passed() {
        let s = Schedule::Daily {
            time: "08:00".into(),
        };
        let next = s.next_after(T0).unwrap();
        assert!(next > T0 && next <= T0 + 86_400 + 3600);
        let again = s.next_after(next).unwrap();
        // A day later, give or take a DST hour.
        assert!((again - next - 86_400).abs() <= 3600);
    }

    #[test]
    fn text_is_one_clean_line() {
        let mut b = Book::default();
        let t = b.add_task("buy\nmilk\u{202E}", T0).unwrap();
        assert_eq!(t.text, "buy milk");
    }

    #[test]
    fn tasks_toggle_and_remove() {
        let mut b = Book::default();
        let t = b.add_task("write ADR", T0).unwrap();
        b.set_task_done(t.id, true).unwrap();
        assert!(b.tasks[0].done);
        assert!(b.set_task_done(999, true).is_err());
        b.remove_task(t.id).unwrap();
        assert!(b.tasks.is_empty());
    }

    #[test]
    fn pings_are_capped() {
        let mut b = Book::default();
        for i in 0..(MAX_PINGS + 5) {
            b.ping(format!("p{i}"), None, T0);
        }
        assert_eq!(b.pings.len(), MAX_PINGS);
        assert_eq!(b.pings[0].text, "p5");
    }

    #[test]
    fn the_book_round_trips_through_its_file() {
        let dir = std::env::temp_dir().join(format!("zorp-assistant-{}", std::process::id()));
        let path = dir.join("assistant.json");
        let mut b = Book::default();
        b.add_task("a", T0).unwrap();
        b.add_job(
            "b",
            Schedule::Daily {
                time: "09:30".into(),
            },
            true,
            T0,
        )
        .unwrap();
        save_to(&path, &b).unwrap();
        assert_eq!(load_from(&path), b);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_scheduled_message_says_where_it_came_from() {
        let job = Job {
            id: 7,
            prompt: "summarise my inbox".into(),
            schedule: Schedule::Every { minutes: 60 },
            remind: false,
            next_run: T0,
            last_run: None,
            created: T0,
        };
        let m = scheduled_message(&job);
        assert!(m.starts_with("[Scheduled job #7 (every 60 min)"));
        assert!(m.ends_with("summarise my inbox"));
    }
}
