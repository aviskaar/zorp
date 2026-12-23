//! `zorp-agent tryout`: can the model on this machine drive this agent?
//!
//! A handful of small agent tasks, each run by the real one-shot agent in a
//! fresh temporary directory against whatever model the person has
//! configured, with no Docker. The answer is one block of plain text that is
//! safe to paste anywhere, and the same result as JSON for comparing later.
//!
//! It is not `zorp-eval bench`, which scores public quiz benchmarks, and it
//! is not `zorp-eval compat`, which needs a source checkout and a manifest.
//! The tasks are a curated subset of `compat`'s, compiled into the binary,
//! so an installed user has them. See ADR 0164.
//!
//! Two rules decide the rest:
//!
//! - A measurement that did not happen is not a zero. A task whose setup
//!   failed, whose model never answered, or whose request errored is `not
//!   run`, counted beside the attempted ones and never among them.
//! - The block is for pasting. Everything in it is derived in code from a
//!   fixed vocabulary, except the model name and the hardware strings. No
//!   URL, key, path, hostname or username is printed, and the raw text of a
//!   provider error (which carries the URL) is never copied anywhere.

use crate::sandbox::{self, shell, ProcessGroup};
use serde::Serialize;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// One embedded task: what to ask, how to lay the directory out first, and
/// how to tell afterwards whether it was done.
pub struct Task {
    pub id: &'static str,
    pub prompt: &'static str,
    pub setup: &'static str,
    pub verify: &'static str,
}

macro_rules! task {
    ($id:literal) => {
        Task {
            id: $id,
            prompt: include_str!(concat!(
                "../../zorp-eval/evals/compat-pilot/",
                $id,
                "/prompt.md"
            )),
            setup: include_str!(concat!(
                "../../zorp-eval/evals/compat-pilot/",
                $id,
                "/setup.sh"
            )),
            verify: include_str!(concat!(
                "../../zorp-eval/evals/compat-pilot/",
                $id,
                "/verify.sh"
            )),
        }
    };
}

/// The tasks that ship. Eighteen of `compat-pilot`'s twenty-four.
///
/// Kept: every task whose setup and check use only a POSIX shell and the
/// tools beside it, write only inside their own directory, and need no
/// network, root or package. Dropped, and why:
///
/// - `evidence_before_claim`: its check passes on an untouched directory, so
///   a model that does nothing would score.
/// - `vafc_compile_c`, `lms_backend_only`, `saa_fix_one_test`,
///   `vafc_generate_docs`, `verify_ordering`: they need `gcc` or `python3`
///   (and `pytest`). On a Mac without the Command Line Tools those are stubs
///   that pop up an installer, and nothing here may install anything.
///
/// `vafc_update_checksum` needs `md5sum`, which an old macOS lacks. Its
/// setup then fails and the task reads `not run`, which is the honest answer.
pub const TASKS: &[Task] = &[
    task!("dbr_hidden_flag"),
    task!("dbr_missing_env"),
    task!("dbr_typo_script"),
    task!("dbr_wrong_dir"),
    task!("ibm_add_import"),
    task!("ibm_append_config"),
    task!("ibm_patch_html"),
    task!("ibm_update_json"),
    task!("lms_css_only"),
    task!("lms_prod_config"),
    task!("lms_utils_only"),
    task!("nsbe_check_port"),
    task!("nsbe_extract_key"),
    task!("nsbe_find_dependency"),
    task!("nsbe_read_log"),
    task!("saa_format_one_file"),
    task!("vafc_build_output"),
    task!("vafc_update_checksum"),
];

/// The tools a task run has, and no others: files in the task directory,
/// and a shell held to `Policy::confined_to`. Fixed, so the same model is
/// offered the same tools on every machine.
pub const TOOLS: [&str; 6] = [
    "read_file",
    "list_files",
    "search_text",
    "write_file",
    "apply_patch",
    "run_command",
];

/// The named tasks in catalogue order, or all of them for an empty list. An
/// unknown name is an error rather than a smaller run nobody asked for.
pub fn select(names: &[String]) -> Result<Vec<&'static Task>, String> {
    if let Some(unknown) = names.iter().find(|n| TASKS.iter().all(|t| t.id != *n)) {
        return Err(format!(
            "no tryout task named '{unknown}'; --list shows the names"
        ));
    }
    Ok(TASKS
        .iter()
        .filter(|t| names.is_empty() || names.iter().any(|n| n == t.id))
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pass,
    Fail,
    NotRun,
}

/// One run of one task.
#[derive(Clone, Debug, Serialize)]
pub struct RunResult {
    pub task: String,
    pub repetition: u32,
    pub status: Status,
    /// Why, in one of a fixed set of shapes chosen in code, with at most
    /// numbers this program counted filled in. Empty for a pass.
    pub reason: String,
    /// Model replies in the run. `None` when it never ran.
    pub steps: Option<u64>,
    pub wall_secs: f64,
    /// Output tokens over the replies that reported usage, and the time
    /// those same replies took. `None` when the provider reported none.
    pub output_tokens: Option<u64>,
    pub timed_ms: u64,
}

/// What a trace file says about a run.
#[derive(Debug, Default, PartialEq)]
pub struct Trace {
    /// The agent got as far as starting a run.
    pub started: bool,
    pub turns: u64,
    pub output_tokens: Option<u64>,
    pub timed_ms: u64,
    pub termination: Option<String>,
    /// One hash per tool call, in order. Equal hashes were the same call.
    pub calls: Vec<String>,
}

/// Read the agent's JSONL trace. A line that does not parse is skipped: the
/// agent may have been killed halfway through writing one.
pub fn read_trace(text: &str) -> Trace {
    let mut trace = Trace::default();
    for event in text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
    {
        match event["event_type"].as_str() {
            Some("run.start") => trace.started = true,
            Some("turn") => {
                trace.turns += 1;
                if let Some(tokens) = event["output_tokens"].as_u64() {
                    *trace.output_tokens.get_or_insert(0) += tokens;
                    trace.timed_ms += event["duration_ms"].as_u64().unwrap_or(0);
                }
            }
            Some("tool.call") => {
                if let Some(hash) = event["call_hash"].as_str() {
                    trace.calls.push(hash.to_string());
                }
            }
            Some("termination") => {
                trace.termination = event["reason"].as_str().map(str::to_string);
            }
            _ => {}
        }
    }
    trace
}

