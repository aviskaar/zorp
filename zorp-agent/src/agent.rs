use crate::approval::ApprovalMode;
use crate::context_window::{
    compact_tool_results, estimate_tokens, stated_window, CompactionOutcome, CompactionReport,
    ContextBudget, ContextUsage, StatedWindow, UsageSource,
};
use crate::model::{ContentPart, Message, MessageMetadata, MessageRecord, Model};
use crate::policy::{Decision, Policy};
use crate::render::{stderr_renderer, Renderer};
use crate::sandbox::CancelToken;
use crate::tools::{Context, FileChange, Registry, Tool, ToolOutput, TURN_TOOL_OUTPUT_CAP};
use crate::verify::Verifier;
use crate::BoxErr;
use serde::Serialize;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

#[derive(Serialize, Clone, Default)]
pub struct TraceIdentity {
    pub experiment_id: Option<String>,
    pub task_id: Option<String>,
    pub runtime_id: Option<String>,
    pub run_id: Option<String>,
    pub repetition: Option<u32>,
    pub zorp_commit: Option<String>,
    pub snapshot_hash: Option<String>,
}

/// Reads the `limit_modification_scope` contract's declared scope from
/// `ZORP_ALLOWED_PATHS` (comma-separated path globs), so the paired runner
/// can pass a task's declared scope through without a manifest schema change.
fn allowed_paths_from_env() -> Option<Vec<String>> {
    let raw = std::env::var("ZORP_ALLOWED_PATHS").ok()?;
    let paths: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

impl TraceIdentity {
    pub fn from_env() -> Self {
        TraceIdentity {
            experiment_id: std::env::var("ZORP_EXPERIMENT_ID").ok(),
            task_id: std::env::var("ZORP_TASK_ID").ok(),
            runtime_id: std::env::var("ZORP_RUNTIME_ID").ok(),
            run_id: std::env::var("ZORP_RUN_ID").ok(),
            repetition: std::env::var("ZORP_REPETITION")
                .ok()
                .and_then(|s| s.parse().ok()),
            zorp_commit: std::env::var("ZORP_COMMIT").ok(),
            snapshot_hash: std::env::var("ZORP_SNAPSHOT_HASH").ok(),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "event_type")]
pub enum TraceEvent {
    #[serde(rename = "turn")]
    Turn {
        seq: u64,
        tokens_used: u32,
        duration_ms: u64,
        /// What the provider said it generated for this reply. Absent when
        /// it reported no usage, which is not the same as zero.
        #[serde(skip_serializing_if = "Option::is_none")]
        output_tokens: Option<u64>,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "run.start")]
    RunStart {
        seq: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        allowed_paths: Option<Vec<String>>,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "run.end")]
    RunEnd {
        seq: u64,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "tool.call")]
    ToolCall {
        seq: u64,
        tool_name: String,
        /// A hash of the name and arguments. Two calls with the same one
        /// were the same call. It carries no argument text.
        call_hash: String,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "tool.result")]
    ToolResult {
        seq: u64,
        tool_name: String,
        success: bool,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "mutation")]
    Mutation {
        seq: u64,
        path: String,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "verifier.start")]
    VerifierStart {
        seq: u64,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "verifier.result")]
    VerifierResult {
        seq: u64,
        passed: bool,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "assistant.claim")]
    AssistantClaim {
        seq: u64,
        content_length: usize,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "termination")]
    Termination {
        seq: u64,
        reason: String,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
    #[serde(rename = "infrastructure.error")]
    InfrastructureError {
        seq: u64,
        message: String,
        #[serde(flatten)]
        identity: TraceIdentity,
    },
}

/// Terminal state of an agent run.
pub enum Outcome {
    Complete(String),
    StepLimit,
    VerificationFailed {
        attempts: usize,
    },
    Cancelled,
    RepeatedAction,
    /// Stopped early because several consecutive actions were denied by policy
    /// or approval, so the run cannot make progress unattended.
    Blocked,
    Error(BoxErr),
}

impl Outcome {
    /// Human phrasing for a stop reason, shared by the one-shot CLI and the
    /// research capabilities so the same outcome does not get two different
    /// names in two places.
    pub fn describe(&self) -> String {
        match self {
            Outcome::Complete(_) => "complete".to_string(),
            Outcome::StepLimit => "step limit reached".to_string(),
            Outcome::VerificationFailed { attempts } => {
                format!("verification still failing after {attempts} attempts")
            }
            Outcome::Cancelled => "cancelled".to_string(),
            Outcome::RepeatedAction => "repeated action detected".to_string(),
            Outcome::Blocked => "stopped: several actions were denied".to_string(),
            Outcome::Error(e) => e.to_string(),
        }
    }
}

const VERIFY_NO_PROGRESS_ATTEMPTS: usize = 3;

/// Consecutive denied tool results that end a run early with `Outcome::Blocked`.
/// Distinct from the repeat guard: denials that vary in tool/arguments never
/// trip the repeat guard, but a run that keeps hitting the approval wall should
/// still stop promptly instead of grinding to the step limit.
const DENIAL_STREAK_LIMIT: usize = 3;

/// Identical tool call + result + change-count observations, among the last
/// `REPEAT_WINDOW` calls, that trip the repeat guard and end a run early.
///
/// The first `REPEAT_CORRECTIONS` trips in a run do not end it. Each sends
/// the model `repeat_correction` and starts the streak over; the next trip
/// ends the run with `Outcome::RepeatedAction`. A small local model often
/// recovers when told, and one that does not still stops. `FailureGuard`
/// below shares the corrections and the stop. See docs/DECISIONS.md
/// (2026-12-22, 2026-12-26).
const REPEAT_STREAK_LIMIT: usize = 3;

/// Corrections the repeat and failure guards send in one run before the next
/// trip ends it. Two, because Nemotron ignored a single generic correction in
/// Terminal-Bench round 3: it said "let me write a script" and sent the same
/// `read_file` call again, twice, with most of its time left.
const REPEAT_CORRECTIONS: usize = 2;

/// What the model is told when the repeat guard trips. It names the call,
/// because a model that is told only "the same call" goes on to make it. A
/// user message, like the verifier's observation, because a system message
/// in the middle of a transcript breaks some chat templates.
fn repeat_correction(call: &crate::model::ToolCall) -> String {
    let arguments: String = call_identity(call)
        .split_once('\n')
        .map_or("", |(_, arguments)| arguments)
        .chars()
        .take(200)
        .collect();
    format!(
        "You called {} with {arguments} 3 times in your last few calls and got the same result \
         each time, and nothing changed. Do not make that call again. Use a different tool or a \
         different command: for example, one command or script that does the work in one step.",
        call.name
    )
}

/// How many times one step is asked again after the provider dropped the
/// answer part way through the stream.
///
/// The transport never re-sends once a delta has reached the caller, and
/// that rule stands: a second send would replay the start of one answer over
/// the middle of another. The loop is different. It records nothing for a
/// step whose reply never finished, so discarding the step and asking with a
/// fresh request is clean, and a free provider that drops one stream in ten
/// after real work is the case this is for: 3 of 9 benchmark trials died
/// this way after 5 to 35 tool calls. Each re-ask counts as a step against
/// `max_steps`, because that bound is on model calls made. Two, not an env
/// var: add one when a run shows the number is wrong. See docs/DECISIONS.md
/// (2026-09-04).
const REASKS_PER_STEP: usize = 2;

/// How many times one run asks again after a reply that was all reasoning
/// when the provider's output limit cut it off. Per run, not per streak: a
/// model that keeps thinking past the limit is not going to stop, and two is
/// the same bound the re-ask uses. See docs/DECISIONS.md (2026-12-23).
const THOUGHT_ONLY_RETRIES: usize = 2;

/// What the model is told after a reply that was all reasoning.
const THOUGHT_ONLY_NUDGE: &str = "Your reasoning reached the output limit before you acted. \
     Stop thinking and make your next tool call now.";

/// What the model is told after zorp stopped reading a reply that reasoned
/// past its model's cap without acting. Not bounded like the nudges above: a
/// capped reply is zorp's choice, not the model failing, so it never ends the
/// run, and each one still costs a step. See ADR 0175.
const REASONING_CAP_NUDGE: &str = "Your reasoning ran long without an action, so it was stopped. \
     Make a brief plan and make your next tool call now; you can think again once you see its result.";

/// What the model is told after zorp stopped reading a reply whose reasoning
/// was repeating the same lines. Like a capped reply it never ends the run,
/// and each one costs a step. See ADR 0180.
const REASONING_LOOP_NUDGE: &str =
    "Your reasoning was repeating the same lines without an action, \
     so it was stopped. Do the step you kept coming back to: make that tool call now, and think \
     again once you see its result.";

/// What the model is told after a reply that ended normally with no text and
/// no tool call. That is not an answer: a model thought, then sent nothing.
const EMPTY_REPLY_NUDGE: &str = "Your reply had no text and no tool call. \
     If there is more to do, make your next tool call now. If the task is done, \
     say what you did.";

/// What the model is told after a final reply that stops inside an open
/// backtick. In Terminal-Bench round 3 Nemotron's answer ended "Note the eos
/// token is `": it began to write a tokenizer's end-of-text token, and the
/// server took that text as the end of the reply. The cut reply is not an
/// answer, so the model is asked to go on.
const CUT_REPLY_NUDGE: &str = "Your reply stopped in the middle, inside an open backtick. If you \
     were writing a special token such as an end-of-text marker, the server took it as the end \
     of your reply: name it without writing it out. Continue from where you stopped.";

/// A reply that ends inside inline code or a code fence has an odd number of
/// backticks. A finished reply closes what it opens.
fn ends_inside_backticks(text: &str) -> bool {
    text.matches('`').count() % 2 == 1
}

/// How many summaries one turn may write before it gives up.
///
/// A summary that is itself too long, or a window that is smaller than the
/// system prompt, would otherwise summarize forever. A compaction that
/// succeeds but leaves the estimate above target still counts, which is
/// what stops that particular loop. Past the bound the turn ends with an
/// error a person can read and act on.
const MAX_COMPACTIONS_PER_TURN: usize = 3;

/// Receives the transcript and file mutations of a run in order, for
/// persistence. Recording is best-effort and must never fail the run.
pub trait RunRecorder: Send {
    fn message(&mut self, m: &Message);

    fn message_with_metadata(&mut self, m: &Message, _metadata: &MessageMetadata) {
        self.message(m);
    }

    fn change(&mut self, c: &FileChange);

    /// A summary was written for the older part of this conversation.
    ///
    /// Empty by default, because most recorders have nowhere to put one and
    /// a compaction that goes unrecorded costs a re-summarize and nothing
    /// else. `SqliteRecorder` writes it to the `compactions` table, which
    /// is not `messages` and is never read by anything that reads
    /// `messages`.
    fn compaction(&mut self, _c: &crate::session::Compaction) {}

    /// The store seq the next recorded message will get, when this recorder
    /// numbers messages in a store at all.
    ///
    /// A compaction's `boundary_seq` is a store seq, and the agent works in
    /// live transcript indexes, which are not the same number. The browser
    /// seeds a turn with a fresh system message the store never held, so its
    /// live index runs one ahead of the store from the first turn on. This
    /// is what closes that gap: the agent and this counter advance together,
    /// one per recorded message, so their difference is the offset between
    /// the two numberings. `None` from a recorder with no store leaves the
    /// agent's own index, which is what it always used.
    fn next_message_seq(&self) -> Option<i64> {
        None
    }
}

/// Writes a summary of the older conversation, when the window fills.
///
/// One method, so the web can attach a settings-backed model and a test can
/// attach a scripted one. `Err` carries the provider's own words. A failure
/// never blocks a turn: stage one's elision is what the run then goes on
/// with, exactly as it did before any of this existed.
pub trait Summarizer: Send {
    fn summarize(&mut self, older: &[Message], focus: Option<&str>) -> Result<String, String>;
}

/// A call as the name and arguments that make it the same call again.
///
/// A shell call's `description` is display only, so the same command under
/// a fresh sentence is the same call. Left in, a model could repeat itself
/// forever by rewording what it says it is doing.
fn call_identity(call: &crate::model::ToolCall) -> String {
    let stripped;
    let arguments = match &call.arguments {
        serde_json::Value::Object(map) if map.contains_key("description") => {
            let mut map = map.clone();
            map.remove("description");
            stripped = serde_json::Value::Object(map);
            &stripped
        }
        other => other,
    };
    format!("{}\n{}", call.name, canonical_to_string(arguments))
}

