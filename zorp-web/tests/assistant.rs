//! The Assistant's routes (ADR 0159): what the tab reads, the two things a
//! person can change from it, and the thread staying out of the sidebar.

use zorp_agent::assistant::{self, Schedule, SESSION_ID};

fn call(method: &str, url: &str, body: Option<&str>) -> (u16, String) {
    let req = ureq::request(method, url).set("content-type", "application/json");
    let res = match body {
        Some(b) => req.send_string(b),
        None => req.call(),
    };
    match res {
        Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(c, r)) => (c, r.into_string().unwrap_or_default()),
        Err(e) => panic!("{e}"),
    }
}

#[tokio::test]
async fn the_tab_reads_tasks_and_jobs_and_can_tick_and_cancel_them() {
    let dir = std::env::temp_dir().join(format!("zorp-assistant-route-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("ZORP_ASSISTANT_FILE", dir.join("assistant.json"));
    std::env::set_var("ZORP_STATE_DB", dir.join("sessions.db"));

    let now = assistant::now();
    let (task, job) = assistant::update(|b| {
        (
            b.add_task("write the ADR", now).unwrap(),
            b.add_job("check CI", Schedule::Every { minutes: 30 }, false, now)
                .unwrap(),
        )
    })
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, zorp_web::api::router())
            .await
            .unwrap();
    });

    let b = base.clone();
    let (task_id, job_id) = (task.id, job.id);
    tokio::task::spawn_blocking(move || {
        let (code, body) = call("GET", &format!("{b}/api/assistant"), None);
        assert_eq!(code, 200, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["session_id"], SESSION_ID);
        assert_eq!(v["tasks"][0]["text"], "write the ADR");
        assert_eq!(v["jobs"][0]["describe"], "every 30 min");
        assert_eq!(v["jobs"][0]["schedule"]["kind"], "every");

        // The thread has its own tab, so the sidebar does not list it.
        let (_, sessions) = call("GET", &format!("{b}/api/sessions"), None);
        assert!(
            !sessions.contains(&format!("\"{SESSION_ID}\"")),
            "{sessions}"
        );

        let (code, _) = call(
            "PUT",
            &format!("{b}/api/assistant/tasks/{task_id}"),
            Some(r#"{"done":true}"#),
        );
        assert_eq!(code, 204);
        let (code, _) = call("DELETE", &format!("{b}/api/assistant/jobs/{job_id}"), None);
        assert_eq!(code, 204);
        let (code, _) = call("DELETE", &format!("{b}/api/assistant/jobs/{job_id}"), None);
        assert_eq!(
            code, 404,
            "a job cancelled twice is not there the second time"
        );
    })
    .await
    .unwrap();

    let book = assistant::load();
    assert!(book.tasks[0].done);
    assert!(book.jobs.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