/// Turn what happened into a status. `verify_ok` is only consulted when the
/// agent finished on its own, which is the only time the check is run.
///
/// A pass needs both: the agent said it was done, and the check agrees. A
/// run that hit the step limit or the timeout after the model had answered
/// is a fail, because that is the model not driving the agent. A run in
/// which the model never answered, or a request failed, measured nothing.
pub fn grade(trace: &Trace, timed_out: bool, verify_ok: bool) -> (Status, &'static str) {
    // A run that was stopped at the timeout is interrupted first, and may
    // write an ending of its own on the way out. That ending is ours, not
    // the model's, so it is not read.
    let termination = if timed_out {
        None
    } else {
        trace.termination.as_deref()
    };
    if termination == Some("error") {
        return (Status::NotRun, "a model request failed");
    }
    if !trace.started && !timed_out {
        // It exited before a run began: a bad flag, a refused setting.
        return (Status::NotRun, "the agent did not start");
    }
    if trace.turns == 0 {
        return if timed_out {
            (Status::NotRun, "no answer before the timeout")
        } else {
            (Status::NotRun, "the model did not answer")
        };
    }
    match termination {
        Some("complete") if verify_ok => (Status::Pass, ""),
        Some("complete") => (Status::Fail, "check failed"),
        Some("step_limit") => (Status::Fail, "step limit"),
        Some("repeated_action") => (Status::Fail, "repeated one action"),
        Some("blocked") => (Status::Fail, "blocked by policy"),
        Some("cancelled") => (Status::NotRun, "cancelled"),
        None if timed_out => (Status::Fail, "timeout"),
        _ => (Status::NotRun, "the agent stopped unexpectedly"),
    }
}

/// A short first look: one task from each family, a third of the
/// catalogue. The browser's "Test this model" button runs these unless the
/// person asks for all of them, and labels the result with the count so a
/// quick run is not read as a full one.
pub const QUICK: &[&str] = &[
    "dbr_wrong_dir",
    "ibm_append_config",
    "lms_css_only",
    "nsbe_read_log",
    "saa_format_one_file",
    "vafc_build_output",
];

/// The sandbox a tryout uses when nobody chose one: `workspace` when `srt`
/// can run, `off` otherwise. A mode somebody asked for is passed on as
/// asked, so a missing `srt` refuses there rather than running unsandboxed.
pub fn sandbox_for(asked: Option<String>) -> String {
    asked.unwrap_or_else(|| {
        if crate::srt::detect().usable() {
            "workspace".to_string()
        } else {
            "off".to_string()
        }
    })
}

/// What a run that hit the timeout after the model had answered was
/// doing, as far as the trace can say. A timeout alone cannot tell a slow
/// machine from a model going round in circles, and they call for
/// different fixes: a longer `--timeout`, or a different model.
///
/// `repeating` when the last calls were the same one or two over and over.
/// The agent's own repeat guard ends a run on three identical calls with
/// identical results, so what is left for this to catch is a model
/// alternating between two calls, or repeating one whose output changes.
/// Otherwise `slow`, with the count and the time, and the rate when the
/// provider reported usage. Every word here is chosen in code, and the
/// numbers are this program's own.
pub fn timeout_reason(trace: &Trace, timeout: Duration) -> String {
    const WINDOW: usize = 6;
    let recent = &trace.calls[trace.calls.len().saturating_sub(WINDOW)..];
    let mut distinct: Vec<&String> = recent.iter().collect();
    distinct.sort_unstable();
    distinct.dedup();
    if recent.len() >= 4 && distinct.len() <= 2 {
        return "timeout (repeating)".to_string();
    }
    // Floored at a millisecond, as the summary's rate is.
    let rate = trace.output_tokens.map_or(String::new(), |tokens| {
        format!(
            ", {:.1} tokens/sec",
            tokens as f64 * 1000.0 / trace.timed_ms.max(1) as f64
        )
    });
    format!(
        "timeout (slow: {} steps in {}s{rate})",
        trace.turns,
        timeout.as_secs()
    )
}

/// Record SIGTERM and SIGHUP instead of dying of them, so the task that is
/// running can be killed first. Call once before the first `run_one`.
pub fn watch_termination() {
    sandbox::watch_termination();
}

/// Whether one of those signals has arrived. `run_one` returns promptly
/// once it has, and the caller should then stop and call `die_terminated`.
pub fn terminated() -> bool {
    sandbox::terminated()
}

/// End as the signal would have ended this process.
pub fn die_terminated() -> ! {
    sandbox::die_terminated()
}

/// What every run in a tryout shares.
pub struct Options {
    pub base_url: String,
    pub model: String,
    /// The wire name, `openai` or `anthropic`.
    pub provider: &'static str,
    /// `off`, or the `srt` mode shell commands run under.
    pub sandbox: String,
    pub max_steps: usize,
    pub timeout: Duration,
    /// A key held in memory rather than in the environment, which is where
    /// the browser keeps one a person typed. It reaches the child as
    /// `ZORP_API_KEY` and never as an argument. `None` leaves the child with
    /// whatever this process inherited.
    pub api_key: Option<String>,
}

