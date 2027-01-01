//! The Assistant's running summary, end to end against a mock model: a turn
//! ends, the thread is summarized, and `GET /api/assistant` returns it. When
//! a later summary call fails the turn is still fine and the old one stays.
//!
//! One test in its own binary, because the settings are process-global
//! environment variables.

mod common;
use common::EventStream;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zorp_agent::assistant::SESSION_ID;

const PATIENCE: Duration = Duration::from_secs(20);

async fn serve(router: axum::Router) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    addr
}

fn reply(text: &str) -> String {
    serde_json::json!({
        "choices": [{"message": {"content": text}, "finish_reason": "stop"}]
    })
    .to_string()
}

fn state(base: &str) -> serde_json::Value {
    let body = ureq::get(&format!("{base}/api/assistant"))
        .call()
        .unwrap()
        .into_string()
        .unwrap();
    serde_json::from_str(&body).unwrap()
}

fn turn(base: &str) {
    let res = ureq::post(&format!("{base}/api/sessions/{SESSION_ID}/turn"))
        .set("content-type", "application/json")
        .send_string(r#"{"message":"go"}"#)
        .unwrap();
    assert_eq!(res.status(), 202);
}

#[tokio::test]
async fn a_finished_turn_refreshes_the_summary_and_a_failed_one_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let answer = reply(&"The build is green. ".repeat(150));
    // Turn one, its summary, turn two, and a summary call answered with
    // something that is not a completion.
    let replies = Arc::new(Mutex::new(VecDeque::from([
        answer.clone(),
        reply("The person asked about the build. It is green."),
        answer,
        "not json".to_string(),
    ])));
    let queue = Arc::clone(&replies);
    let model = serve(axum::Router::new().fallback(move |body: String| {
        let next = queue.lock().unwrap().pop_front().unwrap_or_default();
        println!(
            "MOCK call: stream={} len={} -> {}",
            body.contains("\"stream\":true"),
            body.len(),
            &next[..next.len().min(60)]
        );
        async move { ([("content-type", "application/json")], next) }
    }))
    .await;
    std::env::set_var("ZORP_BASE_URL", format!("http://{model}"));
    std::env::set_var("ZORP_MODEL", "m");
    std::env::set_var("ZORP_STATE_DB", dir.path().join("s.db"));
    std::env::set_var("ZORP_ASSISTANT_FILE", dir.path().join("assistant.json"));
    std::env::set_var("ZORP_WORKSPACE", dir.path());
    std::env::set_var("ZORP_SESSION_TITLES", "0");
    std::env::remove_var("ZORP_API_KEY");

    let addr = serve(zorp_web::api::router()).await;

    tokio::task::spawn_blocking(move || {
        let base = format!("http://{addr}");
        assert!(state(&base)["summary"].is_null());

        let mut events = EventStream::connect(addr, SESSION_ID);
        turn(&base);
        assert!(events.wait_for("\"type\":\"done\"", PATIENCE));
        let want = "The person asked about the build. It is green.";
        let deadline = Instant::now() + PATIENCE;
        while state(&base)["summary"] != want {
            assert!(Instant::now() < deadline, "{}", state(&base));
            std::thread::sleep(Duration::from_millis(25));
        }

        turn(&base);
        assert!(events.wait_for_count("\"type\":\"done\"", 2, PATIENCE));
        assert_eq!(events.count("\"type\":\"error\""), 0);
        // The bad answer has been handed out, so the failing call was made.
        let deadline = Instant::now() + PATIENCE;
        while !replies.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "no second summary was asked for");
            std::thread::sleep(Duration::from_millis(25));
        }
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(state(&base)["summary"], want);
    })
    .await
    .unwrap();
}