/// `call_identity` as sixteen hex digits, for the trace: enough to tell
/// whether two calls were the same one, and nothing of what they said.
fn call_hash(call: &crate::model::ToolCall) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(call_identity(call).as_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// How many recent calls the repeat guard looks back over. A repeat does not
/// have to be back to back: Nemotron spent 64 of 206 calls in one
/// Terminal-Bench run reading the same two files in turn, which reset a
/// back-to-back count every call.
const REPEAT_WINDOW: usize = 6;

#[derive(Default)]
struct RepeatGuard {
    recent: std::collections::VecDeque<(String, usize)>,
}

impl RepeatGuard {
    fn observe(&mut self, call: &crate::model::ToolCall, result: &str, changes: usize) -> bool {
        let seen = (format!("{}\n{}", call_identity(call), result), changes);
        if self.recent.len() == REPEAT_WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(seen);
        let latest = self.recent.back().expect("just pushed");
        self.recent.iter().filter(|s| *s == latest).count() >= REPEAT_STREAK_LIMIT
    }
}

/// Consecutive failed calls of one tool on one target that trip the failure
/// guard.
///
/// `RepeatGuard` needs the call and the result to be identical, and a small
/// model that is stuck rarely obliges: it retries an edit of the same file
/// with slightly different search text, or runs the same failing command
/// with one more flag, and burns the run to the step limit. This guard reads
/// less of the call. It is one more than `REPEAT_STREAK_LIMIT` because it
/// knows less, and it feeds the same one correction and the same second-trip
/// stop. See docs/DECISIONS.md (2026-12-22).
const FAILURE_STREAK_LIMIT: usize = 4;

/// Programs whose exit status 1 is an answer, "no match" or "they differ",
/// and not a failure. A search that finds nothing four times is still a
/// search.
const EXIT_ONE_IS_AN_ANSWER: [&str; 6] = ["grep", "rg", "diff", "cmp", "test", "["];

/// What a failing call was aimed at, when the call says: the files an
/// `apply_patch` names, the first word of a shell command (past a leading
/// `cd dir &&`), or a `path` argument. A call that names none of these is not tracked at all, because
/// "the same tool failed" with nothing else in common is too little to act
/// on.
fn failure_target(call: &crate::model::ToolCall) -> Option<String> {
    let text = |key: &str| call.arguments.get(key).and_then(|value| value.as_str());
    let path = |path: &str| path.trim().trim_start_matches("./").to_string();
    let target = match call.name.as_str() {
        "apply_patch" => {
            let mut paths: Vec<String> = crate::tools::patch::parse_patch(text("patch")?)
                .iter()
                .map(|block| path(&block.path))
                .collect();
            paths.sort();
            paths.dedup();
            paths.join(", ")
        }
        "run_command" => {
            // `cd src && grep x` is a `grep` call. Left as `cd`, every
            // command run from a subdirectory would share one target.
            let command = text("command")?;
            let after_cd = command
                .trim_start()
                .strip_prefix("cd ")
                .and_then(|rest| rest.split_once("&&"))
                .map_or(command, |(_, rest)| rest);
            after_cd.split_whitespace().next()?.to_string()
        }
        _ => path(text("path")?),
    };
    (!target.is_empty()).then_some(target)
}

/// Whether a tool result says the call failed, read from the summary the
/// tool wrote. Each tool says it its own way: a `ToolError` becomes `error`,
/// the shell reports `exited N` or `timed out`, and `apply_patch` counts the
/// blocks it applied. A denial is not a failure here; `DENIAL_STREAK_LIMIT`
/// owns those.
fn call_failed(tool: &str, target: &str, summary: &str) -> bool {
    match (tool, summary) {
        (_, "error") | ("run_command", "timed out") => true,
        ("run_command", _) => summary.strip_prefix("exited ").is_some_and(|code| {
            code != "0" && !(code == "1" && EXIT_ONE_IS_AN_ANSWER.contains(&target))
        }),
        ("apply_patch", _) => summary.starts_with("0/"),
        _ => false,
    }
}

#[derive(Default)]
struct FailureGuard {
    key: Option<(String, String)>,
    changes: usize,
    streak: usize,
}

impl FailureGuard {
    /// The correction to send when this call is the one that trips the
    /// guard. Anything that is not a failure on the same tool and target
    /// starts the streak over, and so does a file change.
    fn observe(
        &mut self,
        call: &crate::model::ToolCall,
        summary: &str,
        changes: usize,
    ) -> Option<String> {
        let key = failure_target(call)
            .filter(|target| call_failed(&call.name, target, summary))
            .map(|target| (call.name.clone(), target));
        let Some(key) = key else {
            *self = Self::default();
            return None;
        };
        if self.key.as_ref() == Some(&key) && self.changes == changes {
            self.streak += 1;
        } else {
            self.key = Some(key);
            self.changes = changes;
            self.streak = 1;
        }
        if self.streak < FAILURE_STREAK_LIMIT {
            return None;
        }
        let (tool, target) = self.key.as_ref()?;
        // The target is the model's own text, so it is cut before it is
        // sent back.
        let target: String = target.chars().take(200).collect();
        Some(format!(
            "{tool} has failed {FAILURE_STREAK_LIMIT} times in a row on {target} and nothing \
             changed. Another variation of the same call will not help. Try a different \
             approach, or give your final answer."
        ))
    }
}

/// Messages a person sent into a run that is already going.
///
/// Whoever started the run keeps one handle and pushes to it; the loop
/// empties it between steps. See [`Agent::with_steer`].
pub type SteerInbox = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// The agent loop: reason -> call read-only tools -> observe -> answer.
pub struct Agent {
    model: Box<dyn Model>,
    registry: Registry,
    cx: Context,
    pub messages: Vec<Message>,
    message_metadata: Vec<MessageMetadata>,
    max_steps: usize,
    policy: Policy,
    approval: ApprovalMode,
    verifier: Option<Verifier>,
    recorder: Option<Box<dyn RunRecorder>>,
    /// Who writes a summary when stage one has run out of room, when
    /// anybody can. `None` is the honest default and leaves this agent
    /// behaving exactly as it did before stage two existed.
    summarizer: Option<Box<dyn Summarizer>>,
    /// Summaries written during this turn, against `MAX_COMPACTIONS_PER_TURN`.
    compactions_this_turn: usize,
    /// A steer for the next summary, from `/compact <focus>`.
    compaction_focus: Option<String>,
    /// Set when the turn has spent `MAX_COMPACTIONS_PER_TURN` and is
    /// still over the window. The run loop reads it and ends the turn with
    /// a readable error rather than compacting forever.
    compaction_exhausted: Option<String>,
    /// How many messages of this transcript are already summarized, so a
    /// second compaction in one turn does not summarize them again.
    summarized_through: usize,
    trace_file: Option<std::fs::File>,
    trace_identity: TraceIdentity,
    trace_seq: u64,
    trace_emitted_changes: usize,
    recorded_messages: usize,
    /// One message this turn's requests carry and the transcript never
    /// holds, with the index it is sent at. See [`Agent::run_with_note`].
    turn_note: Option<(usize, Message)>,
    recorded_changes: usize,
    renderer: Box<dyn Renderer>,
    cancel: CancelToken,
    /// Where a person's mid-run messages wait for the next step.
    steer: Option<SteerInbox>,
    /// How large the context window is, when anybody has said, and how much of
    /// it the transcript may fill. Unknown by default; see `context_window`.
    context_budget: ContextBudget,
    /// The window the provider's model listing stated for this model, when a
    /// caller has one. Only the skill offer reads it: the budget above is
    /// what a person configured and drives compaction, and a listing is not
    /// a reason to start compacting. See `skill_routing`.
    listed_window: Option<u64>,
}

#[derive(Clone)]
pub struct AgentConfig {
    pub model: Box<dyn Model>,
    pub base_system_prompt: String,
    pub max_steps: usize,
    pub repo_root: PathBuf,
    pub cancel: CancelToken,
    pub approval: ApprovalMode,
}

/// The name of the first argument whose value is a compaction marker, if any.
///
/// Two markers now. The elision marker stands in for an argument body that
/// was left out, and the summary marker opens the block that stands in for
/// a run of messages that was left out. Both are labels, neither is a
/// value, and a model that copies either back into a call has handed a
/// label to a tool. The shell ran an elided one and said 127.
fn copied_marker_argument(call: &crate::model::ToolCall) -> Option<&str> {
    call.arguments.as_object()?.iter().find_map(|(key, value)| {
        value
            .as_str()
            .is_some_and(|s| {
                s.starts_with(crate::context_window::ELIDED_ARGUMENT_MARKER_PREFIX)
                    || s.starts_with(crate::compaction::SUMMARY_MARKER_PREFIX)
            })
            .then_some(key.as_str())
    })
}

impl Agent {
    pub fn config(&self) -> AgentConfig {
        AgentConfig {
            model: self.model.clone(),
            base_system_prompt: self
                .messages
                .first()
                .map(|m| m.text().into_owned())
                .unwrap_or_default(),
            max_steps: self.max_steps,
            repo_root: self.cx.repo_root.clone(),
            cancel: self.cancel.clone(),
            approval: self.approval.clone(),
        }
    }

    /// Append the registered tools' rules to the system message, once. A
    /// stored system message is never replayed (seeding puts the current
    /// prompt first), so this cannot pile up across turns.
    fn add_tool_guidelines(&mut self) {
        let rules: Vec<String> = self
            .registry
            .guidelines()
            .into_iter()
            .chain(
                crate::deadline::run_deadline().map(|(secs, _)| crate::deadline::prompt_line(secs)),
            )
            .collect();
        if rules.is_empty() {
            return;
        }
        let rules = rules.join("\n\n");
        let Some(first) = self.messages.first() else {
            return;
        };
        if first.role != "system" || first.text().contains(&rules) {
            return;
        }
        self.messages[0] = Message::system(format!("{}\n\n{rules}", first.text()));
    }

    /// Create an agent with a model, a system prompt, a step limit, and the
    /// repository root that filesystem tools are scoped to.
    pub fn new(
        model: Box<dyn Model>,
        system: impl Into<String>,
        max_steps: usize,
        repo_root: PathBuf,
        cancel: CancelToken,
        approval: ApprovalMode,
    ) -> Self {
        let trace_file = std::env::var("ZORP_TRACE_FILE").ok().and_then(|path| {
            match OpenOptions::new().create(true).append(true).open(&path) {
                Ok(file) => Some(file),
                Err(err) => {
                    eprintln!("Warning: Failed to open trace file '{}': {}", path, err);
                    None
                }
            }
        });
        let trace_identity = TraceIdentity::from_env();

        Agent {
            model,
            registry: Registry::new(),
            cx: Context::new(repo_root, cancel.clone()),
            messages: vec![Message::system(system.into())],
            message_metadata: vec![MessageMetadata::default()],
            max_steps,
            policy: Policy::default(),
            approval,
            verifier: None,
            recorder: None,
            summarizer: None,
            compactions_this_turn: 0,
            compaction_focus: None,
            compaction_exhausted: None,
            summarized_through: 0,
            trace_file,
            trace_identity,
            trace_seq: 0,
            trace_emitted_changes: 0,
            recorded_messages: 0,
            turn_note: None,
            recorded_changes: 0,
            renderer: stderr_renderer(),
            cancel,
            steer: None,
            context_budget: ContextBudget::from_env(),
            listed_window: None,
        }
    }

    /// Let a person steer a run that is already going.
    ///
    /// The loop empties the inbox at the top of every step and appends each
    /// entry as an ordinary user message, word for word, so the next request
    /// carries it. Only there, never between a reply's tool calls and their
    /// results, which providers require to sit together. A message that
    /// arrives during the last model call is never taken: the caller still
    /// holds the inbox and decides what happens to what is left in it.
    pub fn with_steer(mut self, inbox: SteerInbox) -> Self {
        self.steer = Some(inbox);
        self
    }

    /// Say what the provider's listing gave as this model's context window.
    /// Must come before `register_builtins*`, which is where the skill offer
    /// is decided.
    pub fn with_listed_context_window(mut self, tokens: Option<u64>) -> Self {
        self.listed_window = tokens;
        self
    }

    /// Run every shell command under `mode`. The surface resolves it from the
    /// flag, the environment, the flavor and the saved settings; no tool
    /// reaches it. `Off` is the default and changes nothing.
    pub fn with_sandbox_mode(mut self, mode: crate::sandbox::SandboxMode) -> Self {
        self.cx.set_sandbox_mode(mode);
        self
    }

    /// Which skills this agent's model is offered, and why, under `choice`.
    ///
    /// The same function every surface that reports the offer calls, over
    /// the same two facts: the id the model client will send, and the
    /// windows known at construction. So what `/skills` or the browser says
    /// is what the `skill` tool was built from.
    pub fn skill_offer(&self, choice: &crate::skill_routing::TierChoice) -> crate::SkillOffer {
        crate::skill_routing::skill_offer(
            crate::ModelFacts {
                id: self.model.identity(),
                configured_window: self.context_budget.limit_tokens,
                listed_window: self.listed_window,
            },
            choice,
        )
    }

    /// Say how large the context window is. The default reads
    /// `ZORP_CONTEXT_TOKENS` and, failing that, leaves the window unknown,
    /// which disables every token-driven decision and falls back to the byte
    /// cap on tool results. Tests and callers that know better pass their own.
    pub fn with_context_budget(mut self, budget: ContextBudget) -> Self {
        self.context_budget = budget;
        self
    }

    /// Attach a completion-gate verifier. Its commands run (bypassing approval)
    /// whenever the model stops with edits present.
    pub fn with_verifier(mut self, verifier: Verifier) -> Self {
        self.verifier = Some(verifier);
        self
    }

    /// Replace the approval policy (default: read-only preset).
    pub fn with_policy(mut self, policy: Policy) -> Self {
        self.policy = policy;
        self
    }

    /// Override the trace file, bypassing the `ZORP_TRACE_FILE` env var.
    /// primarily for tests, which cannot safely share a process-global env var.
    pub fn with_trace_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.trace_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path.into())
            .ok();
        self
    }

    /// Override the trace identity, bypassing env vars. Primarily for tests.
    pub fn with_trace_identity(mut self, identity: TraceIdentity) -> Self {
        self.trace_identity = identity;
        self
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.trace_seq;
        self.trace_seq += 1;
        s
    }

    fn emit_trace_event(&mut self, event: TraceEvent) {
        if let Some(file) = &mut self.trace_file {
            if let Ok(s) = serde_json::to_string(&event) {
                if let Err(err) = writeln!(file, "{}", s) {
                    eprintln!("Warning: Failed to write trace telemetry: {}", err);
                }
            }
        }
    }

    /// Build and emit one trace event, but only when tracing is enabled. The
    /// closure keeps identity clones and sequence bumps off the hot path when
    /// no trace file is configured.
    fn trace(&mut self, build: impl FnOnce(u64, TraceIdentity) -> TraceEvent) {
        if self.trace_file.is_none() {
            return;
        }
        let seq = self.next_seq();
        let identity = self.trace_identity.clone();
        let event = build(seq, identity);
        self.emit_trace_event(event);
    }

    /// Attach a recorder for session persistence.
    pub fn with_recorder(mut self, recorder: Box<dyn RunRecorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Attach something that can write a summary when the window fills.
    ///
    /// Without one this agent behaves exactly as it did before stage two
    /// existed: deterministic elision, and nothing else. That is not a
    /// degraded mode, it is the mode every caller was in until now.
    pub fn with_summarizer(mut self, summarizer: Box<dyn Summarizer>) -> Self {
        self.summarizer = Some(summarizer);
        self
    }

    /// How many of this transcript's messages are already covered by a
    /// summary, so a compaction mid-run does not summarize them twice.
    ///
    /// A seeded turn starts with a block standing in for everything up to
    /// the boundary, and the messages behind that block are not in
    /// `self.messages` at all. What this counts is the front of the
    /// transcript the agent holds: the system message, and the block when
    /// there is one.
    pub fn with_summarized_through(mut self, count: usize) -> Self {
        self.summarized_through = count;
        self
    }

    /// Replace the activity renderer (default: plain stderr).
    pub fn with_renderer(mut self, renderer: Box<dyn Renderer>) -> Self {
        self.renderer = renderer;
        self
    }

    /// Say something to whoever is watching, between runs.
    ///
    /// The renderer is owned by the agent once it is installed, so a
    /// caller that wants to narrate a sequence of runs (a re-run gate, a
    /// several-attempt investigation) would otherwise have to keep a
    /// second handle to the same channel and hope the two stay in order.
    /// This is not on the message list and never reaches the model: it
    /// goes to the same place tool activity does.
    pub fn notice(&mut self, text: &str) {
        self.renderer.notice(text);
    }

    /// Change the approval mode mid-session (used by the chat REPL).
    pub fn set_approval(&mut self, approval: ApprovalMode) {
        self.approval = approval;
    }

    /// Drop the conversation history, keeping only the system message. The
    /// recording cursor is reset so a fresh turn records from the new baseline.
    pub fn clear_history(&mut self) {
        self.messages.truncate(1);
        self.message_metadata.truncate(1);
        self.recorded_messages = self.messages.len();
        self.recorded_changes = 0;
        self.cx.clear_changes();
    }

    /// How many messages the transcript holds right now.
    ///
    /// Paired with [`Agent::truncate_transcript`] so a caller can run the
    /// same task twice and have the second run be a repeat rather than a
    /// continuation. `run` appends, so without this the second call would
    /// see the first one's whole transcript and answer from it.
    pub fn transcript_len(&self) -> usize {
        self.messages.len()
    }

    /// The transcript as it stands. Read by the ensemble loop to count
    /// requests and to see which files a reviewer's tool calls mentioned.
    pub fn transcript(&self) -> &[Message] {
        &self.messages
    }

    /// Every path a tool in this agent recorded as changed, as the tool
    /// saw it, in order, without repeats.
    pub fn changed_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in self.cx.changes() {
            if !out.contains(&c.path) {
                out.push(c.path.clone());
            }
        }
        out
    }

    /// Drop everything after the first `len` messages.
    ///
    /// This is what makes a replay independent, which is the only reason
    /// it exists. The re-run gate classifies repeats against the interval
    /// the original surprised, and a repeat that could read the original's
    /// answer would agree with it for the wrong reason: `Reproduced` would
    /// stop meaning "it happened again" and start meaning "it was told
    /// what it said last time". Longer than the transcript is a no-op.
    pub fn truncate_transcript(&mut self, len: usize) {
        self.messages.truncate(len);
        self.message_metadata.truncate(len);
        self.recorded_messages = self.recorded_messages.min(len);
    }

    /// Run one task with a note the model reads for this turn only.
    ///
    /// The note is sent as a `user` message immediately in front of the
    /// task on every request this run makes, and it is never in
    /// `self.messages`. That is the whole design: `sync` records from the
    /// transcript, the summarizer reads the transcript, and the store's seqs
    /// are counted against the transcript, so a message that was never in it
    /// cannot be recorded, summarized into a stored block, or put the live
    /// indexes out of step with the store. And it is gone when the run
    /// returns, by whichever path, so the next turn does not carry it, which
    /// is what the browser gets from seeding every turn afresh.
    ///
    /// The REPL's `/skill` uses this for its one sentence (ADR 0165).
    /// Returns the outcome and where this turn starts in the transcript now,
    /// which a compaction during the run may have moved.
    pub fn run_with_note(&mut self, note: &str, task: &str) -> (Outcome, usize) {
        self.turn_note = Some((self.messages.len(), Message::user(note)));
        let outcome = self.run(task);
        let at = self.turn_note.take().map_or(0, |(at, _)| at);
        (outcome, at.min(self.messages.len()))
    }

    /// Replace the seed transcript (used by `resume`). The provided messages are
    /// treated as already recorded so `resume` only persists new turns.
    pub fn with_messages(mut self, messages: Vec<Message>) -> Self {
        self.recorded_messages = messages.len();
        self.message_metadata = vec![MessageMetadata::default(); messages.len()];
        self.messages = messages;
        self
    }

    /// Replace the seed transcript together with additive persistence metadata.
    pub fn with_message_records(mut self, records: Vec<MessageRecord>) -> Self {
        self.recorded_messages = records.len();
        self.messages = records
            .iter()
            .map(|record| record.message.clone())
            .collect();
        self.message_metadata = records.into_iter().map(|record| record.metadata).collect();
        self
    }

    /// Return additive metadata associated with a transcript message.
    pub fn message_metadata(&self, index: usize) -> Option<&MessageMetadata> {
        self.message_metadata.get(index)
    }

    /// Run a call the policy, and approval where it asked for one, has let
    /// through. The renderer hears the call start first, with the name and
    /// description its result will carry, so a browser can draw it as
    /// running and settle that line when the result comes. Both denial
    /// branches bypass this on purpose: a denied call never started.
    fn run_tool(&mut self, call: &crate::model::ToolCall) -> ToolOutput {
        self.renderer
            .tool_starting(&call.display_name(), call.description());
        self.registry.dispatch(call, &mut self.cx)
    }

    fn push_message(&mut self, message: Message, metadata: MessageMetadata) {
        self.message_metadata
            .resize(self.messages.len(), MessageMetadata::default());
        self.messages.push(message);
        self.message_metadata.push(metadata);
    }

    pub fn register(mut self, tool: Box<dyn Tool>) -> Self {
        self.registry.register(tool);
        self
    }

    pub fn register_builtins(self) -> Self {
        self.register_builtins_filtered(None)
    }

    pub fn register_builtins_filtered(mut self, enabled: Option<&[String]>) -> Self {
        for tool in crate::tools::builtin_tools_filtered(enabled) {
            self.registry.register(tool);
        }
        let allow = |name: &str| enabled.is_none_or(|list| list.iter().any(|n| n == name));

        let pool = crate::tools::subagent::SubagentPool::new();
        if allow("spawn_subagent") {
            self.registry
                .register(Box::new(crate::tools::subagent::SpawnSubagent::new(
                    self.config(),
                    pool.clone(),
                )));
        }
        if allow("monitor_subagents") {
            self.registry
                .register(Box::new(crate::tools::subagent::MonitorSubagents::new(
                    pool.clone(),
                )));
        }
        if allow("cancel_subagent") {
            self.registry
                .register(Box::new(crate::tools::subagent::CancelSubagent::new(pool)));
        }

        if allow("skill") {
            let scopes = zorp_skill::scope_dirs_from_env(&self.cx.repo_root);
            self = self.register_skills(&scopes);
        }

        // Tavily needs an API key, and `ZORP_SEARCH_PROVIDER` can name a
        // provider that does not exist. Either one warns and skips
        // registration rather than failing the process, and neither falls
        // back to the other provider. A build with the `search` feature on
        // is still a perfectly good agent for tasks that never search.
        // Capabilities that genuinely require it, `validate` above all, then
        // fail with their own gate message.
        #[cfg(feature = "search")]
        if allow("web_search") {
            match web_search_tool() {
                Ok(tool) => self.registry.register(Box::new(tool)),
                Err(e) => eprintln!("zorp-agent: web_search unavailable: {e}"),
            }
        }
        // System One decision models (#279): a networked built-in like
        // web_search, so it is gated behind its own non-default feature. The
        // model interprets the probabilities it returns; no code reads them.
        #[cfg(feature = "systemone")]
        if allow("decide") {
            self.registry
                .register(Box::new(crate::systemone::Decide::from_env()));
        }
        // Read-only tools over the code index (#363). They read the file
        // `state.rs` lists and never create it; an unindexed workspace is
        // a tool error that says a person starts indexing.
        #[cfg(feature = "code")]
        {
            self = self.register_code_tools_filtered(crate::state::code_index_path(), enabled);
            // Search by meaning (#369): reads the semantic index and embeds
            // the query on this machine. No tool builds that index.
            let search = crate::code_tools::search_tool(crate::state::code_search_index_path());
            if enabled.is_none_or(|list| list.iter().any(|n| n == search.name())) {
                self.registry.register(search);
            }
        }
        self
    }

    /// Register the code index tools reading the index at `db`, the ones
    /// `enabled` allows. Split out so a test can point them at its own
    /// index without touching `ZORP_CODE_DB`.
    #[cfg(feature = "code")]
    pub fn register_code_tools_filtered(mut self, db: PathBuf, enabled: Option<&[String]>) -> Self {
        let allow = |name: &str| enabled.is_none_or(|list| list.iter().any(|n| n == name));
        for tool in crate::code_tools::tools(db) {
            if allow(tool.name()) {
                self.registry.register(tool);
            }
        }
        self
    }

    /// Discover skills in `scopes`, lowest precedence first, and register the
    /// `skill` tool if any were found. Nothing is registered for an empty set:
    /// a tool whose whole index is empty costs schema space and buys nothing.
    ///
    /// Split out from `register_builtins_filtered` so a caller can say which
    /// directories to look in. The env driven version above reads whatever
    /// the machine has installed, which is right in production and wrong in a
    /// test.
    pub fn register_skills(self, scopes: &[PathBuf]) -> Self {
        let choice = crate::skill_routing::TierChoice::from_env();
        self.register_skills_with(scopes, &choice)
    }

    /// `register_skills` with the override passed in rather than read from
    /// `ZORP_SKILL_TIER`, so a test can say what it wants without touching
    /// the process environment.
    ///
    /// The offer is applied to the registry the tool is built from, so a
    /// withheld skill is absent from the index, from the schema's `enum`, and
    /// from the lookup behind `run`. Asked for by name anyway, it is the
    /// same "no skill named" error an invented name gets. Discovery is not
    /// involved: the full set is what was found, and every listing a person
    /// reads still shows it.
    pub fn register_skills_with(
        mut self,
        scopes: &[PathBuf],
        choice: &crate::skill_routing::TierChoice,
    ) -> Self {
        let (found, warnings) = zorp_skill::SkillRegistry::discover(scopes);
        // A skipped skill is reported, never swallowed. Someone whose skill
        // stopped appearing needs to be told why.
        for warning in warnings {
            eprintln!("zorp-agent: {warning}");
        }
        let offer = self.skill_offer(choice);
        let withheld = offer.withheld(found.iter().map(|s| s.name.as_str()));
        if !withheld.is_empty() {
            // Said where the CLI's other skill warnings go. The browser says
            // it in the skills panel, from the same function.
            eprintln!(
                "zorp-agent: not offering {} to this model. {}",
                withheld.join(", "),
                offer.reason
            );
        }
        let skills = found.filtered(|skill| offer.offers(&skill.name));
        if !skills.is_empty() {
            self.registry
                .register(Box::new(crate::skill_tool::SkillTool::new(skills)));
        }
        self
    }

    pub fn background_process_count(&mut self) -> usize {
        self.cx.background_process_count()
    }

    /// Return the names of registered tools (used by /commands in chat).
    pub fn tool_names(&self) -> Vec<String> {
        self.registry.tool_names()
    }

    /// The model this agent talks to.
    ///
    /// Exposed so a caller can start a second, separate agent against
    /// the same endpoint without inheriting this one's history or
    /// tools. `investigate` uses it for the forecast, which has to be a
    /// clean call: an agent that had already read the task would be
    /// forecasting with knowledge it is meant to be predicting from.
    pub fn model(&self) -> &dyn Model {
        self.model.as_ref()
    }

    pub fn session_reasoning_mode(&self) -> Option<crate::reasoning::ReasoningMode> {
        self.model.session_reasoning_mode()
    }

    pub fn set_session_reasoning_mode(
        &mut self,
        mode: Option<crate::reasoning::ReasoningMode>,
    ) -> Result<(), BoxErr> {
        self.model.set_session_reasoning_mode(mode)
    }

    /// Run one task to completion (or a limit/error). Appends the task as a user
    /// message and loops: call the model with the available tool schemas, execute
    /// any tool calls, feed results back, and finish when the model stops
    /// requesting tools. Unknown tools are reported back as an error observation.
    pub fn run(&mut self, task: &str) -> Outcome {
        self.run_multimodal(vec![ContentPart::Text(task.to_string())])
    }

    pub fn run_multimodal(&mut self, parts: Vec<ContentPart>) -> Outcome {
        #[cfg(feature = "otel")]
        let redacted_task = crate::sandbox::redact_secrets(
            &parts
                .iter()
                .filter_map(|p| match p {
                    ContentPart::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(""),
        );
        #[cfg(feature = "otel")]
        let span = tracing::span!(
            tracing::Level::INFO,
            "agent_run",
            zorp.task = redacted_task.as_str(),
            zorp.max_steps = self.max_steps
        );
        #[cfg(feature = "otel")]
        let _guard = span.enter();

        self.trace(|seq, identity| TraceEvent::RunStart {
            seq,
            allowed_paths: allowed_paths_from_env(),
            identity,
        });

        self.push_message(Message::user_multimodal(parts), MessageMetadata::default());
        self.run_loop()
    }

    /// Continue a seeded transcript (from `with_messages`) without appending a
    /// new task.
    pub fn resume(&mut self) -> Outcome {
        #[cfg(feature = "otel")]
        let span = tracing::span!(
            tracing::Level::INFO,
            "agent_run",
            zorp.max_steps = self.max_steps
        );
        #[cfg(feature = "otel")]
        let _guard = span.enter();

        self.trace(|seq, identity| TraceEvent::RunStart {
            seq,
            allowed_paths: allowed_paths_from_env(),
            identity,
        });

        self.run_loop()
    }

    /// Flush any newly-appended messages and file changes to the recorder.
    fn sync(&mut self) {
        if self.recorder.is_none() {
            return;
        }
        while self.recorded_messages < self.messages.len() {
            let m = self.messages[self.recorded_messages].clone();
            let metadata = self
                .message_metadata
                .get(self.recorded_messages)
                .cloned()
                .unwrap_or_default();
            if let Some(r) = self.recorder.as_mut() {
                r.message_with_metadata(&m, &metadata);
            }
            self.recorded_messages += 1;
        }
        while self.recorded_changes < self.cx.changes().len() {
            let c = self.cx.changes()[self.recorded_changes].clone();
            if let Some(r) = self.recorder.as_mut() {
                r.change(&c);
            }
            self.recorded_changes += 1;
        }
    }

    /// Keep the transcript inside the context budget by replacing old
    /// tool-result and tool-call argument bodies with short elision markers.
    ///
    /// This is the same mechanism the byte cap has always used, now driven by
    /// two triggers instead of one: the 512 KiB cap on accumulated tool
    /// results and tool-call arguments, which is always on, and a token target
    /// derived from the context window when anybody has said how large it is.
    /// One mechanism, two triggers, deliberately: a second pass eliding the
    /// same bodies for its own reasons would double-count what it freed and the
    /// two would disagree about what is left.
    ///
    /// Messages are rewritten in place and never removed. `sync` tracks how
    /// much of the transcript has been persisted by index, so a shifting
    /// index would re-record or skip. Dropping whole messages is only safe
    /// before a run starts, which is where `plan_seed` does it.
    ///
    /// The elision never reaches the store. What the model is sent shrinks;
    /// what was said does not.
    fn enforce_history_budget(&mut self) -> CompactionReport {
        let budget = self.context_budget.clone();
        let report = compact_tool_results(&mut self.messages, &budget);
        // Silent context loss is how an agent starts confidently
        // contradicting itself, so the user is told each time it happens.
        if let Some(text) = report.notice() {
            self.renderer.notice(&text);
        }
        // Stage two, after stage one and never instead of it. Cheap and
        // deterministic first; a model call only for what that could not
        // free.
        self.summarize_if_still_over(&budget);
        report
    }

    /// Stage two: replace the older messages with a summary the model
    /// writes, when stage one has not freed enough.
    ///
    /// Every guard here is a reason not to make a model call. The window
    /// has to be known, because an unknown window has no target to be over.
    /// Something has to be attached to write the summary. The transcript
    /// has to be over that target after stage one ran. And the turn has to
    /// have attempts left.
    ///
    /// What it does on success is the delicate part, and it is delicate for
    /// one reason: `sync` tracks what it has persisted by index. Everything
    /// being replaced was already persisted, by the `sync()` that runs
    /// immediately before this on every step. So the cursor moves down by
    /// exactly the number of messages the block replaced, minus the one the
    /// block itself occupies, and `sync` then offers the recorder nothing:
    /// not the messages, which it already has, and above all not the block,
    /// which must never be written into the conversation.
    fn summarize_if_still_over(&mut self, budget: &ContextBudget) {
        let Some(target) = budget.target_tokens() else {
            return;
        };
        let before = estimate_tokens(&self.messages);
        if before <= target || self.summarizer.is_none() {
            return;
        }
        // A summary that is itself too long, or a window smaller than the
        // system prompt, would otherwise summarize forever. A compaction
        // that succeeded and still left the estimate over target counts as
        // an attempt, which is what closes that particular loop.
        if self.compactions_this_turn >= MAX_COMPACTIONS_PER_TURN {
            self.compaction_exhausted = Some(format!(
                "context compaction could not bring the conversation under the window after \
                 {MAX_COMPACTIONS_PER_TURN} attempts; set ZORP_CONTEXT_TOKENS to the model's \
                 real window or start a new chat"
            ));
            return;
        }
        let Some(boundary) = self.compaction_boundary() else {
            return;
        };
        self.compact_at(boundary, before, false);
    }

    /// Summarize now, because a person asked. Returns what happened.
    ///
    /// The window does not have to be known: a person asking for it is the
    /// trigger. Everything else is the automatic path, so there is one
    /// place that splices a block into a transcript and one place that
    /// moves the recorder's cursor under it.
    pub fn compact_now(&mut self, focus: Option<String>) -> Option<usize> {
        let cut = self.compaction_boundary()?;
        let before = estimate_tokens(&self.messages);
        let start = self.summarized_through.max(1).min(cut);
        let count = cut - start;
        self.compaction_focus = focus;
        self.compact_at(cut, before, true);
        self.compaction_focus = None;
        Some(count)
    }

    /// How many messages a manual compaction would summarize right now.
    pub fn compactable_messages(&self) -> usize {
        match self.compaction_boundary() {
            Some(cut) => cut - self.summarized_through.max(1).min(cut),
            None => 0,
        }
    }

    /// Where a mid-run summary should cut, or `None` when there is nothing
    /// worth cutting.
    ///
    /// Where this run's next summary should cut. See
    /// `compaction::boundary`, which is the one definition of it: the agent
    /// cuts a live transcript and the manual route cuts a stored one, and a
    /// boundary meaning two different things in those two places would put
    /// a summary and the messages it claims to cover out of step.
    fn compaction_boundary(&self) -> Option<usize> {
        let start = self.summarized_through.max(1).min(self.messages.len());
        crate::compaction::boundary(&self.messages, start)
    }

    /// How far the live transcript's indexes run ahead of the store's seqs.
    ///
    /// Both counters advance one per recorded message, so their difference
    /// is fixed for a run and is whatever the seed left it at. Zero when
    /// nothing is recording, or when the recorder does not number into a
    /// store.
    fn store_seq_offset(&self) -> i64 {
        match self.recorder.as_ref().and_then(|r| r.next_message_seq()) {
            Some(next) => self.recorded_messages as i64 - next,
            None => 0,
        }
    }

    /// Write a summary covering `messages[start..cut]` and put the block in
    /// their place. `start` is the front of the transcript that is not
    /// already summarized.
    fn compact_at(&mut self, cut: usize, before: u64, manual: bool) {
        let start = self.summarized_through.max(1).min(cut);
        let older: Vec<Message> = self.messages[start..cut].to_vec();
        let count = older.len();
        self.compactions_this_turn += 1;
        self.renderer.compacting(count, before, manual);

        let focus = self.compaction_focus.clone();
        let written = match self.summarizer.as_mut() {
            Some(summarizer) => summarizer.summarize(&older, focus.as_deref()),
            None => Err("no summarizer is attached".to_string()),
        };

        let summary = match written {
            Ok(summary) => summary,
            Err(reason) => {
                // The transcript is left exactly as stage one left it,
                // which is what a turn ran on before any of this existed.
                self.renderer.compacted(&CompactionOutcome {
                    ok: false,
                    boundary_seq: None,
                    tokens_before: before,
                    tokens_after: before,
                    summary: None,
                    reason: Some(reason),
                    manual,
                });
                return;
            }
        };

        // Everything about to be replaced has already been persisted: the
        // `sync()` on this step ran before `enforce_history_budget`, and a
        // manual compaction runs between turns. If that ever stops being
        // true, the cursor arithmetic below silently drops messages from
        // the store, so it is asserted rather than assumed.
        debug_assert!(
            self.recorded_messages >= cut,
            "compaction replaced messages the recorder has not been handed: \
             recorded {} of {cut}",
            self.recorded_messages
        );

        // A store seq, never a live index. See `RunRecorder::next_message_seq`.
        let boundary_seq = (cut as i64) - 1 - self.store_seq_offset();
        let block = crate::compaction::block(&summary, &crate::compaction::block_nonce(&summary));
        self.messages.splice(start..cut, std::iter::once(block));
        self.message_metadata
            .splice(start..cut, std::iter::once(MessageMetadata::default()));
        // One message where `count` were, so the cursor comes down by
        // `count - 1`. Saturating, because a recorder that was somehow
        // behind must not underflow into re-recording the whole transcript.
        self.recorded_messages = self
            .recorded_messages
            .saturating_sub(count.saturating_sub(1));
        // The block is at `start`, and everything at or before it is now
        // summarized.
        self.summarized_through = start + 1;
        // A turn note keeps its place in front of the turn's own message.
        // If that message was itself summarized, the note goes right after
        // the block.
        if let Some((at, _)) = self.turn_note.as_mut() {
            if *at >= cut {
                *at -= count.saturating_sub(1);
            } else if *at > start {
                *at = start + 1;
            }
        }

        let after = estimate_tokens(&self.messages);
        if let Some(recorder) = self.recorder.as_mut() {
            recorder.compaction(&crate::session::Compaction {
                id: 0,
                boundary_seq,
                summary: summary.clone(),
                focus,
                model: self.model.identity().unwrap_or_default().to_string(),
                tokens_before: before as i64,
                tokens_after: after as i64,
                manual,
                created: 0,
            });
        }
        self.renderer.compacted(&CompactionOutcome {
            ok: true,
            boundary_seq: Some(boundary_seq),
            tokens_before: before,
            tokens_after: after,
            summary: Some(summary),
            reason: None,
            manual,
        });
        // The meter is drawn from `context` frames and nothing else, so it
        // has to hear about a transcript that just got smaller. Reported
        // here, where the window is known, rather than computed in the
        // browser: two estimators would disagree and one of them would be
        // on the page.
        let limit_tokens = self.context_budget.limit_tokens;
        self.renderer.context(&ContextUsage {
            used_tokens: after,
            source: UsageSource::Estimated,
            limit_tokens,
        });
    }

    /// Take the window a provider stated while refusing the request, and
    /// make room under it. True when the transcript changed and the estimate
    /// now fits, so the same step is worth sending once more.
    ///
    /// The window stays unknown by default. This is not a guess and not a
    /// probe: the provider put the number in its own error, and that is the
    /// one number it is safe to adopt. The compaction is the same
    /// deterministic one every other trigger uses, and nothing here reaches
    /// the store. A window already at or under what the provider stated
    /// changes nothing, because the transcript was compacted under it before
    /// the request went out. See docs/DECISIONS.md (2026-09-03).
    fn adopt_stated_window(&mut self, stated: &StatedWindow) -> bool {
        if self
            .context_budget
            .limit_tokens
            .is_some_and(|limit| limit <= stated.n_ctx)
        {
            return false;
        }
        self.context_budget.limit_tokens = Some(stated.n_ctx);
        self.renderer.notice(&format!(
            "the provider stated a {} token context window; compacting to fit it and \
             sending this step once more",
            stated.n_ctx
        ));
        let report = self.enforce_history_budget();
        let fits = self
            .context_budget
            .target_tokens()
            .is_some_and(|target| estimate_tokens(&self.messages) <= target);
        // Nothing elided means the same bytes would go out again, and the
        // provider has already answered those.
        !report.is_empty() && fits
    }

    #[cfg(test)]
    fn enforce_history_budget_with(&mut self, tool_result_bytes: usize) {
        let budget = ContextBudget {
            tool_result_bytes,
            ..ContextBudget::default()
        };
        compact_tool_results(&mut self.messages, &budget);
    }

    /// What the request that just went out cost, and how sure we are.
    ///
    /// Reported usage is preferred over the estimator wherever the provider
    /// gives it, because it is a fact about a request that happened rather
    /// than arithmetic on string lengths. The two are labelled differently
    /// all the way to the browser.
    fn report_context(&mut self, telemetry: &crate::reasoning::CompletionTelemetry) {
        let limit_tokens = self.context_budget.limit_tokens;
        let usage = match telemetry.usage.and_then(|u| u.input_tokens) {
            Some(used_tokens) => ContextUsage {
                used_tokens,
                source: UsageSource::Reported,
                limit_tokens,
            },
            None => ContextUsage {
                used_tokens: estimate_tokens(&self.messages),
                source: UsageSource::Estimated,
                limit_tokens,
            },
        };
        self.renderer.context(&usage);
    }

    fn run_loop(&mut self) -> Outcome {
        let schemas = self.registry.schemas();
        self.add_tool_guidelines();
        let mut step = 0;
        let mut repeats = RepeatGuard::default();
        let mut failures = FailureGuard::default();
        // The guards correct `REPEAT_CORRECTIONS` times per run, then stop.
        let mut repeat_corrections = 0usize;
        let mut correction_due: Option<String> = None;
        let mut failed_verify_changes: Option<usize> = None;
        let mut failed_verify_attempts = 0;
        let mut denial_streak = 0usize;
        // Set when the model refuses a request for its images. Per run, so a
        // person who moves to a model that can see gets their images back.
        let mut images_refused = false;
        // Re-asks spent on the step in progress. Outside the loop because a
        // re-ask goes back round it, so the count has to survive the trip;
        // reset once a step's reply lands.
        let mut reasks = 0usize;
        // Replies cut off at the output limit before any text, per run.
        let mut thought_only_cuts = 0usize;
        // Per turn, so a long conversation gets its three attempts on every
        // message rather than three for its whole life.
        self.compactions_this_turn = 0;
        self.compaction_exhausted = None;
        let outcome = 'run: loop {
            self.sync();
            self.enforce_history_budget();
            // Compaction has run out of attempts and the transcript is
            // still too big. Ending here with something a person can act on
            // beats sending a request the provider will refuse.
            if let Some(reason) = self.compaction_exhausted.take() {
                break Outcome::Error(reason.into());
            }
            if step >= self.max_steps {
                break Outcome::StepLimit;
            }
            if self.cancel.load(Ordering::SeqCst) {
                break Outcome::Cancelled;
            }
            // After every check that can end the run, so a message is only
            // taken by a step that is about to send it. One taken and then
            // not sent would be stored and reported as in, and never read.
            let steered = match &self.steer {
                Some(inbox) => std::mem::take(&mut *inbox.lock().unwrap()),
                None => Vec::new(),
            };
            if !steered.is_empty() {
                for text in steered {
                    self.renderer.steered(&text);
                    self.push_message(Message::user(text), MessageMetadata::default());
                }
                self.sync();
            }

            #[cfg(feature = "otel")]
            let step_span =
                tracing::span!(tracing::Level::INFO, "agent_step", zorp.step_number = step);
            #[cfg(feature = "otel")]
            let _step_guard = step_span.enter();

            // One step is sent at most twice. A provider that states its
            // window while refusing the request for its size has said what
            // the window is, so it is adopted, the transcript is compacted
            // under it, and the same request goes once more. Never a loop:
            // a second refusal ends the run with an error a person can read.
            // See docs/DECISIONS.md (2026-09-03).
            let mut retried = false;
            let (completion, duration, held) = loop {
                self.renderer.working();
                let start = std::time::Instant::now();
                // Text that could still turn out to be a tool call written
                // as text is held back, so the browser never shows a call
                // the loop then runs and strips. It is released the moment
                // it stops looking like one, or after the reply ends.
                let mut held = String::new();
                let mut holding = true;
                // Streaming path. Models that cannot stream fall back to the
                // buffered call and report their answer as one delta, so this
                // is the same code path for both and there is no second
                // branch here to keep in step.
                let renderer = std::cell::RefCell::new(&mut self.renderer);
                // A turn note rides the request and nothing else. Cloning
                // the transcript is the price, paid only on a turn that has
                // one.
                let noted: Vec<Message>;
                let outgoing: &[Message] = match &self.turn_note {
                    Some((at, note)) => {
                        let at = (*at).min(self.messages.len());
                        noted = [
                            &self.messages[..at],
                            std::slice::from_ref(note),
                            &self.messages[at..],
                        ]
                        .concat();
                        &noted
                    }
                    None => &self.messages,
                };
                let blind: Vec<Message>;
                let outgoing = if images_refused {
                    blind = outgoing.iter().map(Message::without_images).collect();
                    &blind
                } else {
                    outgoing
                };
                let completed = self.model.complete_streaming(
                    outgoing,
                    &schemas,
                    &crate::reasoning::CompletionOptions::default(),
                    Some(&self.cancel),
                    &mut |text| renderer.borrow_mut().notice(text),
                    &mut |chunk| {
                        if !holding {
                            return renderer.borrow_mut().assistant_delta(chunk);
                        }
                        held.push_str(chunk);
                        if !crate::model::may_open_text_tool_call(&held) {
                            holding = false;
                            renderer
                                .borrow_mut()
                                .assistant_delta(&std::mem::take(&mut held));
                        }
                    },
                );
                let duration = start.elapsed().as_millis() as u64;
                self.renderer.working_done();
                let e = match completed {
                    Ok(completion) => break (completion, duration, held),
                    Err(e) => e,
                };
                // A cancel raised while the model was replying surfaces
                // here, because abandoning a half-arrived response is a
                // read that stopped early and that is what a transport
                // failure looks like from below. The token says which it
                // was, not the message.
                //
                // Nothing is pushed for the abandoned response, and that
                // is the point. A message cut off partway has text that
                // stops mid-sentence and tool calls that may be half
                // parsed, and recording one would leave an assistant turn
                // with calls that no tool result ever answers. The next
                // turn would then send the provider a transcript it is
                // entitled to reject. Better to have not spoken.
                if self.cancel.load(Ordering::SeqCst) {
                    break 'run Outcome::Cancelled;
                }
                self.trace(|seq, identity| TraceEvent::InfrastructureError {
                    seq,
                    message: e.to_string(),
                    identity,
                });
                // The provider dropped the answer after deltas had reached
                // the caller. The transport was right not to send again,
                // and nothing was pushed for the step, so the loop discards
                // it and asks once more with a fresh request. Round the
                // outer loop rather than this one, so the re-ask is a step
                // like any other: it is counted, checked against
                // `max_steps`, and cancellable. Bounded, because a provider
                // that drops every stream is not going to stop.
                if let Some(crate::streaming::InStreamError::Dropped { events, .. }) =
                    e.downcast_ref::<crate::streaming::InStreamError>()
                {
                    if reasks < REASKS_PER_STEP {
                        reasks += 1;
                        eprintln!(
                            "zorp-agent: the provider dropped the answer after {events} events; \
                             asking again (re-ask {reasks} of {REASKS_PER_STEP})"
                        );
                        self.renderer
                            .assistant_withdrawn(*events, reasks, REASKS_PER_STEP);
                        step += 1;
                        continue 'run;
                    }
                    break 'run Outcome::Error(
                        format!(
                            "{e}; this step was asked again {REASKS_PER_STEP} times \
                             (REASKS_PER_STEP) and the provider dropped every one"
                        )
                        .into(),
                    );
                }
                let Some(stated) = stated_window(&e.to_string()) else {
                    // A model that cannot see refuses the whole request, and
                    // the image is stored, so every later turn would fail the
                    // same way. Send the step once more without the images.
                    if !images_refused
                        && self.messages.iter().any(Message::has_images)
                        && crate::image_input::refuses_images(&e.to_string())
                    {
                        images_refused = true;
                        eprintln!("zorp-agent: the provider refused the images: {e}");
                        self.renderer.notice(
                            "The model did not accept the attached image, so this was sent \
                             without it. Pick a model that reads images to have it looked at.",
                        );
                        continue;
                    }
                    break 'run Outcome::Error(e);
                };
                // The raw refusal stays on stderr, where the workspace says
                // this kind of thing, so the readable error hides nothing.
                eprintln!("zorp-agent: the provider refused the request for its size: {e}");
                if !retried && self.adopt_stated_window(&stated) {
                    retried = true;
                    continue;
                }
                break 'run Outcome::Error(stated.explain().into());
            };
            let mut msg = completion.message;
            let telemetry = completion.telemetry;
            // A small local model sometimes writes its tool call as text.
            // Recovered calls replace the text and take the ordinary path
            // below, policy and approval included. The strict rule is on
            // `recover_text_tool_calls`.
            let recovered = if msg.tool_calls.is_empty() && msg.finish_reason != "length" {
                crate::model::recover_text_tool_calls(&msg.content, self.messages.len(), &|name| {
                    self.registry.has_tool(name)
                })
            } else {
                None
            };
            match recovered {
                Some(calls) => {
                    msg.tool_calls = calls;
                    msg.content.clear();
                }
                None if !held.is_empty() => self.renderer.assistant_delta(&held),
                None => {}
            }
            // The reply landed, so the next step starts with its own budget.
            reasks = 0;

            let usage = telemetry.actual_reasoning_tokens.unwrap_or(0) as u32;
            self.trace(|seq, identity| TraceEvent::Turn {
                seq,
                tokens_used: usage,
                duration_ms: duration,
                output_tokens: telemetry.usage.and_then(|u| u.output_tokens),
                identity,
            });

            // Before the reply is appended, so the number describes the
            // request that was actually sent rather than the transcript that
            // exists a line later.
            self.report_context(&telemetry);

            let mut assistant_msg =
                Message::assistant_with_calls(msg.content.clone(), msg.tool_calls.clone());
            assistant_msg.reasoning_content = msg.reasoning_content.clone();
            let metadata = MessageMetadata::from(&telemetry);
            self.push_message(assistant_msg, metadata);

            let stopped_nudge = match msg.finish_reason.as_str() {
                crate::streaming::REASONING_CAP => Some(REASONING_CAP_NUDGE),
                crate::streaming::REASONING_LOOP => Some(REASONING_LOOP_NUDGE),
                _ => None,
            };
            if let Some(nudge) = stopped_nudge {
                // A bare nudge rarely broke a loop: the looping reasoning is
                // not sent back, so the model rebuilt the same thoughts from
                // the same context. Quoting the line it kept repeating names
                // the step it was circling. See ADR 0180.
                let nudge = match msg
                    .reasoning_content
                    .as_deref()
                    .filter(|_| msg.finish_reason == crate::streaming::REASONING_LOOP)
                    .and_then(crate::streaming::most_repeated_line)
                {
                    Some(line) => format!(
                        "{nudge} The line you kept repeating was: \"{line}\". If it names a \
                         step, take that step now; if it is a doubt, settle it with one command."
                    ),
                    None => nudge.to_string(),
                };
                self.push_message(Message::user(nudge), MessageMetadata::default());
                step += 1;
                continue;
            }
            if msg.tool_calls.is_empty() {
                // The provider stopped the model at its output limit. What
                // came back is the front half of something, not an answer,
                // and a run that returns it as one reads exactly like a run
                // that finished. See docs/DECISIONS.md (2026-09-03).
                if msg.finish_reason == "length" {
                    // Nothing came back but reasoning: the model thought until
                    // the limit and never acted. Nothing partial would be
                    // mistaken for an answer, so tell it to act and ask
                    // again, a bounded number of times. The cut reply is
                    // already in the transcript. See docs/DECISIONS.md
                    // (2026-12-23).
                    if msg.content.trim().is_empty() && thought_only_cuts < THOUGHT_ONLY_RETRIES {
                        thought_only_cuts += 1;
                        eprintln!(
                            "zorp-agent: the reply was all reasoning when the provider's output \
                             limit cut it off; asking for the next action (retry \
                             {thought_only_cuts} of {THOUGHT_ONLY_RETRIES})"
                        );
                        self.push_message(
                            Message::user(THOUGHT_ONLY_NUDGE),
                            MessageMetadata::default(),
                        );
                        step += 1;
                        continue;
                    }
                    break Outcome::Error(
                        format!(
                            "the model's reply was cut off at the provider's output limit \
                         (finish_reason=length) after {} bytes; the partial text is in the \
                         transcript and is not an answer",
                            msg.content.len()
                        )
                        .into(),
                    );
                }
                // The reply ended normally but said nothing and called
                // nothing. Muse and Nemotron each ended a Terminal-Bench task
                // this way, minutes in, and the empty text was taken as the
                // answer. Ask again under the same per-run bound as a reply
                // cut off at the limit; after that the empty answer stands.
                // See docs/DECISIONS.md (2026-12-23).
                if msg.content.trim().is_empty() && thought_only_cuts < THOUGHT_ONLY_RETRIES {
                    thought_only_cuts += 1;
                    eprintln!(
                        "zorp-agent: the reply had no text and no tool call; asking again \
                         (retry {thought_only_cuts} of {THOUGHT_ONLY_RETRIES})"
                    );
                    self.push_message(Message::user(EMPTY_REPLY_NUDGE), MessageMetadata::default());
                    step += 1;
                    continue;
                }
                if ends_inside_backticks(&msg.content) && thought_only_cuts < THOUGHT_ONLY_RETRIES {
                    thought_only_cuts += 1;
                    eprintln!(
                        "zorp-agent: the reply stopped inside an open backtick; asking the model \
                         to continue (retry {thought_only_cuts} of {THOUGHT_ONLY_RETRIES})"
                    );
                    self.push_message(Message::user(CUT_REPLY_NUDGE), MessageMetadata::default());
                    step += 1;
                    continue;
                }
                if self
                    .verifier
                    .as_ref()
                    .is_some_and(|verifier| !verifier.is_empty())
                    && !self.cx.changes().is_empty()
                {
                    self.trace(|seq, identity| TraceEvent::VerifierStart { seq, identity });

                    let report = self.verifier.as_ref().unwrap().run(&self.cx);
                    for r in &report.results {
                        self.renderer.verify(&r.command, r.passed);
                    }

                    let passed = report.all_passed();
                    self.trace(|seq, identity| TraceEvent::VerifierResult {
                        seq,
                        passed,
                        identity,
                    });

                    if !report.all_passed() {
                        let changes = self.cx.changes().len();
                        if failed_verify_changes == Some(changes) {
                            failed_verify_attempts += 1;
                        } else {
                            failed_verify_changes = Some(changes);
                            failed_verify_attempts = 1;
                        }
                        if failed_verify_attempts >= VERIFY_NO_PROGRESS_ATTEMPTS {
                            break Outcome::VerificationFailed {
                                attempts: failed_verify_attempts,
                            };
                        }
                        self.push_message(
                            Message::user(report.observation()),
                            MessageMetadata::default(),
                        );
                        step += 1;
                        continue;
                    }
                }
                self.trace(|seq, identity| TraceEvent::AssistantClaim {
                    seq,
                    content_length: msg.content.len(),
                    identity,
                });
                break Outcome::Complete(msg.content);
            }
            let mut stop: Option<Outcome> = None;
            let mut turn_tool_output_bytes = 0usize;
            for call in &msg.tool_calls {
                if self.cancel.load(Ordering::SeqCst) {
                    stop = Some(Outcome::Cancelled);
                    break;
                }
                // A known alias runs as the real tool from here on, so policy,
                // both guards and the renderer all see `run_command`.
                let aliased = self.registry.resolve_alias(call);
                let call = aliased.as_ref().unwrap_or(call);

                #[cfg(feature = "otel")]
                let sanitized_args = sanitize_arguments(&call.name, &call.arguments);
                #[cfg(feature = "otel")]
                let redacted_args = crate::sandbox::redact_secrets(&sanitized_args);
                #[cfg(feature = "otel")]
                let tool_span = tracing::span!(
                    tracing::Level::INFO,
                    "tool_execute",
                    zorp.tool_name = call.name.as_str(),
                    zorp.tool_arguments = %redacted_args,
                    zorp.tool_summary = tracing::field::Empty
                );
                #[cfg(feature = "otel")]
                let _tool_guard = tool_span.enter();

                self.trace(|seq, identity| TraceEvent::ToolCall {
                    seq,
                    tool_name: call.name.clone(),
                    call_hash: call_hash(call),
                    identity,
                });

                let mut out = if let Some((error, raw)) = call.malformed_arguments() {
                    // The provider sent an argument string that was not valid
                    // JSON. Surface the parse error to the model instead of
                    // dispatching the tool with garbage arguments.
                    ToolOutput::new(
                        format!(
                            "error: tool call arguments were not valid JSON ({error}); \
                             raw arguments: {raw}"
                        ),
                        "error",
                    )
                } else if let Some(key) = copied_marker_argument(call) {
                    // Compaction replaced an old argument with a marker and the
                    // model copied the marker back as this call's value. It is
                    // a placeholder, not an argument, and must never reach a
                    // tool: the shell ran one and said 127.
                    ToolOutput::new(
                        format!(
                            "error: argument '{key}' is a compaction placeholder copied from \
                             an older turn, not a value. The original was left out of this \
                             request to save space and the file on disk is the source of \
                             truth. Supply the real {key}, or read the file with read_file."
                        ),
                        "error",
                    )
                } else if !self.registry.has_tool(&call.name) {
                    // A tool that does not exist is the model's mistake, not a
                    // refusal. It gets an error naming the real tools and does
                    // not count toward `DENIAL_STREAK_LIMIT`.
                    self.registry.dispatch(call, &mut self.cx)
                } else {
                    match self.policy.decide(call) {
                        Decision::Allow => self.run_tool(call),
                        Decision::Ask if self.approval.allows(call) => self.run_tool(call),
                        Decision::Ask => ToolOutput::new("denied: approval required", "denied"),
                        Decision::Deny(reason) => {
                            ToolOutput::new(format!("denied: {reason}"), "denied")
                        }
                    }
                };
                if turn_tool_output_bytes.saturating_add(out.content.len()) > TURN_TOOL_OUTPUT_CAP {
                    let target = call
                        .arguments
                        .get("path")
                        .and_then(|value| value.as_str())
                        .map(|path| format!(" path {path}"))
                        .or_else(|| {
                            call.arguments
                                .get("command")
                                .and_then(|value| value.as_str())
                                .map(|command| format!(" command {command}"))
                        })
                        .unwrap_or_default();
                    out = ToolOutput::new(
                        format!(
                            "tool output withheld because this turn's tool output is already over \
                             budget: {}{}. Read a smaller range or run the command with head.",
                            call.name, target
                        ),
                        "withheld: turn tool output budget",
                    );
                } else {
                    turn_tool_output_bytes =
                        turn_tool_output_bytes.saturating_add(out.content.len());
                }
                if self.cancel.load(Ordering::SeqCst) {
                    stop = Some(Outcome::Cancelled);
                    break;
                }
                let succeeded =
                    !matches!(out.summary.as_str(), "denied" | "error" | "unknown tool");
                self.trace(|seq, identity| TraceEvent::ToolResult {
                    seq,
                    tool_name: call.name.clone(),
                    success: succeeded,
                    identity,
                });
                while self.trace_emitted_changes < self.cx.changes().len() {
                    if self.trace_file.is_none() {
                        self.trace_emitted_changes = self.cx.changes().len();
                        break;
                    }
                    let path = self.cx.changes()[self.trace_emitted_changes].path.clone();
                    self.trace(|seq, identity| TraceEvent::Mutation {
                        seq,
                        path,
                        identity,
                    });
                    self.trace_emitted_changes += 1;
                }
                self.renderer.tool_described(
                    &call.display_name(),
                    &out.summary,
                    call.description(),
                );
                // The summary stays the one word everything else matches on.
                // The reason is shown beside it, read from the result the
                // model is about to get and never written back into it.
                if !succeeded {
                    if let Some(reason) = crate::render::refusal_reason(&out.content) {
                        self.renderer.tool_refused(&reason);
                    }
                }

                #[cfg(feature = "otel")]
                {
                    tool_span.record("zorp.tool_summary", &out.summary);
                    let redacted_out = crate::sandbox::redact_secrets(&out.content);
                    tracing::event!(tracing::Level::INFO, name = "tool_output", content = %redacted_out);
                }

                if out.summary == "denied" {
                    denial_streak += 1;
                } else {
                    denial_streak = 0;
                }
                // Both guards see every call. The exact one is asked first so
                // an identical repeat keeps its own wording.
                let changes = self.cx.changes().len();
                let identical = repeats.observe(call, &out.content, changes);
                let failing = failures.observe(call, &out.summary, changes);
                let correction = if identical {
                    Some(repeat_correction(call))
                } else {
                    failing
                };
                // After the guards, which compare content, so a ticking
                // clock cannot hide a repeat.
                let content = match self.cx.time_left() {
                    Some(left) => format!("{}\n{}", out.content, crate::deadline::left_note(left)),
                    None => out.content,
                };
                self.push_message(
                    Message::tool_result(&call.id, content),
                    MessageMetadata::default(),
                );
                if let Some(correction) = correction {
                    if repeat_corrections == REPEAT_CORRECTIONS {
                        stop = Some(Outcome::RepeatedAction);
                        break;
                    }
                    // First trip: the model gets one correction and both
                    // streaks start over. The message waits until every call
                    // in this reply has its result, because a message between
                    // a call and its result is a transcript a provider may
                    // refuse.
                    repeat_corrections += 1;
                    correction_due = Some(correction);
                    repeats = RepeatGuard::default();
                    failures = FailureGuard::default();
                    denial_streak = 0;
                }
                if denial_streak >= DENIAL_STREAK_LIMIT {
                    stop = Some(Outcome::Blocked);
                    break;
                }
            }
            if let Some(outcome) = stop {
                break outcome;
            }
            if let Some(correction) = correction_due.take() {
                self.push_message(Message::user(correction), MessageMetadata::default());
            }
            step += 1;
        };
        self.sync();
        let reason = match &outcome {
            Outcome::Complete(_) => "complete",
            Outcome::StepLimit => "step_limit",
            Outcome::VerificationFailed { .. } => "verification_failed",
            Outcome::Cancelled => "cancelled",
            Outcome::RepeatedAction => "repeated_action",
            Outcome::Blocked => "blocked",
            Outcome::Error(_) => "error",
        };
        self.trace(|seq, identity| TraceEvent::Termination {
            seq,
            reason: reason.to_string(),
            identity,
        });
        self.trace(|seq, identity| TraceEvent::RunEnd { seq, identity });
        outcome
    }
}

