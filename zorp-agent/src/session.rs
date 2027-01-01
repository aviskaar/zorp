use crate::model::{ContentPart, Message, MessageMetadata, MessageRecord, ToolCall};
use crate::tools::FileChange;
use crate::BoxErr;
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MIGRATION_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    task TEXT NOT NULL,
    repo TEXT NOT NULL,
    model TEXT NOT NULL,
    status TEXT NOT NULL,
    session_reasoning_mode TEXT,
    display_title TEXT,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    tool_calls TEXT,
    tool_call_id TEXT,
    reasoning_content TEXT,
    requested_reasoning_mode TEXT,
    provider_reasoning_parameters TEXT,
    reasoning_parameters_sent INTEGER,
    reasoning_content_available INTEGER,
    actual_reasoning_tokens INTEGER
);
CREATE TABLE IF NOT EXISTS file_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    path TEXT NOT NULL,
    before TEXT,
    after TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS message_images (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    message_seq INTEGER NOT NULL,
    part_index INTEGER NOT NULL,
    mime_type TEXT NOT NULL,
    data BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS message_attachments (
    session_id TEXT NOT NULL,
    message_seq INTEGER NOT NULL,
    part_index INTEGER NOT NULL,
    path TEXT NOT NULL,
    PRIMARY KEY (session_id, message_seq, part_index)
);
CREATE TABLE IF NOT EXISTS compactions (
    session_id TEXT NOT NULL,
    id INTEGER NOT NULL,
    boundary_seq INTEGER NOT NULL,
    summary TEXT NOT NULL,
    focus TEXT,
    model TEXT NOT NULL,
    tokens_before INTEGER NOT NULL,
    tokens_after INTEGER NOT NULL,
    manual INTEGER NOT NULL,
    created INTEGER NOT NULL,
    PRIMARY KEY (session_id, id)
);
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS suggestions (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    evidence_ids TEXT NOT NULL,
    wording TEXT NOT NULL,
    state TEXT NOT NULL,
    created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rl_work_log (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    model TEXT NOT NULL,
    prompt TEXT NOT NULL,
    answer TEXT NOT NULL,
    tool_calls TEXT,
    feedback TEXT,
    edited_answer TEXT,
    created INTEGER NOT NULL
);";

// No per-session index for `compactions`: its primary key already leads
// with `session_id`, so every lookup in this file is a prefix scan of the
// index SQLite builds for the key.

/// Per-session lookup indexes. Applied with IF NOT EXISTS on every open so
/// databases created before these indexes existed pick them up too.
const INDEXES: &str = "\
CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, seq);
CREATE INDEX IF NOT EXISTS idx_file_changes_session ON file_changes(session_id, seq);
CREATE INDEX IF NOT EXISTS idx_message_images_session ON message_images(session_id, message_seq);
CREATE INDEX IF NOT EXISTS idx_suggestions_state ON suggestions(state, created);
CREATE INDEX IF NOT EXISTS idx_rl_work_log_session ON rl_work_log(session_id, created);";

/// The three states a Dreaming-mode suggestion can be in. A suggestion is a
/// proposal: `New` until a person acts, then `Accepted` (the real object was
/// created) or `Dismissed` (recorded so it is not raised again).
pub const SUGGESTION_STATES: [&str; 3] = ["new", "accepted", "dismissed"];

/// A suggestion to record: a kind, the ids of the conversations it is drawn
/// from (references, never copied text), and the model-authored wording.
#[derive(Clone, Debug)]
pub struct SuggestionDraft {
    pub id: String,
    pub kind: String,
    pub evidence_ids: Vec<String>,
    pub wording: String,
}

/// A stored Dreaming-mode suggestion.
///
/// **This row is never evidence.** `wording` is model-authored text, and
/// nothing that feeds a model reads this table: not `recall::index_one`
/// (reads `messages`/`task`), not the memory block, not titling, not
/// branching. It is kept apart the way `sessions.display_title` is from
/// `task` (ADR 0069). `evidence_ids` are references to the conversations the
/// suggestion came from, so the person can read the real messages; the
/// suggestion text itself is a proposal, shown and then accepted or
/// dismissed, and acted on through the same code paths a person uses.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SuggestionRow {
    pub id: String,
    pub kind: String,
    pub evidence_ids: Vec<String>,
    pub wording: String,
    pub state: String,
    pub created: i64,
}

/// One tool call an RL Studio turn made, with the status derived in code
/// from the result, never from the model's description of it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkLogToolCall {
    pub name: String,
    /// `ok`, `error`, or `cancelled`, derived from the stored result.
    pub status: String,
}

/// A work-log entry to record: a prompt and the verbatim answer that the
/// person may later give feedback on. The feedback starts empty; a model
/// never fills it.
#[derive(Clone, Debug)]
pub struct WorkLogEntry {
    pub id: String,
    pub session_id: String,
    pub model: String,
    pub prompt: String,
    pub answer: String,
    pub tool_calls: Vec<WorkLogToolCall>,
}

/// A stored work-log entry, with whatever feedback a person has added.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WorkLogRow {
    pub id: String,
    pub session_id: String,
    pub model: String,
    pub prompt: String,
    pub answer: String,
    pub tool_calls: Vec<WorkLogToolCall>,
    /// `None`, `Some("up")` or `Some("down")`: the person's thumbs.
    pub feedback: Option<String>,
    /// The person's edited "better answer", when they wrote one.
    pub edited_answer: Option<String>,
    pub created: i64,
}

/// The counts the RL Studio page shows, all derived in code from the rows.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkLogCounts {
    pub total: usize,
    pub thumbs_up: usize,
    pub thumbs_down: usize,
    pub edited: usize,
}

/// A stored session's header row.
#[derive(Clone)]
pub struct SessionRow {
    pub id: String,
    /// The first thing the user asked for, stored verbatim.
    ///
    /// **This column holds text a person typed and nothing else.** It is
    /// read by things that must never be handed a sentence a model wrote:
    /// `zorp-web`'s recall feed puts it in the search index as a
    /// conversation's title, and the memory block quotes that title into a
    /// later turn's transcript and tells the model to cite it. A generated
    /// summary written here would be the agent's own guess coming back to
    /// it as evidence. Display titles go in `display_title` for exactly
    /// that reason.
    pub task: String,
    pub repo: String,
    pub model: String,
    pub status: String,
    /// A short title for this session, for display only, or `None` when
    /// nothing has written one.
    ///
    /// Separate from `task` because it may hold model-authored text. Read
    /// it to label a conversation on a screen; never to build an index,
    /// seed a prompt, or feed anything a model will later read back.
    pub display_title: Option<String>,
    /// When this conversation was last written to, in epoch milliseconds.
    ///
    /// The column has always been here and nothing read it out. It is the
    /// only "when" the store has: messages carry a sequence number and no
    /// clock, so this is the finest grain anything downstream can honestly
    /// put a date on.
    pub updated: i64,
    /// The project this conversation is filed under, or `None`.
    ///
    /// A label and nothing more. Nothing about the conversation changes
    /// when it gets one: the messages, the `task`, the title, the branch
    /// and delete behaviour are all as they were. It travels into the
    /// recall index so a search or a memory recall can be scoped to one
    /// project, and it is a person's word, never a model's.
    pub project_id: Option<String>,
    /// The agent this conversation runs under, or `None` for the default.
    pub agent: Option<String>,
}

/// The longest project name the store takes.
///
/// Here rather than beside either caller, because both surfaces enforce it
/// and a limit that is written down twice is a limit that disagrees with
/// itself the day one of them moves. A sidebar heading, not a description.
pub const MAX_PROJECT_NAME: usize = 80;

/// A stored project's row. A name a person typed, and when they typed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub id: String,
    /// Typed by a person. No model writes this, reads it to decide
    /// anything, or is asked to pick one.
    pub name: String,
    /// Epoch milliseconds.
    pub created: i64,
}

/// What `Store::set_session_project` did, when it did not fail.
///
/// Three outcomes rather than a bool because the caller answers a different
/// status for each: a move that happened, a session that is not there, and
/// a project that is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetProject {
    Done,
    NoSuchSession,
    NoSuchProject,
}

/// What happened to a request to set a conversation's agent.
///
/// `Locked` is the interesting one and is the whole reason this is not a
/// plain UPDATE. See `Store::set_session_agent`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SetAgent {
    Done,
    NoSuchSession,
    /// The conversation already has an answer in it, so its agent is fixed.
    /// Branch it to carry on under a different one.
    Locked,
}

/// One recorded compaction: a model-written summary standing in for a run
/// of older messages, and the arithmetic that justified it.
///
/// **This is model-authored text and it is never evidence.** It lives in
/// its own table and not in `messages`, and that separation is the whole
/// of the guarantee. Four things read `messages`: the recall feed embeds
/// user and assistant rows, the memory block quotes them into later turns
/// and tells the model to cite them, titling reads the first pair, and
/// branching copies them. A summary in `messages` would be embedded,
/// recalled, quoted and cited as though a person or the model had said it
/// in conversation. In here it is invisible to all four by construction
/// rather than by four separate filters that have to keep agreeing.
///
/// `messages` is never written, rewritten, or deleted by compaction. The
/// full transcript stays on disk and `get_session` still returns all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compaction {
    /// Position in this session's compactions, from one. Per session, so
    /// a branch can carry its parent's numbering without renumbering.
    pub id: i64,
    /// The `messages.seq` of the **last message this summary covers**.
    /// Everything with a larger seq is sent verbatim after it.
    pub boundary_seq: i64,
    /// What the model wrote. Model-authored, labelled as such everywhere
    /// it surfaces, and never read by recall, memory, or titling.
    pub summary: String,
    /// The steer a person typed after `/compact`, when they typed one.
    /// Untrusted text; it is fenced when it reaches the model.
    pub focus: Option<String>,
    /// Which model wrote the summary, so a reader can tell.
    pub model: String,
    /// The transcript estimate before and after, in tokens.
    pub tokens_before: i64,
    pub tokens_after: i64,
    /// Whether a person asked for this with `/compact`, as opposed to the
    /// window filling. The browser draws the same marker either way; this
    /// is what lets a replayed marker say what the live one said.
    pub manual: bool,
    /// Epoch milliseconds.
    pub created: i64,
}

/// SQLite-backed session persistence.
pub struct Store {
    conn: Connection,
}

fn compaction_from_row(row: &rusqlite::Row<'_>) -> Result<Compaction, rusqlite::Error> {
    Ok(Compaction {
        id: row.get(0)?,
        boundary_seq: row.get(1)?,
        summary: row.get(2)?,
        focus: row.get(3)?,
        model: row.get(4)?,
        tokens_before: row.get(5)?,
        tokens_after: row.get(6)?,
        manual: row.get(7)?,
        created: row.get(8)?,
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A suggestion's dedup signature: its kind and the sorted evidence ids. Two
/// patterns with the same signature are the same suggestion, so one being
/// dismissed keeps the other from being raised.
pub fn suggestion_key(kind: &str, evidence_ids: &[String]) -> String {
    let mut ids: Vec<&str> = evidence_ids.iter().map(String::as_str).collect();
    ids.sort_unstable();
    format!("{kind}:{}", ids.join(","))
}

fn suggestion_from_row(row: &rusqlite::Row<'_>) -> Result<SuggestionRow, BoxErr> {
    let evidence: String = row.get(2)?;
    Ok(SuggestionRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        evidence_ids: serde_json::from_str(&evidence).unwrap_or_default(),
        wording: row.get(3)?,
        state: row.get(4)?,
        created: row.get(5)?,
    })
}

/// A time-ordered, process-unique session id: hex nanoseconds since the
/// epoch, a hyphen, the hex process id.
///
/// Strictly increasing inside one process. The clock alone is not enough:
/// where it ticks in microseconds, two ids asked for back to back came out
/// identical. The format is unchanged, so ids already in a store stay valid.
/// The eight characters a listing shows come from `sessions::short`, which
/// reads the fast end of the clock and not the front of this string.
pub fn new_session_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut last = LAST.load(Ordering::Relaxed);
    let nanos = loop {
        let next = now.max(last + 1);
        match LAST.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break next,
            Err(seen) => last = seen,
        }
    };
    format!("{:x}-{:x}", nanos, std::process::id())
}

