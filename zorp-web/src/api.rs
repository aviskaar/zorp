use crate::settings;
use crate::state::AppState;
use crate::turn;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event as SseEvent, Sse};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::convert::Infallible;
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};

/// How often the stream checks for new events. A chat UI does not need
/// sub-100ms latency, and polling a backlog is far less machinery than a
/// broadcast channel with its own lagging and reconnect semantics.
const POLL: Duration = Duration::from_millis(80);

pub fn router() -> Router {
    router_with_state(AppState::new())
}

pub fn router_with_state(state: AppState) -> Router {
    router_with_ui(state, None)
}

/// The API, optionally with the chat UI mounted underneath it.
///
/// The UI stays a separate artifact: the container split serves it from
/// nginx and `ui_dir` is then `None`. But an installed `zorp-web` has the
/// files sitting right there, and until this existed it served none of
/// them, so `zorp-web` followed by opening the printed URL gave a 404 on
/// every asset while `/api/health` cheerfully returned 200.
///
/// Static files are deliberately outside the token gate. The browser has to
/// load the page before it can present a token, and the bundle is public
/// source either way. The API keeps its gate.
///
/// They are served `Cache-Control: no-cache`, which means revalidate before
/// reusing rather than do not store. None of these names carry a content
/// hash, so a rebuilt `dist/main.js` arrives at the URL the browser already
/// has a copy of, and with no `Cache-Control` at all a browser is free to
/// guess a freshness lifetime from `Last-Modified`. It does, and the result
/// is a page assembled from two different builds: a stale bundle running
/// against fresh markup, throwing errors about elements that were removed,
/// with nothing in the server log to explain it. `ServeDir` already answers
/// 304 to a conditional request, so the cost of always asking is one small
/// request per file on a connection to the same machine.
pub fn router_with_ui(state: AppState, ui_dir: Option<std::path::PathBuf>) -> Router {
    let api = api_router(state);
    match ui_dir {
        Some(dir) => api.fallback_service(tower_http::set_header::SetResponseHeader::overriding(
            tower_http::services::ServeDir::new(dir),
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-cache"),
        )),
        None => api,
    }
}

fn api_router(state: AppState) -> Router {
    // The UI is a separate artifact by design and may be served from another
    // origin, including `null` when index.html is opened straight off disk.
    // The POSTs send application/json, which is not a simple request, so
    // preflight has to be answered too.
    //
    // Which origins, though, has to be named rather than assumed. This was
    // `allow_origin(Any)`, and on the ordinary loopback install there is no
    // token either, so the two together meant any page the user happened to
    // visit could `POST /turn` and drive an agent that runs commands on this
    // machine, then read back what it produced. Nothing on the page would
    // show it happening.
    //
    // An empty list is the default and allows no cross-origin call at all.
    // That costs the normal install nothing: when this server serves the UI,
    // the page and the API share an origin and the browser runs no CORS
    // check. The container split names its origin with `--allow-origin`.
    //
    // The origins go in as one list rather than one call each. Passing a
    // single value sets a fixed `Access-Control-Allow-Origin` that goes out
    // whatever the request asked for, leaving the browser to notice the
    // mismatch; passing the list makes the server compare and answer only for
    // an origin actually on it. Repeated calls would also replace rather than
    // accumulate, so all but the last name would be quietly dropped.
    let allowed: Vec<axum::http::HeaderValue> = state
        .allowed_origins
        .iter()
        .filter_map(|origin| match origin.parse::<axum::http::HeaderValue>() {
            Ok(value) => Some(value),
            // A malformed origin is dropped rather than widening the list.
            // Failing open here would turn a typo into the hole above.
            Err(_) => {
                eprintln!("zorp-web: ignoring unparseable allowed origin {origin:?}");
                None
            }
        })
        .collect();
    let cors = CorsLayer::new()
        .allow_methods(Any)
        .allow_headers(Any)
        .allow_origin(allowed);

    // Developer mode's routes are registered whatever the feature says. A
    // browser that gets a 404 cannot tell "this server does not do that" from
    // "you typed the URL wrong", and the tab has to be able to say which.
    #[cfg(feature = "train")]
    let dev_routes = {
        let dev = state
            .dev_state
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(crate::train::DevState::default()));
        crate::train::router(dev.clone())
            .merge(crate::specialize::router(dev, state.settings.clone()))
    };
    #[cfg(not(feature = "train"))]
    let dev_routes: Router<AppState> = Router::new().fallback(dev_absent);

    Router::new()
        .route("/api/health", get(health))
        .route("/api/sessions/:id", get(get_session).delete(delete_session))
        .route("/api/sessions/:id/branch", post(branch_session))
        .route("/api/sessions/:id/compact", post(compact_session))
        // Projects: a name a person typed, and which conversations carry
        // it. In every build, because a project is a row in the session
        // store and has nothing to do with whether this binary can search
        // or recall anything.
        .route(
            "/api/projects",
            get(list_projects).post(create_project_route),
        )
        .route("/api/projects/:id", axum::routing::delete(delete_project))
        .route(
            "/api/sessions/:id/project",
            axum::routing::put(set_session_project),
        )
        .route(
            "/api/sessions/:id/turn",
            post(start_turn).layer(axum::extract::DefaultBodyLimit::max(
                crate::attachments::MAX_BODY_BYTES,
            )),
        )
        .route("/api/sessions/:id/stop", post(stop_turn))
        .route("/api/sessions/:id/steer", post(steer_turn))
        .route("/api/sessions/:id/panel", post(start_panel))
        .route("/api/panel/lenses", get(list_lenses))
        .route("/api/capabilities", get(capabilities))
        // Read-only, and in every build: a SKILL.md on disk has nothing to
        // do with which features this binary was compiled with. There is no
        // route that loads one; that is the agent's `skill` tool.
        .route("/api/sessions/:id/skills/active", get(active_skills))
        .route("/api/skills", get(list_skills))
        // Agents: the flavors a person can pick a conversation to run
        // under. An agent is a flavor with a description, not a new
        // format, so these read the same files `--flavor` reads.
        .route("/api/agents", get(list_agents))
        .route("/api/agents/:scope/:name", get(get_agent))
        .route("/api/agents/:scope/:name/trust", post(trust_agent))
        .route(
            "/api/sessions/:id/agent",
            axum::routing::put(set_session_agent_route),
        )
        .route("/api/voice/status", get(crate::voice::status))
        .route("/api/voice/wait", post(crate::voice::wait))
        .route(
            "/api/voice/transcribe",
            post(crate::voice::transcribe)
                .layer(axum::extract::DefaultBodyLimit::max(25 * 1024 * 1024)),
        )
        .route("/api/speech/status", get(crate::speech::status))
        .route("/api/speech/voices", get(crate::speech::voices))
        .route("/api/speech/chunks", post(crate::speech::chunks))
        .route("/api/speech", post(crate::speech::speak))
        .route("/api/sessions/:id/investigate", post(start_investigate))
        .route("/api/investigate/status", get(investigate_status))
        .route("/api/investigate/ledger", get(investigate_ledger))
        .route("/api/sessions/:id/events", get(stream_events))
        .route("/api/sessions/:id/approve", post(approve))
        .route("/api/sessions/:id/checkpoint", post(resolve_checkpoint))
        .route(
            "/api/sessions/:id/investigate/stop-after",
            post(stop_after_attempt),
        )
        .route(
            "/api/sessions/:id/auto-approve",
            get(get_auto_approve).post(set_auto_approve),
        )
        .route(
            "/api/settings",
            get(get_settings)
                .put(put_settings)
                .delete(reset_settings_route),
        )
        // What this build can do and whether it can reach anything, which
        // the terminal has had as `zorp-agent doctor` and the browser has
        // not. Read-only, and it carries no secret: see `no_secret` below.
        .route("/api/doctor", get(doctor_route))
        // Configured MCP servers, with every secret-bearing value left on
        // the server. See `zorp_mcp::ServerConfig::redacted`.
        .route("/api/mcp", get(list_mcp))
        // What zorp keeps on this machine, and the two ways to clear part
        // of it that are not already routes. Clearing conversations is a
        // DELETE on the collection, beside the DELETE on one of them.
        .route("/api/data", get(list_data))
        .route(
            "/api/sessions",
            post(create_session)
                .get(list_sessions)
                .delete(delete_all_sessions),
        )
        .route("/api/settings/models", get(list_models).post(list_models))
        .route("/api/settings/test", post(test_connection))
        .route("/api/tryout", get(crate::tryout::status))
        .route("/api/tryout/start", post(crate::tryout::start))
        .route("/api/tryout/cancel", post(crate::tryout::cancel))
        .route("/api/tryout/events", get(crate::tryout::events))
        .route("/api/workspace", get(get_workspace).put(put_workspace))
        .route("/api/workspace/browse", get(browse_workspace))
        // Code Intelligence (#362, ADR 0154). Registered in every build and
        // answering 501 without the `code` feature, except the delete, which
        // clears a file an earlier build may have left whatever this one is.
        .route(
            "/api/code/index",
            post(crate::code::start_index).delete(crate::code::delete_index),
        )
        .route("/api/code/index/status", get(crate::code::index_status))
        .route("/api/code/files", get(crate::code::files))
        .route("/api/code/file", get(crate::code::file))
        .route("/api/code/symbols", get(crate::code::symbols))
        .route("/api/code/symbols/:id", get(crate::code::symbol))
        .route("/api/code/symbols/:id/callers", get(crate::code::callers))
        .route("/api/code/symbols/:id/callees", get(crate::code::callees))
        .route(
            "/api/code/symbols/:id/importers",
            get(crate::code::importers),
        )
        .route("/api/code/symbols/:id/impact", get(crate::code::impact))
        .route(
            "/api/code/symbols/:id/diagrams",
            get(crate::code::symbol_diagrams),
        )
        .route("/api/code/search", get(crate::code::search))
        .route(
            "/api/code/search/index",
            post(crate::code::start_search_index),
        )
        .route("/api/code/search/status", get(crate::code::search_status))
        .route("/api/code/diagrams", get(crate::code::diagrams))
        .route("/api/code/diagrams/:id", get(crate::code::diagram))
        .route("/api/code/explain", post(crate::code::explain))
        .route("/api/code/explain/target", get(crate::code::explain_target))
        .route("/api/artifacts", get(list_artifacts))
        .route("/api/artifacts/raw", get(read_artifact))
        // Custom emoji a person adds, as files in the config directory. The
        // listing and the files are read by the page; adding and removing are
        // for a person in the settings pane. No model tool reaches any of it.
        .route(
            "/api/emoji",
            get(crate::emoji::list).post(crate::emoji::add).layer(
                axum::extract::DefaultBodyLimit::max(crate::emoji::MAX_BYTES + 4096),
            ),
        )
        .route(
            "/api/emoji/:name",
            get(crate::emoji::serve).delete(crate::emoji::delete),
        )
        // Conversation search. The three routes exist in every build, so a
        // server without the `recall` feature answers "off, and here is
        // why" rather than a 404 the page has to interpret.
        .route("/api/recall/status", get(recall_status))
        .route(
            "/api/recall/index",
            post(recall_index).delete(delete_recall_index),
        )
        .route("/api/recall/search", get(recall_search))
        // Dreaming mode: the "While you were away" suggestions and the two
        // actions on one. In every build, because a suggestion is a row in the
        // session store the way a project is, and detection is local code. No
        // route reaches a model, and the automatic pass is off until a person
        // sets `ZORP_DREAM`. See the `dream` bullet in `CLAUDE.md`.
        .route("/api/assistant", get(crate::assistant::get))
        .route(
            "/api/assistant/jobs/:id",
            axum::routing::delete(crate::assistant::cancel_job),
        )
        .route(
            "/api/assistant/tasks/:id",
            axum::routing::put(crate::assistant::set_task).delete(crate::assistant::delete_task),
        )
        .route("/api/dreams", get(crate::dream::list))
        .route("/api/dreams/run", post(crate::dream::run))
        .route("/api/dreams/:id/accept", post(crate::dream::accept))
        .route("/api/dreams/:id/dismiss", post(crate::dream::dismiss))
        .nest("/api/dev", dev_routes)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::auth::require_token,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::auth::refuse_cross_site,
        ))
        .layer(cors)
        .with_state(state)
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({"status": "ok"}))
}

/// What this build can actually do, for a page that cannot see the build.
///
/// `web_search` is one capability. Three separate things decide whether that
/// tool exists, and the browser can observe none of them. Whether
/// `zorp-web` was compiled with the `search` feature is a fact about the
/// binary. Whether the policy permits the tool is a fact about the code the
/// binary runs. Whether the provider `ZORP_SEARCH_PROVIDER` selects can be
/// built, which for Tavily means finding its key, is a fact about the
/// environment the server was started in, and it can change without a
/// restart, so this is answered per request rather than at startup.
///
/// A separate route rather than another field on `/api/settings`, which is
/// a PUT-able resource of things the user chose. Nothing here is choosable
/// from the browser: it is read-only by nature, and putting it beside the
/// settings would invite an attempt to set it.
///
/// The policy comes from `turn::policy`, the same call a real turn makes, so
/// this reports on the policy the agent will actually run under.
/// Voice status comes from `voice::status_value`, the same function as the
/// dedicated status route, so it reports the runtime that will receive audio.
async fn capabilities(State(state): State<AppState>) -> Json<serde_json::Value> {
    let web_search = zorp_agent::web_search_availability(&turn::policy(state.own_port));
    let voice = crate::voice::status_value().await;
    let speech = crate::speech::status_value(&state.settings).await;
    let installed = discover_skills(state.workspace_root().as_deref()).0.len();
    // The sandbox, observed the way the endpoint probe observes the model
    // endpoint: `srt::detect` runs the real binaries, so the page cannot be
    // told a mode is usable when a command under it would refuse. The mode
    // shown is the resolved one (env over saved), not whatever a flavor might
    // ask for in one conversation.
    let sandbox_mode = state.settings.lock().unwrap().sandbox_resolved().0;
    let srt = zorp_agent::srt::detect();
    Json(json!({
        "web_search": {
            "available": web_search.available,
            "detail": web_search.detail,
        },
        "voice": voice,
        "speech": speech,
        "sandbox": {
            "mode": sandbox_mode,
            // Whether a non-off mode could actually run right now. `off`
            // needs nothing, so it is usable whatever `srt` reports.
            "available": sandbox_mode == "off" || srt.usable(),
            "detail": srt.detail(),
        },
        // A count, not a list. The page draws a pill from it and asks
        // `/api/skills` when somebody opens the pill, which keeps a
        // capabilities call from carrying every description on the machine.
        // `available` is whether the agent would register the tool at all,
        // which is what an empty set decides: `register_skills` registers
        // nothing for one.
        "skills": {
            "available": installed > 0,
            "count": installed,
        },
        // Whether this build has RL Studio (the `train` feature). The browser
        // shows the feedback controls under answers only when it does, so a
        // thumbs-up never writes to a store a default build cannot read back.
        "rl_studio": {
            "available": cfg!(feature = "train"),
        },
        // Code Intelligence: whether this build has the `code` feature, and
        // the sentence the page shows when it does not.
        "code": crate::code::capability(),
    }))
}

