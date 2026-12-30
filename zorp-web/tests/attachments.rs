//! Files sent with a message, from the outside: where they land, what the
//! model is sent, what is stored as the person's words, and what is refused.

mod common;
use base64::Engine;
use common::{mock_capture, EventStream};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::sync::Mutex;

/// Model configuration lives in process-global env vars, so tests that set it
/// cannot run concurrently. Same reasoning as `tests/turn.rs`.
static ENV: Mutex<()> = Mutex::const_new(());

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really a picture";

async fn spawn() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, zorp_web::api::router())
            .await
            .unwrap();
    });
    addr
}

fn isolate(dir: &std::path::Path) {
    std::env::set_var("ZORP_WEB_CONFIG", dir.join("web.toml"));
    std::env::set_var("ZORP_STATE_DB", dir.join("state.db"));
    std::env::remove_var("ZORP_API_KEY");
    std::env::remove_var("ZORP_WORKSPACE");
}

fn post(url: &str, body: &str) -> (u16, String) {
    match ureq::post(url)
        .set("content-type", "application/json")
        .send_string(body)
    {
        Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
        Err(e) => panic!("{e}"),
    }
}

fn new_session(addr: SocketAddr) -> String {
    let (_, body) = post(&format!("http://{addr}/api/sessions"), "");
    serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn send(addr: SocketAddr, id: &str, body: Value) -> (u16, String) {
    post(
        &format!("http://{addr}/api/sessions/{id}/turn"),
        &body.to_string(),
    )
}

fn file(name: &str, bytes: &[u8]) -> Value {
    json!({
        "name": name,
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

/// The whole feature in one turn: both files are in the workspace, the model
/// is told both paths and shown the image, and the stored message is still
/// only what the person typed.
#[tokio::test]
async fn a_turn_carries_its_files_and_reopening_shows_them() {
    let _env = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    isolate(dir.path());
    let ws = dir.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    std::env::set_var("ZORP_WORKSPACE", &ws);
    let (base, asked) = mock_capture(
        200,
        "application/json",
        r#"{"choices":[{"message":{"content":"seen"},"finish_reason":"stop"}]}"#,
    );
    std::env::set_var("ZORP_BASE_URL", &base);
    std::env::set_var("ZORP_MODEL", "m");
    let addr = spawn().await;

    let (request, session) = tokio::task::spawn_blocking(move || {
        let id = new_session(addr);
        let (status, body) = send(
            addr,
            &id,
            json!({
                "message": "what are these?",
                "attachments": [file("../../shot.png", PNG), file("paper.pdf", b"%PDF-1.7")],
            }),
        );
        assert_eq!(status, 202, "{body}");
        let mut events = EventStream::connect(addr, &id);
        assert!(events.wait_for("\"type\":\"done\"", Duration::from_secs(20)));
        let request = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        let session = ureq::get(&format!("http://{addr}/api/sessions/{id}"))
            .call()
            .unwrap()
            .into_string()
            .unwrap();
        (request, serde_json::from_str::<Value>(&session).unwrap())
    })
    .await
    .unwrap();

    let saved = ws.join("scratch/attachments");
    assert_eq!(std::fs::read(saved.join("shot.png")).unwrap(), PNG);
    assert_eq!(std::fs::read(saved.join("paper.pdf")).unwrap(), b"%PDF-1.7");

    let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    let content = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|m| m["role"] == "user")
        .unwrap()["content"]
        .to_string();
    assert!(
        content.contains("scratch/attachments/shot.png"),
        "{content}"
    );
    assert!(
        content.contains("scratch/attachments/paper.pdf"),
        "{content}"
    );
    assert_eq!(content.matches("data:image/png;base64,").count(), 1);

    let task: String = rusqlite::Connection::open(dir.path().join("state.db"))
        .unwrap()
        .query_row("SELECT task FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(task, "what are these?");
    let asked = &session["messages"][0];
    assert_eq!(asked["content"], "what are these?");
    assert_eq!(
        asked["attachments"],
        json!([
            {"name": "shot.png", "path": "scratch/attachments/shot.png"},
            {"name": "paper.pdf", "path": "scratch/attachments/paper.pdf"},
        ])
    );
}

#[tokio::test]
async fn files_with_no_workspace_get_the_same_refusal_as_any_turn() {
    let _env = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    isolate(dir.path());
    let addr = spawn().await;
    let (status, body) = tokio::task::spawn_blocking(move || {
        let id = new_session(addr);
        send(
            addr,
            &id,
            json!({"message": "go", "attachments": [file("a.txt", b"x")]}),
        )
    })
    .await
    .unwrap();
    assert_eq!((status, body.as_str()), (409, "no workspace chosen"));
}

#[tokio::test]
async fn a_message_over_a_limit_is_refused_in_words_and_saves_nothing() {
    let _env = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    isolate(dir.path());
    let ws = dir.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    std::env::set_var("ZORP_WORKSPACE", &ws);
    let addr = spawn().await;
    tokio::task::spawn_blocking(move || {
        let id = new_session(addr);

        // Under the route's body limit, so the file's own limit answers.
        let big = vec![0u8; zorp_web::attachments::MAX_FILE_BYTES + 1];
        let (status, body) = send(
            addr,
            &id,
            json!({"message": "go", "attachments": [file("a.bin", &big)]}),
        );
        assert_eq!(status, 413);
        assert!(body.contains("20 MB"), "{body}");

        let many: Vec<Value> = (0..11).map(|n| file(&format!("{n}.txt"), b"x")).collect();
        let (status, body) = send(addr, &id, json!({"message": "go", "attachments": many}));
        assert_eq!(status, 400);
        assert!(body.contains("10 files"), "{body}");

        let (status, body) = send(
            addr,
            &id,
            json!({"message": " ", "attachments": [file("a.txt", b"x")]}),
        );
        assert_eq!(status, 400);
        assert!(body.contains("write a message"), "{body}");
    })
    .await
    .unwrap();
    assert!(!ws.join("scratch/attachments").exists());
}
