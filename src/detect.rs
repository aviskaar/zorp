//! First-run detection: which local model servers are answering on this
//! machine, what they have installed, and which installed model to suggest.
//!
//! `zorp --init` used to ask for a base URL and a model name with nothing to
//! go on. A person who had just installed Ollama or LM Studio had to know the
//! port and type a model tag from memory. This asks the machine instead.
//! `zorp-agent chat` asks the same way when it starts with nothing
//! configured ([`pick_detected`]).
//!
//! Four rules hold it up (ADR 0163).
//!
//! **Loopback only, and the addresses are written here.** Every probe goes
//! to `127.0.0.1` on a port from [`LOCAL_SERVERS`]. No address comes from
//! the environment, a config file or a response, redirects are off, and no
//! name is resolved, so there is no input that can point the sweep at
//! another machine.
//!
//! **No credentials on the sweep.** Ports like 8080 and 8000 are just as
//! often somebody's unrelated dev server, so `ZORP_API_KEY` is never sent.
//! A port that answers 401 is reported as wanting a key and is never made a
//! default.
//!
//! **It cannot hang setup.** The probes run in parallel with their own
//! agent and a sub-second budget each. [`crate::http_agent`] is for model
//! traffic and would wait fifteen minutes on a port that accepts and then
//! says nothing.
//!
//! **The suggestion is a guess and says so.** It is chosen among installed
//! models from their names and sizes and this machine's memory. Nothing in
//! this repo has tested those models, so the word is "suggested" and there
//! is no compatibility table to drift.

use serde_json::Value;
use std::io::{BufRead, Write};
use std::time::Duration;

/// The local servers this repo already names, on their default ports.
/// oMLX's port is the one `web/src/providers.ts` presets.
pub const LOCAL_SERVERS: [(&str, u16); 4] = [
    ("Ollama", 11434),
    ("LM Studio", 1234),
    ("llama.cpp", 8080),
    ("oMLX", 8000),
];

/// Budget for one request of the sweep. A model server on loopback answers
/// its model list in a few milliseconds; one that has not in this long is
/// treated as not there.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(800);

/// One installed model, as its server names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    /// Size on disk, when the server says (Ollama's `/api/tags` does).
    pub bytes: Option<u64>,
}

/// One port that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub name: &'static str,
    /// OpenAI-compatible base, `http://127.0.0.1:PORT/v1`.
    pub base_url: String,
    pub models: Vec<Model>,
    /// The port refused an unauthenticated request. Whether it is a model
    /// server at all is unknown, so it is reported and never a default.
    pub needs_key: bool,
}

/// Sweep the default ports. What `zorp --init` calls.
pub fn local_servers() -> Vec<Server> {
    probe(&LOCAL_SERVERS, PROBE_TIMEOUT)
}