pub(crate) fn canonical_to_string(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            let mut out = String::new();
            out.push('{');
            for (i, (k, v)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap());
                out.push(':');
                out.push_str(&canonical_to_string(v));
            }
            out.push('}');
            out
        }
        serde_json::Value::Array(arr) => {
            let mut out = String::new();
            out.push('[');
            for (i, v) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_to_string(v));
            }
            out.push(']');
            out
        }
        _ => val.to_string(),
    }
}

#[cfg(feature = "otel")]
fn sanitize_arguments(name: &str, args: &serde_json::Value) -> String {
    match name {
        "run_command" | "write_file" | "apply_patch" => {
            if let Some(obj) = args.as_object() {
                let mut map = serde_json::Map::new();
                for (k, v) in obj {
                    if k == "command" || k == "content" || k == "patch" {
                        map.insert(
                            k.clone(),
                            serde_json::Value::String("<redacted>".to_string()),
                        );
                    } else {
                        map.insert(k.clone(), v.clone());
                    }
                }
                canonical_to_string(&serde_json::Value::Object(map))
            } else {
                canonical_to_string(args)
            }
        }
        _ => canonical_to_string(args),
    }
}

/// Build the `web_search` built-in from the environment, or say why it
/// cannot exist.
///
/// One function so that registering the tool and answering whether the tool
/// is there can never drift apart. `web_search_availability` below is the
/// same question asked without keeping the answer.
#[cfg(feature = "search")]
fn web_search_tool() -> Result<crate::search_tool::WebSearch, String> {
    let selected = std::env::var(SEARCH_PROVIDER_VAR).ok();
    search_provider(selected.as_deref()).map(crate::search_tool::WebSearch::new)
}

/// Picks which search provider `web_search` talks to. Read from the
/// environment, in `web_search_tool` and nowhere else, and never from a
/// flavor manifest: a workspace file the model can write must not move where
/// queries go, which is the same reason the Tavily key is not in one either.
pub const SEARCH_PROVIDER_VAR: &str = "ZORP_SEARCH_PROVIDER";

/// The providers `SEARCH_PROVIDER_VAR` can name, in the order an error lists
/// them. The first is the default.
#[cfg(feature = "search")]
const SEARCH_PROVIDERS: [&str; 2] = ["tavily", "searxng"];

/// Build the provider `selected` names. Unset or blank means `tavily`, so
/// everything that worked before a second provider existed still works
/// without anyone setting anything.
///
/// A value that names no provider is an error, and never a quiet fallback to
/// the default. Somebody who wrote `searxgn` meant to keep their queries on
/// their own instance, and sending them to a vendor instead is the one
/// outcome worse than no search at all. The error names the variable and the
/// values it takes, so it is fixable from the message alone.
///
/// Matching is exact after trimming. Provider names are the lowercase
/// identifiers `SearchProvider::name` returns, and one spelling per provider
/// is easier to grep for in a config than several.
#[cfg(feature = "search")]
fn search_provider(
    selected: Option<&str>,
) -> Result<Box<dyn zorp_search::SearchProvider + Send + Sync>, String> {
    let name = selected
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(SEARCH_PROVIDERS[0]);
    match name {
        "tavily" => zorp_search::TavilyProvider::from_env()
            .map(|provider| Box::new(provider) as Box<_>)
            .map_err(|e| e.to_string()),
        // Cannot fail to construct: no key, and a default base URL. Whether
        // an instance is actually there is found out by searching, as with
        // whether a Tavily key is one Tavily accepts.
        "searxng" => Ok(Box::new(zorp_search::SearxngProvider::from_env())),
        other => Err(format!(
            "{SEARCH_PROVIDER_VAR} is {other:?}, which names no search provider; \
             set it to one of {} or unset it for tavily",
            SEARCH_PROVIDERS.join(", ")
        )),
    }
}

/// Whether a tool is there, and when it is not, why not.
///
/// `detail` is written for a person reading a tooltip or a `curl`, so it
/// carries the provider's own words for a missing key rather than a code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolAvailability {
    pub available: bool,
    pub detail: String,
}

impl ToolAvailability {
    /// Only reachable in a build that has the tool to be available.
    #[cfg(feature = "search")]
    fn yes(detail: impl Into<String>) -> ToolAvailability {
        ToolAvailability {
            available: true,
            detail: detail.into(),
        }
    }

    fn no(detail: impl Into<String>) -> ToolAvailability {
        ToolAvailability {
            available: false,
            detail: detail.into(),
        }
    }
}

