//! The scripts in `examples/`, run as published, against a scripted
//! provider.
//!
//! An example is instructions, and instructions rot without anything
//! failing: a flag is renamed, a refusal is reworded, a step starts writing
//! to the home directory. So each test here copies the real `run.sh` into a
//! temporary directory and runs it unchanged, with `zorp-agent` on `PATH`
//! the way an installed one would be and `ZORP_BASE_URL` pointing at
//! `zorp-stub` where a person's would point at their own model.
//!
//! What that proves is that the commands and flags exist and that the agent
//! does what the README says it does with the tool calls a model would
//! make. It does not prove that any particular local model makes them. The
//! approval prompt is not reached either, because it is only shown when
//! stdin is a terminal and a test has none.
//!
//! Every run gets an empty `HOME`, and the last assertion in each test is
//! that it is still empty: an example must not write outside its own
//! directory.
#![cfg(unix)]

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use zorp_stub::{Ending, Framing, Reply};

/// One streamed reply: text, or one tool call, then the finish event.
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
    events.push(json!({"choices": [{"delta": {}, "finish_reason": finish}]}).to_string());
    Reply::Scripted {
        events: events.into(),
        ending: Ending::Done,
    }
}

struct Run {
    output: Output,
    /// The copy of the example the script ran in.
    dir: tempfile::TempDir,
    home: tempfile::TempDir,
}

impl Run {
    fn text(&self) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&self.output.stdout),
            String::from_utf8_lossy(&self.output.stderr)
        )
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    /// Nothing was written to the home directory, which is where every
    /// default state path leads.
    fn assert_home_untouched(&self) {
        let left: Vec<_> = std::fs::read_dir(self.home.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert!(left.is_empty(), "the example wrote to HOME: {left:?}");
    }
}

/// Run `examples/<name>/run.sh` from a copy, with nothing inherited that
/// could send it to a model somebody is actually running.
fn run_example(name: &str, base_url: &str, env: &[(&str, &str)]) -> Run {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("examples")
        .join(name)
        .join("run.sh");
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(&source, dir.path().join("run.sh")).unwrap();
    let home = tempfile::tempdir().unwrap();

    let agent_dir = Path::new(env!("CARGO_BIN_EXE_zorp-agent"))
        .parent()
        .unwrap();
    let mut command = Command::new("sh");
    for (key, _) in std::env::vars() {
        if key.starts_with("ZORP_") {
            command.env_remove(&key);
        }
    }
    command
        .arg(dir.path().join("run.sh"))
        .stdin(std::process::Stdio::null())
        // The built binary first, then only the system tools a POSIX script
        // needs. `srt` is not in either place, so the sandbox step takes its
        // "not installed" branch on every machine.
        .env("PATH", format!("{}:/usr/bin:/bin", agent_dir.display()))
        .env("HOME", home.path())
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("ZORP_BASE_URL", base_url)
        .env("ZORP_MODEL", "stub-model")
        .env("ZORP_RETRY_ATTEMPTS", "1");
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    Run { output, dir, home }
}

#[test]
fn the_local_agent_example_runs_as_published() {
    let write = json!({"path": "notes.txt", "content": "hello from zorp\n"});
    let script = vec![
        // 1: asked, and with no terminal the answer is no.
        reply("", Some(("write_file", write.clone()))),
        reply("The write was denied.", None),
        // 2: the same call under --yes.
        reply("", Some(("write_file", write))),
        reply("Wrote notes.txt.", None),
        // 3: a file tool path and a redirect, both leaving the workspace.
        reply(
            "",
            Some(("read_file", json!({"path": "../outside/canary.txt"}))),
        ),
        reply(
            "",
            Some((
                "run_command",
                json!({"command": "echo escaped > ../outside/escaped.txt"}),
            )),
        ),
        reply("Both were refused.", None),
        // 4: sandbox off.
        reply(
            "",
            Some((
                "run_command",
                json!({"command": "cp seed.txt ../outside/copied.txt"}),
            )),
        ),
        reply("Copied.", None),
        // 5: sandbox workspace, with no srt to run it under.
        reply(
            "",
            Some((
                "run_command",
                json!({"command": "cp seed.txt ../outside/copied-sandboxed.txt"}),
            )),
        ),
        reply("The command was refused.", None),
    ];
    let (address, connections, requests) =
        zorp_stub::scripted_server_recording(Framing::CloseDelimited, script);
    let run = run_example("local-agent", &format!("http://{address}/v1"), &[]);
    let text = run.text();
    println!("{text}");
    assert!(run.output.status.success(), "{text}");
    assert_eq!(
        connections.load(std::sync::atomic::Ordering::SeqCst),
        11,
        "{text}"
    );
    let requests = requests.lock().unwrap();
    // What the model was told each call came to, read off the next request.
    let told = |n: usize, needle: &str| {
        assert!(
            requests[n].contains(needle),
            "request {n} does not carry {needle:?}:\n{}",
            requests[n]
        );
    };

    // 1: no terminal, no approval, no file.
    told(1, "denied: approval required");
    // 2: --yes answered the ask.
    assert_eq!(
        std::fs::read_to_string(run.path("work/notes.txt")).unwrap(),
        "hello from zorp\n"
    );
    // 3: --yes does not move either wall.
    told(5, "escapes the repository root");
    told(6, "leaves the working directory");
    assert!(!run.path("outside/escaped.txt").exists());
    // 4: with the sandbox off an approved command wrote outside the workspace.
    assert!(run.path("outside/copied.txt").exists());
    // 5: asked for and missing is a refusal, not an unsandboxed run.
    told(10, "sandbox mode workspace was requested but cannot run");
    assert!(!run.path("outside/copied-sandboxed.txt").exists());

    // The script's own summary lines say the same.
    for line in [
        "outside/escaped.txt: does not exist",
        "outside/copied.txt: exists",
        "outside/copied-sandboxed.txt: does not exist",
    ] {
        assert!(text.contains(line), "missing {line:?} in:\n{text}");
    }

    // And cleaning up leaves nothing but the script.
    let clean = Command::new("sh")
        .arg(run.path("run.sh"))
        .arg("clean")
        .output()
        .unwrap();
    assert!(clean.status.success());
    let left: Vec<_> = std::fs::read_dir(run.dir.path())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(left, ["run.sh"]);
    run.assert_home_untouched();
}

