use crate::model::ToolCall;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Decision {
    Allow,
    Ask,
    Deny(String),
}

/// How much a preset permits, ordered from least to most.
///
/// The order is the declaration order and it is load bearing: `Ord` lets a
/// caller holding two presets take the stricter with `min`, which is what
/// `zorp-web` does when a flavor names one and the surface has a floor of
/// its own. Adding a variant means putting it in the right place in this
/// list, not at the end.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Preset {
    ReadOnly,
    Editor,
    Full,
}

impl Preset {
    pub fn parse(name: &str) -> Option<Preset> {
        match name.trim().to_ascii_lowercase().as_str() {
            "read-only" | "read_only" | "readonly" => Some(Preset::ReadOnly),
            "editor" => Some(Preset::Editor),
            "full" => Some(Preset::Full),
            _ => None,
        }
    }

    /// What a surface runs under, given the preset an agent asked for and
    /// the loosest the surface allows.
    ///
    /// The stricter of the two wins, so an agent narrows what a surface asks
    /// about and never loosens it: `Decision::Allow` skips the approver
    /// entirely, and an agent is a file that may have arrived by `git clone`.
    /// An agent that names no preset gets the cap. A name that does not
    /// parse also gets the cap, because a typo is not a reason to run looser.
    ///
    /// Every surface goes through this one function, so a second copy of the
    /// rule cannot drift from the first. The browser passes `ReadOnly`.
    pub fn capped(asked: Option<&str>, cap: Preset) -> Preset {
        asked
            .and_then(Preset::parse)
            .map_or(cap, |asked| asked.min(cap))
    }
}

/// Per-operation approval policy. Reads are always allowed and unknown tools are
/// always denied; the `run_command` denylist always denies regardless of preset.
/// `mcp__`-prefixed tools (external MCP server tools, discovered at runtime and
/// not nameable ahead of time) are always `Ask` rather than a hard deny, so they
/// route through the same `ApprovalMode` gate as everything else: denied under
/// `NonInteractive`, prompted under `Interactive`, run under `AutoApprove`.
/// This `ApprovalMode` gate is currently the *only* enforcement on MCP tool
/// execution. Per-server trust (`trust = "sandbox"` vs `"trusted"` in server
/// config) is parsed but not enforced anywhere at the tool-call boundary today:
/// `TrustLevel` is stored on `McpServer` and never read again, and zorp-mcp's
/// TOFU/trust-store layer (`zorp-mcp/src/tofu.rs`, `McpTofuStore`) is only ever
/// constructed in its own test module, not on any production connect/discover/
/// call_tool path. A `sandbox`-trust server's tools get identical treatment to
/// a `trusted` server's under `AutoApprove` today. TODO: wire trust enforcement
/// into the tool-call path before treating `trust = "sandbox"` as meaningful.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Policy {
    edit: Decision,
    run: Decision,
    /// Canonicalized sandbox repo root, when known. Path checks in the
    /// denylist allow absolute targets under it. Without a root, every
    /// absolute destructive or redirect target denies (fail closed).
    repo_root: Option<PathBuf>,
    /// The port zorp-web is listening on, when the agent is running under it.
    /// Commands that call this port are denied. `None` for the CLI, which has
    /// no server to call.
    own_server_port: Option<u16>,
}

impl Default for Policy {
    fn default() -> Self {
        Policy::from_preset(Preset::ReadOnly)
    }
}

fn parse_decision(word: &str) -> Option<Decision> {
    match word.trim().to_ascii_lowercase().as_str() {
        "allow" => Some(Decision::Allow),
        "ask" => Some(Decision::Ask),
        "deny" => Some(Decision::Deny("denied by flavor policy".to_string())),
        _ => None,
    }
}

impl Policy {
    pub fn from_preset(preset: Preset) -> Policy {
        match preset {
            Preset::ReadOnly => Policy {
                edit: Decision::Ask,
                run: Decision::Ask,
                repo_root: None,
                own_server_port: None,
            },
            Preset::Editor => Policy {
                edit: Decision::Allow,
                run: Decision::Ask,
                repo_root: None,
                own_server_port: None,
            },
            Preset::Full => Policy {
                edit: Decision::Allow,
                run: Decision::Allow,
                repo_root: None,
                own_server_port: None,
            },
        }
    }

    /// Whether this policy denies the edit tools while leaving the shell
    /// open. That combination reads as "the agent cannot write" and is not:
    /// `run_command` can redirect into any path inside the repo, which the
    /// denylist permits by design. Callers surface this so the gap is seen
    /// when the policy is written, not after something got written.
    pub fn write_barrier_is_porous(&self) -> bool {
        matches!(self.edit, Decision::Deny(_)) && !matches!(self.run, Decision::Deny(_))
    }

    /// Attach the sandbox repo root so denylist path checks can allow
    /// absolute targets that stay inside it. Canonicalized once here to
    /// match `Sandbox::new`; all later checks are lexical string analysis.
    /// `build_policy` calls this for every policy it constructs, so in
    /// production an absolute target under the root is approval-gated
    /// rather than denied. A policy built without a root, as in some
    /// tests, denies every absolute destructive or redirect target.
    /// Deny commands that call the zorp-web instance this agent runs under.
    ///
    /// The escalation is small and specific: one approved `run_command` is
    /// enough to `curl` the API and stand the approval gate down, and every
    /// call after that goes through unreviewed. That turns a single approval
    /// into a standing one.
    ///
    /// This is not a boundary against an adversary, and it should not be read
    /// as one. A shell is a shell: anything holding one can obfuscate a URL
    /// past this check without trying hard, and can do far worse things than
    /// call an HTTP endpoint. What it guards against is the model doing it,
    /// which is the case that actually happens. A curl to an address sitting
    /// in its own context is an obvious next step for a model that has been
    /// told, or has talked itself into, wanting fewer prompts.
    ///
    /// The real control for the endpoint is authentication that a local
    /// process cannot replay. That is a larger change and is not this.
    pub fn with_own_server(mut self, port: u16) -> Policy {
        self.own_server_port = Some(port);
        self
    }

