//! `zorp-agent tryout`, end to end against the scripted provider.
//!
//! The unit tests in `zorp-agent/src/tryout.rs` cover grading and the
//! wording of the block. This drives the whole binary, which spawns itself
//! once per task, because the parts that can go wrong quietly are between
//! processes: the child's trace, the check run from outside the working
//! directory, and where the child's conversation gets recorded.
//!
//! Every run pins `--base-url` to a stub on port 0 and gets its own HOME, so
//! nothing here can reach a model somebody is actually running.

use serde_json::{json, Value};
use std::process::{Command, Output};
use zorp_stub::{scripted_server, Ending, Framing, Reply};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_zorp-agent")
}

/// One streamed reply: text, or one tool call, then the finish event with
/// the usage a provider reports there.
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

struct Run {
    output: Output,
    json: Value,
    home: tempfile::TempDir,
    address: String,
}

fn tryout(script: Vec<Reply>, args: &[&str]) -> Run {
    let (address, _connections) = scripted_server(Framing::CloseDelimited, script);
    let home = tempfile::tempdir().unwrap();
    let out = home.path().join("result.json");
    let mut command = Command::new(bin());
    for (key, _) in std::env::vars() {
        if key.starts_with("ZORP_") {
            command.env_remove(&key);
        }
    }
    let output = command
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("ZORP_CONFIG", home.path().join("zorp.toml"))
        .env("ZORP_TRUST_FILE", home.path().join("trust"))
        .env("ZORP_API_KEY", "sk-tryout-test-secret")
        .env("ZORP_RETRY_ATTEMPTS", "1")
        .args(["--base-url", &format!("http://{address}/v1")])
        .args(["--model", "stub-model", "--sandbox", "off", "tryout"])
        .arg("--out")
        .arg(&out)
        .args(args)
        .output()
        .unwrap();
    let json = std::fs::read_to_string(&out)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    Run {
        output,
        json,
        home,
        address: address.to_string(),
    }
}

/// Three tasks, one of each ending, in one run. The stub answers in
/// connection order and the tasks run in catalogue order, one at a time.
#[test]
fn a_pass_a_fail_and_a_task_that_did_not_run_are_three_different_things() {
    let run = tryout(
        vec![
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
            // lms_css_only: claim it is done without touching anything.
            reply("Done.", None),
            // nsbe_read_log, and anything after it: the provider refuses.
            Reply::Status {
                code: 400,
                retry_after: None,
                body: r#"{"error":{"message":"no such model"}}"#,
            },
        ],
        &["--tasks", "nsbe_read_log,ibm_append_config,lms_css_only"],
    );
    let stdout = String::from_utf8_lossy(&run.output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&run.output.stderr).into_owned();
    assert!(run.output.status.success(), "{stdout}\n{stderr}");
    // Shown under --nocapture, as a sample of what a person sees.
    println!("{stdout}");

    assert!(stdout.contains("model     stub-model"), "{stdout}");
    assert!(
        stdout.contains("endpoint  openai-compatible, loopback"),
        "{stdout}"
    );
    assert!(
        stdout.contains("passed    1 of 2 attempted (50%), 1 not run"),
        "{stdout}"
    );
    // Usage was reported, so a rate is printed, whatever the stub's speed
    // made it. The token count itself is checked in the JSON below.
    assert!(stdout.contains("output tokens/sec"), "{stdout}");
    assert!(stdout.contains("steps     1.5 median per task"), "{stdout}");
    let line = |task: &str| {
        stdout
            .lines()
            .find(|l| l.contains(task))
            .unwrap_or_else(|| panic!("no line for {task} in:\n{stdout}"))
            .to_string()
    };
    assert!(
        line("ibm_append_config").trim().starts_with("pass"),
        "{stdout}"
    );
    assert!(line("ibm_append_config").contains("2 steps"), "{stdout}");
    assert!(line("lms_css_only").trim().starts_with("fail"), "{stdout}");
    assert!(line("lms_css_only").ends_with("check failed"), "{stdout}");
    assert!(
        line("nsbe_read_log").trim().starts_with("not run"),
        "{stdout}"
    );

    // The JSON says the same thing in the same words.
    let summary = &run.json["summary"];
    assert_eq!(summary["passed"], 1);
    assert_eq!(summary["attempted"], 2);
    assert_eq!(summary["not_run"], 1);
    let statuses: Vec<_> = run.json["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["task"].as_str().unwrap(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(
        statuses,
        [
            ("ibm_append_config", "pass"),
            ("lms_css_only", "fail"),
            ("nsbe_read_log", "not_run"),
        ]
    );
    assert_eq!(run.json["runs"][0]["output_tokens"], 80);
    assert!(run.json["runs"][2]["steps"].is_null());

    // Safe to paste: no address, no key, no home directory, in the block or
    // in the file. The provider's error text carries the URL and is the
    // likeliest way for one to get out.
    let home = run.home.path().display().to_string();
    let file = run.json.to_string();
    for secret in [
        run.address.as_str(),
        "sk-tryout-test-secret",
        home.as_str(),
        "no such model",
    ] {
        assert!(
            !stdout.contains(secret),
            "{secret} is in the block:\n{stdout}"
        );
        assert!(!file.contains(secret), "{secret} is in the JSON:\n{file}");
    }

    // The children recorded their conversations somewhere that is gone now,
    // and not in the store a person's sidebar reads.
    assert!(!run.home.path().join("state/zorp/sessions.db").exists());
}

/// A model that never answers is killed at the timeout, and the result is a
/// task that did not run. Nothing was measured, so the exit is non-zero and
/// no percentage is printed.
#[test]
fn a_model_that_never_answers_is_not_a_zero() {
    let run = tryout(
        vec![Reply::Quiet { after: 0 }],
        &["--tasks", "dbr_wrong_dir", "--timeout", "2"],
    );
    let stdout = String::from_utf8_lossy(&run.output.stdout).into_owned();
    assert_eq!(run.output.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("passed    n/a (0 attempted), 1 not run"),
        "{stdout}"
    );
    assert!(stdout.contains("no answer before the timeout"), "{stdout}");
    assert!(!stdout.contains('%'), "{stdout}");
    assert_eq!(run.json["summary"]["median_steps"], Value::Null);
    assert_eq!(run.json["summary"]["output_tokens_per_sec"], Value::Null);
}

#[test]
fn an_unknown_task_is_refused_and_the_list_names_the_real_ones() {
    let run = tryout(
        vec![Reply::Quiet { after: 0 }],
        &["--tasks", "no_such_task"],
    );
    assert_eq!(run.output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run.output.stderr).contains("no_such_task"));

    let list = tryout(vec![Reply::Quiet { after: 0 }], &["--list"]);
    let stdout = String::from_utf8_lossy(&list.output.stdout).into_owned();
    assert_eq!(stdout.lines().count(), 18, "{stdout}");
    assert!(stdout.lines().any(|l| l == "nsbe_read_log"));
}