/// Everything discoverable from the workspace the browser has chosen.
///
/// The same scopes a turn uses, resolved through `zorp_skill` rather than
/// re-derived here, so the list the page shows is the list the agent would
/// register. A server with no workspace chosen still has `~/.claude/skills`
/// and `ZORP_SKILLS_DIR`, and reports those.
///
/// Read-only, and it stays that way. Nothing here loads a skill, and there
/// is no route that does: loading one is the agent's `skill` tool, gated
/// exactly as it was, and a skill body is untrusted input that grants no
/// tool and loosens no approval. See `docs/DECISIONS.md` (2026-08-18).
fn discover_skills(workspace: Option<&std::path::Path>) -> (Vec<zorp_skill::Skill>, Vec<String>) {
    let cwd = workspace
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let scopes = zorp_skill::scope_dirs_from_env(&cwd);
    let (registry, warnings) = zorp_skill::SkillRegistry::discover(&scopes);
    (registry.iter().cloned().collect(), warnings)
}

/// Which scope a skill's `SKILL.md` came from, for the page to group by.
///
/// Derived from the path rather than recorded during discovery, because
/// `zorp_skill` is deliberately ignorant of why anybody wants to know. The
/// order matters and matches `scope_dirs`: the env directory wins, then the
/// workspace, then the user's home.
fn skill_scope(path: &std::path::Path, workspace: Option<&std::path::Path>) -> &'static str {
    let under = |root: Option<std::path::PathBuf>| root.is_some_and(|root| path.starts_with(root));
    let env_dir = std::env::var_os("ZORP_SKILLS_DIR")
        .map(std::path::PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty());
    if under(env_dir) {
        return "env";
    }
    if under(workspace.map(|w| w.join(".claude").join("skills"))) {
        return "workspace";
    }
    if under(std::env::var_os("HOME").map(|home| {
        std::path::PathBuf::from(home)
            .join(".claude")
            .join("skills")
    })) {
        return "user";
    }
    "other"
}

/// A 409 in the same words `delete_session` gives, when anything is in
/// flight.
///
/// Every destructive action here asks. Clearing the store under a turn that
/// is writing to it is how a half row appears, and the refusal has to be
/// the same sentence a person has already seen for one conversation, or
/// they will read the two as different problems.
fn refuse_while_running(state: &AppState) -> Option<axum::response::Response> {
    if state.any_running() {
        return Some((StatusCode::CONFLICT, "a turn is running on this session").into_response());
    }
    None
}

/// What zorp keeps on this machine.
///
/// Read-only. A path is not a secret, and a person who cannot see where
/// their conversations are kept cannot back them up, move them, or delete
/// them. `ZORP_STATE_DB` and `XDG_STATE_HOME` mean somebody can easily be
/// looking at a different database than they think, which is why the
/// variable that moves each file is named beside it.
///
/// The list is `zorp_agent::state::files()`, the same one
/// `zorp-agent doctor` and `zorp-agent data` read, so the two surfaces
/// cannot drift about what zorp holds.
async fn list_data(State(_state): State<AppState>) -> Json<serde_json::Value> {
    let files: Vec<serde_json::Value> = tokio::task::spawn_blocking(zorp_agent::state::files)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|file| {
            json!({
                "label": file.label,
                "what": file.what,
                "path": file.path.display().to_string(),
                "env_var": file.env_var,
                "exists": file.exists(),
                "bytes": file.bytes,
            })
        })
        .collect();
    Json(json!({
        "files": files,
        // Put in front of whoever is about to click reset, because the
        // alternative is believing the key is gone when the environment
        // still holds it.
        "reset_note": zorp_agent::state::RESET_LEAVES_THE_KEY,
    }))
}

/// Every conversation and every project label, gone.
///
/// A DELETE on the collection, beside the DELETE on one of them, so the two
/// read as the same operation at two scales. It refuses while a turn is
/// running for the same reason and in the same words.
///
/// The in-memory session map is cleared too. Leaving it would leave the
/// sidebar drawing rows for conversations the store no longer has, and the
/// next event poll reading an index into a backlog nobody can reach.
///
/// **No tool can call this.** `zorp-agent/src/agent.rs` has a test naming
/// it, in the shape of `no_tool_answers_a_checkpoint_or_ends_a_run`.
async fn delete_all_sessions(State(state): State<AppState>) -> impl IntoResponse {
    if let Some(busy) = refuse_while_running(&state) {
        return busy;
    }
    let cleared = tokio::task::spawn_blocking(move || {
        let mut store = zorp_agent::Store::open_default().map_err(|e| e.to_string())?;
        store.delete_all().map_err(|e| e.to_string())
    })
    .await;

    match cleared {
        Ok(Ok(sessions)) => {
            state.forget_all();
            Json(json!({ "deleted_sessions": sessions })).into_response()
        }
        Ok(Err(reason)) => (StatusCode::INTERNAL_SERVER_ERROR, reason).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "clearing conversations crashed".to_string(),
        )
            .into_response(),
    }
}

/// Delete the conversation search index.
///
/// The safe one of the three. The index is derived from the conversations,
/// so `POST /api/recall/index` rebuilds it and nothing is lost that cannot
/// be recomputed. It is a button because the file can get large, and
/// because somebody who has just cleared their conversations should not be
/// left holding embeddings of them.
///
/// In every build, like the other three recall routes: a server without the
/// feature still has the file if it was ever built with it, and answering
/// 404 would tell somebody they hold nothing while a database sits beside
/// the session store.
async fn delete_recall_index(State(state): State<AppState>) -> impl IntoResponse {
    if let Some(busy) = refuse_while_running(&state) {
        return busy;
    }
    match tokio::task::spawn_blocking(zorp_agent::state::delete_search_index).await {
        Ok(Ok(cleared)) => Json(json!({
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
            "deleting the search index crashed".to_string(),
        )
            .into_response(),
    }
}

/// Put the settings back to what the environment alone would give.
///
/// Removes `zorp.toml` and the trust file, then puts `SettingsState` back
/// to `seeded_from_env`. Not the conversations, not the input history, and
/// above all not a file in anybody's workspace.
///
/// **It cannot unset `ZORP_API_KEY` and the response says so.** A process
/// does not own the environment it was started in, so a key exported in the
/// shell that launched the server survives this. Reporting otherwise would
/// be the worst kind of wrong here, since somebody would believe a
/// credential was gone.
async fn reset_settings_route(State(state): State<AppState>) -> impl IntoResponse {
    if let Some(busy) = refuse_while_running(&state) {
        return busy;
    }
    let cleared = tokio::task::spawn_blocking(zorp_agent::state::reset_settings).await;
    let removed = match cleared {
        Ok(Ok(cleared)) => cleared.removed,
        Ok(Err(e)) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "resetting settings crashed".to_string(),
            )
                .into_response()
        }
    };
    // Back to what a freshly started server has. The key comes back with it
    // if the environment still holds one, which is the honest outcome and
    // is what the note explains.
    let resolved = {
        let mut settings = state.settings.lock().unwrap();
        *settings = crate::settings::SettingsState::seeded_from_env();
        settings.resolve()
    };
    Json(json!({
        "removed": removed.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "settings": resolved,
        "note": zorp_agent::state::RESET_LEAVES_THE_KEY,
    }))
    .into_response()
}

/// Configured MCP servers, with no value that could be a credential.
///
/// Two facts this has to state plainly rather than imply.
///
/// **`zorp-web` loads no MCP servers.** The `mcp` feature is on
/// `zorp-agent` and this binary does not forward it, so a browser turn gets
/// no MCP tools whatever this file lists. `loaded` is therefore false on
/// every row, and `loads_servers` says so once at the top. A listing that
/// showed configured servers without saying that would read as "these are
/// working", which is the opposite of true.
///
/// **`env` and `headers` values never leave this process.** Those maps are
/// where a token goes, and the listing carries their key names only. The
/// redaction lives on `ServerConfig` in `zorp-mcp`, beside the type it
/// protects, with an exhaustive destructuring so a new field cannot be
/// silently omitted from it.
async fn list_mcp(State(state): State<AppState>) -> Json<serde_json::Value> {
    let workspace = state.workspace_root();
    let (servers, warning) = tokio::task::spawn_blocking(move || mcp_servers(workspace.as_deref()))
        .await
        .unwrap_or_else(|_| {
            (
                Vec::new(),
                Some("reading the MCP configuration crashed".into()),
            )
        });

    let rows: Vec<serde_json::Value> = servers
        .iter()
        .map(|server| {
            let summary = server.redacted();
            json!({
                "name": summary.name,
                "transport": summary.transport,
                "command": summary.command,
                "args": summary.args,
                "url": summary.url,
                "env_keys": summary.env_keys,
                "header_keys": summary.header_keys,
                "trust": summary.trust,
                "timeout_secs": summary.timeout_secs,
                // Always false in this build, and the field exists so it can
                // stop being always false without the page changing shape.
                "loaded": false,
            })
        })
        .collect();

    Json(json!({
        "servers": rows,
        "loads_servers": false,
        "why": "zorp-web has no mcp feature, so a browser turn gets no MCP tools. \
                These are what the terminal would load in this workspace.",
        "sources": mcp_sources(state.workspace_root().as_deref()),
        "warning": warning,
    }))
}

/// Where an MCP configuration is read from, for a page that has to explain
/// an empty list.
fn mcp_sources(workspace: Option<&std::path::Path>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(root) = workspace {
        out.push(root.join(".zorp").join("mcp.toml").display().to_string());
    }
    out.push("ZORP_MCP_SERVERS".to_string());
    out
}

/// The servers the terminal would load in this workspace.
///
/// The same two sources `zorp-agent` reads, in the same order, so this
/// cannot describe a configuration nothing would use. A file that does not
/// parse is a warning rather than an empty list, because a server that
/// silently vanishes is a tool that silently stops existing.
fn mcp_servers(
    workspace: Option<&std::path::Path>,
) -> (Vec<zorp_mcp::ServerConfig>, Option<String>) {
    let mut config = zorp_mcp::McpConfig::empty();
    let mut warning = None;
    if let Some(root) = workspace {
        match zorp_mcp::McpConfig::from_file(&root.join(".zorp").join("mcp.toml")) {
            Ok(file) => config.merge_from(file),
            Err(e) => warning = Some(e.to_string()),
        }
    }
    match zorp_mcp::McpConfig::from_env() {
        Ok(env) => config.merge_from(env),
        Err(e) => {
            warning = Some(match warning {
                Some(first) => format!("{first}; {e}"),
                None => e.to_string(),
            })
        }
    }
    (config.servers, warning)
}

/// What this build can do and whether it can reach anything.
///
/// `zorp-agent doctor` over HTTP, built from the same `doctor::` pieces
/// with this server's settings rather than the CLI's flavor resolution. The
/// checks come back as structured rows rather than as the CLI's formatted
/// lines, since a page wants to group and colour them.
///
/// **No secret is in it, ever.** The key is reported set or not set, which
/// is `doctor::api_key_check`'s whole contract, and a test greps the
/// serialized body for the key it planted.
///
/// **The probe is opt in, which is the one place this differs from the
/// CLI.** `zorp-agent doctor` calls the endpoint because somebody ran a
/// command and expects it to take a moment. This is opened by clicking a
/// pill, and `probe_completion` waits up to thirty seconds on the read, so
/// probing by default would mean a settings pane that hangs on a slow or
/// unreachable endpoint. Without `?probe=1` the row says it was not
/// checked rather than guessing, and `POST /api/settings/test` is still
/// there for an explicit one.
#[derive(serde::Deserialize, Default)]
struct DoctorQuery {
    /// Read as a string rather than a `bool` on purpose.
    ///
    /// A `bool` here is `serde_urlencoded`'s bool, which accepts `true` and
    /// `false` and nothing else, so `?probe=1` answers 400. That is the
    /// spelling this route's own "not checked" line tells a reader to use,
    /// and the one in `docs/DECISIONS.md`, so the documented way to ask for
    /// a probe was the one way that could not work. It is also how a person
    /// writes a flag by hand.
    #[serde(default)]
    probe: Option<String>,
}

impl DoctorQuery {
    /// Whether the caller asked for a probe.
    ///
    /// `?probe` with no value is a set flag, which is what a bare query key
    /// means everywhere else. Anything that reads as off is off, and an
    /// unrecognised value is on, because a caller who wrote the parameter
    /// at all wanted the probe and a silent "no" would report an endpoint
    /// as unchecked while looking like it had been checked.
    fn wants_probe(&self) -> bool {
        match self.probe.as_deref() {
            None => false,
            Some(v) => !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            ),
        }
    }
}