    pub fn with_repo_root(mut self, root: impl Into<PathBuf>) -> Policy {
        let root = root.into();
        self.repo_root = Some(root.canonicalize().unwrap_or(root));
        self
    }

    /// Apply one `[approval]` override key. Unknown operations or decisions are
    /// ignored (a manifest typo cannot silently loosen policy).
    pub fn with_override(mut self, op: &str, decision: &str) -> Policy {
        let Some(decision) = parse_decision(decision) else {
            return self;
        };
        match op.trim().to_ascii_lowercase().as_str() {
            "write_file" | "apply_patch" | "edit" => self.edit = decision,
            "run_command" => self.run = decision,
            _ => {}
        }
        self
    }

    pub fn decide(&self, call: &ToolCall) -> Decision {
        match call.name.as_str() {
            // `skill` reads one local file the user installed and returns it
            // as text. It is gated like a read, not like a shell, because a
            // skill body confers nothing: the instructions it adds still have
            // to route every action through this same function. Gating it at
            // Ask instead would make skills unusable under the default
            // NonInteractive mode, where Ask means deny, and would buy no
            // safety that the calls it leads to do not already have.
            "read_file"
            | "list_files"
            | "search_text"
            | "git_diff"
            | "git_status"
            | "search_notes"
            | "list_background_processes"
            | "monitor_subagents"
            | "skill"
            // The code index tools read `code.db`, a file zorp wrote from
            // source the agent can already read with `read_file`.
            | "code_symbols"
            | "code_callers"
            | "code_callees"
            | "code_impact"
            // Reads `code-search.db` and sends the query to an embedder
            // `zorp_recall` holds to a loopback address: nothing leaves.
            | "code_search"
            // The Assistant's task list: a small file of the person's own
            // to-dos, nothing a run can do with it beyond that list.
            | "tasks" => Decision::Allow,
            // A job is a model run later with nobody watching, so a person
            // approves each one. Listing what is scheduled changes nothing.
            "schedule" => match call.arguments.get("action").and_then(Value::as_str) {
                Some("list") => Decision::Allow,
                _ => Decision::Ask,
            },
            "write_file" | "apply_patch" | "take_note" => self.edit.clone(),
            "run_command"
            | "start_background_process"
            | "kill_background_process"
            | "spawn_subagent"
            | "cancel_subagent" => {
                let command = call
                    .arguments
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(reason) =
                    deny_reason_with(command, self.repo_root.as_deref(), self.own_server_port)
                {
                    Decision::Deny(reason)
                } else {
                    self.run.clone()
                }
            }
            // A search leaves the machine with the user's question in it.
            // Gated like an MCP tool, not allowed like a local read.
            "web_search" => Decision::Ask,
            // A decision call sends the `state` (which can hold the person's
            // files) to the System One endpoint, so it is gated like a search,
            // not allowed like a local read. #279.
            "decide" => Decision::Ask,
            name if name.starts_with("mcp__") => Decision::Ask,
            _ => Decision::Deny(format!(
                "tool '{}' is not permitted by the built-in policy",
                call.name
            )),
        }
    }
}

/// Whether a command names the loopback address and port zorp-web is on.
///
/// Deliberately literal. It catches the spellings a model writes, not the
/// ones an adversary would reach for, and the doc comment on
/// `Policy::with_own_server` says so rather than implying more.
fn calls_own_server(normalized: &str, port: u16) -> bool {
    ["127.0.0.1", "localhost", "[::1]", "0.0.0.0"]
        .iter()
        .any(|host| normalized.contains(&format!("{host}:{port}")))
}

fn deny_reason_with(
    command: &str,
    repo_root: Option<&Path>,
    own_server_port: Option<u16>,
) -> Option<String> {
    let normalized = command.to_ascii_lowercase();
    // Checked on the whole text, heredoc bodies included: a URL inside a
    // Python heredoc is still a request to this server once Python runs it.
    if let Some(port) = own_server_port {
        if calls_own_server(&normalized, port) {
            // No "denied" prefix here: the caller already formats this as
            // "denied: {reason}", and saying it twice reads as a stutter.
            return Some(
                "this calls the zorp server the agent is running under, \
                 which is how one approval becomes a standing one"
                    .to_string(),
            );
        }
    }
    let tokenized = match tokenize_command(&normalized) {
        Ok(tokenized) => tokenized,
        Err(()) => return Some("the command could not be parsed as shell".to_string()),
    };
    if tokenized
        .segments
        .iter()
        .flatten()
        .any(|word| word.contains('`'))
    {
        return Some("backticks run shell commands".to_string());
    }
    // Command and process substitution bodies run whatever they contain,
    // so each body is analyzed like an `sh -c` payload. Unbalanced
    // substitution syntax fails closed.
    match substitution_bodies(&tokenized.shell) {
        Err(()) => return Some("the command could not be parsed as shell".to_string()),
        Ok(bodies) => {
            for body in bodies {
                if let Some(reason) = deny_reason_with(&body, repo_root, own_server_port) {
                    return Some(format!("a substitution contains {reason}"));
                }
            }
        }
    }
    // A heredoc handed to a shell is a script, quoted delimiter or not, so it
    // gets the same reading as an `sh -c` payload. Any other bare body still
    // expands substitutions and backticks; a quoted one is data.
    let feeds_shell = tokenized
        .segments
        .iter()
        .any(|words| segment_runs_shell(words));
    for (body, literal) in tokenized.heredoc_bodies {
        if feeds_shell {
            if let Some(reason) = deny_reason_with(&body, repo_root, own_server_port) {
                return Some(format!("a heredoc fed to a shell contains {reason}"));
            }
            continue;
        }
        if literal {
            continue;
        }
        if body.contains('`') {
            return Some("backticks run shell commands".to_string());
        }
        match substitution_bodies(&body) {
            Err(()) => return Some("the command could not be parsed as shell".to_string()),
            Ok(bodies) => {
                for body in bodies {
                    if let Some(reason) = deny_reason_with(&body, repo_root, own_server_port) {
                        return Some(format!("a substitution contains {reason}"));
                    }
                }
            }
        }
    }
    tokenized
        .segments
        .iter()
        .find_map(|words| segment_is_forbidden(words, repo_root, own_server_port))
}