/// Probe `127.0.0.1` on each port, in parallel, and return what answered in
/// the order given. The targets are a parameter so tests can aim it at
/// stubs; the host is not.
pub fn probe(targets: &[(&'static str, u16)], timeout: Duration) -> Vec<Server> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout(timeout)
        .redirects(0)
        .build();
    std::thread::scope(|scope| {
        let handles: Vec<_> = targets
            .iter()
            .map(|&(name, port)| {
                let agent = agent.clone();
                scope.spawn(move || probe_one(&agent, name, port))
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    })
}

fn probe_one(agent: &ureq::Agent, name: &'static str, port: u16) -> Option<Server> {
    let root = format!("http://127.0.0.1:{port}");
    let mut server = Server {
        name,
        base_url: format!("{root}/v1"),
        models: Vec::new(),
        needs_key: false,
    };
    match agent.get(&format!("{root}/v1/models")).call() {
        // Found only if the body is a model list. A 200 from whatever else
        // lives on 8080 is not a model server.
        Ok(res) if res.status() == 200 => {
            server.models = parse_models(&res.into_json::<Value>().ok()?)?;
        }
        Err(ureq::Error::Status(401 | 403, _)) => {
            server.needs_key = true;
            return Some(server);
        }
        _ => return None,
    }
    // Ollama's own listing carries sizes, which `/v1/models` does not. Best
    // effort: without it the models are still listed, only unsized.
    if name == "Ollama" {
        if let Ok(res) = agent.get(&format!("{root}/api/tags")).call() {
            if let Ok(body) = res.into_json::<Value>() {
                let sized = parse_ollama_tags(&body);
                for model in &mut server.models {
                    model.bytes = sized
                        .iter()
                        .find(|s| s.id == model.id)
                        .and_then(|s| s.bytes);
                }
            }
        }
    }
    Some(server)
}

/// A model id is text from another process and is about to be printed to a
/// terminal, so control characters (escape sequences included) are dropped.
fn clean(id: &str) -> Option<String> {
    let id: String = id.chars().filter(|c| !c.is_control()).collect();
    (!id.trim().is_empty()).then_some(id)
}

/// An OpenAI-style `/v1/models` body. `None` when it is not one at all;
/// the same shape `zorp-web`'s `parse_models` accepts.
pub fn parse_models(body: &Value) -> Option<Vec<Model>> {
    let items = body.get("data")?.as_array()?;
    Some(
        items
            .iter()
            .filter_map(|item| clean(item.get("id")?.as_str()?))
            .map(|id| Model { id, bytes: None })
            .collect(),
    )
}

/// Ollama's `/api/tags` body: names and sizes. Empty when it is not one.
pub fn parse_ollama_tags(body: &Value) -> Vec<Model> {
    let Some(items) = body.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            Some(Model {
                id: clean(item.get("name")?.as_str()?)?,
                bytes: item.get("size").and_then(Value::as_u64),
            })
        })
        .collect()
}

/// What a server states about one model's weights. A field it did not
/// state is `None`, which is not the same as a guess.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Weights {
    /// For example `Q4_K_M`.
    pub quantization: Option<String>,
    /// For example `30.5B`.
    pub parameter_size: Option<String>,
}

/// A short label from another process, fit to print and to paste: letters,
/// digits, `.`, `_` and `-`, at most 16 of them. Anything else is dropped
/// whole, because half a label is a different label.
fn label(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    let plain = text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    (!text.is_empty() && text.len() <= 16 && plain).then(|| text.to_string())
}

/// The weights Ollama's `/api/tags` body states for `model`. `None` when
/// the body is not Ollama's, or lists no model of exactly that name. A tag
/// left off means `latest`, as it does to Ollama.
pub fn parse_ollama_weights(body: &Value, model: &str) -> Option<Weights> {
    let items = body.get("models")?.as_array()?;
    let latest = format!("{model}:latest");
    let details = items
        .iter()
        .find(|item| {
            let name = item.get("name").and_then(Value::as_str);
            name == Some(model) || name == Some(latest.as_str())
        })?
        .get("details")?;
    Some(Weights {
        quantization: label(details.get("quantization_level")),
        parameter_size: label(details.get("parameter_size")),
    })
}

/// Ask the Ollama on `127.0.0.1:port` what it holds for `model`. One GET of
/// `/api/tags`: no key, no body, no redirect, and `timeout` for all of it.
/// The host is a constant, as it is for the sweep. `None` for any failure,
/// and for a server that is not Ollama.
pub fn ollama_weights(port: u16, model: &str, timeout: Duration) -> Option<Weights> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout(timeout)
        .redirects(0)
        .build();
    let body = agent
        .get(&format!("http://127.0.0.1:{port}/api/tags"))
        .call()
        .ok()?
        .into_json::<Value>()
        .ok()?;
    parse_ollama_weights(&body, model)
}

/// Total physical memory, or `None` where there is no cheap way to ask.
/// Read from the OS directly so this crate does not take a dependency for
/// one number: `/proc/meminfo` on Linux, `sysctl hw.memsize` on macOS.
pub fn total_ram_bytes() -> Option<u64> {
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        return parse_meminfo(&meminfo);
    }
    if cfg!(target_os = "macos") {
        // Absolute path, so a `sysctl` earlier on PATH is not what runs.
        let out = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        return String::from_utf8_lossy(&out.stdout).trim().parse().ok();
    }
    None
}