async fn doctor_route(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<DoctorQuery>,
) -> Json<serde_json::Value> {
    use zorp_agent::doctor::{self, Check, Report};

    let resolved = state.settings.lock().unwrap().resolve();
    let workspace = state.workspace_root();
    let own_port = state.own_port;
    let probe = query.wants_probe();
    // Read from the settings state directly, since `resolve` deliberately
    // has no field that could carry it. A probe that authenticated
    // differently from a real turn would be testing the wrong request.
    let api_key = state.settings.lock().unwrap().api_key.clone();

    let base_url = resolved.base_url.clone();
    let report = tokio::task::spawn_blocking(move || {
        let mut report = Report::default();
        report.checks.push(doctor::feature_check());
        report.checks.push(Check::note(
            "endpoint",
            format!("{} ({:?})", resolved.base_url, resolved.provider),
        ));
        if resolved.model.is_empty() {
            report.checks.push(Check::bad(
                "model",
                "no model set. Choose one in settings, or set ZORP_MODEL.",
            ));
        } else {
            report
                .checks
                .push(Check::note("model", resolved.model.clone()));
        }
        // The key this server would actually send, which is the settings
        // one when a person typed it into the pane and `ZORP_API_KEY`
        // otherwise. Reading only the environment reported "not set" and
        // an unhealthy report on exactly the configuration somebody had
        // just finished entering here. The label says which, and is a
        // string chosen here rather than anything out of the key.
        let source = if api_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
            Some("an api key configured in settings")
        } else if doctor::api_key_set() {
            Some("ZORP_API_KEY")
        } else {
            None
        };
        report
            .checks
            .push(doctor::api_key_check_from(&resolved.base_url, source));

        // The same probe `POST /api/settings/test` makes, so the two cannot
        // disagree about whether the endpoint answers. Only when asked:
        // see the note above about a pane that hangs.
        report.checks.push(if probe {
            match crate::settings::probe_completion(
                &resolved.base_url,
                resolved.provider,
                &resolved.model,
                api_key.as_deref(),
            ) {
                Ok(()) => Check::ok("endpoint reachable", "answered a one token request"),
                Err(reason) => Check::bad("endpoint reachable", reason),
            }
        } else {
            // Not a fault. Nothing was checked, and saying "not checked" is
            // the only honest thing a report can say about it.
            Check::note(
                "endpoint reachable",
                "not checked. Add ?probe=1, or use Test connection.",
            )
        });

        for file in zorp_agent::state::files() {
            report
                .checks
                .push(Check::note(file.label, file.path.display().to_string()));
        }
        report.checks.push(Check::note(
            "workspace",
            workspace
                .map(|w| w.display().to_string())
                .unwrap_or_else(|| "not chosen".to_string()),
        ));

        let policy = crate::turn::policy(own_port);
        let search = zorp_agent::web_search_availability(&policy);
        report.checks.push(if search.available {
            Check::ok("web_search", search.detail)
        } else {
            Check::off("web_search", search.detail)
        });
        let installed = discover_skills(None).0.len();
        report
            .checks
            .push(Check::note("skills", format!("{installed} installed")));
        report
    })
    .await
    .unwrap_or_default();

    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "healthy": report.healthy(),
        "base_url": base_url,
        "checks": report
            .checks
            .iter()
            .map(|c| json!({
                "health": match c.health {
                    doctor::Health::Ok => "ok",
                    doctor::Health::Bad => "bad",
                    doctor::Health::Off => "off",
                    doctor::Health::Note => "note",
                },
                "label": c.label,
                "detail": c.detail,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// Which skills' instructions are in the context of one conversation.
///
/// `/api/skills` answers "what is installed". This answers "what is loaded,
/// right now, in this session", and the two diverge the moment a
/// conversation is long enough to compact. A skill body is a tool result
/// body, `plan_seed` elides and drops those oldest-first, and the activity
/// line is drawn from the store rather than from the window. So the line
/// keeps showing a load whose instructions left the request long ago.
///
/// **The answer is the plan a turn would use, not a guess about it.** This
/// calls `seed_transcript` with the same system prompt and the same budget
/// `start_turn` does, then reads what came back. If the two ever disagree,
/// the plan is right and this is wrong, which is the correct direction for
/// a report to fail in.
///
/// Read-only, and the only route that touches a skill stays the one that
/// does not exist: loading is the agent's `skill` tool. Nothing here
/// re-injects a body in order to describe it, and nothing is written.
///
/// `scope` is joined from the installed listing, because where a skill came
/// from is a fact about the disk rather than about the transcript. A skill
/// that was loaded and has since been uninstalled keeps its row with a null
/// scope rather than vanishing, since instructions from a file that is no
/// longer on disk are exactly the kind of thing this route exists to show.
async fn active_skills(State(state): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    let workspace = state.workspace_root();
    let settings = state.settings.clone();
    let answered = tokio::task::spawn_blocking(move || {
        let store = zorp_agent::Store::open_default().map_err(|e| e.to_string())?;
        if store.session_status(&id).ok().flatten().is_none() {
            return Err("no such session".to_string());
        }
        let stored = store.load_message_records(&id).map_err(|e| e.to_string())?;
        let latest = store.latest_compaction(&id).unwrap_or_default();
        let system = match &workspace {
            Some(root) => crate::turn::turn_prompt(root),
            None => crate::turn::system_prompt().to_string(),
        };
        let budget = zorp_agent::ContextBudget::from_env();
        let plan = zorp_agent::plan_seed(stored.clone(), &system, &budget, latest.as_ref());
        let rows = zorp_agent::active_skills(&stored, &plan.records);

        // Where each skill came from, for a page that groups by scope. A
        // name with no entry here is one that is no longer installed.
        let installed = discover_skills(workspace.as_deref()).0;
        let scope_of = |name: &str| -> Option<&'static str> {
            installed
                .iter()
                .find(|skill| skill.name == name)
                .map(|skill| skill_scope(&skill.path, workspace.as_deref()))
        };

        let skills: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                json!({
                    // Read out of the header zorp itself writes onto a
                    // loaded body, so this is the registry's name for the
                    // skill and never a string the model chose.
                    "name": row.name,
                    "scope": scope_of(&row.name),
                    "presence": row.presence.as_str(),
                    "active": row.presence.is_active(),
                    "seq": row.seq,
                    "loads": row.loads,
                    "bytes_in_window": row.bytes_in_window,
                })
            })
            .collect();
        let active = rows.iter().filter(|r| r.presence.is_active()).count();
        // What this conversation's model is offered, resolved with the
        // conversation's agent applied, since an agent can name its own
        // model. "Why does this conversation not have the component skill"
        // is a question about this conversation, so it is answered here.
        let offer = offer_json(
            crate::turn::skill_offer_for(&settings, workspace.as_deref(), Some(&id)),
            &installed,
        );
        Ok::<_, String>(json!({
            "skills": skills,
            "loaded": rows.len(),
            "active": active,
            "offer": offer,
        }))
    })
    .await;

    match answered {
        Ok(Ok(body)) => Json(body).into_response(),
        Ok(Err(reason)) if reason == "no such session" => {
            (StatusCode::NOT_FOUND, reason).into_response()
        }
        Ok(Err(reason)) => (StatusCode::INTERNAL_SERVER_ERROR, reason).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "listing active skills crashed".to_string(),
        )
            .into_response(),
    }
}

/// Where the flavor layers live, for a browser that has no cwd of its own.
///
/// The workspace is the project scope, exactly as the directory the CLI was
/// started in is. A server with no workspace chosen still has user scope,
/// which is why this hands back a path rather than refusing.
fn agent_scopes(state: &AppState) -> (std::path::PathBuf, std::path::PathBuf) {
    let home = std::env::var("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    let cwd = state
        .workspace_root()
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    (home, cwd)
}

fn scope_from(raw: &str) -> Option<zorp_agent::Scope> {
    match raw {
        "user" => Some(zorp_agent::Scope::User),
        "workspace" | "project" => Some(zorp_agent::Scope::Project),
        _ => None,
    }
}

fn scope_name(scope: zorp_agent::Scope) -> &'static str {
    match scope {
        zorp_agent::Scope::User => "user",
        // "workspace" on this surface, because that is the word the browser
        // uses for the directory everywhere else. The CLI calls the same
        // thing project scope because it is the directory you are standing
        // in.
        zorp_agent::Scope::Project => "workspace",
    }
}

/// One agent as a row, without its system prompt.
///
/// The prompt is not here on purpose: it can be long, it is untrusted text
/// out of a file that may have arrived by `git clone`, and a listing is not
/// where somebody reads one. `GET /api/agents/:scope/:name` has it for the
/// detail view.
///
/// The name is scrubbed with `title::scrub` before it leaves. A name is
/// untrusted text and a bidirectional override inside one reorders every
/// row after it on the page, which is how one agent impersonates another in
/// a list somebody is picking from.
fn agent_row(agent: &zorp_agent::agents::Agent) -> serde_json::Value {
    json!({
        "name": zorp_agent::sessions::scrub(&agent.name),
        "scope": scope_name(agent.scope),
        "description": agent.description.as_deref().map(zorp_agent::sessions::scrub),
        "model": agent.model,
        "tools": agent.tools,
        "approval_preset": agent.approval_preset,
        "wants_privilege": agent.wants_privilege,
        "privilege_summary": agent.privilege_summary,
        "trusted": agent.trusted,
        "fully_applied": agent.fully_applied(),
        // Named rather than dropped. An agent that silently vanishes is a
        // run that silently loses its restrictions.
        "broken": agent.broken,
    })
}

/// Every agent this server can see, at both scopes.
///
/// Read-only. Creating and editing are separate routes and are not in this
/// change; nothing here writes a file.
async fn list_agents(State(state): State<AppState>) -> Json<serde_json::Value> {
    let (home, cwd) = agent_scopes(&state);
    let agents = tokio::task::spawn_blocking(move || zorp_agent::agents::discover(&home, &cwd))
        .await
        .unwrap_or_default();

    Json(json!({
        "agents": agents.iter().map(agent_row).collect::<Vec<_>>(),
        // The card that means no flavor at all, which is what every
        // conversation has today. Named here rather than invented by the
        // page, so both surfaces agree on what the default is called.
        "default": zorp_agent::agents::DEFAULT_AGENT,
    }))
}

/// One agent, with its system prompt.
///
/// The prompt is the one field a person most needs to read before picking
/// an agent, and the one field most likely to contain an instruction
/// somebody would rather you did not notice. It lands on the page through
/// `textContent` like everything else.
async fn get_agent(
    State(state): State<AppState>,
    Path((scope, name)): Path<(String, String)>,
) -> impl IntoResponse {
    let Some(scope) = scope_from(&scope) else {
        return (StatusCode::NOT_FOUND, "no such scope").into_response();
    };
    let (home, cwd) = agent_scopes(&state);
    let found = tokio::task::spawn_blocking(move || {
        let agent = zorp_agent::agents::get(&home, &cwd, scope, &name)?;
        // Read separately rather than kept on `Agent`, so a listing of
        // fifty agents does not carry fifty prompts.
        let prompt = zorp_agent::Flavor::load(&agent.path)
            .ok()
            .flatten()
            .and_then(|f| f.system_prompt);
        Some((agent, prompt))
    })
    .await
    .ok()
    .flatten();

    match found {
        Some((agent, prompt)) => {
            let mut row = agent_row(&agent);
            row["system_prompt"] = json!(prompt);
            row["path"] = json!(agent.path.display().to_string());
            Json(row).into_response()
        }
        None => (StatusCode::NOT_FOUND, "no such agent").into_response(),
    }
}