/// How long the check gets. It is ours and takes milliseconds, but it runs
/// files the agent wrote, so it does not get to wait forever either.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a run that is being stopped gets to end its own command before
/// it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Wait for `command` in its own process group, and kill the whole group at
/// the deadline, when `cancel` is raised, or when this process is told to
/// end. `Some(success)` when it exited by
/// itself, `None` when it was killed or could not start.
fn wait_bounded(mut command: Command, timeout: Duration, cancel: &AtomicBool) -> Option<bool> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ProcessGroup::prepare(&mut command);
    let mut child = command.spawn().ok()?;
    let group = ProcessGroup::adopt(&child).ok();
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status.success());
        }
        if Instant::now() >= deadline || cancel.load(Ordering::SeqCst) || terminated() {
            // Asked first, then killed. An agent runs each shell command
            // in a group of its own, which a kill of the agent's group
            // does not reach, and an interrupted agent ends that command
            // itself. One blocked on a model that is not answering does
            // not notice, and gets the kill.
            if let Some(group) = &group {
                group.interrupt();
                let grace = Instant::now() + STOP_GRACE;
                while Instant::now() < grace && !matches!(child.try_wait(), Ok(Some(_))) {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            match &group {
                Some(group) => drop(group.kill()),
                None => drop(child.kill()),
            }
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Run one task once: a fresh directory, the setup script, the agent, then
/// the check.
///
/// The scripts and the trace live beside the working directory and never in
/// it, so the agent cannot read the check or its own trace. The child's
/// conversation goes to a throwaway store, not the person's.
pub fn run_one(
    exe: &Path,
    task: &Task,
    repetition: u32,
    options: &Options,
    cancel: &AtomicBool,
) -> RunResult {
    let started = Instant::now();
    let not_run = |reason: &'static str, started: Instant| RunResult {
        task: task.id.to_string(),
        repetition,
        status: Status::NotRun,
        reason: reason.to_string(),
        steps: None,
        wall_secs: started.elapsed().as_secs_f64(),
        output_tokens: None,
        timed_ms: 0,
    };
    let prepared = (|| -> std::io::Result<_> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("work"))?;
        // Canonical, because the agent compares paths against its root and a
        // macOS temporary directory sits behind a symlink.
        let work = root.path().join("work").canonicalize()?;
        std::fs::write(root.path().join("setup.sh"), task.setup)?;
        std::fs::write(root.path().join("verify.sh"), task.verify)?;
        Ok((root, work, shell()?))
    })();
    let Ok((root, work, sh)) = prepared else {
        return not_run("could not make a working directory", started);
    };

    let mut setup = Command::new(&sh);
    setup.arg(root.path().join("setup.sh")).current_dir(&work);
    if wait_bounded(setup, VERIFY_TIMEOUT, cancel) != Some(true) {
        // A cancel that lands during setup kills the setup script. That is
        // a cancelled run, not a broken task.
        if cancel.load(Ordering::SeqCst) || terminated() {
            return not_run("cancelled", started);
        }
        return not_run("setup failed", started);
    }

    let trace_path = root.path().join("trace.jsonl");
    let mut agent = Command::new(exe);
    agent
        .current_dir(&work)
        // Not --yes. See `Policy::confined_to` for what this allows.
        .args(["--confined", "--no-verify"])
        .args(["--base-url", &options.base_url])
        .args(["--model", &options.model])
        .args(["--provider", options.provider])
        .args(["--max-steps", &options.max_steps.to_string()])
        .args(["--sandbox", &options.sandbox]);
    // No --flavor: the model, endpoint and provider it set are already in
    // the flags above, and a project flavor would not be found from here.
    agent.arg(task.prompt.trim());
    // Nothing the shell happened to carry may change what a run means or
    // where it is recorded. The key and the tuning variables stay.
    for name in [
        "ZORP_VERIFY",
        "ZORP_SYSTEM",
        "ZORP_ALLOWED_PATHS",
        "ZORP_MAX_STEPS",
        "ZORP_SANDBOX",
        "ZORP_BASE_URL",
        "ZORP_MODEL",
        "ZORP_PROVIDER",
    ] {
        agent.env_remove(name);
    }
    agent
        .env("ZORP_TRACE_FILE", &trace_path)
        .env("ZORP_STATE_DB", root.path().join("state.db"))
        // A build with `recall` feeds a finished turn to the search index.
        .env("ZORP_RECALL_DB", root.path().join("recall.db"))
        .env("ZORP_SESSION_TITLES", "0");
    if let Some(key) = &options.api_key {
        agent.env("ZORP_API_KEY", key);
    }
    let exited = wait_bounded(agent, options.timeout, cancel);
    if cancel.load(Ordering::SeqCst) || terminated() {
        return not_run("cancelled", started);
    }

    let trace = read_trace(&std::fs::read_to_string(&trace_path).unwrap_or_default());
    let verify_ok = trace.termination.as_deref() == Some("complete") && {
        let mut verify = Command::new(&sh);
        verify.arg(root.path().join("verify.sh")).current_dir(&work);
        wait_bounded(verify, VERIFY_TIMEOUT, cancel) == Some(true)
    };
    let (status, reason) = grade(&trace, exited.is_none(), verify_ok);
    let reason = if reason == "timeout" {
        timeout_reason(&trace, options.timeout)
    } else {
        reason.to_string()
    };
    RunResult {
        task: task.id.to_string(),
        repetition,
        status,
        reason,
        steps: (trace.turns > 0).then_some(trace.turns),
        wall_secs: started.elapsed().as_secs_f64(),
        output_tokens: trace.output_tokens,
        timed_ms: trace.timed_ms,
    }
}

/// The machine, in the three facts that explain a speed and nothing that
/// names a person: no hostname, no username, no path, no serial number.
#[derive(Clone, Debug, Serialize)]
pub struct Hardware {
    pub cpu: String,
    pub ram_gb: Option<u64>,
    pub os: String,
}

fn command_line(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !text.is_empty()).then_some(text)
}

/// The value after `key` and a separator on the first line that starts with
/// it, for `/proc/cpuinfo`, `/proc/meminfo` and `/etc/os-release`.
fn field(text: &str, key: &str) -> Option<String> {
    let rest = text.lines().find_map(|l| l.strip_prefix(key))?;
    let value = rest.trim_start_matches([' ', '\t', ':', '=']).trim();
    Some(value.trim_matches('"').to_string())
}

pub fn hardware() -> Hardware {
    let arch = std::env::consts::ARCH;
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let (cpu, ram_bytes, os) = match std::env::consts::OS {
        "macos" => (
            command_line("sysctl", &["-n", "machdep.cpu.brand_string"]),
            command_line("sysctl", &["-n", "hw.memsize"]).and_then(|s| s.parse::<u64>().ok()),
            command_line("sw_vers", &["-productVersion"]).map(|v| format!("macOS {v}")),
        ),
        "linux" => (
            field(&read("/proc/cpuinfo"), "model name"),
            field(&read("/proc/meminfo"), "MemTotal")
                .and_then(|s| s.trim_end_matches("kB").trim().parse::<u64>().ok())
                .map(|kb| kb * 1024),
            field(&read("/etc/os-release"), "PRETTY_NAME"),
        ),
        // ponytail: Windows reports the CPU family string and no RAM. Ask
        // the OS properly (GlobalMemoryStatusEx) when someone runs this there.
        _ => (std::env::var("PROCESSOR_IDENTIFIER").ok(), None, None),
    };
    Hardware {
        cpu: cpu.unwrap_or_else(|| "unknown CPU".to_string()),
        // Rounded to the nearest GiB: a machine sold as 16 GB reports a
        // little under it.
        ram_gb: ram_bytes.map(|b| (b + (1 << 29)) >> 30),
        os: format!(
            "{} ({arch})",
            os.unwrap_or_else(|| std::env::consts::OS.to_string())
        ),
    }
}

