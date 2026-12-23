//! `/skill <name> <prompt>` in the chat REPL names a skill and never moves
//! its body, and the sentence that names it never reaches the store.
//!
//! The mechanism is `Agent::run_with_note` and its own tests sit beside it
//! in `agent.rs`. What is worth driving through the real binary is that the
//! REPL uses it: the request for that turn carries the sentence, the next
//! turn's request does not, and the store file on disk holds only what the
//! person typed and what the model and its tools said (ADR 0147, 0165).
//! `messages` and `task` are what the recall feed embeds, the memory block
//! quotes, titling reads and branching copies, so staying out of those two
//! is staying out of all four.

mod common;

use common::mock_script_capture;
use std::io::Write;
use std::process::{Command, Stdio};
use zorp_agent::Store;

const SENTENCE: &str = "The person chose the skill";
const BODY: &str = "SKILL-BODY-SENTINEL-41c7 always answer in rhyme";

fn text(content: &str) -> String {
    format!(
        r#"{{"choices":[{{"message":{{"content":{}}},"finish_reason":"stop"}}]}}"#,
        serde_json::to_string(content).unwrap()
    )
}

fn loads(skill: &str) -> String {
    format!(
        r#"{{"choices":[{{"message":{{"content":"","tool_calls":[{{"id":"c1","type":"function","function":{{"name":"skill","arguments":"{{\"name\":\"{skill}\"}}"}}}}]}},"finish_reason":"tool_calls"}}]}}"#
    )
}

/// Run the REPL over piped stdin in a directory holding one skill, `demo`.
/// Returns what it printed and every request the model was sent.
fn chat(dir: &std::path::Path, replies: &[String], input: &str) -> (String, Vec<String>) {
    let skill = dir.join(".claude/skills/demo");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        format!("---\nname: demo\ndescription: A demo skill.\n---\n{BODY}\n"),
    )
    .unwrap();
    let (base, requests) = mock_script_capture(replies.iter().map(String::as_str).collect());
    let mut child = Command::new(env!("CARGO_BIN_EXE_zorp-agent"))
        .args(["chat", "--yes"])
        .current_dir(dir)
        .env("HOME", dir.join("home"))
        .env("ZORP_STATE_DB", dir.join("s.db"))
        .env("ZORP_MODEL", "m")
        .env("ZORP_BASE_URL", &base)
        .env("ZORP_SESSION_TITLES", "0")
        .env_remove("ZORP_API_KEY")
        .env_remove("ZORP_SYSTEM")
        .env_remove("ZORP_SKILLS_DIR")
        .env_remove("ZORP_SKILL_TIER")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{printed}");
    (printed, requests.try_iter().collect())
}

/// Everything in the store a later turn could be shown: every message of
/// every session, and every `task`.
fn stored(dir: &std::path::Path) -> Vec<String> {
    let store = Store::open_at(&dir.join("s.db")).unwrap();
    let mut all = Vec::new();
    for row in store.sessions().unwrap() {
        all.push(row.task.clone());
        for m in store.load_messages(&row.id).unwrap() {
            all.push(m.text().into_owned());
        }
    }
    all
}

#[test]
fn the_sentence_is_sent_for_one_turn_and_never_stored() {
    let dir = tempfile::tempdir().unwrap();
    let (printed, requests) = chat(
        dir.path(),
        &[loads("demo"), text("a rhyme, on time"), text("again")],
        "/skill demo do the thing\nand then\n/exit\n",
    );

    assert_eq!(requests.len(), 3, "{printed}");
    // The turn that named the skill: the sentence, then the person's words,
    // and no body, which only the tool call brings.
    let at = requests[0].find(SENTENCE).expect("the sentence was sent");
    let typed = requests[0].find("/demo do the thing").expect("the prompt");
    assert!(at < typed, "the sentence goes in front of the prompt");
    assert!(requests[0].contains("skill `demo`"));
    assert!(
        !requests[0].contains(BODY),
        "a body travelled with the name"
    );
    // The model called `skill`, and that is how the body arrived.
    assert!(requests[1].contains(SENTENCE));
    assert!(requests[1].contains(BODY));
    // The next turn does not carry it.
    assert!(
        !requests[2].contains(SENTENCE),
        "the sentence outlived its turn"
    );
    assert!(requests[2].contains("/demo do the thing"));
    assert!(!printed.contains("did not load"), "{printed}");

    let stored = stored(dir.path());
    assert!(
        stored.iter().any(|t| t == "/demo do the thing"),
        "{stored:?}"
    );
    assert!(
        stored.iter().all(|t| !t.contains(SENTENCE)),
        "the sentence reached the store: {stored:?}"
    );
}

/// A name that is not installed, or is not a name, is an error and not a
/// turn: nothing is sent and nothing is stored.
#[test]
fn an_unknown_skill_is_an_error_and_not_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (printed, requests) = chat(
        dir.path(),
        &[],
        "/skill nope do it\n/skill ../demo do it\n/skill demo\n/exit\n",
    );
    assert!(requests.is_empty(), "a turn ran: {requests:?}");
    assert!(printed.contains("'nope' is not installed"), "{printed}");
    assert!(printed.contains("invalid name '../demo'"), "{printed}");
    assert!(
        printed.contains("usage: /skill <name> <prompt>"),
        "{printed}"
    );
    assert!(stored(dir.path()).iter().all(|t| !t.contains("do it")));
}

/// The person asked for a skill and can see that it did not happen.
#[test]
fn a_turn_that_did_not_load_the_skill_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (printed, _) = chat(
        dir.path(),
        &[text("no thanks")],
        "/skill demo do the thing\n/exit\n",
    );
    assert!(
        printed.contains("The model did not load `demo`"),
        "{printed}"
    );
}
