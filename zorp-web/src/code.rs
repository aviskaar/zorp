//! Code Intelligence from the browser (#362, ADR 0154).
//!
//! The routes under `/api/code` index the chosen workspace with
//! `zorp-code-intel` and answer questions from that index: which files and
//! symbols there are, who calls what, which modules import a module, and
//! what a change could reach. They are registered in every build and answer
//! 501 without the `code` feature, so the page can say why the view is off.
//!
//! Four rules hold here, and the tests in `tests/code.rs` pin each one.
//!
//! - **Nothing writes into the workspace.** The index file is checked
//!   against the workspace before it or its directory is created, and the
//!   crate refuses again before a refresh. The one route that deletes
//!   anything deletes `code.db` and only that.
//! - **A path from a URL is checked after canonicalization**, the way
//!   `artifacts::resolve` checks it, and then must also be a file the index
//!   read. A symlink out of the workspace is refused, and so is a secret
//!   that happens to sit inside it.
//! - **A symbol id is a lookup key.** It is checked for its format before
//!   anything reads it and is never joined onto a path. An id from another
//!   workspace's index is not found here.
//! - **A person starts an index.** `POST /api/code/index` is the only start,
//!   and no model tool reaches any of this (`no_tool_starts_a_code_index`).

#![cfg_attr(not(feature = "code"), allow(dead_code))]

use crate::state::AppState;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use std::sync::Mutex;

/// What the routes answer in a build without the feature.
pub const ABSENT: &str =
    "this server was built without the `code` feature, so code intelligence is off";

/// The one index run this server may have going, and how the last one ended.
#[derive(Default)]
pub struct IndexJob {
    state: Mutex<JobState>,
}

#[derive(Default, Clone)]
struct JobState {
    running: bool,
    root: Option<String>,
    seen: usize,
    indexed: usize,
    last: Option<Last>,
}

#[derive(Clone)]
struct Last {
    root: String,
    finished_at: i64,
    report: Option<serde_json::Value>,
    error: Option<String>,
}

impl IndexJob {
    pub fn running(&self) -> bool {
        self.state.lock().unwrap().running
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Delete the code index, every workspace's at once. In every build, like
/// the search index's delete: a server without the feature still has the
/// file if an earlier build made one, and `GET /api/data` lists it.
pub async fn delete_index(State(state): State<AppState>) -> Response {
    if state.code_index.running() {
        return (
            StatusCode::CONFLICT,
            "an index is being built; delete it once that finishes",
        )
            .into_response();
    }
    match tokio::task::spawn_blocking(zorp_agent::state::delete_code_index).await {
        Ok(Ok(cleared)) => axum::Json(serde_json::json!({
            "removed": cleared
                .removed
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>(),
        }))
        .into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "deleting the code index crashed",
        )
            .into_response(),
    }
}

#[cfg(not(feature = "code"))]
mod handlers {
    use super::*;

    fn absent() -> Response {
        (StatusCode::NOT_IMPLEMENTED, ABSENT).into_response()
    }

    pub async fn start_index() -> Response {
        absent()
    }
    pub async fn index_status() -> Response {
        absent()
    }
    pub async fn files() -> Response {
        absent()
    }
    pub async fn file() -> Response {
        absent()
    }
    pub async fn symbols() -> Response {
        absent()
    }
    pub async fn symbol() -> Response {
        absent()
    }
    pub async fn callers() -> Response {
        absent()
    }
    pub async fn callees() -> Response {
        absent()
    }
    pub async fn importers() -> Response {
        absent()
    }
    pub async fn impact() -> Response {
        absent()
    }
}

#[cfg(feature = "code")]
// A refusal is an axum `Response`, returned early through `?`. Boxing it
// would buy nothing on a path that ends the request.
#[allow(clippy::result_large_err)]
mod handlers {
    use super::*;
    use axum::extract::{Path, Query};
    use serde::Deserialize;
    use serde_json::{json, Value};
    use std::path::PathBuf;
    use zorp_code_intel::{
        Edge, Impact, Index, Link, Page, Problem, SymbolId, SymbolKind, SymbolQuery, SymbolRow,
    };