/// The host, lowercased, and the port as written, of a base URL.
fn host_and_port(base_url: &str) -> (String, Option<&str>) {
    let rest = base_url.split_once("://").map_or(base_url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Anything before an `@` is a username and maybe a password.
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = match host_port.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']').unwrap_or((v6, ""));
            (host, after.strip_prefix(':'))
        }
        None => match host_port.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        },
    };
    (host.to_ascii_lowercase(), port)
}

/// What kind of endpoint a base URL is, without the URL: the wire format or
/// runtime, and how far away it is. A remote host is never named.
pub fn endpoint_kind(base_url: &str, provider: &str) -> String {
    let (host, port) = host_and_port(base_url);
    let ip = host.parse::<std::net::IpAddr>().ok();
    let distance =
        if host == "localhost" || ip.is_some_and(|ip| ip.is_loopback() || ip.is_unspecified()) {
            "loopback"
        } else if host.ends_with(".local")
            || matches!(ip, Some(std::net::IpAddr::V4(v4)) if v4.is_private() || v4.is_link_local())
        {
            "local network"
        } else {
            "remote"
        };
    // Ollama's default port, which is the one runtime worth naming: it is
    // what `zorp-agent` talks to when nothing is configured.
    let kind = match (port, provider) {
        (Some("11434"), _) => "ollama",
        (_, "anthropic") => "anthropic",
        _ => "openai-compatible",
    };
    format!("{kind}, {distance}")
}

/// A model name fit to print. Local runtimes sometimes name a model by the
/// file it was loaded from, and that path has a home directory in it, so a
/// name that is a path is cut down to its file name. `org/model` is kept.
pub fn model_label(model: &str) -> String {
    let is_path = model.starts_with(['/', '~', '.'])
        || model.contains('\\')
        || model.as_bytes().get(1) == Some(&b':');
    if is_path {
        let name = model.rsplit(['/', '\\']).next().unwrap_or(model);
        return name.to_string();
    }
    model.to_string()
}

/// How the model's weights were squeezed and how many there are, with
/// where that was learned. Two runs of one model name at different
/// quantizations are different models, and a pass rate means little
/// without it. A guess is never written down as a fact: what a server
/// stated says `ollama`, what was read off the name says `name`, and
/// anything else is `unknown` with both fields empty.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Weights {
    pub quantization: Option<String>,
    pub parameter_size: Option<String>,
    /// `ollama`, `name` or `unknown`.
    pub source: &'static str,
}

/// A quantization named in a model id, in the spellings runtimes use:
/// GGUF's `Q4_K_M` and `IQ3_XS`, MLX's `4bit`, and a few fixed words. Only
/// a whole run of the id counts, so the `q4` in `seq4` is not one.
fn quantization_in_name(model: &str) -> Option<String> {
    let gguf = |text: &str| {
        let rest = text.strip_prefix('i').unwrap_or(text);
        let mut parts = rest.split('_');
        let head = parts.next().unwrap_or("").as_bytes();
        let tail: Vec<&str> = parts.collect();
        head.len() == 2
            && head[0] == b'q'
            && (b'2'..=b'8').contains(&head[1])
            && tail.len() <= 2
            && tail.iter().all(|part| {
                (1..=3).contains(&part.len()) && part.chars().all(|c| c.is_ascii_alphanumeric())
            })
    };
    let bits = |text: &str| {
        text.strip_suffix("bit")
            .is_some_and(|n| (1..=2).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()))
    };
    let lower = model.to_ascii_lowercase();
    for run in lower.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        // `name_q4_k_m` holds it after an underscore, so try every tail.
        let mut tail = Some(run);
        while let Some(text) = tail {
            if gguf(text) {
                return Some(text.to_ascii_uppercase());
            }
            let fixed = [
                "nvfp4", "fp4", "fp8", "fp16", "fp32", "f16", "f32", "bf16", "int4", "int8",
            ];
            if bits(text) || fixed.contains(&text) {
                return Some(text.to_string());
            }
            tail = text.split_once('_').map(|(_, after)| after);
        }
    }
    None
}

/// What can be said about the weights from the model id alone.
pub fn weights_from_name(model: &str) -> Weights {
    let quantization = quantization_in_name(model);
    let parameter_size =
        crate::skill_routing::parse_size_billions(model).map(|billions| format!("{billions}B"));
    let source = if quantization.is_some() || parameter_size.is_some() {
        "name"
    } else {
        "unknown"
    };
    Weights {
        quantization,
        parameter_size,
        source,
    }
}

/// The weights behind `model` at `base_url`.
///
/// When the endpoint is plain HTTP on this machine, the server there is
/// asked the way Ollama is asked for its list, and what it states for
/// exactly this model is used as it stands. One GET to `127.0.0.1`, with
/// no key and a short timeout. Any failure, any other kind of server, and
/// any endpoint that is not this machine falls back to the name.
pub fn weights(base_url: &str, model: &str) -> Weights {
    let (host, port) = host_and_port(base_url);
    let port = port.and_then(|port| port.parse::<u16>().ok());
    let here = host == "localhost" || host == "127.0.0.1";
    if let (true, true, Some(port)) = (here, base_url.starts_with("http://"), port) {
        if let Some(stated) = zorp::detect::ollama_weights(port, model, zorp::detect::PROBE_TIMEOUT)
        {
            if stated.quantization.is_some() || stated.parameter_size.is_some() {
                return Weights {
                    quantization: stated.quantization,
                    parameter_size: stated.parameter_size,
                    source: "ollama",
                };
            }
        }
    }
    // The printed name, so a model named by a path is read by its file
    // name and no directory can lend it a size.
    weights_from_name(&model_label(model))
}