/// Record a workspace agent's current content hash as trusted.
///
/// **This is the only thing that turns a workspace agent's command-bearing
/// fields on, and it is a person's click.** The model can write a file into
/// `<workspace>/.zorp/flavors/` with `write_file`, which is exactly why the
/// gate exists, and `agent.rs` has a test saying no tool can call this.
///
/// User scope is refused rather than silently accepted. A user agent is
/// already trusted because the person put the file there, so a route that
/// pretended to trust one would be offering a button that does nothing.
///
/// Trust is by content hash, so this trusts exactly the file that was read.
/// Editing it afterwards produces a different hash and the agent goes back
/// to untrusted on its own.
async fn trust_agent(
    State(state): State<AppState>,
    Path((scope, name)): Path<(String, String)>,
) -> impl IntoResponse {
    let Some(scope) = scope_from(&scope) else {
        return (StatusCode::NOT_FOUND, "no such scope").into_response();
    };
    if scope == zorp_agent::Scope::User {
        return (
            StatusCode::BAD_REQUEST,
            "a user agent is already trusted: you put the file there",
        )
            .into_response();
    }
    let (home, cwd) = agent_scopes(&state);
    let done = tokio::task::spawn_blocking(move || {
        zorp_agent::agents::trust_project_agent(&home, &cwd, &name)
    })
    .await;

    match done {
        Ok(Ok(hash)) => Json(json!({ "trusted": true, "hash": hash })).into_response(),
        Ok(Err(reason)) => (StatusCode::NOT_FOUND, reason).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "recording the trust decision crashed".to_string(),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
struct AgentBody {
    /// The agent's name, or null for the default.
    agent: Option<String>,
}

/// Choose the agent a conversation runs under.
///
/// **A person, never a model.** No tool sets this; `agent.rs` names the
/// route in `no_tool_picks_an_agent_or_trusts_one`.
///
/// Locked once the conversation has an answer, which the store enforces
/// rather than this handler, so the CLI gets the same rule. A 409 rather
/// than a 400, because it is a conflict with the state of the resource and
/// the answer is to branch, which is the same shape as the refusal a
/// running turn gives.
async fn set_session_agent_route(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AgentBody>,
) -> impl IntoResponse {
    // A running turn already read the flavor it is running under. Writing
    // the column now leaves the page naming one agent while the answer
    // still being written came from another, which is the confusion the
    // lock below exists to prevent. Same 409 and same sentence as delete
    // and branch.
    if let Some(session) = state.get(&id) {
        if session.lock().unwrap().running {
            return (StatusCode::CONFLICT, "a turn is running on this session").into_response();
        }
    }

    let wanted = body
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        // The default card is "no flavor at all", so picking it clears the
        // column rather than storing a name nothing would resolve.
        .filter(|n| *n != zorp_agent::agents::DEFAULT_AGENT)
        .map(str::to_string);

    // A name that resolves to no file would be a conversation that silently
    // runs as default while the top bar says otherwise.
    if let Some(name) = &wanted {
        let (home, cwd) = agent_scopes(&state);
        let name = name.clone();
        let known = tokio::task::spawn_blocking(move || {
            zorp_agent::agents::get(&home, &cwd, zorp_agent::Scope::User, &name).is_some()
                || zorp_agent::agents::get(&home, &cwd, zorp_agent::Scope::Project, &name).is_some()
        })
        .await
        .unwrap_or(false);
        if !known {
            return (StatusCode::NOT_FOUND, "no such agent").into_response();
        }
    }

    let set = tokio::task::spawn_blocking(move || {
        let mut store = zorp_agent::Store::open_default().map_err(|e| e.to_string())?;
        store
            .set_session_agent(&id, wanted.as_deref())
            .map_err(|e| e.to_string())
    })
    .await;

    match set {
        Ok(Ok(zorp_agent::SetAgent::Done)) => Json(json!({ "ok": true })).into_response(),
        Ok(Ok(zorp_agent::SetAgent::NoSuchSession)) => {
            (StatusCode::NOT_FOUND, "no such session").into_response()
        }
        Ok(Ok(zorp_agent::SetAgent::Locked)) => (
            StatusCode::CONFLICT,
            "this conversation has already answered, so its agent is fixed. Branch it to \
             carry on under a different one.",
        )
            .into_response(),
        Ok(Err(reason)) => (StatusCode::INTERNAL_SERVER_ERROR, reason).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "setting the agent crashed".to_string(),
        )
            .into_response(),
    }
}

/// Every skill this server can see, with where it came from.
///
/// In every build. Skills are local files and a `SKILL.md` on disk has
/// nothing to do with which optional features this binary was compiled
/// with.
async fn list_skills(State(state): State<AppState>) -> Json<serde_json::Value> {
    let workspace = state.workspace_root();
    let (skills, warnings) = discover_skills(workspace.as_deref());
    let offer = offer_json(
        crate::turn::skill_offer_for(&state.settings, workspace.as_deref(), None),
        &skills,
    );
    let rows: Vec<serde_json::Value> = skills
        .into_iter()
        .map(|skill| {
            json!({
                // The directory name, never a string from inside the file.
                "name": skill.name,
                "description": skill.description,
                "path": skill.path.display().to_string(),
                "scope": skill_scope(&skill.path, workspace.as_deref()),
                // What the frontmatter asked for, reported and never acted
                // on, so the gap between what a skill wants and what it
                // gets is visible rather than silent.
                "declared_tools": skill.declared_tools,
            })
        })
        .collect();
    // A skill that could not be read or parsed is named here rather than
    // swallowed. Somebody whose skill is missing needs to know why.
    Json(json!({ "skills": rows, "warnings": warnings, "offer": offer }))
}

/// Which installed skills the model is offered, and the rule that decided.
///
/// The listing above is every skill on disk, and it stays that way: routing
/// hides nothing from the person. This is the other half, what the model's
/// `skill` index holds, so a person looking at a conversation that has only
/// the plain HTML skill can read why rather than suspect a bug. The same
/// precedent as onboarding: the rule is printed beside the choice it made.
/// Nothing here is a control. The override is `ZORP_SKILL_TIER`, set where
/// the server runs.
fn offer_json(
    (model, offer): (String, zorp_agent::SkillOffer),
    installed: &[zorp_skill::Skill],
) -> serde_json::Value {
    let withheld = offer.withheld(installed.iter().map(|s| s.name.as_str()));
    json!({
        // Null rather than a blank when no model is configured yet.
        "model": Some(model).filter(|m| !m.is_empty()),
        "tier": offer.tier,
        "setting": offer.setting,
        "reason": offer.reason,
        "withheld": withheld,
    })
}

async fn create_session(State(state): State<AppState>) -> Json<serde_json::Value> {
    let id = zorp_agent::new_session_id();
    state.create(&id);
    Json(json!({"id": id}))
}

/// Sessions come from the store, not from memory, so history survives a
/// server restart. In-memory sessions that have not recorded a message yet
/// are unioned in so a brand new chat appears in the sidebar immediately.
///
/// `title` is the generated one when there is one and the verbatim first
/// message when there is not. The fallback is the point: a titling call
/// that failed, was declined, or was never made leaves a sidebar that reads
/// exactly as it did before the feature existed. Only this endpoint reads
/// `display_title`; everything that must not be handed model-authored text,
/// the recall feed above all, still reads `task`.
async fn list_sessions(State(state): State<AppState>) -> Json<serde_json::Value> {
    let mut rows: Vec<serde_json::Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Ok(store) = zorp_agent::Store::open_default() {
        if let Ok(sessions) = store.sessions() {
            for s in sessions {
                seen.insert(s.id.clone());
                // The Assistant thread has its own tab, not a sidebar row.
                if s.id == zorp_agent::assistant::SESSION_ID {
                    continue;
                }
                let title = s.display_title.unwrap_or(s.task);
                rows.push(json!({
                    "id": s.id,
                    "title": title,
                    "status": s.status,
                    "project_id": s.project_id,
                    "agent": s.agent,
                    // Only a stored session has one, which is how the page
                    // tells a conversation it can file from one that exists
                    // only in this process and has no row to write to yet.
                    "updated": s.updated,
                }));
            }
        }
    }
    for id in state.ids() {
        if id != zorp_agent::assistant::SESSION_ID && seen.insert(id.clone()) {
            rows.push(json!({
                "id": id,
                "title": "New chat",
                "status": "running",
                "project_id": serde_json::Value::Null,
                "agent": serde_json::Value::Null,
            }));
        }
    }
    Json(json!(rows))
}

/// Replay a conversation from the store.
///
/// Every message, always. Compaction changes what is sent to a model and
/// never what is on disk, so a reopened conversation shows what was said
/// even where a summary stood in for part of it during a turn.
///
/// `compactions` comes alongside rather than inside `messages`, because a
/// summary is not a message: the browser draws a marker after the message
/// whose seq matches a boundary, and the marker is labelled model-written
/// and drawn as plain text. Nothing that reads `messages` sees a summary.
async fn get_session(Path(id): Path<String>) -> impl IntoResponse {
    let store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    match store.load_messages(&id) {
        Ok(messages) => {
            let (rows, seqs) = transcript_with_seqs(&messages);
            let compactions = compaction_rows(&store, &id, &seqs);
            let agent = store.session_agent(&id).ok().flatten();
            let (connection, connection_model) = store.session_connection(&id).unwrap_or_default();
            Json(json!({
                "messages": rows,
                "compactions": compactions,
                "agent": agent,
                "connection": connection,
                "connection_model": connection_model,
            }))
            .into_response()
        }
        Err(e) => (StatusCode::NOT_FOUND, e.to_string()).into_response(),
    }
}

/// The compaction markers a reopened transcript draws, oldest first.
///
/// `after` is how many transcript entries the marker follows, worked out
/// here rather than in the browser. A boundary is a `messages.seq` and the
/// transcript drops the system and tool rows, so the browser has no way to
/// turn one into a position; the seqs behind the entries live on this side
/// and never go on the wire. `messages` per marker is what the summary
/// stands for, counted from the boundary before it, so a replayed marker
/// says what the live one said.
fn compaction_rows(store: &zorp_agent::Store, id: &str, seqs: &[i64]) -> Vec<serde_json::Value> {
    let mut previous = -1i64;
    store
        .compactions(id)
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            let after = seqs.iter().filter(|seq| **seq <= c.boundary_seq).count();
            let covered = (c.boundary_seq - previous).max(0);
            previous = c.boundary_seq;
            json!({
                "id": c.id,
                "boundary_seq": c.boundary_seq,
                "after": after,
                "messages": covered,
                "summary": c.summary,
                "tokens_before": c.tokens_before,
                "tokens_after": c.tokens_after,
                "created": c.created,
                "manual": c.manual,
            })
        })
        .collect()
}

/// What the browser rebuilds a reopened transcript from, in stored order.
///
/// Each side's text is an entry, as it always was. A turn where the model
/// only called a tool has no text, and sending the row anyway put a
/// labelled bubble with an empty body into the transcript every time the
/// session was reopened, so empty text is still dropped. What such a turn
/// does carry is its calls, and each one becomes a `tool` entry after the
/// turn's text: the name the live line showed, the model's own
/// `description` as `phrase` when it gave one and no key when it did not,
/// and the status derived back from the stored result in code. All of it
/// is the call's own arguments and its result, already in the store, so a
/// reopened session draws the activity lines the live turn did and nothing
/// new is written for it. A `tool` message is never an entry of its own; it
/// only supplies a status, and a call whose result never got stored has an
/// empty one.
fn transcript_with_seqs(messages: &[zorp_agent::Message]) -> (Vec<serde_json::Value>, Vec<i64>) {
    let results: HashMap<&str, &zorp_agent::Message> = messages
        .iter()
        .filter(|m| m.role == "tool")
        .filter_map(|m| Some((m.tool_call_id.as_deref()?, m)))
        .collect();
    let mut out = Vec::new();
    // The stored seq behind each emitted entry, parallel to `out`. Not on
    // the wire: the entry shape is what it has always been. It is used here
    // to place the compaction markers, because a boundary is a
    // `messages.seq` and this list drops the system and tool rows, so a
    // position in it is not one. Index is seq, because the recorder assigns
    // them from zero, one per message, and the loader orders by them.
    let mut seqs: Vec<i64> = Vec::new();
    for (seq, m) in messages.iter().enumerate() {
        if m.role != "user" && m.role != "assistant" {
            continue;
        }
        // Message content is structured to carry images; the browser
        // transcript wants the text of each turn.
        let seq = seq as i64;
        let text = m.text();
        if !text.trim().is_empty() {
            let mut entry = json!({"role": &m.role, "content": text});
            let files: Vec<_> = m
                .attached_paths()
                .map(|path| json!({"name": path.rsplit('/').next(), "path": path}))
                .collect();
            if !files.is_empty() {
                entry["attachments"] = json!(files);
            }
            out.push(entry);
            seqs.push(seq);
        }
        for call in &m.tool_calls {
            let summary = results
                .get(call.id.as_str())
                .and_then(|result| zorp_agent::summary_from_content(&call.name, &result.text()))
                .unwrap_or_default();
            let mut entry =
                json!({"role": "tool", "name": call.display_name(), "summary": summary});
            if let Some(phrase) = call.description() {
                entry["phrase"] = json!(phrase);
            }
            out.push(entry);
            seqs.push(seq);
        }
    }
    (out, seqs)
}

/// The transcript alone, without the parallel seqs. Only the tests below
/// want it now: `get_session` sends the markers too, so it needs both.
#[cfg(test)]
fn transcript(messages: &[zorp_agent::Message]) -> Vec<serde_json::Value> {
    transcript_with_seqs(messages).0
}