    #[derive(Deserialize)]
    pub struct FileQuery {
        path: Option<String>,
    }

    #[derive(Deserialize)]
    pub struct SymbolsQuery {
        q: Option<String>,
        path: Option<String>,
        kind: Option<String>,
        limit: Option<usize>,
    }

    #[derive(Deserialize)]
    pub struct LimitQuery {
        limit: Option<usize>,
    }

    #[derive(Deserialize)]
    pub struct ImpactQuery {
        depth: Option<usize>,
    }

    /// The most files `GET /api/code/files` lists before saying it stopped.
    const MAX_FILES: usize = 5000;
    /// The most rows any one listing returns, whatever is asked.
    const MAX_LIMIT: usize = 1000;
    const NOT_INDEXED: &str = "this workspace has not been indexed yet; press Index";

    fn refuse(status: StatusCode, msg: impl Into<String>) -> Response {
        (status, msg.into()).into_response()
    }

    fn root(state: &AppState) -> Result<PathBuf, Response> {
        state
            .workspace_root()
            .and_then(|r| r.canonicalize().ok())
            .ok_or_else(|| refuse(StatusCode::CONFLICT, crate::workspace::NO_WORKSPACE))
    }

    /// The index, if one has been built. A read never creates the file.
    fn open() -> Result<Index, Response> {
        let db = zorp_agent::state::code_index_path();
        if !db.exists() {
            return Err(refuse(StatusCode::NOT_FOUND, NOT_INDEXED));
        }
        Index::open(&db).map_err(|e| refuse(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    }

    fn id(raw: &str) -> Result<SymbolId, Response> {
        SymbolId::parse(raw).map_err(|_| refuse(StatusCode::BAD_REQUEST, "not a symbol id"))
    }

    fn internal(e: impl std::fmt::Display) -> Response {
        refuse(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }

    /// Run a blocking read against the index for the current workspace.
    async fn read<F>(state: AppState, f: F) -> Response
    where
        F: FnOnce(&Index, &std::path::Path) -> Result<Value, Response> + Send + 'static,
    {
        let root = match root(&state) {
            Ok(r) => r,
            Err(r) => return r,
        };
        match tokio::task::spawn_blocking(move || {
            let index = open()?;
            f(&index, &root)
        })
        .await
        {
            Ok(Ok(v)) => axum::Json(v).into_response(),
            Ok(Err(r)) => r,
            Err(e) => internal(e),
        }
    }

    fn symbol_json(s: &SymbolRow) -> Value {
        json!({
            "id": s.id.as_str(),
            "path": s.path,
            "language": s.language.as_str(),
            "kind": s.kind.as_str(),
            "name": s.name,
            "qualified_name": s.qualified_name,
            "container": s.container,
            "signature": s.signature,
            "start_line": s.start_line,
            "end_line": s.end_line,
        })
    }

    fn edge_json(e: &Edge) -> Value {
        json!({
            "kind": e.kind.as_str(),
            "resolution": e.resolution.as_str(),
            "reason": e.reason.map(|r| r.as_str()),
            "written": e.written,
            "path": e.path,
            "line": e.line,
            "column": e.column,
        })
    }

    fn links_json(page: Page<Link>) -> Value {
        json!({
            "rows": page.rows.iter().map(|l| json!({
                "symbol": l.symbol.as_ref().map(symbol_json),
                "edge": edge_json(&l.edge),
            })).collect::<Vec<_>>(),
            "truncated": page.truncated,
        })
    }

    fn impact_json(i: Impact) -> Value {
        json!({
            "depth": i.depth,
            "truncated": i.truncated,
            "paths": i.paths.iter().map(|p| json!({
                "certainty": p.certainty.as_str(),
                "hops": p.hops.iter().map(|h| json!({
                    "symbol": symbol_json(&h.symbol),
                    "edge": edge_json(&h.edge),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    fn problem_json(p: &Problem) -> Value {
        json!({"path": p.path, "kind": p.kind.as_str(), "detail": p.detail})
    }

    pub async fn start_index(State(state): State<AppState>) -> Response {
        let root = match root(&state) {
            Ok(r) => r,
            Err(r) => return r,
        };
        let db = zorp_agent::state::code_index_path();
        // Before anything is created: an index file inside the workspace
        // would be this feature writing into the tree it reads.
        if let Err(e) = zorp_code_intel::check_location(&db, &root) {
            return refuse(StatusCode::CONFLICT, e.to_string());
        }
        {
            let mut job = state.code_index.state.lock().unwrap();
            if job.running {
                return refuse(StatusCode::CONFLICT, "an index is already being built");
            }
            job.running = true;
            job.root = Some(root.display().to_string());
            job.seen = 0;
            job.indexed = 0;
        }
        let job = state.code_index.clone();
        let root_text = root.display().to_string();
        let started_root = root_text.clone();
        tokio::task::spawn_blocking(move || {
            let outcome = (|| {
                if let Some(dir) = db.parent().filter(|d| !d.as_os_str().is_empty()) {
                    std::fs::create_dir_all(dir)?;
                }
                let mut index = Index::open(&db).map_err(std::io::Error::other)?;
                index
                    .refresh(&root, |p| {
                        let mut s = job.state.lock().unwrap();
                        s.seen = p.seen;
                        s.indexed = p.indexed;
                    })
                    .map_err(std::io::Error::other)
            })();
            let mut s = job.state.lock().unwrap();
            s.running = false;
            s.last = Some(match outcome {
                Ok(r) => Last {
                    root: root_text,
                    finished_at: now(),
                    report: Some(json!({
                        "seen": r.seen,
                        "indexed": r.indexed,
                        "unchanged": r.unchanged,
                        "removed": r.removed,
                        "problems": r.problems,
                        "resolved": r.resolved,
                    })),
                    error: None,
                },
                Err(e) => Last {
                    root: root_text,
                    finished_at: now(),
                    report: None,
                    error: Some(e.to_string()),
                },
            });
        });
        (
            StatusCode::ACCEPTED,
            axum::Json(json!({"started": true, "root": started_root})),
        )
            .into_response()
    }

    pub async fn index_status(State(state): State<AppState>) -> Response {
        let root = match root(&state) {
            Ok(r) => r,
            Err(r) => return r,
        };
        let job = state.code_index.state.lock().unwrap().clone();
        let root_text = root.display().to_string();
        let index = tokio::task::spawn_blocking(move || {
            let db = zorp_agent::state::code_index_path();
            if !db.exists() {
                return Ok::<_, String>(None);
            }
            let index = Index::open(&db).map_err(|e| e.to_string())?;
            let Some(status) = index.status(&root).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let problems = index.problems(&root).map_err(|e| e.to_string())?;
            Ok(Some((status, problems)))
        })
        .await;
        let (index, problems, problems_truncated, error) = match index {
            Ok(Ok(Some((s, p)))) => {
                let truncated = p.len() > zorp_code_intel::DEFAULT_LIMIT;
                (
                    json!({
                        "refreshed_at": s.refreshed_at,
                        "files": s.files,
                        "symbols": s.symbols,
                        "raw_edges": s.raw_edges,
                        "edges": s.edges,
                        "problems": s.problems,
                    }),
                    p.iter()
                        .take(zorp_code_intel::DEFAULT_LIMIT)
                        .map(problem_json)
                        .collect::<Vec<_>>(),
                    truncated,
                    None,
                )
            }
            Ok(Ok(None)) => (Value::Null, Vec::new(), false, None),
            Ok(Err(e)) => (Value::Null, Vec::new(), false, Some(e)),
            Err(e) => (Value::Null, Vec::new(), false, Some(e.to_string())),
        };
        // A run for another workspace is still a run: this one has to wait.
        let last = job.last.as_ref().filter(|l| l.root == root_text);
        axum::Json(json!({
            "workspace": root_text,
            "running": job.running,
            "running_root": if job.running { job.root.clone() } else { None },
            "progress": {"seen": job.seen, "indexed": job.indexed},
            "last": last.map(|l| json!({
                "finished_at": l.finished_at,
                "report": l.report,
                "error": l.error,
            })),
            "index": index,
            "problems": problems,
            "problems_truncated": problems_truncated,
            "error": error,
        }))
        .into_response()
    }

    pub async fn files(State(state): State<AppState>) -> Response {
        read(state, |index, root| {
            let files = index.files(root).map_err(internal)?;
            let problems = index.problems(root).map_err(internal)?;
            let truncated = files.len() > MAX_FILES;
            Ok(json!({
                "files": files.iter().take(MAX_FILES).map(|f| json!({
                    "path": f.path,
                    "language": f.language.as_str(),
                    "size": f.size,
                    "has_parse_errors": f.has_parse_errors,
                })).collect::<Vec<_>>(),
                "truncated": truncated,
                "problems": problems.iter().map(problem_json).collect::<Vec<_>>(),
            }))
        })
        .await
    }

    /// One indexed source file's text, for the read-only viewer.
    ///
    /// Checked the way `artifacts::resolve` checks: an absolute path is
    /// refused, then both sides are canonicalized and the file must be under
    /// the workspace, which catches `..` and a symlink alike. Then it must be
    /// a file the index read, so this is not a second door to the
    /// workspace's other files.
    pub async fn file(State(state): State<AppState>, Query(q): Query<FileQuery>) -> Response {
        let requested = q.path.unwrap_or_default();
        read(state, move |index, root| {
            if requested.is_empty() {
                return Err(refuse(StatusCode::BAD_REQUEST, "no path given"));
            }
            let asked = std::path::Path::new(&requested);
            if asked.is_absolute() {
                return Err(refuse(
                    StatusCode::FORBIDDEN,
                    "that path is outside this server's workspace",
                ));
            }
            let full = root
                .join(asked)
                .canonicalize()
                .map_err(|_| refuse(StatusCode::NOT_FOUND, "no such file in this workspace"))?;
            if !full.starts_with(root) {
                return Err(refuse(
                    StatusCode::FORBIDDEN,
                    "that path is outside this server's workspace",
                ));
            }
            let rel = full
                .strip_prefix(root)
                .unwrap_or(&full)
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let Some(row) = index.file(root, &rel).map_err(internal)? else {
                return Err(refuse(
                    StatusCode::NOT_FOUND,
                    "not a source file in the code index",
                ));
            };
            let size = std::fs::metadata(&full).map_err(internal)?.len();
            if size > zorp_code_intel::MAX_FILE_BYTES {
                return Err(refuse(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("that file is {size} bytes, over the viewer's limit"),
                ));
            }
            let bytes = std::fs::read(&full).map_err(internal)?;
            let text = String::from_utf8(bytes)
                .map_err(|_| refuse(StatusCode::UNPROCESSABLE_ENTITY, "not valid UTF-8"))?;
            // Edited since the last refresh: line numbers in the graph may
            // not match what is on screen, and the page says so.
            let stale = zorp_code_intel::content_hash(&text) != row.content_hash;
            Ok(json!({
                "path": rel,
                "language": row.language.as_str(),
                "text": text,
                "stale": stale,
            }))
        })
        .await
    }

    pub async fn symbols(State(state): State<AppState>, Query(q): Query<SymbolsQuery>) -> Response {
        let kind = match q.kind.as_deref().filter(|k| !k.is_empty()) {
            None => None,
            Some(k) => match SymbolKind::parse(k) {
                Some(k) => Some(k),
                None => return refuse(StatusCode::BAD_REQUEST, "not a symbol kind"),
            },
        };
        let query = SymbolQuery {
            name: q.q.filter(|s| !s.is_empty()),
            path: q.path.filter(|s| !s.is_empty()),
            kind,
            limit: Some(
                q.limit
                    .unwrap_or(zorp_code_intel::DEFAULT_LIMIT)
                    .min(MAX_LIMIT),
            ),
        };
        read(state, move |index, root| {
            let page = index.symbols(root, &query).map_err(internal)?;
            Ok(json!({
                "rows": page.rows.iter().map(symbol_json).collect::<Vec<_>>(),
                "truncated": page.truncated,
            }))
        })
        .await
    }

    /// The id is checked before the workspace or the index is looked at, so
    /// a malformed one never reaches a query whatever else is the matter.
    fn checked(raw: &str) -> Result<SymbolId, Response> {
        id(raw)
    }

    fn known(index: &Index, root: &std::path::Path, id: &SymbolId) -> Result<SymbolRow, Response> {
        index
            .symbol_in(root, id)
            .map_err(internal)?
            .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "no such symbol in this workspace"))
    }

    pub async fn symbol(State(state): State<AppState>, Path(raw): Path<String>) -> Response {
        let id = match checked(&raw) {
            Ok(id) => id,
            Err(r) => return r,
        };
        read(state, move |index, root| {
            Ok(symbol_json(&known(index, root, &id)?))
        })
        .await
    }

    pub async fn callers(
        State(state): State<AppState>,
        Path(raw): Path<String>,
        Query(q): Query<LimitQuery>,
    ) -> Response {
        let id = match checked(&raw) {
            Ok(id) => id,
            Err(r) => return r,
        };
        let limit = q.limit.map(|l| l.min(MAX_LIMIT));
        read(state, move |index, root| {
            known(index, root, &id)?;
            Ok(links_json(index.callers(&id, limit).map_err(internal)?))
        })
        .await
    }

    pub async fn callees(
        State(state): State<AppState>,
        Path(raw): Path<String>,
        Query(q): Query<LimitQuery>,
    ) -> Response {
        let id = match checked(&raw) {
            Ok(id) => id,
            Err(r) => return r,
        };
        let limit = q.limit.map(|l| l.min(MAX_LIMIT));
        read(state, move |index, root| {
            known(index, root, &id)?;
            Ok(links_json(index.callees(&id, limit).map_err(internal)?))
        })
        .await
    }

    pub async fn importers(
        State(state): State<AppState>,
        Path(raw): Path<String>,
        Query(q): Query<LimitQuery>,
    ) -> Response {
        let id = match checked(&raw) {
            Ok(id) => id,
            Err(r) => return r,
        };
        let limit = q.limit.map(|l| l.min(MAX_LIMIT));
        read(state, move |index, root| {
            known(index, root, &id)?;
            Ok(links_json(index.importers(&id, limit).map_err(internal)?))
        })
        .await
    }

    pub async fn impact(
        State(state): State<AppState>,
        Path(raw): Path<String>,
        Query(q): Query<ImpactQuery>,
    ) -> Response {
        let id = match checked(&raw) {
            Ok(id) => id,
            Err(r) => return r,
        };
        read(state, move |index, root| {
            known(index, root, &id)?;
            Ok(impact_json(index.impact(&id, q.depth).map_err(internal)?))
        })
        .await
    }
}

pub use handlers::*;

/// What `GET /api/capabilities` says about this feature.
pub fn capability() -> serde_json::Value {
    if cfg!(feature = "code") {
        serde_json::json!({"available": true, "reason": null})
    } else {
        serde_json::json!({"available": false, "reason": ABSENT})
    }
}