fn calls_to_json(calls: &[ToolCall]) -> Option<String> {
    if calls.is_empty() {
        return None;
    }
    let arr: Vec<Value> = calls
        .iter()
        .map(|c| json!({"id": c.id, "name": c.name, "arguments": c.arguments}))
        .collect();
    Some(Value::Array(arr).to_string())
}

fn calls_from_json(raw: Option<String>) -> Vec<ToolCall> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .map(|v| ToolCall {
            id: v
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            name: v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            arguments: v.get("arguments").cloned().unwrap_or(Value::Null),
        })
        .collect()
}

/// Compress image data to JPEG for storage. Returns (compressed_bytes, mime_type).
/// Small JPEGs pass through without re-encoding.
fn compress_for_storage(data: &[u8], mime_type: &str) -> (Vec<u8>, String) {
    const JPEG_QUALITY: u8 = 80;
    const PASSTHROUGH_THRESHOLD: usize = 100_000;

    if mime_type == "image/jpeg" && data.len() < PASSTHROUGH_THRESHOLD {
        return (data.to_vec(), "image/jpeg".into());
    }

    if let Ok(img) = image::load_from_memory(data) {
        let mut buf = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut buf);
        if img
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut cursor,
                JPEG_QUALITY,
            ))
            .is_ok()
            && !buf.is_empty()
        {
            return (buf, "image/jpeg".into());
        }
    }

    (data.to_vec(), mime_type.into())
}

