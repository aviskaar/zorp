//! Sending a message into a turn that is already running.
//!
//! Without this a message typed mid-turn waits for the turn to end. These
//! are the properties that make steering worth having: the message reaches
//! the turn it was sent into, the browser is told when, it is stored as the
//! person wrote it, and nothing that is not a turn accepts one.

mod common;
use common::{mock_script, EventStream};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::sync::Mutex;

/// Model configuration lives in process-global env vars, so tests that set it
/// cannot run concurrently. Same reasoning as `tests/turn.rs`.
static ENV: Mutex<()> = Mutex::const_new(());

const PATIENCE: Duration = Duration::from_secs(20);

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

async fn call(addr: SocketAddr, path: String, body: &'static str) -> (u16, String) {
    tokio::task::spawn_blocking(move || post(&format!("http://{addr}{path}"), body))
        .await
        .unwrap()
}

async fn new_session(addr: SocketAddr) -> String {
    let (_, body) = call(addr, "/api/sessions".into(), "").await;
    serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn on_stream<F>(mut events: EventStream, work: F) -> EventStream
where
    F: FnOnce(&mut EventStream) + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        work(&mut events);
        events
    })
    .await
    .unwrap()
}

/// The whole feature in one test.
///
/// The turn is parked on an approval, so the steer provably arrives while a
/// step is in flight. It must not land between the tool call and its result:
/// it joins after the result, the stream says so before the answer, and the
/// store holds it word for word between the two.
#[tokio::test]
async fn a_message_sent_into_a_running_turn_reaches_that_turn() {
    let _env = ENV.lock().await;
    let dir = tempfile::tempdir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    std::env::set_var("ZORP_WORKSPACE", dir.path());
    let base = mock_script(vec![
        r#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"a.txt\",\"content\":\"x\\n\"}"}}]},"finish_reason":"tool_calls"}]}"#,
        r#"{"choices":[{"message":{"content":"all done"},"finish_reason":"stop"}]}"#,
    ]);
    std::env::set_var("ZORP_BASE_URL", &base);
    std::env::set_var("ZORP_MODEL", "m");
    std::env::set_var("ZORP_STATE_DB", dir.path().join("steer.db"));
    std::env::remove_var("ZORP_API_KEY");

    let addr = spawn().await;
    let id = new_session(addr).await;
    // A new session runs tools without asking. This test needs the turn
    // parked on an approval, and the reviewer would otherwise take one of
    // the scripted replies.
    let (status, body) = call(
        addr,
        format!("/api/sessions/{id}/auto-approve"),
        r#"{"on":false}"#,
    )
    .await;
    assert_eq!(status, 200, "could not turn asking on: {body}");
    let (status, body) = call(
        addr,
        format!("/api/sessions/{id}/turn"),
        r#"{"message":"go"}"#,
    )
    .await;
    assert_eq!(status, 202, "turn not accepted: {body}");

    let events = on_stream(EventStream::connect(addr, &id), |events| {
        assert!(
            events.wait_for("\"type\":\"approval_request\"", PATIENCE),
            "the agent never parked on an approval: {}",
            events.text()
        );
    })
    .await;

    let (status, body) = call(
        addr,
        format!("/api/sessions/{id}/steer"),
        r#"{"message":"use tabs, not spaces"}"#,
    )
    .await;
    assert_eq!(status, 202, "steer was refused: {body}");
    let (status, _) = call(
        addr,
        format!("/api/sessions/{id}/steer"),
        r#"{"message":"  "}"#,
    )
    .await;
    assert_eq!(status, 400, "an empty steer was accepted");

    let (status, body) = call(
        addr,
        format!("/api/sessions/{id}/approve"),
        r#"{"allow":true}"#,
    )
    .await;
    assert_eq!(status, 200, "approval was refused: {body}");

    let events = on_stream(events, |events| {
        assert!(
            events.wait_for("\"type\":\"done\"", PATIENCE),
            "the turn never ended: {}",
            events.text()
        );
    })
    .await;
    let text = events.text();
    let steered = text
        .find(r#""type":"steered","text":"use tabs, not spaces""#)
        .unwrap_or_else(|| panic!("the stream never said the message went in: {text}"));
    let answer = text
        .find("all done")
        .unwrap_or_else(|| panic!("no answer: {text}"));
    assert!(steered < answer, "the message joined after the answer");
    assert_eq!(text.matches("\"type\":\"steered\"").count(), 1);

    let url = format!("http://{addr}/api/sessions/{id}");
    let stored: serde_json::Value = tokio::task::spawn_blocking(move || {
        serde_json::from_str(&ureq::get(&url).call().unwrap().into_string().unwrap()).unwrap()
    })
    .await
    .unwrap();
    let said: Vec<(&str, &str)> = stored["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user" || m["role"] == "assistant")
        .map(|m| {
            (
                m["role"].as_str().unwrap(),
                m["content"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        said,
        vec![
            ("user", "go"),
            ("user", "use tabs, not spaces"),
            ("assistant", "all done")
        ],
        "the stored transcript: {stored}"
    );

    // The turn is over, so its inbox is gone with it.
    let (status, _) = call(
        addr,
        format!("/api/sessions/{id}/steer"),
        r#"{"message":"too late"}"#,
    )
    .await;
    assert_eq!(status, 409, "a finished turn accepted a steer");
}

/// A 404 from the handler, not from the router: the body is what says the
/// route exists. Same reasoning as the stop route's test.
#[tokio::test]
async fn steering_is_refused_when_there_is_nothing_to_steer() {
    let addr = spawn().await;
    let id = new_session(addr).await;
    let (status, _) = call(
        addr,
        format!("/api/sessions/{id}/steer"),
        r#"{"message":"hello"}"#,
    )
    .await;
    assert_eq!(status, 409);
    let (status, body) = call(
        addr,
        "/api/sessions/no-such-session/steer".into(),
        r#"{"message":"hello"}"#,
    )
    .await;
    assert_eq!((status, body.as_str()), (404, "no such session"));
}
