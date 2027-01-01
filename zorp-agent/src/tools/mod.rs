// Background process handling needs setpgid in pre_exec and killpg to
// take the whole group down, or a job object on Windows; that lives in
// sandbox::ProcessGroup. The tests below still signal a pid directly, so
// the lint stays off for this module.
#![allow(unsafe_code)]

pub mod fs;
pub mod git;
pub mod notes;
pub mod patch;
pub mod search;
pub mod shell;
pub mod subagent;

use crate::model::ToolCall;
use crate::sandbox::{BackgroundGroup, CancelToken, CommandOutput, Sandbox};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Child;

// These are byte caps, not token caps. Numeric data can use about one token
// per byte, so large byte limits can still overwhelm a model context.
pub const READ_FILE_OUTPUT_CAP: usize = 16 * 1024;
pub const LIST_FILES_OUTPUT_CAP: usize = 8 * 1024;
pub const RUN_COMMAND_OUTPUT_CAP: usize = 16 * 1024;
pub const TURN_TOOL_OUTPUT_CAP: usize = 48 * 1024;

pub struct ToolOutput {
    pub content: String,
    pub summary: String,
}

impl ToolOutput {
    pub fn new(content: impl Into<String>, summary: impl Into<String>) -> Self {
        ToolOutput {
            content: content.into(),
            summary: summary.into(),
        }
    }
}

/// The status the live tool line showed for a stored shell result, derived
/// back from the result's content.
///
/// `ToolOutput::summary` is not persisted; the content is, as the `tool`
/// message. For `run_command` the content is `CommandOutput::render`, whose
/// header lines are what `Context::run_command` read to write the summary,
/// so the summary is recomputed from them with the same precedence:
/// cancelled, then timed out, then the exit code, and `signal` is
/// `finished`. For `start_background_process` it is the PID in the
/// content's one line. Any other tool, and any content that is not a shell
/// result, a denial, an error, a withheld body, is `None`, and a replayed
/// line then shows no status. This exists so a reopened session can draw
/// the same line without a new column, and the test against a real run
/// keeps it in step with the live summary.
pub fn summary_from_content(tool: &str, content: &str) -> Option<String> {
    match tool {
        "run_command" => {
            let mut lines = content.lines();
            let status = lines.next()?.strip_prefix("exit_status: ")?;
            let timed_out = lines.next()?.strip_prefix("timed_out: ")? == "true";
            let cancelled = lines.next()?.strip_prefix("cancelled: ")? == "true";
            if cancelled {
                return Some("cancelled".to_string());
            }
            if timed_out {
                return Some("timed out".to_string());
            }
            if status == "signal" {
                return Some("finished".to_string());
            }
            status
                .parse::<i32>()
                .ok()
                .map(|code| format!("exited {code}"))
        }
        "start_background_process" => content
            .strip_prefix("Started background process with PID ")?
            .trim()
            .parse::<u32>()
            .ok()
            .map(|pid| format!("started PID {pid}")),
        _ => None,
    }
}

#[derive(Debug)]
pub struct ToolError {
    pub message: String,
}

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        ToolError {
            message: message.into(),
        }
    }
}

pub type ToolResult = Result<ToolOutput, ToolError>;

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn schema(&self) -> Value;
    fn run(&self, args: &Value, cx: &mut Context) -> ToolResult;
    /// One short rule for the system prompt, when this tool is registered.
    /// Small models follow the system prompt more closely than a schema.
    fn guideline(&self) -> Option<&str> {
        None
    }
}

/// A recorded file mutation for in-session summaries and later undo support.
#[derive(Clone, Debug)]
pub struct FileChange {
    pub path: String,
    pub before: Option<String>,
    pub after: String,
}

pub struct Context {
    pub repo_root: PathBuf,
    sandbox: Sandbox,
    changes: Vec<FileChange>,
    pub background_processes: HashMap<u32, (String, Child)>,
    /// The group each background process leads, keyed like
    /// `background_processes`, so a kill reaches what it started too.
    background_groups: HashMap<u32, BackgroundGroup>,
    /// When the run must be over, from `ZORP_DEADLINE_SECS`. `None` keeps
    /// every command and result exactly as without one.
    deadline: Option<std::time::Instant>,
}