fn message_column_exists(conn: &Connection, column: &str) -> Result<bool, rusqlite::Error> {
    let mut statement = conn.prepare("PRAGMA table_info(messages)")?;
    let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
    for existing in columns {
        if existing? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn migrate_message_columns(conn: &Connection) -> Result<(), rusqlite::Error> {
    const COLUMNS: &[(&str, &str)] = &[
        ("reasoning_content", "TEXT"),
        ("requested_reasoning_mode", "TEXT"),
        ("provider_reasoning_parameters", "TEXT"),
        ("reasoning_parameters_sent", "INTEGER"),
        ("reasoning_content_available", "INTEGER"),
        ("actual_reasoning_tokens", "INTEGER"),
    ];

    for (column, sql_type) in COLUMNS {
        if !message_column_exists(conn, column)? {
            conn.execute(
                &format!("ALTER TABLE messages ADD COLUMN {column} {sql_type}"),
                [],
            )?;
        }
    }
    if message_column_exists(conn, "reasoning_mode_applied")? {
        conn.execute(
            "UPDATE messages SET reasoning_parameters_sent = reasoning_mode_applied \
             WHERE reasoning_parameters_sent IS NULL",
            [],
        )?;
    }
    Ok(())
}

fn session_column_exists(conn: &Connection, column: &str) -> Result<bool, rusqlite::Error> {
    let mut statement = conn.prepare("PRAGMA table_info(sessions)")?;
    let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
    for existing in columns {
        if existing? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Add whatever the sessions table is missing, so a database written by an
/// older zorp keeps opening. Same shape as `migrate_message_columns`: a
/// table of columns, added one at a time, every open.
fn migrate_session_columns(conn: &Connection) -> Result<(), rusqlite::Error> {
    const COLUMNS: &[(&str, &str)] = &[
        ("session_reasoning_mode", "TEXT"),
        ("display_title", "TEXT"),
        // Which project this conversation is filed under, or NULL for
        // none. Added only here and never to `SCHEMA`'s `sessions`
        // definition, so a database written before projects existed picks
        // it up on the next open exactly as a fresh one does. No foreign
        // key: the store opens with SQLite's defaults, where a foreign key
        // clause is not enforced anyway, and `set_session_project` checks
        // the project exists before it writes.
        ("project_id", "TEXT"),
        // Which agent this conversation runs under, or NULL for the
        // default. The name only: the scope is resolved at turn time
        // through `layer_paths` the way the CLI does, so a user agent and
        // a workspace agent of the same name merge the way they do on the
        // CLI rather than the way a stored scope froze them. Added only
        // here, following `project_id`, so an older database picks it up
        // on the next open exactly as a fresh one does.
        ("agent", "TEXT"),
        // Which saved model connection this conversation runs on, and the
        // model picked there, or NULL for the default. Ids from the
        // settings file, never a URL or a key: a connection renamed or
        // removed there resolves at turn time, not here.
        ("connection", "TEXT"),
        ("connection_model", "TEXT"),
        // The Assistant thread's running summary and the seq of the last
        // message it covers. Display only, like `display_title`, and kept
        // out of `messages` for the same reason. A branch does not copy
        // them, because a branch stops at an earlier message.
        ("summary", "TEXT"),
        ("summary_seq", "INTEGER"),
    ];

    for (column, sql_type) in COLUMNS {
        if !session_column_exists(conn, column)? {
            conn.execute(
                &format!("ALTER TABLE sessions ADD COLUMN {column} {sql_type}"),
                [],
            )?;
        }
    }
    Ok(())
}

impl Store {
    fn init(mut conn: Connection) -> Result<Store, BoxErr> {
        conn.busy_timeout(MIGRATION_BUSY_TIMEOUT)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA)?;
        migrate_session_columns(&tx)?;
        migrate_message_columns(&tx)?;
        tx.execute_batch(INDEXES)?;
        tx.commit()?;
        Ok(Store { conn })
    }

    pub fn open_in_memory() -> Result<Store, BoxErr> {
        Store::init(Connection::open_in_memory()?)
    }

    pub fn open_at(path: &Path) -> Result<Store, BoxErr> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        Store::init(Connection::open(path)?)
    }

    pub fn default_path() -> PathBuf {
        crate::trust::state_path("ZORP_STATE_DB", "sessions.db")
    }

    pub fn open_default() -> Result<Store, BoxErr> {
        Store::open_at(&Store::default_path())
    }

    pub fn create_session(
        &self,
        id: &str,
        task: &str,
        repo: &str,
        model: &str,
    ) -> Result<(), BoxErr> {
        let t = now();
        self.conn.execute(
            "INSERT INTO sessions (id, task, repo, model, status, created, updated) \
             VALUES (?1, ?2, ?3, ?4, 'running', ?5, ?5)",
            (id, task, repo, model, t),
        )?;
        Ok(())
    }

    pub fn create_session_with_reasoning_mode(
        &self,
        id: &str,
        task: &str,
        repo: &str,
        model: &str,
        reasoning_mode: Option<crate::reasoning::ReasoningMode>,
    ) -> Result<(), BoxErr> {
        let t = now();
        self.conn.execute(
            "INSERT INTO sessions (id, task, repo, model, status, session_reasoning_mode, created, updated) \
             VALUES (?1, ?2, ?3, ?4, 'running', ?5, ?6, ?6)",
            (id, task, repo, model, reasoning_mode.map(|m| m.effort_str()), t),
        )?;
        Ok(())
    }

    pub fn set_session_reasoning_mode(
        &self,
        id: &str,
        mode: Option<crate::reasoning::ReasoningMode>,
    ) -> Result<(), BoxErr> {
        self.conn.execute(
            "UPDATE sessions SET session_reasoning_mode = ?2, updated = ?3 WHERE id = ?1",
            (id, mode.map(|m| m.effort_str()), now()),
        )?;
        Ok(())
    }

    pub fn session_reasoning_mode(
        &self,
        id: &str,
    ) -> Result<Option<crate::reasoning::ReasoningMode>, BoxErr> {
        let raw: Option<String> = self.conn.query_row(
            "SELECT session_reasoning_mode FROM sessions WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        raw.map(|value| value.parse()).transpose()
    }

    /// Write a short, display-only title for this session.
    ///
    /// A second column rather than a rewrite of `task`, and that is the
    /// whole point of it. `task` is the user's own first message, and the
    /// recall feed reads it as a conversation's title and the memory block
    /// quotes that title into a later turn. A generated summary written
    /// there would be a model's own sentence coming back to it as something
    /// to cite. Whatever lands here is for a screen and for nothing else.
    ///
    /// `updated` is deliberately left alone. It records when the
    /// conversation was last written to and it is the only clock the store
    /// has: recall dates an excerpt by it and the CLI resumes by it. A title
    /// arriving is not the conversation moving.
    pub fn set_display_title(&self, id: &str, title: &str) -> Result<(), BoxErr> {
        self.conn.execute(
            "UPDATE sessions SET display_title = ?2 WHERE id = ?1",
            (id, title),
        )?;
        Ok(())
    }

    /// This session's display title, or `None` when nothing has written one.
    ///
    /// A session that does not exist answers `None` too. A caller asking
    /// whether a title is still wanted cannot act on the difference, and one
    /// lookup is cheaper than two.
    pub fn display_title(&self, id: &str) -> Result<Option<String>, BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT display_title FROM sessions WHERE id = ?1")?;
        let mut rows = stmt.query([id])?;
        match rows.next()? {
            Some(row) => Ok(row.get(0)?),
            None => Ok(None),
        }
    }

    /// The running summary and the seq of the last message it covers, or
    /// `None` when there is no summary or no such session.
    pub fn session_summary(&self, id: &str) -> Result<Option<(String, i64)>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT summary, summary_seq FROM sessions WHERE id = ?1 AND summary IS NOT NULL",
        )?;
        let mut rows = stmt.query([id])?;
        match rows.next()? {
            Some(row) => Ok(Some((row.get(0)?, row.get(1)?))),
            None => Ok(None),
        }
    }

    /// Replace the summary that covered up to `replaces`. Returns false, and
    /// writes nothing, when another refresh got there first. `updated` is
    /// left alone, as it is for a title.
    pub fn set_session_summary(
        &self,
        id: &str,
        summary: &str,
        through: i64,
        replaces: Option<i64>,
    ) -> Result<bool, BoxErr> {
        let changed = self.conn.execute(
            "UPDATE sessions SET summary = ?2, summary_seq = ?3 \
             WHERE id = ?1 AND summary_seq IS ?4",
            (id, summary, through, replaces),
        )?;
        Ok(changed == 1)
    }

    pub fn set_status(&self, id: &str, status: &str) -> Result<(), BoxErr> {
        self.conn.execute(
            "UPDATE sessions SET status = ?2, updated = ?3 WHERE id = ?1",
            (id, status, now()),
        )?;
        Ok(())
    }

    /// Record a Dreaming-mode suggestion in the `new` state. The wording is
    /// model-authored and the evidence is references; neither is ever read
    /// back as evidence (see `SuggestionRow`).
    pub fn record_suggestion(&self, draft: &SuggestionDraft) -> Result<(), BoxErr> {
        let evidence = serde_json::to_string(&draft.evidence_ids)?;
        self.conn.execute(
            "INSERT INTO suggestions (id, kind, evidence_ids, wording, state, created) \
             VALUES (?1, ?2, ?3, ?4, 'new', ?5)",
            (&draft.id, &draft.kind, &evidence, &draft.wording, now()),
        )?;
        Ok(())
    }

    /// Record one RL Studio work-log entry: a prompt, the answer, the tool
    /// calls with their code-derived status, verbatim.
    ///
    /// **This table is never evidence.** Nothing that feeds a model reads it:
    /// not `recall::index_one` (it reads `messages` and `task`), not the
    /// memory block, not titling, not branching. It is training material a
    /// person builds a dataset from, and the feedback on it comes from the
    /// person or from code, never from a model grading its own work (ADR
    /// 0063). A model-authored answer is stored as what it is and labelled as
    /// such wherever it surfaces.
    pub fn record_work_log(&self, entry: &WorkLogEntry) -> Result<(), BoxErr> {
        let tool_calls = serde_json::to_string(&entry.tool_calls)?;
        self.conn.execute(
            "INSERT INTO rl_work_log \
             (id, session_id, model, prompt, answer, tool_calls, feedback, edited_answer, created) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7)",
            (
                &entry.id,
                &entry.session_id,
                &entry.model,
                &entry.prompt,
                &entry.answer,
                &tool_calls,
                now(),
            ),
        )?;
        Ok(())
    }

    /// Move a suggestion to `accepted` or `dismissed`. A person's action, and
    /// the only writer of this column.
    pub fn set_suggestion_state(&self, id: &str, state: &str) -> Result<(), BoxErr> {
        if !SUGGESTION_STATES.contains(&state) {
            return Err(format!("unknown suggestion state {state:?}").into());
        }
        self.conn.execute(
            "UPDATE suggestions SET state = ?2 WHERE id = ?1",
            (id, state),
        )?;
        Ok(())
    }

    /// One suggestion by id, or `None`.
    pub fn suggestion(&self, id: &str) -> Result<Option<SuggestionRow>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, evidence_ids, wording, state, created FROM suggestions WHERE id = ?1",
        )?;
        let mut rows = stmt.query([id])?;
        match rows.next()? {
            Some(row) => Ok(Some(suggestion_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// Suggestions, newest first. With `state`, only that state; without, all.
    pub fn list_suggestions(
        &self,
        state: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SuggestionRow>, BoxErr> {
        let mut out = Vec::new();
        match state {
            Some(state) => {
                let mut stmt = self.conn.prepare(
                    "SELECT id, kind, evidence_ids, wording, state, created FROM suggestions \
                     WHERE state = ?1 ORDER BY created DESC, id DESC LIMIT ?2",
                )?;
                let rows =
                    stmt.query_map((state, limit as i64), |row| Ok(suggestion_from_row(row)))?;
                for row in rows {
                    out.push(row??);
                }
            }
            None => {
                let mut stmt = self.conn.prepare(
                    "SELECT id, kind, evidence_ids, wording, state, created FROM suggestions \
                     ORDER BY created DESC, id DESC LIMIT ?1",
                )?;
                let rows = stmt.query_map([limit as i64], |row| Ok(suggestion_from_row(row)))?;
                for row in rows {
                    out.push(row??);
                }
            }
        }
        Ok(out)
    }

    /// Set the person's feedback on a work-log entry: a thumbs direction, an
    /// edited "better answer", or both. The only writers of the signal are a
    /// person's click and this call; no model reaches it.
    ///
    /// Each field is updated only when given. The surfaces send one signal at a
    /// time (a thumb, or an edit), so writing both columns unconditionally would
    /// let the second click `NULL` out the first: a 👎 after a "better answer"
    /// would wipe the edit, which is the single most valuable signal the feature
    /// collects. `COALESCE` keeps the stored value when an argument is `None`.
    /// Clearing a value is not a thing any caller needs, so it is not offered.
    pub fn set_work_log_feedback(
        &self,
        id: &str,
        feedback: Option<&str>,
        edited_answer: Option<&str>,
    ) -> Result<(), BoxErr> {
        if let Some(f) = feedback {
            if !matches!(f, "up" | "down") {
                return Err(format!("feedback must be 'up' or 'down', not {f:?}").into());
            }
        }
        self.conn.execute(
            "UPDATE rl_work_log \
             SET feedback = COALESCE(?2, feedback), edited_answer = COALESCE(?3, edited_answer) \
             WHERE id = ?1",
            (id, feedback, edited_answer),
        )?;
        Ok(())
    }

    /// Every work-log entry, newest first, up to `limit`.
    pub fn list_work_log(&self, limit: usize) -> Result<Vec<WorkLogRow>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, model, prompt, answer, tool_calls, feedback, edited_answer, created \
             FROM rl_work_log ORDER BY created DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |row| {
            let tool_calls: Option<String> = row.get(5)?;
            Ok(WorkLogRow {
                id: row.get(0)?,
                session_id: row.get(1)?,
                model: row.get(2)?,
                prompt: row.get(3)?,
                answer: row.get(4)?,
                tool_calls: tool_calls
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or_default(),
                feedback: row.get(6)?,
                edited_answer: row.get(7)?,
                created: row.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// The signatures of suggestions already recorded, in any state, as
    /// `"<kind>:<sorted evidence ids>"`. The dream pass skips a pattern whose
    /// signature is already here, so a dismissed suggestion is not raised
    /// again and a still-open one is not duplicated.
    pub fn existing_suggestion_keys(&self) -> Result<std::collections::HashSet<String>, BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT kind, evidence_ids FROM suggestions")?;
        let rows = stmt.query_map([], |row| {
            let kind: String = row.get(0)?;
            let evidence: String = row.get(1)?;
            Ok((kind, evidence))
        })?;
        let mut keys = std::collections::HashSet::new();
        for row in rows {
            let (kind, evidence) = row?;
            let ids: Vec<String> = serde_json::from_str(&evidence).unwrap_or_default();
            keys.insert(suggestion_key(&kind, &ids));
        }
        Ok(keys)
    }

    /// Counts for the RL Studio page: how many entries, and how many carry
    /// each kind of signal. All code-derived; no model is consulted.
    pub fn work_log_counts(&self) -> Result<WorkLogCounts, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT \
                COUNT(*), \
                COALESCE(SUM(feedback = 'up'), 0), \
                COALESCE(SUM(feedback = 'down'), 0), \
                COALESCE(SUM(edited_answer IS NOT NULL), 0) \
             FROM rl_work_log",
        )?;
        let mut rows = stmt.query([])?;
        let row = rows.next()?.ok_or("no count row")?;
        Ok(WorkLogCounts {
            total: row.get::<_, i64>(0)? as usize,
            thumbs_up: row.get::<_, i64>(1)? as usize,
            thumbs_down: row.get::<_, i64>(2)? as usize,
            edited: row.get::<_, i64>(3)? as usize,
        })
    }

    pub fn record_message(&mut self, id: &str, seq: i64, m: &Message) -> Result<(), BoxErr> {
        self.record_message_with_metadata(id, seq, m, &MessageMetadata::default())
    }

    pub fn record_message_with_metadata(
        &mut self,
        id: &str,
        seq: i64,
        m: &Message,
        metadata: &MessageMetadata,
    ) -> Result<(), BoxErr> {
        let actual_reasoning_tokens = metadata
            .actual_reasoning_tokens
            .map(i64::try_from)
            .transpose()
            .map_err(|_| "actual reasoning token count exceeds SQLite INTEGER range")?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO messages (session_id, seq, role, content, tool_calls, tool_call_id, reasoning_content, requested_reasoning_mode, provider_reasoning_parameters, reasoning_parameters_sent, reasoning_content_available, actual_reasoning_tokens) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            (
                id,
                seq,
                &m.role,
                m.text().as_ref(),
                calls_to_json(&m.tool_calls),
                &m.tool_call_id,
                &m.reasoning_content,
                metadata
                    .requested_reasoning_mode
                    .map(|mode| mode.effort_str()),
                metadata
                    .provider_reasoning_parameters
                    .as_ref()
                    .map(Value::to_string),
                metadata.reasoning_parameters_sent,
                metadata.reasoning_content_available,
                actual_reasoning_tokens,
            ),
        )?;
        for (idx, part) in m.content.iter().enumerate() {
            if let ContentPart::Image { data, mime_type } = part {
                let (compressed, stored_mime) = compress_for_storage(data, mime_type);
                tx.execute(
                    "INSERT INTO message_images (session_id, message_seq, part_index, mime_type, data) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    (id, seq, idx as i64, &stored_mime, &compressed),
                )?;
            }
            if let ContentPart::File { path } = part {
                tx.execute(
                    "INSERT INTO message_attachments (session_id, message_seq, part_index, path) \
                     VALUES (?1, ?2, ?3, ?4)",
                    (id, seq, idx as i64, path),
                )?;
            }
        }
        tx.execute(
            "UPDATE sessions SET updated = ?2 WHERE id = ?1",
            (id, now()),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Record one compaction and answer the id it was given.
    ///
    /// Ids are per session and start at one, so a branch carries its
    /// parent's numbering unchanged. The `id` on the value handed in is
    /// ignored; this is what assigns it.
    ///
    /// **Nothing in `messages` is touched.** This is the only write
    /// compaction makes, and it is to a table no reader of the transcript
    /// looks at.
    pub fn record_compaction(
        &mut self,
        session_id: &str,
        compaction: &Compaction,
    ) -> Result<i64, BoxErr> {
        let tx = self.conn.transaction()?;
        let next: i64 = tx.query_row(
            "SELECT COALESCE(MAX(id), 0) + 1 FROM compactions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO compactions (session_id, id, boundary_seq, summary, focus, model, tokens_before, tokens_after, manual, created) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                session_id,
                next,
                compaction.boundary_seq,
                compaction.summary,
                compaction.focus,
                compaction.model,
                compaction.tokens_before,
                compaction.tokens_after,
                compaction.manual,
                if compaction.created > 0 {
                    compaction.created
                } else {
                    now()
                },
            ],
        )?;
        tx.commit()?;
        Ok(next)
    }

    /// The newest compaction for a session, which is the one a seed reads.
    ///
    /// Newest by `id`, not by `boundary_seq`, because ids only go up and a
    /// boundary can in principle repeat when a manual `/compact` follows an
    /// automatic one that summarized the same range.
    pub fn latest_compaction(&self, session_id: &str) -> Result<Option<Compaction>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT id, boundary_seq, summary, focus, model, tokens_before, tokens_after, manual, created \
             FROM compactions WHERE session_id = ?1 ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([session_id])?;
        match rows.next()? {
            Some(row) => Ok(Some(compaction_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// Every compaction for a session, oldest first. What a reopened
    /// transcript draws its markers from.
    pub fn compactions(&self, session_id: &str) -> Result<Vec<Compaction>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT id, boundary_seq, summary, focus, model, tokens_before, tokens_after, manual, created \
             FROM compactions WHERE session_id = ?1 ORDER BY id ASC",
        )?;
        let mut rows = stmt.query([session_id])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(compaction_from_row(row)?);
        }
        Ok(out)
    }

    /// Every project, oldest first.
    ///
    /// Ordered by `created` rather than by name so the sidebar keeps the
    /// order a person built it in. A list that re-sorts itself when a
    /// project is renamed, or that puts a new one in the middle, is a list
    /// nobody can learn the shape of.
    pub fn projects(&self) -> Result<Vec<ProjectRow>, BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, created FROM projects ORDER BY created ASC, id ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok(ProjectRow {
                id: row.get(0)?,
                name: row.get(1)?,
                created: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The project one conversation is filed under.
    ///
    /// `None` covers both a conversation nobody filed and one the store has
    /// never heard of, because a caller asking which project to read from
    /// does the same thing either way. One indexed row rather than the whole
    /// session list, since this runs on every turn that asks for memory.
    /// One session's header row, by id.
    ///
    /// An indexed single row query rather than `sessions()` plus a linear
    /// `find`. The recall feed did exactly that on every finished turn,
    /// walking every conversation in the store to answer a question about
    /// one, and #195 replaced two of the same pattern for the same reason.
    pub fn session(&self, id: &str) -> Result<Option<SessionRow>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task, repo, model, status, display_title, updated, project_id, agent \
             FROM sessions WHERE id = ?1",
        )?;
        let mut rows = stmt.query([id])?;
        match rows.next()? {
            Some(row) => Ok(Some(SessionRow {
                id: row.get(0)?,
                task: row.get(1)?,
                repo: row.get(2)?,
                model: row.get(3)?,
                status: row.get(4)?,
                display_title: row.get(5)?,
                updated: row.get(6)?,
                project_id: row.get(7)?,
                agent: row.get(8)?,
            })),
            None => Ok(None),
        }
    }

    pub fn session_project(&self, id: &str) -> Result<Option<String>, BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT project_id FROM sessions WHERE id = ?1")?;
        let mut rows = stmt.query([id])?;
        if let Some(row) = rows.next()? {
            Ok(row.get(0)?)
        } else {
            Ok(None)
        }
    }

    /// Every conversation filed under a project, so a caller can tell which
    /// index rows a delete is about to invalidate.
    pub fn sessions_in_project(&self, project_id: &str) -> Result<Vec<String>, BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM sessions WHERE project_id = ?1")?;
        let rows = stmt.query_map([project_id], |row| row.get(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// File a new project under `id`, and answer with the epoch
    /// milliseconds it was created at, since that is what the caller has to
    /// hand back and reading the list again to find it would be a scan for
    /// one number it already wrote.
    ///
    /// The name is stored as given; what counts as an acceptable name is
    /// the caller's business, and `zorp-web` clamps it on the one path in.
    pub fn create_project(&mut self, id: &str, name: &str) -> Result<i64, BoxErr> {
        let created = now();
        self.conn.execute(
            "INSERT INTO projects (id, name, created) VALUES (?1, ?2, ?3)",
            (id, name, created),
        )?;
        Ok(created)
    }

    /// Remove a project and unfile every conversation in it. Returns
    /// whether there was such a project.
    ///
    /// **No conversation is deleted here, ever.** A project is a label, and
    /// removing a label removes a label. Both statements run in one
    /// transaction so a crash between them cannot leave a session pointing
    /// at a project that is gone.
    pub fn delete_project(&mut self, id: &str) -> Result<bool, BoxErr> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE sessions SET project_id = NULL WHERE project_id = ?1",
            [id],
        )?;
        let deleted = tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(deleted > 0)
    }

    /// Move a conversation into a project, or out of every project with
    /// `None`.
    ///
    /// `updated` is bumped on purpose. Two things read it. The sidebar
    /// sorts on it, so a conversation that has just been filed surfaces at
    /// the top of its new group rather than wherever it was. And the recall
    /// feed skips a conversation whose fingerprint has not moved, so the
    /// project id is part of that fingerprint and this write is what makes
    /// the next pass rewrite the index row.
    pub fn set_session_project(
        &mut self,
        session_id: &str,
        project_id: Option<&str>,
    ) -> Result<SetProject, BoxErr> {
        if let Some(project_id) = project_id {
            let known: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM projects WHERE id = ?1",
                [project_id],
                |row| row.get(0),
            )?;
            if known == 0 {
                return Ok(SetProject::NoSuchProject);
            }
        }
        let changed = self.conn.execute(
            "UPDATE sessions SET project_id = ?2, updated = ?3 WHERE id = ?1",
            (session_id, project_id, now()),
        )?;
        Ok(if changed > 0 {
            SetProject::Done
        } else {
            SetProject::NoSuchSession
        })
    }

    /// Choose the agent a conversation runs under, before it has run.
    ///
    /// **Locked once there is an answer, and branching is how you change
    /// it.** An agent carries the system prompt, the tool allow-list and
    /// the approval preset for a whole conversation. A transcript whose
    /// first half ran under one and whose second half ran under another is
    /// one nobody can read back honestly: the record would show a model
    /// refusing to write a file on turn two and writing one on turn five,
    /// with nothing in between to explain it. The alternative, a marker
    /// frame saying "now running as X", is more code to produce a worse
    /// record, and `branch_session` already does the right thing and copies
    /// the agent with the row.
    ///
    /// An answer is an assistant message with text, the same test `branch_session`
    /// and the replay endpoint apply, so "has an answer" means the same
    /// thing everywhere. A conversation that has only called tools has not
    /// answered and is still free to change.
    ///
    /// The name is stored and the scope is not. A user agent and a
    /// workspace agent of the same name merge at turn time the way they do
    /// on the CLI, which a stored scope would freeze.
    pub fn set_session_agent(
        &mut self,
        session_id: &str,
        agent: Option<&str>,
    ) -> Result<SetAgent, BoxErr> {
        if self.session_status(session_id)?.is_none() {
            return Ok(SetAgent::NoSuchSession);
        }
        if self.has_answer(session_id)? {
            return Ok(SetAgent::Locked);
        }
        self.conn.execute(
            "UPDATE sessions SET agent = ?2, updated = ?3 WHERE id = ?1",
            (session_id, agent, now()),
        )?;
        Ok(SetAgent::Done)
    }

    /// Whether this conversation has produced an answer yet.
    ///
    /// An assistant message with non-empty text, which is what the browser
    /// draws as a message and what `branch_session` counts. A turn that only
    /// called a tool has no text and is not an answer.
    pub fn has_answer(&self, session_id: &str) -> Result<bool, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT content FROM messages \
             WHERE session_id = ?1 AND role = 'assistant' ORDER BY seq ASC",
        )?;
        let mut rows = stmt.query([session_id])?;
        while let Some(row) = rows.next()? {
            let content: String = row.get(0)?;
            if !content.trim().is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Record the model connection a conversation runs on, and the model
    /// picked there. `None` for either means the default. Unlike the agent
    /// this is never locked: a person can move a conversation from one
    /// endpoint to another between messages, and the transcript goes with it.
    pub fn set_session_connection(
        &self,
        session_id: &str,
        connection: Option<&str>,
        model: Option<&str>,
    ) -> Result<bool, BoxErr> {
        let changed = self.conn.execute(
            "UPDATE sessions SET connection = ?2, connection_model = ?3 WHERE id = ?1",
            (session_id, connection, model),
        )?;
        Ok(changed > 0)
    }

    /// The connection and model a conversation runs on, each `None` when
    /// unset or when there is no such conversation.
    pub fn session_connection(
        &self,
        session_id: &str,
    ) -> Result<(Option<String>, Option<String>), BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT connection, connection_model FROM sessions WHERE id = ?1")?;
        let mut rows = stmt.query([session_id])?;
        match rows.next()? {
            Some(row) => Ok((row.get(0)?, row.get(1)?)),
            None => Ok((None, None)),
        }
    }

    /// The agent a conversation runs under, or `None`.
    pub fn session_agent(&self, session_id: &str) -> Result<Option<String>, BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT agent FROM sessions WHERE id = ?1")?;
        let mut rows = stmt.query([session_id])?;
        match rows.next()? {
            Some(row) => Ok(row.get(0)?),
            None => Ok(None),
        }
    }

    /// Remove a conversation and everything recorded under it. Returns
    /// whether a session row actually existed, so a caller can tell "gone"
    /// from "never was" and answer a 404 rather than a false 204.
    pub fn delete_session(&mut self, id: &str) -> Result<bool, BoxErr> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM messages WHERE session_id = ?1", [id])?;
        tx.execute("DELETE FROM file_changes WHERE session_id = ?1", [id])?;
        tx.execute("DELETE FROM message_images WHERE session_id = ?1", [id])?;
        tx.execute(
            "DELETE FROM message_attachments WHERE session_id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM compactions WHERE session_id = ?1", [id])?;
        let deleted = tx.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(deleted > 0)
    }

    /// Every conversation, every project label, and everything recorded
    /// under them, in one transaction.
    ///
    /// One statement per table rather than a loop over `delete_session`, so
    /// this either happens or does not. Clearing halfway leaves a store
    /// whose sessions are gone and whose messages are not, which is not a
    /// state anything else here knows how to read.
    ///
    /// **A running conversation is the caller's problem, not this
    /// function's.** The refusal belongs at the surface, where the live
    /// session map is, and both surfaces already give a 409 in the same
    /// words for `delete_session`. A store method that consulted a status
    /// column would be checking the wrong thing: `status` is what was
    /// written last, and a process killed mid turn leaves `running` behind
    /// forever.
    ///
    /// Projects go too. A project is a name for a group of conversations,
    /// and keeping the labels after the conversations they named would
    /// leave a sidebar of empty headings.
    ///
    /// Nothing outside this database is touched. Not the search index,
    /// which is derived and has its own call, and above all not a file in
    /// anybody's workspace.
    pub fn delete_all(&mut self) -> Result<usize, BoxErr> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM messages", [])?;
        tx.execute("DELETE FROM file_changes", [])?;
        tx.execute("DELETE FROM message_images", [])?;
        tx.execute("DELETE FROM message_attachments", [])?;
        tx.execute("DELETE FROM compactions", [])?;
        let sessions = tx.execute("DELETE FROM sessions", [])?;
        tx.execute("DELETE FROM projects", [])?;
        tx.commit()?;
        Ok(sessions)
    }

    /// Copy a conversation up to and including its `answer`th answer into a
    /// new session `to`, so a person can carry on from that point on another
    /// path while the original stays as it was.
    ///
    /// An answer is an assistant message with non-empty text, counted from
    /// one in seq order. That is what `zorp-web` replays as an `assistant`
    /// entry and draws as a message, so the browser can count answers on the
    /// page and name one without the server handing out seqs. A turn that
    /// only called a tool has no text and is not an answer.
    ///
    /// The session row is copied as it is. `task` stays the verbatim first
    /// message, because it is read by things that must never see a generated
    /// sentence (see `SessionRow::task`) and the branch's first message is
    /// the same one. Status is what `create_session` gives a new session.
    /// The messages and their images are copied at the SQL level, seq for
    /// seq, so nothing is re-encoded on the way. Recorded file changes are
    /// not copied: the branch has changed no files yet.
    ///
    /// Returns false, and writes nothing, when `from` has no such answer,
    /// which is also what a session that does not exist looks like.
    pub fn branch_session(&mut self, from: &str, answer: usize, to: &str) -> Result<bool, BoxErr> {
        let tx = self.conn.transaction()?;
        let seq = {
            let mut stmt = tx.prepare(
                "SELECT seq, content FROM messages \
                 WHERE session_id = ?1 AND role = 'assistant' ORDER BY seq ASC",
            )?;
            let rows = stmt.query_map([from], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut found = None;
            let mut answers = 0usize;
            for row in rows {
                let (seq, content) = row?;
                // The same test `transcript` applies, so the count matches
                // what the page drew. SQLite's TRIM knows only spaces.
                if content.trim().is_empty() {
                    continue;
                }
                answers += 1;
                if answers == answer {
                    found = Some(seq);
                    break;
                }
            }
            found
        };
        let Some(seq) = seq else {
            return Ok(false);
        };
        let inserted = tx.execute(
            "INSERT INTO sessions (id, task, repo, model, status, session_reasoning_mode, display_title, project_id, agent, connection, connection_model, created, updated) \
             SELECT ?2, task, repo, model, 'running', session_reasoning_mode, display_title, project_id, agent, connection, connection_model, ?3, ?3 \
             FROM sessions WHERE id = ?1",
            (from, to, now()),
        )?;
        if inserted == 0 {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO messages (session_id, seq, role, content, tool_calls, tool_call_id, reasoning_content, requested_reasoning_mode, provider_reasoning_parameters, reasoning_parameters_sent, reasoning_content_available, actual_reasoning_tokens) \
             SELECT ?2, seq, role, content, tool_calls, tool_call_id, reasoning_content, requested_reasoning_mode, provider_reasoning_parameters, reasoning_parameters_sent, reasoning_content_available, actual_reasoning_tokens \
             FROM messages WHERE session_id = ?1 AND seq <= ?3 ORDER BY seq ASC",
            (from, to, seq),
        )?;
        tx.execute(
            "INSERT INTO message_images (session_id, message_seq, part_index, mime_type, data) \
             SELECT ?2, message_seq, part_index, mime_type, data \
             FROM message_images WHERE session_id = ?1 AND message_seq <= ?3 \
             ORDER BY message_seq ASC, part_index ASC",
            (from, to, seq),
        )?;
        tx.execute(
            "INSERT INTO message_attachments (session_id, message_seq, part_index, path) \
             SELECT ?2, message_seq, part_index, path \
             FROM message_attachments WHERE session_id = ?1 AND message_seq <= ?3",
            (from, to, seq),
        )?;
        // Compactions whose boundary is inside the copied prefix. One past
        // it would claim to summarize messages the branch does not have,
        // and the branch would then seed from a summary of a conversation
        // it cannot show. The summary is still not a message: it lands in
        // the branch's own `compactions` table and never in its transcript.
        tx.execute(
            "INSERT INTO compactions (session_id, id, boundary_seq, summary, focus, model, tokens_before, tokens_after, manual, created) \
             SELECT ?2, id, boundary_seq, summary, focus, model, tokens_before, tokens_after, manual, created \
             FROM compactions WHERE session_id = ?1 AND boundary_seq <= ?3 ORDER BY id ASC",
            (from, to, seq),
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn record_change(&self, id: &str, seq: i64, c: &FileChange) -> Result<(), BoxErr> {
        self.conn.execute(
            "INSERT INTO file_changes (session_id, seq, path, before, after) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (id, seq, &c.path, &c.before, &c.after),
        )?;
        Ok(())
    }

    pub fn message_count(&self, id: &str) -> Result<i64, BoxErr> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id = ?1",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn change_count(&self, id: &str) -> Result<i64, BoxErr> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM file_changes WHERE session_id = ?1",
            [id],
            |r| r.get(0),
        )?)
    }

    pub fn latest_session(&self) -> Result<Option<SessionRow>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task, repo, model, status, display_title, updated, project_id, agent \
             FROM sessions ORDER BY updated DESC, created DESC LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            Ok(Some(SessionRow {
                id: row.get(0)?,
                task: row.get(1)?,
                repo: row.get(2)?,
                model: row.get(3)?,
                status: row.get(4)?,
                display_title: row.get(5)?,
                updated: row.get(6)?,
                project_id: row.get(7)?,
                agent: row.get(8)?,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn session_status(&self, id: &str) -> Result<Option<String>, BoxErr> {
        let mut stmt = self
            .conn
            .prepare("SELECT status FROM sessions WHERE id = ?1")?;
        let mut rows = stmt.query([id])?;
        if let Some(row) = rows.next()? {
            let status: String = row.get(0)?;
            Ok(Some(status))
        } else {
            Ok(None)
        }
    }

    /// Every session, newest first.
    ///
    /// `latest_session` answers "what was I just doing", which is what the
    /// CLI's resume needs. A session list needs all of them, which is what a
    /// sidebar needs.
    pub fn sessions(&self) -> Result<Vec<SessionRow>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task, repo, model, status, display_title, updated, project_id, agent \
             FROM sessions ORDER BY rowid DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                task: row.get(1)?,
                repo: row.get(2)?,
                model: row.get(3)?,
                status: row.get(4)?,
                display_title: row.get(5)?,
                updated: row.get(6)?,
                project_id: row.get(7)?,
                agent: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn load_messages(&self, id: &str) -> Result<Vec<Message>, BoxErr> {
        Ok(self
            .load_message_records(id)?
            .into_iter()
            .map(|record| record.message)
            .collect())
    }

    pub fn load_message_records(&self, id: &str) -> Result<Vec<MessageRecord>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, role, content, tool_calls, tool_call_id, reasoning_content, requested_reasoning_mode, provider_reasoning_parameters, reasoning_parameters_sent, reasoning_content_available, actual_reasoning_tokens FROM messages \
             WHERE session_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([id], |row| {
            let seq: i64 = row.get(0)?;
            let role: String = row.get(1)?;
            let content: String = row.get(2)?;
            let tool_calls: Option<String> = row.get(3)?;
            let tool_call_id: Option<String> = row.get(4)?;
            let reasoning_content: Option<String> = row.get(5)?;
            let requested_reasoning_mode: Option<String> = row.get(6)?;
            let provider_reasoning_parameters: Option<String> = row.get(7)?;
            let reasoning_parameters_sent: Option<bool> = row.get(8)?;
            let reasoning_content_available: Option<bool> = row.get(9)?;
            let actual_reasoning_tokens: Option<i64> = row.get(10)?;
            Ok((
                seq,
                MessageRecord {
                    message: Message {
                        role,
                        content: vec![ContentPart::Text(content)],
                        tool_calls: calls_from_json(tool_calls),
                        tool_call_id,
                        reasoning_content,
                        body_cache: crate::model::BodyCache::default(),
                    },
                    metadata: MessageMetadata {
                        requested_reasoning_mode: requested_reasoning_mode
                            .and_then(|mode| mode.parse().ok()),
                        provider_reasoning_parameters: provider_reasoning_parameters
                            .and_then(|parameters| serde_json::from_str(&parameters).ok()),
                        reasoning_parameters_sent,
                        reasoning_content_available,
                        actual_reasoning_tokens: actual_reasoning_tokens
                            .and_then(|tokens| u64::try_from(tokens).ok()),
                    },
                },
            ))
        })?;
        let mut out: Vec<(i64, MessageRecord)> = Vec::new();
        for m in rows {
            out.push(m?);
        }

        let mut img_stmt = self.conn.prepare(
            "SELECT part_index, mime_type, data FROM message_images \
             WHERE session_id = ?1 AND message_seq = ?2 ORDER BY part_index ASC",
        )?;
        let mut file_stmt = self.conn.prepare(
            "SELECT part_index, path FROM message_attachments \
             WHERE session_id = ?1 AND message_seq = ?2 ORDER BY part_index ASC",
        )?;
        for (seq, record) in out.iter_mut() {
            let img_rows = img_stmt.query_map(rusqlite::params![id, *seq], |row| {
                let part_index: i64 = row.get(0)?;
                let mime_type: String = row.get(1)?;
                let data: Vec<u8> = row.get(2)?;
                Ok((part_index as usize, mime_type, data))
            })?;
            // Everything beside the text, by its place in the message.
            let mut others: Vec<(usize, ContentPart)> = Vec::new();
            for img in img_rows {
                let (idx, mime_type, data) = img?;
                others.push((idx, ContentPart::Image { data, mime_type }));
            }
            let file_rows = file_stmt.query_map(rusqlite::params![id, *seq], |row| {
                Ok((row.get::<_, i64>(0)? as usize, row.get::<_, String>(1)?))
            })?;
            for file in file_rows {
                let (idx, path) = file?;
                others.push((idx, ContentPart::File { path }));
            }
            if !others.is_empty() {
                let text = record.message.text().into_owned();
                let mut parts: Vec<(usize, ContentPart)> = Vec::new();
                let taken: std::collections::HashSet<usize> =
                    others.iter().map(|(idx, _)| *idx).collect();
                let text_idx = (0..).find(|i| !taken.contains(i)).unwrap_or(0);
                if !text.is_empty() {
                    parts.push((text_idx, ContentPart::Text(text)));
                }
                parts.append(&mut others);
                parts.sort_by_key(|(idx, _)| *idx);
                record.message.content = parts.into_iter().map(|(_, part)| part).collect();
            }
        }

        Ok(out.into_iter().map(|(_, record)| record).collect())
    }

    pub fn load_changes(&self, id: &str) -> Result<Vec<FileChange>, BoxErr> {
        let mut stmt = self.conn.prepare(
            "SELECT path, before, after FROM file_changes \
             WHERE session_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([id], |row| {
            Ok(FileChange {
                path: row.get(0)?,
                before: row.get(1)?,
                after: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for c in rows {
            out.push(c?);
        }
        Ok(out)
    }

    pub fn take_last_change(&self, id: &str) -> Result<Option<FileChange>, BoxErr> {
        let query_result: Result<(i64, String, Option<String>, String), rusqlite::Error> =
            self.conn.query_row(
                "SELECT id, path, before, after FROM file_changes \
             WHERE session_id = ?1 ORDER BY seq DESC, id DESC LIMIT 1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            );
        let (row_id, path, before, after) = match query_result {
            Ok(val) => val,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        self.conn
            .execute("DELETE FROM file_changes WHERE id = ?1", [row_id])?;
        Ok(Some(FileChange {
            path,
            before,
            after,
        }))
    }
}

/// A compact, git-free summary of the file changes recorded in a session.
pub fn render_change_summary(changes: &[FileChange]) -> String {
    if changes.is_empty() {
        return "no recorded changes".to_string();
    }
    let mut out = format!("{} file change(s)\n", changes.len());
    for c in changes {
        let now_lines = c.after.lines().count();
        match &c.before {
            None => out.push_str(&format!("  created   {}  ({} lines)\n", c.path, now_lines)),
            Some(before) => out.push_str(&format!(
                "  modified  {}  (was {} lines, now {} lines)\n",
                c.path,
                before.lines().count(),
                now_lines
            )),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::OpenFlags;
    use serde_json::json;

    const PRE_REASONING_MODE_SCHEMA: &str = "\
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    task TEXT NOT NULL,
    repo TEXT NOT NULL,
    model TEXT NOT NULL,
    status TEXT NOT NULL,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
);
CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    tool_calls TEXT,
    tool_call_id TEXT,
    reasoning_content TEXT
);
CREATE TABLE file_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    path TEXT NOT NULL,
    before TEXT,
    after TEXT NOT NULL
);";

    fn create_pre_reasoning_mode_db(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(PRE_REASONING_MODE_SCHEMA).unwrap();
    }

    fn assistant_call() -> Message {
        Message::assistant_with_calls(
            "",
            vec![ToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                arguments: json!({"path": "a.rs"}),
            }],
        )
    }

    #[test]
    fn suggestions_record_accept_and_dismiss_without_touching_messages() {
        let store = Store::open_in_memory().unwrap();
        store
            .create_session("s1", "the Monday report please", "/r", "m")
            .unwrap();
        store
            .record_suggestion(&SuggestionDraft {
                id: "g1".into(),
                kind: "recurring_request".into(),
                evidence_ids: vec!["s1".into(), "s2".into()],
                wording: "you ask for this report every Monday, want a flavor for it?".into(),
            })
            .unwrap();

        let new_ones = store.list_suggestions(Some("new"), 10).unwrap();
        assert_eq!(new_ones.len(), 1);
        assert_eq!(new_ones[0].evidence_ids, vec!["s1", "s2"]);

        // A dismissed suggestion's signature blocks the same pattern from
        // being raised again.
        store.set_suggestion_state("g1", "dismissed").unwrap();
        assert!(store.list_suggestions(Some("new"), 10).unwrap().is_empty());
        let keys = store.existing_suggestion_keys().unwrap();
        assert!(keys.contains(&suggestion_key(
            "recurring_request",
            &["s2".to_string(), "s1".to_string()]
        )));
        assert!(store.set_suggestion_state("g1", "bogus").is_err());

        // The wording never reached `messages`, which is what recall and the
        // memory block read. The one message is the person's task only.
        let messages = store.load_messages("s1").unwrap();
        assert!(messages.iter().all(|m| !m.text().contains("want a flavor")));
    }

    #[test]
    fn work_log_records_feedback_and_keeps_it_out_of_messages() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        store
            .record_work_log(&WorkLogEntry {
                id: "w1".into(),
                session_id: "s1".into(),
                model: "my-finetune".into(),
                prompt: "do the thing".into(),
                answer: "here is the thing".into(),
                tool_calls: vec![WorkLogToolCall {
                    name: "run_command".into(),
                    status: "ok".into(),
                }],
            })
            .unwrap();

        let rows = store.list_work_log(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].answer, "here is the thing");
        assert_eq!(rows[0].tool_calls[0].status, "ok");
        assert!(rows[0].feedback.is_none());

        // A person's thumbs and edit are the only signal, and they are
        // code-validated.
        store
            .set_work_log_feedback("w1", Some("down"), Some("the better thing"))
            .unwrap();
        let rows = store.list_work_log(10).unwrap();
        assert_eq!(rows[0].feedback.as_deref(), Some("down"));
        assert_eq!(rows[0].edited_answer.as_deref(), Some("the better thing"));
        assert!(store
            .set_work_log_feedback("w1", Some("meh"), None)
            .is_err());

        let counts = store.work_log_counts().unwrap();
        assert_eq!(counts.total, 1);
        assert_eq!(counts.thumbs_down, 1);
        assert_eq!(counts.edited, 1);

        // The work-log answer never leaks into `messages`, which is what the
        // recall feed and the memory block read. Nothing was recorded there.
        let messages = store.load_messages("s1").unwrap();
        assert!(messages.is_empty(), "work log must not write messages");
    }

    /// A partial feedback update must not wipe the other signal. The surfaces
    /// send one at a time, so a 👎 after a "better answer" (or the reverse)
    /// must keep both: dropping the edit would destroy a preference pair.
    #[test]
    fn partial_feedback_updates_keep_the_other_signal() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        store
            .record_work_log(&WorkLogEntry {
                id: "w1".into(),
                session_id: "s1".into(),
                model: "m".into(),
                prompt: "do the thing".into(),
                answer: "first answer".into(),
                tool_calls: vec![],
            })
            .unwrap();

        // An edit lands first (a "better answer", no thumb).
        store
            .set_work_log_feedback("w1", None, Some("the better thing"))
            .unwrap();
        // Then a thumbs-down on the same row, with no edit in the call.
        store
            .set_work_log_feedback("w1", Some("down"), None)
            .unwrap();

        let rows = store.list_work_log(10).unwrap();
        assert_eq!(rows[0].feedback.as_deref(), Some("down"));
        assert_eq!(
            rows[0].edited_answer.as_deref(),
            Some("the better thing"),
            "the edit must survive a later thumbs-only update"
        );

        // And the reverse order on a fresh row: thumb first, then edit.
        store
            .record_work_log(&WorkLogEntry {
                id: "w2".into(),
                session_id: "s1".into(),
                model: "m".into(),
                prompt: "again".into(),
                answer: "second answer".into(),
                tool_calls: vec![],
            })
            .unwrap();
        store.set_work_log_feedback("w2", Some("up"), None).unwrap();
        store
            .set_work_log_feedback("w2", None, Some("even better"))
            .unwrap();
        let w2 = store
            .list_work_log(10)
            .unwrap()
            .into_iter()
            .find(|r| r.id == "w2")
            .unwrap();
        assert_eq!(w2.feedback.as_deref(), Some("up"));
        assert_eq!(w2.edited_answer.as_deref(), Some("even better"));
    }

    #[test]
    fn messages_round_trip_with_tool_calls() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        store
            .record_message("s1", 0, &Message::system("sys"))
            .unwrap();
        store.record_message("s1", 1, &Message::user("hi")).unwrap();
        store.record_message("s1", 2, &assistant_call()).unwrap();
        store
            .record_message("s1", 3, &Message::tool_result("c1", "file body"))
            .unwrap();
        let loaded = store.load_messages("s1").unwrap();
        assert_eq!(loaded.len(), 4);
        assert_eq!(loaded[0].role, "system");
        assert_eq!(loaded[2].tool_calls.len(), 1);
        assert_eq!(loaded[2].tool_calls[0].name, "read_file");
        assert_eq!(loaded[2].tool_calls[0].arguments, json!({"path": "a.rs"}));
        assert_eq!(loaded[3].tool_call_id.as_deref(), Some("c1"));
    }

    #[test]
    fn delete_all_takes_every_conversation_and_every_project_label() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_project("p1", "research").unwrap();
        for id in ["s1", "s2"] {
            store.create_session(id, "task", "/repo", "m").unwrap();
            store.record_message(id, 0, &Message::user("hi")).unwrap();
            store.set_session_project(id, Some("p1")).unwrap();
        }

        assert_eq!(store.delete_all().unwrap(), 2);
        assert!(store.sessions().unwrap().is_empty());
        assert!(store.projects().unwrap().is_empty());
        assert_eq!(store.message_count("s1").unwrap(), 0);
        assert!(store.session_status("s1").unwrap().is_none());
    }

    /// Clearing an empty store is not an error and reports honestly.
    #[test]
    fn delete_all_on_an_empty_store_removes_nothing_and_says_so() {
        let mut store = Store::open_in_memory().unwrap();
        assert_eq!(store.delete_all().unwrap(), 0);
    }

    #[test]
    fn an_agent_can_be_chosen_before_a_conversation_has_answered() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        assert_eq!(store.session_agent("s1").unwrap(), None);

        assert_eq!(
            store.set_session_agent("s1", Some("reviewer")).unwrap(),
            SetAgent::Done
        );
        assert_eq!(
            store.session_agent("s1").unwrap().as_deref(),
            Some("reviewer")
        );
        assert_eq!(
            store.sessions().unwrap()[0].agent.as_deref(),
            Some("reviewer")
        );

        // Still free to change, and to clear.
        assert_eq!(store.set_session_agent("s1", None).unwrap(), SetAgent::Done);
        assert_eq!(store.session_agent("s1").unwrap(), None);
    }

    /// The lock. A transcript whose first half ran under one system prompt
    /// and tool set and whose second half ran under another is one nobody
    /// can read back honestly.
    #[test]
    fn an_agent_is_locked_once_the_conversation_has_an_answer() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        store.record_message("s1", 0, &Message::user("hi")).unwrap();
        store.set_session_agent("s1", Some("reviewer")).unwrap();

        store
            .record_message("s1", 1, &Message::assistant("here you go"))
            .unwrap();

        assert_eq!(
            store.set_session_agent("s1", Some("builder")).unwrap(),
            SetAgent::Locked
        );
        assert_eq!(
            store.session_agent("s1").unwrap().as_deref(),
            Some("reviewer"),
            "a locked conversation changed agent anyway"
        );
    }

    /// A turn that only called a tool has not answered. Locking there would
    /// mean a conversation whose first turn was a file read could never
    /// have its agent set.
    #[test]
    fn a_turn_that_only_called_a_tool_does_not_lock_the_agent() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        store.record_message("s1", 0, &Message::user("hi")).unwrap();
        store.record_message("s1", 1, &assistant_call()).unwrap();
        store
            .record_message("s1", 2, &Message::tool_result("c1", "file body"))
            .unwrap();

        assert_eq!(
            store.set_session_agent("s1", Some("reviewer")).unwrap(),
            SetAgent::Done
        );
    }

    #[test]
    fn setting_an_agent_on_a_conversation_that_is_not_there_says_so() {
        let mut store = Store::open_in_memory().unwrap();
        assert_eq!(
            store.set_session_agent("nope", Some("reviewer")).unwrap(),
            SetAgent::NoSuchSession
        );
    }

    /// Branching is how a person changes agent, so the branch has to carry
    /// the agent or the answer to "locked, branch it" is a lie.
    #[test]
    fn a_branch_keeps_the_agent_the_conversation_was_running_under() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        store.record_message("s1", 0, &Message::user("hi")).unwrap();
        store.set_session_agent("s1", Some("reviewer")).unwrap();
        store
            .record_message("s1", 1, &Message::assistant("an answer"))
            .unwrap();

        assert!(store.branch_session("s1", 1, "s2").unwrap());
        assert_eq!(
            store.session_agent("s2").unwrap().as_deref(),
            Some("reviewer")
        );
    }

    #[test]
    fn delete_session_removes_the_row_and_everything_recorded_under_it() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        store.record_message("s1", 0, &Message::user("hi")).unwrap();
        store
            .record_message(
                "s1",
                1,
                &Message::user_multimodal(vec![
                    ContentPart::Text("look".into()),
                    ContentPart::Image {
                        data: vec![0xFF, 0xD8, 0xFF, 0xE0],
                        mime_type: "image/jpeg".into(),
                    },
                ]),
            )
            .unwrap();
        store
            .record_change(
                "s1",
                2,
                &FileChange {
                    path: "a.rs".into(),
                    before: None,
                    after: "fn main() {}".into(),
                },
            )
            .unwrap();

        assert!(store.delete_session("s1").unwrap());

        assert!(store.sessions().unwrap().is_empty());
        assert!(store.load_messages("s1").unwrap().is_empty());
        assert_eq!(store.change_count("s1").unwrap(), 0);
        let images: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM message_images WHERE session_id = 's1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(images, 0);
    }

    /// A branch is the conversation up to the chosen answer and nothing past
    /// it: the messages seq for seq with their images and tool calls, the
    /// session row verbatim, and never the file changes. The tool-only turn
    /// is not an answer, so answer 1 is the first message with text.
    #[test]
    fn branch_session_copies_the_prefix_and_leaves_the_changes_behind() {
        let mut store = Store::open_in_memory().unwrap();
        store
            .create_session_with_reasoning_mode(
                "s1",
                "look at a.rs",
                "/repo",
                "m",
                Some(crate::reasoning::ReasoningMode::High),
            )
            .unwrap();
        store.set_display_title("s1", "A look at a.rs").unwrap();
        store
            .record_message("s1", 0, &Message::system("sys"))
            .unwrap();
        store
            .record_message(
                "s1",
                1,
                &Message::user_multimodal(vec![
                    ContentPart::Text("look".into()),
                    ContentPart::Image {
                        data: vec![0xFF, 0xD8, 0xFF, 0xE0],
                        mime_type: "image/jpeg".into(),
                    },
                    ContentPart::File {
                        path: "scratch/attachments/a.jpg".into(),
                    },
                ]),
            )
            .unwrap();
        store.record_message("s1", 2, &assistant_call()).unwrap();
        store
            .record_message("s1", 3, &Message::tool_result("c1", "file body"))
            .unwrap();
        store
            .record_message("s1", 4, &Message::assistant("First answer."))
            .unwrap();
        store
            .record_message("s1", 5, &Message::user("more"))
            .unwrap();
        store
            .record_message("s1", 6, &Message::assistant("Second answer."))
            .unwrap();
        store
            .record_change(
                "s1",
                4,
                &FileChange {
                    path: "a.rs".into(),
                    before: None,
                    after: "fn main() {}".into(),
                },
            )
            .unwrap();

        assert!(store.branch_session("s1", 1, "s2").unwrap());

        let copied = store.load_message_records("s2").unwrap();
        let roles: Vec<&str> = copied.iter().map(|r| r.message.role.as_str()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool", "assistant"]);
        assert!(copied[1].message.has_images());
        assert_eq!(
            copied[1].message.attached_paths().collect::<Vec<_>>(),
            ["scratch/attachments/a.jpg"]
        );
        assert_eq!(copied[2].message.tool_calls[0].name, "read_file");
        assert_eq!(copied[4].message.text(), "First answer.");
        let seqs: Vec<i64> = store
            .conn
            .prepare("SELECT seq FROM messages WHERE session_id = 's2' ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(seqs, [0, 1, 2, 3, 4]);
        assert_eq!(store.change_count("s2").unwrap(), 0);
        let row = store
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == "s2")
            .unwrap();
        assert_eq!(row.task, "look at a.rs");
        assert_eq!(row.display_title.as_deref(), Some("A look at a.rs"));
        assert_eq!(row.status, "running");
        assert_eq!(
            store.session_reasoning_mode("s2").unwrap(),
            Some(crate::reasoning::ReasoningMode::High)
        );

        // The source is as it was.
        assert_eq!(store.message_count("s1").unwrap(), 7);
        assert_eq!(store.change_count("s1").unwrap(), 1);

        // The last answer takes everything; one past it takes nothing.
        assert!(store.branch_session("s1", 2, "s3").unwrap());
        assert_eq!(store.message_count("s3").unwrap(), 7);
        assert!(!store.branch_session("s1", 3, "s4").unwrap());
        assert_eq!(store.session_status("s4").unwrap(), None);
        assert!(!store.branch_session("never", 1, "s5").unwrap());
    }

    /// A caller tells "deleted" from "never existed" by the return value, so
    /// the API layer can answer 404 rather than a false 204.
    #[test]
    fn delete_session_says_whether_anything_was_there() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(!store.delete_session("never-existed").unwrap());
    }

    #[test]
    fn open_creates_session_indexes_even_on_old_databases() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        create_pre_reasoning_mode_db(&path);

        let store = Store::open_at(&path).unwrap();

        let count: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        // messages, file_changes, message_images, suggestions, and rl_work_log.
        assert_eq!(count, 5);
    }

    #[test]
    fn opens_and_migrates_pre_reasoning_mode_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        create_pre_reasoning_mode_db(&path);

        let mut store = Store::open_at(&path).unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        let message = Message::assistant("response");
        let metadata = MessageMetadata {
            requested_reasoning_mode: Some(crate::reasoning::ReasoningMode::Low),
            provider_reasoning_parameters: Some(json!({"reasoning_effort": "low"})),
            reasoning_parameters_sent: Some(true),
            reasoning_content_available: Some(false),
            actual_reasoning_tokens: Some(7),
        };
        store
            .record_message_with_metadata("s1", 0, &message, &metadata)
            .unwrap();

        let loaded = store.load_message_records("s1").unwrap();
        assert_eq!(loaded[0].metadata.actual_reasoning_tokens, Some(7));
    }

    #[test]
    fn concurrent_opens_serialize_pre_reasoning_mode_migration() {
        const OPENERS: usize = 8;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        create_pre_reasoning_mode_db(&path);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(OPENERS));
        let handles: Vec<_> = (0..OPENERS)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    Store::open_at(&path).map(drop)
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap().unwrap();
        }

        let mut store = Store::open_at(&path).unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        let message = Message::assistant("response");
        let metadata = MessageMetadata {
            requested_reasoning_mode: Some(crate::reasoning::ReasoningMode::High),
            ..MessageMetadata::default()
        };
        store
            .record_message_with_metadata("s1", 0, &message, &metadata)
            .unwrap();
        assert_eq!(
            store.load_message_records("s1").unwrap()[0]
                .metadata
                .requested_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::High)
        );
    }

    #[test]
    fn migration_propagates_non_duplicate_alter_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        create_pre_reasoning_mode_db(&path);
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();

        assert!(Store::init(conn).is_err());
    }

    /// The oldest schema this store has ever written has no
    /// `display_title`, and a person with such a database must be able to
    /// open it, keep using it, and get titles from then on.
    #[test]
    fn a_database_written_before_display_titles_gains_the_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        create_pre_reasoning_mode_db(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, task, repo, model, status, created, updated) \
             VALUES ('old', 'hello', '/r', 'm', 'done', 1, 1)",
            [],
        )
        .unwrap();
        drop(conn);

        let store = Store::open_at(&path).unwrap();

        // The session that was already there survives, with no title.
        let existing = &store.sessions().unwrap()[0];
        assert_eq!(existing.task, "hello");
        assert_eq!(existing.display_title, None);

        store.set_display_title("old", "A greeting").unwrap();
        assert_eq!(
            store.display_title("old").unwrap().as_deref(),
            Some("A greeting")
        );
    }

    #[test]
    fn a_new_session_has_no_display_title() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("s1", "hello", "/r", "m").unwrap();
        assert_eq!(store.display_title("s1").unwrap(), None);
        assert_eq!(store.sessions().unwrap()[0].display_title, None);
    }

    /// The regression test for the whole reason `display_title` exists. A
    /// generated title must leave `task` exactly as the user typed it,
    /// because the recall feed reads `task` and quotes it to a model.
    #[test]
    fn a_display_title_leaves_the_verbatim_task_alone() {
        let store = Store::open_in_memory().unwrap();
        store
            .create_session(
                "s1",
                "read erbga/src/lib.rs and tell me what it does",
                "/r",
                "m",
            )
            .unwrap();
        store
            .set_display_title("s1", "ERBGA library walkthrough")
            .unwrap();

        let row = &store.sessions().unwrap()[0];
        assert_eq!(row.task, "read erbga/src/lib.rs and tell me what it does");
        assert_eq!(
            row.display_title.as_deref(),
            Some("ERBGA library walkthrough")
        );
    }

    /// A title arriving is not the conversation moving. `updated` is what
    /// recall dates an excerpt by and what `latest_session` resumes on.
    #[test]
    fn a_display_title_does_not_move_the_conversations_clock() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("s1", "hello", "/r", "m").unwrap();
        let before = store.sessions().unwrap()[0].updated;
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.set_display_title("s1", "A greeting").unwrap();
        assert_eq!(store.sessions().unwrap()[0].updated, before);
    }

    #[test]
    fn latest_session_picks_most_recent() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("a", "first", "/r", "m").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.create_session("b", "second", "/r", "m").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.set_status("b", "done").unwrap();
        assert_eq!(store.latest_session().unwrap().unwrap().id, "b");
    }

    #[test]
    fn session_status_retrieves_correct_status() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        assert_eq!(
            store.session_status("s1").unwrap(),
            Some("running".to_string())
        );
        store.set_status("s1", "done").unwrap();
        assert_eq!(
            store.session_status("s1").unwrap(),
            Some("done".to_string())
        );
        assert_eq!(store.session_status("nonexistent").unwrap(), None);
    }

    #[test]
    fn changes_persist_and_take_last_pops_in_reverse() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("s1", "t", "/r", "m").unwrap();
        store
            .record_change(
                "s1",
                0,
                &FileChange {
                    path: "a".into(),
                    before: None,
                    after: "x".into(),
                },
            )
            .unwrap();
        store
            .record_change(
                "s1",
                1,
                &FileChange {
                    path: "b".into(),
                    before: Some("old".into()),
                    after: "new".into(),
                },
            )
            .unwrap();
        assert_eq!(store.change_count("s1").unwrap(), 2);
        let last = store.take_last_change("s1").unwrap().unwrap();
        assert_eq!(last.path, "b");
        assert_eq!(last.before.as_deref(), Some("old"));
        assert_eq!(store.change_count("s1").unwrap(), 1);
        let first = store.take_last_change("s1").unwrap().unwrap();
        assert_eq!(first.path, "a");
        assert!(store.take_last_change("s1").unwrap().is_none());
    }

    #[test]
    fn summary_labels_created_and_modified() {
        let changes = vec![
            FileChange {
                path: "new.rs".into(),
                before: None,
                after: "a\nb\n".into(),
            },
            FileChange {
                path: "old.rs".into(),
                before: Some("a\n".into()),
                after: "a\nb\nc\n".into(),
            },
        ];
        let s = render_change_summary(&changes);
        assert!(s.contains("created   new.rs"));
        assert!(s.contains("modified  old.rs"));
    }

    #[test]
    fn empty_summary_is_explicit() {
        assert_eq!(render_change_summary(&[]), "no recorded changes");
    }

    #[test]
    fn messages_round_trip_with_reasoning_content() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        let mut m = Message::assistant("response");
        m.reasoning_content = Some("thinking trace".to_string());
        store.record_message("s1", 0, &m).unwrap();
        let loaded = store.load_messages("s1").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].reasoning_content,
            Some("thinking trace".to_string())
        );
    }

    #[test]
    fn messages_round_trip_with_reasoning_metadata() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "task", "/repo", "m").unwrap();
        let m = Message::assistant("response");
        let metadata = MessageMetadata {
            requested_reasoning_mode: Some(crate::reasoning::ReasoningMode::Low),
            provider_reasoning_parameters: Some(json!({"reasoning_effort": "low"})),
            reasoning_parameters_sent: Some(true),
            reasoning_content_available: Some(false),
            actual_reasoning_tokens: Some(9),
        };
        store
            .record_message_with_metadata("s1", 0, &m, &metadata)
            .unwrap();
        let loaded = store.load_message_records("s1").unwrap();
        let loaded = &loaded[0].metadata;
        assert_eq!(
            loaded.requested_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::Low)
        );
        assert_eq!(loaded.actual_reasoning_tokens, Some(9));
        assert_eq!(loaded.reasoning_parameters_sent, Some(true));
        assert_eq!(loaded.reasoning_content_available, Some(false));
        assert_eq!(
            loaded.provider_reasoning_parameters,
            Some(json!({"reasoning_effort": "low"}))
        );
    }

    #[test]
    fn session_reasoning_mode_round_trips() {
        let store = Store::open_in_memory().unwrap();
        store
            .create_session_with_reasoning_mode(
                "s1",
                "chat",
                "/repo",
                "m",
                Some(crate::reasoning::ReasoningMode::High),
            )
            .unwrap();
        assert_eq!(
            store.session_reasoning_mode("s1").unwrap(),
            Some(crate::reasoning::ReasoningMode::High)
        );
    }

    #[test]
    fn image_message_round_trips_through_storage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("img.db");
        let mut store = Store::open_at(&path).unwrap();
        store.create_session("s1", "t", "/r", "m").unwrap();

        let msg = Message::user_multimodal(vec![
            ContentPart::Text("describe this".into()),
            ContentPart::Image {
                data: vec![0xFF, 0xD8, 0xFF, 0xE0],
                mime_type: "image/jpeg".into(),
            },
        ]);
        store
            .record_message_with_metadata("s1", 0, &msg, &MessageMetadata::default())
            .unwrap();

        let loaded = Store::open_at(&path)
            .unwrap()
            .load_message_records("s1")
            .unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].message.text(), "describe this");
        assert!(loaded[0].message.has_images());
    }

    /// The path is kept beside the message, never in the words the person is
    /// recorded as having said: recall and memory quote those.
    #[test]
    fn an_attached_file_round_trips_and_stays_out_of_the_stored_words() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "t", "/r", "m").unwrap();
        let msg = Message::user_multimodal(vec![
            ContentPart::Text("read this".into()),
            ContentPart::File {
                path: "scratch/attachments/a.pdf".into(),
            },
            ContentPart::File {
                path: "scratch/attachments/b.jpg".into(),
            },
            ContentPart::Image {
                data: vec![0xFF, 0xD8, 0xFF, 0xE0],
                mime_type: "image/jpeg".into(),
            },
        ]);
        store.record_message("s1", 0, &msg).unwrap();

        let words: String = store
            .conn
            .query_row("SELECT content FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(words, "read this");
        assert_eq!(
            store.load_message_records("s1").unwrap()[0].message.content,
            msg.content
        );

        store.delete_session("s1").unwrap();
        let left: i64 = store
            .conn
            .query_row("SELECT count(*) FROM message_attachments", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn compress_for_storage_passes_through_small_jpeg() {
        let small_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let (result, mime) = super::compress_for_storage(&small_jpeg, "image/jpeg");
        assert_eq!(result, small_jpeg);
        assert_eq!(mime, "image/jpeg");
    }

    #[test]
    fn session_reasoning_mode_can_be_cleared() {
        let store = Store::open_in_memory().unwrap();
        store
            .create_session_with_reasoning_mode(
                "s1",
                "chat",
                "/repo",
                "m",
                Some(crate::reasoning::ReasoningMode::Low),
            )
            .unwrap();
        store.set_session_reasoning_mode("s1", None).unwrap();
        assert_eq!(store.session_reasoning_mode("s1").unwrap(), None);
    }

    fn a_compaction(boundary_seq: i64) -> Compaction {
        Compaction {
            id: 0,
            boundary_seq,
            summary: "## All user messages\n1. write hello.txt".to_string(),
            focus: None,
            model: "m".to_string(),
            tokens_before: 9000,
            tokens_after: 1200,
            manual: false,
            created: 0,
        }
    }

    #[test]
    fn compactions_are_numbered_per_session_from_one() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store.create_session("s2", "ask", "/r", "m").unwrap();

        assert_eq!(store.record_compaction("s1", &a_compaction(4)).unwrap(), 1);
        assert_eq!(store.record_compaction("s1", &a_compaction(9)).unwrap(), 2);
        // A second session starts its own numbering, which is what lets a
        // branch carry its parent's ids without renumbering.
        assert_eq!(store.record_compaction("s2", &a_compaction(2)).unwrap(), 1);

        let ids: Vec<i64> = store
            .compactions("s1")
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec![1, 2]);
    }

    #[test]
    fn the_latest_compaction_is_the_newest_one_recorded() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        assert_eq!(store.latest_compaction("s1").unwrap(), None);

        store.record_compaction("s1", &a_compaction(4)).unwrap();
        store
            .record_compaction(
                "s1",
                &Compaction {
                    focus: Some("keep the SQL schema".to_string()),
                    manual: true,
                    ..a_compaction(9)
                },
            )
            .unwrap();

        let latest = store.latest_compaction("s1").unwrap().unwrap();
        assert_eq!(latest.id, 2);
        assert_eq!(latest.boundary_seq, 9);
        assert_eq!(latest.focus.as_deref(), Some("keep the SQL schema"));
        assert!(latest.manual);
        assert!(latest.created > 0, "a compaction records when it happened");
    }

    /// Compaction writes to its own table and nothing else. The transcript
    /// on disk is what was said, and that does not change because the
    /// request got shorter.
    #[test]
    fn recording_a_compaction_leaves_every_message_where_it_was() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store
            .record_message("s1", 0, &Message::user("write hello.txt"))
            .unwrap();
        store
            .record_message("s1", 1, &Message::assistant("Done."))
            .unwrap();

        store.record_compaction("s1", &a_compaction(1)).unwrap();

        let texts: Vec<String> = store
            .load_messages("s1")
            .unwrap()
            .iter()
            .map(|m| m.text().into_owned())
            .collect();
        assert_eq!(texts, vec!["write hello.txt", "Done."]);
    }

    #[test]
    fn deleting_a_session_takes_its_compactions_with_it() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store.record_compaction("s1", &a_compaction(4)).unwrap();

        assert!(store.delete_session("s1").unwrap());
        assert!(store.compactions("s1").unwrap().is_empty());
    }

    /// A branch copies the compactions inside the prefix it took and none
    /// past it. One past it would claim to summarize messages the branch
    /// does not have.
    #[test]
    fn a_branch_carries_the_compactions_inside_its_prefix() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        for (seq, message) in [
            (0, Message::user("one")),
            (1, Message::assistant("first answer")),
            (2, Message::user("two")),
            (3, Message::assistant("second answer")),
        ] {
            store.record_message("s1", seq, &message).unwrap();
        }
        store.record_compaction("s1", &a_compaction(1)).unwrap();
        store.record_compaction("s1", &a_compaction(3)).unwrap();

        assert!(store.branch_session("s1", 1, "s2").unwrap());
        let boundaries: Vec<i64> = store
            .compactions("s2")
            .unwrap()
            .into_iter()
            .map(|c| c.boundary_seq)
            .collect();
        assert_eq!(boundaries, vec![1]);
    }

    #[test]
    fn sessions_lists_every_session_newest_first() {
        let store = Store::open_in_memory().unwrap();
        store.create_session("a", "first task", "/r", "m").unwrap();
        store.create_session("b", "second task", "/r", "m").unwrap();
        let ids: Vec<String> = store
            .sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["b".to_string(), "a".to_string()]);
    }

    fn project_of(store: &Store, id: &str) -> Option<String> {
        store
            .sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == id)
            .unwrap()
            .project_id
    }

    #[test]
    fn a_connection_is_stored_and_a_branch_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open_at(&dir.path().join("s.db")).unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        assert_eq!(store.session_connection("s1").unwrap(), (None, None));
        assert!(store
            .set_session_connection("s1", Some("home-ollama"), Some("qwen3:32b"))
            .unwrap());
        store.record_message("s1", 0, &Message::user("hi")).unwrap();
        store
            .record_message("s1", 1, &Message::assistant("hello"))
            .unwrap();
        assert!(store.branch_session("s1", 1, "s2").unwrap());
        let want = (
            Some("home-ollama".to_string()),
            Some("qwen3:32b".to_string()),
        );
        assert_eq!(store.session_connection("s1").unwrap(), want);
        assert_eq!(store.session_connection("s2").unwrap(), want);
        assert!(!store.set_session_connection("nope", None, None).unwrap());
    }

    #[test]
    fn a_database_without_project_id_gets_it_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        create_pre_reasoning_mode_db(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, task, repo, model, status, created, updated) \
                 VALUES ('s1', 'ask', '/r', 'm', 'running', 1, 1)",
                [],
            )
            .unwrap();
        }
        let store = Store::open_at(&path).unwrap();
        assert_eq!(project_of(&store, "s1"), None);
    }

    #[test]
    fn a_session_can_be_filed_under_a_project_and_taken_back_out() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store.create_project("p1", "Kitchen rebuild").unwrap();

        assert_eq!(
            store.set_session_project("s1", Some("p1")).unwrap(),
            SetProject::Done
        );
        assert_eq!(project_of(&store, "s1"), Some("p1".to_string()));

        assert_eq!(
            store.set_session_project("s1", None).unwrap(),
            SetProject::Done
        );
        assert_eq!(project_of(&store, "s1"), None);
    }

    #[test]
    fn projects_come_back_oldest_first() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_project("p1", "First").unwrap();
        store.create_project("p2", "Second").unwrap();
        let names: Vec<String> = store
            .projects()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, vec!["First".to_string(), "Second".to_string()]);
    }

    #[test]
    fn deleting_a_project_unfiles_its_conversations_and_deletes_none() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store.create_project("p1", "Kitchen rebuild").unwrap();
        store.set_session_project("s1", Some("p1")).unwrap();

        assert!(store.delete_project("p1").unwrap());
        assert!(store.projects().unwrap().is_empty());
        // The conversation is still there, and it is no longer filed.
        assert_eq!(project_of(&store, "s1"), None);
        assert_eq!(store.sessions().unwrap().len(), 1);
    }

    #[test]
    fn one_session_answers_for_its_own_project_and_a_project_for_its_sessions() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store.create_session("s2", "ask", "/r", "m").unwrap();
        store.create_session("s3", "ask", "/r", "m").unwrap();
        store.create_project("p1", "Kitchen rebuild").unwrap();
        store.set_session_project("s1", Some("p1")).unwrap();
        store.set_session_project("s3", Some("p1")).unwrap();

        assert_eq!(store.session_project("s1").unwrap(), Some("p1".to_string()));
        // Filed under nothing and never heard of both read as no project.
        assert_eq!(store.session_project("s2").unwrap(), None);
        assert_eq!(store.session_project("nope").unwrap(), None);

        let mut in_project = store.sessions_in_project("p1").unwrap();
        in_project.sort();
        assert_eq!(in_project, vec!["s1".to_string(), "s3".to_string()]);
        assert!(store.sessions_in_project("p2").unwrap().is_empty());
    }

    #[test]
    fn deleting_a_project_that_is_not_there_says_so() {
        let mut store = Store::open_in_memory().unwrap();
        assert!(!store.delete_project("nope").unwrap());
    }

    #[test]
    fn moving_into_an_unknown_project_changes_nothing() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store.create_project("p1", "Kitchen rebuild").unwrap();
        store.set_session_project("s1", Some("p1")).unwrap();

        assert_eq!(
            store.set_session_project("s1", Some("ghost")).unwrap(),
            SetProject::NoSuchProject
        );
        assert_eq!(project_of(&store, "s1"), Some("p1".to_string()));
    }

    #[test]
    fn moving_a_session_that_is_not_there_says_so() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_project("p1", "Kitchen rebuild").unwrap();
        assert_eq!(
            store.set_session_project("ghost", Some("p1")).unwrap(),
            SetProject::NoSuchSession
        );
    }

    #[test]
    fn a_branch_lands_in_its_parents_project() {
        let mut store = Store::open_in_memory().unwrap();
        store.create_session("s1", "ask", "/r", "m").unwrap();
        store.create_project("p1", "Kitchen rebuild").unwrap();
        store.set_session_project("s1", Some("p1")).unwrap();
        store
            .record_message("s1", 0, &Message::user("ask"))
            .unwrap();
        store
            .record_message("s1", 1, &Message::assistant("answered"))
            .unwrap();

        assert!(store.branch_session("s1", 1, "s2").unwrap());
        assert_eq!(project_of(&store, "s2"), Some("p1".to_string()));
    }
}