fn parse_meminfo(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Names that are not chat models. Ollama lists embedders and speech
/// models next to chat models, and this repo's recall and voice features
/// have people install one of each (`phonon` is the speech default).
const NOT_CHAT: [&str; 7] = [
    "embed", "bge", "nomic", "rerank", "minilm", "whisper", "phonon",
];

/// The name says it is a coding model.
const CODING: [&str; 2] = ["code", "devstral"];

/// The name is from a family commonly published with a tool-calling chat
/// template. A name hint, not a test result: nothing here was run.
const TOOL_FAMILIES: [&str; 6] = ["qwen", "gpt-oss", "llama3", "llama-3", "mistral", "granite"];

/// A model is taken to fit when it is at most this share of total memory,
/// which leaves room for its context and for everything else running.
const FIT_PERCENT: u64 = 60;

/// Size to judge fit by: what the server reported, else a guess from a
/// parameter count in the name ("14b").
// ponytail: 0.7 GB per billion parameters assumes 4-bit weights, so an
// 8-bit or full-precision build is underestimated, and total RAM is the
// wrong budget on a machine with a discrete GPU. Ask the server for real
// sizes (LM Studio's native API has them) if the guess misleads people.
fn size_bytes(model: &Model) -> Option<u64> {
    model.bytes.or_else(|| {
        let lowered = model.id.to_ascii_lowercase();
        lowered
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
            .filter_map(|token| {
                let digits = token.strip_suffix('b')?;
                let start = digits
                    .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
                    .map_or(0, |i| i + 1);
                digits[start..].parse::<f64>().ok()
            })
            .find(|billions| *billions > 0.0)
            .map(|billions| (billions * 0.7e9) as u64)
    })
}

fn fits(model: &Model, ram: Option<u64>) -> Option<bool> {
    Some(size_bytes(model)? <= ram? / 100 * FIT_PERCENT)
}

fn name_hint(model: &Model) -> u8 {
    let id = model.id.to_ascii_lowercase();
    if CODING.iter().any(|hint| id.contains(hint)) {
        2
    } else {
        u8::from(TOOL_FAMILIES.iter().any(|hint| id.contains(hint)))
    }
}

/// Pick one installed model to offer as the default. A heuristic, in this
/// order: skip names that are not chat models; prefer one known to fit in
/// memory over one of unknown size over one known not to; then a coding
/// name over a tool-capable family over anything else; then the largest
/// that fits, or the smallest when none does. Ties go to the first listed.
pub fn suggest<'a>(
    models: impl IntoIterator<Item = &'a Model>,
    ram: Option<u64>,
) -> Option<&'a Model> {
    let rank = |model: &Model| {
        let size = size_bytes(model).unwrap_or(0);
        match fits(model, ram) {
            Some(true) => (2u8, name_hint(model), size),
            None => (1, name_hint(model), 0),
            Some(false) => (0, name_hint(model), u64::MAX - size),
        }
    };
    let candidates: Vec<&Model> = models
        .into_iter()
        .filter(|m| {
            let id = m.id.to_ascii_lowercase();
            !NOT_CHAT.iter().any(|hint| id.contains(hint))
        })
        .collect();
    // `max_by_key` keeps the last of equals; reversed, that is the first.
    candidates.into_iter().rev().max_by_key(|m| rank(m))
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// Why this model, in words that claim no more than the heuristic knows.
fn why(model: &Model, ram: Option<u64>) -> String {
    let name = match name_hint(model) {
        2 => "its name says it is a coding model",
        1 => "its name is from a family that usually supports tools",
        _ => "it is an installed chat model",
    };
    let memory = match (fits(model, ram), ram) {
        (Some(true), Some(ram)) => format!(" and it should fit in {} of memory", gb(ram)),
        (Some(false), Some(ram)) => format!(
            ", but it may be too large for {} of memory; nothing smaller is installed",
            gb(ram)
        ),
        _ => String::new(),
    };
    format!("a guess, not a tested pick: {name}{memory}")
}

/// How many models to list per server before summarising the rest.
const LIST_LIMIT: usize = 12;

fn same_endpoint(a: &str, b: &str) -> bool {
    let norm = |url: &str| {
        url.trim()
            .trim_end_matches('/')
            .to_ascii_lowercase()
            .replace("//localhost", "//127.0.0.1")
    };
    norm(a) == norm(b)
}

/// What the sweep found, once a person has been shown it, and the defaults
/// that follow from it. One suggestion per server, and the best of those
/// decides which server is the default, so the two defaults always belong
/// together.
struct Offer<'a> {
    found: Vec<&'a Server>,
    per_server: Vec<Option<&'a Model>>,
    default_server: usize,
}