impl Context {
    pub fn new(repo_root: PathBuf, cancel: CancelToken) -> Self {
        let repo_root = repo_root.canonicalize().unwrap_or(repo_root);
        Context {
            sandbox: Sandbox::new(repo_root.clone(), cancel),
            repo_root,
            changes: Vec::new(),
            background_processes: HashMap::new(),
            background_groups: HashMap::new(),
            deadline: crate::deadline::run_deadline().map(|(_, at)| at),
        }
    }

    /// Give this context a deadline without the environment variable.
    #[cfg(test)]
    pub fn set_deadline(&mut self, at: std::time::Instant) {
        self.deadline = Some(at);
    }

    /// Time left before the run's deadline, if it has one.
    pub fn time_left(&self) -> Option<std::time::Duration> {
        self.deadline
            .map(|at| at.saturating_duration_since(std::time::Instant::now()))
    }

    /// Run every shell command this context spawns under `mode`. Set by the
    /// surface that resolved it; the model never reaches this.
    pub fn set_sandbox_mode(&mut self, mode: crate::sandbox::SandboxMode) {
        self.sandbox.set_mode(mode);
    }

    /// The OS-level sandbox mode this context's commands run under.
    pub fn sandbox_mode(&self) -> crate::sandbox::SandboxMode {
        self.sandbox.mode()
    }

    pub fn run_command(&self, command: &str) -> ToolResult {
        self.run_command_for(command, None)
    }

    /// `run_command` under the deadline the call asked for, if any.
    pub fn run_command_for(
        &self,
        command: &str,
        timeout: Option<std::time::Duration>,
    ) -> ToolResult {
        let (timeout, note) = crate::deadline::command_timeout(
            timeout,
            crate::sandbox::Sandbox::DEFAULT_TIMEOUT,
            self.time_left(),
        );
        let output = self.sandbox.run_for(command, timeout)?;
        let summary = if output.cancelled {
            "cancelled".to_string()
        } else if output.timed_out {
            "timed out".to_string()
        } else if let Some(code) = output.status {
            format!("exited {}", code)
        } else {
            "finished".to_string()
        };
        let mut content = output.render();
        if let Some(note) = note {
            content = format!("{content}\n{note}");
        }
        Ok(ToolOutput::new(content, summary))
    }

    /// Run a pre-declared verification command through the sandbox, exposing the
    /// raw exit status. Unlike `run_command`, this does not wrap the output for a
    /// tool result; the verification gate reads `status` directly.
    pub fn run_verify(&self, command: &str) -> Result<CommandOutput, ToolError> {
        self.sandbox.run(command)
    }

    /// Resolve a repo-relative path that must already exist, rejecting escapes.
    pub fn resolve_existing(&self, rel: &str) -> Result<PathBuf, ToolError> {
        let canon = self
            .repo_root
            .join(rel)
            .canonicalize()
            .map_err(|e| ToolError::new(format!("{rel}: {e}")))?;
        if !canon.starts_with(&self.repo_root) {
            return Err(ToolError::new(format!(
                "path '{rel}' escapes the repository root"
            )));
        }
        Ok(canon)
    }