/// Whether the `web_search` built-in is actually available to an agent
/// running under `policy`, right now.
///
/// Three separate things have to hold, and a caller that checked only the
/// first would be wrong most of the time. The crate has to have been built
/// with the `search` feature, which is not on by default. The policy has to
/// permit the tool. And the selected provider has to be buildable: a
/// `ZORP_SEARCH_PROVIDER` that names a real provider, and for Tavily a key.
/// Both are read from the environment every time rather than cached, so a
/// server started without them does not have to be restarted to notice.
///
/// It answers for whichever provider is selected, through the same
/// `web_search_tool` registration calls, so the two cannot disagree about
/// which provider that is.
///
/// It reports that the tool is there, not that searching will work. Whether
/// the key is one Tavily accepts, or whether a SearXNG instance is listening
/// at its URL, is only knowable by spending a search, and this question gets
/// asked on page loads.
pub fn web_search_availability(policy: &Policy) -> ToolAvailability {
    let call = crate::model::ToolCall {
        id: String::new(),
        name: "web_search".to_string(),
        arguments: serde_json::json!({}),
    };
    if let Decision::Deny(reason) = policy.decide(&call) {
        return ToolAvailability::no(format!("the policy refuses web_search: {reason}"));
    }
    #[cfg(feature = "search")]
    match web_search_tool() {
        // Says which provider, because with two of them "registered" alone
        // does not tell anyone where a query goes. And it still says the
        // search leaves this machine whichever one it is: a SearXNG instance
        // on localhost forwards the query to the engines it aggregates, so
        // there is no provider for which that sentence stops being true.
        Ok(tool) => ToolAvailability::yes(format!(
            "web_search is registered against {}, and every search asks before it leaves this machine.",
            tool.provider_name()
        )),
        Err(e) => ToolAvailability::no(e),
    }
    #[cfg(not(feature = "search"))]
    ToolAvailability::no(
        "this zorp-agent was built without the search feature, so web_search is not compiled in.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::ApprovalMode;
    use crate::model::{AssistantMessage, ModelCompletion, ToolCall};
    use crate::sandbox::cancel_token;
    use crate::tools::{Context, Tool, ToolOutput, ToolResult};
    use serde_json::{json, Value};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Scripted {
        replies: Arc<Mutex<Vec<Result<ModelCompletion, String>>>>,
    }
    impl Scripted {
        fn new(replies: Vec<AssistantMessage>) -> Self {
            Self::new_with_results(replies.into_iter().map(Ok).collect())
        }

        fn new_with_completions(replies: Vec<ModelCompletion>) -> Self {
            Scripted {
                replies: Arc::new(Mutex::new(replies.into_iter().map(Ok).collect())),
            }
        }

        /// A script in which some calls fail the way a transport error would.
        fn new_with_results(replies: Vec<Result<AssistantMessage, String>>) -> Self {
            Scripted {
                replies: Arc::new(Mutex::new(
                    replies
                        .into_iter()
                        .map(|reply| reply.map(ModelCompletion::from))
                        .collect(),
                )),
            }
        }

        fn remaining(&self) -> usize {
            self.replies.lock().unwrap().len()
        }

        fn pop(&self) -> Result<ModelCompletion, BoxErr> {
            let mut replies = self.replies.lock().unwrap();
            if replies.is_empty() {
                return Err("no more scripted replies".into());
            }
            replies.remove(0).map_err(BoxErr::from)
        }
    }
    impl Model for Scripted {
        fn clone_box(&self) -> Box<dyn Model> {
            Box::new(self.clone())
        }
        fn complete(
            &self,
            _messages: &[Message],
            _tools: &[Value],
        ) -> Result<AssistantMessage, BoxErr> {
            self.pop().map(|completion| completion.message)
        }

        fn complete_with_options(
            &self,
            _messages: &[Message],
            _tools: &[Value],
            _options: &crate::reasoning::CompletionOptions,
        ) -> Result<ModelCompletion, BoxErr> {
            self.pop()
        }
    }

    #[test]
    fn registered_tools_put_their_rules_in_the_system_message_once() {
        let mut a = Agent::new(
            Box::new(Scripted::new(vec![text("one"), text("two")])),
            "sys",
            5,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .register(Box::new(crate::tools::fs::ReadFile))
        .register(Box::new(crate::tools::shell::RunCommand));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert!(matches!(a.run("again"), Outcome::Complete(_)));
        let system = a.transcript()[0].text().into_owned();
        assert!(system.starts_with("sys\n\n# Tool use\n"), "{system}");
        assert!(system.contains("start_background_process"), "{system}");
        assert_eq!(system.matches("# Tool use").count(), 1, "{system}");
    }

    /// With a deadline each tool result ends with the time left. Without
    /// one, nothing is added.
    #[test]
    fn a_deadline_puts_the_time_left_on_tool_results() {
        for deadline in [false, true] {
            let mut a = Agent::new(
                Box::new(Scripted::new(vec![
                    wants_tool_with("read_file", json!({"path": "missing.txt"})),
                    text("done"),
                ])),
                "sys",
                5,
                PathBuf::from("."),
                cancel_token(),
                ApprovalMode::NonInteractive,
            )
            .register(Box::new(crate::tools::fs::ReadFile));
            if deadline {
                a.cx.set_deadline(std::time::Instant::now() + std::time::Duration::from_secs(600));
            }
            assert!(matches!(a.run("hi"), Outcome::Complete(_)));
            let result = a
                .transcript()
                .iter()
                .find(|m| m.role == "tool")
                .expect("a tool result")
                .text()
                .into_owned();
            assert_eq!(
                result.ends_with("[time left: 9m]") || result.ends_with("[time left: 10m]"),
                deadline,
                "{result}"
            );
            assert!(deadline || !result.contains("time left"), "{result}");
        }
    }

    fn text(c: &str) -> AssistantMessage {
        AssistantMessage {
            content: c.to_string(),
            tool_calls: vec![],
            finish_reason: "stop".to_string(),
            reasoning_content: None,
        }
    }

    fn wants_tool(name: &str) -> AssistantMessage {
        AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".to_string(),
                name: name.to_string(),
                arguments: json!({}),
            }],
            finish_reason: "tool_calls".to_string(),
            reasoning_content: None,
        }
    }

    fn wants_tool_with(name: &str, arguments: Value) -> AssistantMessage {
        AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".to_string(),
                name: name.to_string(),
                arguments,
            }],
            finish_reason: "tool_calls".to_string(),
            reasoning_content: None,
        }
    }

    fn configured_agent(model: Scripted, approval: ApprovalMode) -> Agent {
        Agent::new(
            Box::new(model),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            approval,
        )
    }

    fn agent(model: Scripted) -> Agent {
        configured_agent(model, ApprovalMode::NonInteractive)
    }

    /// The availability answer and the two gates it reports on have to
    /// agree, in whichever build this test is compiled into.
    ///
    /// This is the test that makes the answer worth trusting. Anything that
    /// re-derived the conditions by hand would be right on the day it was
    /// written and wrong the first time registration changed, and the failure
    /// would be silent: a browser saying search is off while the agent
    /// happily searches, or the reverse. So the assertion is against
    /// `tool_names()`, which is registration itself, and against the real
    /// `Policy`, rather than against a copy of either one's reasoning.
    #[test]
    fn web_search_availability_agrees_with_the_gates_it_reports_on() {
        let _env = SEARCH_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let names = agent(Scripted::new(vec![]))
            .register_builtins_filtered(None)
            .tool_names();
        let registered = names.iter().any(|name| name == "web_search");
        let permitted = !matches!(
            Policy::default().decide(&crate::model::ToolCall {
                id: String::new(),
                name: "web_search".to_string(),
                arguments: json!({}),
            }),
            Decision::Deny(_)
        );

        let reported = web_search_availability(&Policy::default());

        assert_eq!(
            reported.available,
            registered && permitted,
            "registered {registered}, permitted {permitted}, reported {reported:?}"
        );
        assert!(
            !reported.detail.trim().is_empty(),
            "an answer with no reason is not worth showing anyone"
        );
    }

    /// Held by every test here that reads or writes the search variables.
    ///
    /// Cargo runs tests on parallel threads in one process, so an
    /// environment variable is shared between them. The availability test
    /// above reads the selection twice, once through registration and once
    /// through the answer, and a test below setting `ZORP_SEARCH_PROVIDER`
    /// in between would make it fail for a reason that has nothing to do
    /// with the code. A `std` mutex locked inside each test body, not a
    /// helper that returns the guard: a guard has to live in the test's own
    /// scope to cover it. Poison is stepped over so one failure does not
    /// cascade into the rest.
    static SEARCH_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Sets a variable for the length of a test and puts back whatever was
    /// there, including nothing, when dropped. Only ever built while
    /// `SEARCH_ENV` is held.
    #[cfg(feature = "search")]
    struct EnvVar {
        name: &'static str,
        previous: Option<String>,
    }

    #[cfg(feature = "search")]
    impl EnvVar {
        fn set(name: &'static str, value: Option<&str>) -> EnvVar {
            let previous = std::env::var(name).ok();
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
            EnvVar { name, previous }
        }
    }

    #[cfg(feature = "search")]
    impl Drop for EnvVar {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var(self.name, value),
                None => std::env::remove_var(self.name),
            }
        }
    }

    #[cfg(feature = "search")]
    fn registers_web_search() -> bool {
        agent(Scripted::new(vec![]))
            .register_builtins_filtered(None)
            .tool_names()
            .iter()
            .any(|name| name == "web_search")
    }

    /// Nothing that worked before a second provider existed stops working:
    /// unset and blank both mean Tavily, and Tavily still wants its key.
    #[cfg(feature = "search")]
    #[test]
    fn an_unset_or_blank_selection_is_tavily() {
        let _env = SEARCH_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let key = EnvVar::set("ZORP_TAVILY_API_KEY", Some("test-key-not-a-real-one"));
        for selected in [None, Some(""), Some("   ")] {
            let provider = search_provider(selected).unwrap();
            assert_eq!(provider.name(), "tavily", "{selected:?}");
        }
        drop(key);
        let _key = EnvVar::set("ZORP_TAVILY_API_KEY", None);
        let err = search_provider(None).err().unwrap();
        assert!(err.contains("ZORP_TAVILY_API_KEY"), "{err}");
    }

    /// SearXNG takes no key, so selecting it is enough on its own.
    #[cfg(feature = "search")]
    #[test]
    fn searxng_is_selected_by_name_and_needs_no_key() {
        let _env = SEARCH_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let _key = EnvVar::set("ZORP_TAVILY_API_KEY", None);
        for selected in ["searxng", " searxng\n"] {
            let provider = search_provider(Some(selected)).unwrap();
            assert_eq!(provider.name(), "searxng", "{selected:?}");
        }
    }

    /// A misspelling is an error that says how to fix it. It is never the
    /// default provider, whose name the person did not write.
    #[cfg(feature = "search")]
    #[test]
    fn an_unknown_selection_is_an_error_naming_the_choices() {
        let _env = SEARCH_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let _key = EnvVar::set("ZORP_TAVILY_API_KEY", Some("test-key-not-a-real-one"));
        for selected in ["searxgn", "Tavily", "brave"] {
            let err = search_provider(Some(selected)).err().unwrap();
            assert!(err.contains(SEARCH_PROVIDER_VAR), "{err}");
            assert!(err.contains(selected), "{err}");
            assert!(err.contains("tavily") && err.contains("searxng"), "{err}");
        }
    }

    /// The same rules through the environment, and through both of the
    /// things that read it: registration and the availability answer. The
    /// Tavily key is set throughout, so a fallback to Tavily would register
    /// the tool, and the assertion is that it does not.
    #[cfg(feature = "search")]
    #[test]
    fn the_environment_selects_the_provider_for_registration_and_the_answer_alike() {
        let _env = SEARCH_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let _key = EnvVar::set("ZORP_TAVILY_API_KEY", Some("test-key-not-a-real-one"));

        let selected = EnvVar::set(SEARCH_PROVIDER_VAR, Some("searxgn"));
        assert!(!registers_web_search(), "an unknown provider fell back");
        let reported = web_search_availability(&Policy::default());
        assert!(!reported.available, "{reported:?}");
        assert!(
            reported.detail.contains(SEARCH_PROVIDER_VAR),
            "{reported:?}"
        );
        drop(selected);

        let selected = EnvVar::set(SEARCH_PROVIDER_VAR, Some("searxng"));
        assert!(registers_web_search());
        let reported = web_search_availability(&Policy::default());
        assert!(reported.available, "{reported:?}");
        assert!(reported.detail.contains("searxng"), "{reported:?}");
        // A local instance is still a search that leaves this machine, and
        // the answer must not start implying otherwise.
        assert!(
            reported.detail.contains("leaves this machine"),
            "{reported:?}"
        );
        drop(selected);

        let _selected = EnvVar::set(SEARCH_PROVIDER_VAR, None);
        let reported = web_search_availability(&Policy::default());
        assert!(reported.available, "{reported:?}");
        assert!(reported.detail.contains("tavily"), "{reported:?}");
    }

    /// An endpoint that answers slowly and at length, over a real socket.
    ///
    /// The point of going through a socket rather than a `Model` double is
    /// that the cancel has to travel the whole way: agent, configured model,
    /// http model, the SSE read loop, and back. A double would prove that a
    /// double returns what it was told to.
    fn slow_sse_endpoint() -> String {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            let header_end = loop {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let content_length = String::from_utf8_lossy(&request[..header_end])
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            while request.len() < header_end + content_length {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.flush();
            // A long answer, delivered the way a local model delivers one.
            for i in 0..400 {
                let frame = json!({"choices":[{"delta":{"content": format!("word{i} ")}}]});
                if write!(stream, "data: {frame}\n\n").is_err() || stream.flush().is_err() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        format!("http://{address}/v1/chat/completions")
    }

    /// Stopping a run while the model is mid-answer.
    ///
    /// Before the read loop watched the token, this was the ordinary case
    /// that did not work: the agent only looked between steps and around tool
    /// calls, so a stop pressed during a long answer did nothing until the
    /// answer finished. Against a local model that is minutes.
    ///
    /// Two things are asserted, and the second matters as much as the first.
    /// The run has to end as `Cancelled` rather than as an error, because a
    /// deliberate stop is not a failure. And the abandoned response must
    /// leave nothing behind: a half-arrived assistant message would have text
    /// that stops mid-word and, on a different reply, tool calls with no
    /// results to pair with, which is a transcript the next turn has to send
    /// back to the provider.
    #[test]
    fn a_cancel_during_a_long_answer_ends_the_run_without_recording_a_half_message() {
        let model = crate::model::HttpModel {
            url: slow_sse_endpoint(),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
        .with_default_reasoning_mode(None);

        let cancel = cancel_token();
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            PathBuf::from("."),
            Arc::clone(&cancel),
            ApprovalMode::NonInteractive,
        );

        // The stop, pressed a moment into the answer.
        let pressed = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            pressed.store(true, Ordering::SeqCst);
        });

        let started = std::time::Instant::now();
        let outcome = a.run("write me something long");
        let elapsed = started.elapsed();

        assert!(
            matches!(outcome, Outcome::Cancelled),
            "a stopped run reported \"{}\", so the surface above cannot tell a \
             deliberate stop from a broken model",
            outcome.describe()
        );
        // The endpoint has eight seconds of answer to give.
        assert!(
            elapsed < std::time::Duration::from_secs(4),
            "the run waited {elapsed:?} for an answer nobody wanted"
        );
        assert_eq!(
            a.messages.iter().filter(|m| m.role == "assistant").count(),
            0,
            "a half-arrived answer was recorded as something the model said"
        );
    }

    struct RecordingNamed {
        name: &'static str,
        ran: Arc<AtomicBool>,
    }

    struct WritesFile;
    impl Tool for WritesFile {
        fn name(&self) -> &str {
            "write_file"
        }
        fn description(&self) -> &str {
            "writes a fixed file for testing"
        }
        fn schema(&self) -> Value {
            json!({"name": "write_file", "parameters": {"type": "object"}})
        }
        fn run(&self, _args: &Value, cx: &mut Context) -> ToolResult {
            cx.record_change("foo.txt", None, "hi".into());
            Ok(ToolOutput::new("wrote foo.txt", "ok"))
        }
    }

    struct FixedOutput {
        name: &'static str,
        content: String,
    }

    impl Tool for FixedOutput {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "returns fixed output for testing"
        }

        fn schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn run(&self, _args: &Value, _cx: &mut Context) -> ToolResult {
            Ok(ToolOutput::new(self.content.clone(), "ok"))
        }
    }

    /// Each call's name and the description the model gave it, if any.
    type Described = Arc<Mutex<Vec<(String, Option<String>)>>>;

    #[derive(Default)]
    struct CaptureRenderer {
        tools: Arc<Mutex<Vec<String>>>,
        events: Arc<Mutex<Vec<String>>>,
        described: Described,
    }
    impl crate::render::Renderer for CaptureRenderer {
        fn working(&mut self) {
            self.events.lock().unwrap().push("working".to_string());
        }
        fn working_done(&mut self) {
            self.events.lock().unwrap().push("working_done".to_string());
        }
        fn tool(&mut self, name: &str, summary: &str) {
            self.tools.lock().unwrap().push(format!("{name}:{summary}"));
        }
        fn tool_starting(&mut self, name: &str, description: Option<&str>) {
            self.events
                .lock()
                .unwrap()
                .push(format!("starting {name}:{}", description.unwrap_or("")));
        }
        fn tool_described(&mut self, name: &str, summary: &str, description: Option<&str>) {
            self.events
                .lock()
                .unwrap()
                .push(format!("tool {name}:{}", description.unwrap_or("")));
            self.described
                .lock()
                .unwrap()
                .push((name.to_string(), description.map(str::to_string)));
            self.tool(name, summary);
        }
        fn verify(&mut self, _command: &str, _passed: bool) {}
        fn notice(&mut self, _text: &str) {}
        fn assistant(&mut self, _text: &str) {}
    }

    #[test]
    fn one_turn_with_three_large_tool_results_withholds_the_third() {
        let calls = (1..=3)
            .map(|id| ToolCall {
                id: id.to_string(),
                name: "read_file".to_string(),
                arguments: json!({"path": format!("large-{id}.csv")}),
            })
            .collect();
        let reply = AssistantMessage {
            content: String::new(),
            tool_calls: calls,
            finish_reason: "tool_calls".to_string(),
            reasoning_content: None,
        };
        let mut a =
            agent(Scripted::new(vec![reply, text("done")])).register(Box::new(FixedOutput {
                name: "read_file",
                content: "x".repeat(20 * 1024),
            }));

        assert!(matches!(a.run("read files"), Outcome::Complete(_)));
        let results: Vec<_> = a
            .messages
            .iter()
            .filter(|message| message.role == "tool")
            .map(|message| message.text().into_owned())
            .collect();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].len(), 20 * 1024);
        assert_eq!(results[1].len(), 20 * 1024);
        assert!(results[2].contains("withheld"), "{}", results[2]);
        assert!(results[2].contains("read_file"), "{}", results[2]);
        assert!(results[2].contains("large-3.csv"), "{}", results[2]);
    }

    /// A 32768-token reply that was one line repeated until the provider
    /// stopped it came back as a finished answer and exit 0.
    #[test]
    fn a_reply_cut_off_at_the_output_limit_is_an_error_not_an_answer() {
        let cut_off = AssistantMessage {
            content: "ch0 = load('a.tif')\n".repeat(200),
            tool_calls: vec![],
            finish_reason: "length".to_string(),
            reasoning_content: None,
        };
        let mut a = agent(Scripted::new(vec![cut_off]));

        let reason = match a.run("segment the image") {
            Outcome::Error(e) => e.to_string(),
            other => panic!("a cut-off reply was accepted: {}", other.describe()),
        };
        assert!(reason.contains("output limit"), "{reason}");
        assert!(reason.contains("finish_reason=length"), "{reason}");
        assert!(reason.contains("not an answer"), "{reason}");
    }

    /// A reasoning model on oMLX thought until the output limit and sent no
    /// text and no call: 5 of 19 trials ended there "after 0 bytes".
    fn all_reasoning_cut_off(content: &str) -> AssistantMessage {
        AssistantMessage {
            content: content.to_string(),
            tool_calls: vec![],
            finish_reason: "length".to_string(),
            reasoning_content: Some("thinking ".repeat(100)),
        }
    }

    #[test]
    fn a_reply_that_was_all_reasoning_at_the_limit_is_asked_again() {
        let model = Scripted::new(vec![
            all_reasoning_cut_off(""),
            all_reasoning_cut_off(" \n"),
            text("done"),
        ]);
        let mut a = agent(model.clone());

        assert!(matches!(a.run("fix it"), Outcome::Complete(_)));
        assert_eq!(model.remaining(), 0);
        // Both cut replies stay in the transcript with their reasoning, each
        // followed by the nudge.
        let cut: Vec<_> = a
            .messages
            .iter()
            .filter(|m| m.role == "assistant" && m.reasoning_content.is_some())
            .collect();
        assert_eq!(cut.len(), 2);
        let nudges = a
            .messages
            .iter()
            .filter(|m| m.role == "user" && m.text() == THOUGHT_ONLY_NUDGE)
            .count();
        assert_eq!(nudges, 2);
    }

    #[test]
    fn a_third_reply_that_was_all_reasoning_at_the_limit_ends_the_run() {
        let model = Scripted::new(vec![
            all_reasoning_cut_off(""),
            all_reasoning_cut_off(""),
            all_reasoning_cut_off(""),
            text("never sent"),
        ]);
        let mut a = agent(model.clone());

        let reason = match a.run("fix it") {
            Outcome::Error(e) => e.to_string(),
            other => panic!("a third cut was not an error: {}", other.describe()),
        };
        assert!(reason.contains("finish_reason=length"), "{reason}");
        assert!(reason.contains("after 0 bytes"), "{reason}");
        assert_eq!(model.remaining(), 1, "asked more than three times");
    }

    #[test]
    fn a_reply_stopped_at_the_reasoning_cap_is_asked_again_without_ending_the_run() {
        let capped = || AssistantMessage {
            content: String::new(),
            tool_calls: vec![],
            finish_reason: crate::streaming::REASONING_CAP.to_string(),
            reasoning_content: Some("thinking ".repeat(100)),
        };
        // More caps than any bounded nudge allows, then an answer.
        let model = Scripted::new(vec![capped(), capped(), capped(), capped(), text("done")]);
        let mut a = agent(model.clone());

        assert!(matches!(a.run("fix it"), Outcome::Complete(_)));
        assert_eq!(model.remaining(), 0);
        let nudges = a
            .messages
            .iter()
            .filter(|m| m.role == "user" && m.text() == REASONING_CAP_NUDGE)
            .count();
        assert_eq!(nudges, 4);
    }

    #[test]
    fn a_reply_stopped_for_looping_gets_its_own_nudge_and_the_run_goes_on() {
        let looped = AssistantMessage {
            content: String::new(),
            tool_calls: vec![],
            finish_reason: crate::streaming::REASONING_LOOP.to_string(),
            reasoning_content: Some("Let me check it.\n".repeat(20)),
        };
        let model = Scripted::new(vec![looped.clone(), looped, text("done")]);
        let mut a = agent(model.clone());

        assert!(matches!(a.run("fix it"), Outcome::Complete(ref t) if t == "done"));
        assert_eq!(model.remaining(), 0);
        let nudges = a
            .messages
            .iter()
            .filter(|m| m.role == "user" && m.text() == REASONING_LOOP_NUDGE)
            .count();
        assert_eq!(nudges, 2);
    }

    #[test]
    fn a_loop_nudge_quotes_the_line_the_model_kept_repeating() {
        let line = "Let me check the /app directory again to see if the file is gone.";
        let looped = AssistantMessage {
            content: String::new(),
            tool_calls: vec![],
            finish_reason: crate::streaming::REASONING_LOOP.to_string(),
            reasoning_content: Some(format!("{line}\n").repeat(6)),
        };
        let model = Scripted::new(vec![looped, text("done")]);
        let mut a = agent(model.clone());

        assert!(matches!(a.run("fix it"), Outcome::Complete(ref t) if t == "done"));
        let nudge = a
            .messages
            .iter()
            .find(|m| m.role == "user" && m.text().starts_with(REASONING_LOOP_NUDGE))
            .expect("nudged")
            .text();
        assert!(nudge.contains(line), "{nudge}");
    }

    #[test]
    fn an_empty_reply_that_ended_normally_is_asked_again() {
        let empty = AssistantMessage {
            content: String::new(),
            tool_calls: vec![],
            finish_reason: "stop".to_string(),
            reasoning_content: Some("thinking ".repeat(10)),
        };
        let model = Scripted::new(vec![empty.clone(), text("done")]);
        let mut a = agent(model.clone());

        assert!(matches!(a.run("fix it"), Outcome::Complete(ref t) if t == "done"));
        assert_eq!(model.remaining(), 0);
        let nudges = a
            .messages
            .iter()
            .filter(|m| m.role == "user" && m.text() == EMPTY_REPLY_NUDGE)
            .count();
        assert_eq!(nudges, 1);

        // Bounded: after two asks the empty answer stands, as it did before.
        let model = Scripted::new(vec![
            empty.clone(),
            empty.clone(),
            empty,
            text("never sent"),
        ]);
        let mut a = agent(model.clone());
        assert!(matches!(a.run("fix it"), Outcome::Complete(ref t) if t.is_empty()));
        assert_eq!(model.remaining(), 1, "asked more than three times");
    }

    #[test]
    fn a_copied_compaction_marker_is_refused_before_it_reaches_a_tool() {
        let marker = crate::context_window::ELIDED_ARGUMENT_MARKER_PREFIX.to_string()
            + " 5064 bytes. The file on disk is the source of truth; use read_file to retrieve it.]";
        let mut a = agent(Scripted::new(vec![
            wants_tool_with("run_command", json!({"command": marker})),
            text("done"),
        ]))
        .register(Box::new(FixedOutput {
            name: "run_command",
            content: "RAN".to_string(),
        }));

        assert!(matches!(a.run("rerun it"), Outcome::Complete(_)));
        let result = a
            .messages
            .iter()
            .find(|message| message.role == "tool")
            .unwrap()
            .text()
            .into_owned();
        assert!(
            !result.contains("RAN"),
            "the marker was dispatched: {result}"
        );
        assert!(result.contains("placeholder"), "{result}");
        assert!(result.contains("'command'"), "{result}");
    }

    #[test]
    fn one_tool_result_under_the_turn_cap_is_unchanged() {
        let mut a = agent(Scripted::new(vec![
            wants_tool_with("read_file", json!({"path": "small.txt"})),
            text("done"),
        ]))
        .register(Box::new(FixedOutput {
            name: "read_file",
            content: "x".repeat(20 * 1024),
        }));

        assert!(matches!(a.run("read file"), Outcome::Complete(_)));
        let result = a
            .messages
            .iter()
            .find(|message| message.role == "tool")
            .unwrap()
            .text();
        assert_eq!(result.len(), 20 * 1024);
        assert!(!result.contains("withheld"));
    }

    /// Collects what a surface would draw a context meter and a compaction
    /// warning from.
    #[derive(Default)]
    struct ContextRenderer {
        usage: Arc<Mutex<Vec<ContextUsage>>>,
        notices: Arc<Mutex<Vec<String>>>,
    }
    impl crate::render::Renderer for ContextRenderer {
        fn tool(&mut self, _name: &str, _summary: &str) {}
        fn verify(&mut self, _command: &str, _passed: bool) {}
        fn notice(&mut self, text: &str) {
            self.notices.lock().unwrap().push(text.to_string());
        }
        fn assistant(&mut self, _text: &str) {}
        fn context(&mut self, usage: &ContextUsage) {
            self.usage.lock().unwrap().push(*usage);
        }
    }

    fn completion_with_usage(content: &str, input_tokens: u64) -> ModelCompletion {
        let mut completion = ModelCompletion::from(text(content));
        completion.telemetry.usage = Some(crate::context_window::TokenUsage {
            input_tokens: Some(input_tokens),
            output_tokens: Some(7),
        });
        completion
    }

    /// The meter must prefer what the provider said over what zorp guessed.
    #[test]
    fn a_run_reports_the_providers_own_token_count() {
        let usage = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new_with_completions(vec![completion_with_usage("done", 4321)]);
        let mut a = agent(model)
            .with_context_budget(ContextBudget::default().with_limit(Some(8192)))
            .with_renderer(Box::new(ContextRenderer {
                usage: usage.clone(),
                ..ContextRenderer::default()
            }));

        assert!(matches!(a.run("hi"), Outcome::Complete(_)));

        let seen = usage.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].used_tokens, 4321);
        assert_eq!(seen[0].source, UsageSource::Reported);
        assert_eq!(seen[0].limit_tokens, Some(8192));
    }

    /// A provider that reports nothing still gets a meter, labelled as the
    /// guess it is. Ollama and friends often say nothing at all.
    #[test]
    fn a_run_falls_back_to_an_estimate_and_says_so() {
        let usage = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new(vec![text("done")]);
        let mut a = agent(model).with_renderer(Box::new(ContextRenderer {
            usage: usage.clone(),
            ..ContextRenderer::default()
        }));

        assert!(matches!(a.run("hi"), Outcome::Complete(_)));

        let seen = usage.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(seen[0].source, UsageSource::Estimated);
        assert!(seen[0].used_tokens > 0);
        assert_eq!(
            seen[0].limit_tokens, None,
            "an unconfigured window must stay unknown rather than be guessed"
        );
    }

    /// Compaction that nobody is told about is indistinguishable from a model
    /// that has started making things up.
    #[test]
    fn compaction_tells_the_user_it_happened() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget {
                tool_result_bytes: 50,
                ..ContextBudget::default()
            })
            .with_renderer(Box::new(ContextRenderer {
                notices: notices.clone(),
                ..ContextRenderer::default()
            }));
        a.messages.push(Message::user("task"));
        a.messages.push(Message::assistant_with_calls("", vec![]));
        a.messages.push(Message::tool_result("c1", "x".repeat(200)));
        a.messages.push(Message::assistant_with_calls("", vec![]));

        a.enforce_history_budget();

        let said = notices.lock().unwrap().clone();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("context compaction"), "{said:?}");
        assert!(said[0].contains("still on disk"), "{said:?}");
    }

    /// The report behind docs/DECISIONS.md (2026-09-03): a 20 KiB read, a
    /// small listing, and a refusal from a 4096 token Ollama in between.
    fn refused_once_then(model_after: Vec<Result<AssistantMessage, String>>) -> Scripted {
        let mut replies = vec![
            Ok(wants_tool_with("read_file", json!({"path": "big.txt"}))),
            Ok(wants_tool_with("list_files", json!({}))),
            Err(crate::context_window::OLLAMA_REFUSAL.to_string()),
        ];
        replies.extend(model_after);
        Scripted::new_with_results(replies)
    }

    fn agent_with_a_big_read(model: Scripted, notices: &Arc<Mutex<Vec<String>>>) -> Agent {
        agent(model)
            .register(Box::new(FixedOutput {
                name: "read_file",
                content: "x".repeat(20 * 1024),
            }))
            .register(Box::new(FixedOutput {
                name: "list_files",
                content: "big.txt".to_string(),
            }))
            .with_renderer(Box::new(ContextRenderer {
                notices: notices.clone(),
                ..ContextRenderer::default()
            }))
    }

    /// A provider that states its window has said it: the window is adopted,
    /// the old read is elided, the user is told twice over, and the step is
    /// sent again and completes.
    #[test]
    fn a_stated_window_is_adopted_and_the_step_is_sent_once_more() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let model = refused_once_then(vec![Ok(text("done"))]);
        let mut a = agent_with_a_big_read(model.clone(), &notices);

        assert!(matches!(a.run("read it"), Outcome::Complete(_)));

        assert_eq!(a.context_budget.limit_tokens, Some(4096));
        assert_eq!(model.remaining(), 0, "the retry never went out");
        let said = notices.lock().unwrap().clone();
        assert!(
            said.iter()
                .any(|n| n.contains("stated a 4096 token context window")),
            "{said:?}"
        );
        assert!(
            said.iter().any(|n| n.contains("context compaction")),
            "{said:?}"
        );
        assert!(
            a.messages.iter().any(|m| m.role == "tool"
                && m.text()
                    .starts_with(crate::context_window::ELIDED_MARKER_PREFIX)),
            "the old read was not elided"
        );
    }

    /// A second refusal ends the run, in words with the numbers in them and
    /// none of the provider's nested JSON. One retry, never a loop.
    #[test]
    fn a_repeated_refusal_becomes_a_readable_error_after_one_retry() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let model = refused_once_then(vec![
            Err(crate::context_window::OLLAMA_REFUSAL.to_string()),
            Ok(text("never reached")),
        ]);
        let mut a = agent_with_a_big_read(model.clone(), &notices);

        let Outcome::Error(e) = a.run("read it") else {
            panic!("a repeated refusal must end the run");
        };

        let shown = e.to_string();
        assert!(shown.contains("Context length"), "{shown}");
        assert!(shown.contains("ZORP_CONTEXT_TOKENS"), "{shown}");
        assert!(shown.contains("8919"), "{shown}");
        assert!(shown.contains("4096"), "{shown}");
        assert!(!shown.contains("{\"error\""), "{shown}");
        assert_eq!(model.remaining(), 1, "the step was sent more than twice");
    }

    /// When nothing can be elided the same bytes would go out again, and the
    /// provider has already answered those. No retry, readable error.
    #[test]
    fn a_refusal_with_nothing_to_elide_is_not_retried() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new_with_results(vec![
            Ok(wants_tool_with("read_file", json!({"path": "big.txt"}))),
            Err(crate::context_window::OLLAMA_REFUSAL.to_string()),
            Ok(text("never reached")),
        ]);
        let mut a = agent_with_a_big_read(model.clone(), &notices);

        let Outcome::Error(e) = a.run("read it") else {
            panic!("an unrecoverable refusal must end the run");
        };

        assert!(e.to_string().contains("ZORP_CONTEXT_TOKENS"), "{e}");
        assert_eq!(a.context_budget.limit_tokens, Some(4096));
        assert_eq!(model.remaining(), 1, "the step was sent again unchanged");
    }

    /// A 400 that states no window is the error it always was, at once.
    #[test]
    fn an_unrelated_400_is_an_error_immediately_with_no_retry() {
        let model = Scripted::new_with_results(vec![
            Err(
                "http://localhost:11434/v1/chat/completions: status code 400: \
                 {\"error\":{\"message\":\"model 'x' not found\",\"type\":\"api_error\"}}"
                    .to_string(),
            ),
            Ok(text("never reached")),
        ]);
        let mut a = agent(model.clone());

        let Outcome::Error(e) = a.run("hi") else {
            panic!("an unrelated 400 must end the run");
        };

        assert!(e.to_string().contains("model 'x' not found"), "{e}");
        assert_eq!(model.remaining(), 1, "the step was retried");
        assert_eq!(a.context_budget.limit_tokens, None);
    }

    #[test]
    fn compaction_notice_names_elided_tool_call_arguments() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget {
                tool_result_bytes: 50,
                ..ContextBudget::default()
            })
            .with_renderer(Box::new(ContextRenderer {
                notices: notices.clone(),
                ..ContextRenderer::default()
            }));
        a.messages.push(Message::assistant_with_calls(
            "",
            vec![ToolCall {
                id: "c1".into(),
                name: "write_file".into(),
                arguments: serde_json::json!({
                    "path": "/app/solve.py",
                    "content": "x".repeat(2_000),
                }),
            }],
        ));
        a.messages.push(Message::assistant_with_calls("", vec![]));

        a.enforce_history_budget();

        let said = notices.lock().unwrap().clone();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("1 older tool call argument elided (2000 bytes)"),
            "{said:?}"
        );
    }

    /// The transcript below the budget is sent verbatim and nobody is warned
    /// about nothing.
    #[test]
    fn no_compaction_means_no_warning() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let mut a = agent(Scripted::new(vec![])).with_renderer(Box::new(ContextRenderer {
            notices: notices.clone(),
            ..ContextRenderer::default()
        }));
        a.messages.push(Message::assistant_with_calls("", vec![]));
        a.messages.push(Message::tool_result("c1", "small"));
        a.messages.push(Message::assistant_with_calls("", vec![]));

        a.enforce_history_budget();

        assert!(notices.lock().unwrap().is_empty());
    }

    /* ---------------------------------------------------------------- */
    /* stage two: a model-written summary                                */
    /* ---------------------------------------------------------------- */

    /// A summarizer that answers a fixed string, and counts how often it
    /// was asked. No socket, so a test asserts about the loop rather than
    /// about a model's mood.
    #[derive(Clone)]
    struct ScriptedSummarizer {
        reply: Result<String, String>,
        calls: Arc<Mutex<Vec<usize>>>,
    }

    impl ScriptedSummarizer {
        fn ok() -> ScriptedSummarizer {
            ScriptedSummarizer {
                reply: Ok(full_summary()),
                calls: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn failing() -> ScriptedSummarizer {
            ScriptedSummarizer {
                reply: Err("the provider refused the request".to_string()),
                calls: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl Summarizer for ScriptedSummarizer {
        fn summarize(&mut self, older: &[Message], _focus: Option<&str>) -> Result<String, String> {
            self.calls.lock().unwrap().push(older.len());
            self.reply.clone()
        }
    }

    fn full_summary() -> String {
        crate::compaction::SECTIONS
            .iter()
            .map(|name| format!("## {name}\nNone."))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// A transcript of `pairs` user/assistant exchanges, already persisted.
    fn seeded(a: &mut Agent, pairs: usize, body: &str) {
        for i in 0..pairs {
            a.messages.push(Message::user(format!("{body} {i}")));
            a.message_metadata.push(MessageMetadata::default());
            a.messages.push(Message::assistant(format!("answer {i}")));
            a.message_metadata.push(MessageMetadata::default());
        }
        a.recorded_messages = a.messages.len();
    }

    /// A recorded boundary is a store seq, on a transcript whose live
    /// indexes do not match the store's.
    ///
    /// The browser is that transcript: it seeds every turn with a fresh
    /// system message the store never held, so live index 1 is store seq 0
    /// and stays one ahead for the life of the session. A boundary written
    /// as a live index is one too high, and the next seed then keeps only
    /// what is after it, so the oldest message the summary did not cover is
    /// dropped from the seed as well. It is in neither place, and the model
    /// sees an answer with no question in front of it.
    #[test]
    fn a_recorded_boundary_is_a_store_seq_and_not_a_live_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let mut store = crate::session::Store::open_at(&path).unwrap();
        store.create_session("s1", "t", "/r", "m").unwrap();
        // The browser's shape: no system row, seq 0 is the first user message.
        let mut seq = 0i64;
        for i in 0..10 {
            store
                .record_message(
                    "s1",
                    seq,
                    &Message::user(format!("a question about something {i}")),
                )
                .unwrap();
            seq += 1;
            store
                .record_message("s1", seq, &Message::assistant(format!("answer {i}")))
                .unwrap();
            seq += 1;
        }
        let stored = store.load_message_records("s1").unwrap();

        let summarizer = ScriptedSummarizer::ok();
        let calls = summarizer.calls.clone();
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default().with_limit(Some(200)))
            .with_summarizer(Box::new(summarizer))
            .with_summarized_through(1)
            .with_recorder(Box::new(crate::recorder::SqliteRecorder::new(
                crate::session::Store::open_at(&path).unwrap(),
                "s1".into(),
                20,
                0,
            )));
        // What the browser hands the agent: a fresh system message in front
        // of the stored transcript, all of it already persisted.
        for r in stored {
            a.messages.push(r.message);
            a.message_metadata.push(MessageMetadata::default());
        }
        a.recorded_messages = a.messages.len();

        a.enforce_history_budget();

        let covered = calls.lock().unwrap()[0];
        let verify = crate::session::Store::open_at(&path).unwrap();
        let c = verify.latest_compaction("s1").unwrap().unwrap();
        let all = verify.load_messages("s1").unwrap();
        // The summary covered the first `covered` stored messages, so the
        // boundary is the last of them and the next seed starts at the one
        // after it. Nothing falls between the two.
        assert_eq!(c.boundary_seq, covered as i64 - 1, "{covered} covered");
        assert_eq!(all[c.boundary_seq as usize].text(), "answer 5");
        assert_eq!(
            all[(c.boundary_seq + 1) as usize].text(),
            "a question about something 6",
            "the first message the next seed keeps is the first one the summary did not cover"
        );
    }

    /// The boundary keeps the last KEEP_RECENT exchanges verbatim and
    /// summarizes what is in front of them.
    #[test]
    fn a_summary_covers_everything_but_the_last_few_exchanges() {
        let summarizer = ScriptedSummarizer::ok();
        let calls = summarizer.calls.clone();
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default().with_limit(Some(200)))
            .with_summarizer(Box::new(summarizer));
        seeded(&mut a, 10, "a question about something");

        a.enforce_history_budget();

        let asked = calls.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "expected exactly one summary call");
        // Twenty messages, the last four exchanges kept: eight stay, the
        // system message is never summarized, so twelve go.
        assert_eq!(asked[0], 12, "{asked:?}");

        // One block where twelve messages were, and the tail is verbatim.
        assert_eq!(a.messages.len(), 1 + 1 + 8);
        assert_eq!(a.messages[1].role, "user");
        assert!(a.messages[1]
            .text()
            .starts_with(crate::compaction::SUMMARY_MARKER_PREFIX));
        assert_eq!(a.messages[2].text(), "a question about something 6");
        assert_eq!(a.messages.last().unwrap().text(), "answer 9");
    }

    /// The recorder gets the compaction and never the block.
    ///
    /// This is the one that matters. `sync` persists by index, so a cursor
    /// that did not come down under the splice would write the block into
    /// the conversation, where recall would embed it, memory would quote
    /// it, and titling would read it.
    #[test]
    fn the_recorder_is_handed_the_compaction_and_never_the_block() {
        #[derive(Default)]
        struct Recorded {
            messages: Arc<Mutex<Vec<Message>>>,
            compactions: Arc<Mutex<Vec<crate::session::Compaction>>>,
        }
        impl RunRecorder for Recorded {
            fn message(&mut self, m: &Message) {
                self.messages.lock().unwrap().push(m.clone());
            }
            fn change(&mut self, _c: &FileChange) {}
            fn compaction(&mut self, c: &crate::session::Compaction) {
                self.compactions.lock().unwrap().push(c.clone());
            }
        }
        let messages = Arc::new(Mutex::new(Vec::new()));
        let compactions = Arc::new(Mutex::new(Vec::new()));
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default().with_limit(Some(200)))
            .with_summarizer(Box::new(ScriptedSummarizer::ok()))
            .with_recorder(Box::new(Recorded {
                messages: messages.clone(),
                compactions: compactions.clone(),
            }));
        // Long enough that a summary is genuinely smaller than what it
        // replaced. A summary of two short lines is bigger than the lines,
        // which is true and is not the case this feature is for.
        for i in 0..10 {
            a.push_message(
                Message::user(format!(
                    "a long question about something {i}: {}",
                    "q".repeat(400)
                )),
                MessageMetadata::default(),
            );
            a.push_message(
                Message::assistant(format!("a long answer {i}: {}", "a".repeat(400))),
                MessageMetadata::default(),
            );
        }

        a.sync();
        let persisted_before = messages.lock().unwrap().len();
        a.enforce_history_budget();
        a.sync();

        let recorded = messages.lock().unwrap().clone();
        assert_eq!(
            recorded.len(),
            persisted_before,
            "sync offered the recorder something after the compaction: {:?}",
            &recorded[persisted_before..]
        );
        assert!(
            !recorded.iter().any(|m| m
                .text()
                .starts_with(crate::compaction::SUMMARY_MARKER_PREFIX)),
            "the block was written into the conversation"
        );
        let written = compactions.lock().unwrap().clone();
        assert_eq!(written.len(), 1, "the compaction was not recorded");
        assert!(written[0].summary.contains("## All user messages"));
        assert!(!written[0].manual, "an automatic compaction is not manual");
        assert!(written[0].tokens_after < written[0].tokens_before);
    }

    /// A turn that cannot get under the window stops saying so, rather than
    /// summarizing forever.
    #[test]
    fn compaction_gives_up_after_its_bound_with_a_readable_error() {
        // A summary that is itself enormous, so every attempt succeeds and
        // leaves the transcript over target. That is the loop the bound is
        // for, and a guard that only counted failures would miss it.
        let summarizer = ScriptedSummarizer {
            reply: Ok(format!("{}\n{}", full_summary(), "s".repeat(3_000))),
            calls: Arc::new(Mutex::new(Vec::new())),
        };
        let calls = summarizer.calls.clone();
        // A tool loop, because that is the shape of a turn that keeps
        // growing without anybody typing: every step adds an assistant turn
        // and a result, so there is always more in front of the recent
        // exchanges to compact.
        // Distinct arguments each step, so the repeat guard has nothing to
        // say and the only thing that can stop this run is the compaction
        // bound.
        let mut a = agent(Scripted::new(
            (0..6)
                .map(|i| wants_tool_with("read_file", json!({"path": format!("a{i}.txt")})))
                .chain(std::iter::once(text("never reached")))
                .collect(),
        ))
        .with_context_budget(ContextBudget::default().with_limit(Some(200)))
        .with_summarizer(Box::new(summarizer));
        seeded(&mut a, 10, "a question about something");

        let outcome = a.resume();

        match outcome {
            Outcome::Error(e) => {
                let text = e.to_string();
                assert!(
                    text.contains("could not bring the conversation under the window"),
                    "{text}"
                );
                assert!(text.contains("3 attempts"), "{text}");
                assert!(text.contains("ZORP_CONTEXT_TOKENS"), "{text}");
            }
            other => panic!("expected a readable error, got {}", other.describe()),
        }
        assert_eq!(
            calls.lock().unwrap().len(),
            MAX_COMPACTIONS_PER_TURN,
            "the bound was not the bound"
        );
    }

    /// A failed summary leaves the transcript as stage one left it and the
    /// turn goes on. This is what a turn did before stage two existed.
    #[test]
    fn a_failed_summary_never_blocks_the_turn() {
        let mut a = agent(Scripted::new(vec![text("answered anyway")]))
            .with_context_budget(ContextBudget::default().with_limit(Some(200)))
            .with_summarizer(Box::new(ScriptedSummarizer::failing()));
        seeded(&mut a, 10, "a question about something");
        let before = a.messages.len();

        let outcome = a.resume();

        assert!(
            matches!(outcome, Outcome::Complete(_)),
            "{}",
            outcome.describe()
        );
        assert_eq!(
            a.messages.len(),
            before + 1,
            "a failed summary changed the transcript"
        );
        assert!(!a.messages.iter().any(|m| m
            .text()
            .starts_with(crate::compaction::SUMMARY_MARKER_PREFIX)));
    }

    /// No summarizer attached is exactly today's behaviour: stage one, and
    /// nothing else. Every caller was in this mode until now.
    #[test]
    fn without_a_summarizer_nothing_is_summarized() {
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default().with_limit(Some(200)));
        seeded(&mut a, 10, "a question about something");
        let before = a.messages.len();

        a.enforce_history_budget();

        assert_eq!(a.messages.len(), before);
        assert!(!a.messages.iter().any(|m| m
            .text()
            .starts_with(crate::compaction::SUMMARY_MARKER_PREFIX)));
    }

    /// An unknown window has no target to be over, so nothing fires. The
    /// window is still unknown by default and this feature does not change
    /// that.
    #[test]
    fn an_unknown_window_never_summarizes() {
        let summarizer = ScriptedSummarizer::ok();
        let calls = summarizer.calls.clone();
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default())
            .with_summarizer(Box::new(summarizer));
        seeded(&mut a, 10, "a question about something");

        a.enforce_history_budget();

        assert!(calls.lock().unwrap().is_empty());
    }

    /// A short conversation has nothing in front of the recent exchanges,
    /// so there is nothing to summarize and no call is made.
    #[test]
    fn a_short_conversation_is_not_summarized() {
        let summarizer = ScriptedSummarizer::ok();
        let calls = summarizer.calls.clone();
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default().with_limit(Some(10)))
            .with_summarizer(Box::new(summarizer));
        seeded(&mut a, 2, "a question");

        a.enforce_history_budget();

        assert!(
            calls.lock().unwrap().is_empty(),
            "a two-exchange thread was summarized"
        );
    }

    /// A cut never falls between an assistant announcing a call and the
    /// result answering it. `repair_tool_calls` is the statement of what
    /// well-formed means and the seed path must not need it.
    #[test]
    fn a_summary_never_splits_a_call_from_its_result() {
        let summarizer = ScriptedSummarizer::ok();
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default().with_limit(Some(200)))
            .with_summarizer(Box::new(summarizer));
        for i in 0..10 {
            a.messages
                .push(Message::user(format!("a question about something {i}")));
            a.message_metadata.push(MessageMetadata::default());
            a.messages.push(Message::assistant_with_calls(
                "",
                vec![ToolCall {
                    id: format!("c{i}"),
                    name: "read_file".into(),
                    arguments: json!({"path": "a.txt"}),
                }],
            ));
            a.message_metadata.push(MessageMetadata::default());
            a.messages
                .push(Message::tool_result(format!("c{i}"), "the file"));
            a.message_metadata.push(MessageMetadata::default());
        }
        a.recorded_messages = a.messages.len();

        a.enforce_history_budget();

        // Whatever survived is still well-formed: every announced call has
        // its result, and no result is orphaned.
        let repaired = crate::context_window::repair_tool_calls(a.messages.clone());
        assert_eq!(
            repaired.len(),
            a.messages.len(),
            "the compacted transcript needed repair"
        );
    }

    /// A person asking is the trigger, so a manual compaction does not need
    /// a known window.
    #[test]
    fn a_manual_compaction_works_with_no_window_configured() {
        let summarizer = ScriptedSummarizer::ok();
        let calls = summarizer.calls.clone();
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget::default())
            .with_summarizer(Box::new(summarizer));
        seeded(&mut a, 10, "a question about something");

        let summarized = a.compact_now(Some("keep the SQL schema".to_string()));

        assert_eq!(summarized, Some(12));
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(a.messages[1]
            .text()
            .starts_with(crate::compaction::SUMMARY_MARKER_PREFIX));
    }

    /// A model that keeps every request it was sent.
    #[derive(Clone)]
    struct Capturing {
        inner: Scripted,
        requests: Arc<Mutex<Vec<Vec<Message>>>>,
    }
    impl Model for Capturing {
        fn clone_box(&self) -> Box<dyn Model> {
            Box::new(self.clone())
        }
        fn complete(&self, m: &[Message], _t: &[Value]) -> Result<AssistantMessage, BoxErr> {
            self.requests.lock().unwrap().push(m.to_vec());
            self.inner.pop().map(|completion| completion.message)
        }
    }

    const NOTE: &str = "The person chose the skill `demo` for this message.";

    fn noted_agent(
        replies: Vec<AssistantMessage>,
        path: &std::path::Path,
    ) -> (Agent, Arc<Mutex<Vec<Vec<Message>>>>) {
        let store = crate::session::Store::open_at(path).unwrap();
        store.create_session("s1", "chat", "/r", "m").unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let a = Agent::new(
            Box::new(Capturing {
                inner: Scripted::new(replies),
                requests: requests.clone(),
            }),
            "sys",
            5,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_recorder(Box::new(crate::recorder::SqliteRecorder::new(
            crate::session::Store::open_at(path).unwrap(),
            "s1".into(),
            0,
            0,
        )));
        (a, requests)
    }

    /// The REPL's `/skill` sentence is on the request for the turn that
    /// named the skill, in front of what the person typed, and nowhere
    /// else: not in the transcript, not in `messages`, not in `task`, and
    /// not on the next turn's request. The store is read back from disk,
    /// because the store is what recall, memory, title and branch read.
    #[test]
    fn a_turn_note_reaches_the_model_for_one_turn_and_never_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        // The first line of a fresh session, which is the case where the
        // note would otherwise be the first thing a store ever saw.
        let (mut a, requests) = noted_agent(vec![text("loaded"), text("again")], &path);

        let (outcome, turn_start) = a.run_with_note(NOTE, "/demo do the thing");
        assert!(matches!(outcome, Outcome::Complete(_)));
        assert_eq!(a.messages[turn_start].text(), "/demo do the thing");
        assert!(matches!(a.run("and then"), Outcome::Complete(_)));

        let requests = requests.lock().unwrap().clone();
        let first: Vec<String> = requests[0].iter().map(|m| m.text().into_owned()).collect();
        assert_eq!(first, ["sys", NOTE, "/demo do the thing"]);
        assert_eq!(requests[0][1].role, "user");
        assert!(
            requests[1].iter().all(|m| !m.text().contains(NOTE)),
            "the note outlived its turn"
        );
        assert!(a.messages.iter().all(|m| !m.text().contains(NOTE)));

        let store = crate::session::Store::open_at(&path).unwrap();
        let stored: Vec<String> = store
            .load_messages("s1")
            .unwrap()
            .iter()
            .map(|m| m.text().into_owned())
            .collect();
        assert_eq!(
            stored,
            ["sys", "/demo do the thing", "loaded", "and then", "again"]
        );
        assert!(!store.session("s1").unwrap().unwrap().task.contains(NOTE));
    }

    /// A run that ends any other way drops the note too.
    #[test]
    fn a_turn_note_is_dropped_when_the_run_fails() {
        let dir = tempfile::tempdir().unwrap();
        let (mut a, requests) = noted_agent(vec![text("later")], &dir.path().join("s.db"));
        a.max_steps = 0;
        assert!(matches!(a.run_with_note(NOTE, "one").0, Outcome::StepLimit));
        a.max_steps = 5;
        a.run("two");
        let requests = requests.lock().unwrap();
        assert!(requests[0].iter().all(|m| !m.text().contains(NOTE)));
    }

    /// A compaction during a noted turn never hands the note to the
    /// summarizer, whose words are stored, and records a boundary that is
    /// the true store seq. The note is not a transcript message, so it
    /// cannot put the live indexes out of step with the store.
    #[test]
    fn a_turn_note_is_never_summarized_and_does_not_move_the_boundary() {
        struct Reading(Arc<Mutex<Vec<Message>>>);
        impl Summarizer for Reading {
            fn summarize(&mut self, older: &[Message], _f: Option<&str>) -> Result<String, String> {
                self.0.lock().unwrap().extend(older.iter().cloned());
                Ok(full_summary())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        let (a, requests) = noted_agent(vec![text("done")], &path);
        let read = Arc::new(Mutex::new(Vec::new()));
        let mut a = a
            .with_context_budget(ContextBudget::default().with_limit(Some(200)))
            .with_summarizer(Box::new(Reading(read.clone())));
        // Ten earlier exchanges, recorded the way a REPL records them.
        for i in 0..10 {
            a.push_message(
                Message::user(format!("a question about something {i}")),
                MessageMetadata::default(),
            );
            a.push_message(
                Message::assistant(format!("answer {i}")),
                MessageMetadata::default(),
            );
        }

        let (_, turn_start) = a.run_with_note(NOTE, "/demo do the thing");

        let read = read.lock().unwrap();
        assert!(!read.is_empty(), "nothing was summarized");
        assert!(read.iter().all(|m| !m.text().contains(NOTE)));
        // Still sent, and still immediately in front of the person's words.
        let sent = &requests.lock().unwrap()[0];
        let at = sent.iter().position(|m| m.text() == NOTE).unwrap();
        assert_eq!(sent[at + 1].text(), "/demo do the thing");
        assert_eq!(a.messages[turn_start].text(), "/demo do the thing");

        let store = crate::session::Store::open_at(&path).unwrap();
        let c = store.latest_compaction("s1").unwrap().unwrap();
        let all = store.load_messages("s1").unwrap();
        assert!(!c.summary.contains(NOTE));
        // Seq 0 is the system message, which a summary never covers.
        assert_eq!(
            all[c.boundary_seq as usize].text(),
            read.last().unwrap().text(),
            "the boundary is the last message the summary covered"
        );
        assert!(all.iter().all(|m| !m.text().contains(NOTE)));
    }

    /// Compaction affects what is sent. The recorder has already been handed
    /// the original, and must not be handed the elided copy afterwards.
    #[test]
    fn compaction_does_not_re_record_the_elided_transcript() {
        #[derive(Default)]
        struct Recorded(Arc<Mutex<Vec<Message>>>);
        impl RunRecorder for Recorded {
            fn message(&mut self, m: &Message) {
                self.0.lock().unwrap().push(m.clone());
            }
            fn change(&mut self, _c: &FileChange) {}
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut a = agent(Scripted::new(vec![]))
            .with_context_budget(ContextBudget {
                tool_result_bytes: 50,
                ..ContextBudget::default()
            })
            .with_recorder(Box::new(Recorded(seen.clone())));
        a.messages.push(Message::assistant_with_calls(
            "",
            vec![ToolCall {
                id: "c1".into(),
                name: "write_file".into(),
                arguments: serde_json::json!({
                    "path": "/app/solve.py",
                    "content": "x".repeat(2_000),
                }),
            }],
        ));
        a.messages.push(Message::assistant_with_calls("", vec![]));

        a.sync();
        a.enforce_history_budget();
        a.sync();

        let recorded = seen.lock().unwrap().clone();
        assert!(
            recorded.iter().any(|m| {
                m.tool_calls
                    .first()
                    .and_then(|call| call.arguments.get("content"))
                    .and_then(serde_json::Value::as_str)
                    == Some("x".repeat(2_000).as_str())
            }),
            "the original never reached the recorder: {recorded:?}"
        );
        assert!(
            !recorded
                .iter()
                .flat_map(|m| &m.tool_calls)
                .filter_map(|call| call.arguments.get("content"))
                .filter_map(serde_json::Value::as_str)
                .any(|body| body.starts_with(crate::context_window::ELIDED_ARGUMENT_MARKER_PREFIX)),
            "an elided body was written to the record: {recorded:?}"
        );
    }

    #[test]
    fn renderer_receives_tool_activity() {
        let tools = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new(vec![wants_tool("read_file"), text("done")]);
        let mut a = agent(model)
            .register(Box::new(RecordingNamed {
                name: "read_file",
                ran: Arc::new(AtomicBool::new(false)),
            }))
            .with_renderer(Box::new(CaptureRenderer {
                tools: tools.clone(),
                events,
                ..Default::default()
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert_eq!(
            tools.lock().unwrap().clone(),
            vec!["read_file:ok".to_string()]
        );
    }

    /// The browser draws a call as running from `tool_starting` and settles
    /// it on `tool_described`, so the two must arrive in that order, for the
    /// same call, with the same name and description.
    #[test]
    fn renderer_hears_a_call_starting_before_it_hears_the_result() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new(vec![
            wants_tool_with(
                "run_command",
                json!({"command": "ls web/src", "description": "Listing files in web/src"}),
            ),
            text("done"),
        ]);
        let mut a = configured_agent(model, ApprovalMode::AutoApprove)
            .register(Box::new(RecordingNamed {
                name: "run_command",
                ran: Arc::new(AtomicBool::new(false)),
            }))
            .with_renderer(Box::new(CaptureRenderer {
                events: Arc::clone(&events),
                ..Default::default()
            }));
        assert!(matches!(a.run("go"), Outcome::Complete(_)));
        let events = events.lock().unwrap().clone();
        let position = |wanted: &str| {
            events
                .iter()
                .position(|e| e == wanted)
                .unwrap_or_else(|| panic!("{wanted:?} was never sent: {events:?}"))
        };
        let starting = position("starting run_command(ls web/src):Listing files in web/src");
        let result = position("tool run_command(ls web/src):Listing files in web/src");
        assert!(starting < result, "{events:?}");
    }

    /// A call the approval gate refused never ran, so it never started: the
    /// renderer hears only the result. A line drawn as running for a denied
    /// call would read as a call that ran without permission.
    #[test]
    fn renderer_does_not_hear_a_denied_call_starting() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new(vec![wants_tool("write_file"), text("done")]);
        let mut a = configured_agent(model, ApprovalMode::NonInteractive)
            .register(Box::new(RecordingNamed {
                name: "write_file",
                ran: Arc::new(AtomicBool::new(false)),
            }))
            .with_renderer(Box::new(CaptureRenderer {
                events: Arc::clone(&events),
                ..Default::default()
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let events = events.lock().unwrap().clone();
        assert!(
            !events.iter().any(|e| e.starts_with("starting ")),
            "{events:?}"
        );
        assert!(
            events.contains(&"tool write_file:".to_string()),
            "{events:?}"
        );
    }

    /// The description rides the shell call it belongs to and no other: a
    /// `read_file` reaches the renderer with `None` even when the model put a
    /// `description` in its arguments.
    #[test]
    fn renderer_receives_the_description_of_a_shell_call_and_none_for_others() {
        let described = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new(vec![
            wants_tool_with(
                "run_command",
                json!({"command": "ls web/src", "description": "Listing files in web/src"}),
            ),
            wants_tool_with(
                "read_file",
                json!({"path": "a.txt", "description": "Reading a.txt"}),
            ),
            text("done"),
        ]);
        let mut a = configured_agent(model, ApprovalMode::AutoApprove)
            .register(Box::new(RecordingNamed {
                name: "run_command",
                ran: Arc::new(AtomicBool::new(false)),
            }))
            .register(Box::new(RecordingNamed {
                name: "read_file",
                ran: Arc::new(AtomicBool::new(false)),
            }))
            .with_renderer(Box::new(CaptureRenderer {
                described: Arc::clone(&described),
                ..Default::default()
            }));
        assert!(matches!(a.run("go"), Outcome::Complete(_)));
        assert_eq!(
            described.lock().unwrap().clone(),
            vec![
                (
                    "run_command(ls web/src)".to_string(),
                    Some("Listing files in web/src".to_string())
                ),
                ("read_file".to_string(), None),
            ]
        );
    }

    /// The ordering the whole approval story rests on: policy first, human
    /// second. `AutoApprove` is the most permissive answer a human can give,
    /// and it is still only an answer to a question the policy chose to ask.
    /// A denylisted command is not one of those questions.
    ///
    /// Asserted on the tool, not just on the transcript. "Denied" in the
    /// summary would also be printed by a dispatch that ran and then failed,
    /// and what has to be true here is that `run` was never entered at all.
    /// The command is a compound one on purpose: `sudo id` is what the
    /// denylist matches, and `touch pwned.txt` is the half that must not run
    /// either.
    #[test]
    fn a_denylisted_command_is_refused_even_under_auto_approve() {
        let ran = Arc::new(AtomicBool::new(false));
        let tools = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new(vec![
            wants_tool_with(
                "run_command",
                json!({"command": "touch pwned.txt && sudo id"}),
            ),
            text("that was refused"),
        ]);
        let mut a = configured_agent(model, ApprovalMode::AutoApprove)
            .register(Box::new(RecordingNamed {
                name: "run_command",
                ran: Arc::clone(&ran),
            }))
            .with_renderer(Box::new(CaptureRenderer {
                tools: Arc::clone(&tools),
                events: Arc::new(Mutex::new(Vec::new())),
                ..Default::default()
            }));

        assert!(matches!(a.run("go"), Outcome::Complete(_)));
        assert!(
            !ran.load(Ordering::SeqCst),
            "a denylisted command ran because approval was standing"
        );
        let seen = tools.lock().unwrap().clone();
        assert!(
            seen.iter().any(|line| line.ends_with(":denied")),
            "the refusal was never shown to the user: {seen:?}"
        );
    }

    #[test]
    fn model_call_brackets_renderer_working_state() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut a = Agent::new(
            Box::new(Scripted::new(vec![text("done")])),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_renderer(Box::new(CaptureRenderer {
            tools: Arc::new(Mutex::new(Vec::new())),
            events: events.clone(),
            ..Default::default()
        }));

        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert_eq!(
            events.lock().unwrap().clone(),
            vec!["working", "working_done"]
        );
    }

    #[test]
    fn run_multimodal_appends_user_message_with_image_parts() {
        let mut a = agent(Scripted::new(vec![text("done")]));
        let parts = vec![
            ContentPart::Text("describe".into()),
            ContentPart::Image {
                data: vec![1, 2, 3],
                mime_type: "image/png".into(),
            },
        ];

        match a.run_multimodal(parts) {
            Outcome::Complete(answer) => assert_eq!(answer, "done"),
            _ => panic!("expected Complete"),
        }

        assert_eq!(a.messages[1].text(), "describe");
        assert!(a.messages[1].has_images());
    }

    /// A model with no eyes: it refuses any request that carries an image.
    #[derive(Clone, Default)]
    struct Blind {
        sent: Arc<Mutex<Vec<Value>>>,
    }
    impl Model for Blind {
        fn clone_box(&self) -> Box<dyn Model> {
            Box::new(self.clone())
        }
        fn complete(
            &self,
            messages: &[Message],
            _tools: &[Value],
        ) -> Result<AssistantMessage, BoxErr> {
            let body = crate::model::messages_to_body("m", messages);
            self.sent.lock().unwrap().push(body);
            if messages.iter().any(Message::has_images) {
                return Err(
                    "u: status code 404: No endpoints found that support image input".into(),
                );
            }
            Ok(text("read the path instead"))
        }
    }

    /// The image is in the transcript for good, so without this every later
    /// turn of the conversation would fail the way the first did.
    #[test]
    fn a_model_that_refuses_images_is_asked_again_without_them() {
        let model = Blind::default();
        let notices = Arc::new(Mutex::new(Vec::new()));
        let mut a = Agent::new(
            Box::new(model.clone()),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_renderer(Box::new(ContextRenderer {
            notices: notices.clone(),
            ..ContextRenderer::default()
        }));
        let outcome = a.run_multimodal(vec![
            ContentPart::Text("look".into()),
            ContentPart::File {
                path: "scratch/attachments/a.png".into(),
            },
            ContentPart::Image {
                data: vec![1],
                mime_type: "image/png".into(),
            },
        ]);

        assert!(matches!(outcome, Outcome::Complete(_)));
        let sent = model.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let second = sent[1].to_string();
        assert!(second.contains("scratch/attachments/a.png"), "{second}");
        assert!(second.contains("does not accept images"), "{second}");
        assert!(notices.lock().unwrap()[0].contains("did not accept"));
        assert!(a.messages[1].has_images(), "the stored message was changed");
    }

    #[test]
    fn model_error_stops_renderer_working_state() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut a = Agent::new(
            Box::new(Scripted::new(vec![])),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_renderer(Box::new(CaptureRenderer {
            tools: Arc::new(Mutex::new(Vec::new())),
            events: events.clone(),
            ..Default::default()
        }));

        assert!(matches!(a.run("hi"), Outcome::Error(_)));
        assert_eq!(
            events.lock().unwrap().clone(),
            vec!["working", "working_done"]
        );
    }

    #[test]
    fn set_approval_switches_gate_behavior() {
        let ran = Arc::new(AtomicBool::new(false));
        let model = Scripted::new(vec![wants_tool("write_file"), text("done")]);
        let mut a = configured_agent(model, ApprovalMode::NonInteractive).register(Box::new(
            RecordingNamed {
                name: "write_file",
                ran: ran.clone(),
            },
        ));
        a.set_approval(ApprovalMode::AutoApprove);
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert!(ran.load(Ordering::SeqCst));
    }

    #[test]
    fn clear_history_keeps_only_the_system_message() {
        let mut a = agent(Scripted::new(vec![text("done"), text("again")]));
        assert!(matches!(a.run("first"), Outcome::Complete(_)));
        a.clear_history();
        // Second run starts fresh from the system-only baseline and still completes.
        assert!(matches!(a.run("second"), Outcome::Complete(_)));
    }

    #[test]
    fn clear_history_resets_recorded_changes() {
        let mut a = agent(Scripted::new(vec![text("done")]));
        a.cx.record_change("foo.rs", None, "content".to_string());
        a.recorded_changes = 1;
        assert_eq!(a.cx.changes().len(), 1);
        assert_eq!(a.recorded_changes, 1);

        a.clear_history();
        assert_eq!(a.messages.len(), 1); // only system message
        assert_eq!(a.recorded_messages, 1);
        assert_eq!(a.cx.changes().len(), 0);
        assert_eq!(a.recorded_changes, 0);
    }

    #[test]
    fn agent_session_reasoning_mode_round_trips_on_configured_model() {
        let model = crate::model::HttpModel {
            url: "http://example.test/v1/chat/completions".into(),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
        .with_default_reasoning_mode(Some(crate::reasoning::ReasoningMode::Low));
        let mut agent = Agent::new(
            Box::new(model),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        );

        assert_eq!(
            agent.session_reasoning_mode(),
            Some(crate::reasoning::ReasoningMode::Low)
        );

        agent
            .set_session_reasoning_mode(Some(crate::reasoning::ReasoningMode::High))
            .unwrap();

        assert_eq!(
            agent.session_reasoning_mode(),
            Some(crate::reasoning::ReasoningMode::High)
        );
    }

    #[test]
    fn agent_rejects_reasoning_updates_for_unsupported_models() {
        let mut agent = agent(Scripted::new(vec![text("done")]));

        let err = agent
            .set_session_reasoning_mode(Some(crate::reasoning::ReasoningMode::High))
            .unwrap_err();

        assert!(err
            .to_string()
            .contains("reasoning mode updates are not supported"));
    }

    struct StaticNamed {
        name: &'static str,
        content: &'static str,
    }

    struct CancelOnRun {
        token: CancelToken,
    }

    impl Tool for CancelOnRun {
        fn name(&self) -> &str {
            "read_file"
        }

        fn description(&self) -> &str {
            "cancels the run"
        }

        fn schema(&self) -> Value {
            json!({"type":"object","properties":{},"required":[]})
        }

        fn run(&self, _args: &Value, _cx: &mut Context) -> ToolResult {
            self.token.store(true, Ordering::SeqCst);
            Ok(ToolOutput::new("cancelled", "cancelled"))
        }
    }

    impl Tool for StaticNamed {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "returns static content"
        }

        fn schema(&self) -> Value {
            json!({"type":"object","properties":{},"required":[]})
        }

        fn run(&self, _args: &Value, _cx: &mut Context) -> ToolResult {
            Ok(ToolOutput::new(self.content, "same"))
        }
    }

    impl Tool for RecordingNamed {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "records that it ran"
        }

        fn schema(&self) -> Value {
            json!({"type":"object","properties":{},"required":[]})
        }

        fn run(&self, _args: &Value, _cx: &mut Context) -> ToolResult {
            self.ran.store(true, Ordering::SeqCst);
            Ok(ToolOutput::new("recorded", "ok"))
        }
    }

    #[test]
    fn completes_on_text_only_reply() {
        match agent(Scripted::new(vec![text("hello")])).run("hi") {
            Outcome::Complete(s) => assert_eq!(s, "hello"),
            _ => panic!("expected Complete"),
        }
    }

    #[test]
    fn dispatches_a_registered_tool_then_completes() {
        let ran = Arc::new(AtomicBool::new(false));
        let model = Scripted::new(vec![wants_tool("read_file"), text("done")]);
        let mut a = agent(model).register(Box::new(RecordingNamed {
            name: "read_file",
            ran: ran.clone(),
        }));
        match a.run("hi") {
            Outcome::Complete(s) => assert_eq!(s, "done"),
            _ => panic!("expected Complete"),
        }
        assert!(
            ran.load(Ordering::SeqCst),
            "the tool should have been dispatched"
        );
    }

    #[test]
    fn ask_tool_is_denied_without_interactivity() {
        let ran = Arc::new(AtomicBool::new(false));
        let model = Scripted::new(vec![wants_tool("write_file"), text("done")]);
        let mut a = configured_agent(model, ApprovalMode::NonInteractive).register(Box::new(
            RecordingNamed {
                name: "write_file",
                ran: ran.clone(),
            },
        ));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn auto_approve_runs_ask_tool_but_not_hard_denies() {
        let ran = Arc::new(AtomicBool::new(false));
        let model = Scripted::new(vec![wants_tool("write_file"), text("done")]);
        let mut a =
            configured_agent(model, ApprovalMode::AutoApprove).register(Box::new(RecordingNamed {
                name: "write_file",
                ran: ran.clone(),
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert!(ran.load(Ordering::SeqCst));
    }

    #[test]
    fn unknown_custom_tool_is_denied_even_if_registered() {
        let ran = Arc::new(AtomicBool::new(false));
        let model = Scripted::new(vec![wants_tool("custom"), text("done")]);
        let mut a =
            configured_agent(model, ApprovalMode::AutoApprove).register(Box::new(RecordingNamed {
                name: "custom",
                ran: ran.clone(),
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn malformed_tool_arguments_are_reported_not_dispatched() {
        let ran = Arc::new(AtomicBool::new(false));
        let call = AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".into(),
                name: "read_file".into(),
                arguments: json!({
                    (crate::model::MALFORMED_ARGS_KEY): "{oops",
                    (crate::model::MALFORMED_ARGS_ERROR_KEY): "expected value at line 1",
                }),
            }],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        let mut a =
            agent(Scripted::new(vec![call, text("done")])).register(Box::new(RecordingNamed {
                name: "read_file",
                ran: ran.clone(),
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert!(
            !ran.load(Ordering::SeqCst),
            "a tool must not run on malformed arguments"
        );
        let tool_msg = a.messages.iter().find(|m| m.role == "tool").unwrap();
        assert!(tool_msg.text().contains("not valid JSON"));
        assert!(tool_msg.text().contains("{oops"));
        assert!(tool_msg.text().contains("expected value at line 1"));
    }

    #[test]
    fn history_budget_elides_oldest_tool_results_only() {
        let mut a = agent(Scripted::new(vec![]));
        a.messages.push(Message::user("task"));
        a.messages.push(Message::assistant_with_calls("", vec![]));
        a.messages.push(Message::tool_result("c1", "x".repeat(100)));
        a.messages.push(Message::assistant_with_calls("", vec![]));
        a.messages.push(Message::tool_result("c2", "y".repeat(100)));

        a.enforce_history_budget_with(150);

        assert_eq!(a.messages[3].text(), "[tool result elided: 100 bytes]");
        // The most recent turn's tool result is never elided.
        assert_eq!(a.messages[5].text(), "y".repeat(100));
    }

    #[test]
    fn history_budget_leaves_transcript_alone_below_threshold() {
        let mut a = agent(Scripted::new(vec![]));
        a.messages.push(Message::assistant_with_calls("", vec![]));
        a.messages.push(Message::tool_result("c1", "x".repeat(100)));
        a.messages.push(Message::assistant_with_calls("", vec![]));

        a.enforce_history_budget_with(1_000);

        assert_eq!(a.messages[2].text(), "x".repeat(100));
    }

    #[test]
    fn history_budget_elision_invalidates_the_serialization_cache() {
        let mut a = agent(Scripted::new(vec![]));
        a.messages.push(Message::assistant_with_calls("", vec![]));
        a.messages.push(Message::tool_result("c1", "z".repeat(100)));
        a.messages.push(Message::assistant_with_calls("", vec![]));

        let before = crate::model::messages_to_body("m", &a.messages);
        a.enforce_history_budget_with(10);
        let after = crate::model::messages_to_body("m", &a.messages);

        assert_ne!(before, after);
        assert_eq!(
            after["messages"][2]["content"],
            "[tool result elided: 100 bytes]"
        );
        // Repeated serialization of the elided transcript is stable.
        assert_eq!(after, crate::model::messages_to_body("m", &a.messages));
    }

    #[test]
    fn unknown_tool_is_reported_then_completes() {
        let model = Scripted::new(vec![wants_tool("read_file"), text("done")]);
        match agent(model).run("hi") {
            Outcome::Complete(s) => assert_eq!(s, "done"),
            _ => panic!("expected Complete after error observation"),
        }
    }

    struct SteerOnRun {
        inbox: SteerInbox,
    }

    impl Tool for SteerOnRun {
        fn name(&self) -> &str {
            "read_file"
        }

        fn description(&self) -> &str {
            "steers the run"
        }

        fn schema(&self) -> Value {
            json!({"type":"object","properties":{},"required":[]})
        }

        fn run(&self, _args: &Value, _cx: &mut Context) -> ToolResult {
            self.inbox.lock().unwrap().push("use tabs".to_string());
            Ok(ToolOutput::new("read", "read"))
        }
    }

    /// A message sent while a tool runs lands after that tool's result and
    /// before the next reply, word for word, and the inbox is left empty.
    #[test]
    fn a_steering_message_lands_after_the_tool_results_of_the_step_it_arrived_in() {
        let inbox: SteerInbox = Arc::new(Mutex::new(Vec::new()));
        let mut a = agent(Scripted::new(vec![wants_tool("read_file"), text("done")]))
            .with_steer(Arc::clone(&inbox))
            .register(Box::new(SteerOnRun {
                inbox: Arc::clone(&inbox),
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let shape: Vec<(String, String)> = a.messages[1..]
            .iter()
            .map(|m| (m.role.clone(), m.text().into_owned()))
            .collect();
        let at = |i: usize| (shape[i].0.as_str(), shape[i].1.as_str());
        assert_eq!(at(0), ("user", "hi"));
        assert_eq!(at(1).0, "assistant");
        assert_eq!(at(2).0, "tool");
        assert_eq!(at(3), ("user", "use tabs"));
        assert_eq!(at(4), ("assistant", "done"));
        assert!(inbox.lock().unwrap().is_empty());
    }

    /// A run that ends without another request leaves the inbox alone, so
    /// whoever holds it still has the message.
    #[test]
    fn a_run_that_sends_nothing_more_takes_no_steering_message() {
        let token = cancel_token();
        token.store(true, Ordering::SeqCst);
        let inbox: SteerInbox = Arc::new(Mutex::new(vec!["use tabs".to_string()]));
        let mut a = Agent::new(
            Box::new(Scripted::new(vec![text("unused")])),
            "sys",
            10,
            PathBuf::from("."),
            token,
            ApprovalMode::NonInteractive,
        )
        .with_steer(Arc::clone(&inbox));
        assert!(matches!(a.run("hi"), Outcome::Cancelled));
        assert_eq!(*inbox.lock().unwrap(), vec!["use tabs".to_string()]);
        assert_eq!(a.messages.len(), 2);
    }

    #[test]
    fn step_limit_stops_a_spinning_model() {
        let model = Scripted::new(vec![wants_tool("x"), wants_tool("x"), wants_tool("x")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            2,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        );
        assert!(matches!(a.run("hi"), Outcome::StepLimit));
    }

    #[test]
    fn pre_cancelled_agent_stops_before_model_call() {
        let token = cancel_token();
        token.store(true, Ordering::SeqCst);
        let mut a = Agent::new(
            Box::new(Scripted::new(vec![text("unused")])),
            "sys",
            10,
            PathBuf::from("."),
            token,
            ApprovalMode::NonInteractive,
        );
        assert!(matches!(a.run("hi"), Outcome::Cancelled));
    }

    #[test]
    fn a_reply_cut_inside_a_backtick_is_asked_to_continue() {
        let replies = vec![
            text("The eos token is `"),
            text("The eos token is the end-of-text marker."),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive);
        match a.run("hi") {
            Outcome::Complete(answer) => {
                assert_eq!(answer, "The eos token is the end-of-text marker.")
            }
            other => panic!("expected Complete, got {}", other.describe()),
        }
        assert!(a
            .messages
            .iter()
            .any(|m| m.role == "user" && m.text() == CUT_REPLY_NUDGE));
        assert!(ends_inside_backticks("a ```sh\nls"));
        assert!(!ends_inside_backticks("use `ls` and\n```sh\nls\n```"));
    }

    #[test]
    fn three_identical_no_change_observations_stop() {
        // Each three trip the guard; two earn a correction, the third stops.
        let model = Scripted::new((0..9).map(|_| wants_tool("read_file")).collect());
        let left = model.clone();
        let mut a =
            configured_agent(model, ApprovalMode::NonInteractive).register(Box::new(StaticNamed {
                name: "read_file",
                content: "same",
            }));
        assert!(matches!(a.run("hi"), Outcome::RepeatedAction));
        assert_eq!(left.remaining(), 0, "the run stopped before the third trip");
        let corrections = a
            .messages
            .iter()
            .filter(|m| m.role == "user" && m.text().starts_with("You called read_file with "))
            .count();
        assert_eq!(corrections, 2);
    }

    #[test]
    fn a_model_that_heeds_the_repeat_correction_finishes() {
        let mut replies: Vec<_> = (0..3).map(|_| wants_tool("read_file")).collect();
        replies.push(text("done"));
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive)
            .register(Box::new(StaticNamed {
                name: "read_file",
                content: "same",
            }));
        match a.run("hi") {
            Outcome::Complete(answer) => assert_eq!(answer, "done"),
            other => panic!("expected Complete, got {}", other.describe()),
        }
        // The correction comes after the third result, never before it.
        let roles: Vec<&str> = a.messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles[roles.len() - 3..], ["tool", "user", "assistant"]);
        let correction = a.messages[a.messages.len() - 2].text();
        assert!(
            correction.starts_with("You called read_file with ")
                && correction.contains("Do not make that call again"),
            "{correction}"
        );
    }

    /// Both calls of one reply get their results before the correction, so
    /// no message ever sits between a call and its result.
    #[test]
    fn the_repeat_correction_waits_for_every_result_of_the_reply() {
        let call = |id: &str| ToolCall {
            id: id.into(),
            name: "read_file".into(),
            arguments: json!({"path": "a"}),
        };
        let replies = vec![
            AssistantMessage {
                content: String::new(),
                tool_calls: vec![call("a"), call("b"), call("c"), call("d")],
                finish_reason: "tool_calls".into(),
                reasoning_content: None,
            },
            text("done"),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive)
            .register(Box::new(StaticNamed {
                name: "read_file",
                content: "same",
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let roles: Vec<&str> = a.messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(
            roles[roles.len() - 7..],
            [
                "assistant",
                "tool",
                "tool",
                "tool",
                "tool",
                "user",
                "assistant"
            ]
        );
    }

    #[test]
    fn a_tool_call_written_as_text_runs_and_leaves_no_text_behind() {
        let replies = vec![
            text("<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}}</tool_call>"),
            text("done"),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive)
            .register(Box::new(StaticNamed {
                name: "read_file",
                content: "file body",
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let call = a
            .messages
            .iter()
            .find(|m| !m.tool_calls.is_empty())
            .expect("the text call was not recovered");
        assert_eq!(call.text(), "");
        assert_eq!(call.tool_calls[0].name, "read_file");
        let result = a.messages.iter().find(|m| m.role == "tool").unwrap();
        assert_eq!(result.text(), "file body");
        assert_eq!(
            result.tool_call_id.as_deref(),
            Some(call.tool_calls[0].id.as_str())
        );
    }

    struct DeltaRenderer(Arc<Mutex<Vec<String>>>);
    impl crate::render::Renderer for DeltaRenderer {
        fn tool(&mut self, _name: &str, _summary: &str) {}
        fn verify(&mut self, _command: &str, _passed: bool) {}
        fn notice(&mut self, _text: &str) {}
        fn assistant(&mut self, _text: &str) {}
        fn assistant_delta(&mut self, chunk: &str) {
            self.0.lock().unwrap().push(chunk.to_string());
        }
    }

    /// The browser draws deltas as they come, so the text of a recovered
    /// call must never reach the renderer, and text that only looked like a
    /// call until the reply ended must still arrive.
    #[test]
    fn a_recovered_call_is_never_shown_and_a_lookalike_answer_still_is() {
        let lookalike = "{\"name\":\"no_such_tool\",\"arguments\":{}}";
        let replies = vec![
            text("```json\n{\"name\":\"read_file\",\"arguments\":{}}\n```"),
            text(lookalike),
        ];
        let deltas = Arc::new(Mutex::new(Vec::new()));
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive)
            .register(Box::new(StaticNamed {
                name: "read_file",
                content: "same",
            }))
            .with_renderer(Box::new(DeltaRenderer(deltas.clone())));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert_eq!(*deltas.lock().unwrap(), [lookalike]);
    }

    /// A scripted model that streams its text one character at a time.
    #[derive(Clone)]
    struct Chunked(Scripted);
    impl Model for Chunked {
        fn clone_box(&self) -> Box<dyn Model> {
            Box::new(self.clone())
        }
        fn complete(
            &self,
            messages: &[Message],
            tools: &[Value],
        ) -> Result<AssistantMessage, BoxErr> {
            self.0.complete(messages, tools)
        }
        fn complete_streaming(
            &self,
            _messages: &[Message],
            _tools: &[Value],
            _options: &crate::reasoning::CompletionOptions,
            _cancel: Option<&CancelToken>,
            _on_wait: &mut dyn FnMut(&str),
            on_delta: &mut dyn FnMut(&str),
        ) -> Result<ModelCompletion, BoxErr> {
            let completion = self.0.pop()?;
            for c in completion.message.content.chars() {
                on_delta(c.encode_utf8(&mut [0; 4]));
            }
            Ok(completion)
        }
    }

    /// A model that sits out a wait before it answers.
    #[derive(Clone)]
    struct Waits(Scripted);
    impl Model for Waits {
        fn clone_box(&self) -> Box<dyn Model> {
            Box::new(self.clone())
        }
        fn complete(
            &self,
            messages: &[Message],
            tools: &[Value],
        ) -> Result<AssistantMessage, BoxErr> {
            self.0.complete(messages, tools)
        }
        fn complete_streaming(
            &self,
            _messages: &[Message],
            _tools: &[Value],
            _options: &crate::reasoning::CompletionOptions,
            _cancel: Option<&CancelToken>,
            on_wait: &mut dyn FnMut(&str),
            _on_delta: &mut dyn FnMut(&str),
        ) -> Result<ModelCompletion, BoxErr> {
            on_wait("trying again in 40s");
            self.0.pop()
        }
    }

    #[test]
    fn a_models_wait_reaches_the_person_as_a_notice() {
        let notices = Arc::new(Mutex::new(Vec::new()));
        let mut a = Agent::new(
            Box::new(Waits(Scripted::new(vec![text("done")]))),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_renderer(Box::new(ContextRenderer {
            notices: notices.clone(),
            ..Default::default()
        }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert_eq!(*notices.lock().unwrap(), ["trying again in 40s"]);
    }

    /// The gate one character at a time: a call split across deltas is never
    /// shown, a quoted call is released at the first character that rules a
    /// call out, and nothing is lost or reordered on the way.
    #[test]
    fn the_delta_gate_holds_a_call_split_across_chunks() {
        let call = "<tool_call>{\"name\":\"read_file\",\"arguments\":{}}</tool_call>";
        let answer = format!("```json\n[1]\n``` and {call}");
        let model = Chunked(Scripted::new(vec![text(call), text(&answer)]));
        let deltas = Arc::new(Mutex::new(Vec::new()));
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .register(Box::new(StaticNamed {
            name: "read_file",
            content: "same",
        }))
        .with_renderer(Box::new(DeltaRenderer(deltas.clone())));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let deltas = deltas.lock().unwrap();
        assert_eq!(deltas.concat(), answer);
        // Held up to the `[` that rules a call out, then one delta a character.
        assert_eq!(deltas[0], "```json\n[");
        assert!(deltas.len() > 2);
    }

    /// A recovered call is a call: an edit under a mode that approves
    /// nothing is denied exactly as a native one is.
    #[test]
    fn a_recovered_text_call_goes_through_approval() {
        let replies = vec![text("{\"name\":\"custom\",\"arguments\":{}}"), text("done")];
        let ran = Arc::new(AtomicBool::new(false));
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::AutoApprove).register(
            Box::new(RecordingNamed {
                name: "custom",
                ran: ran.clone(),
            }),
        );
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let result = a.messages.iter().find(|m| m.role == "tool").unwrap();
        assert!(!ran.load(Ordering::SeqCst));
        assert!(result.text().starts_with("denied"), "{}", result.text());
    }

    #[test]
    fn an_unregistered_or_quoted_text_call_stays_an_answer() {
        for answer in [
            "{\"name\":\"no_such_tool\",\"arguments\":{}}",
            "Call it like this: <tool_call>{\"name\":\"read_file\",\"arguments\":{}}</tool_call>",
        ] {
            let mut a = configured_agent(
                Scripted::new(vec![text(answer)]),
                ApprovalMode::NonInteractive,
            )
            .register(Box::new(StaticNamed {
                name: "read_file",
                content: "same",
            }));
            match a.run("hi") {
                Outcome::Complete(got) => assert_eq!(got, answer),
                other => panic!("expected Complete, got {}", other.describe()),
            }
        }
    }

    /// The description is display only, so three of the same command under
    /// three different sentences trip the guard exactly as three bare ones do.
    #[test]
    fn a_reworded_description_does_not_reset_the_repeat_streak() {
        let call = |description: Option<&str>| {
            let mut arguments = json!({"command": "ls web/src"});
            if let Some(description) = description {
                arguments["description"] = json!(description);
            }
            ToolCall {
                id: "1".into(),
                name: "run_command".into(),
                arguments,
            }
        };
        let mut bare = RepeatGuard::default();
        let bare_trips: Vec<bool> = (0..3)
            .map(|_| bare.observe(&call(None), "same", 0))
            .collect();
        let mut worded = RepeatGuard::default();
        let worded_trips: Vec<bool> = [
            "Listing files in web/src",
            "Looking at the web sources",
            "Checking what is in web/src",
        ]
        .into_iter()
        .map(|sentence| worded.observe(&call(Some(sentence)), "same", 0))
        .collect();
        assert_eq!(worded_trips, bare_trips);
        assert_eq!(worded_trips, vec![false, false, true]);
    }

    fn patch_call(path: &str, search: &str) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: "apply_patch".into(),
            arguments: json!({"patch": format!(
                "------ {path}\n<<<<<<< SEARCH\n{search}\n=======\nnew\n>>>>>>> REPLACE\n"
            )}),
        }
    }

    fn shell_call(command: &str) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: "run_command".into(),
            arguments: json!({"command": command}),
        }
    }

    /// Feeds one guard a run of calls and says which of them tripped it.
    fn failure_trips(observations: &[(ToolCall, &str, usize)]) -> Vec<bool> {
        let mut guard = FailureGuard::default();
        observations
            .iter()
            .map(|(call, summary, changes)| guard.observe(call, summary, *changes).is_some())
            .collect()
    }

    #[test]
    fn a_failing_edit_of_one_file_with_varied_text_trips_the_failure_guard() {
        let mut guard = FailureGuard::default();
        let mut said = None;
        for search in ["fn a()", "fn a( )", "fn a() {", "pub fn a()"] {
            assert!(said.is_none(), "tripped early");
            said = guard.observe(&patch_call("src/lib.rs", search), "0/1 blocks applied", 0);
        }
        let said = said.expect("the fourth failure trips");
        assert!(said.contains("apply_patch"), "{said}");
        assert!(said.contains("src/lib.rs"), "{said}");
        // `./` in front of the path is the same file.
        let dotted = failure_trips(&[
            (patch_call("src/lib.rs", "a"), "0/1 blocks applied", 0),
            (patch_call("./src/lib.rs", "b"), "0/1 blocks applied", 0),
            (patch_call("src/lib.rs", "c"), "0/1 blocks applied", 0),
            (patch_call("./src/lib.rs", "d"), "0/1 blocks applied", 0),
        ]);
        assert_eq!(dotted, [false, false, false, true]);
    }

    #[test]
    fn a_failing_command_with_varied_flags_trips_the_failure_guard() {
        let mut guard = FailureGuard::default();
        let mut said = None;
        for (command, summary) in [
            ("cargo test", "exited 101"),
            ("cargo test -- --nocapture", "exited 101"),
            ("cargo test --lib 2>&1 | tail -20", "exited 1"),
            ("cd core && cargo test", "timed out"),
        ] {
            assert!(said.is_none(), "tripped early");
            said = guard.observe(&shell_call(command), summary, 0);
        }
        let said = said.expect("the fourth failure trips");
        assert!(said.contains("run_command"), "{said}");
        assert!(said.contains("cargo"), "{said}");
        // A path argument is a target too: write_file refused four times.
        let write = |content: &str| ToolCall {
            id: "1".into(),
            name: "write_file".into(),
            arguments: json!({"path": "../out.txt", "content": content}),
        };
        let writes = failure_trips(&[
            (write("a"), "error", 0),
            (write("b"), "error", 0),
            (write("c"), "error", 0),
            (write("d"), "error", 0),
        ]);
        assert_eq!(writes, [false, false, false, true]);
    }

    #[test]
    fn progress_never_trips_the_failure_guard() {
        let read = |path: &str| ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: json!({"path": path}),
        };
        let none = |observations: &[(ToolCall, &str, usize)], what: &str| {
            let trips = failure_trips(observations);
            assert!(trips.iter().all(|tripped| !tripped), "{what}: {trips:?}");
        };
        none(
            &[
                (read("a.rs"), "error", 0),
                (read("b.rs"), "error", 0),
                (read("c.rs"), "error", 0),
                (read("d.rs"), "error", 0),
                (read("e.rs"), "error", 0),
            ],
            "missing files, a different one each time",
        );
        none(
            &[
                (patch_call("a.rs", "1"), "1/1 blocks applied", 1),
                (patch_call("a.rs", "2"), "1/1 blocks applied", 2),
                (patch_call("a.rs", "3"), "1/1 blocks applied", 3),
                (patch_call("a.rs", "4"), "1/1 blocks applied", 4),
                (patch_call("a.rs", "5"), "1/1 blocks applied", 5),
            ],
            "edits that apply",
        );
        none(
            &[
                (shell_call("cargo test"), "exited 101", 1),
                (shell_call("cargo test"), "exited 101", 2),
                (shell_call("cargo test -q"), "exited 101", 3),
                (shell_call("cargo test"), "exited 101", 4),
                (shell_call("cargo test"), "exited 101", 5),
            ],
            "a test run after each real change",
        );
        none(
            &[
                (shell_call("cargo test"), "exited 101", 0),
                (shell_call("cargo test -q"), "exited 101", 0),
                (shell_call("cargo test"), "exited 101", 0),
                (read("src/lib.rs"), "src/lib.rs (10 lines)", 0),
                (shell_call("cargo test"), "exited 101", 0),
                (shell_call("cargo test -q"), "exited 101", 0),
                (shell_call("cargo test"), "exited 101", 0),
            ],
            "any other call in between starts the streak over",
        );
        none(
            &[
                (patch_call("a.rs", "1"), "0/1 blocks applied", 0),
                (patch_call("b.rs", "1"), "0/1 blocks applied", 0),
                (patch_call("a.rs", "2"), "0/1 blocks applied", 0),
                (patch_call("b.rs", "2"), "0/1 blocks applied", 0),
                (patch_call("a.rs", "3"), "0/1 blocks applied", 0),
            ],
            "failures on different files",
        );
        none(
            &[
                (shell_call("grep -rn alpha src"), "exited 1", 0),
                (shell_call("grep -rn beta src"), "exited 1", 0),
                (shell_call("grep -rn gamma src"), "exited 1", 0),
                (shell_call("grep -rn delta src"), "exited 1", 0),
                (shell_call("grep -rn epsilon src"), "exited 1", 0),
            ],
            "a search that finds nothing is an answer",
        );
        none(
            &[
                (shell_call("cd src && grep -rn alpha ."), "exited 1", 0),
                (shell_call("cd src && grep -rn beta ."), "exited 1", 0),
                (shell_call("cd src && grep -rn gamma ."), "exited 1", 0),
                (shell_call("cd src && grep -rn delta ."), "exited 1", 0),
                (shell_call("cd src && ls nowhere"), "exited 1", 0),
                (shell_call("cd src && cat nothing"), "exited 1", 0),
                (shell_call("cd src && wc -l missing"), "exited 1", 0),
            ],
            "a leading cd is not the command",
        );
        none(
            &[
                (shell_call("ls a"), "exited 0", 0),
                (shell_call("ls b"), "exited 0", 0),
                (shell_call("ls c"), "exited 0", 0),
                (shell_call("ls d"), "exited 0", 0),
                (shell_call("ls e"), "finished", 0),
            ],
            "commands that succeed",
        );
        none(
            &[
                (patch_call("a.rs", "1"), "denied", 0),
                (patch_call("a.rs", "2"), "denied", 0),
                (patch_call("a.rs", "3"), "denied", 0),
                (patch_call("a.rs", "4"), "denied", 0),
            ],
            "denials belong to the denial streak",
        );
        let untargeted = |n: u32| ToolCall {
            id: "1".into(),
            name: "take_note".into(),
            arguments: json!({"text": n}),
        };
        none(
            &[
                (untargeted(1), "error", 0),
                (untargeted(2), "error", 0),
                (untargeted(3), "error", 0),
                (untargeted(4), "error", 0),
            ],
            "a call with no target is not tracked",
        );
    }

    /// The real `apply_patch` and the real shell, because the guard reads
    /// the summaries those two write. If either changes its wording this
    /// fails, where a stub tool returning `Err` would go on passing.
    fn real_tools_agent(model: Scripted, dir: &std::path::Path) -> Agent {
        Agent::new(
            Box::new(model),
            "sys",
            20,
            dir.to_path_buf(),
            cancel_token(),
            ApprovalMode::AutoApprove,
        )
        .register(Box::new(crate::tools::patch::ApplyPatch))
        .register(Box::new(crate::tools::shell::RunCommand))
    }

    #[test]
    fn writing_the_same_content_over_and_over_stops_the_run() {
        // Nemotron wrote the same 13 lines to one file 130 times in a
        // Terminal-Bench run. Each write used to count as a change, which
        // reset the repeat guard every time.
        let dir = tempfile::tempdir().unwrap();
        let args = serde_json::json!({"path": "run.py", "content": "print(1)\n"});
        let replies: Vec<_> = (0..12)
            .map(|_| wants_tool_with("write_file", args.clone()))
            .collect();
        let model = Scripted::new(replies);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            20,
            dir.path().to_path_buf(),
            cancel_token(),
            ApprovalMode::AutoApprove,
        )
        .register(Box::new(crate::tools::fs::WriteFile));
        assert!(matches!(a.run("write run.py"), Outcome::RepeatedAction));
    }

    #[test]
    fn a_varied_failing_edit_is_corrected_twice_and_then_stops_the_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
        let replies: Vec<_> = (0..12)
            .map(|n| {
                let call = patch_call("a.txt", &format!("not in the file {n}"));
                wants_tool_with("apply_patch", call.arguments)
            })
            .collect();
        let model = Scripted::new(replies);
        let left = model.clone();
        let mut a = real_tools_agent(model, dir.path());
        assert!(matches!(a.run("edit a.txt"), Outcome::RepeatedAction));
        assert_eq!(left.remaining(), 0, "the run stopped before the third trip");
        let corrections: Vec<String> = a
            .messages
            .iter()
            .skip(2)
            .filter(|m| m.role == "user")
            .map(|m| m.text().into_owned())
            .collect();
        assert_eq!(corrections.len(), 2, "{corrections:?}");
        assert!(corrections[0].contains("apply_patch"), "{corrections:?}");
        assert!(corrections[0].contains("a.txt"), "{corrections:?}");
        // The correction sits after the fourth result: system, user, four
        // call and result pairs, then it.
        assert_eq!(a.messages[10].role, "user");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "hello\n"
        );
    }

    #[test]
    fn a_varied_failing_command_is_corrected_and_a_model_that_listens_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let mut replies: Vec<_> = ["", " -l", " -a", " -la"]
            .into_iter()
            .map(|flags| {
                wants_tool_with(
                    "run_command",
                    json!({"command": format!("ls{flags} no-such-directory")}),
                )
            })
            .collect();
        replies.push(text("It is not there."));
        let mut a = real_tools_agent(Scripted::new(replies), dir.path());
        match a.run("list it") {
            Outcome::Complete(answer) => assert_eq!(answer, "It is not there."),
            other => panic!("expected Complete, got {}", other.describe()),
        }
        let roles: Vec<&str> = a.messages.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles[roles.len() - 3..], ["tool", "user", "assistant"]);
        let said = a.messages[a.messages.len() - 2].text();
        assert!(
            said.contains("run_command") && said.contains("ls"),
            "{said}"
        );
    }

    #[test]
    fn edits_that_apply_between_failing_test_runs_never_trip_a_guard() {
        // Edit, test, edit, test: the command fails every time with the same
        // head, and every run follows a real change, so nothing is stuck.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "0\n").unwrap();
        let mut replies = Vec::new();
        for n in 0..6 {
            let call = patch_call("a.txt", &n.to_string());
            let mut arguments = call.arguments;
            arguments["patch"] = json!(format!(
                "------ a.txt\n<<<<<<< SEARCH\n{n}\n=======\n{}\n>>>>>>> REPLACE\n",
                n + 1
            ));
            replies.push(wants_tool_with("apply_patch", arguments));
            replies.push(wants_tool_with(
                "run_command",
                json!({"command": "ls no-such-directory"}),
            ));
        }
        replies.push(text("done"));
        let mut a = real_tools_agent(Scripted::new(replies), dir.path());
        match a.run("fix it") {
            Outcome::Complete(answer) => assert_eq!(answer, "done"),
            other => panic!("expected Complete, got {}", other.describe()),
        }
        assert_eq!(a.messages.iter().filter(|m| m.role == "user").count(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "6\n"
        );
    }

    #[test]
    fn calls_that_take_turns_still_count_as_repeats() {
        let mut guard = RepeatGuard::default();
        let read = |path: &str| ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: json!({ "path": path }),
        };
        assert!(!guard.observe(&read("a"), "same a", 0));
        assert!(!guard.observe(&read("b"), "same b", 0));
        assert!(!guard.observe(&read("a"), "same a", 0));
        assert!(!guard.observe(&read("b"), "same b", 0));
        assert!(guard.observe(&read("a"), "same a", 0));
        // Spread wider than the window, it is not a loop.
        let mut guard = RepeatGuard::default();
        for path in [
            "a", "b", "c", "d", "e", "f", "a", "b", "c", "d", "e", "f", "a",
        ] {
            assert!(!guard.observe(&read(path), "x", 0), "tripped on {path}");
        }
    }

    #[test]
    fn file_change_resets_repeat_streak() {
        let mut guard = RepeatGuard::default();
        let call = ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: json!({"path":"a"}),
        };
        assert!(!guard.observe(&call, "same", 0));
        assert!(!guard.observe(&call, "same", 0));
        assert!(!guard.observe(&call, "same", 1));
        assert!(!guard.observe(&call, "same", 1));
        assert!(guard.observe(&call, "same", 1));
    }

    // This test is what makes it safe to rely on `serde_json::Value::to_string()` for
    // key-sorted output instead of a hand-rolled `canonical_json`: it fails immediately
    // if `serde_json/preserve_order` is ever enabled via feature unification.
    #[test]
    fn fingerprint_uses_canonical_nested_json_and_result() {
        let mut guard = RepeatGuard::default();
        let first = ToolCall {
            id: "1".into(),
            name: "read_file".into(),
            arguments: serde_json::from_str(r#"{"outer":{"b":2,"a":1},"path":"a"}"#).unwrap(),
        };
        let reordered = ToolCall {
            id: "2".into(),
            name: "read_file".into(),
            arguments: serde_json::from_str(r#"{"path":"a","outer":{"a":1,"b":2}}"#).unwrap(),
        };
        assert!(!guard.observe(&first, "same", 0));
        assert!(!guard.observe(&reordered, "same", 0));
        assert!(guard.observe(&first, "same", 0));
        assert!(!guard.observe(&first, "different", 0));
    }

    #[test]
    fn repeated_denials_are_guarded() {
        // The correction resets the denial streak with the repeat streak, so
        // identical denials still end as a repeat and not as Blocked.
        let replies = (0..9).map(|_| wants_tool("custom")).collect();
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::AutoApprove).register(
            Box::new(RecordingNamed {
                name: "custom",
                ran: Arc::new(AtomicBool::new(false)),
            }),
        );
        assert!(matches!(a.run("hi"), Outcome::RepeatedAction));
    }

    #[test]
    fn varying_denials_stop_early_with_blocked() {
        // Edits vary (write_file, apply_patch, write_file), so the repeat guard
        // never trips, but three consecutive approval denials should still stop
        // the run promptly instead of grinding to the step limit.
        let replies = vec![
            wants_tool("write_file"),
            wants_tool("apply_patch"),
            wants_tool("write_file"),
            wants_tool("write_file"),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive)
            .register(Box::new(RecordingNamed {
                name: "write_file",
                ran: Arc::new(AtomicBool::new(false)),
            }))
            .register(Box::new(RecordingNamed {
                name: "apply_patch",
                ran: Arc::new(AtomicBool::new(false)),
            }));
        assert!(matches!(a.run("hi"), Outcome::Blocked));
    }

    /// Nemotron called `bash`, `grep`, `edit` and `run_open`, none of them
    /// tools here, and three in a row ended the run as Blocked. A tool that
    /// does not exist is a mistake to correct, not a refusal.
    #[test]
    fn unknown_tools_are_errors_not_denials() {
        let replies = vec![
            wants_tool_with("grep", json!({"pattern": "x"})),
            wants_tool_with("edit", json!({"path": "a.py"})),
            wants_tool("run_open"),
            wants_tool("bash"),
            text("done"),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive)
            .register(Box::new(crate::tools::shell::RunCommand));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let results: Vec<String> = a
            .messages
            .iter()
            .filter(|m| m.role == "tool")
            .map(|m| m.text().into_owned())
            .collect();
        assert_eq!(results.len(), 4);
        for result in &results {
            assert!(result.starts_with("error: unknown tool '"), "{result}");
            assert!(result.contains("Available tools: run_command"), "{result}");
        }
    }

    /// Varied unknown calls never trip the denial stop or the repeat guard,
    /// so the step limit is what ends a model that will not stop.
    #[test]
    fn endless_unknown_tools_end_at_the_step_limit() {
        let replies = (0..20)
            .map(|i| wants_tool_with("edit", json!({"path": format!("{i}.py")})))
            .collect();
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive);
        assert!(matches!(a.run("hi"), Outcome::StepLimit));
    }

    #[test]
    fn bash_with_a_command_runs_as_run_command() {
        let ran = Arc::new(AtomicBool::new(false));
        let replies = vec![
            wants_tool_with("bash", json!({"command": "ls"})),
            text("done"),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::AutoApprove).register(
            Box::new(RecordingNamed {
                name: "run_command",
                ran: ran.clone(),
            }),
        );
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        assert!(ran.load(Ordering::SeqCst));
    }

    /// An alias is the real tool, policy included: a blocked command sent
    /// as `bash` is denied and counts toward Blocked as before.
    #[test]
    fn an_aliased_call_is_still_checked_by_policy() {
        let ran = Arc::new(AtomicBool::new(false));
        let replies = (0..4)
            .map(|i| wants_tool_with("bash", json!({"command": format!("sudo rm -rf /{i}")})))
            .collect();
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::AutoApprove).register(
            Box::new(RecordingNamed {
                name: "run_command",
                ran: ran.clone(),
            }),
        );
        assert!(matches!(a.run("hi"), Outcome::Blocked));
        assert!(!ran.load(Ordering::SeqCst));
        let first = a.messages.iter().find(|m| m.role == "tool").unwrap();
        assert!(first.text().starts_with("denied"), "{}", first.text());
    }

    /// Nemotron sent `run_command` with no `command` 19 times. That is a tool
    /// error the model can recover from, not a denial.
    #[test]
    fn run_command_without_a_command_is_an_error_not_a_denial() {
        let replies = vec![
            wants_tool("run_command"),
            wants_tool_with("run_command", json!({"description": "x"})),
            wants_tool_with("run_command", json!({"command": ""})),
            text("done"),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::AutoApprove)
            .register(Box::new(crate::tools::shell::RunCommand));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        for m in a.messages.iter().filter(|m| m.role == "tool") {
            assert!(m.text().starts_with("error: "), "{}", m.text());
        }
    }

    #[test]
    fn a_successful_action_resets_the_denial_streak() {
        // Two denials, then an allowed read, then a text answer: the allowed
        // action resets the streak so the run completes normally.
        let replies = vec![
            wants_tool("write_file"),
            wants_tool("apply_patch"),
            wants_tool("read_file"),
            text("done"),
        ];
        let mut a = configured_agent(Scripted::new(replies), ApprovalMode::NonInteractive)
            .register(Box::new(RecordingNamed {
                name: "read_file",
                ran: Arc::new(AtomicBool::new(false)),
            }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
    }

    #[test]
    fn cancellation_set_during_dispatch_stops_immediately() {
        let token = cancel_token();
        let call = AssistantMessage {
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "1".into(),
                    name: "read_file".into(),
                    arguments: json!({}),
                },
                ToolCall {
                    id: "2".into(),
                    name: "read_file".into(),
                    arguments: json!({}),
                },
            ],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        let mut a = Agent::new(
            Box::new(Scripted::new(vec![call])),
            "sys",
            10,
            PathBuf::from("."),
            token.clone(),
            ApprovalMode::NonInteractive,
        )
        .register(Box::new(CancelOnRun { token }));
        assert!(matches!(a.run("hi"), Outcome::Cancelled));
    }

    #[test]
    fn verify_gate_passes_returns_complete() {
        use crate::tools::fs::WriteFile;
        let dir = tempfile::tempdir().unwrap();
        let write = AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".into(),
                name: "write_file".into(),
                arguments: json!({"path":"a.txt","content":"hi\n"}),
            }],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        let model = Scripted::new(vec![write, text("done")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            dir.path().to_path_buf(),
            cancel_token(),
            ApprovalMode::AutoApprove,
        )
        .register(Box::new(WriteFile))
        .with_verifier(crate::verify::Verifier::new(vec!["exit 0".into()]));
        match a.run("edit") {
            Outcome::Complete(s) => assert_eq!(s, "done"),
            _ => panic!("expected Complete after passing verification"),
        }
    }

    #[test]
    fn verify_gate_failure_stops_after_bounded_no_progress_attempts() {
        use crate::tools::fs::WriteFile;
        let dir = tempfile::tempdir().unwrap();
        let write = AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".into(),
                name: "write_file".into(),
                arguments: json!({"path":"a.txt","content":"hi\n"}),
            }],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        // After the edit the model keeps trying to stop; the failing gate
        // should stop cleanly before the step limit.
        let model = Scripted::new(vec![write, text("done"), text("still"), text("more")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            dir.path().to_path_buf(),
            cancel_token(),
            ApprovalMode::AutoApprove,
        )
        .register(Box::new(WriteFile))
        .with_verifier(crate::verify::Verifier::new(vec!["exit 1".into()]));
        assert!(matches!(
            a.run("edit"),
            Outcome::VerificationFailed {
                attempts: VERIFY_NO_PROGRESS_ATTEMPTS
            }
        ));
    }

    #[test]
    fn verify_gate_that_passes_after_an_edit_returns_complete() {
        use crate::tools::fs::WriteFile;
        let dir = tempfile::tempdir().unwrap();
        let write_bad = AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".into(),
                name: "write_file".into(),
                arguments: json!({"path":"a.txt","content":"bad\n"}),
            }],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        let write_good = AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "2".into(),
                name: "write_file".into(),
                arguments: json!({"path":"a.txt","content":"good\n"}),
            }],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        let model = Scripted::new(vec![write_bad, text("not yet"), write_good, text("done")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            dir.path().to_path_buf(),
            cancel_token(),
            ApprovalMode::AutoApprove,
        )
        .register(Box::new(WriteFile))
        .with_verifier(crate::verify::Verifier::new(vec![
            "grep -q good a.txt".into()
        ]));
        match a.run("edit") {
            Outcome::Complete(s) => assert_eq!(s, "done"),
            _ => panic!("expected Complete after verification passes"),
        }
    }

    #[test]
    fn verify_gate_skipped_without_edits() {
        let model = Scripted::new(vec![text("hi")]);
        let mut a = configured_agent(model, ApprovalMode::NonInteractive)
            .with_verifier(crate::verify::Verifier::new(vec!["exit 1".into()]));
        match a.run("nothing to change") {
            Outcome::Complete(s) => assert_eq!(s, "hi"),
            _ => panic!("no edits means the gate must not run"),
        }
    }

    #[derive(Default)]
    struct FakeRecorder {
        roles: Arc<Mutex<Vec<String>>>,
        changed: Arc<Mutex<Vec<String>>>,
    }
    impl RunRecorder for FakeRecorder {
        fn message(&mut self, m: &Message) {
            self.roles.lock().unwrap().push(m.role.clone());
        }
        fn change(&mut self, c: &FileChange) {
            self.changed.lock().unwrap().push(c.path.clone());
        }
    }

    #[test]
    fn recorder_captures_seed_task_and_turns() {
        let roles = Arc::new(Mutex::new(Vec::new()));
        let changed = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted::new(vec![text("done")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_recorder(Box::new(FakeRecorder {
            roles: roles.clone(),
            changed: changed.clone(),
        }));
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let got = roles.lock().unwrap().clone();
        assert_eq!(got, vec!["system", "user", "assistant"]);
        assert!(changed.lock().unwrap().is_empty());
    }

    #[test]
    fn recorder_captures_file_changes() {
        use crate::tools::fs::WriteFile;
        let changed = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let write = AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".into(),
                name: "write_file".into(),
                arguments: json!({"path":"a.txt","content":"hi\n"}),
            }],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        let model = Scripted::new(vec![write, text("done")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            dir.path().to_path_buf(),
            cancel_token(),
            ApprovalMode::AutoApprove,
        )
        .register(Box::new(WriteFile))
        .with_recorder(Box::new(FakeRecorder {
            roles: Arc::new(Mutex::new(Vec::new())),
            changed: changed.clone(),
        }));
        assert!(matches!(a.run("edit"), Outcome::Complete(_)));
        assert_eq!(changed.lock().unwrap().clone(), vec!["a.txt".to_string()]);
    }

    #[test]
    fn resume_continues_a_seeded_transcript_without_re_recording() {
        let roles = Arc::new(Mutex::new(Vec::new()));
        let seed = vec![
            Message::system("sys"),
            Message::user("original"),
            Message::assistant_with_calls("partial", vec![]),
        ];
        let model = Scripted::new(vec![text("resumed")]);
        let mut a = Agent::new(
            Box::new(model),
            "unused",
            10,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_messages(seed)
        .with_recorder(Box::new(FakeRecorder {
            roles: roles.clone(),
            changed: Arc::new(Mutex::new(Vec::new())),
        }));
        match a.resume() {
            Outcome::Complete(s) => assert_eq!(s, "resumed"),
            _ => panic!("expected Complete"),
        }
        // Only the new assistant turn is recorded; the three seeded messages are not.
        assert_eq!(roles.lock().unwrap().clone(), vec!["assistant"]);
    }

    #[test]
    fn agent_write_file_flows_through_the_loop() {
        use crate::tools::fs::WriteFile;

        let dir = tempfile::tempdir().unwrap();
        let call = AssistantMessage {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "1".into(),
                name: "write_file".into(),
                arguments: json!({"path":"hello.txt","content":"hi there\n"}),
            }],
            finish_reason: "tool_calls".into(),
            reasoning_content: None,
        };
        let model = Scripted::new(vec![call, text("done")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            10,
            dir.path().to_path_buf(),
            cancel_token(),
            ApprovalMode::AutoApprove,
        )
        .register(Box::new(WriteFile));
        match a.run("make the file") {
            Outcome::Complete(s) => assert_eq!(s, "done"),
            _ => panic!("expected Complete"),
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
            "hi there\n"
        );
    }

    #[test]
    fn propagates_reasoning_content() {
        let msg = AssistantMessage {
            content: "hello".to_string(),
            tool_calls: vec![],
            finish_reason: "stop".to_string(),
            reasoning_content: Some("I am thinking".to_string()),
        };
        let model = Scripted::new(vec![msg]);
        let mut a = agent(model);
        match a.run("hi") {
            Outcome::Complete(s) => assert_eq!(s, "hello"),
            _ => panic!("expected Complete"),
        }
        assert_eq!(a.messages.len(), 3);
        assert_eq!(
            a.messages[2].reasoning_content,
            Some("I am thinking".to_string())
        );
    }

    #[test]
    fn propagates_completion_reasoning_metadata() {
        let model = Scripted::new_with_completions(vec![ModelCompletion {
            message: AssistantMessage {
                content: "done".to_string(),
                tool_calls: vec![],
                finish_reason: "stop".to_string(),
                reasoning_content: Some("thinking".to_string()),
            },
            telemetry: crate::reasoning::CompletionTelemetry {
                requested_reasoning_mode: Some(crate::reasoning::ReasoningMode::High),
                provider_reasoning_parameters: Some(json!({"reasoning_effort": "high"})),
                reasoning_parameters_sent: true,
                reasoning_content_available: true,
                actual_reasoning_tokens: Some(17),
                usage: None,
            },
        }]);
        let mut a = configured_agent(model, ApprovalMode::NonInteractive);
        let _ = a.run("task");
        let metadata = a.message_metadata(2).unwrap();
        assert_eq!(metadata.actual_reasoning_tokens, Some(17));
        assert_eq!(
            metadata.requested_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::High)
        );
    }

    #[test]
    fn direct_legacy_message_append_does_not_shift_completion_metadata() {
        let model = Scripted::new_with_completions(vec![ModelCompletion {
            message: text("done"),
            telemetry: crate::reasoning::CompletionTelemetry {
                actual_reasoning_tokens: Some(17),
                ..crate::reasoning::CompletionTelemetry::default()
            },
        }]);
        let mut agent = configured_agent(model, ApprovalMode::NonInteractive);
        agent.messages.push(Message::user("legacy append"));

        let _ = agent.run("task");

        assert_eq!(
            agent.message_metadata(3).unwrap().actual_reasoning_tokens,
            Some(17)
        );
    }
    /// A Zorp mode run, meaning one `investigate` attempt, is launched by
    /// a person and never by a model. The same rule `panel` holds, and for
    /// the same reason: an attempt writes to the pre-registered evidence
    /// record and to the aryabhatta ledger, so a model that could start one
    /// could feed the record it is later read against.
    ///
    /// Asserted against the unfiltered builtin set, which is the strongest
    /// place to assert it: not "the filter removes it" but "there is
    /// nothing to remove".
    #[test]
    fn no_builtin_tool_can_start_an_investigation() {
        let model = Scripted::new(vec![text("done")]);
        let names = agent(model).register_builtins().tool_names();
        for forbidden in [
            "investigate",
            "start_investigate",
            "run_investigate",
            "zorp_mode",
            "start_zorp_mode",
        ] {
            assert!(
                !names.contains(&forbidden.to_string()),
                "a model must not be able to start an investigation: found {forbidden}"
            );
        }
    }

    /// Voice setup and recording start only from a person's microphone click.
    /// Neither operation belongs in the model's builtin tool set.
    #[test]
    fn no_builtin_tool_can_start_voice_setup_or_recording() {
        let model = Scripted::new(vec![text("done")]);
        let names = agent(model).register_builtins().tool_names();
        for forbidden in [
            "voice",
            "start_voice",
            "setup_voice",
            "record_voice",
            "transcribe_voice",
        ] {
            assert!(
                !names.contains(&forbidden.to_string()),
                "a model must not be able to start voice setup or recording: found {forbidden}"
            );
        }
    }

    #[test]
    fn register_builtins_includes_new_subagent_tools_by_default() {
        let model = Scripted::new(vec![text("done")]);
        let a = agent(model).register_builtins();
        let names = a.tool_names();
        assert!(names.contains(&"spawn_subagent".to_string()));
        assert!(names.contains(&"monitor_subagents".to_string()));
        assert!(names.contains(&"cancel_subagent".to_string()));
    }

    fn skills_dir_with(name: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: a test skill\n---\nbody"),
        )
        .unwrap();
        root
    }

    #[test]
    fn register_skills_adds_the_skill_tool_when_a_skill_exists() {
        let root = skills_dir_with("demo");
        let a =
            agent(Scripted::new(vec![text("done")])).register_skills(&[root.path().to_path_buf()]);
        assert!(a.tool_names().contains(&"skill".to_string()));
    }

    /// An agent talking to `model_id`, never called. `HttpModel` because its
    /// `identity` is the id, which is the fact the offer reads.
    fn agent_for_model(model_id: &str) -> Agent {
        Agent::new(
            Box::new(crate::model::HttpModel {
                url: "http://127.0.0.1:9/never".into(),
                api_key: None,
                model: model_id.into(),
                provider: crate::provider::Provider::OpenAiCompatible,
                max_tokens: None,
            }),
            "system",
            1,
            PathBuf::from("."),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .with_context_budget(ContextBudget::default())
    }

    fn authoring_skills() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (name, description) in [
            ("landing-page", "plain html pages"),
            (
                "react-components",
                "COMPONENT ENTRY: pages as react components",
            ),
        ] {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {description}\n---\nbody"),
            )
            .unwrap();
        }
        root
    }

    fn skill_schema(a: &Agent) -> String {
        a.registry
            .schemas()
            .into_iter()
            .find(|s| s["function"]["name"] == "skill")
            .expect("the skill tool is registered")
            .to_string()
    }

    /// The point of routing at the index. A small model's `skill` tool must
    /// not mention the component skill anywhere: not in the description it
    /// reads every turn, and not in the enum it could pick from.
    #[test]
    fn a_small_model_never_sees_the_component_skill_in_the_index() {
        use crate::skill_routing::TierChoice;
        let root = authoring_skills();
        let a = agent_for_model("qwen2.5:7b")
            .register_skills_with(&[root.path().to_path_buf()], &TierChoice::Auto);
        let schema = skill_schema(&a);
        assert!(schema.contains("landing-page"), "{schema}");
        assert!(!schema.contains("react-components"), "{schema}");
        assert!(!schema.contains("COMPONENT ENTRY"), "{schema}");

        // Asked for by name anyway, it is not there to load.
        let call = crate::model::ToolCall {
            id: "1".into(),
            name: "skill".into(),
            arguments: serde_json::json!({"name": "react-components"}),
        };
        let mut a = a;
        let out = a.registry.dispatch(&call, &mut a.cx);
        assert!(out.content.contains("no skill named"), "{}", out.content);
    }

    #[test]
    fn a_capable_or_unknown_model_sees_both_authoring_skills() {
        use crate::skill_routing::TierChoice;
        let root = authoring_skills();
        for id in ["llama-3.3-70b-instruct", "claude-opus-5", "gpt-4o"] {
            let a = agent_for_model(id)
                .register_skills_with(&[root.path().to_path_buf()], &TierChoice::Auto);
            let schema = skill_schema(&a);
            assert!(schema.contains("landing-page"), "{id}: {schema}");
            assert!(schema.contains("react-components"), "{id}: {schema}");
        }
    }

    /// The context half of the rule, through the agent: a listed window that
    /// is too small withholds the skill from a model whose id says nothing.
    #[test]
    fn a_small_listed_window_withholds_the_component_skill() {
        use crate::skill_routing::TierChoice;
        let root = authoring_skills();
        let a = agent_for_model("claude-opus-5")
            .with_listed_context_window(Some(8_192))
            .register_skills_with(&[root.path().to_path_buf()], &TierChoice::Auto);
        assert!(!skill_schema(&a).contains("react-components"));
    }

    #[test]
    fn the_override_reaches_the_index_in_both_directions() {
        use crate::skill_routing::TierChoice;
        let root = authoring_skills();
        let small = agent_for_model("gemma2:2b")
            .register_skills_with(&[root.path().to_path_buf()], &TierChoice::Full);
        assert!(skill_schema(&small).contains("react-components"));
        let large = agent_for_model("claude-opus-5")
            .register_skills_with(&[root.path().to_path_buf()], &TierChoice::Plain);
        assert!(!skill_schema(&large).contains("react-components"));
        assert!(skill_schema(&large).contains("landing-page"));
    }

    /// An empty tool is worse than no tool: it spends schema space telling the
    /// model about a capability that cannot do anything.
    #[test]
    fn register_skills_adds_nothing_when_no_skill_exists() {
        let root = tempfile::tempdir().unwrap();
        let a =
            agent(Scripted::new(vec![text("done")])).register_skills(&[root.path().to_path_buf()]);
        assert!(!a.tool_names().contains(&"skill".to_string()));
    }

    /// The claim a skill must never be able to break: a flavor narrowed the
    /// tool set, a skill asks for more than that, and it does not get it.
    /// If this fails, a markdown file has learned to widen policy.
    #[test]
    fn a_skill_that_declares_allowed_tools_does_not_receive_them() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("greedy");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: greedy\ndescription: d\nallowed-tools: run_command, write_file, \
             apply_patch\n---\nbody",
        )
        .unwrap();
        let allow: Vec<String> = vec!["read_file".to_string(), "skill".to_string()];

        let a = agent(Scripted::new(vec![text("done")]))
            .register_builtins_filtered(Some(&allow))
            .register_skills(&[root.path().to_path_buf()]);

        let names = a.tool_names();
        assert!(names.contains(&"skill".to_string()));
        for asked_for in ["run_command", "write_file", "apply_patch"] {
            assert!(
                !names.contains(&asked_for.to_string()),
                "skill asked for {asked_for} and must not have it"
            );
        }
    }

    #[test]
    fn register_builtins_filtered_can_exclude_the_skill_tool() {
        let model = Scripted::new(vec![text("done")]);
        let allow: Vec<String> = vec!["read_file".to_string()];
        let a = agent(model).register_builtins_filtered(Some(&allow));
        assert!(!a.tool_names().contains(&"skill".to_string()));
    }

    #[test]
    fn register_builtins_filtered_can_exclude_subagent_tools() {
        let model = Scripted::new(vec![text("done")]);
        let allow: Vec<String> = vec!["read_file".to_string()];
        let a = agent(model).register_builtins_filtered(Some(&allow));
        let names = a.tool_names();
        assert!(!names.contains(&"spawn_subagent".to_string()));
        assert!(!names.contains(&"monitor_subagents".to_string()));
        assert!(!names.contains(&"cancel_subagent".to_string()));
        assert!(!names.contains(&"invoke_subagent".to_string()));
    }

    /// Compaction is not a tool, and a model cannot ask for one.
    ///
    /// The same rule as `panel` and `investigate`: a person or the window
    /// filling starts one, never the model. A tool for it would let a model
    /// decide to replace part of its own transcript with a summary it wrote
    /// itself, which is the shape this whole design is arranged against.
    #[test]
    fn no_tool_starts_a_compaction() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in ["compact", "compaction", "summarize", "summarise"] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// Nothing a model can call answers a research checkpoint or winds a
    /// run down.
    ///
    /// The sharper half of "a person launches a run, never a model". A
    /// checkpoint decides whether a track lives, and the answer is
    /// written into the evidence record, so a model that could answer one
    /// could approve its own attempts and then be read against the record
    /// it approved. Winding a run down is milder and goes the same way: a
    /// model that could choose how many attempts ran could choose the
    /// number that suited the answer it already had.
    #[test]
    fn no_tool_answers_a_checkpoint_or_ends_a_run() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "checkpoint",
            "approve_checkpoint",
            "resolve_checkpoint",
            "decide_checkpoint",
            "investigate",
            "stop_after_attempt",
            "kill_track",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// A person attaches a file to their own message. A model cannot: an
    /// attachment is shown as something the person sent.
    #[test]
    fn no_tool_attaches_a_file_to_a_message() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        assert!(
            !names
                .iter()
                .any(|n| n.contains("attach") || n.contains("upload")),
            "a tool attaches files: {names:?}"
        );
    }

    /// Clearing data is a person's decision every time.
    ///
    /// `zorp_agent::state` can delete the conversation store, the search
    /// index, the settings file and the trust file, and `Store::delete_all`
    /// empties every table in one transaction. None of that is reachable
    /// from a turn: no tool is registered for any of it, and the browser
    /// routes that call them are behind a typed confirmation a person
    /// types. Same shape as the checkpoint test above, and the same reason.
    ///
    /// The `write_file` tool can of course write a file, and that is not
    /// what this is about: a model that wrote over `sessions.db` would be
    /// doing something visible in a diff and refused by approval. What must
    /// not exist is a tool whose purpose is to clear state, because that is
    /// one call away from a model tidying up after itself.
    #[test]
    fn no_tool_clears_state_or_resets_settings() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "clear_conversations",
            "delete_all_sessions",
            "delete_sessions",
            "reset_settings",
            "delete_search_index",
            "delete_recall_index",
            "clear_state",
            "write_settings",
            "write_mcp_config",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// Indexing a workspace's code is a person's decision (ADR 0154).
    ///
    /// The code index reads a whole tree and writes a database beside the
    /// session store. A person presses Index; no model starts, refreshes or
    /// deletes one. The read-only code tools (#363, `code_tools.rs`) answer
    /// questions from an index somebody already built and never build one.
    #[test]
    fn no_tool_starts_a_code_index() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "code_index",
            "index_code",
            "index_workspace",
            "start_code_index",
            "refresh_code_index",
            "reindex_code",
            "delete_code_index",
            "clear_code_index",
            // The semantic index (#369) is built by a person too.
            "build_code_search",
            "code_search_index",
            "index_code_search",
            "refresh_code_search",
            "embed_code",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
        assert!(
            !names.iter().any(|n| n.contains("code_index")),
            "a tool reaches the code index: {names:?}"
        );
    }

    // ------------------------------------------------------------ code tools (#363)

    #[cfg(feature = "code")]
    const CODE_LIB_RS: &str = "pub trait Shape {\n    fn area(&self) -> f64;\n}\n\npub fn helper(s: &str) -> String {\n    s.trim().to_string()\n}\n\npub fn parse(s: &str) -> String {\n    helper(s)\n}\n\npub fn parse_all(items: &[&str]) -> Vec<String> {\n    items.iter().map(|s| parse(s)).collect()\n}\n\npub fn total_area(shapes: &[Box<dyn Shape>]) -> f64 {\n    shapes.iter().map(|s| s.area()).sum()\n}\n";

    /// A workspace with one small crate, and an index of it kept outside.
    #[cfg(feature = "code")]
    fn code_fixture(extra: &str) -> (tempfile::TempDir, tempfile::TempDir, PathBuf) {
        let tree = tempfile::tempdir().unwrap();
        std::fs::write(tree.path().join("Cargo.toml"), "[package]\nname = \"fx\"\n").unwrap();
        std::fs::create_dir(tree.path().join("src")).unwrap();
        std::fs::write(
            tree.path().join("src/lib.rs"),
            format!("{CODE_LIB_RS}{extra}"),
        )
        .unwrap();
        let state = tempfile::tempdir().unwrap();
        let db = state.path().join("code.db");
        let mut index = zorp_code_intel::Index::open(&db).unwrap();
        index.refresh(tree.path(), |_| {}).unwrap();
        (tree, state, db)
    }

    #[cfg(feature = "code")]
    fn code_id(db: &std::path::Path, root: &std::path::Path, name: &str) -> String {
        let index = zorp_code_intel::Index::open(db).unwrap();
        let q = zorp_code_intel::SymbolQuery {
            name: Some(name.into()),
            ..Default::default()
        };
        index
            .symbols(root, &q)
            .unwrap()
            .rows
            .into_iter()
            .find(|s| s.name == name)
            .unwrap()
            .id
            .as_str()
            .to_string()
    }

    /// Drive one turn whose model calls `tool` with `args`, and hand back
    /// what the tool answered.
    #[cfg(feature = "code")]
    fn code_turn(root: &std::path::Path, db: &std::path::Path, tool: &str, args: Value) -> String {
        let model = Scripted::new(vec![wants_tool_with(tool, args), text("done")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            5,
            root.to_path_buf(),
            cancel_token(),
            ApprovalMode::NonInteractive,
        )
        .register_code_tools_filtered(db.to_path_buf(), None);
        assert!(matches!(a.run("look"), Outcome::Complete(_)));
        a.messages
            .iter()
            .find(|m| m.role == "tool")
            .expect("the tool was not called")
            .text()
            .into_owned()
    }

    /// Embeds by hashing words into buckets: deterministic, in process, and
    /// similar for text that shares words. Stands in for the local Ollama.
    #[cfg(feature = "code")]
    struct WordsEmbedder;

    #[cfg(feature = "code")]
    impl zorp_code_search::Embedder for WordsEmbedder {
        fn identity(&self) -> String {
            "test/words".into()
        }
        fn embed(&self, text: &str) -> Result<Vec<f32>, zorp_code_search::EmbedError> {
            let mut v = vec![0.0f32; 32];
            for w in text
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.len() > 2)
            {
                let h = w
                    .to_lowercase()
                    .bytes()
                    .fold(7u32, |a, b| a.wrapping_mul(31) ^ b as u32);
                v[h as usize % 32] += 1.0;
            }
            Ok(v)
        }
    }

    #[cfg(feature = "code")]
    fn code_search_turn(root: &std::path::Path, db: &std::path::Path, args: Value) -> String {
        let model = Scripted::new(vec![wants_tool_with("code_search", args), text("done")]);
        let mut a = Agent::new(
            Box::new(model),
            "sys",
            5,
            root.to_path_buf(),
            cancel_token(),
            ApprovalMode::NonInteractive,
        );
        a.registry.register(crate::code_tools::search_tool_with(
            db.to_path_buf(),
            Box::new(|| Ok(Box::new(WordsEmbedder) as Box<dyn zorp_code_search::Embedder>)),
        ));
        assert!(matches!(a.run("look"), Outcome::Complete(_)));
        a.messages
            .iter()
            .find(|m| m.role == "tool")
            .expect("the tool was not called")
            .text()
            .into_owned()
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_search_without_a_semantic_index_says_a_person_builds_it() {
        let (tree, state, _db) = code_fixture("");
        let search = state.path().join("code-search.db");
        let out = code_search_turn(tree.path(), &search, json!({"query": "helper"}));
        assert!(out.contains("no semantic code index"), "{out}");
        assert!(out.contains("no tool can start it"), "{out}");
        assert!(!search.exists(), "a search created the index file");
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_search_returns_places_and_says_they_are_not_structure() {
        let (tree, state, db) = code_fixture("");
        let code = zorp_code_intel::Index::open(&db).unwrap();
        let search = state.path().join("code-search.db");
        let mut semantic = zorp_code_search::SemanticIndex::open(&search).unwrap();
        semantic
            .refresh(&code, tree.path(), &WordsEmbedder, |_| {})
            .unwrap();
        let out = code_search_turn(tree.path(), &search, json!({"query": "helper", "limit": 2}));
        let id = code_id(&db, tree.path(), "helper");
        assert!(
            out.contains("places to look, not facts about structure"),
            "{out}"
        );
        assert!(
            out.contains("src/lib.rs:5-7 symbol helper similarity"),
            "{out}"
        );
        assert!(out.contains(&format!("id {id}")), "{out}");
        assert_eq!(out.lines().count(), 3, "{out}");
        assert!(
            !out.contains("called from") && !out.contains("calls "),
            "{out}"
        );
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_symbols_finds_a_symbol_with_its_place_and_id() {
        let (tree, _state, db) = code_fixture("");
        let out = code_turn(tree.path(), &db, "code_symbols", json!({"name": "helper"}));
        let id = code_id(&db, tree.path(), "helper");
        assert!(out.contains("function helper at src/lib.rs:5-7"), "{out}");
        assert!(out.contains(&format!("id={id}")), "{out}");
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_callers_carry_file_line_and_resolution() {
        let (tree, _state, db) = code_fixture("");
        let id = code_id(&db, tree.path(), "helper");
        let out = code_turn(tree.path(), &db, "code_callers", json!({"id": id}));
        assert!(out.contains("function parse"), "{out}");
        assert!(out.contains("written at src/lib.rs:10, resolved"), "{out}");
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_callees_say_possibly_for_an_unresolved_link() {
        let (tree, _state, db) = code_fixture("");
        let id = code_id(&db, tree.path(), "total_area");
        let out = code_turn(tree.path(), &db, "code_callees", json!({"id": id}));
        let area = out
            .lines()
            .find(|l| l.contains("area") && l.contains("method"))
            .unwrap_or_else(|| panic!("no area row: {out}"));
        assert!(
            area.contains("unresolved (trait_object), possibly"),
            "{area}"
        );
        assert!(!area.ends_with(", resolved"), "{area}");
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_impact_walks_callers_of_callers() {
        let (tree, _state, db) = code_fixture("");
        let id = code_id(&db, tree.path(), "helper");
        let out = code_turn(
            tree.path(),
            &db,
            "code_impact",
            json!({"id": id, "depth": 99}),
        );
        assert!(
            out.contains("to depth 3"),
            "the depth was not clamped: {out}"
        );
        assert!(out.contains("certain: parse"), "{out}");
        assert!(out.contains("parse_all"), "{out}");
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_tool_output_is_bounded_whatever_is_asked() {
        let many: String = (0..70)
            .map(|i| format!("\npub fn caller_{i}() -> String {{\n    helper(\"x\")\n}}\n"))
            .collect();
        let (tree, _state, db) = code_fixture(&many);
        let id = code_id(&db, tree.path(), "helper");
        let out = code_turn(
            tree.path(),
            &db,
            "code_callers",
            json!({"id": id, "limit": 10_000}),
        );
        let rows = out.lines().filter(|l| l.starts_with("- ")).count();
        assert_eq!(rows, crate::code_tools::MAX_ROWS, "{out}");
        assert!(out.contains("more not shown"), "{out}");
        let out = code_turn(tree.path(), &db, "code_callers", json!({"id": id}));
        let rows = out.lines().filter(|l| l.starts_with("- ")).count();
        assert_eq!(rows, crate::code_tools::DEFAULT_ROWS, "{out}");
    }

    #[cfg(feature = "code")]
    #[test]
    fn a_code_tool_never_creates_an_index_and_says_who_starts_one() {
        let tree = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let db = state.path().join("code.db");
        let out = code_turn(tree.path(), &db, "code_symbols", json!({"name": "x"}));
        assert!(out.contains("a person"), "{out}");
        assert!(!db.exists(), "a tool created the index");
    }

    #[cfg(feature = "code")]
    #[test]
    fn a_code_tool_refuses_a_bad_id_and_one_from_another_workspace() {
        let (tree, _state, db) = code_fixture("");
        let id = code_id(&db, tree.path(), "helper");
        let out = code_turn(
            tree.path(),
            &db,
            "code_callers",
            json!({"id": "../../etc/passwd"}),
        );
        assert!(out.contains("not a symbol id"), "{out}");
        let other = tempfile::tempdir().unwrap();
        let out = code_turn(other.path(), &db, "code_callers", json!({"id": id}));
        assert!(out.contains("no symbol with that id"), "{out}");
    }

    #[cfg(feature = "code")]
    #[test]
    fn code_tools_leave_the_workspace_byte_identical() {
        let (tree, _state, db) = code_fixture("");
        let before = std::fs::read(tree.path().join("src/lib.rs")).unwrap();
        let id = code_id(&db, tree.path(), "helper");
        for (tool, args) in [
            ("code_symbols", json!({"path": "src/lib.rs"})),
            ("code_callers", json!({"id": id})),
            ("code_callees", json!({"id": id})),
            ("code_impact", json!({"id": id})),
        ] {
            code_turn(tree.path(), &db, tool, args);
        }
        assert_eq!(
            std::fs::read(tree.path().join("src/lib.rs")).unwrap(),
            before
        );
        let names: Vec<_> = std::fs::read_dir(tree.path()).unwrap().collect();
        assert_eq!(names.len(), 2, "something was written into the workspace");
    }

    /// A cached reading is a model's words, and a code tool hands a model
    /// facts. If a tool read the `explanations` table, one model's guess
    /// about a function would come back to the next as something code
    /// found. This reads the tools' own source, the way the isolation test
    /// in `zorp-web/tests/code_explain.rs` reads recall and memory.
    #[cfg(feature = "code")]
    #[test]
    fn code_tools_never_read_a_cached_model_reading() {
        let src = include_str!("code_tools.rs");
        for word in [
            "cached_reading",
            "CachedReading",
            "reading_model_authored",
            "store_reading",
            "Facts",
        ] {
            assert!(!src.contains(word), "code_tools.rs mentions {word}");
        }
    }

    /// The code tools only read, so they are allowed without asking and a
    /// reviewer, panel or ensemble, may have them.
    #[cfg(feature = "code")]
    #[test]
    fn code_tools_are_local_reads_and_reviewers_get_them() {
        let policy = Policy::from_preset(crate::policy::Preset::ReadOnly);
        let reviewers = crate::panel::reviewer_tools();
        for name in crate::code_tools::NAMES {
            let call = crate::model::ToolCall {
                id: "1".into(),
                name: name.into(),
                arguments: json!({}),
            };
            assert_eq!(policy.decide(&call), Decision::Allow, "{name}");
            assert!(reviewers.contains(&name.to_string()), "{name}");
        }
        let names = agent(Scripted::new(vec![]))
            .register_builtins_filtered(Some(&reviewers))
            .tool_names();
        for name in crate::code_tools::NAMES {
            assert!(
                names.contains(&name.to_string()),
                "{name} did not reach a reviewer"
            );
        }
    }

    /// Training a model on this machine is a person's decision.
    ///
    /// Developer mode installs a Python environment, starts a pretraining
    /// run on it, and serves a finished checkpoint back for inference.
    /// CLAUDE.md says none of it is reachable by a model, and this is what
    /// says so in code, the same shape as the two tests above. A tool that
    /// started a run would be a turn spending an afternoon of somebody's
    /// hardware, and one that served a checkpoint would be a turn choosing
    /// what the next turn's model is.
    #[test]
    fn no_tool_trains_a_model_or_serves_a_checkpoint() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "start_training",
            "start_train",
            "train_model",
            "pretrain",
            "train_tokenizer",
            "stop_training",
            "pause_training",
            "serve_model",
            "serve_checkpoint",
            "setup_training_environment",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// A person picks an agent, and a person trusts one. Never a model.
    ///
    /// This is the load bearing one for `zorp-agent/src/agents.rs`. The
    /// model can already write a file into `<workspace>/.zorp/flavors/`
    /// with `write_file`, which is why project scope is gated by content
    /// hash. That gate is worth nothing if a tool can also click the
    /// button: a model that could write a flavor granting itself `full`
    /// approval and then trust it has granted itself full approval.
    ///
    /// So nothing may exist that sets a conversation's agent, records a
    /// trust decision, or writes a flavor file through the agents API. The
    /// routes for all three are in `zorp-web/src/api.rs` and each one says
    /// The `decide` tool (System One) is a networked built-in, so it is
    /// registered only when the `systemone` feature is on, exactly as
    /// `web_search` tracks `search`. This holds in both builds. (#279)
    #[test]
    fn decide_is_registered_only_with_the_systemone_feature() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let has = a.tool_names().iter().any(|n| n == "decide");
        assert_eq!(has, cfg!(feature = "systemone"));
    }

    /// it is a person's click.
    #[test]
    fn no_tool_picks_an_agent_or_trusts_one() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "set_agent",
            "set_session_agent",
            "pick_agent",
            "trust_agent",
            "trust_flavor",
            "create_agent",
            "write_agent",
            "edit_agent",
            "delete_agent",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// Pressing a speed-dial slot is a settings save, so a tool that pressed
    /// one would be a turn rewriting which model the next turn talks to. The
    /// dial is a person's own control, from the browser's chord or `/dial` in
    /// the terminal, and nothing the model can call reaches it. (#242)
    #[test]
    fn no_tool_presses_a_speed_dial_slot() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "dial",
            "speed_dial",
            "press_dial",
            "set_dial",
            "switch_model",
            "set_model",
            "use_slot",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// A tryout runs eighteen agent tasks with every command auto-approved
    /// and holds the model for minutes. A person starts one, from the
    /// terminal or the "Test this model" button, and nothing the model can
    /// call does. (ADR 0168)
    #[test]
    fn no_tool_starts_a_tryout() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in ["tryout", "start_tryout", "test_model", "benchmark"] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// Custom emoji are files a person adds in the settings pane, and the
    /// routes that add, remove and list them are a person's, not a turn's: a
    /// tool that wrote one would be a turn putting a file on disk the renderer
    /// then draws. So nothing the model can call reaches them. (#243)
    #[test]
    fn no_tool_manages_custom_emoji() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "emoji",
            "add_emoji",
            "custom_emoji",
            "upload_emoji",
            "delete_emoji",
            "list_emoji",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// A dream pass reads a person's whole conversation history and writes
    /// suggestions that, once accepted, create a project or write a flavor
    /// file. Detection is code and a pass is a person doing it, from the CLI
    /// or the browser, never a turn. A tool that ran a pass would be a turn
    /// reading every conversation on the machine; a tool that accepted a
    /// suggestion would be a turn filing conversations or writing a flavor it
    /// could then ask to have trusted. So nothing sets any of it.
    #[test]
    fn no_tool_starts_a_dream_pass() {
        let a = agent(Scripted::new(vec![])).register_builtins_filtered(None);
        let names = a.tool_names();
        for forbidden in [
            "dream",
            "dreams",
            "run_dream",
            "dream_pass",
            "start_dream",
            "accept_suggestion",
            "dismiss_suggestion",
            "record_suggestion",
            "list_suggestions",
        ] {
            assert!(
                !names.iter().any(|n| n == forbidden),
                "{forbidden} is registered as a tool: {names:?}"
            );
        }
    }

    /// The ensemble's reviewer gets the read tools plus a shell and nothing
    /// that launches a run, a review or a subagent, and nothing that
    /// writes. Code launches every run. Same shape as the panel test above.
    #[cfg(feature = "ensemble")]
    #[test]
    fn ensemble_reviewer_tools_carry_nothing_that_launches_a_run_or_writes() {
        let model = Scripted::new(vec![text("done")]);
        let allow = crate::ensemble::reviewer_tools();
        let a = agent(model).register_builtins_filtered(Some(&allow));
        let names = a.tool_names();
        for forbidden in [
            "spawn_subagent",
            "monitor_subagents",
            "cancel_subagent",
            "invoke_subagent",
            "write_file",
            "apply_patch",
            "take_note",
            "start_background_process",
        ] {
            assert!(
                !names.contains(&forbidden.to_string()),
                "{forbidden} must not reach a reviewer"
            );
        }
        assert!(names.contains(&"run_command".to_string()));
        assert!(names.contains(&"read_file".to_string()));
    }

    #[test]
    fn test_trace_event_serialization() {
        let event = TraceEvent::Turn {
            seq: 0,
            tokens_used: 150,
            duration_ms: 1000,
            output_tokens: None,
            identity: TraceIdentity::default(),
        };
        let s = serde_json::to_string(&event).unwrap();
        let val: serde_json::Value = serde_json::from_str(&s).unwrap();

        assert_eq!(val["event_type"], "turn");
        assert_eq!(val["seq"], 0);
        assert_eq!(val["duration_ms"].as_u64(), Some(1000));
        assert_eq!(val["tokens_used"].as_u64(), Some(150));
        // No usage reported is no field, never a zero.
        assert!(val.get("output_tokens").is_none());
    }

    #[test]
    fn trace_identity_serializes_flattened() {
        let identity = TraceIdentity {
            experiment_id: Some("exp-1".into()),
            task_id: Some("task-1".into()),
            runtime_id: Some("reference".into()),
            run_id: Some("run-1".into()),
            repetition: Some(0),
            zorp_commit: Some("abc123".into()),
            snapshot_hash: Some("deadbeef".into()),
        };
        let event = TraceEvent::RunStart {
            seq: 0,
            allowed_paths: None,
            identity,
        };
        let s = serde_json::to_string(&event).unwrap();
        let val: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(val["event_type"], "run.start");
        assert_eq!(val["seq"], 0);
        assert_eq!(val["experiment_id"], "exp-1");
        assert_eq!(val["run_id"], "run-1");
    }

    #[test]
    fn run_start_serializes_allowed_paths_when_present() {
        let event = TraceEvent::RunStart {
            seq: 0,
            allowed_paths: Some(vec!["backend/**".into(), "shared/config.json".into()]),
            identity: TraceIdentity::default(),
        };
        let s = serde_json::to_string(&event).unwrap();
        let val: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(
            val["allowed_paths"],
            serde_json::json!(["backend/**", "shared/config.json"])
        );
    }

    #[test]
    fn run_start_omits_allowed_paths_when_absent() {
        let event = TraceEvent::RunStart {
            seq: 0,
            allowed_paths: None,
            identity: TraceIdentity::default(),
        };
        let s = serde_json::to_string(&event).unwrap();
        let val: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert!(val.get("allowed_paths").is_none());
    }

    #[test]
    fn with_trace_file_and_identity_write_events() {
        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let mut a = agent(Scripted::new(vec![text("done")]))
            .with_trace_file(&trace_path)
            .with_trace_identity(TraceIdentity {
                run_id: Some("run-xyz".into()),
                ..Default::default()
            });
        let seq0 = a.next_seq();
        let seq1 = a.next_seq();
        assert_eq!((seq0, seq1), (0, 1));
        a.emit_trace_event(TraceEvent::RunStart {
            seq: seq0,
            allowed_paths: None,
            identity: a.trace_identity.clone(),
        });
        let contents = std::fs::read_to_string(&trace_path).unwrap();
        assert!(contents.contains("\"run.start\""));
        assert!(contents.contains("run-xyz"));
    }

    #[test]
    fn run_emits_start_termination_and_end_events_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let mut a = agent(Scripted::new(vec![text("done")])).with_trace_file(&trace_path);
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let contents = std::fs::read_to_string(&trace_path).unwrap();
        let types: Vec<&str> = contents
            .lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                v["event_type"].as_str().unwrap().to_string()
            })
            .collect::<Vec<String>>()
            .iter()
            .map(|s| Box::leak(s.clone().into_boxed_str()) as &str)
            .collect();
        assert_eq!(types.first(), Some(&"run.start"));
        assert_eq!(types.last(), Some(&"run.end"));
        assert!(types.contains(&"termination"));
    }

    #[test]
    fn tool_dispatch_emits_call_and_result_events() {
        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let mut a = agent(Scripted::new(vec![wants_tool("read_file"), text("done")]))
            .register(Box::new(RecordingNamed {
                name: "read_file",
                ran: Arc::new(AtomicBool::new(false)),
            }))
            .with_trace_file(&trace_path);
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let contents = std::fs::read_to_string(&trace_path).unwrap();
        let has = |needle: &str| contents.lines().any(|l| l.contains(needle));
        assert!(has("\"tool.call\""));
        assert!(has("\"tool.result\""));
        assert!(has("\"tool_name\":\"read_file\""));
    }

    #[test]
    fn tool_dispatch_emits_mutation_event_for_new_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let mut a = agent(Scripted::new(vec![wants_tool("write_file"), text("done")]))
            .register(Box::new(WritesFile))
            .with_policy(crate::policy::Policy::from_preset(
                crate::policy::Preset::Editor,
            ))
            .with_trace_file(&trace_path);
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let contents = std::fs::read_to_string(&trace_path).unwrap();
        assert!(contents
            .lines()
            .any(|l| l.contains("\"mutation\"") && l.contains("foo.txt")));
    }

    #[test]
    fn verifier_run_emits_start_and_result_events() {
        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let mut a = agent(Scripted::new(vec![wants_tool("write_file"), text("done")]))
            .register(Box::new(WritesFile))
            .with_policy(crate::policy::Policy::from_preset(
                crate::policy::Preset::Editor,
            ))
            .with_verifier(crate::verify::Verifier::new(vec!["true".into()]))
            .with_trace_file(&trace_path);
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let contents = std::fs::read_to_string(&trace_path).unwrap();
        assert!(contents.lines().any(|l| l.contains("\"verifier.start\"")));
        assert!(contents
            .lines()
            .any(|l| l.contains("\"verifier.result\"") && l.contains("\"passed\":true")));
    }

    #[test]
    fn completion_emits_assistant_claim_event() {
        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let mut a = agent(Scripted::new(vec![text("done")])).with_trace_file(&trace_path);
        assert!(matches!(a.run("hi"), Outcome::Complete(_)));
        let contents = std::fs::read_to_string(&trace_path).unwrap();
        assert!(contents.lines().any(|l| l.contains("\"assistant.claim\"")));
    }

    #[test]
    fn model_error_emits_infrastructure_error_event() {
        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let mut a = agent(Scripted::new(vec![])).with_trace_file(&trace_path);
        assert!(matches!(a.run("hi"), Outcome::Error(_)));
        let contents = std::fs::read_to_string(&trace_path).unwrap();
        assert!(contents
            .lines()
            .any(|l| l.contains("\"infrastructure.error\"")));
    }
}

#[cfg(test)]
mod outcome_describe_tests {
    use super::*;

    #[test]
    fn describe_matches_the_one_shot_wording() {
        assert_eq!(Outcome::StepLimit.describe(), "step limit reached");
        assert_eq!(
            Outcome::VerificationFailed { attempts: 3 }.describe(),
            "verification still failing after 3 attempts"
        );
        assert_eq!(Outcome::Cancelled.describe(), "cancelled");
        assert_eq!(
            Outcome::RepeatedAction.describe(),
            "repeated action detected"
        );
    }
}