impl<'a> Offer<'a> {
    fn default_url(&self) -> &'a str {
        self.found[self.default_server].base_url.as_str()
    }

    /// The model default follows the URL actually chosen: a model from one
    /// server is not offered for another, or for a URL nobody probed.
    fn model_for(&self, base_url: &str) -> Option<&'a Model> {
        self.found
            .iter()
            .position(|s| same_endpoint(&s.base_url, base_url))
            .and_then(|i| self.per_server[i])
    }
}

/// List the servers that answered and their installed models, name the
/// suggested model as the guess it is, and return the defaults. `None`, with
/// nothing written, when no server is usable. Shared by `zorp --init` and
/// `zorp-agent chat` so the two show the same thing.
fn show_found<'a>(
    prompts: &mut impl Write,
    servers: &'a [Server],
    ram: Option<u64>,
) -> std::io::Result<Option<Offer<'a>>> {
    let found: Vec<&Server> = servers.iter().filter(|s| !s.needs_key).collect();
    if found.is_empty() {
        return Ok(None);
    }

    writeln!(prompts, "Found on this machine:")?;
    for server in &found {
        writeln!(prompts, "  {} at {}", server.name, server.base_url)?;
        if server.models.is_empty() {
            writeln!(prompts, "    (no models installed)")?;
        }
        for model in server.models.iter().take(LIST_LIMIT) {
            match model.bytes {
                Some(bytes) => writeln!(prompts, "    {} ({})", model.id, gb(bytes))?,
                None => writeln!(prompts, "    {}", model.id)?,
            }
        }
        if server.models.len() > LIST_LIMIT {
            writeln!(prompts, "    and {} more", server.models.len() - LIST_LIMIT)?;
        }
    }

    let per_server: Vec<Option<&Model>> = found.iter().map(|s| suggest(&s.models, ram)).collect();
    let best = suggest(per_server.iter().flatten().copied(), ram);
    let default_server = per_server
        .iter()
        .position(|m| matches!((m, best), (Some(m), Some(b)) if std::ptr::eq(*m, b)))
        .unwrap_or(0);
    if let Some(model) = best {
        writeln!(
            prompts,
            "Suggested model: {} ({})",
            model.id,
            why(model, ram)
        )?;
    }
    writeln!(
        prompts,
        "Press Enter to accept a [default], or type your own."
    )?;
    Ok(Some(Offer {
        found,
        per_server,
        default_server,
    }))
}

/// One question. A blank line is the default, when there is one.
fn ask(
    input: &mut impl BufRead,
    prompts: &mut impl Write,
    prompt: &str,
    default: Option<&str>,
) -> std::io::Result<Option<String>> {
    write!(prompts, "{prompt}")?;
    prompts.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let typed = line.trim();
    Ok(if typed.is_empty() {
        default.map(str::to_string)
    } else {
        Some(typed.to_string())
    })
}

fn model_prompt(default: Option<&Model>) -> String {
    match default {
        Some(model) => format!("Model [{}]: ", model.id),
        None => "Model: ".to_string(),
    }
}

/// [`crate::init_exports`] with what the sweep found. Shows the servers and
/// their installed models, then asks the same four questions with the base
/// URL and a suggested model as defaults, so Enter accepts them and typing
/// overrides them. With nothing usable found it is today's prompt plus one
/// line on how to start a server.
///
/// Everything a person reads goes to `prompts`. The caller's stdout is
/// `eval`ed by a shell and must carry export lines only.
pub fn init_exports_detected(
    input: &mut impl BufRead,
    prompts: &mut impl Write,
    servers: &[Server],
    ram: Option<u64>,
) -> std::io::Result<Vec<(String, String)>> {
    for server in servers.iter().filter(|s| s.needs_key) {
        writeln!(
            prompts,
            "Something at {} ({}'s usual port) wants an API key. If it is your model server, enter its URL and key below.",
            server.base_url, server.name
        )?;
    }
    let Some(offer) = show_found(prompts, servers, ram)? else {
        writeln!(
            prompts,
            "No local model server answered on this machine. To use one, start it first (for example `ollama serve`, then `ollama pull <model>`), or enter any OpenAI-compatible endpoint below."
        )?;
        return crate::init_exports(input, prompts);
    };

    let mut out = Vec::new();
    let default_url = offer.default_url();
    let base_url = ask(
        input,
        prompts,
        &format!("Base URL [{default_url}]: "),
        Some(default_url),
    )?
    .unwrap_or_else(|| default_url.to_string());
    out.push(("ZORP_BASE_URL".to_string(), base_url.clone()));
    if let Some(key) = ask(input, prompts, "API key (blank for none): ", None)? {
        out.push(("ZORP_API_KEY".to_string(), key));
    }
    let model_default = offer.model_for(&base_url);
    if let Some(model) = ask(
        input,
        prompts,
        &model_prompt(model_default),
        model_default.map(|m| m.id.as_str()),
    )? {
        out.push(("ZORP_MODEL".to_string(), model));
    }
    if let Some(system) = ask(input, prompts, "System prompt (blank for none): ", None)? {
        out.push(("ZORP_SYSTEM".to_string(), system));
    }
    Ok(out)
}

