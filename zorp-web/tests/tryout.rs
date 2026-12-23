//! "Test this model": `/api/tryout`, end to end against the scripted
//! provider.
//!
//! The grading and the wording of the block are tested in `zorp-agent`. What
//! is tested here is what the server adds: one run at a time, progress as
//! tasks finish, a cancel that kills the run, the last result, and a clear
//! answer when the `zorp-agent` program is not there. Every run points at a
//! stub on port 0, so nothing here can reach a model somebody is running.

use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use zorp_stub::{scripted_server, Ending, Framing, Reply};
use zorp_web::state::AppState;

const KEY: &str = "sk-tryout-web-secret";

/// The real `zorp-agent`, built now. `cargo test -p zorp-web` does not build
/// another package's binary, and a stale or missing one must not pass or
/// skip quietly, so this asks cargo for it every time. Up to date, that is a
/// second.
// ponytail: assumes the default target layout (no `--target` triple). Read
// `cargo metadata` if these tests ever run cross-compiled.
fn agent_binary() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            // The test binary sits somewhere under target/debug or
            // target/release, and how deep depends on the cargo version, so
            // find that directory by name.
            let test_exe = std::env::current_exe().unwrap();
            let profile_dir = test_exe
                .ancestors()
                .find(|dir| dir.ends_with("debug") || dir.ends_with("release"))
                .expect("the test binary is not under debug or release");
            let mut cargo = std::process::Command::new(env!("CARGO"));
            cargo.args(["build", "-p", "zorp-agent", "--locked", "-j", "4"]);
            // `cargo test` hands this process its own package's variables.
            // Passed on, they read as a changed environment to build scripts
            // that watch them, and this build and the next one from a shell
            // would each undo the other's.
            for (name, _) in std::env::vars() {
                if [
                    "CARGO_PKG_",
                    "CARGO_MANIFEST_",
                    "CARGO_CRATE_",
                    "CARGO_BIN_",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
                    || name == "CARGO_PRIMARY_PACKAGE"
                {
                    cargo.env_remove(&name);
                }
            }
            if profile_dir.ends_with("release") {
                cargo.arg("--release");
            }
            let status = cargo
                .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
                .status()
                .expect("cargo did not run");
            assert!(status.success(), "cargo build -p zorp-agent failed");
            let exe = profile_dir.join(format!("zorp-agent{}", std::env::consts::EXE_SUFFIX));
            assert!(exe.is_file(), "no zorp-agent at {}", exe.display());
            exe
        })
        .clone()
}

/// One streamed reply: text, or one tool call, then the finish event with
/// usage. The same shape `zorp-agent/tests/tryout_cli.rs` scripts.
fn reply(text: &str, tool: Option<(&str, Value)>) -> Reply {
    let mut events = Vec::new();
    if !text.is_empty() {
        events.push(json!({"choices": [{"delta": {"content": text}}]}).to_string());
    }
    let finish = if tool.is_some() { "tool_calls" } else { "stop" };
    if let Some((name, arguments)) = tool {
        events.push(
            json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "id": "call-0",
                "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()},
            }]}}]})
            .to_string(),
        );
    }
    events.push(
        json!({
            "choices": [{"delta": {}, "finish_reason": finish}],
            "usage": {"prompt_tokens": 100, "completion_tokens": 40},
        })
        .to_string(),
    );
    Reply::Scripted {
        events: events.into(),
        ending: Ending::Done,
    }
}

struct Server {
    addr: SocketAddr,
    stub: String,
}

/// A server whose settings name a stub that answers with `script`. The
/// settings are set on the state, never through the environment or a file.
async fn spawn(script: Vec<Reply>, agent: PathBuf) -> Server {
    let (stub, _connections) = scripted_server(Framing::CloseDelimited, script);
    let state = AppState::with_token(None).with_tryout_agent(agent);
    {
        let mut settings = state.settings.lock().unwrap();
        settings.base_url = Some(format!("http://{stub}/v1"));
        settings.model = Some("stub-model".to_string());
        settings.api_key = Some(KEY.to_string());
        settings.sandbox = Some("off".to_string());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, zorp_web::api::router_with_state(state))
            .await
            .unwrap();
    });
    Server {
        addr,
        stub: stub.to_string(),
    }
}

fn call(request: ureq::Request, body: Option<Value>) -> (u16, String) {
    let result = match body {
        Some(body) => request.send_json(body),
        None => request.call(),
    };
    match result {
        Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
        Err(e) => panic!("request failed: {e}"),
    }
}