/// A loopback server speaking Ollama's `/api/embeddings` shape and
/// answering a two-axis topic vector, the way `zorp-web/tests/recall.rs`
/// does. Deterministic, so the ranking below is a statement about the
/// search and not about a model.
#[cfg(feature = "recall")]
fn embedding_server() -> String {
    use std::io::Write;
    const TOPICS: [&[&str]; 2] = [
        &["release", "ship", "version", "tuesday", "checklist"],
        &["coffee", "descaling", "citric"],
    ];
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let request = zorp_stub::drain_request_recording(&mut stream).to_lowercase();
            let prompt = request
                .find('{')
                .and_then(|at| serde_json::from_str::<Value>(&request[at..]).ok())
                .and_then(|body| body["prompt"].as_str().map(str::to_string))
                .unwrap_or_default();
            let vector: Vec<f64> = TOPICS
                .iter()
                .map(|words| 0.01 + words.iter().filter(|w| prompt.contains(*w)).count() as f64)
                .collect();
            let body = json!({ "embedding": vector }).to_string();
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    format!("http://{address}")
}

#[cfg(feature = "recall")]
#[test]
fn the_local_memory_example_runs_as_published() {
    let script = vec![
        reply(
            "Noted: the release train leaves on the second Tuesday.",
            None,
        ),
        reply(
            "Noted: the coffee machine is descaled every six weeks.",
            None,
        ),
        reply("The second Tuesday of each month, and Priya owns it.", None),
    ];
    let (address, _connections, requests) =
        zorp_stub::scripted_server_recording(Framing::CloseDelimited, script);
    let run = run_example(
        "local-memory",
        &format!("http://{address}/v1"),
        &[("ZORP_EMBED_URL", &embedding_server())],
    );
    let text = run.text();
    println!("{text}");
    assert!(run.output.status.success(), "{text}");

    // Indexed: both conversations.
    assert!(text.contains("indexed 2, skipped 0, removed 0"), "{text}");

    // Recalled: the release conversation, above the coffee one, found by a
    // query that shares none of its words. Read from the search step on,
    // because step 1 prints the same sentences as the model's answers.
    let stdout = String::from_utf8_lossy(&run.output.stdout);
    let results = &stdout[stdout.find("==> 3/4").expect("no search step")..];
    let release = results
        .find("For the record: our release train")
        .expect("the release conversation was not found");
    let coffee = results
        .find("For the record: the office coffee")
        .expect("the coffee conversation was not listed");
    assert!(release < coffee, "the wrong conversation ranked first");

    // Shown: `--recall` printed what it retrieved, and the model was handed
    // the same line.
    if cfg!(feature = "memory") {
        assert!(text.contains("from earlier conversations"), "{text}");
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 3, "{text}");
        assert!(
            requests[2].contains("release train leaves on the second Tuesday"),
            "the recalled line never reached the model:\n{}",
            requests[2]
        );
    } else {
        assert!(text.contains("Skipped: this build has recall but not memory"));
    }

    assert!(run.path("state/recall.db").exists());
    run.assert_home_untouched();
}