    /// Resolve a repo-relative path for creation/overwrite, rejecting parent escapes.
    ///
    /// A missing parent directory is created, the way an editor would, because a
    /// model that never shells out `mkdir -p` otherwise repeats the same failing
    /// write until the repeat guard ends the attempt; dots-3 lost every trial of
    /// a benchmark run that way. `..` is refused outright so that nothing gets
    /// created above the nearest existing ancestor, and that ancestor is checked
    /// against the root before anything is made under it.
    pub fn resolve_for_create(&self, rel: &str) -> Result<PathBuf, ToolError> {
        let joined = self.repo_root.join(rel);
        if joined
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(ToolError::new(format!(
                "path '{rel}' escapes the repository root"
            )));
        }
        let parent = joined
            .parent()
            .ok_or_else(|| ToolError::new(format!("invalid path '{rel}'")))?;
        let mut existing = parent;
        while !existing.exists() {
            existing = existing
                .parent()
                .ok_or_else(|| ToolError::new(format!("invalid path '{rel}'")))?;
        }
        let existing_canon = existing
            .canonicalize()
            .map_err(|e| ToolError::new(format!("{rel}: parent {e}")))?;
        if !existing_canon.starts_with(&self.repo_root) {
            return Err(ToolError::new(format!(
                "path '{rel}' escapes the repository root"
            )));
        }
        std::fs::create_dir_all(parent)
            .map_err(|e| ToolError::new(format!("{rel}: parent {e}")))?;
        let parent_canon = parent
            .canonicalize()
            .map_err(|e| ToolError::new(format!("{rel}: parent {e}")))?;
        if !parent_canon.starts_with(&self.repo_root) {
            return Err(ToolError::new(format!(
                "path '{rel}' escapes the repository root"
            )));
        }
        let file_name = joined
            .file_name()
            .ok_or_else(|| ToolError::new(format!("invalid path '{rel}'")))?;
        Ok(parent_canon.join(file_name))
    }

    /// Record a file mutation in order of application. A write that left
    /// the file as it was is not a change: the repeat guard counts changes
    /// as progress, and Nemotron once wrote the same 13 lines to one file
    /// 130 times without tripping it.
    pub fn record_change(
        &mut self,
        path: impl Into<String>,
        before: Option<String>,
        after: String,
    ) {
        if before.as_deref() == Some(after.as_str()) {
            return;
        }
        self.changes.push(FileChange {
            path: path.into(),
            before,
            after,
        });
    }

    /// Return the file mutations recorded in this session.
    pub fn changes(&self) -> &[FileChange] {
        &self.changes
    }

    pub fn clear_changes(&mut self) {
        self.changes.clear();
    }

    /// Start a command that keeps running, under the same sandbox mode as
    /// `run_command`: wrapped in `srt` when a mode is on, and refused when
    /// that mode cannot run. Never a bare shell under a mode.
    pub fn start_background_process(&mut self, command: &str) -> Result<u32, ToolError> {
        let (child, group) = self.sandbox.spawn_background(command)?;
        let pid = child.id();
        self.background_processes
            .insert(pid, (command.to_string(), child));
        self.background_groups.insert(pid, group);
        Ok(pid)
    }

    pub fn kill_background_process(&mut self, pid: u32) -> Result<(), ToolError> {
        if let Some((_, mut child)) = self.background_processes.remove(&pid) {
            // The child leads its own group, adopted in start. Reap before
            // reporting a kill failure so an error never leaves a zombie
            // behind.
            let killed = match self.background_groups.remove(&pid) {
                Some(group) => group.kill(),
                None => Ok(()),
            };
            let _ = child.kill();
            let _ = child.wait();
            killed.map_err(|e| ToolError::new(format!("kill process group: {e}")))
        } else {
            Err(ToolError::new(format!(
                "No background process found with PID {pid}"
            )))
        }
    }

    pub fn background_process_count(&mut self) -> usize {
        self.background_processes
            .retain(|_, (_, child)| matches!(child.try_wait(), Ok(None)));
        let alive = &self.background_processes;
        self.background_groups
            .retain(|pid, _| alive.contains_key(pid));
        self.background_processes.len()
    }

    pub fn list_background_processes(&mut self) -> String {
        let mut alive = Vec::new();
        self.background_processes
            .retain(|&pid, (cmd, child)| match child.try_wait() {
                Ok(None) => {
                    alive.push(format!("PID {pid}: {cmd}"));
                    true
                }
                _ => false,
            });
        let running = &self.background_processes;
        self.background_groups
            .retain(|pid, _| running.contains_key(pid));
        if alive.is_empty() {
            "No background processes running.".to_string()
        } else {
            alive.join("\n")
        }
    }
}

pub struct Registry {
    tools: Vec<Box<dyn Tool>>,
}

impl Registry {
    pub fn new() -> Self {
        Registry { tools: Vec::new() }
    }