/// Delete a conversation: its messages, its recorded file changes, and the
/// sidebar row itself.
///
/// A running turn is refused with the same 409 `start_turn` uses for a
/// second turn on a busy session, because the turn's own thread still holds
/// `id` and would otherwise go on writing to a session that no longer has a
/// row. Only the in-memory state is checked; a session this process has not
/// loaded cannot be running. On success the in-memory entry is dropped too,
/// so a stale backlog cannot reappear if the same id is ever reused.
async fn delete_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if let Some(session) = state.get(&id) {
        if session.lock().unwrap().running {
            return (StatusCode::CONFLICT, "a turn is running on this session").into_response();
        }
    }
    let mut store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    match store.delete_session(&id) {
        Ok(existed) => {
            let removed_live = state.remove(&id).is_some();
            if existed || removed_live {
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::NOT_FOUND, "no such session").into_response()
            }
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct BranchBody {
    /// Which answer to branch at: the 1-based ordinal of an assistant
    /// message with text, counted the way `transcript` emits them.
    answer: usize,
}

/// Copy this conversation up to one of its answers into a new session,
/// and answer with the new id. The source is not touched.
///
/// The answer is named by ordinal rather than seq because the browser can
/// count answers as it draws them, on a reopened transcript and on a live
/// turn alike, while a seq is something only the store knows. The store
/// resolves the ordinal by the same rule `transcript` uses, so the Nth
/// answer on the page is the Nth answer copied.
///
/// A running turn is refused with the same 409 as `delete_session`: the
/// turn's thread is still writing to the source, so the answers the page
/// counted are not the answers the store has by the time a copy is taken.
async fn branch_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<BranchBody>,
) -> impl IntoResponse {
    if let Some(session) = state.get(&id) {
        if session.lock().unwrap().running {
            return (StatusCode::CONFLICT, "a turn is running on this session").into_response();
        }
    }
    let mut store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    match store.session_status(&id) {
        Ok(Some(_)) => {}
        Ok(None) => return (StatusCode::NOT_FOUND, "no such session").into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
    let new_id = zorp_agent::new_session_id();
    match store.branch_session(&id, body.answer, &new_id) {
        Ok(true) => Json(json!({"id": new_id})).into_response(),
        Ok(false) => (
            StatusCode::BAD_REQUEST,
            format!("this session has no answer {}", body.answer),
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// The longest project name the store will take.
///
use zorp_agent::MAX_PROJECT_NAME;

/// Every project a person has made, oldest first.
///
/// In every build. A project is a row next to the session rows and has
/// nothing to do with whether this binary can search or recall; a page that
/// could not list projects without the `recall` feature would hide the
/// sidebar grouping from every default build.
async fn list_projects() -> impl IntoResponse {
    let store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    match store.projects() {
        Ok(projects) => {
            let rows: Vec<serde_json::Value> = projects
                .into_iter()
                .map(|p| json!({"id": p.id, "name": p.name, "created": p.created}))
                .collect();
            Json(json!({ "projects": rows })).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct ProjectBody {
    name: String,
}

/// Make a project.
///
/// The name is a person's own words and no model is asked for one, here or
/// anywhere else in this feature. It is still cleaned on the one path to
/// the column, the same way a title is: control characters and the
/// bidirectional overrides go, runs of whitespace become one space, and the
/// result has to be something. A name that survives none of that is a 400
/// rather than a row nobody can read.
async fn create_project_route(Json(body): Json<ProjectBody>) -> impl IntoResponse {
    let name = zorp_agent::title::scrub(&body.name);
    if name.is_empty() {
        return (StatusCode::BAD_REQUEST, "a project needs a name").into_response();
    }
    if name.chars().count() > MAX_PROJECT_NAME {
        return (
            StatusCode::BAD_REQUEST,
            format!("a project name is at most {MAX_PROJECT_NAME} characters"),
        )
            .into_response();
    }
    let mut store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let id = zorp_agent::new_session_id();
    match store.create_project(&id, &name) {
        Ok(created) => (
            StatusCode::CREATED,
            Json(json!({"id": id, "name": name, "created": created})),
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Remove a project. **This deletes no conversation.** Everything filed
/// under it is unfiled and stays exactly where it was.
///
/// With `recall`, every conversation that was in it is queued on the
/// indexer, because the project id is part of an indexed conversation's
/// fingerprint and the label would otherwise be stale until the next
/// timed sweep.
async fn delete_project(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let _ = &state;
    let mut store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let affected: Vec<String> = store.sessions_in_project(&id).unwrap_or_default();
    match store.delete_project(&id) {
        Ok(true) => {
            for session_id in affected {
                requeue_recall(&state, session_id);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => (StatusCode::NOT_FOUND, "no such project").into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct SetProjectBody {
    /// The project to file this conversation under, or `null` to take it
    /// out of the one it is in.
    project_id: Option<String>,
}

/// File a conversation under a project, or take it out of one.
///
/// Nothing about the conversation changes: its messages, its `task`, its
/// title, its branch and delete behaviour are all as they were. A busy
/// session is refused with the same 409 and the same words `delete_session`
/// and `branch_session` use, because the same thread is still writing to
/// the row this would update.
///
/// A session that exists only in this process has no store row yet, so
/// there is nothing to label and the answer is a 404. The sidebar does not
/// offer the menu on such a row.
async fn set_session_project(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SetProjectBody>,
) -> impl IntoResponse {
    if let Some(session) = state.get(&id) {
        if session.lock().unwrap().running {
            return (StatusCode::CONFLICT, "a turn is running on this session").into_response();
        }
    }
    let mut store = match zorp_agent::Store::open_default() {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    match store.set_session_project(&id, body.project_id.as_deref()) {
        Ok(zorp_agent::SetProject::Done) => {
            requeue_recall(&state, id);
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(zorp_agent::SetProject::NoSuchSession) => {
            (StatusCode::NOT_FOUND, "no such session").into_response()
        }
        Ok(zorp_agent::SetProject::NoSuchProject) => {
            (StatusCode::NOT_FOUND, "no such project").into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Tell the indexer this conversation's label moved, the same way a
/// finished turn tells it the text moved.
///
/// Without this the index catches up on the next timed sweep, which is five
/// minutes by default, and a search scoped to the project a conversation
/// was just moved into would not find it.
#[cfg(feature = "recall")]
fn requeue_recall(state: &AppState, session_id: String) {
    crate::turn::feed_recall(state.recall_indexer.clone(), session_id);
}

#[cfg(not(feature = "recall"))]
fn requeue_recall(_state: &AppState, _session_id: String) {}

/// A session's live state, adopting one the store knows about but this
/// process has not seen.
///
/// Live state is a process-local map and the store outlives the process, so
/// after a restart every session in the sidebar had no entry here. Both the
/// turn endpoint and the event stream answered "no such session", which meant
/// the transcript rendered perfectly and the composer was dead: the server
/// refusing to talk about the conversation it was visibly showing you.
///
/// Only sessions the store recognizes are adopted. An id nobody has heard of
/// still gets a 404, which matters most on the event stream: a browser stops
/// retrying on a 404 and an empty stream that ends at once is a reconnect
/// loop by another name.
fn session_or_adopt(
    state: &AppState,
    id: &str,
) -> Option<std::sync::Arc<std::sync::Mutex<crate::state::SessionState>>> {
    if let Some(session) = state.get(id) {
        return Some(session);
    }
    let stored = zorp_agent::Store::open_default()
        .ok()
        .and_then(|store| store.session_status(id).ok())
        .flatten()
        .is_some();
    stored.then(|| state.create(id))
}

#[derive(Deserialize)]
struct TurnBody {
    message: String,
    /// Look at earlier conversations before answering this one.
    ///
    /// Absent means no, which is the answer for every caller that has not
    /// heard of this. Retrieval is per message rather than per session on
    /// purpose: it spends context and it puts text from old conversations,
    /// tool results and fetched pages included, in front of the model, so
    /// it is a thing to choose each time and not a mode to leave on.
    #[serde(default)]
    memory: bool,
    /// An installed skill the person chose for this one message.
    ///
    /// A name, never a body: the server checks it against the registry and
    /// puts one sentence on the seed asking the model to load it with the
    /// `skill` tool. There is no route that loads a skill, and this does not
    /// become one. Absent means the person named none.
    #[serde(default)]
    skill: Option<String>,
    /// The saved connection to run this message on, by id, and the model
    /// there. Sending either sets both, with an empty or missing value
    /// meaning the default; sending neither keeps what the conversation
    /// already runs on. A client that has not heard of connections sends
    /// neither and nothing changes for it.
    #[serde(default)]
    connection: Option<String>,
    #[serde(default)]
    model: Option<String>,
    /// Files to go with the message. See [`crate::attachments`].
    #[serde(default)]
    attachments: Vec<crate::attachments::Upload>,
}

#[derive(Deserialize)]
struct PanelBody {
    /// A short name for what is under review, shown in the report.
    label: String,
    /// The material itself.
    body: String,
    /// Which lenses to run, by name. Absent or empty runs the whole
    /// default panel.
    #[serde(default)]
    lenses: Vec<String>,
}

/// What the browser asks a Zorp mode run for.
///
/// The pre-registration trio is all-or-nothing, the same as the CLI's
/// three flags: required on the first attempt for a track, and after
/// that either left out or matching what is already on file.
/// `investigate::run` is what enforces the match. Leaving them out here
/// means "use what is already recorded".
#[cfg(feature = "research")]
#[derive(Deserialize)]
struct InvestigateBody {
    question: String,
    #[serde(default)]
    metric_name: Option<String>,
    #[serde(default)]
    kill_threshold: Option<f64>,
    #[serde(default)]
    threshold_direction: Option<String>,
    /// Ask at every research checkpoint instead of approving them all.
    ///
    /// Defaults to off, so a client that does not know about it gets what
    /// it always got. Per request and never saved: it is a promise to be
    /// watching, not a preference.
    #[serde(default)]
    interactive_checkpoints: bool,
}

/// The question whose ledger to read.
#[cfg(feature = "research")]
#[derive(Deserialize)]
struct LedgerQuery {
    question: String,
}

/// The lenses a panel can be built from.
///
/// A read of a code-defined list, so the browser can offer the choice
/// without being the thing that decides what a reviewer is told. A
/// browser that could send instructions could send one reviewer the
/// answer it wanted.
async fn list_lenses() -> Json<serde_json::Value> {
    let lenses: Vec<serde_json::Value> = zorp_agent::default_lenses()
        .iter()
        .map(|l| serde_json::json!({"name": l.name, "instruction": l.instruction}))
        .collect();
    Json(serde_json::json!({ "lenses": lenses }))
}

#[derive(Deserialize)]
struct CompactBody {
    /// What to steer the summary toward, from `/compact <focus>`.
    ///
    /// A person's own words, and untrusted like any other: it is fenced as
    /// a preference when it reaches the model and can change no rule about
    /// what the summary must contain.
    #[serde(default)]
    focus: Option<String>,
}

/// Summarize the older part of this conversation, because a person asked.
///
/// The window does not have to be known. Auto-compaction needs a target to
/// be over and there is none without `ZORP_CONTEXT_TOKENS`, but a person
/// asking is its own trigger, so this works in every configuration.
///
/// A running turn is refused with the same 409 and the same words
/// `delete_session` and `branch_session` use: the turn's thread is writing
/// to the transcript this would summarize, and a boundary taken mid-turn
/// would name a message the turn has already moved past.
///
/// A conversation too short to compact answers 200 and says so, rather than
/// doing nothing. That is the difference between a command that declined
/// and a command that broke, and the words are Claude Code's because that
/// is the sentence a person is most likely to have seen before.
///
/// **Nothing in `messages` is written, rewritten, or deleted.** The row
/// goes to `compactions`, and the next turn seeds from it.
async fn compact_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<CompactBody>,
) -> impl IntoResponse {
    if let Some(session) = state.get(&id) {
        if session.lock().unwrap().running {
            return (StatusCode::CONFLICT, "a turn is running on this session").into_response();
        }
    }
    let settings = state.settings.clone();
    let workspace = state.workspace_root();
    let session = state.get(&id);
    let focus = body
        .focus
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(str::to_string);

    let answered = tokio::task::spawn_blocking(move || {
        crate::compaction::compact_stored(&id, focus, &settings, workspace.as_deref(), session)
    })
    .await;

    match answered {
        Ok(Ok(crate::compaction::Compacted::TooShort)) => Json(json!({
            "compacted": false,
            "reason": zorp_agent::compaction::NOT_ENOUGH,
        }))
        .into_response(),
        Ok(Ok(crate::compaction::Compacted::Done {
            boundary_seq,
            tokens_before,
            tokens_after,
        })) => Json(json!({
            "compacted": true,
            "boundary_seq": boundary_seq,
            "tokens_before": tokens_before,
            "tokens_after": tokens_after,
        }))
        .into_response(),
        Ok(Err(crate::compaction::CompactError::NoSuchSession)) => {
            (StatusCode::NOT_FOUND, "no such session").into_response()
        }
        Ok(Err(crate::compaction::CompactError::Failed(reason))) => {
            (StatusCode::BAD_GATEWAY, reason).into_response()
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "compaction crashed".to_string(),
        )
            .into_response(),
    }
}

/// Launch a review panel on this session.
///
/// 202 and the same 409 as `start_turn`, for the same reason: a panel
/// occupies the session, and a panel interleaved with a turn would put
/// two conversations under one sequence counter. It answers the
/// existing stop endpoint too, so a panel is stoppable with the control
/// that is already on the page.
///
/// An empty body is refused rather than sent to five reviewers. Five
/// agents asked to review nothing produce five confident answers about
/// nothing, which costs five requests and reads exactly like a real
/// panel.
async fn start_panel(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PanelBody>,
) -> impl IntoResponse {
    let Some(session) = session_or_adopt(&state, &id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    if body.body.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "nothing to review: the material is empty",
        )
            .into_response();
    }
    let Some(workspace) = state.workspace_root() else {
        return (StatusCode::CONFLICT, crate::workspace::NO_WORKSPACE).into_response();
    };
    if session.lock().unwrap().running {
        return (StatusCode::CONFLICT, "a turn is already running").into_response();
    }
    crate::panel::spawn_panel(
        session,
        crate::panel::PanelRequest {
            label: body.label,
            body: body.body,
            lenses: body.lenses,
        },
        state.settings,
        workspace,
    );
    StatusCode::ACCEPTED.into_response()
}

/// Zorp mode: one pre-registered `investigate` attempt, launched from
/// the browser.
///
/// There is no aryabhatta engine to call. aryabhatta is record plus
/// readers and ships no command on purpose; `investigate` is what writes
/// to it. So this endpoint runs one attempt, and the ledger endpoint
/// below reads back what landed.
///
/// 202 and the same 409 as `start_turn`, for the same reason: an attempt
/// occupies the session, and an attempt interleaved with a turn would
/// put two conversations under one sequence counter. It answers the
/// existing stop endpoint too, so the control already on the page
/// reaches it.
///
/// A person presses this. There is no tool that reaches it and there
/// must never be one: an attempt writes to a pre-registered evidence
/// record and to the aryabhatta ledger, so a model that could start one
/// could feed the record it is later read against.
#[cfg(feature = "research")]
async fn start_investigate(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<InvestigateBody>,
) -> impl IntoResponse {
    let Some(session) = session_or_adopt(&state, &id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    let request = crate::investigate::InvestigateRequest {
        question: body.question,
        metric_name: body.metric_name,
        kill_threshold: body.kill_threshold,
        threshold_direction: body.threshold_direction,
        interactive_checkpoints: body.interactive_checkpoints,
    };
    // Checked before the session is occupied. A request that cannot run
    // comes back as a refused request, not as an error frame on a stream
    // the browser has to be watching to see.
    if let Err(e) = crate::investigate::check_request(&request) {
        return (StatusCode::BAD_REQUEST, e.message()).into_response();
    }
    let Some(workspace) = state.workspace_root() else {
        return (StatusCode::CONFLICT, crate::workspace::NO_WORKSPACE).into_response();
    };
    if session.lock().unwrap().running {
        return (StatusCode::CONFLICT, "a turn is already running").into_response();
    }
    crate::investigate::spawn_investigate(session, request, state.settings.clone(), workspace);
    StatusCode::ACCEPTED.into_response()
}

/// The same endpoint on a server built without `research`.
///
/// 501 rather than a missing route. A browser that gets a 404 cannot
/// tell "this server does not do that" from "you typed the URL wrong",
/// and the page has to be able to say which one it is.
#[cfg(not(feature = "research"))]
async fn start_investigate(
    Path(_id): Path<String>,
    body: Option<Json<serde_json::Value>>,
) -> impl IntoResponse {
    let _ = body;
    (StatusCode::NOT_IMPLEMENTED, RESEARCH_ABSENT).into_response()
}

#[cfg(not(feature = "train"))]
const TRAIN_ABSENT: &str = "this zorp-web was built without the train feature, so developer mode \
     is not compiled in. Rebuild it with --features train.";

/// Every `/api/dev` path on a server built without `train`.
///
/// A fallback rather than one handler per route: the set of developer mode
/// routes is the gated crate's business, and enumerating them here would be a
/// second list to keep in step with it.
#[cfg(not(feature = "train"))]
async fn dev_absent() -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, TRAIN_ABSENT).into_response()
}

#[cfg(not(feature = "research"))]
const RESEARCH_ABSENT: &str = "this zorp-web was built without the research feature, so it cannot \
     run an investigation. Rebuild it with --features research.";

/// Whether Zorp mode can run here, and whether it will forecast.
///
/// Two facts the page cannot work out for itself. `available` is what
/// this binary was built with. `forecasting` is whether `ZORP_FORECAST`
/// is set in the server's environment, which is what decides whether an
/// attempt records an expectation at all.
///
/// Reported, never set. Forecasting costs a model call on every attempt
/// and is off unless the person running the server turned it on. A
/// browser control that flipped it would be one page changing what the
/// whole server does for everyone using it.
async fn investigate_status() -> Json<serde_json::Value> {
    #[cfg(feature = "research")]
    let forecasting = zorp_agent::investigate::forecasting_enabled();
    #[cfg(not(feature = "research"))]
    let forecasting = false;
    Json(json!({
        "available": cfg!(feature = "research"),
        "forecasting": forecasting,
    }))
}

/// Read back what a track's attempts recorded.
///
/// A read and nothing else. It opens no run record that is not already
/// there, it asks no model anything, and it names no column holding
/// model-authored text. Detection is code and interpreting is somebody
/// else's job, which is the split the whole subsystem rests on.
#[cfg(feature = "research")]
async fn investigate_ledger(
    State(state): State<AppState>,
    Query(params): Query<LedgerQuery>,
) -> impl IntoResponse {
    if params.question.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "no question given").into_response();
    }
    // The track being read belongs to a workspace, so there is nothing to
    // read until one is chosen. Same status and sentence as a turn.
    let Some(root) = state.workspace_root() else {
        return (StatusCode::CONFLICT, crate::workspace::NO_WORKSPACE).into_response();
    };
    // A running attempt holds the project's DuckDB lock and this read
    // opens the project for itself, so doing it now would deadlock rather
    // than return late. Refused with a sentence saying where the numbers
    // are instead: a run in progress puts its own ledger on the event
    // stream after every attempt, read on the thread that holds the lock.
    if state.any_running() {
        return (
            StatusCode::CONFLICT,
            "an investigation is running and holds the run record open. \
             Its ledger is on the event stream after every attempt; this \
             read is for a run that has finished.",
        )
            .into_response();
    }
    match crate::investigate::read_ledger(&root, &params.question) {
        Ok(ledger) => Json(ledger).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

#[cfg(not(feature = "research"))]
async fn investigate_ledger() -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, RESEARCH_ABSENT).into_response()
}

async fn start_turn(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<TurnBody>, JsonRejection>,
) -> impl IntoResponse {
    let body = match body {
        Ok(Json(body)) => body,
        // The framework's own words for this are "length limit exceeded".
        Err(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return (e.status(), crate::attachments::TOO_LARGE).into_response();
        }
        Err(e) => return e.into_response(),
    };
    let Some(session) = session_or_adopt(&state, &id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    // Nothing runs until somebody has chosen a directory to run it in.
    // 409 and this exact sentence: the browser matches on both and opens
    // its directory picker rather than showing an error.
    let Some(workspace) = state.workspace_root() else {
        return (StatusCode::CONFLICT, crate::workspace::NO_WORKSPACE).into_response();
    };
    // Two turns on one agent would interleave into a corrupt transcript.
    if session.lock().unwrap().running {
        return (StatusCode::CONFLICT, "a turn is already running").into_response();
    }
    // A chosen skill is a name, checked here against the same registry the
    // agent registers before the turn starts. An unknown name is a 400 that
    // names it, never a search and never joined onto a path. The body is
    // never carried: the turn asks the model to load the skill, it does not
    // load one itself.
    let chosen_skill = match body.skill {
        Some(name) if !name.is_empty() => {
            // The malformed-name check is cheap and does no I/O, so it runs
            // before the directory scan.
            if !zorp_skill::is_valid_skill_name(&name) {
                return (
                    StatusCode::BAD_REQUEST,
                    format!("no installed skill named {name:?}"),
                )
                    .into_response();
            }
            // Discovering skills walks and parses the scope directories, so
            // it runs on a blocking thread rather than stalling the async
            // worker. Checked against the installed registry and nothing
            // finer: the picker offers every installed skill (#252), and
            // whether the model is actually offered a given one is reported
            // back to the person by the "did not load" line rather than
            // refused here, which would reject a valid name over a routing
            // decision the picker did not make.
            let ws = workspace.clone();
            let installed_names = tokio::task::spawn_blocking(move || {
                discover_skills(Some(ws.as_path()))
                    .0
                    .into_iter()
                    .map(|s| s.name)
                    .collect::<Vec<String>>()
            })
            .await
            .unwrap_or_default();
            if !installed_names.contains(&name) {
                return (
                    StatusCode::BAD_REQUEST,
                    format!("no installed skill named {name:?}"),
                )
                    .into_response();
            }
            Some(name)
        }
        _ => None,
    };
    let connection = match connection_choice(&state, body.connection, body.model) {
        Ok(choice) => choice,
        Err(message) => {
            return (StatusCode::BAD_REQUEST, message).into_response();
        }
    };
    // Last, so a message refused for any other reason writes nothing.
    if !body.attachments.is_empty() && body.message.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            "write a message to go with the files",
        )
            .into_response();
    }
    let ws = workspace.clone();
    let uploads = body.attachments;
    let saved =
        match tokio::task::spawn_blocking(move || crate::attachments::save(&ws, uploads)).await {
            Ok(Ok(saved)) => saved,
            Ok(Err(refusal)) => return refusal.into_response(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        };
    // Saving takes long enough for another tab to have started a turn.
    if session.lock().unwrap().running {
        return (StatusCode::CONFLICT, "a turn is already running").into_response();
    }
    #[cfg(feature = "recall")]
    let recall_indexer = state.recall_indexer.clone();
    #[cfg(not(feature = "recall"))]
    let recall_indexer = ();
    turn::spawn_turn(
        session,
        id,
        body.message,
        saved.keep(),
        body.memory,
        chosen_skill,
        connection,
        workspace,
        state.settings.clone(),
        state.own_port,
        recall_indexer,
    );
    StatusCode::ACCEPTED.into_response()
}

/// Check a turn's connection fields against the saved list. An unknown id
/// is refused rather than run on some other endpoint.
fn connection_choice(
    state: &AppState,
    connection: Option<String>,
    model: Option<String>,
) -> Result<Option<turn::ConnectionChoice>, String> {
    if connection.is_none() && model.is_none() {
        return Ok(None);
    }
    let tidy = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let (connection, model) = (tidy(connection), tidy(model));
    if let Some(id) = &connection {
        if state.settings.lock().unwrap().connection(id).is_none() {
            return Err(format!("no saved connection named {id:?}"));
        }
    }
    Ok(Some((connection, model)))
}

/// Stop the turn that is running on this session.
///
/// 202 rather than 200: the stop is a request, not a completed act. The run
/// ends on its own thread a moment later, and the browser learns that it did
/// from the `stopped` and `done` events on the stream, the same place it
/// learns about every other way a turn can end. Answering 200 here would
/// invite a caller to treat the response as the end of the turn, and it is
/// not: an in-flight tool call still has to unwind first.
///
/// The 409 for a session with nothing running is not pedantry. The browser
/// only shows a stop control while it believes a turn is live, so a 409 means
/// its belief is stale, and it can use the answer to put itself back to idle
/// instead of waiting for a `done` that already came and went.
async fn stop_turn(State(state): State<AppState>, Path(id): Path<String>) -> impl IntoResponse {
    let Some(session) = state.get(&id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    if session.lock().unwrap().stop() {
        StatusCode::ACCEPTED.into_response()
    } else {
        (StatusCode::CONFLICT, "no turn is running").into_response()
    }
}

#[derive(Deserialize)]
struct SteerBody {
    message: String,
}

/// Send a message into the turn that is running, instead of after it.
///
/// 202 means it is waiting for the agent's next step. It joins the
/// transcript as an ordinary user message, word for word, and a `steered`
/// event says when. 409 means there is no turn to take it, which includes a
/// panel and an investigate run: neither can be steered.
async fn steer_turn(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SteerBody>,
) -> impl IntoResponse {
    let Some(session) = state.get(&id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    if body.message.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "message is empty").into_response();
    }
    if session.lock().unwrap().steer(body.message) {
        StatusCode::ACCEPTED.into_response()
    } else {
        (StatusCode::CONFLICT, "no turn is running").into_response()
    }
}

#[derive(Deserialize)]
struct ApproveBody {
    allow: bool,
}

async fn approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ApproveBody>,
) -> impl IntoResponse {
    let Some(session) = state.get(&id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    let approver = session.lock().unwrap().approver.clone();
    match approver {
        Some(a) if a.resolve(body.allow) => StatusCode::OK.into_response(),
        // Nothing was waiting. A stale click from a reloaded page looks like
        // this, and it is not an error worth failing the request over.
        _ => (StatusCode::CONFLICT, "nothing is awaiting approval").into_response(),
    }
}

/// Answer the research checkpoint a Zorp mode run is parked on.
///
/// Its own route rather than a flag on `approve`, because the two
/// questions are not the same one. Declining a tool call means the call
/// does not run. Declining a checkpoint kills the track, and an answer
/// landing on the wrong gate would kill one because somebody said no to a
/// `run_command`.
///
/// A person presses this. No tool reaches it, for the reason no tool
/// starts the run: the answer is written into a pre-registered evidence
/// record.
async fn resolve_checkpoint(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ApproveBody>,
) -> impl IntoResponse {
    let Some(session) = state.get(&id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    let gate = session.lock().unwrap().checkpoint.clone();
    match gate {
        Some(g) if g.resolve(body.allow) => StatusCode::OK.into_response(),
        _ => (StatusCode::CONFLICT, "nothing is awaiting a checkpoint").into_response(),
    }
}

/// End a Zorp mode run after the attempt that is running now.
///
/// Not a stop, and deliberately a separate control from one. A stop
/// cancels the agent where it stands and the run produces no write-up;
/// this lets the attempt finish and be recorded, skips the attempts that
/// would have followed, and still writes the track up over what actually
/// happened.
///
/// One way only. There is no route that clears the flag, because a run
/// that was told to wind down and then told to carry on is a run whose
/// attempt count nobody can state afterwards, and the attempt count is
/// part of what the evidence record means.
async fn stop_after_attempt(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let Some(session) = state.get(&id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    let flag = session.lock().unwrap().stop_after.clone();
    match flag {
        Some(f) => {
            f.store(true, std::sync::atomic::Ordering::SeqCst);
            StatusCode::OK.into_response()
        }
        None => (StatusCode::CONFLICT, "no investigation is running").into_response(),
    }
}

#[derive(Deserialize)]
struct AutoApproveBody {
    on: bool,
}

/// Stand this session's approvals down, or put them back up.
///
/// Off for every new session, on only because this request said so, and gone
/// when the session is. It is the same standing yes the CLI's `/approve`
/// command gives a chat session, with the difference that this one can be
/// taken back in the middle of a run: the flag is read at each approval rather
/// than baked into the agent when the turn started.
///
/// What it cannot do is widen the policy. `Policy::decide` runs first and its
/// `Deny` never reaches the approver at all, so the hard denylist refuses
/// exactly the same commands with this on as with it off. This changes who
/// answers the questions the policy asks, not which questions get asked.
///
/// A pending approval is deliberately left pending. Turning the mode on is not
/// a decision about the specific call already on the user's screen; the
/// browser sends that decision itself, as a separate and visible act.
///
/// Like every route here it sits behind the token gate, which means on
/// loopback it is reachable by anything already able to reach the API. That
/// grants nothing new: the same caller can `POST .../turn` and drive the agent
/// directly, which is strictly more than standing one session's approvals
/// down. The narrower worry is the agent turning this on for itself with an
/// approved `run_command`, and the answer is that it cannot do it unseen. The
/// approval card shows the whole command, and the moment the flag flips the
/// page it flipped is wearing a red banner nobody asked for.
async fn set_auto_approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AutoApproveBody>,
) -> impl IntoResponse {
    let Some(session) = state.get(&id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    let flag = session.lock().unwrap().auto_approve.clone();
    flag.store(body.on, std::sync::atomic::Ordering::SeqCst);
    Json(json!({"auto_approve": body.on})).into_response()
}

/// What this session is currently doing about approvals.
///
/// The browser asks on every reconnect and every session switch, because a
/// mode that is on has to be visible on the page and a reloaded tab knows
/// nothing until it asks.
async fn get_auto_approve(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let Some(session) = state.get(&id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };
    let on = session
        .lock()
        .unwrap()
        .auto_approve
        .load(std::sync::atomic::Ordering::SeqCst);
    Json(json!({"auto_approve": on})).into_response()
}

/// Stream a session's events for as long as the browser is listening.
///
/// The stream is deliberately long lived. It belongs to the session, not to a
/// turn, so a finished turn does not end it: the next message streams down the
/// connection that is already open. Ending it per turn looked harmless and was
/// not, because `EventSource` reconnects on its own whenever the server ends
/// the response. An idle tab on a finished conversation opened a new
/// connection every few seconds forever and sat on a "reconnecting" badge with
/// nothing wrong.
///
/// `Last-Event-ID` is set by the browser automatically on a real reconnect, so
/// a connection that genuinely dropped resumes rather than losing the run.
async fn stream_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let resume_from = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .map(|seq| seq + 1)
        .unwrap_or(0);

    // An unknown session is not an empty stream. An empty stream that ends at
    // once is a reconnect loop by another name. Say plainly that there is
    // nothing to stream: a browser stops retrying on a 404. A session the
    // store knows about is not unknown, only unopened, so it is adopted.
    let Some(session) = session_or_adopt(&state, &id) else {
        return (StatusCode::NOT_FOUND, "no such session").into_response();
    };

    let stream = async_stream::stream! {
        // The backlog only ever grows, so remembering how far along it we are
        // keeps each tick proportional to what is new rather than to the whole
        // conversation, which now matters: this loop runs for hours.
        let mut walked = 0usize;
        loop {
            let batch: Vec<_> = {
                let guard = session.lock().unwrap();
                let batch = guard.backlog[walked..].to_vec();
                walked = guard.backlog.len();
                batch
            };
            for event in batch {
                if event.seq < resume_from {
                    continue;
                }
                let data = serde_json::to_string(&event).unwrap_or_default();
                yield Ok::<_, Infallible>(
                    SseEvent::default().id(event.seq.to_string()).data(data),
                );
            }
            tokio::time::sleep(POLL).await;
        }
    };

    Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

/* ------------------------------------------------------------------ */
/* the workspace                                                       */
/* ------------------------------------------------------------------ */

/// What directory the agent works in, where its generated files go, and
/// what named it. `configured` is the one field the page has to read: false
/// means every turn will be refused until somebody picks a directory.
async fn get_workspace(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(workspace_json(&state))
}

fn workspace_json(state: &AppState) -> serde_json::Value {
    match state.workspace() {
        Ok(chosen) => json!({
            "path": chosen.path.display().to_string(),
            "scratch": chosen.scratch().display().to_string(),
            "source": chosen.source,
            "configured": true,
        }),
        // A path that was named and cannot be used still says what named it,
        // so the page can point at the flag or the variable rather than at
        // the picker. It is not configured either way: nothing will run.
        Err(unusable) => json!({
            "path": null,
            "scratch": null,
            "source": unusable.source(),
            "configured": false,
        }),
    }
}

#[derive(Deserialize)]
struct WorkspaceBody {
    path: String,
}

/// Choose the workspace, and remember the choice.
///
/// The path goes through the one validating function every other source
/// goes through, so a path refused here is refused at startup too, and the
/// refusal is a sentence a person can act on rather than a status code.
///
/// A run in flight refuses the change. The agent is working in the old
/// directory, and swapping it underneath would leave half a turn's output
/// in one place and half in another.
async fn put_workspace(
    State(state): State<AppState>,
    Json(body): Json<WorkspaceBody>,
) -> impl IntoResponse {
    if state.any_running() {
        return (
            StatusCode::CONFLICT,
            "a run is in flight in the current workspace, so wait for it to finish or stop it",
        )
            .into_response();
    }
    let path = match crate::workspace::validate(std::path::Path::new(body.path.trim())) {
        Ok(path) => path,
        Err(reason) => return (StatusCode::BAD_REQUEST, reason).into_response(),
    };
    {
        let mut guard = state.settings.lock().unwrap();
        guard.workspace = Some(path.display().to_string());
        // Persisted like the rest of the non-secret settings, and a failure
        // to write is logged rather than returned for the same reason: the
        // in-memory state is already right, so this request succeeded.
        if let Err(e) = settings::save(&guard.to_persisted()) {
            eprintln!(
                "zorp-web: could not persist the workspace to {}: {e}",
                settings::config_path().display()
            );
        }
    }
    Json(workspace_json(&state)).into_response()
}

#[derive(Deserialize)]
struct BrowseQuery {
    path: Option<String>,
    hidden: Option<String>,
}

/// List the subdirectories of one directory, so somebody can pick a
/// workspace without typing a path.
///
/// See `crate::workspace::browse`: directory names only, never a file name
/// and never a file's contents. It is exactly as exposed as the shell the
/// agent already runs on this machine, which is why this server refuses a
/// non-loopback bind without a token.
async fn browse_workspace(Query(query): Query<BrowseQuery>) -> impl IntoResponse {
    use crate::workspace::BrowseError;
    let hidden = matches!(query.hidden.as_deref(), Some("1") | Some("true"));
    match crate::workspace::browse(query.path.as_deref(), hidden) {
        Ok(listing) => Json(serde_json::to_value(listing).unwrap_or_default()).into_response(),
        Err(BrowseError::NotAbsolute(why)) => (StatusCode::BAD_REQUEST, why).into_response(),
        Err(BrowseError::Missing(why)) => (StatusCode::NOT_FOUND, why).into_response(),
        Err(BrowseError::Denied(why)) => (StatusCode::FORBIDDEN, why).into_response(),
    }
}

/// The effective model configuration plus, for each field, where it came
/// from. `has_api_key` is the only thing said about the key itself: the
/// `Resolved` type this serializes has no field that could carry it.
async fn get_settings(State(state): State<AppState>) -> Json<serde_json::Value> {
    let resolved = state.settings.lock().unwrap().resolve();
    Json(serde_json::to_value(resolved).unwrap_or_default())
}

/// Validate and store a settings change. An unknown provider string is a 400
/// with a readable message, not a panic; everything else is accepted as
/// given. The updated, non-secret fields are persisted to disk immediately,
/// so a restart keeps whatever was last saved; a failure to write is logged
/// rather than failing the request, since the in-memory state (what the next
/// turn actually uses) is already correct either way.
async fn put_settings(
    State(state): State<AppState>,
    Json(body): Json<settings::PutSettings>,
) -> impl IntoResponse {
    let resolved = {
        let mut guard = state.settings.lock().unwrap();
        if let Err(message) = guard.apply(&body) {
            return (StatusCode::BAD_REQUEST, message).into_response();
        }
        let persisted = guard.to_persisted();
        if let Err(e) = settings::save(&persisted) {
            eprintln!(
                "zorp-web: could not persist settings to {}: {e}",
                settings::config_path().display()
            );
        }
        guard.resolve()
    };
    Json(serde_json::to_value(resolved).unwrap_or_default()).into_response()
}

#[derive(Deserialize)]
struct ModelsQuery {
    base_url: Option<String>,
}

/// Proxy `GET {base_url}/models`. Never a 500: an unreachable or non-JSON
/// endpoint is a normal, expected outcome for a settings panel probing
/// whatever the user just typed, and is reported as an empty list with a
/// reason instead. See `settings::fetch_models` for the SSRF-shape note.
///
/// The listing goes out with a key when one is available, because a
/// locally protected endpoint (oMLX with `--api-key`) rejects an
/// anonymous listing and the panel then reads as "not connecting". A
/// POST body of `{"base_url": ..., "api_key": ...}` carries a candidate
/// key the panel has not saved yet; without one the stored key is used.
/// The candidate rides in a body, never the query string, so a secret
/// does not end up in URLs.
async fn list_models(
    State(state): State<AppState>,
    Query(query): Query<ModelsQuery>,
    body: axum::body::Bytes,
) -> Json<serde_json::Value> {
    let sent = serde_json::from_slice::<serde_json::Value>(&body).ok();
    let field = |name: &str| {
        sent.as_ref()
            .and_then(|v| v.get(name))
            .and_then(|u| u.as_str())
            .map(str::to_string)
            .filter(|u| !u.trim().is_empty())
    };
    // A saved connection lists with its own endpoint and its own key, so
    // the per-conversation model picker never sends one provider's key to
    // another's host.
    let saved = field("connection").and_then(|id| {
        let settings = state.settings.lock().unwrap();
        settings
            .connection(&id)
            .map(|c| (c.base_url.clone(), settings.connection_key(&id)))
    });
    let (base_url, api_key) = match saved {
        Some((url, key)) => (url, field("api_key").or(key)),
        None => (
            field("base_url").or(query.base_url).unwrap_or_default(),
            field("api_key").or_else(|| state.settings.lock().unwrap().api_key.clone()),
        ),
    };
    let listed_url = base_url.clone();
    let result =
        tokio::task::spawn_blocking(move || settings::fetch_models(&base_url, api_key.as_deref()))
            .await
            .unwrap_or_else(|e| settings::ModelsResult {
                error: Some(format!("internal error: {e}")),
                ..settings::ModelsResult::default()
            });
    // What the listing said about windows is kept for the skill offer, which
    // reads a stated `context_length` as one of its two facts. Only from a
    // listing that answered: a failed probe says nothing about any model.
    if result.error.is_none() {
        state
            .settings
            .lock()
            .unwrap()
            .record_listing(&listed_url, &result.details);
    }
    // `models` is the bare id list every existing caller reads and it does
    // not change. `details` is the same models with whatever else the
    // endpoint said about each, which for OpenRouter is what separates a
    // free model from a paid one.
    Json(json!({
        "models": result.models,
        "details": result.details,
        "error": result.error,
    }))
}

/// Check that an endpoint answers at all. Reuses the models probe: a 2xx
/// JSON response to `/models` is good enough evidence that the base URL is a
/// real, reachable OpenAI-compatible server without spending a real
/// completion call (and its tokens) just to say so.
///
/// A body of `{"base_url": "..."}` tests that candidate and stores nothing.
/// Without it, the saved configuration is tested instead, which is what a
/// bare `curl -X POST` gets. The candidate form exists because the panel's
/// Test button otherwise had to save the form before it could test it, so a
/// button that reads like a question overwrote the stored config to ask it,
/// and an address that turned out to be wrong took the working one with it.
///
/// The body is read as bytes and parsed here rather than through a `Json`
/// extractor because an absent body is the normal case, not a rejection.
async fn test_connection(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Json<serde_json::Value> {
    let sent = serde_json::from_slice::<serde_json::Value>(&body).ok();
    let field = |name: &str| {
        sent.as_ref()
            .and_then(|v| v.get(name))
            .and_then(|u| u.as_str())
            .map(str::to_string)
            .filter(|u| !u.trim().is_empty())
    };

    // Resolved once, so a field the caller did not send falls back to the
    // configured value rather than to a hardcoded default. The whole point
    // is to test the settings that would actually be used.
    let resolved = state.settings.lock().unwrap().resolve();
    let candidate_base = field("base_url");
    if candidate_base.is_none() && !resolved.configured {
        return Json(json!({"ok": false, "reason": "no model is configured yet"}));
    }
    let base_url = candidate_base.unwrap_or(resolved.base_url);
    let model = field("model").unwrap_or(resolved.model);
    let provider = field("provider")
        .and_then(|p| p.parse().ok())
        .unwrap_or(resolved.provider);
    // The stored key is never returned by `resolve`, on purpose, so it is
    // read from the settings state directly here.
    let api_key = field("api_key").or_else(|| state.settings.lock().unwrap().api_key.clone());

    let outcome = tokio::task::spawn_blocking(move || {
        settings::probe_completion(&base_url, provider, &model, api_key.as_deref())
    })
    .await
    .unwrap_or_else(|e| Err(format!("internal error: {e}")));

    match outcome {
        Ok(()) => Json(json!({"ok": true})),
        Err(reason) => Json(json!({"ok": false, "reason": reason})),
    }
}

#[derive(Deserialize)]
struct ArtifactQuery {
    path: Option<String>,
    /// `text` asks for the readable text in a document rather than the
    /// document. Only a file with a reader behind it has a text form, so on
    /// anything else it is ignored rather than refused.
    ///
    /// This exists for the PDF, which is the one type with two useful
    /// answers: the file, for the browser's viewer, and the words in it, for
    /// a browser that has no viewer to give it to.
    #[serde(rename = "as")]
    form: Option<String>,
}

/// List the files under the workspace that `read_artifact` would serve.
///
/// Empty rather than an error when no workspace is configured: a UI asking
/// "what is there" and being told "nothing" is a working answer, while a 500
/// would make the pane look broken on a server that simply has the feature
/// switched off.
async fn list_artifacts(State(state): State<AppState>) -> Json<serde_json::Value> {
    let Some(root) = state.workspace_root() else {
        return Json(json!({"files": [], "truncated": false}));
    };
    let listing = tokio::task::spawn_blocking(move || crate::artifacts::list(&root))
        .await
        .unwrap_or(crate::artifacts::Listing {
            files: Vec::new(),
            truncated: false,
        });
    Json(serde_json::to_value(listing).unwrap_or_default())
}

/// Serve one file, by a path relative to the workspace root.
///
/// The headers are not decoration. `nosniff` stops the browser
/// second-guessing the declared type, and the `sandbox` CSP means a served
/// file cannot reach the rest of this origin even if the browser does decide
/// to execute something in it. See `crate::artifacts` for the traversal
/// rules, and the header block at the bottom of this function for why a PDF
/// gets a different one word of that policy from an SVG.
async fn read_artifact(
    State(state): State<AppState>,
    Query(query): Query<ArtifactQuery>,
) -> axum::response::Response {
    use crate::artifacts::{self, Refusal};

    let Some(root) = state.workspace_root() else {
        return refuse(
            StatusCode::NOT_FOUND,
            "no workspace is chosen, so there is nothing to serve",
        );
    };
    let requested = query.path.unwrap_or_default();
    if requested.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no path given");
    }

    let resolved = tokio::task::spawn_blocking(move || artifacts::resolve(&root, &requested)).await;
    let path = match resolved {
        Ok(Ok(p)) => p,
        Ok(Err(Refusal::Outside)) => {
            return refuse(
                StatusCode::FORBIDDEN,
                "that path is outside this server's workspace",
            )
        }
        Ok(Err(Refusal::Missing)) => {
            return refuse(StatusCode::NOT_FOUND, "no such file in this workspace")
        }
        Ok(Err(Refusal::UnsupportedType)) => {
            return refuse(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "this endpoint does not serve that kind of file",
            )
        }
        Err(e) => {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("internal error: {e}"),
            )
        }
    };

    // Size is checked before reading, not after, so an enormous file never
    // makes it into memory at all. What counts as enormous depends on what
    // the file is for: text is rendered by the page and a picture is not.
    let served = artifacts::served_as(&path).unwrap_or(artifacts::Served::Text);
    let cap = match served {
        artifacts::Served::Text => artifacts::MAX_TEXT_BYTES,
        artifacts::Served::Document(_) | artifacts::Served::Pdf => artifacts::MAX_DOCUMENT_BYTES,
        artifacts::Served::Image | artifacts::Served::Sandboxed => artifacts::MAX_BINARY_BYTES,
    };
    match std::fs::metadata(&path) {
        Ok(m) if m.len() > cap => {
            return refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "that file is {} bytes, over the {cap} this pane will render",
                    m.len()
                ),
            )
        }
        Ok(_) => {}
        Err(e) => return refuse(StatusCode::NOT_FOUND, e.to_string()),
    }

    let body = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => return refuse(StatusCode::NOT_FOUND, e.to_string()),
    };

    // Which of the two things this response carries. An office file is a zip
    // of XML and is only ever the text in it; a PDF is the file itself unless
    // something says otherwise. Two things say otherwise, and they are the
    // two ways the browser's viewer would have shown nothing: the caller
    // asked for the text because it has no viewer, or the file is not a PDF
    // at all and the viewer would draw a broken-document icon over it.
    let wants_text = query.form.as_deref() == Some("text");
    let form = match served {
        artifacts::Served::Document(_) => artifacts::Form::Markdown,
        artifacts::Served::Pdf if wants_text => artifacts::Form::Markdown,
        // Plain text and not markdown, because this one is read inside the
        // frame by the browser rather than by the page's renderer, and a
        // browser handed `text/markdown` offers to save it instead of
        // showing it.
        artifacts::Served::Pdf if !crate::pdf::looks_like_pdf(&body) => artifacts::Form::PlainText,
        _ => artifacts::Form::Bytes,
    };
    let mime = artifacts::response_type(&path, form).unwrap_or("application/octet-stream");

    // The readers run on a blocking thread. Reading is slow enough to matter
    // on a long document, and both are parsers pointed at a file a model
    // wrote or downloaded, so a panic in one has to end that request and
    // nothing else. `spawn_blocking` gives both: a panicking task comes back
    // as a join error rather than taking the server with it. See
    // `crate::documents` for the caps that make reading an archive safe.
    let body = match (form, artifacts::extraction(&path)) {
        (artifacts::Form::Bytes, _) | (_, None) => body,
        (_, Some(kind)) => {
            let read = tokio::task::spawn_blocking(move || match kind {
                artifacts::Extraction::Office(kind) => {
                    crate::documents::to_markdown(kind, &body).map_err(|e| e.to_string())
                }
                artifacts::Extraction::Pdf => {
                    crate::pdf::to_markdown(&body).map_err(|e| e.to_string())
                }
            })
            .await;
            match read {
                Ok(Ok(text)) => text.into_bytes(),
                // A file that is not really the format its name claims is an
                // ordinary outcome when a model wrote it, so it gets a sentence
                // rather than a 500 or a blank pane.
                Ok(Err(why)) => {
                    return refuse(StatusCode::UNPROCESSABLE_ENTITY, why);
                }
                Err(_) => {
                    return refuse(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "reading this document crashed the reader, so there is nothing to show",
                    );
                }
            }
        }
    };

    let mut headers = HeaderMap::new();
    headers.insert("content-type", mime.parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert("content-security-policy", sandbox_policy(served, form));
    // Inline, because the point is to show it in the pane. The sandbox above
    // is what makes that safe, not the disposition.
    headers.insert("content-disposition", "inline".parse().unwrap());
    (headers, body).into_response()
}

/// The `Content-Security-Policy` for one served file.
///
/// A bare `sandbox`, with no `allow-` token, is the default and the one every
/// type but a PDF gets. It puts the document in a unique origin with
/// scripting off, so script inside an SVG or an HTML file this server did not
/// write neither runs nor has a handle on the page that framed it.
///
/// A PDF gets one token more, and only one. The browser's PDF viewer is
/// itself a scripted document, and under a bare `sandbox` it does not start:
/// the pane showed a broken-document icon on grey, which is what the previous
/// attempt at this ran into. `sandbox allow-scripts` is what was measured to
/// work, in Chrome 151 on macOS, and it keeps the part that matters. Without
/// `allow-same-origin` the document is still in an opaque origin: reading
/// `parent.document`, `parent.location` or `localStorage` from inside one
/// throws `SecurityError`, `window.origin` is `null`, and the framing page's
/// title is untouched. That was measured too, with a hostile page served
/// under exactly this header, not argued from the spec.
///
/// The iframe that holds a PDF therefore carries no `sandbox` attribute,
/// because any value of it stops the viewer starting, including
/// `allow-scripts`. This header is the whole of the isolation for that frame,
/// which is the reason a PDF is its own `Served` variant rather than a third
/// `Sandboxed` one: the two must not drift into sharing a policy.
///
/// A PDF read for its text is text, so it goes back to the bare `sandbox`.
/// A refusal from this endpoint, under headers as inert as a served file's.
///
/// These land inside the pane's frame now. A `.pdf` the reader could not read
/// is answered right here, with no page in the middle to catch it, and the
/// frame that shows it carries no `sandbox` attribute of its own. So the
/// sentence goes out declared, `nosniff`ed and sandboxed like everything else
/// this endpoint sends, rather than as a bare body a browser is left to make
/// its own mind up about.
fn refuse(status: StatusCode, message: impl Into<String>) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-type",
        axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        "x-content-type-options",
        axum::http::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "content-security-policy",
        axum::http::HeaderValue::from_static("sandbox"),
    );
    (status, headers, message.into()).into_response()
}

fn sandbox_policy(
    served: crate::artifacts::Served,
    form: crate::artifacts::Form,
) -> axum::http::HeaderValue {
    use crate::artifacts::{Form, Served};
    let policy = match (served, form) {
        (Served::Pdf, Form::Bytes) => "sandbox allow-scripts",
        _ => "sandbox",
    };
    axum::http::HeaderValue::from_static(policy)
}

/* ------------------------------------------------------------------ */
/* conversation search                                                 */
/* ------------------------------------------------------------------ */

/// Whether this server can search the conversations it holds, and what it
/// would use to do it.
///
/// Answered by every build. A page that got a 404 here would have to guess
/// whether the feature is off or the server is old, and the two want
/// different words on screen.
#[cfg(not(feature = "recall"))]
async fn recall_status() -> Json<serde_json::Value> {
    Json(json!({
        "available": false,
        "reason": "this server was built without the `recall` feature, so conversation search is off",
        "endpoint": null,
        "model": null,
        "conversations": 0,
        "store_conversations": 0,
        "chunks": 0,
        "running": false,
        "ready": false,
        "memory": false,
    }))
}

#[cfg(feature = "recall")]
async fn recall_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let indexer = state.recall_indexer.clone();
    let status = tokio::task::spawn_blocking(move || crate::recall::status(indexer.as_ref()))
        .await
        .expect("recall status does not panic");
    Json(json!({
        "available": status.available,
        "reason": status.reason,
        "endpoint": status.endpoint,
        "model": status.model,
        "conversations": status.conversations,
        "store_conversations": status.store_conversations,
        "chunks": status.chunks,
        "running": status.running,
        "ready": status.ready,
        // Whether a turn can be told to read this index, which is a
        // separate build-time choice from whether the sidebar can search
        // it. The page needs it to decide whether to offer the box, and
        // answering it in every build keeps the browser from guessing.
        "memory": cfg!(feature = "memory"),
    }))
}

#[cfg(not(feature = "recall"))]
async fn recall_index() -> impl IntoResponse {
    (
        StatusCode::NOT_IMPLEMENTED,
        "this server was built without the `recall` feature, so there is nothing to index",
    )
}

/// Bring the index up to date with the store.
///
/// Kept for scripts and tests that need to force a pass. A running server
/// sends it through the same worker as startup, periodic and per-session
/// indexing, so no two passes can interleave.
#[cfg(feature = "recall")]
async fn recall_index(State(state): State<AppState>) -> impl IntoResponse {
    let indexer = state.recall_indexer.clone();
    match tokio::task::spawn_blocking(move || match indexer {
        Some(indexer) => indexer.sweep(),
        None => crate::recall::reindex(),
    })
    .await
    {
        Ok(Ok(report)) => Json(json!({
            "indexed": report.indexed,
            "skipped": report.skipped,
            "removed": report.removed,
            "chunks": report.chunks,
        }))
        .into_response(),
        Ok(Err(e)) => recall_failure(e).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "indexing crashed".to_string(),
        )
            .into_response(),
    }
}

#[cfg(feature = "recall")]
#[derive(Deserialize)]
struct RecallSearch {
    #[serde(default)]
    q: String,
    limit: Option<usize>,
    /// Narrow the search to one project. Absent searches everything.
    ///
    /// An id nothing is filed under is not an error: it is a filter that
    /// matches nothing, and the page never sends one it did not just list.
    project: Option<String>,
}

#[cfg(not(feature = "recall"))]
async fn recall_search() -> impl IntoResponse {
    (
        StatusCode::NOT_IMPLEMENTED,
        "this server was built without the `recall` feature, so there is nothing to search",
    )
}

#[cfg(feature = "recall")]
async fn recall_search(Query(params): Query<RecallSearch>) -> impl IntoResponse {
    let limit = params.limit.unwrap_or(crate::recall::DEFAULT_LIMIT);
    match tokio::task::spawn_blocking(move || {
        crate::recall::search(&params.q, limit, params.project.as_deref())
    })
    .await
    {
        Ok(Ok(hits)) => {
            let rows: Vec<serde_json::Value> = hits
                .into_iter()
                .map(|h| {
                    json!({
                        "id": h.conversation_id,
                        "title": h.title,
                        "seq": h.seq,
                        "role": h.role,
                        "snippet": h.snippet,
                        "score": h.score,
                    })
                })
                .collect();
            Json(json!({ "hits": rows })).into_response()
        }
        Ok(Err(e)) => recall_failure(e).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "searching crashed".to_string(),
        )
            .into_response(),
    }
}

/// One place deciding what a recall failure looks like on the wire.
///
/// 503 for anything to do with the embedder, including a configured
/// endpoint that is not on this machine, because in both cases the thing
/// that would produce a vector is not available and the answer is the same:
/// nothing was searched and nothing was sent anywhere. The message is
/// passed through whole, since it is the only thing the page can show and
/// it is already written to be read by a person.
#[cfg(feature = "recall")]
fn recall_failure(e: crate::recall::RecallError) -> (StatusCode, String) {
    use crate::recall::RecallError;
    let status = match e {
        RecallError::Embed(_) => StatusCode::SERVICE_UNAVAILABLE,
        RecallError::EmptyQuery => StatusCode::BAD_REQUEST,
        RecallError::Busy => StatusCode::CONFLICT,
        RecallError::Index(_) | RecallError::Store(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, e.to_string())
}

#[cfg(test)]
mod tests {
    use super::transcript;
    use serde_json::json;
    use zorp_agent::{Message, ToolCall};

    fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
        }
    }

    /// What `run_command` stores for a command that exited 0 with one line
    /// of output: `CommandOutput::render`.
    const LS: &str =
        "exit_status: 0\ntimed_out: false\ncancelled: false\nstdout:\nmain.ts\n\nstderr:\n";

    /// The ask, what the model said before calling, the call, and the
    /// answer come back in that order, and the tool entry carries the live
    /// line's name, the model's phrase and the status derived from the
    /// stored result.
    #[test]
    fn a_described_shell_call_replays_as_a_tool_entry_in_stored_order() {
        let messages = vec![
            Message::system("you are zorp"),
            Message::user("what is in web/src"),
            Message::assistant_with_calls(
                "Let me look.",
                vec![call(
                    "c1",
                    "run_command",
                    json!({"command": "ls web/src", "description": "Listing files in web/src"}),
                )],
            ),
            Message::tool_result("c1", LS),
            Message::assistant("One file: main.ts."),
        ];
        assert_eq!(
            transcript(&messages),
            vec![
                json!({"role": "user", "content": "what is in web/src"}),
                json!({"role": "assistant", "content": "Let me look."}),
                json!({
                    "role": "tool",
                    "name": "run_command(ls web/src)",
                    "summary": "exited 0",
                    "phrase": "Listing files in web/src"
                }),
                json!({"role": "assistant", "content": "One file: main.ts."}),
            ]
        );
    }

    /// A call the model did not describe has no `phrase` key at all, not a
    /// null; a `read_file` call is its bare name with no status, because
    /// none is derived for it, and its `description` is not read.
    #[test]
    fn an_undescribed_call_has_no_phrase_key_and_a_read_file_is_its_bare_name() {
        let messages = vec![
            Message::user("look"),
            Message::assistant_with_calls(
                "",
                vec![
                    call("c1", "run_command", json!({"command": "ls"})),
                    call(
                        "c2",
                        "read_file",
                        json!({"path": "a.txt", "description": "Reading a.txt"}),
                    ),
                ],
            ),
            Message::tool_result("c1", LS),
            Message::tool_result("c2", "hello"),
        ];
        let out = transcript(&messages);
        assert_eq!(
            out,
            vec![
                json!({"role": "user", "content": "look"}),
                json!({"role": "tool", "name": "run_command(ls)", "summary": "exited 0"}),
                json!({"role": "tool", "name": "read_file", "summary": ""}),
            ]
        );
        assert!(!serde_json::to_string(&out).unwrap().contains("phrase"));
    }

    /// A call whose result never reached the store still replays, with an
    /// empty status, and the `tool` row is never an entry of its own.
    #[test]
    fn a_call_with_no_stored_result_gets_an_empty_summary() {
        let messages = vec![
            Message::user("go"),
            Message::assistant_with_calls(
                "",
                vec![call("c1", "run_command", json!({"command": "ls"}))],
            ),
            Message::tool_result("stray", LS),
        ];
        assert_eq!(
            transcript(&messages),
            vec![
                json!({"role": "user", "content": "go"}),
                json!({"role": "tool", "name": "run_command(ls)", "summary": ""}),
            ]
        );
    }

    /// A session with no tool calls serializes byte for byte as it did
    /// before tool entries existed, so a browser that predates them reads
    /// the same body.
    #[test]
    fn a_session_without_tool_calls_is_byte_for_byte_what_it_was() {
        let messages = vec![
            Message::system("you are zorp"),
            Message::user("hi"),
            Message::assistant("hello"),
        ];
        let body = serde_json::to_string(&json!({"messages": transcript(&messages)})).unwrap();
        assert_eq!(
            body,
            r#"{"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":"hello"}]}"#
        );
    }
}