impl Server {
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    async fn get(&self) -> (Value, String) {
        let url = self.url("/api/tryout");
        let (status, body) = tokio::task::spawn_blocking(move || call(ureq::get(&url), None))
            .await
            .unwrap();
        assert_eq!(status, 200, "{body}");
        (serde_json::from_str(&body).unwrap(), body)
    }

    async fn post(&self, path: &str, body: Option<Value>) -> (u16, String) {
        let url = self.url(path);
        tokio::task::spawn_blocking(move || call(ureq::post(&url), body))
            .await
            .unwrap()
    }

    /// Poll the status route until `done` says so.
    async fn wait(&self, what: &str, timeout: Duration, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let (state, body) = self.get().await;
            if done(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "never saw {what}: {body}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Everything `/api/tryout/events` sends from now on, collected on a
    /// thread that never ends because the stream never does.
    fn frames(&self) -> Arc<Mutex<String>> {
        use std::io::{BufRead, BufReader};
        let frames = Arc::new(Mutex::new(String::new()));
        let sink = frames.clone();
        let url = self.url("/api/tryout/events");
        std::thread::spawn(move || {
            let reader = BufReader::new(ureq::get(&url).call().unwrap().into_reader());
            for line in reader.lines().map_while(Result::ok) {
                sink.lock().unwrap().push_str(&(line + "\n"));
            }
        });
        // Let it subscribe before the caller starts a run.
        std::thread::sleep(Duration::from_millis(300));
        frames
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_reports_each_task_and_then_the_cli_block() {
    let server = spawn(
        vec![
            // dbr_wrong_dir: claim it is done without touching anything.
            reply("Done.", None),
            // ibm_append_config: do the work, then say so.
            reply(
                "",
                Some((
                    "write_file",
                    json!({
                        "path": "settings.yaml",
                        "content": "retries: 5\nmode: fast\ntimeout: 30\n",
                    }),
                )),
            ),
            reply("Added the timeout.", None),
            // lms_css_only: the same empty claim.
            reply("Done.", None),
            // Every task after that: the provider refuses.
            Reply::Status {
                code: 400,
                retry_after: None,
                body: r#"{"error":{"message":"no such model"}}"#,
            },
        ],
        agent_binary(),
    )
    .await;

    // Before anything ran: what a run would be, and no result.
    let (before, _) = server.get().await;
    assert_eq!(before["available"], true);
    assert_eq!(before["running"], false);
    assert_eq!(before["run"], Value::Null);
    assert_eq!(before["quick"].as_array().unwrap().len(), 6);
    assert_eq!(before["catalogue"].as_array().unwrap().len(), 18);
    assert_eq!(before["timeout_secs"], 300);
    assert_eq!(before["sandbox"], "off");

    let frames = server.frames();
    let (status, body) = server.post("/api/tryout/start", Some(json!({}))).await;
    assert_eq!(status, 202, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["total"], 6);

    let done = server
        .wait("the run to finish", Duration::from_secs(120), |s| {
            s["running"] == false && !s["run"]["report"].is_null()
        })
        .await;
    let run = &done["run"];
    assert_eq!(run["full"], false);
    assert_eq!(run["cancelled"], false);
    assert_eq!(run["tasks"].as_array().unwrap().len(), 6);
    let statuses: Vec<_> = run["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["task"].as_str().unwrap(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(
        statuses,
        [
            ("dbr_wrong_dir", "fail"),
            ("ibm_append_config", "pass"),
            ("lms_css_only", "fail"),
            ("nsbe_read_log", "not_run"),
            ("saa_format_one_file", "not_run"),
            ("vafc_build_output", "not_run"),
        ]
    );
    let summary = &run["report"]["summary"];
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["attempted"], 3);
    assert_eq!(summary["not_run"], 3);
    assert_eq!(run["report"]["model"], "stub-model");
    assert_eq!(run["report"]["endpoint"], "openai-compatible, loopback");

    // The text is the block the CLI prints, made by the same function.
    let text = run["text"].as_str().unwrap();
    assert!(text.starts_with("zorp tryout (zorp "), "{text}");
    assert!(
        text.contains("passed    1 of 3 attempted (33%), 3 not run"),
        "{text}"
    );
    assert!(text.contains("model     stub-model"), "{text}");

    // Progress arrived as it happened: a start and a finish for each task.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !frames.lock().unwrap().contains("tryout_done") && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let frames = frames.lock().unwrap().clone();
    assert_eq!(frames.matches("tryout_started").count(), 1, "{frames}");
    assert_eq!(frames.matches("tryout_task_started").count(), 6, "{frames}");
    assert_eq!(
        frames.matches("tryout_task_finished").count(),
        6,
        "{frames}"
    );
    assert_eq!(frames.matches("tryout_done").count(), 1, "{frames}");

    // Nothing that left the server names the endpoint, the key, or what the
    // provider said.
    let (_, status_body) = server.get().await;
    for secret in [server.stub.as_str(), KEY, "no such model", "/v1"] {
        assert!(!status_body.contains(secret), "{secret} in {status_body}");
        assert!(!frames.contains(secret), "{secret} in {frames}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_start_is_refused_and_cancel_kills_the_run() {
    // A model that never answers. Left alone, the first task would sit
    // there for the whole 300 second timeout.
    let server = spawn(vec![Reply::Quiet { after: 0 }], agent_binary()).await;
    let (status, body) = server
        .post("/api/tryout/start", Some(json!({"full": true})))
        .await;
    assert_eq!(status, 202, "{body}");
    server
        .wait("the first task to start", Duration::from_secs(60), |s| {
            !s["run"]["current"].is_null()
        })
        .await;

    let (status, body) = server.post("/api/tryout/start", Some(json!({}))).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("already running"), "{body}");

    let cancelled_at = Instant::now();
    let (status, body) = server.post("/api/tryout/cancel", None).await;
    assert_eq!(status, 200, "{body}");
    let done = server
        .wait("the run to stop", Duration::from_secs(20), |s| {
            s["running"] == false
        })
        .await;
    assert!(cancelled_at.elapsed() < Duration::from_secs(20));

    // One task was under way and was killed. It did not run, and neither did
    // the seventeen never reached: nothing is a fail and no rate is claimed.
    let run = &done["run"];
    assert_eq!(run["cancelled"], true);
    assert_eq!(run["full"], true);
    assert_eq!(run["tasks"].as_array().unwrap().len(), 18);
    let runs = run["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["status"], "not_run");
    assert_eq!(runs[0]["reason"], "cancelled");
    assert_eq!(run["report"]["summary"]["attempted"], 0);
    let text = run["text"].as_str().unwrap();
    assert!(text.contains("passed    n/a (0 attempted)"), "{text}");
    assert!(!text.contains('%'), "{text}");

    // And the server is free again.
    let (status, body) = server.post("/api/tryout/cancel", None).await;
    assert_eq!(status, 409, "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_agent_program_is_said_plainly_and_nothing_starts() {
    let server = spawn(
        vec![Reply::Quiet { after: 0 }],
        PathBuf::from("/nonexistent/zorp-agent"),
    )
    .await;
    let (state, body) = server.get().await;
    assert_eq!(state["available"], false);
    assert!(
        state["unavailable_reason"]
            .as_str()
            .unwrap()
            .contains("zorp-agent tryout"),
        "{body}"
    );

    let (status, body) = server.post("/api/tryout/start", Some(json!({}))).await;
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("was not found"), "{body}");
    assert!(
        !body.contains(&server.stub) && !body.contains(KEY),
        "{body}"
    );

    let (state, _) = server.get().await;
    assert_eq!(state["running"], false);
    assert_eq!(state["run"], Value::Null);
}

/// The routes sit behind the same two gates as their neighbours.
#[tokio::test(flavor = "multi_thread")]
async fn the_routes_need_the_token_and_refuse_another_page() {
    let state = AppState::with_token(Some("secret".to_string()))
        .with_tryout_agent(PathBuf::from("/nonexistent/zorp-agent"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, zorp_web::api::router_with_state(state))
            .await
            .unwrap();
    });
    let answers = tokio::task::spawn_blocking(move || {
        let base = format!("http://{addr}/api/tryout");
        [
            call(ureq::get(&base), None).0,
            call(ureq::post(&format!("{base}/start")), Some(json!({}))).0,
            call(ureq::post(&format!("{base}/cancel")), None).0,
            call(ureq::get(&format!("{base}/events")), None).0,
            call(
                ureq::post(&format!("{base}/cancel"))
                    .set("Authorization", "Bearer secret")
                    .set("Sec-Fetch-Site", "cross-site"),
                None,
            )
            .0,
        ]
    })
    .await
    .unwrap();
    assert_eq!(answers, [401, 401, 401, 401, 403]);
}
