//! Code Intelligence routes on a server built without `code`.
//!
//! Registered in every build and answering 501, so the page is told the
//! server does not do this rather than getting a 404 it cannot tell from a
//! typo. Runs in the plain `cargo test --workspace`.
#![cfg(not(feature = "code"))]

use std::net::SocketAddr;

async fn spawn() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dir = std::env::temp_dir();
    let state = zorp_web::state::AppState::new().with_workspace(dir);
    tokio::spawn(async move {
        axum::serve(listener, zorp_web::api::router_with_state(state))
            .await
            .unwrap();
    });
    addr
}

async fn call(method: &'static str, url: String) -> (u16, String) {
    tokio::task::spawn_blocking(move || match ureq::request(method, &url).call() {
        Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
        Err(e) => panic!("{e}"),
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn code_routes_answer_501_without_the_feature() {
    let addr = spawn().await;
    let id = "0".repeat(32);
    for (method, path) in [
        ("POST", "/api/code/index".to_string()),
        ("GET", "/api/code/index/status".to_string()),
        ("GET", "/api/code/files".to_string()),
        ("GET", "/api/code/file?path=a.rs".to_string()),
        ("GET", "/api/code/symbols?q=a".to_string()),
        ("GET", format!("/api/code/symbols/{id}")),
        ("GET", format!("/api/code/symbols/{id}/callers")),
        ("GET", format!("/api/code/symbols/{id}/callees")),
        ("GET", format!("/api/code/symbols/{id}/importers")),
        ("GET", format!("/api/code/symbols/{id}/impact")),
        ("GET", format!("/api/code/symbols/{id}/diagrams")),
        ("GET", "/api/code/diagrams".to_string()),
        ("GET", "/api/code/diagrams/1".to_string()),
        ("GET", "/api/code/search?q=retries".to_string()),
        ("POST", "/api/code/search/index".to_string()),
        ("GET", "/api/code/search/status".to_string()),
        ("POST", "/api/code/explain".to_string()),
        ("GET", "/api/code/explain/target".to_string()),
    ] {
        let (status, body) = call(method, format!("http://{addr}{path}")).await;
        assert_eq!(status, 501, "{method} {path} answered {status}: {body}");
        assert!(body.contains("`code`"), "{method} {path}: {body}");
    }
}

#[tokio::test]
async fn capabilities_report_code_off_and_say_why() {
    let addr = spawn().await;
    let (status, body) = call("GET", format!("http://{addr}/api/capabilities")).await;
    assert_eq!(status, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["code"]["available"], false, "{v}");
    assert!(v["code"]["reason"].as_str().unwrap().contains("`code`"));
}