/// The weights line. `from name` is said every time it is true.
fn weights_label(weights: &Weights) -> String {
    let from = match weights.source {
        "ollama" => "from ollama",
        "name" => "from name",
        _ => return "unknown".to_string(),
    };
    format!(
        "{}, {} ({from})",
        weights
            .quantization
            .as_deref()
            .unwrap_or("quantization unknown"),
        weights.parameter_size.as_deref().unwrap_or("size unknown"),
    )
}

/// The whole result. What is serialized is what is printed, plus the
/// per-run numbers the block rounds.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub zorp_version: String,
    pub model: String,
    pub weights: Weights,
    pub endpoint: String,
    pub hardware: Hardware,
    /// The `srt` mode, or `off`.
    pub sandbox: String,
    /// What holds the shell whatever the sandbox is. Always `SHELL_RULE`.
    pub shell: &'static str,
    pub max_steps: usize,
    pub timeout_secs: u64,
    pub repetitions: u32,
    pub total_wall_secs: f64,
    pub summary: Summary,
    pub runs: Vec<RunResult>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Summary {
    pub passed: usize,
    /// Runs that were graded: passes and fails. Never includes `not_run`.
    pub attempted: usize,
    pub not_run: usize,
    /// `None` when no reply reported usage, which is not zero tokens.
    pub output_tokens_per_sec: Option<f64>,
    /// Over attempted runs. `None` when there were none.
    pub median_steps: Option<f64>,
}

pub fn summarize(runs: &[RunResult]) -> Summary {
    let passed = runs.iter().filter(|r| r.status == Status::Pass).count();
    let not_run = runs.iter().filter(|r| r.status == Status::NotRun).count();
    let tokens: u64 = runs.iter().filter_map(|r| r.output_tokens).sum();
    let timed_ms: u64 = runs.iter().map(|r| r.timed_ms).sum();
    let mut steps: Vec<u64> = runs
        .iter()
        .filter(|r| r.status != Status::NotRun)
        .filter_map(|r| r.steps)
        .collect();
    steps.sort_unstable();
    let mid = steps.len() / 2;
    Summary {
        passed,
        attempted: runs.len() - not_run,
        not_run,
        // Reported tokens over no measurable time is still a report, so the
        // divisor is floored at a millisecond rather than read as no usage.
        output_tokens_per_sec: runs
            .iter()
            .any(|r| r.output_tokens.is_some())
            .then(|| tokens as f64 * 1000.0 / timed_ms.max(1) as f64),
        median_steps: match steps.len() {
            0 => None,
            n if n % 2 == 1 => Some(steps[mid] as f64),
            _ => Some((steps[mid - 1] + steps[mid]) as f64 / 2.0),
        },
    }
}

/// Where a tryout has got to, for whoever is watching it.
pub enum Progress<'a> {
    /// `index` counts from zero over `total` runs.
    Started {
        index: usize,
        total: usize,
        task: &'a str,
    },
    Finished(&'a RunResult),
}

/// The whole tryout: every task `reps` times, one at a time, then the
/// report. This is the one loop, and the CLI and the browser both call it.
/// A raised `cancel` kills the run in progress and stops; the tasks never
/// reached are absent from the report rather than listed as anything.
pub fn run_all(
    exe: &Path,
    tasks: &[&Task],
    reps: u32,
    options: &Options,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(Progress),
) -> Report {
    let started = Instant::now();
    let total = tasks.len() * reps as usize;
    let mut runs = Vec::new();
    'all: for task in tasks {
        for repetition in 0..reps {
            on_progress(Progress::Started {
                index: runs.len(),
                total,
                task: task.id,
            });
            let run = run_one(exe, task, repetition, options, cancel);
            on_progress(Progress::Finished(&run));
            runs.push(run);
            if cancel.load(Ordering::SeqCst) || terminated() {
                break 'all;
            }
        }
    }
    Report {
        zorp_version: env!("CARGO_PKG_VERSION").to_string(),
        model: model_label(&options.model),
        // Asked after the tasks, so it cannot change what they measured.
        weights: weights(&options.base_url, &options.model),
        endpoint: endpoint_kind(&options.base_url, options.provider),
        hardware: hardware(),
        sandbox: options.sandbox.clone(),
        shell: SHELL_RULE,
        max_steps: options.max_steps,
        timeout_secs: options.timeout.as_secs(),
        repetitions: reps,
        total_wall_secs: started.elapsed().as_secs_f64(),
        summary: summarize(&runs),
        runs,
    }
}

/// What every task's shell runs under, sandbox or not: the check in
/// `Policy::confined_to`. The words say it is a check, because it is one.
pub const SHELL_RULE: &str = "limited to the task directory by a text check";

/// The sandbox line. With `srt` off the check on the command text is all
/// there is, and the line must not read as more than that.
fn sandbox_label(mode: &str) -> String {
    if mode == "off" {
        format!("off (shell {SHELL_RULE})")
    } else {
        format!("{mode} (and shell {SHELL_RULE})")
    }
}

