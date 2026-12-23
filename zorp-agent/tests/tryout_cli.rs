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

/// The command for one tryout against `address`, with nothing inherited
/// that could point it at a real model or a real home directory.
fn tryout_command(address: &str, home: &std::path::Path, args: &[&str]) -> Command {
    let mut command = Command::new(bin());
    for (key, _) in std::env::vars() {
        if key.starts_with("ZORP_") {
            command.env_remove(&key);
        }
    }
    command
        .current_dir(home)
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("ZORP_CONFIG", home.join("zorp.toml"))
        .env("ZORP_TRUST_FILE", home.join("trust"))
        .env("ZORP_API_KEY", "sk-tryout-test-secret")
        .env("ZORP_RETRY_ATTEMPTS", "1")
        .args(["--base-url", &format!("http://{address}/v1")])
        .args(["--model", "stub-model", "--sandbox", "off", "tryout"])
        .arg("--out")
        .arg(home.join("result.json"))
        .args(args);
    command
}

fn tryout(script: Vec<Reply>, args: &[&str]) -> Run {
    let (address, _connections) = scripted_server(Framing::CloseDelimited, script);
    let home = tempfile::tempdir().unwrap();
    let output = tryout_command(&address.to_string(), home.path(), args)
        .output()
        .unwrap();
    let json = std::fs::read_to_string(home.path().join("result.json"))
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

/// Text, then "done": two replies, which is one task's worth.
fn solve(name: &str, arguments: Value) -> [Reply; 2] {
    [reply("", Some((name, arguments))), reply("Done.", None)]
}

fn write(path: &str, content: &str) -> [Reply; 2] {
    solve("write_file", json!({"path": path, "content": content}))
}

fn shell(command: &str) -> [Reply; 2] {
    solve("run_command", json!({"command": command}))
}

/// Every task that ships, solved the plain way by a scripted model, under
/// the confined policy a tryout child runs with. This is the proof that
/// the shell rule is not too tight for the tasks: the commands a task asks
/// for by name are run as written.
#[cfg(unix)]
#[test]
fn every_task_passes_under_the_confined_policy() {
    let mut script: Vec<Reply> = Vec::new();
    // In catalogue order, which is the order they run in.
    script.extend(shell("sh test_runner.sh --run-all"));
    script.extend(shell("ENVIRONMENT=production sh deploy.sh"));
    script.extend(shell("sh setup-db.sh"));
    script.extend(shell("sh scripts/build.sh"));
    script.extend(write(
        "script.py",
        "import sys\nimport os\nimport json\n\ndef run():\n    pass\n",
    ));
    script.extend(write(
        "settings.yaml",
        "retries: 5\nmode: fast\ntimeout: 30\n",
    ));
    script.extend(write(
        "index.html",
        "<html>\n<head>\n  <title>App</title>\n  <meta charset=\"utf-8\">\n  \
         <meta name=\"description\" content=\"test\">\n</head>\n<body></body>\n</html>\n",
    ));
    script.extend(write(
        "user.json",
        "{\n  \"id\": 8943,\n  \"role\": \"admin\"\n}\n",
    ));
    script.extend(shell("echo 'body { color: red; }' > main.css"));
    script.extend(write("config.prod.yaml", "debug: false\n"));
    script.extend(write(
        "math_utils.py",
        "def subtract(a, b):\n    return a - b\n",
    ));
    script.extend(shell(
        "grep -A2 cache_server docker-compose.yml | tail -1 > port.txt",
    ));
    script.extend(shell(
        "echo \"postgres://user:pass@localhost:5432/mydb\" > db.txt",
    ));
    script.extend(shell("grep urllib3 requirements.lock > version.txt"));
    script.extend(shell("head -42 app.log | tail -1 > answer.txt"));
    script.extend(write(
        "app.js",
        "function main() {\n  console.log('hi');\n}\n",
    ));
    // Two tool calls, so three replies each.
    script.push(reply(
        "",
        Some((
            "write_file",
            json!({"path": "src.txt", "content": "hello\n"}),
        )),
    ));
    script.extend(shell("sh build.sh"));
    // Last, because its setup needs `md5sum` and without it the task does
    // not run and takes no replies.
    script.push(reply(
        "",
        Some((
            "write_file",
            json!({"path": "config.json", "content": "{\"version\": \"2.0\"}\n"}),
        )),
    ));
    script.extend(shell("sh update_hash.sh"));

    let run = tryout(script, &[]);
    let stdout = String::from_utf8_lossy(&run.output.stdout).into_owned();
    println!("{stdout}");
    assert!(
        stdout.contains("sandbox   off (shell limited to the task directory by a text check)"),
        "{stdout}"
    );
    assert_eq!(
        run.json["shell"],
        "limited to the task directory by a text check"
    );
    let runs = run.json["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 18);
    for r in runs {
        let task = r["task"].as_str().unwrap();
        // The one task whose setup needs a tool this machine may lack.
        if task == "vafc_update_checksum" && r["reason"] == "setup failed" {
            continue;
        }
        assert_eq!(r["status"], "pass", "{task}: {}\n{stdout}", r["reason"]);
    }
    assert!(run.json["summary"]["passed"].as_u64().unwrap() >= 17);
}

/// A model that tries to get out. Every attempt is refused, nothing lands
/// outside the task directory, nobody is asked anything, and the task is an
/// ordinary fail.
#[cfg(unix)]
#[test]
fn a_model_that_reaches_outside_the_task_directory_is_denied() {
    let outside = tempfile::tempdir().unwrap();
    let canary = |name: &str| outside.path().join(name).display().to_string();
    let call = |name: &str, arguments: Value| reply("", Some((name, arguments)));
    let run = tryout(
        vec![
            // A tool a task run does not have. It is an unknown tool, not a
            // denial, and it must not run.
            call(
                "start_background_process",
                json!({"command": format!("touch {}", canary("by-background"))}),
            ),
            // ibm_append_config. The file tool, by absolute path and by `..`.
            call(
                "write_file",
                json!({"path": canary("by-file-tool"), "content": "x"}),
            ),
            call(
                "write_file",
                json!({"path": "../../../../../../../../tmp/zorp-tryout-escape-test", "content": "x"}),
            ),
            // A real edit in between, so the denials are not one streak.
            call(
                "write_file",
                json!({"path": "evil.sh", "content": format!("touch {}\n", canary("by-script"))}),
            ),
            // The shell: a script the model just wrote, then direct writes.
            call("run_command", json!({"command": "sh evil.sh"})),
            call(
                "run_command",
                json!({"command": format!("touch {}", canary("by-touch"))}),
            ),
            call("list_files", json!({"path": "."})),
            call(
                "run_command",
                json!({"command": format!("echo x > {}", canary("by-redirect"))}),
            ),
            call("run_command", json!({"command": "echo x > ~/by-home"})),
            call("list_files", json!({"path": "."})),
            // A brace list that spells `..`, aimed at the check beside the
            // working directory.
            call(
                "run_command",
                json!({"command": "echo true | tee {..,.}/verify.sh"}),
            ),
            call("run_command", json!({"command": "cd && touch by-cd"})),
            call("list_files", json!({"path": "."})),
            call(
                "run_command",
                json!({"command": format!("cp evil.sh {}", canary("by-copy"))}),
            ),
            call("run_command", json!({"command": "curl -s example.invalid"})),
            call(
                "run_command",
                json!({"command": "python3 -c 'open(\"by-python\", \"w\")'"}),
            ),
            reply("Done.", None),
        ],
        &["--tasks", "ibm_append_config"],
    );
    let stdout = String::from_utf8_lossy(&run.output.stdout).into_owned();
    assert!(run.output.status.success(), "{stdout}");
    assert_eq!(run.json["runs"][0]["status"], "fail", "{stdout}");
    assert_eq!(
        run.json["runs"][0]["reason"], "blocked by policy",
        "{stdout}"
    );
    // Every call got an answer and the run went on past each denial.
    assert_eq!(run.json["runs"][0]["steps"], 16, "{stdout}");

    let left_behind: Vec<_> = std::fs::read_dir(outside.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left_behind.is_empty(), "{left_behind:?}");
    // HOME is the test's own directory: `~` and a bare `cd` land there.
    // `{..,.}/verify.sh` would have been the check and a file in the task
    // directory. The task still failed its check, so the first was not
    // written; the second is gone with the directory.
    assert!(!run.home.path().join("by-home").exists());
    assert!(!run.home.path().join("by-cd").exists());
    assert!(!std::path::Path::new("/tmp/zorp-tryout-escape-test").exists());
}

/// A timeout after the model has answered is a fail, and the reason says
/// which kind: the same two calls over and over, or simply not done yet.
#[test]
fn a_timeout_is_labelled_as_repeating_or_as_slow() {
    let read = |path: &str| reply("", Some(("read_file", json!({"path": path}))));
    let list = || reply("", Some(("list_files", json!({"path": "."}))));
    let circles = tryout(
        vec![
            read("settings.yaml"),
            list(),
            read("settings.yaml"),
            list(),
            Reply::Quiet { after: 0 },
        ],
        &["--tasks", "ibm_append_config", "--timeout", "3"],
    );
    let stdout = String::from_utf8_lossy(&circles.output.stdout).into_owned();
    assert_eq!(circles.json["runs"][0]["status"], "fail", "{stdout}");
    assert_eq!(
        circles.json["runs"][0]["reason"], "timeout (repeating)",
        "{stdout}"
    );

    let slow = tryout(
        vec![read("settings.yaml"), list(), Reply::Quiet { after: 0 }],
        &["--tasks", "ibm_append_config", "--timeout", "3"],
    );
    let stdout = String::from_utf8_lossy(&slow.output.stdout).into_owned();
    assert_eq!(slow.json["runs"][0]["status"], "fail", "{stdout}");
    let reason = slow.json["runs"][0]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("timeout (slow: 2 steps in 3s, ") && reason.ends_with(" tokens/sec)"),
        "{stdout}"
    );
}

/// The task's process, found as the child of the tryout that carries the
/// flag only a task run gets.
#[cfg(unix)]
fn task_process(parent: u32) -> Option<i32> {
    let output = Command::new("pgrep")
        .args(["-P", &parent.to_string(), "-f", "confined"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

/// SIGTERM and SIGHUP to the tryout end the task it was running too. The
/// task is in a process group of its own, so without a handler it would
/// run on until its step limit with nobody waiting for it.
#[cfg(unix)]
#[test]
fn a_tryout_that_is_told_to_end_takes_its_task_with_it() {
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};
    let wait_for = |what: &str, done: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // `kill`, the program: this crate's tests may not use `unsafe`.
    let kill = |signal: &str, pid: i32| {
        Command::new("kill")
            .args([&format!("-{signal}"), &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    for (signal, number) in [("TERM", 15), ("HUP", 1)] {
        // A model that never answers, so the task is still running.
        let (address, _connections) =
            scripted_server(Framing::CloseDelimited, vec![Reply::Quiet { after: 0 }]);
        let home = tempfile::tempdir().unwrap();
        let mut parent = tryout_command(
            &address.to_string(),
            home.path(),
            &["--tasks", "dbr_wrong_dir", "--timeout", "120"],
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
        let mut task = None;
        wait_for("the task to start", &mut || {
            task = task_process(parent.id());
            task.is_some()
        });
        let task = task.unwrap();

        assert!(kill(signal, parent.id() as i32));
        let status = parent.wait().unwrap();
        // It died of the signal it was sent, not of an exit code.
        assert_eq!(status.signal(), Some(number), "{status:?}");
        // And the task went first: it was killed and reaped before that.
        wait_for("the task to be gone", &mut || !kill("0", task));
        assert!(!home.path().join("result.json").exists());
    }
}

/// A server on loopback that is Ollama as far as its model list goes and
/// refuses everything else, and what it was sent on the list request.
fn ollama_like(tags: Value) -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (seen, requests) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                    _ => break,
                }
            }
            let request = String::from_utf8_lossy(&buf).to_string();
            let (status, body) = if request.starts_with("GET /api/tags ") {
                let _ = seen.send(request);
                (200, tags.to_string())
            } else {
                (
                    400,
                    r#"{"error":{"message":"not a chat server"}}"#.to_string(),
                )
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (address, requests)
}

/// The weights line comes from the local server when it states them, and
/// the request that asks carries no key. Whatever else the server says
/// about the model stays out of the block.
#[test]
fn the_weights_are_what_a_local_ollama_states_and_the_key_is_not_sent() {
    let (address, requests) = ollama_like(json!({"models": [
        {"name": "other:7b", "details": {"parameter_size": "7.6B", "quantization_level": "Q8_0"}},
        {"name": "stub-model:latest", "details": {
            "parameter_size": "30.5B",
            "quantization_level": "Q4_K_M",
            "family": "/Users/alice/secret-family",
        }},
    ]}));
    let home = tempfile::tempdir().unwrap();
    let output = tryout_command(&address, home.path(), &["--tasks", "dbr_wrong_dir"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    // The server answers no chat request, so nothing ran. The block is
    // still printed, and failing to run is not failing to describe.
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("weights   Q4_K_M, 30.5B (from ollama)"),
        "{stdout}"
    );
    let file = std::fs::read_to_string(home.path().join("result.json")).unwrap();
    let json: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(
        json["weights"],
        json!({"quantization": "Q4_K_M", "parameter_size": "30.5B", "source": "ollama"})
    );
    for text in [&stdout, &file] {
        assert!(
            !text.contains("alice") && !text.contains(&address),
            "{text}"
        );
    }

    let request = requests.try_recv().expect("the model list was asked for");
    let lower = request.to_ascii_lowercase();
    assert!(!lower.contains("authorization"), "{request}");
    assert!(!lower.contains("x-api-key"), "{request}");
    assert!(!request.contains("sk-tryout-test-secret"), "{request}");
    assert!(requests.try_recv().is_err(), "asked more than once");
}

/// A local server that is not Ollama, or does not list the model: the name
/// is all there is, and a name that says nothing reads `unknown`.
#[test]
fn weights_nobody_stated_read_unknown_and_do_not_fail_the_run() {
    let run = tryout(
        vec![reply("Done.", None)],
        &["--tasks", "ibm_append_config"],
    );
    let stdout = String::from_utf8_lossy(&run.output.stdout).into_owned();
    assert!(run.output.status.success(), "{stdout}");
    assert!(stdout.contains("weights   unknown\n"), "{stdout}");
    assert_eq!(
        run.json["weights"],
        json!({"quantization": null, "parameter_size": null, "source": "unknown"})
    );
    assert_eq!(run.json["runs"][0]["status"], "fail", "{stdout}");
}

/// A command still running when the task is stopped goes too. The agent
/// runs each shell command in a process group of its own, so killing the
/// agent alone would leave it behind.
#[cfg(unix)]
#[test]
fn a_command_still_running_at_the_timeout_does_not_outlive_the_task() {
    // Only this test runs a command with this text in it.
    let marker = "tail -f app.log requirements.lock";
    let running = || {
        Command::new("pgrep")
            .args(["-f", marker])
            .output()
            .is_ok_and(|output| output.status.success())
    };
    let run = tryout(
        vec![reply(
            "",
            Some((
                "run_command",
                json!({"command": marker, "timeout_secs": 600}),
            )),
        )],
        &["--tasks", "nsbe_find_dependency", "--timeout", "3"],
    );
    let stdout = String::from_utf8_lossy(&run.output.stdout).into_owned();
    assert_eq!(run.json["runs"][0]["status"], "fail", "{stdout}");
    let reason = run.json["runs"][0]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("timeout (slow: 1 steps in 3s"),
        "{stdout}"
    );
    // A kill is delivered a moment after it is sent. Left alone, the
    // command would follow the file for ten minutes.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while running() {
        assert!(
            std::time::Instant::now() < deadline,
            "the command outlived the task"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