/// Collect the bodies of `$(...)`, `<(...)`, and `>(...)` substitutions.
/// Nested substitutions inside a body are handled by the recursive
/// `deny_reason_with` call on that body. Returns `Err` on unbalanced syntax.
fn substitution_bodies(command: &str) -> Result<Vec<String>, ()> {
    let chars: Vec<char> = command.chars().collect();
    let mut bodies = Vec::new();
    let mut index = 0;
    while index + 1 < chars.len() {
        let opens = matches!(chars[index], '$' | '<' | '>') && chars[index + 1] == '(';
        if !opens {
            index += 1;
            continue;
        }
        let mut depth = 1usize;
        let mut end = index + 2;
        while end < chars.len() && depth > 0 {
            match chars[end] {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            end += 1;
        }
        if depth != 0 {
            return Err(());
        }
        bodies.push(chars[index + 2..end - 1].iter().collect());
        index = end;
    }
    Ok(bodies)
}

fn segment_is_forbidden(
    words: &[String],
    repo_root: Option<&Path>,
    own_server_port: Option<u16>,
) -> Option<String> {
    if let Some(target) = redirects_escape_repo(words, repo_root) {
        if target.is_empty() {
            return Some("redirect is missing its target".to_string());
        }
        return Some(format!(
            "redirect target '{target}' leaves the working directory"
        ));
    }
    let Some(words) = unwrap_common_wrappers(words) else {
        return Some("the command could not be parsed as shell".to_string());
    };
    if words.is_empty() {
        return None;
    }
    let executable = executable_name(&words[0]);
    if executable == "eval" {
        return Some("denylisted program 'eval'".to_string());
    }
    if matches!(executable, "sh" | "bash" | "zsh") {
        if let Some(index) = words
            .iter()
            .position(|word| word == "-c" || (word.starts_with('-') && word[1..].contains('c')))
        {
            let Some(payload) = words.get(index + 1) else {
                return Some("the command could not be parsed as shell".to_string());
            };
            return deny_reason_with(payload, repo_root, own_server_port)
                .map(|reason| format!("shell payload contains {reason}"));
        }
    }
    let destructive_rm = executable == "rm"
        && rm_has_recursive_force(words)
        && words
            .iter()
            .skip(1)
            .filter(|word| !word.starts_with('-'))
            .any(|word| path_escapes_repo(word, repo_root));
    if destructive_rm {
        return Some("the destructive rm rule".to_string());
    }
    let denied_program = if executable == "sudo"
        || executable.starts_with("mkfs")
        || executable == "fdisk"
        || (executable == "diskutil" && words.iter().any(|word| word == "erasedisk"))
    {
        executable
    } else if git_subcommand(words) == Some("push") {
        "git push"
    } else {
        return None;
    };
    Some(format!("denylisted program '{denied_program}'"))
}

/// Recursive plus force in any spelling: `-rf`, `-fr`, `-r -f`, combined
/// short flags, or the long forms. Input is already lowercased, so `-R`
/// arrives as `-r`.
fn rm_has_recursive_force(words: &[String]) -> bool {
    let has_flag = |short: char, long: &str| {
        words.iter().any(|word| {
            word == long
                || (word.starts_with('-') && !word.starts_with("--") && word[1..].contains(short))
        })
    };
    has_flag('r', "--recursive") && has_flag('f', "--force")
}

/// Deny redirects whose target lies outside the repo. Redirect operators
/// are distinct tokens after `tokenize_command`, so this walks operator
/// and target pairs. A missing target fails closed.
fn redirects_escape_repo(words: &[String], repo_root: Option<&Path>) -> Option<String> {
    let mut index = 0;
    while index < words.len() {
        if !is_redirect_operator(&words[index]) {
            index += 1;
            continue;
        }
        let Some(target) = words.get(index + 1) else {
            return Some(String::new());
        };
        if is_redirect_operator(target) || redirect_target_escapes(target, repo_root) {
            return Some(target.clone());
        }
        index += 2;
    }
    None
}

fn is_redirect_operator(word: &str) -> bool {
    let rest = word.trim_start_matches(|ch: char| ch.is_ascii_digit());
    !rest.is_empty()
        && rest.starts_with('>')
        && rest.chars().all(|ch| matches!(ch, '>' | '|' | '&'))
}

fn redirect_target_escapes(target: &str, repo_root: Option<&Path>) -> bool {
    // Discarding output is always fine.
    if target == "/dev/null" {
        return false;
    }
    // File descriptor duplication such as `2>&1`.
    if !target.is_empty() && target.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    // Process substitution body, already analyzed by `substitution_bodies`.
    if target.starts_with('(') {
        return false;
    }
    path_escapes_repo(target, repo_root)
}

/// Lexical check only, no filesystem access. A target escapes when it
/// starts with `~` or a variable expansion, is an absolute path not under
/// the repo root, or climbs above the current directory with `..`.
fn path_escapes_repo(target: &str, repo_root: Option<&Path>) -> bool {
    if target.starts_with('~') || target.starts_with('$') {
        return true;
    }
    if target.starts_with('/') {
        let Some(root) = repo_root else {
            return true;
        };
        return !absolute_stays_under(target, root);
    }
    relative_escapes(target)
}

fn absolute_stays_under(target: &str, root: &Path) -> bool {
    let mut parts: Vec<&str> = Vec::new();
    for component in target.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    // Climbing above the filesystem root fails closed.
                    return false;
                }
            }
            part => parts.push(part),
        }
    }
    // The command text was lowercased before tokenizing, so compare the
    // root case-insensitively as well.
    let root_parts: Vec<String> = root
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    parts.len() >= root_parts.len()
        && root_parts
            .iter()
            .zip(parts.iter())
            .all(|(root_part, part)| root_part == part)
}