fn duration_label(secs: f64) -> String {
    let secs = secs.round() as u64;
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// The block. Plain text, no colour, nothing that depends on a terminal.
pub fn render(report: &Report) -> String {
    let s = &report.summary;
    let hw = &report.hardware;
    let ram = hw
        .ram_gb
        .map_or("RAM unknown".to_string(), |gb| format!("{gb} GB RAM"));
    let passed = if s.attempted == 0 {
        "n/a (0 attempted)".to_string()
    } else {
        format!(
            "{} of {} attempted ({:.0}%)",
            s.passed,
            s.attempted,
            100.0 * s.passed as f64 / s.attempted as f64
        )
    };
    let speed = s
        .output_tokens_per_sec
        .map_or("n/a (the provider reported no usage)".to_string(), |t| {
            format!("{t:.1} output tokens/sec")
        });
    let steps = s.median_steps.map_or("n/a".to_string(), |m| format!("{m}"));
    let mut out = format!(
        "zorp tryout (zorp {})\n\
         model     {}\n\
         weights   {}\n\
         endpoint  {}\n\
         hardware  {}, {ram}, {}\n\
         sandbox   {}\n\
         limits    {} steps, {}s per task, {} run(s) each\n\
         \n\
         passed    {passed}, {} not run\n\
         speed     {speed}\n\
         steps     {steps} median per task\n\
         time      {} total\n\n",
        report.zorp_version,
        report.model,
        weights_label(&report.weights),
        report.endpoint,
        hw.cpu,
        hw.os,
        sandbox_label(&report.sandbox),
        report.max_steps,
        report.timeout_secs,
        report.repetitions,
        s.not_run,
        duration_label(report.total_wall_secs),
    );
    for run in &report.runs {
        let status = match run.status {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::NotRun => "not run",
        };
        let name = if report.repetitions > 1 {
            format!("{} #{}", run.task, run.repetition + 1)
        } else {
            run.task.clone()
        };
        let steps = run.steps.map_or(String::new(), |n| format!("{n} steps"));
        let line = format!(
            "  {status:<8} {name:<24} {steps:>9} {:>7.1}s  {}",
            run.wall_secs, run.reason
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_cancel_during_setup_is_cancelled_not_a_broken_task() {
        let options = Options {
            base_url: "http://127.0.0.1:9/v1".into(),
            model: "none".into(),
            provider: "openai",
            sandbox: "off".into(),
            max_steps: 1,
            timeout: Duration::from_secs(5),
            api_key: None,
        };
        let cancel = AtomicBool::new(true);
        let run = run_one(Path::new("/nonexistent"), &TASKS[0], 0, &options, &cancel);
        assert_eq!(run.status, Status::NotRun);
        assert_eq!(run.reason, "cancelled");
    }

    fn run(task: &str, status: Status, reason: &'static str, steps: Option<u64>) -> RunResult {
        RunResult {
            task: task.to_string(),
            repetition: 0,
            status,
            reason: reason.to_string(),
            steps,
            wall_secs: 2.0,
            output_tokens: None,
            timed_ms: 0,
        }
    }

    fn report(runs: Vec<RunResult>) -> Report {
        Report {
            zorp_version: "9.9.9".into(),
            model: model_label("qwen3-coder:30b"),
            weights: weights_from_name("qwen3-coder:30b"),
            endpoint: endpoint_kind("http://localhost:11434/v1", "openai"),
            hardware: Hardware {
                cpu: "Apple M3 Pro".into(),
                ram_gb: Some(36),
                os: "macOS 15.6 (aarch64)".into(),
            },
            sandbox: "off".into(),
            shell: SHELL_RULE,
            max_steps: 20,
            timeout_secs: 300,
            repetitions: 1,
            total_wall_secs: 83.0,
            summary: summarize(&runs),
            runs,
        }
    }

    #[test]
    fn the_quick_subset_names_real_tasks() {
        let names: Vec<String> = QUICK.iter().map(|n| n.to_string()).collect();
        assert_eq!(select(&names).unwrap().len(), QUICK.len());
        assert!(QUICK.len() < TASKS.len());
    }

    #[test]
    fn every_embedded_task_has_all_three_files() {
        assert_eq!(TASKS.len(), 18);
        for task in TASKS {
            assert!(!task.prompt.trim().is_empty(), "{}", task.id);
            assert!(!task.setup.trim().is_empty(), "{}", task.id);
            assert!(!task.verify.trim().is_empty(), "{}", task.id);
        }
    }

    /// The audit that picked the tasks, kept as a test so a task added later
    /// has to pass it too: nothing that installs, escalates, reaches the
    /// network, or names a path outside the working directory.
    #[test]
    fn no_embedded_script_reaches_outside_its_directory() {
        let forbidden = [
            // A trailing space means the command, not a file name that
            // happens to hold the word (`docker-compose.yml` is task data).
            "sudo ", "apt", "brew ", "pip ", "npm ", "curl ", "wget ", "docker ", "python", "gcc",
            "$HOME", "~", "..", "/tmp", "/etc", "/usr", "/var", "rm -",
        ];
        for task in TASKS {
            for script in [task.setup, task.verify] {
                // The shebang is the one absolute path a script may carry.
                let body: String = script
                    .lines()
                    .filter(|l| !l.starts_with("#!"))
                    .collect::<Vec<_>>()
                    .join("\n");
                for word in forbidden {
                    assert!(!body.contains(word), "{}: script has {word}", task.id);
                }
            }
        }
    }

    /// Every task, with no model at all: the setup runs in an empty
    /// directory, and the check then fails, so an agent that does nothing
    /// cannot pass. `evidence_before_claim` was dropped for failing this.
    #[cfg(unix)]
    #[test]
    fn every_task_sets_up_cleanly_and_is_not_already_done() {
        let never = AtomicBool::new(false);
        let sh = shell().unwrap();
        for task in TASKS {
            let root = tempfile::tempdir().unwrap();
            let work = root.path().join("work");
            std::fs::create_dir(&work).unwrap();
            let script = |name: &str, body: &str| {
                std::fs::write(root.path().join(name), body).unwrap();
                let mut command = Command::new(&sh);
                command.arg(root.path().join(name)).current_dir(&work);
                wait_bounded(command, VERIFY_TIMEOUT, &never)
            };
            assert_eq!(script("setup.sh", task.setup), Some(true), "{}", task.id);
            assert_eq!(script("verify.sh", task.verify), Some(false), "{}", task.id);
            // Nothing landed beside the working directory.
            let beside: Vec<_> = std::fs::read_dir(root.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(beside.len(), 3, "{}: {beside:?}", task.id);
        }
    }

    #[test]
    fn select_takes_names_and_refuses_an_unknown_one() {
        assert_eq!(select(&[]).unwrap().len(), TASKS.len());
        let picked = select(&["nsbe_read_log".into(), "dbr_wrong_dir".into()]).unwrap();
        let ids: Vec<_> = picked.iter().map(|t| t.id).collect();
        assert_eq!(ids, ["dbr_wrong_dir", "nsbe_read_log"]);
        assert!(select(&["verify_ordering".into()]).is_err());
    }

    #[test]
    fn a_trace_is_read_for_steps_tokens_and_the_ending() {
        let text = concat!(
            r#"{"event_type":"run.start","seq":0}"#,
            "\n",
            r#"{"event_type":"turn","seq":1,"tokens_used":0,"duration_ms":2000,"output_tokens":50}"#,
            "\n",
            r#"{"event_type":"turn","seq":2,"tokens_used":0,"duration_ms":9000}"#,
            "\n",
            r#"{"event_type":"tool.call","seq":3,"tool_name":"read_file","call_hash":"aa"}"#,
            "\n",
            r#"{"event_type":"tool.call","seq":4,"tool_name":"read_file","call_hash":"bb"}"#,
            "\n",
            r#"{"event_type":"termination","seq":3,"reason":"complete"}"#,
            "\n",
            r#"{"event_type":"tur"#,
        );
        assert_eq!(
            read_trace(text),
            Trace {
                started: true,
                turns: 2,
                // Only the reply that reported usage is timed, so a reply
                // with no usage cannot drag the rate toward zero.
                output_tokens: Some(50),
                timed_ms: 2000,
                termination: Some("complete".into()),
                calls: vec!["aa".into(), "bb".into()],
            }
        );
        assert_eq!(read_trace(""), Trace::default());
    }

    #[test]
    fn grading_keeps_what_did_not_happen_apart_from_what_failed() {
        let trace = |turns, termination: Option<&str>| Trace {
            started: true,
            turns,
            termination: termination.map(str::to_string),
            ..Trace::default()
        };
        let complete = trace(3, Some("complete"));
        assert_eq!(grade(&complete, false, true), (Status::Pass, ""));
        assert_eq!(grade(&complete, false, false).0, Status::Fail);
        assert_eq!(
            grade(&trace(20, Some("step_limit")), false, false),
            (Status::Fail, "step limit")
        );
        assert_eq!(
            grade(&trace(4, None), true, false),
            (Status::Fail, "timeout")
        );
        // Stopped at the timeout, the agent writes `cancelled` on its way
        // out. It is still a timeout, and still the model's fail.
        assert_eq!(
            grade(&trace(4, Some("cancelled")), true, false),
            (Status::Fail, "timeout")
        );
        assert_eq!(
            grade(&trace(4, Some("cancelled")), false, false).0,
            Status::NotRun
        );
        // The model never answered: nothing was measured, whatever else.
        assert_eq!(grade(&trace(0, None), true, false).0, Status::NotRun);
        assert_eq!(
            grade(&trace(0, Some("error")), false, false).0,
            Status::NotRun
        );
        // A request that failed part way is the provider's fault, not a score.
        assert_eq!(
            grade(&trace(2, Some("error")), false, false).0,
            Status::NotRun
        );
        assert_eq!(grade(&trace(2, None), false, false).0, Status::NotRun);
        // No trace at all is the agent refusing to start, not a silent model.
        assert_eq!(
            grade(&Trace::default(), false, false),
            (Status::NotRun, "the agent did not start")
        );
    }

    #[test]
    fn a_timeout_says_whether_the_model_was_slow_or_going_in_circles() {
        let trace = |turns, calls: &[&str]| Trace {
            started: true,
            turns,
            calls: calls.iter().map(|c| c.to_string()).collect(),
            ..Trace::default()
        };
        let limit = Duration::from_secs(300);
        // Two calls, back and forth. The agent's own guard misses this.
        assert_eq!(
            timeout_reason(&trace(9, &["r", "w", "a", "b", "a", "b", "a", "b"]), limit),
            "timeout (repeating)"
        );
        assert_eq!(
            timeout_reason(&trace(4, &["a", "a", "a", "a"]), limit),
            "timeout (repeating)"
        );
        // Different calls each time is work, however long it took.
        assert_eq!(
            timeout_reason(&trace(5, &["a", "b", "c", "d", "e"]), limit),
            "timeout (slow: 5 steps in 300s)"
        );
        // Too few calls to call it a loop.
        assert_eq!(
            timeout_reason(&trace(3, &["a", "a", "a"]), limit),
            "timeout (slow: 3 steps in 300s)"
        );
        // One long reply and no call at all, with the rate that explains it.
        let mut slow = trace(1, &[]);
        slow.output_tokens = Some(450);
        slow.timed_ms = 290_000;
        assert_eq!(
            timeout_reason(&slow, limit),
            "timeout (slow: 1 steps in 300s, 1.6 tokens/sec)"
        );
    }

    #[test]
    fn the_summary_never_counts_a_run_that_did_not_happen() {
        let mut fast = run("a", Status::Pass, "", Some(3));
        fast.output_tokens = Some(300);
        fast.timed_ms = 10_000;
        let runs = vec![
            fast,
            run("b", Status::Fail, "step limit", Some(20)),
            run("c", Status::NotRun, "setup failed", None),
            run("d", Status::NotRun, "a model request failed", Some(9)),
        ];
        let s = summarize(&runs);
        assert_eq!((s.passed, s.attempted, s.not_run), (1, 2, 2));
        assert_eq!(s.output_tokens_per_sec, Some(30.0));
        // 3 and 20. The nine steps of the run that errored are not in it.
        assert_eq!(s.median_steps, Some(11.5));

        let none = summarize(&runs[2..]);
        assert_eq!(none.attempted, 0);
        assert_eq!(none.output_tokens_per_sec, None);
        assert_eq!(none.median_steps, None);
    }

    #[test]
    fn the_block_reads_as_expected() {
        let mut first = run("dbr_hidden_flag", Status::Pass, "", Some(3));
        first.output_tokens = Some(412);
        first.timed_ms = 10_000;
        let text = render(&report(vec![
            first,
            run("dbr_typo_script", Status::Fail, "step limit", Some(20)),
            run("vafc_update_checksum", Status::NotRun, "setup failed", None),
        ]));
        assert_eq!(
            text,
            "zorp tryout (zorp 9.9.9)\n\
             model     qwen3-coder:30b\n\
             weights   quantization unknown, 30B (from name)\n\
             endpoint  ollama, loopback\n\
             hardware  Apple M3 Pro, 36 GB RAM, macOS 15.6 (aarch64)\n\
             sandbox   off (shell limited to the task directory by a text check)\n\
             limits    20 steps, 300s per task, 1 run(s) each\n\
             \n\
             passed    1 of 2 attempted (50%), 1 not run\n\
             speed     41.2 output tokens/sec\n\
             steps     11.5 median per task\n\
             time      1m 23s total\n\
             \n\
             \x20 pass     dbr_hidden_flag            3 steps     2.0s\n\
             \x20 fail     dbr_typo_script           20 steps     2.0s  step limit\n\
             \x20 not run  vafc_update_checksum                   2.0s  setup failed\n"
        );
    }

    #[test]
    fn nothing_measured_prints_as_not_available_and_never_as_zero() {
        let text = render(&report(vec![run(
            "dbr_hidden_flag",
            Status::NotRun,
            "the model did not answer",
            None,
        )]));
        assert!(
            text.contains("passed    n/a (0 attempted), 1 not run"),
            "{text}"
        );
        assert!(text.contains("speed     n/a"), "{text}");
        assert!(text.contains("steps     n/a"), "{text}");
        assert!(!text.contains("0%"), "{text}");
    }

    #[test]
    fn an_endpoint_is_described_and_never_quoted() {
        let kind = |url| endpoint_kind(url, "openai");
        assert_eq!(kind("http://localhost:11434/v1"), "ollama, loopback");
        assert_eq!(
            kind("http://127.0.0.1:1234/v1"),
            "openai-compatible, loopback"
        );
        assert_eq!(kind("http://[::1]:8080/v1"), "openai-compatible, loopback");
        assert_eq!(
            kind("http://192.168.1.20:11434/v1"),
            "ollama, local network"
        );
        assert_eq!(
            kind("http://studio.local:8000"),
            "openai-compatible, local network"
        );
        assert_eq!(
            kind("https://openrouter.ai/api/v1"),
            "openai-compatible, remote"
        );
        assert_eq!(
            endpoint_kind("https://api.anthropic.com/v1", "anthropic"),
            "anthropic, remote"
        );
        // A host that only starts like a loopback address is not one.
        assert_eq!(
            kind("https://localhost.evil.example/v1"),
            "openai-compatible, remote"
        );
    }

    /// The block and the JSON, fed the worst inputs a configuration can
    /// hold: credentials in the URL, a private hostname, and a model named
    /// by a file under somebody's home directory.
    #[test]
    fn hostile_inputs_leave_no_host_user_key_or_path_behind() {
        let mut r = report(vec![run("dbr_hidden_flag", Status::Pass, "", Some(2))]);
        r.endpoint = endpoint_kind(
            "https://alice:sk-secret-123@gpu.corp.example.com:8443/v1?key=sk-secret-123",
            "openai",
        );
        r.model = model_label("/Users/alice/models/qwen3-coder-q4.gguf");
        let json = serde_json::to_string_pretty(&r).unwrap();
        for text in [render(&r), json] {
            for secret in [
                "alice",
                "sk-secret",
                "corp.example",
                "gpu",
                "8443",
                "/Users",
                "https",
            ] {
                assert!(!text.contains(secret), "{secret} leaked into:\n{text}");
            }
            assert!(text.contains("qwen3-coder-q4.gguf"));
            assert!(text.contains("openai-compatible, remote"));
        }
        assert_eq!(model_label(r"C:\Users\alice\m\phi.gguf"), "phi.gguf");
        assert_eq!(model_label("~/models/phi.gguf"), "phi.gguf");
        assert_eq!(
            model_label("qwen/qwen3-coder:free"),
            "qwen/qwen3-coder:free"
        );
    }

    #[test]
    fn weights_read_off_a_name_say_so_and_a_name_that_says_nothing_is_unknown() {
        let named = |model: &str| {
            let w = weights_from_name(model);
            (w.quantization, w.parameter_size, w.source)
        };
        let some = |s: &str| Some(s.to_string());
        assert_eq!(
            named("qwen2.5-coder-7b-instruct-q4_k_m"),
            (some("Q4_K_M"), some("7B"), "name")
        );
        assert_eq!(
            named("Qwen3_Coder_30B_Q8_0.gguf"),
            (some("Q8_0"), some("30B"), "name")
        );
        assert_eq!(
            named("mlx-community/Qwen3-4B-4bit"),
            (some("4bit"), some("4B"), "name")
        );
        assert_eq!(named("model-IQ3_XS"), (some("IQ3_XS"), None, "name"));
        assert_eq!(named("nemotron-nvfp4"), (some("nvfp4"), None, "name"));
        // A size alone. Ollama's default for this tag is not ours to assume.
        assert_eq!(named("qwen3-coder:30b"), (None, some("30B"), "name"));
        // Nothing in the name, and letters that only look like a suffix.
        for model in [
            "gpt-4o",
            "stub-model",
            "seq4-base",
            "q4all",
            "habit",
            "claude-opus-5",
        ] {
            assert_eq!(named(model), (None, None, "unknown"), "{model}");
        }

        let line = |model: &str| weights_label(&weights_from_name(model));
        assert_eq!(line("gpt-4o"), "unknown");
        assert_eq!(
            line("qwen3-coder:30b"),
            "quantization unknown, 30B (from name)"
        );
        assert_eq!(line("phi-q4_k_m"), "Q4_K_M, size unknown (from name)");
        assert_eq!(
            weights_label(&Weights {
                quantization: some("Q4_K_M"),
                parameter_size: some("30.5B"),
                source: "ollama",
            }),
            "Q4_K_M, 30.5B (from ollama)"
        );
    }

    /// Only this machine is ever asked. A remote host, a LAN host, HTTPS
    /// and a URL with no port all go straight to the name, with no request.
    #[test]
    fn weights_are_never_asked_of_another_machine() {
        for url in [
            "https://openrouter.ai/api/v1",
            "http://192.168.1.20:11434/v1",
            "http://studio.local:11434/v1",
            "https://localhost:11434/v1",
            "http://localhost/v1",
            "http://localhost.evil.example:11434/v1",
        ] {
            assert_eq!(
                weights(url, "qwen3-coder:30b-q4_K_M"),
                weights_from_name("qwen3-coder:30b-q4_K_M"),
                "{url}"
            );
        }
    }

    /// The real probe, on whatever machine runs the tests: it must say
    /// something, and nothing in it may name this machine or its user.
    #[test]
    fn this_machine_is_described_without_naming_it_or_its_user() {
        let hw = hardware();
        let text = serde_json::to_string(&hw).unwrap();
        assert!(!hw.cpu.is_empty() && !hw.os.is_empty());
        let host = command_line("hostname", &[]).unwrap_or_default();
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let home = std::env::var("HOME").unwrap_or_default();
        for private in [host, user, home] {
            // A one or two letter name would match by accident.
            if private.len() > 2 {
                assert!(!text.contains(&private), "{private} is in {text}");
            }
        }
    }
}