/// The same listing for `zorp-agent chat` when nothing is configured: the
/// base URL and the model for this session, with what the sweep found as the
/// defaults. It asks for no key and no system prompt, because a chat that is
/// starting is not a setup script. `None` when no usable server answered; the
/// caller goes on as it would have with no sweep.
pub fn pick_detected(
    input: &mut impl BufRead,
    prompts: &mut impl Write,
    servers: &[Server],
    ram: Option<u64>,
) -> std::io::Result<Option<(String, Option<String>)>> {
    for server in servers.iter().filter(|s| s.needs_key) {
        writeln!(
            prompts,
            "Something at {} ({}'s usual port) wants an API key. If it is your model server, set ZORP_BASE_URL and ZORP_API_KEY.",
            server.base_url, server.name
        )?;
    }
    let Some(offer) = show_found(prompts, servers, ram)? else {
        writeln!(
            prompts,
            "No local model server answered on this machine. To use one, start it first (for example `ollama serve`, then `ollama pull <model>`), or set ZORP_BASE_URL and ZORP_MODEL."
        )?;
        return Ok(None);
    };
    let default_url = offer.default_url();
    let base_url = ask(
        input,
        prompts,
        &format!("Base URL [{default_url}]: "),
        Some(default_url),
    )?
    .unwrap_or_else(|| default_url.to_string());
    let model_default = offer.model_for(&base_url);
    let model = ask(
        input,
        prompts,
        &model_prompt(model_default),
        model_default.map(|m| m.id.as_str()),
    )?;
    Ok(Some((base_url, model)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Cursor, Read};
    use std::net::TcpListener;
    use std::time::Instant;

    const QUICK: Duration = Duration::from_millis(300);
    const GIB: u64 = 1 << 30;

    /// A stub server on loopback that answers each `(path, status, body)`
    /// for as long as the test process lives, and 404 for anything else.
    /// `tests/common::mock` serves one connection; a probe makes two.
    fn stub(routes: Vec<(&'static str, u16, String)>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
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
                // The sweep must never carry a credential.
                assert!(!request.to_ascii_lowercase().contains("authorization"));
                let path = request.split_whitespace().nth(1).unwrap_or("");
                let (status, body) = routes
                    .iter()
                    .find(|(p, _, _)| *p == path)
                    .map_or((404, String::new()), |(_, s, b)| (*s, b.clone()));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        port
    }

    #[test]
    fn weights_are_what_ollama_states_for_that_exact_model_and_nothing_else() {
        let tags = json!({"models": [
            {"name": "qwen3-coder:30b", "size": 18u64 * GIB,
             "details": {"parameter_size": "30.5B", "quantization_level": "Q4_K_M"}},
            {"name": "phi4:latest", "details": {"parameter_size": "14.7B"}},
            {"name": "odd:1", "details": {
                "parameter_size": "http://gpu.corp.example/x",
                "quantization_level": "Q4\u{1b}[31m"}},
            {"name": "bare:1"},
        ]})
        .to_string();
        let port = stub(vec![("/api/tags", 200, tags)]);
        let ask = |model: &str| ollama_weights(port, model, Duration::from_secs(2));
        assert_eq!(
            ask("qwen3-coder:30b"),
            Some(Weights {
                quantization: Some("Q4_K_M".into()),
                parameter_size: Some("30.5B".into()),
            })
        );
        // No tag means `latest`. A field the server left out stays unknown.
        assert_eq!(
            ask("phi4"),
            Some(Weights {
                quantization: None,
                parameter_size: Some("14.7B".into()),
            })
        );
        // Text that is not a plain label is dropped, never printed.
        assert_eq!(ask("odd:1"), Some(Weights::default()));
        // A near miss is a different model, and no details is no answer.
        assert_eq!(ask("qwen3-coder"), None);
        assert_eq!(ask("qwen3-coder:30"), None);
        assert_eq!(ask("bare:1"), None);

        // Not Ollama, not JSON, and nothing listening: all just unknown.
        let other = stub(vec![("/v1/models", 200, models_body(&["qwen3-coder:30b"]))]);
        assert_eq!(
            ollama_weights(other, "qwen3-coder:30b", Duration::from_secs(2)),
            None
        );
        let junk = stub(vec![("/api/tags", 200, "<html>".to_string())]);
        assert_eq!(ollama_weights(junk, "x", Duration::from_secs(2)), None);
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(
            ollama_weights(closed, "x", Duration::from_millis(300)),
            None
        );
    }

    fn models_body(ids: &[&str]) -> String {
        json!({"data": ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()}).to_string()
    }

    fn model(id: &str, gib: Option<u64>) -> Model {
        Model {
            id: id.to_string(),
            bytes: gib.map(|g| g * GIB),
        }
    }

    fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    #[test]
    fn one_server_is_found_with_its_models_and_ollama_sizes() {
        let port = stub(vec![
            ("/v1/models", 200, models_body(&["qwen3:4b", "big:70b"])),
            (
                "/api/tags",
                200,
                json!({"models": [{"name": "qwen3:4b", "size": 2_500_000_000u64}]}).to_string(),
            ),
        ]);
        let found = probe(&[("Ollama", port)], QUICK);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].base_url, format!("http://127.0.0.1:{port}/v1"));
        assert_eq!(
            found[0].models,
            vec![
                Model {
                    id: "qwen3:4b".into(),
                    bytes: Some(2_500_000_000)
                },
                Model {
                    id: "big:70b".into(),
                    bytes: None
                },
            ]
        );
    }

    #[test]
    fn several_servers_are_found_in_order_and_the_rest_are_left_out() {
        let ollama = stub(vec![("/v1/models", 200, models_body(&["a"]))]);
        let lm_studio = stub(vec![("/v1/models", 200, models_body(&["b", "c"]))]);
        let locked = stub(vec![("/v1/models", 401, "{}".to_string())]);
        // Answers 200, but not with a model list: some other dev server.
        let other = stub(vec![("/v1/models", 200, "{\"hello\":1}".to_string())]);
        let found = probe(
            &[
                ("Ollama", ollama),
                ("gone", closed_port()),
                ("LM Studio", lm_studio),
                ("oMLX", locked),
                ("llama.cpp", other),
            ],
            QUICK,
        );
        let names: Vec<_> = found.iter().map(|s| (s.name, s.needs_key)).collect();
        assert_eq!(
            names,
            vec![("Ollama", false), ("LM Studio", false), ("oMLX", true)]
        );
        assert_eq!(found[1].models.len(), 2);
        assert!(found[2].models.is_empty());
    }

    #[test]
    fn nothing_listening_finds_nothing() {
        assert!(probe(
            &[("Ollama", closed_port()), ("LM Studio", closed_port())],
            QUICK
        )
        .is_empty());
    }

    #[test]
    fn a_port_that_accepts_and_says_nothing_cannot_hold_setup() {
        // Bound and never accepted: the connection completes in the
        // backlog and no byte ever comes back.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        let live = stub(vec![("/v1/models", 200, models_body(&["a"]))]);
        let started = Instant::now();
        let found = probe(&[("llama.cpp", port), ("LM Studio", live)], QUICK);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}",
            started.elapsed()
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "LM Studio");
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let models =
            parse_models(&json!({"data": [{"id": "evil\u{1b}[2Jname"}, {"id": "\n"}]})).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "evil[2Jname");
    }

    #[test]
    fn suggestion_prefers_a_coding_model_that_fits() {
        let models = [
            model("nomic-embed-text", Some(1)),
            model("llama3.1:8b", Some(5)),
            model("qwen2.5-coder:7b", Some(5)),
            model("qwen2.5-coder:32b", Some(20)),
            model("mystery", None),
        ];
        // 16 GiB: the 32b does not fit, and the coder beats the same-size llama.
        assert_eq!(
            suggest(&models, Some(16 * GIB)).unwrap().id,
            "qwen2.5-coder:7b"
        );
        // 64 GiB: both coders fit, and the larger wins.
        assert_eq!(
            suggest(&models, Some(64 * GIB)).unwrap().id,
            "qwen2.5-coder:32b"
        );
        // Memory unknown: size is not used, name still is, first listed wins.
        assert_eq!(suggest(&models, None).unwrap().id, "qwen2.5-coder:7b");
    }

    #[test]
    fn suggestion_falls_back_to_the_smallest_when_nothing_fits() {
        let models = [model("a:70b", Some(40)), model("b:32b", Some(20))];
        assert_eq!(suggest(&models, Some(8 * GIB)).unwrap().id, "b:32b");
        assert!(why(&models[1], Some(8 * GIB)).contains("may be too large"));
    }

    #[test]
    fn suggestion_is_never_an_embedder_and_may_be_nothing() {
        let models = [model("bge-m3", Some(1)), model("mxbai-embed-large", None)];
        assert!(suggest(&models, Some(16 * GIB)).is_none());
    }

    #[test]
    fn size_is_guessed_from_a_parameter_count_in_the_name() {
        let guess = |id: &str| size_bytes(&model(id, None));
        assert_eq!(guess("mlx-community/Qwen3-4B-4bit"), Some(2_800_000_000));
        assert_eq!(guess("gemma-3n-e4b"), Some(2_800_000_000));
        assert_eq!(guess("qwen2.5:1.5b"), Some(1_050_000_000));
        assert_eq!(guess("phi-4"), None);
        assert_eq!(guess("web-tb"), None);
        // What the server reported wins over the name.
        assert_eq!(size_bytes(&model("x:70b", Some(1))), Some(GIB));
    }

    #[test]
    fn meminfo_is_read_in_kilobytes() {
        let text = "MemFree:  1 kB\nMemTotal:       16384000 kB\n";
        assert_eq!(parse_meminfo(text), Some(16_384_000 * 1024));
        assert_eq!(parse_meminfo("nothing"), None);
    }

    #[test]
    fn this_machine_reports_some_memory() {
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(total_ram_bytes().unwrap() > GIB / 4);
        }
    }

    fn two_servers() -> Vec<Server> {
        vec![
            Server {
                name: "Ollama",
                base_url: "http://127.0.0.1:11434/v1".into(),
                models: vec![model("llama3.1:8b", Some(5))],
                needs_key: false,
            },
            Server {
                name: "LM Studio",
                base_url: "http://127.0.0.1:1234/v1".into(),
                models: vec![model("qwen2.5-coder-7b", None)],
                needs_key: false,
            },
        ]
    }

    fn run(servers: &[Server], typed: &str) -> (Vec<(String, String)>, String) {
        let mut prompts = Vec::new();
        let pairs = init_exports_detected(
            &mut Cursor::new(typed.to_string()),
            &mut prompts,
            servers,
            Some(16 * GIB),
        )
        .unwrap();
        (pairs, String::from_utf8(prompts).unwrap())
    }

    fn pair(var: &str, value: &str) -> (String, String) {
        (var.to_string(), value.to_string())
    }

    #[test]
    fn enter_accepts_the_found_server_and_the_suggested_model() {
        let (pairs, shown) = run(&two_servers(), "\n\n\n\n");
        // The coder model is on LM Studio, so LM Studio is the default
        // server: the two defaults belong together.
        assert_eq!(
            pairs,
            vec![
                pair("ZORP_BASE_URL", "http://127.0.0.1:1234/v1"),
                pair("ZORP_MODEL", "qwen2.5-coder-7b"),
            ]
        );
        assert!(shown.contains("Ollama at http://127.0.0.1:11434/v1"));
        assert!(shown.contains("llama3.1:8b (5.4 GB)"));
        assert!(shown.contains("Suggested model: qwen2.5-coder-7b (a guess, not a tested pick"));
        assert!(!shown.to_ascii_lowercase().contains("recommended"));
    }

    #[test]
    fn typing_overrides_the_defaults() {
        let (pairs, _) = run(&two_servers(), "https://api.example/v1\nsk-x\nmine\n\n");
        assert_eq!(
            pairs,
            vec![
                pair("ZORP_BASE_URL", "https://api.example/v1"),
                pair("ZORP_API_KEY", "sk-x"),
                pair("ZORP_MODEL", "mine"),
            ]
        );
    }

    #[test]
    fn the_model_default_follows_the_url_that_was_chosen() {
        // The other found server, written the way people write it.
        let (pairs, shown) = run(&two_servers(), "http://localhost:11434/v1/\n\n\n\n");
        assert_eq!(pairs[1], pair("ZORP_MODEL", "llama3.1:8b"));
        assert!(shown.contains("Model [llama3.1:8b]: "));
        // A URL nobody probed gets no model default at all.
        let (pairs, shown) = run(&two_servers(), "https://api.example/v1\n\n\n\n");
        assert_eq!(pairs, vec![pair("ZORP_BASE_URL", "https://api.example/v1")]);
        assert!(shown.contains("Model: "));
    }

    fn pick(servers: &[Server], typed: &str) -> (Option<(String, Option<String>)>, String) {
        let mut prompts = Vec::new();
        let picked = pick_detected(
            &mut Cursor::new(typed.to_string()),
            &mut prompts,
            servers,
            Some(16 * GIB),
        )
        .unwrap();
        (picked, String::from_utf8(prompts).unwrap())
    }

    #[test]
    fn the_chat_picker_shows_what_init_shows_and_asks_only_for_url_and_model() {
        let (picked, shown) = pick(&two_servers(), "\n\n");
        assert_eq!(
            picked,
            Some((
                "http://127.0.0.1:1234/v1".to_string(),
                Some("qwen2.5-coder-7b".to_string())
            ))
        );
        // The listing is the one `--init` writes, to the byte.
        let (_, init_shown) = run(&two_servers(), "\n\n\n\n");
        let listing = &init_shown[..init_shown.find("Base URL [").unwrap()];
        assert!(shown.starts_with(listing), "{shown}");
        assert!(shown.contains("a guess, not a tested pick"));
        assert!(!shown.contains("API key (blank"));
        assert!(!shown.contains("System prompt"));
        // Typing picks the other server and one of its models.
        let (picked, _) = pick(&two_servers(), "http://localhost:11434/v1\n\n");
        assert_eq!(
            picked,
            Some((
                "http://localhost:11434/v1".to_string(),
                Some("llama3.1:8b".to_string())
            ))
        );
    }

    #[test]
    fn the_chat_picker_offers_nothing_when_nothing_usable_answered() {
        let locked = [Server {
            name: "oMLX",
            base_url: "http://127.0.0.1:8000/v1".into(),
            models: Vec::new(),
            needs_key: true,
        }];
        for servers in [&[][..], &locked[..]] {
            // Nothing is read: there is no question to answer.
            let (picked, shown) = pick(servers, "");
            assert_eq!(picked, None);
            assert!(shown.contains("No local model server answered"));
            assert!(!shown.contains("Base URL ["));
            assert_eq!(shown.contains("wants an API key"), !servers.is_empty());
        }
    }

    #[test]
    fn nothing_found_is_the_old_prompt_with_a_hint() {
        let locked = [Server {
            name: "oMLX",
            base_url: "http://127.0.0.1:8000/v1".into(),
            models: Vec::new(),
            needs_key: true,
        }];
        for servers in [&[][..], &locked[..]] {
            let (pairs, shown) = run(servers, "\n\nqwen\n\n");
            // Blank is still "not set": nothing was found to default to.
            assert_eq!(pairs, vec![pair("ZORP_MODEL", "qwen")]);
            assert!(shown.contains("No local model server answered"));
            assert!(shown.contains("ollama serve"));
            assert!(shown.contains("Base URL [http://localhost:11434/v1]: "));
            assert_eq!(shown.contains("wants an API key"), !servers.is_empty());
        }
    }
}