    pub fn register(&mut self, tool: Box<dyn Tool>) {
        self.tools.push(tool);
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    pub fn has_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name() == name)
    }

    /// Return the names of all registered tools.
    /// The registered tools' rules as one system prompt section, or `None`
    /// when no registered tool has one.
    pub fn guidelines(&self) -> Option<String> {
        let rules: Vec<String> = self
            .tools
            .iter()
            .filter_map(|t| t.guideline())
            .map(|g| format!("- {g}"))
            .collect();
        if rules.is_empty() {
            None
        } else {
            Some(format!("# Tool use\n{}", rules.join("\n")))
        }
    }

    pub fn tool_names(&self) -> Vec<String> {
        self.tools.iter().map(|t| t.name().to_string()).collect()
    }

    pub fn schemas(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name(),
                        "description": t.description(),
                        "parameters": t.schema()
                    }
                })
            })
            .collect()
    }

    /// The registered tool a model meant when it called one by another
    /// agent's name, or `None`. Nemotron calls `bash` with a `command` and
    /// `grep` with a `pattern` and `path`, the same arguments `run_command`
    /// and `search_text` take. Only names that mean one thing are here, and
    /// only when the argument the real tool needs is present. Names match
    /// without regard to case: Nemotron also calls `Bash`. A `cmd` argument
    /// becomes `command` here, before policy, so the approval check reads
    /// the real command. The result still goes through policy as the real
    /// tool.
    pub fn resolve_alias(&self, call: &ToolCall) -> Option<ToolCall> {
        let lower = call.name.to_ascii_lowercase();
        let name = match lower.as_str() {
            // Names other harnesses give their shell tool. Nemotron called
            // `execute_command` 24 times in one Terminal-Bench run.
            "bash" | "shell" | "sh" | "execute_command" | "execute" | "exec" | "terminal"
            | "run_shell" | "shell_command" | "run_terminal_cmd" => "run_command",
            "grep" | "grep_search" => "search_text",
            other => other,
        };
        let has_text = |args: &Value, key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
        };
        let mut arguments = call.arguments.clone();
        if name == "run_command" && !has_text(&arguments, "command") {
            if let Some(obj) = arguments.as_object_mut() {
                if let Some(cmd) = obj.remove("cmd") {
                    obj.insert("command".into(), cmd);
                }
            }
        }
        let needed = match name {
            "run_command" => has_text(&arguments, "command"),
            "search_text" => has_text(&arguments, "pattern"),
            _ => true,
        };
        let changed = name != call.name || arguments != call.arguments;
        (changed && needed && self.has_tool(name)).then(|| ToolCall {
            name: name.to_string(),
            arguments,
            ..call.clone()
        })
    }

    pub fn dispatch(&self, call: &ToolCall, cx: &mut Context) -> ToolOutput {
        match self.tools.iter().find(|t| t.name() == call.name) {
            None => ToolOutput::new(
                format!(
                    "error: unknown tool '{}'. Available tools: {}",
                    call.name,
                    self.tool_names().join(", ")
                ),
                "unknown tool",
            ),
            Some(t) => match t.run(&call.arguments, cx) {
                Ok(out) => out,
                Err(e) => ToolOutput::new(format!("error: {}", e.message), "error"),
            },
        }
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

pub fn builtin_tools() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(fs::ReadFile),
        Box::new(fs::ListFiles),
        Box::new(fs::WriteFile),
        Box::new(search::SearchText),
        Box::new(patch::ApplyPatch),
        Box::new(git::GitDiff),
        Box::new(git::GitStatus),
        Box::new(shell::RunCommand),
        Box::new(shell::StartBackgroundProcess),
        Box::new(shell::KillBackgroundProcess),
        Box::new(shell::ListBackgroundProcesses),
        Box::new(notes::TakeNote),
        Box::new(notes::SearchNotes),
    ]
}

/// Built-in tools filtered by an optional allow-list of tool names. `None`
/// enables all; `Some(list)` keeps only the named ones.
pub fn builtin_tools_filtered(enabled: Option<&[String]>) -> Vec<Box<dyn Tool>> {
    match enabled {
        None => builtin_tools(),
        Some(list) => builtin_tools()
            .into_iter()
            .filter(|t| list.iter().any(|n| n == t.name()))
            .collect(),
    }
}