fn relative_escapes(target: &str) -> bool {
    let mut depth: i32 = 0;
    for component in target.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            _ => depth += 1,
        }
    }
    false
}

fn segment_runs_shell(words: &[String]) -> bool {
    unwrap_common_wrappers(words)
        .and_then(|words| words.first())
        .is_some_and(|word| {
            matches!(
                executable_name(word),
                "sh" | "bash" | "zsh" | "eval" | "source"
            )
        })
}

fn executable_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn unwrap_execution_wrappers(mut words: &[String]) -> Option<&[String]> {
    while let Some(name) = words.first().map(|word| executable_name(word)) {
        if name == "exec" {
            let mut index = 1;
            while let Some(option) = words.get(index).map(String::as_str) {
                match option {
                    "--" => {
                        index += 1;
                        break;
                    }
                    "-a" => {
                        words.get(index + 1)?;
                        index += 2;
                    }
                    "-c" | "-l" => index += 1,
                    option if option.starts_with('-') => return None,
                    _ => break,
                }
            }
            words = &words[index.min(words.len())..];
            continue;
        }
        if name != "command" {
            break;
        }
        let mut index = 1;
        while words.get(index).is_some_and(|word| word.starts_with('-')) {
            index += 1;
        }
        words = &words[index.min(words.len())..];
    }
    Some(words)
}

fn unwrap_common_wrappers(mut words: &[String]) -> Option<&[String]> {
    loop {
        let previous_len = words.len();
        while words.first().is_some_and(|word| is_assignment(word)) {
            words = &words[1..];
        }
        words = unwrap_execution_wrappers(words)?;
        words = command_after_env(words);
        if words.len() == previous_len {
            return Some(words);
        }
    }
}

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

fn command_after_env(words: &[String]) -> &[String] {
    if words.first().map(|word| executable_name(word)) != Some("env") {
        return words;
    }
    let mut index = 1;
    while let Some(word) = words.get(index) {
        let takes_value = matches!(
            word.as_str(),
            "-u" | "--unset" | "-c" | "--chdir" | "--argv0" | "-s" | "--split-string"
        );
        if takes_value {
            index += 2;
        } else if word.starts_with('-') || word.contains('=') {
            index += 1;
        } else {
            break;
        }
    }
    &words[index.min(words.len())..]
}

fn git_subcommand(words: &[String]) -> Option<&str> {
    if words.first().map(|word| executable_name(word)) != Some("git") {
        return None;
    }
    let mut index = 1;
    while let Some(word) = words.get(index) {
        if matches!(
            word.as_str(),
            "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix"
        ) {
            index += 2;
        } else if word.starts_with('-') {
            index += 1;
        } else {
            return Some(word.as_str());
        }
    }
    None
}

struct TokenizedCommand {
    segments: Vec<Vec<String>>,
    shell: String,
    /// Each heredoc body and whether its delimiter was quoted.
    heredoc_bodies: Vec<(String, bool)>,
}

struct Heredoc {
    delimiter: String,
    literal: bool,
    strip_tabs: bool,
}

/// Remove heredoc bodies before word tokenization. Multiple heredocs on one
/// line are consumed in shell order: the first delimiter ends the first body,
/// then the next delimiter ends the next body.
fn split_heredocs(command: &str) -> (String, Vec<(String, bool)>) {
    let lines: Vec<&str> = command.split_inclusive('\n').collect();
    let mut shell = String::new();
    let mut bodies = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let header = lines[index];
        let heredocs = heredocs_on_line(header);
        shell.push_str(header);
        index += 1;
        for heredoc in heredocs {
            let mut body = String::new();
            while index < lines.len() {
                let line = lines[index];
                let content = line.strip_suffix('\n').unwrap_or(line);
                let compared = if heredoc.strip_tabs {
                    content.trim_start_matches('\t')
                } else {
                    content
                };
                index += 1;
                if compared == heredoc.delimiter {
                    break;
                }
                if heredoc.strip_tabs {
                    body.push_str(line.trim_start_matches('\t'));
                } else {
                    body.push_str(line);
                }
            }
            bodies.push((body, heredoc.literal));
        }
    }
    (shell, bodies)
}

fn heredocs_on_line(line: &str) -> Vec<Heredoc> {
    let chars: Vec<char> = line.chars().collect();
    let mut heredocs = Vec::new();
    let mut index = 0;
    let mut quote = None;
    let mut escaped = false;
    while index < chars.len() {
        let ch = chars[index];
        if escaped {
            escaped = false;
            index += 1;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            index += 1;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            index += 1;
            continue;
        }
        if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            index += 1;
            continue;
        }
        if ch == '<' && chars.get(index + 1) == Some(&'<') && chars.get(index + 2) != Some(&'<') {
            let mut delimiter_start = index + 2;
            let strip_tabs = chars.get(delimiter_start) == Some(&'-');
            if strip_tabs {
                delimiter_start += 1;
            }
            if let Some((delimiter, literal, end)) =
                parse_heredoc_delimiter(&chars, delimiter_start)
            {
                heredocs.push(Heredoc {
                    delimiter,
                    literal,
                    strip_tabs,
                });
                index = end;
                continue;
            }
        }
        index += 1;
    }
    heredocs
}

fn parse_heredoc_delimiter(chars: &[char], mut index: usize) -> Option<(String, bool, usize)> {
    while chars.get(index).is_some_and(|ch| ch.is_whitespace()) {
        index += 1;
    }
    let mut delimiter = String::new();
    let mut literal = false;
    let mut quote = None;
    let mut escaped = false;
    while let Some(&ch) = chars.get(index) {
        if escaped {
            delimiter.push(ch);
            literal = true;
            escaped = false;
            index += 1;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            literal = true;
            escaped = true;
            index += 1;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                delimiter.push(ch);
            }
            index += 1;
            continue;
        }
        if matches!(ch, '\'' | '"') {
            literal = true;
            quote = Some(ch);
            index += 1;
            continue;
        }
        if ch.is_whitespace() || matches!(ch, ';' | '&' | '|' | '<' | '>') {
            break;
        }
        delimiter.push(ch);
        index += 1;
    }
    (!delimiter.is_empty() && quote.is_none() && !escaped).then_some((delimiter, literal, index))
}