pub fn cap_output(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[… {} bytes truncated …]", &s[..end], s.len() - end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::cancel_token;
    use tempfile::tempdir;

    struct Echo;

    impl Tool for Echo {
        fn name(&self) -> &str {
            "echo"
        }

        fn description(&self) -> &str {
            "echoes its text arg"
        }

        fn schema(&self) -> Value {
            json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]})
        }

        fn run(&self, args: &Value, _cx: &mut Context) -> ToolResult {
            let t = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            Ok(ToolOutput::new(t.to_string(), "echoed"))
        }
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: name.into(),
            arguments: args,
        }
    }

    #[test]
    fn schemas_wrap_each_tool() {
        let mut r = Registry::new();
        r.register(Box::new(Echo));
        let s = r.schemas();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0]["type"], "function");
        assert_eq!(s[0]["function"]["name"], "echo");
        assert!(s[0]["function"]["parameters"].is_object());
    }

    #[test]
    fn dispatch_routes_to_tool() {
        let mut r = Registry::new();
        r.register(Box::new(Echo));
        let mut cx = Context::new(PathBuf::from("."), cancel_token());
        let out = r.dispatch(&call("echo", json!({"text":"hi"})), &mut cx);
        assert_eq!(out.content, "hi");
    }

    #[test]
    fn dispatch_unknown_tool_is_error_output() {
        let r = Registry::new();
        let mut cx = Context::new(PathBuf::from("."), cancel_token());
        let out = r.dispatch(&call("nope", json!({})), &mut cx);
        assert!(out.content.starts_with("error: unknown tool 'nope'"));
        assert_eq!(out.summary, "unknown tool");
    }

    #[test]
    fn aliases_need_the_real_tool_and_its_argument() {
        let mut r = Registry::new();
        r.register(Box::new(shell::RunCommand));
        let bash = call("bash", json!({"command": "ls"}));
        let resolved = r.resolve_alias(&bash).unwrap();
        assert_eq!(resolved.name, "run_command");
        assert_eq!(resolved.arguments, bash.arguments);
        assert_eq!(resolved.id, bash.id);
        // No command, no alias: `bash` with nothing to run is still unknown.
        assert!(r.resolve_alias(&call("sh", json!({}))).is_none());
        assert!(r
            .resolve_alias(&call("shell", json!({"command": " "})))
            .is_none());
        // `search_text` is not registered here, so `grep` stays unknown.
        assert!(r
            .resolve_alias(&call("grep", json!({"pattern": "x"})))
            .is_none());
        assert!(r
            .resolve_alias(&call("edit", json!({"path": "a"})))
            .is_none());
    }

    #[test]
    fn aliases_ignore_case_and_take_cmd_for_command() {
        let mut r = Registry::new();
        r.register(Box::new(shell::RunCommand));
        let resolved = r
            .resolve_alias(&call("Bash", json!({"command": "ls"})))
            .unwrap();
        assert_eq!(resolved.name, "run_command");
        let resolved = r
            .resolve_alias(&call("execute_command", json!({"command": "ls"})))
            .unwrap();
        assert_eq!(resolved.name, "run_command");
        // `cmd` is renamed before policy, so policy reads `command`.
        let resolved = r
            .resolve_alias(&call("run_command", json!({"cmd": "ls /app"})))
            .unwrap();
        assert_eq!(resolved.arguments, json!({"command": "ls /app"}));
        let resolved = r
            .resolve_alias(&call("bash", json!({"cmd": "ls"})))
            .unwrap();
        assert_eq!(resolved.arguments, json!({"command": "ls"}));
        // A correct call is left alone, and junk names stay unknown.
        assert!(r
            .resolve_alias(&call("run_command", json!({"command": "ls"})))
            .is_none());
        assert!(r
            .resolve_alias(&call("run_command", json!({"content": "x"})))
            .is_none());
        assert!(r
            .resolve_alias(&call("bashash", json!({"command": "ls"})))
            .is_none());
    }

    #[test]
    fn capped_output_says_how_much_was_cut_and_names_no_other_tool() {
        // list_files and apply_patch share this marker; a read_file hint in it
        // pointed a directory listing at a tool that cannot page one.
        // read_file writes its own continuation line instead.
        let capped = cap_output(&"x".repeat(32), 8);
        assert!(capped.contains("24 bytes truncated"), "{capped}");
        assert!(!capped.contains("read_file"), "{capped}");
    }

    #[test]
    fn resolve_rejects_escape() {
        let cx = Context::new(PathBuf::from("."), cancel_token());
        assert!(cx.resolve_existing("../../../etc/passwd").is_err());
    }

    #[test]
    fn resolve_for_create_allows_new_file_in_repo() {
        let dir = tempdir().unwrap();
        let cx = Context::new(dir.path().to_path_buf(), cancel_token());
        let p = cx.resolve_for_create("new.txt").unwrap();
        assert!(p.starts_with(&cx.repo_root));
        assert!(p.ends_with("new.txt"));
    }

    #[test]
    fn resolve_for_create_rejects_escape() {
        let dir = tempdir().unwrap();
        let cx = Context::new(dir.path().to_path_buf(), cancel_token());
        assert!(cx.resolve_for_create("../evil.txt").is_err());
    }

    #[test]
    fn resolve_for_create_makes_a_missing_parent_inside_the_root() {
        let dir = tempdir().unwrap();
        let cx = Context::new(dir.path().to_path_buf(), cancel_token());
        let p = cx.resolve_for_create("results/deep/out.json").unwrap();
        assert!(p.starts_with(&cx.repo_root));
        assert!(p.parent().unwrap().is_dir());
        assert!(p.ends_with("results/deep/out.json"));
    }

    #[test]
    fn resolve_for_create_makes_nothing_when_the_path_escapes() {
        let dir = tempdir().unwrap();
        let cx = Context::new(dir.path().to_path_buf(), cancel_token());
        assert!(cx.resolve_for_create("gone/../../evil/out.txt").is_err());
        assert!(!dir.path().join("gone").exists());
        assert!(!dir.path().parent().unwrap().join("evil").exists());
    }

    #[cfg(unix)]
    #[test]
    fn resolve_for_create_makes_nothing_through_a_symlink_out_of_the_root() {
        let outside = tempdir().unwrap();
        let dir = tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let cx = Context::new(dir.path().to_path_buf(), cancel_token());
        assert!(cx.resolve_for_create("link/new/out.txt").is_err());
        assert!(!outside.path().join("new").exists());
    }

    #[test]
    fn record_change_is_logged() {
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        cx.record_change("a.txt", None, "hi".to_string());
        assert_eq!(cx.changes().len(), 1);
        assert_eq!(cx.changes()[0].path, "a.txt");
        assert_eq!(cx.changes()[0].before, None);
        assert_eq!(cx.changes()[0].after, "hi");
    }

    #[test]
    fn a_write_that_changes_nothing_is_not_recorded() {
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        cx.record_change("a.txt", Some("hi".into()), "hi".to_string());
        assert!(cx.changes().is_empty());
    }

    #[test]
    fn run_verify_exposes_exit_status() {
        let dir = tempdir().unwrap();
        let cx = Context::new(dir.path().to_path_buf(), cancel_token());
        let ok = cx.run_verify("exit 0").unwrap();
        assert_eq!(ok.status, Some(0));
        let bad = cx.run_verify("exit 3").unwrap();
        assert_eq!(bad.status, Some(3));
    }

    #[test]
    fn cap_output_truncates() {
        let big = "x".repeat(100);
        let capped = cap_output(&big, 10);
        assert!(capped.len() < big.len());
        assert!(capped.contains("truncated"));
    }

    #[test]
    fn filtered_builtins_default_to_all() {
        let all = builtin_tools().len();
        let same = builtin_tools_filtered(None).len();
        assert_eq!(all, same);
    }

    #[test]
    fn filtered_builtins_respect_allow_list() {
        let enabled = vec!["read_file".to_string(), "search_text".to_string()];
        let tools = builtin_tools_filtered(Some(&enabled));
        let names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"read_file"));
        assert!(names.contains(&"search_text"));
        assert!(!names.contains(&"run_command"));
    }

    /// The status a reopened session shows is the status the live line
    /// showed: derived from the stored content and compared against the
    /// real summary of the same run, so the two cannot drift. An exit of 0,
    /// a non-zero exit, a shell killed by a signal, and a background start.
    #[test]
    fn summary_from_content_matches_the_live_summary_of_a_real_run() {
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        for command in ["printf hello", "exit 3", "kill -9 $$"] {
            let out = cx.run_command(command).unwrap();
            assert_eq!(
                summary_from_content("run_command", &out.content).as_deref(),
                Some(out.summary.as_str()),
                "{command}: {}",
                out.content
            );
        }
        let out = shell::StartBackgroundProcess
            .run(&serde_json::json!({"command": "sleep 30"}), &mut cx)
            .unwrap();
        assert_eq!(
            summary_from_content("start_background_process", &out.content).as_deref(),
            Some(out.summary.as_str())
        );
        for pid in cx.background_processes.keys().copied().collect::<Vec<_>>() {
            cx.kill_background_process(pid).unwrap();
        }
    }

    /// `start_background_process` under a sandbox mode goes through the
    /// sandbox. With `srt` missing that is a refusal naming the mode, nothing
    /// is tracked and the command never runs. Only asserts when `srt` is
    /// absent; with it installed the enforcement test in `sandbox` applies.
    #[cfg(unix)]
    #[test]
    fn a_background_process_under_a_mode_is_refused_without_srt() {
        if crate::sandbox::srt::detect().usable() {
            return;
        }
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        cx.set_sandbox_mode(crate::sandbox::SandboxMode::Workspace);
        let Err(err) = shell::StartBackgroundProcess
            .run(&serde_json::json!({"command": "touch started"}), &mut cx)
        else {
            panic!("a background process started under workspace with no srt");
        };
        assert!(
            err.message
                .contains("sandbox mode workspace was requested but cannot run"),
            "{}",
            err.message
        );
        assert_eq!(cx.background_process_count(), 0);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!dir.path().join("started").exists());
    }

    /// Killing a background process takes its whole group down, not just
    /// the shell: a grandchild the shell started must be gone too. Killing
    /// only the shell would leave the `sleep` running, reparented to init.
    #[cfg(unix)]
    #[test]
    fn kill_background_process_kills_the_whole_group() {
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        let pid = cx
            .start_background_process("sleep 30 & echo $! > child.pid; wait")
            .unwrap();
        let pid_file = dir.path().join("child.pid");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let child_pid: i32 = loop {
            if let Some(n) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                break n;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "child pid never written"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let alive = |p: i32| unsafe { libc::kill(p, 0) } == 0;
        assert!(alive(child_pid), "grandchild should be running before kill");

        cx.kill_background_process(pid).unwrap();

        // The shell is reaped by kill_background_process. The orphaned
        // grandchild is reaped by init, which can take a moment.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while alive(child_pid) || alive(pid as i32) {
            assert!(
                std::time::Instant::now() < deadline,
                "background process group survived kill"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(cx.background_process_count(), 0);
    }

    /// The same guarantee on Windows, where the group is a job object and
    /// an MSYS `$!` is not a Windows pid, so the test watches for the work
    /// the grandchild would have done instead of signalling it.
    #[cfg(windows)]
    #[test]
    fn kill_background_process_kills_the_whole_group() {
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        let pid = cx
            .start_background_process("touch started; (sleep 2; touch survived) & wait")
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !dir.path().join("started").exists() {
            assert!(std::time::Instant::now() < deadline, "shell never started");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        cx.kill_background_process(pid).unwrap();

        std::thread::sleep(std::time::Duration::from_secs(3));
        assert!(
            !dir.path().join("survived").exists(),
            "background process group survived kill"
        );
        assert_eq!(cx.background_process_count(), 0);
    }

    /// Nothing is derived for another tool, or for a shell call whose stored
    /// content is not a result: a denial, an error, a withheld body.
    #[test]
    fn summary_from_content_is_none_for_other_tools_and_other_content() {
        let result = "exit_status: 0\ntimed_out: false\ncancelled: false\nstdout:\n\nstderr:\n";
        assert_eq!(summary_from_content("read_file", result), None);
        assert_eq!(
            summary_from_content("run_command", "denied: approval required"),
            None
        );
        assert_eq!(
            summary_from_content("run_command", "error: no such tool"),
            None
        );
        assert_eq!(
            summary_from_content("run_command", "tool output withheld because"),
            None
        );
        assert_eq!(
            summary_from_content("start_background_process", "spawn: failed"),
            None
        );
    }

    /// A model that writes milliseconds gets 600 seconds and is told why.
    #[test]
    fn a_timeout_above_600_is_clamped_and_said() {
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        let out = shell::RunCommand
            .run(
                &serde_json::json!({"command":"printf hi","timeout_secs":30000}),
                &mut cx,
            )
            .unwrap();
        assert!(out.content.starts_with("exit_status: 0"), "{}", out.content);
        assert!(
            out.content
                .ends_with("timeout_secs is in seconds; clamped to 600."),
            "{}",
            out.content
        );
        assert_eq!(
            summary_from_content("run_command", &out.content).as_deref(),
            Some(out.summary.as_str())
        );
    }

    /// Near the deadline a command is cut to the time left, even one that
    /// asked for the whole 600 seconds.
    #[test]
    fn the_deadline_cuts_a_long_command_short() {
        let dir = tempdir().unwrap();
        let mut cx = Context::new(dir.path().to_path_buf(), cancel_token());
        cx.set_deadline(
            std::time::Instant::now() + crate::deadline::MARGIN + std::time::Duration::from_secs(1),
        );
        let started = std::time::Instant::now();
        let out = shell::RunCommand
            .run(
                &serde_json::json!({"command":"sleep 10","timeout_secs":600}),
                &mut cx,
            )
            .unwrap();
        assert_eq!(out.summary, "timed out");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(
            out.content.ends_with("time left in this task."),
            "{}",
            out.content
        );
    }
}