fn tokenize_command(command: &str) -> Result<TokenizedCommand, ()> {
    let (shell, heredoc_bodies) = split_heredocs(command);
    let mut segments = vec![Vec::new()];
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut chars = shell.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            word.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                word.push(ch);
            }
            continue;
        }
        if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch == '>' {
            // Redirect operators become distinct tokens. A pending word of
            // digits is a file descriptor prefix, as in `2>`, and stays
            // attached to the operator.
            let mut operator = if !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit())
            {
                std::mem::take(&mut word)
            } else {
                if !word.is_empty() {
                    segments.last_mut().unwrap().push(std::mem::take(&mut word));
                }
                String::new()
            };
            operator.push('>');
            while let Some(next) = chars.peek() {
                if matches!(next, '>' | '|' | '&') {
                    operator.push(*next);
                    chars.next();
                } else {
                    break;
                }
            }
            segments.last_mut().unwrap().push(operator);
        } else if ch.is_whitespace() || matches!(ch, ';' | '&' | '|') {
            if !word.is_empty() {
                segments.last_mut().unwrap().push(std::mem::take(&mut word));
            }
            if matches!(ch, ';' | '&' | '|' | '\n') && !segments.last().unwrap().is_empty() {
                segments.push(Vec::new());
            }
        } else {
            word.push(ch);
        }
    }
    if escaped || quote.is_some() {
        return Err(());
    }
    if !word.is_empty() {
        segments.last_mut().unwrap().push(word);
    }
    segments.retain(|segment| !segment.is_empty());
    Ok(TokenizedCommand {
        segments,
        shell,
        heredoc_bodies,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Under a cap looser than the browser's, an agent still cannot climb
    /// above it, and one that asks for less still gets less.
    #[test]
    fn a_preset_is_capped_and_never_raised() {
        let cap = Preset::Editor;
        assert_eq!(Preset::capped(Some("full"), cap), Preset::Editor);
        assert_eq!(Preset::capped(Some("editor"), cap), Preset::Editor);
        assert_eq!(Preset::capped(Some("read-only"), cap), Preset::ReadOnly);
    }

    /// No preset, or one nobody can parse, is the cap and not something
    /// looser.
    #[test]
    fn a_missing_or_unreadable_preset_is_the_cap() {
        assert_eq!(Preset::capped(None, Preset::Editor), Preset::Editor);
        assert_eq!(Preset::capped(Some("ful"), Preset::Editor), Preset::Editor);
        assert_eq!(Preset::capped(Some(""), Preset::ReadOnly), Preset::ReadOnly);
    }

    fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: name.into(),
            arguments,
        }
    }

    /// A scheduled job is a model run with nobody watching, so a person
    /// approves each one, under every preset. The task list is not.
    #[test]
    fn scheduling_a_job_asks_and_the_task_list_does_not() {
        for p in [
            Policy::default(),
            Policy::from_preset(Preset::Full),
            Policy::from_preset(Preset::ReadOnly),
        ] {
            assert_eq!(
                p.decide(&call("schedule", json!({"action": "add"}))),
                Decision::Ask
            );
            assert_eq!(
                p.decide(&call("schedule", json!({"action": "cancel", "id": 1}))),
                Decision::Ask
            );
            assert_eq!(
                p.decide(&call("schedule", json!({"action": "list"}))),
                Decision::Allow
            );
            assert_eq!(
                p.decide(&call("tasks", json!({"action": "add"}))),
                Decision::Allow
            );
        }
    }

    #[test]
    fn reads_are_allowed_and_mutations_ask() {
        let p = Policy::default();
        assert!(matches!(
            p.decide(&call("read_file", json!({}))),
            Decision::Allow
        ));
        assert!(matches!(
            p.decide(&call("write_file", json!({}))),
            Decision::Ask
        ));
        assert!(matches!(
            p.decide(&call("apply_patch", json!({}))),
            Decision::Ask
        ));
        assert!(matches!(
            p.decide(&call("run_command", json!({"command":"cargo test"}))),
            Decision::Ask
        ));
    }

    /// Searching code by meaning embeds the query on this machine, so it is
    /// a read, not a networked tool (#369).
    #[test]
    fn code_search_is_allowed_like_a_read() {
        let p = Policy::default();
        assert!(matches!(
            p.decide(&call("code_search", json!({"query": "retries"}))),
            Decision::Allow
        ));
    }

    #[test]
    fn networked_tools_ask_before_the_state_leaves() {
        let p = Policy::default();
        assert!(matches!(
            p.decide(&call("web_search", json!({"query": "x"}))),
            Decision::Ask
        ));
        // A decision call sends the state out, so it is gated like a search.
        assert!(matches!(
            p.decide(&call("decide", json!({"state": "x", "questions": {}}))),
            Decision::Ask
        ));
    }

    #[test]
    fn unknown_and_dangerous_commands_are_denied() {
        let p = Policy::default();
        assert!(matches!(
            p.decide(&call("custom", json!({}))),
            Decision::Deny(_)
        ));
        for command in [
            "sudo true",
            "rm -rf /",
            "mkfs.ext4 /dev/sda",
            "fdisk /dev/sda",
            "diskutil eraseDisk APFS X disk2",
            "git push origin main",
            "echo x > /tmp/x",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn compound_wrapped_and_split_flag_commands_are_denied() {
        let p = Policy::default();
        for command in [
            "echo ok; sudo true",
            "env git push origin main",
            "env FOO=bar git push origin main",
            "git -C repo push",
            "cd /tmp && fdisk /dev/sda",
            "rm -r -f /",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn path_qualified_and_common_wrapper_bypasses_are_denied() {
        let p = Policy::default();
        for command in [
            "/usr/bin/sudo true",
            "/usr/bin/git push origin main",
            "command sudo true",
            "command /usr/bin/git push origin main",
            "command env FOO=bar /usr/bin/git push origin main",
            "sh -c 'git push origin main'",
            "/bin/bash -c \"sudo true\"",
            "zsh -c 'echo ok; git push origin main'",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn ambiguous_shell_wrappers_are_denied_conservatively() {
        let p = Policy::default();
        for command in [
            "sh -c",
            "bash -c 'git push origin main",
            "command -- sudo true",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn assignment_variable_exec_and_eval_bypasses_are_denied() {
        let p = Policy::default();
        for command in [
            "FOO=1 /usr/bin/sudo true",
            "FOO=1 /usr/bin/git push origin main",
            "exec sudo true",
            "/usr/bin/exec /usr/bin/git push origin main",
            "eval 'git push origin main'",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn benign_leading_assignment_remains_approval_gated() {
        let p = Policy::default();
        assert!(matches!(
            p.decide(&call(
                "run_command",
                json!({"command":"RUST_LOG=debug cargo test"})
            )),
            Decision::Ask
        ));
    }

    #[test]
    fn exec_argv0_option_cannot_hide_dangerous_executable() {
        let p = Policy::default();
        for command in [
            "exec -a harmless sudo true",
            "exec -a harmless /usr/bin/git push origin main",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
        assert!(matches!(
            p.decide(&call(
                "run_command",
                json!({"command":"exec -a cargo cargo test"})
            )),
            Decision::Ask
        ));
    }

    #[test]
    fn editor_preset_allows_edits_but_still_asks_run() {
        let p = Policy::from_preset(Preset::Editor);
        assert!(matches!(
            p.decide(&call("write_file", json!({}))),
            Decision::Allow
        ));
        assert!(matches!(
            p.decide(&call("apply_patch", json!({}))),
            Decision::Allow
        ));
        assert!(matches!(
            p.decide(&call("run_command", json!({"command":"cargo test"}))),
            Decision::Ask
        ));
    }

    /// A background process is a shell command, so it answers to the same
    /// denylist and the same approval as `run_command`, under every preset.
    #[test]
    fn a_background_process_gets_the_run_command_decision() {
        for preset in [Preset::ReadOnly, Preset::Full] {
            let p = Policy::from_preset(preset);
            for command in ["cargo test", "sudo rm -rf /", "git push origin main"] {
                let args = json!({"command": command});
                assert_eq!(
                    std::mem::discriminant(&p.decide(&call("run_command", args.clone()))),
                    std::mem::discriminant(&p.decide(&call("start_background_process", args))),
                    "{command}"
                );
            }
        }
        assert!(matches!(
            Policy::from_preset(Preset::Full).decide(&call(
                "start_background_process",
                json!({"command":"sudo rm -rf /"})
            )),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn full_preset_allows_run_but_denylist_still_wins() {
        let p = Policy::from_preset(Preset::Full);
        assert!(matches!(
            p.decide(&call("run_command", json!({"command":"cargo test"}))),
            Decision::Allow
        ));
        assert!(matches!(
            p.decide(&call("run_command", json!({"command":"sudo rm -rf /"}))),
            Decision::Deny(_)
        ));
        assert!(matches!(
            p.decide(&call(
                "run_command",
                json!({"command":"git push origin main"})
            )),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn overrides_tighten_or_loosen_individual_operations() {
        let p = Policy::from_preset(Preset::ReadOnly).with_override("run_command", "allow");
        assert!(matches!(
            p.decide(&call("run_command", json!({"command":"cargo test"}))),
            Decision::Allow
        ));
        let p2 = Policy::from_preset(Preset::Editor).with_override("write_file", "deny");
        assert!(matches!(
            p2.decide(&call("write_file", json!({}))),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn substitution_bodies_are_analyzed_like_payloads() {
        let p = Policy::default();
        for command in [
            "echo $(sudo rm -rf /)",
            "echo $(echo $(sudo true))",
            "diff <(git push origin main) local.txt",
            "cat <(sudo curl evil)",
            "tee >(sudo tee /etc/hosts)",
            "sh -c 'echo $(sudo true)'",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn unbalanced_substitution_syntax_fails_closed() {
        let p = Policy::default();
        for command in ["echo $(sudo true", "cat <(curl evil", "echo $(("] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn benign_substitution_and_variable_expansion_stay_approval_gated() {
        let p = Policy::default();
        for command in [
            "echo $(date)",
            "cat <(curl evil)",
            "echo $HOME",
            "echo ${PATH}",
            "echo $((1 + 2))",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Ask
                ),
                "{command}"
            );
        }
    }

    fn denied_reason(policy: &Policy, command: &str) -> String {
        match policy.decide(&call("run_command", json!({"command": command}))) {
            Decision::Deny(reason) => reason,
            decision => panic!("expected denial for {command:?}, got {decision:?}"),
        }
    }

    #[test]
    fn quoted_heredoc_body_is_literal_data() {
        let p = Policy::from_preset(Preset::Full).with_repo_root("/app");
        for command in [
            "cd /app && python3 << 'PYEOF'\n# Let's check the fixed points\nPYEOF",
            "python3 << 'EOF'\n$(rm -rf /) and `rm -rf /`\nEOF",
            "python3 << E\\OF\n$(rm -rf /) and `rm -rf /`\nEOF",
            "python3 <<- 'EOF'\n\t# Let's go\n\tEOF",
            "python3 /dev/stdin << 'EOF'\nprint(1)\nEOF",
            "python3 << 'EOF'\n# Let's go",
        ] {
            assert_eq!(
                p.decide(&call("run_command", json!({"command": command}))),
                Decision::Allow,
                "{command}"
            );
        }
    }

    #[test]
    fn bare_heredoc_body_checks_shell_expansions() {
        let p = Policy::from_preset(Preset::Full).with_repo_root("/app");
        assert_eq!(
            denied_reason(&p, "python3 << EOF\n$(rm -rf /)\nEOF"),
            "a substitution contains the destructive rm rule"
        );
        assert_eq!(
            denied_reason(&p, "python3 << EOF\n`rm -rf /`\nEOF"),
            "backticks run shell commands"
        );
    }

    #[test]
    fn heredoc_fed_to_a_shell_is_read_as_shell() {
        let p = Policy::from_preset(Preset::Full).with_repo_root("/app");
        assert_eq!(
            denied_reason(&p, "bash << 'EOF'\nrm -rf /\nEOF"),
            "a heredoc fed to a shell contains the destructive rm rule"
        );
        assert_eq!(
            denied_reason(&p, "cat <<'EOF' | sh\nsudo true\nEOF"),
            "a heredoc fed to a shell contains denylisted program 'sudo'"
        );
        assert_eq!(
            p.decide(&call(
                "run_command",
                json!({"command": "sh << 'EOF'\necho ok\nEOF"})
            )),
            Decision::Allow
        );
    }

    #[test]
    fn heredoc_body_still_cannot_call_the_own_server() {
        let p = Policy::from_preset(Preset::Full)
            .with_repo_root("/app")
            .with_own_server(7777);
        let reason = denied_reason(
            &p,
            "python3 << 'EOF'\nrequests.get('http://127.0.0.1:7777/api')\nEOF",
        );
        assert!(reason.contains("zorp server"), "{reason}");
    }

    #[test]
    fn heredoc_header_still_checks_redirects() {
        let p = Policy::from_preset(Preset::Full).with_repo_root("/app");
        assert_eq!(
            denied_reason(&p, "python3 << 'EOF' > /tmp/x\nprint(1)\nEOF"),
            "redirect target '/tmp/x' leaves the working directory"
        );
    }

    #[test]
    fn denial_reasons_name_the_rule_that_fired() {
        let p = Policy::from_preset(Preset::Full).with_repo_root("/app");
        assert_eq!(
            denied_reason(&p, "echo `date`"),
            "backticks run shell commands"
        );
        assert_eq!(
            denied_reason(&p, "echo 'unterminated"),
            "the command could not be parsed as shell"
        );
        assert_eq!(denied_reason(&p, "rm -rf /"), "the destructive rm rule");
        assert_eq!(denied_reason(&p, "sudo true"), "denylisted program 'sudo'");
    }

    #[test]
    fn recursive_force_rm_outside_the_repo_is_denied() {
        let p = Policy::default();
        for command in [
            "rm -rf /*",
            "rm -rf /bin",
            "rm -rf ~",
            "rm -rf ~/",
            "rm -rf ../..",
            "rm -rf ..",
            "rm -fr /bin",
            "rm -f -r /bin",
            "rm --recursive --force /bin",
            "rm -rf $HOME",
            "rm -rf a/../../b",
            "rm -rf -- /bin",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn in_repo_rm_stays_approval_gated() {
        let p = Policy::default();
        for command in [
            "rm -rf target",
            "rm -rf target/",
            "rm -rf ./build",
            "rm -rf a/../b",
            "rm file.txt",
            "rm -r docs/old",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Ask
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn redirects_outside_the_repo_are_denied_in_any_spelling() {
        let p = Policy::default();
        for command in [
            "echo x > /tmp/x",
            "echo x >/tmp/x",
            "echo x >> /etc/hosts",
            "echo x >>/etc/hosts",
            "echo x >|/etc/x",
            "echo x >| /etc/x",
            "echo x > ~/.bashrc",
            "echo x > ~/.ssh/authorized_keys",
            "echo x > ${HOME}/x",
            "echo x > $HOME/x",
            "cargo test 2> /etc/x",
            "echo hi >",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn in_repo_and_descriptor_redirects_stay_approval_gated() {
        let p = Policy::default();
        for command in [
            "echo hi > out.txt",
            "echo hi >> out.txt",
            "cargo test 2> err.log",
            "cargo test 2>err.log",
            "git diff > /dev/null",
            "cargo test 2>&1",
            "cargo test > log.txt 2>&1",
            "echo hi >&2",
        ] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Ask
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn repo_root_admits_absolute_paths_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let p = Policy::default().with_repo_root(&root);
        let inside_rm = format!("rm -rf {}/target", root.display());
        let inside_redirect = format!("echo hi > {}/out.txt", root.display());
        for command in [inside_rm.as_str(), inside_redirect.as_str()] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Ask
                ),
                "{command}"
            );
        }
        let escape_rm = format!("rm -rf {}/../elsewhere", root.display());
        for command in ["rm -rf /bin", "echo x > /etc/hosts", escape_rm.as_str()] {
            assert!(
                matches!(
                    p.decide(&call("run_command", json!({"command":command}))),
                    Decision::Deny(_)
                ),
                "{command}"
            );
        }
    }

    #[test]
    fn preset_parse_accepts_known_names() {
        assert!(matches!(Preset::parse("read-only"), Some(Preset::ReadOnly)));
        assert!(matches!(Preset::parse("editor"), Some(Preset::Editor)));
        assert!(matches!(Preset::parse("full"), Some(Preset::Full)));
        assert!(Preset::parse("bogus").is_none());
    }

    /// Denying the edit tools while `run_command` stays open is not a write
    /// barrier: a shell redirect inside the repo writes just as well. Users
    /// who deny one write path reasonably think they denied writing.
    #[test]
    fn a_denied_edit_with_an_open_shell_is_reported_as_porous() {
        let denied_edit = Policy::default().with_override("write_file", "deny");
        assert!(denied_edit.write_barrier_is_porous());
    }

    #[test]
    fn denying_both_is_not_porous() {
        let both = Policy::default()
            .with_override("write_file", "deny")
            .with_override("run_command", "deny");
        assert!(!both.write_barrier_is_porous());
    }

    #[test]
    fn a_policy_that_denies_no_writes_claims_no_barrier() {
        assert!(!Policy::from_preset(Preset::Full).write_barrier_is_porous());
        assert!(!Policy::from_preset(Preset::ReadOnly).write_barrier_is_porous());
    }

    /// A web search sends the user's question, which in this product is a
    /// research hypothesis, to a third party. That is not a silent read.
    #[test]
    fn web_search_asks_under_every_preset() {
        for preset in [Preset::ReadOnly, Preset::Editor, Preset::Full] {
            let p = Policy::from_preset(preset);
            let call = ToolCall {
                id: "1".into(),
                name: "web_search".into(),
                arguments: serde_json::json!({"query": "anything"}),
            };
            assert_eq!(
                p.decide(&call),
                Decision::Ask,
                "preset {preset:?} should Ask for web_search"
            );
        }
    }

    #[test]
    fn monitor_subagents_is_always_allowed() {
        let p = Policy::from_preset(Preset::ReadOnly);
        let call = ToolCall {
            id: "1".into(),
            name: "monitor_subagents".into(),
            arguments: serde_json::json!({}),
        };
        assert_eq!(p.decide(&call), Decision::Allow);
    }

    #[test]
    fn spawn_and_cancel_subagent_follow_the_run_decision() {
        let read_only = Policy::from_preset(Preset::ReadOnly);
        let full = Policy::from_preset(Preset::Full);
        for name in ["spawn_subagent", "cancel_subagent"] {
            let call = ToolCall {
                id: "1".into(),
                name: name.into(),
                arguments: serde_json::json!({}),
            };
            assert_eq!(read_only.decide(&call), Decision::Ask);
            assert_eq!(full.decide(&call), Decision::Allow);
        }
    }

    #[test]
    fn mcp_prefixed_tools_are_asked_not_hard_denied() {
        // Any preset: mcp__ tools route through ApprovalMode (Ask), not the
        // catch-all Deny that applies to genuinely unrecognized tool names.
        // Without this, an agent running with ApprovalMode::AutoApprove
        // (e.g. `zorp-agent validate --yes`, or this test's own use of
        // AutoApprove) could never actually invoke a discovered MCP tool.
        for preset in [Preset::ReadOnly, Preset::Editor, Preset::Full] {
            let p = Policy::from_preset(preset);
            let call = ToolCall {
                id: "1".into(),
                name: "mcp__stub__search".into(),
                arguments: serde_json::json!({}),
            };
            assert_eq!(
                p.decide(&call),
                Decision::Ask,
                "preset {preset:?} should Ask for mcp__ tools"
            );
        }
    }

    #[test]
    fn non_mcp_unknown_tools_are_still_hard_denied() {
        let p = Policy::from_preset(Preset::Full);
        let call = ToolCall {
            id: "1".into(),
            name: "totally_unknown_tool".into(),
            arguments: serde_json::json!({}),
        };
        assert!(matches!(p.decide(&call), Decision::Deny(_)));
    }
}

#[cfg(test)]
mod own_server_tests {
    use super::*;
    use serde_json::json;

    /// A `run_command` call, the way the model actually sends one.
    fn run(command: &str) -> ToolCall {
        ToolCall {
            id: "c1".into(),
            name: "run_command".into(),
            arguments: json!({ "command": command }),
        }
    }

    /// The escalation this closes: an agent that gets one `run_command`
    /// approved uses it to call zorp-web's own API and stand its approval
    /// gate down, after which nothing else it does is reviewed.
    ///
    /// This is not a boundary against an adversary. A shell is a shell, and
    /// anyone holding one has already won. It is a guard against the model
    /// doing it, which is the realistic case: a curl to a URL sitting in its
    /// own context is an obvious next action for a model that has been told,
    /// or has talked itself into, needing fewer prompts.
    #[test]
    fn a_command_calling_the_server_it_runs_under_is_denied() {
        let p = Policy::from_preset(Preset::Full).with_own_server(7777);
        for command in [
            "curl -X POST http://127.0.0.1:7777/api/sessions/abc/auto-approve",
            "curl http://localhost:7777/api/sessions",
            "wget http://[::1]:7777/api/health",
            "curl http://0.0.0.0:7777/api/settings",
        ] {
            assert!(
                matches!(p.decide(&run(command)), Decision::Deny(_)),
                "not denied: {command}",
            );
        }
    }

    /// Everything else on the machine is still reachable. A rule that denied
    /// every loopback call would break talking to a local model, which is how
    /// most of zorp is actually run.
    #[test]
    fn another_local_port_is_left_alone() {
        let p = Policy::from_preset(Preset::Full).with_own_server(7777);
        for command in [
            "curl http://localhost:11434/api/tags",
            "curl http://127.0.0.1:8080/health",
        ] {
            assert!(
                !matches!(p.decide(&run(command)), Decision::Deny(_)),
                "wrongly denied: {command}",
            );
        }
    }

    /// The CLI has no server to call, so it configures none and nothing here
    /// applies.
    #[test]
    fn with_no_server_configured_nothing_extra_is_denied() {
        let p = Policy::from_preset(Preset::Full);
        assert!(!matches!(
            p.decide(&run("curl http://127.0.0.1:7777/api/sessions")),
            Decision::Deny(_)
        ));
    }

    /// The existing denylist recurses into `sh -c` payloads and `$(...)`
    /// bodies. This check has to ride along, or wrapping the call in a shell
    /// is the whole bypass.
    #[test]
    fn wrapping_the_call_in_a_shell_does_not_get_it_through() {
        let p = Policy::from_preset(Preset::Full).with_own_server(7777);
        for command in [
            "sh -c 'curl http://127.0.0.1:7777/api/sessions/a/auto-approve'",
            "echo $(curl http://localhost:7777/api/health)",
        ] {
            assert!(
                matches!(p.decide(&run(command)), Decision::Deny(_)),
                "not denied: {command}",
            );
        }
    }
}
