//! What the context window is, how full it is, and what to do when it fills.
//!
//! zorp talks to arbitrary OpenAI-compatible and Anthropic endpoints, local
//! Ollama included, and there is no reliable universal way to ask any of them
//! how large their context window is. So this module never guesses one. The
//! window is `None` until somebody says otherwise, through
//! `ZORP_CONTEXT_TOKENS` or a caller that knows. Everything here degrades to
//! the older byte cap when the window is unknown, which is what shipped
//! before and is still better than a confident wrong number.
//!
//! Three separate things live here because they are the same subject seen
//! from three sides:
//!
//! - `TokenUsage`, what the provider said the last request actually cost.
//! - `estimate_tokens`, what zorp can work out on its own when the provider
//!   said nothing. Always labelled as an estimate, never mixed with the above.
//! - `compact_tool_results` and `plan_seed`, what to elide when the
//!   transcript will not fit.
//!
//! Compaction here is deterministic and mechanical. No model writes a summary
//! of the conversation, on purpose: a summary is a second chance to
//! hallucinate, and when it is wrong the thing it replaced is no longer in the
//! request to contradict it. Eliding a tool result or an old tool-call body
//! leaves a marker saying exactly how many bytes went and where, which the
//! model can read and the user is told about.
//!
//! Nothing here writes to the store. Compaction changes what is *sent*, never
//! what was *said*. The durable transcript is evidence and must not move under
//! anybody.

use crate::model::{ContentPart, Message, MessageMetadata, MessageRecord};
use serde_json::Value;

/// Total bytes of tool-result content and assistant tool-call arguments a
/// transcript may accumulate before old bodies are elided. Generous on
/// purpose: below this the transcript is sent verbatim. This is the floor that
/// applies when no context window is configured, which is the default.
pub const TOOL_RESULT_HISTORY_BUDGET_BYTES: usize = 512 * 1024;

/// Marker prefix left in place of an elided tool-result body.
pub const ELIDED_MARKER_PREFIX: &str = "[tool result elided:";

/// Marker prefix left in place of an elided assistant tool-call argument.
pub const ELIDED_ARGUMENT_MARKER_PREFIX: &str = "[tool argument elided:";

/// String arguments at or below this size still tell the model what the tool
/// did. Larger ones can hold whole source files and are eligible for elision.
const SMALL_TOOL_ARGUMENT_BYTES: usize = 1024;

/// Body left in place of a tool result that was never recorded, so a persisted
/// assistant turn carrying tool calls is never replayed with a dangling call.
pub const MISSING_RESULT_BODY: &str =
    "[no result recorded: the run ended before this tool call returned]";

/// Rough bytes per token. Deliberately crude. Every number derived from it is
/// presented as an estimate and never as a measurement.
const BYTES_PER_TOKEN: u64 = 4;

/// Flat per-message overhead in the estimate, for role tags and framing.
const MESSAGE_OVERHEAD_TOKENS: u64 = 4;

/// Default share of the window the transcript may fill before compaction.
///
/// The transcript is not the whole request: the tool schemas, and the reply
/// the model has yet to write, share the window with it. Compacting only when
/// the transcript alone fills the window is how a run compacts and then
/// overflows anyway.
const DEFAULT_HEADROOM: f64 = 0.75;

/// Where a token count came from. The distinction is the whole point: one of
/// these is a fact about a request that happened, the other is arithmetic on
/// string lengths, and a UI that shows them identically is lying about one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsageSource {
    /// The provider reported this for the request that was actually sent.
    Reported,
    /// zorp counted it from the transcript. Approximate.
    Estimated,
}

impl UsageSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            UsageSource::Reported => "reported",
            UsageSource::Estimated => "estimated",
        }
    }
}

/// Token counts a provider reported for one request.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TokenUsage {
    /// Everything the request carried, prompt and transcript. This is the
    /// number that matters for "how much window is left".
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl TokenUsage {
    pub fn is_empty(&self) -> bool {
        self.input_tokens.is_none() && self.output_tokens.is_none()
    }
}

/// How full the window is, and how sure we are of that.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContextUsage {
    pub used_tokens: u64,
    pub source: UsageSource,
    /// The window, when anybody has said what it is. `None` means unknown, and
    /// a surface showing this must say so rather than invent a denominator.
    pub limit_tokens: Option<u64>,
}

/// Parse `usage` from a provider response, in either dialect.
///
/// OpenAI says `prompt_tokens`/`completion_tokens`. Anthropic says
/// `input_tokens`/`output_tokens` and reports cache hits separately, so those
/// are added back in: cached input still occupies the window.
pub fn parse_token_usage(resp: &Value) -> Option<TokenUsage> {
    let usage = resp.get("usage").filter(|u| !u.is_null())?;
    let field = |name: &str| usage.get(name).and_then(Value::as_u64);

    let input = match (field("prompt_tokens"), field("input_tokens")) {
        (Some(t), _) => Some(t),
        (None, Some(t)) => Some(
            t + field("cache_read_input_tokens").unwrap_or(0)
                + field("cache_creation_input_tokens").unwrap_or(0),
        ),
        (None, None) => None,
    };
    let output = field("completion_tokens").or_else(|| field("output_tokens"));

    let parsed = TokenUsage {
        input_tokens: input,
        output_tokens: output,
    };
    (!parsed.is_empty()).then_some(parsed)
}

/// Serialized length of a JSON value, counted without building the string.
/// This runs over every tool call in the transcript on every estimate, and
/// tool arguments carry whole file bodies.
fn json_len(v: &Value) -> u64 {
    struct Count(u64);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    let _ = serde_json::to_writer(&mut count, v);
    count.0
}

/// A crude token estimate for one message. Bytes over four, plus framing.
pub fn estimate_message_tokens(m: &Message) -> u64 {
    let mut bytes = m.model_text().len() as u64;
    for call in &m.tool_calls {
        bytes += call.name.len() as u64 + json_len(&call.arguments);
    }
    if let Some(id) = &m.tool_call_id {
        bytes += id.len() as u64;
    }
    let images = m
        .content
        .iter()
        .filter(|p| matches!(p, ContentPart::Image { .. }))
        .count() as u64;
    bytes / BYTES_PER_TOKEN + MESSAGE_OVERHEAD_TOKENS + images * TOKENS_PER_IMAGE
}

/// What one image costs, roughly. Providers charge by pixels and each its
/// own way; about 1,600 is the usual ceiling for one image.
const TOKENS_PER_IMAGE: u64 = 1_600;

/// A crude token estimate for a transcript. Never shown without saying it is
/// an estimate.
pub fn estimate_tokens(messages: &[Message]) -> u64 {
    messages.iter().map(estimate_message_tokens).sum()
}

/// The size of the window and how much of it the transcript may use.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextBudget {
    /// The model's context window in tokens, when known. `None` is the honest
    /// default and disables every token-driven decision here.
    pub limit_tokens: Option<u64>,
    /// Share of the window the transcript may fill.
    pub headroom: f64,
    /// The always-on byte cap on tool results and tool-call arguments.
    pub tool_result_bytes: usize,
}

impl Default for ContextBudget {
    fn default() -> Self {
        ContextBudget {
            limit_tokens: None,
            headroom: DEFAULT_HEADROOM,
            tool_result_bytes: TOOL_RESULT_HISTORY_BUDGET_BYTES,
        }
    }
}

impl ContextBudget {
    /// Read the window from the environment. Unset, blank or unparseable all
    /// mean unknown, which is the same as not configuring it: no guess is
    /// better than a wrong one.
    pub fn from_env() -> Self {
        let limit_tokens = std::env::var("ZORP_CONTEXT_TOKENS")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|n| *n > 0);
        let headroom = std::env::var("ZORP_CONTEXT_HEADROOM")
            .ok()
            .and_then(|raw| raw.trim().parse::<f64>().ok())
            .filter(|f| *f > 0.0 && *f <= 1.0)
            .unwrap_or(DEFAULT_HEADROOM);
        ContextBudget {
            limit_tokens,
            headroom,
            ..ContextBudget::default()
        }
    }

    pub fn with_limit(mut self, limit_tokens: Option<u64>) -> Self {
        self.limit_tokens = limit_tokens;
        self
    }

    /// Tokens the transcript may occupy before compaction, when the window is
    /// known at all.
    pub fn target_tokens(&self) -> Option<u64> {
        self.limit_tokens
            .map(|limit| ((limit as f64) * self.headroom) as u64)
    }
}

/// A context window a provider stated while refusing a request for its size.
///
/// The window stays unknown by default and nothing here changes that: no
/// endpoint is asked and no number is guessed. But a provider that names its
/// window in a 400 has said it, and that is the one number it is safe to take.
/// See `docs/DECISIONS.md` (2026-09-03).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatedWindow {
    /// The window the provider is serving, in tokens.
    pub n_ctx: u64,
    /// What the refused request needed, when the provider said.
    pub n_prompt: Option<u64>,
}

impl StatedWindow {
    /// The error a person reads when the turn could not be made to fit. The
    /// numbers and what to do about them, and no JSON: the raw refusal is on
    /// stderr, and a nested escaped object on an error card tells nobody
    /// anything.
    pub fn explain(&self) -> String {
        let needed = match self.n_prompt {
            Some(n) => format!("this turn needed about {n} tokens but"),
            None => "this turn did not fit and".to_string(),
        };
        format!(
            "{needed} the model is serving a {} token context window. Raise the window \
             where the model runs: in the Ollama app under Settings > Context length, or \
             OLLAMA_CONTEXT_LENGTH for `ollama serve`. Then set ZORP_CONTEXT_TOKENS to the \
             same number so zorp compacts before the model refuses.",
            self.n_ctx
        )
    }
}

/// Read the window out of a provider's refusal, if it stated one.
///
/// Three shapes are recognised. Ollama's `exceed_context_size_error`, whose
/// JSON arrives nested and escaped inside the message string of an outer
/// error object, so `n_ctx` and `n_prompt_tokens` are found by name wherever
/// they sit rather than by walking one layout. llama.cpp's sentence "exceeds
/// the available context size (N tokens)". And the OpenAI-style sentence
/// "maximum context length is N tokens". Anything else is `None`: a 400 that
/// does not state a window says nothing about it.
pub fn stated_window(error_text: &str) -> Option<StatedWindow> {
    fn number_after(text: &str, pattern: &str) -> Option<u64> {
        regex::Regex::new(pattern)
            .ok()?
            .captures(text)?
            .get(1)?
            .as_str()
            .parse()
            .ok()
    }
    // The field form is only trusted under the error type that owns it. The
    // key may sit behind any number of escaping backslashes and quotes.
    let n_ctx = error_text
        .contains("exceed_context_size_error")
        .then(|| number_after(error_text, r#"n_ctx[\\"\s]*:\s*(\d+)"#))
        .flatten()
        .or_else(|| {
            number_after(
                error_text,
                r"exceeds the available context size \((\d+) tokens\)",
            )
        })
        .or_else(|| number_after(error_text, r"maximum context length is (\d+) tokens"))
        .filter(|n| *n > 0)?;
    let n_prompt = number_after(error_text, r#"n_prompt_tokens[\\"\s]*:\s*(\d+)"#)
        .or_else(|| number_after(error_text, r"request \((\d+) tokens\)"))
        .or_else(|| number_after(error_text, r"you requested (\d+) tokens"));
    Some(StatedWindow { n_ctx, n_prompt })
}

/// The refusal from the report that put `stated_window` here, as the transport
/// hands it up: the provider's JSON nested and escaped inside an outer error
/// object.
#[cfg(test)]
pub(crate) const OLLAMA_REFUSAL: &str = r#"http://localhost:11434/v1/chat/completions: status code 400: {"error":{"message":"{\"error\":{\"code\":400,\"message\":\"request (8919 tokens) exceeds the available context size (4096 tokens), try increasing it\",\"type\":\"exceed_context_size_error\",\"n_prompt_tokens\":8919,\"n_ctx\":4096}}","type":"api_error","param":null,"code":null}}"#;

/// What one compaction pass threw away. Empty means the transcript was left
/// exactly as it was.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CompactionReport {
    /// Tool results whose bodies were replaced with a marker.
    pub elided_tool_results: usize,
    /// Bytes of tool-result body removed.
    pub elided_bytes: usize,
    /// Assistant tool-call argument bodies replaced with a marker.
    pub elided_tool_arguments: usize,
    /// Bytes of assistant tool-call argument body removed.
    pub elided_argument_bytes: usize,
    /// Whole messages dropped from the front of a seeded transcript. Only ever
    /// non-zero on the seed path, never inside a live run.
    ///
    /// This is the fallback now, not the preferred path. A caller that can
    /// make a model call summarizes the dropped range first and re-plans;
    /// one that cannot, or whose call failed, gets this and says so.
    pub dropped_messages: usize,
    /// The seed was over budget and a summary would be the better answer.
    ///
    /// Set together with `summary_boundary`. The caller may run one and
    /// re-plan with the recorded compaction, or ignore this entirely, in
    /// which case the plan it already holds is the deterministic drop and
    /// is perfectly usable. A failure to summarize never blocks a turn.
    pub needs_summary: bool,
    /// The `messages.seq` of the last message the drop took, when it took
    /// any. Everything at or below it is what a summary would cover.
    pub summary_boundary: Option<i64>,
}

impl CompactionReport {
    pub fn is_empty(&self) -> bool {
        self.elided_tool_results == 0
            && self.elided_tool_arguments == 0
            && self.dropped_messages == 0
    }

    /// One line for a user, because silent context loss is how an agent starts
    /// confidently contradicting itself.
    pub fn notice(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if self.elided_tool_results > 0 {
            parts.push(format!(
                "{} older tool result{} elided ({} bytes)",
                self.elided_tool_results,
                if self.elided_tool_results == 1 {
                    ""
                } else {
                    "s"
                },
                self.elided_bytes
            ));
        }
        if self.elided_tool_arguments > 0 {
            parts.push(format!(
                "{} older tool call argument{} elided ({} bytes)",
                self.elided_tool_arguments,
                if self.elided_tool_arguments == 1 {
                    ""
                } else {
                    "s"
                },
                self.elided_argument_bytes
            ));
        }
        if self.dropped_messages > 0 {
            // Named as the fallback, because it is one: this is what a turn
            // gets when no summary could be written. A summarized turn
            // re-plans and its report has no drop in it at all.
            parts.push(format!(
                "{} older message{} dropped from this request without a summary",
                self.dropped_messages,
                if self.dropped_messages == 1 { "" } else { "s" }
            ));
        }
        Some(format!(
            "context compaction: {}. The full transcript is still on disk.",
            parts.join(", ")
        ))
    }
}

fn is_elided(m: &Message) -> bool {
    m.text().starts_with(ELIDED_MARKER_PREFIX)
}

fn tool_result_bytes(messages: &[Message]) -> usize {
    messages
        .iter()
        .filter(|m| m.role == "tool")
        .map(|m| m.text().len())
        .sum()
}

/// Serialized bytes in assistant tool-call arguments. This includes the small
/// path and command fields too: they stay in the prompt, so they count toward
/// the floor even though only large string values are eligible for elision.
fn tool_call_argument_bytes(messages: &[Message]) -> usize {
    messages
        .iter()
        .filter(|m| m.role == "assistant")
        .flat_map(|m| &m.tool_calls)
        .map(|call| json_len(&call.arguments) as usize)
        .sum()
}

/// True when the transcript is over either budget.
fn over_budget(messages: &[Message], budget: &ContextBudget) -> bool {
    if tool_result_bytes(messages) + tool_call_argument_bytes(messages) > budget.tool_result_bytes {
        return true;
    }
    match budget.target_tokens() {
        Some(target) => estimate_tokens(messages) > target,
        None => false,
    }
}

fn argument_marker(body_len: usize) -> String {
    format!(
        "{ELIDED_ARGUMENT_MARKER_PREFIX} {body_len} bytes. The file on disk is the source of truth; use read_file to retrieve it.]"
    )
}

/// Replace the first eligible string value in a JSON argument tree. Object
/// iteration and array order are deterministic, so a transcript is compacted
/// the same way every time.
fn elide_first_large_argument(value: &mut Value) -> Option<usize> {
    match value {
        Value::String(body)
            if body.len() > SMALL_TOOL_ARGUMENT_BYTES
                && !body.starts_with(ELIDED_ARGUMENT_MARKER_PREFIX) =>
        {
            let body_len = body.len();
            *body = argument_marker(body_len);
            Some(body_len)
        }
        Value::Array(values) => values.iter_mut().find_map(elide_first_large_argument),
        // A command is the one argument a model re-issues from its own
        // history, so it stays whole: a marker in its place was copied back
        // verbatim and run, and the shell said 127.
        Value::Object(values) => values
            .iter_mut()
            .filter(|(key, _)| key.as_str() != "command")
            .find_map(|(_, value)| elide_first_large_argument(value)),
        _ => None,
    }
}

fn elide_first_assistant_argument(message: &mut Message) -> Option<usize> {
    for call in &mut message.tool_calls {
        if let Some(body_len) = elide_first_large_argument(&mut call.arguments) {
            message.invalidate_body_cache();
            return Some(body_len);
        }
    }
    None
}

/// Elide the oldest tool-result bodies, then old assistant tool-call argument
/// bodies, until the transcript fits. Each leaves a marker saying how much
/// went.
///
/// Tool results belonging to the most recent assistant turn are never touched:
/// the model is mid-thought about those, and taking them away is how a run
/// starts over. Messages are only rewritten in place, never removed, because
/// the agent's recorder tracks how much it has persisted by index and a
/// shifting index would re-record or skip.
///
/// Tool results go first because they are usually where the bytes are. After
/// them, old assistant arguments go in transcript order. Tool calls from the
/// most recent assistant turn stay intact because the model is mid-thought
/// about them.
pub fn compact_tool_results(messages: &mut [Message], budget: &ContextBudget) -> CompactionReport {
    let mut report = CompactionReport::default();
    if !over_budget(messages, budget) {
        return report;
    }
    let last_assistant = messages
        .iter()
        .rposition(|m| m.role == "assistant")
        .unwrap_or(0);
    for i in 0..last_assistant {
        if !over_budget(messages, budget) {
            break;
        }
        let m = &mut messages[i];
        if m.role != "tool" || is_elided(m) {
            continue;
        }
        let body_len = m.text().len();
        let marker = format!("{ELIDED_MARKER_PREFIX} {body_len} bytes]");
        m.content = vec![ContentPart::Text(marker)];
        m.invalidate_body_cache();
        report.elided_tool_results += 1;
        report.elided_bytes += body_len;
    }

    for i in 0..last_assistant {
        while over_budget(messages, budget) {
            let Some(body_len) = elide_first_assistant_argument(&mut messages[i]) else {
                break;
            };
            report.elided_tool_arguments += 1;
            report.elided_argument_bytes += body_len;
        }
        if !over_budget(messages, budget) {
            break;
        }
    }
    report
}

/// Repair tool-call integrity in a transcript that is about to be sent.
///
/// Providers reject a request where an assistant message announces a tool call
/// with no matching result, and Anthropic rejects the reverse too. A stored
/// transcript can be truncated in exactly that way: the server was killed, or
/// the turn was cancelled, between recording the call and recording its
/// result. Replaying it unrepaired turns "reopen an old chat" into a 400 from
/// the provider with nothing on screen to explain it.
///
/// Every announced call gets a result. A call with no recorded result gets a
/// synthetic one saying so, rather than having the call quietly deleted:
/// deleting it would leave the assistant's own text claiming it did something
/// with no trace of the attempt. A result with no announced call is dropped,
/// since there is nothing it can be attached to.
pub fn repair_tool_calls(messages: Vec<Message>) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::with_capacity(messages.len());
    let mut index = 0usize;
    while index < messages.len() {
        let message = messages[index].clone();
        index += 1;

        if message.role == "tool" {
            // An orphan result. Anything legitimate was already consumed by
            // the assistant message that announced it, below.
            continue;
        }
        let announced: Vec<String> = message.tool_calls.iter().map(|c| c.id.clone()).collect();
        out.push(message);
        if announced.is_empty() {
            continue;
        }

        // Collect the results that immediately follow, in the order the calls
        // were announced, and invent the missing ones.
        let mut results: Vec<Message> = Vec::new();
        while index < messages.len() && messages[index].role == "tool" {
            results.push(messages[index].clone());
            index += 1;
        }
        for id in announced {
            match results
                .iter()
                .position(|r| r.tool_call_id.as_deref() == Some(id.as_str()))
            {
                Some(at) => out.push(results.remove(at)),
                None => out.push(Message::tool_result(id, MISSING_RESULT_BODY)),
            }
        }
    }
    out
}

/// What one summarizing attempt produced, for the renderer.
///
/// One struct rather than seven arguments, because the browser turns it
/// into an event frame and the CLI turns it into a line, and both need the
/// same fields to stay in step.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionOutcome {
    pub ok: bool,
    /// The `messages.seq` the summary covers up to, when one was written.
    pub boundary_seq: Option<i64>,
    pub tokens_before: u64,
    pub tokens_after: u64,
    /// The summary itself, so the browser can put it under the marker
    /// without a second request. Model-authored, labelled as such.
    pub summary: Option<String>,
    /// Why it did not work, in the provider's own words.
    pub reason: Option<String>,
    /// Whether a person asked for this with `/compact`.
    pub manual: bool,
}

/// Line a seq list back up with a repaired body.
///
/// `repair_tool_calls` may insert a synthetic tool result and may drop an
/// orphaned one, so a one-to-one mapping cannot be assumed after it runs.
/// A shorter body keeps the first `len` seqs; a longer one repeats the last
/// real seq for what was inserted, since a synthetic result belongs to the
/// call it answers. The list is only ever read to name a boundary, and a
/// boundary one message out is a boundary a message either side of a
/// synthetic result, which is the same conversation either way.
fn align_seqs(seqs: &[i64], len: usize) -> Vec<i64> {
    let mut out: Vec<i64> = seqs.iter().copied().take(len).collect();
    while out.len() < len {
        out.push(out.last().copied().unwrap_or(0));
    }
    out
}

/// The transcript a turn should start from, plus what it cost to get there.
#[derive(Clone, Debug)]
pub struct SeedPlan {
    pub records: Vec<MessageRecord>,
    pub report: CompactionReport,
}

/// Build the transcript a new turn starts from out of what the store has.
///
/// The stored record is the input and is never modified. What comes back is
/// what should be *sent*.
///
/// Stored system messages are dropped and one current system message is put at
/// the front. The prompt is the harness's to set, not the record's to pin, and
/// a session recorded before a prompt change should not keep re-sending the
/// old one. It also means a transcript carrying several stored copies of the
/// prompt, which is what the web server used to write, collapses back to one.
///
/// Over budget, the oldest exchanges go first, whole. A user message and
/// everything that answered it leave together, so the model never sees a reply
/// to a question that is no longer there.
///
/// `latest` is the most recent recorded compaction for the session, when
/// there is one. With it, the records handed back are the system prompt,
/// then `compaction::block` carrying the summary, then the stored messages
/// after the summary's boundary, verbatim. It is a prefix replacement and
/// not a whole-conversation replacement, and the block counts as a record
/// so `with_message_records` treats it as already persisted and `sync`
/// never offers it to the recorder. The summary reaches the model and never
/// the store, which is the memory block's trick and is load bearing for the
/// same reason.
///
/// Over budget with no compaction to lean on, the drop still happens, and
/// the report says `needs_summary` with the boundary it dropped up to. A
/// caller that can make a model call summarizes that range, records it, and
/// asks for a fresh plan; one that cannot keeps the plan it has, which is
/// exactly today's behaviour. A failure to summarize never blocks a turn.
///
/// The seq of a stored message is its position in `stored`. The recorder
/// assigns seqs from zero, one per message, and the loader orders by them,
/// so the two agree by construction.
pub fn plan_seed(
    stored: Vec<MessageRecord>,
    system: &str,
    budget: &ContextBudget,
    latest: Option<&crate::session::Compaction>,
) -> SeedPlan {
    let mut report = CompactionReport::default();

    // Which stored seq each surviving message came from, so a boundary this
    // function reports is a seq the store recognizes and not an index into
    // a vector that has already had messages taken out of it.
    let after = latest.map(|c| c.boundary_seq).unwrap_or(-1);
    let kept: Vec<(i64, Message)> = stored
        .into_iter()
        .enumerate()
        .map(|(index, record)| (index as i64, record.message))
        .filter(|(seq, m)| *seq > after && m.role != "system")
        .collect();
    let mut seqs: Vec<i64> = kept.iter().map(|(seq, _)| *seq).collect();
    let mut body: Vec<Message> = kept.into_iter().map(|(_, m)| m).collect();
    // `repair_tool_calls` can add a synthetic result and drop an orphan, so
    // the seq list is rebuilt against the repaired body rather than assumed
    // to still line up. A synthetic message inherits the seq of the call it
    // answers, which is the last real one before it.
    let repaired = repair_tool_calls(body);
    seqs = align_seqs(&seqs, repaired.len());
    body = repaired;

    let summary_block = latest
        .map(|c| crate::compaction::block(&c.summary, &crate::compaction::block_nonce(&c.summary)));

    // Drop whole exchanges off the front while the rest is still too big. The
    // system message and the summary block are counted in but never dropped.
    loop {
        let mut candidate = Vec::with_capacity(body.len() + 2);
        candidate.push(Message::system(system));
        if let Some(block) = &summary_block {
            candidate.push(block.clone());
        }
        candidate.extend(body.iter().cloned());
        if !over_budget(&candidate, budget) || body.is_empty() {
            break;
        }
        // One exchange: the leading user message and everything up to the next
        // one. A transcript that starts mid-exchange loses its head instead.
        let mut cut = 1usize;
        while cut < body.len() && body[cut].role != "user" {
            cut += 1;
        }
        // Never drop the whole transcript: the newest exchange is the one the
        // user is talking about. Fall through to elision instead.
        if cut >= body.len() {
            break;
        }
        // The last seq this drop takes. A caller that can summarize covers
        // everything at or below it and asks for a fresh plan.
        report.summary_boundary = seqs.get(cut - 1).copied().or(report.summary_boundary);
        report.needs_summary = true;
        body.drain(0..cut);
        seqs.drain(0..cut.min(seqs.len()));
        report.dropped_messages += cut;
    }

    let repaired = repair_tool_calls(body);
    body = repaired;
    let mut messages = Vec::with_capacity(body.len() + 2);
    messages.push(Message::system(system));
    if let Some(block) = summary_block {
        messages.push(block);
    }
    messages.extend(body);

    let elision = compact_tool_results(&mut messages, budget);
    report.elided_tool_results += elision.elided_tool_results;
    report.elided_bytes += elision.elided_bytes;
    report.elided_tool_arguments += elision.elided_tool_arguments;
    report.elided_argument_bytes += elision.elided_argument_bytes;

    SeedPlan {
        records: messages
            .into_iter()
            .map(|message| MessageRecord {
                message,
                metadata: MessageMetadata::default(),
            })
            .collect(),
        report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ToolCall;
    use serde_json::json;

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            name: "read_file".to_string(),
            arguments: json!({"path": "a.txt"}),
        }
    }

    fn write_call(id: &str, content: String) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            name: "write_file".to_string(),
            arguments: json!({"path": "/app/solve.py", "content": content}),
        }
    }

    fn record(m: Message) -> MessageRecord {
        MessageRecord::from(m)
    }

    #[test]
    fn openai_usage_is_read_from_prompt_and_completion_tokens() {
        let usage = parse_token_usage(&json!({
            "usage": {"prompt_tokens": 1200, "completion_tokens": 42}
        }))
        .unwrap();
        assert_eq!(usage.input_tokens, Some(1200));
        assert_eq!(usage.output_tokens, Some(42));
    }

    #[test]
    fn anthropic_usage_is_read_from_input_and_output_tokens() {
        let usage = parse_token_usage(&json!({
            "usage": {"input_tokens": 900, "output_tokens": 17}
        }))
        .unwrap();
        assert_eq!(usage.input_tokens, Some(900));
        assert_eq!(usage.output_tokens, Some(17));
    }

    /// Cached input still occupies the window, so it counts.
    #[test]
    fn anthropic_cache_tokens_count_toward_the_window() {
        let usage = parse_token_usage(&json!({
            "usage": {
                "input_tokens": 100,
                "cache_read_input_tokens": 4000,
                "cache_creation_input_tokens": 500,
                "output_tokens": 5
            }
        }))
        .unwrap();
        assert_eq!(usage.input_tokens, Some(4600));
    }

    #[test]
    fn a_response_without_usage_reports_none() {
        assert_eq!(parse_token_usage(&json!({"choices": []})), None);
        assert_eq!(parse_token_usage(&json!({"usage": null})), None);
        assert_eq!(parse_token_usage(&json!({"usage": {}})), None);
    }

    #[test]
    fn an_unknown_window_yields_no_token_target() {
        assert_eq!(ContextBudget::default().target_tokens(), None);
    }

    #[test]
    fn a_known_window_leaves_headroom() {
        let budget = ContextBudget::default().with_limit(Some(8000));
        assert_eq!(budget.target_tokens(), Some(6000));
    }

    #[test]
    fn estimating_a_transcript_scales_with_its_size() {
        let small = vec![Message::user("hello")];
        let large = vec![Message::user("hello".repeat(1000))];
        assert!(estimate_tokens(&large) > estimate_tokens(&small) * 100);
    }

    /// The bug this whole module exists to stop: a stored assistant turn that
    /// announced a tool call, with the result never recorded because the
    /// process died. Sent as-is, providers reject the request.
    #[test]
    fn a_dangling_tool_call_gets_a_result() {
        let messages = vec![
            Message::user("convert the file"),
            Message::assistant_with_calls("running pandoc", vec![call("c1")]),
        ];

        let repaired = repair_tool_calls(messages);

        assert_eq!(repaired.len(), 3);
        assert_eq!(repaired[2].role, "tool");
        assert_eq!(repaired[2].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(repaired[2].text(), MISSING_RESULT_BODY);
    }

    #[test]
    fn a_partially_answered_tool_turn_gets_the_missing_results_only() {
        let messages = vec![
            Message::assistant_with_calls("two things", vec![call("c1"), call("c2")]),
            Message::tool_result("c2", "the second one landed"),
        ];

        let repaired = repair_tool_calls(messages);

        assert_eq!(repaired.len(), 3);
        assert_eq!(repaired[1].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(repaired[1].text(), MISSING_RESULT_BODY);
        assert_eq!(repaired[2].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(repaired[2].text(), "the second one landed");
    }

    #[test]
    fn a_tool_result_with_no_call_is_dropped() {
        let messages = vec![
            Message::user("hi"),
            Message::tool_result("ghost", "output from a call nobody made"),
            Message::assistant("hello"),
        ];

        let repaired = repair_tool_calls(messages);

        assert!(
            repaired.iter().all(|m| m.role != "tool"),
            "an orphan tool result survived: {:?}",
            repaired.iter().map(|m| &m.role).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_well_formed_transcript_is_left_alone() {
        let messages = vec![
            Message::user("hi"),
            Message::assistant_with_calls("looking", vec![call("c1")]),
            Message::tool_result("c1", "contents"),
            Message::assistant("done"),
        ];

        assert_eq!(repair_tool_calls(messages.clone()), messages);
    }

    #[test]
    fn seeding_puts_the_current_system_prompt_first_and_only_once() {
        let stored = vec![
            record(Message::system("an old prompt")),
            record(Message::user("first")),
            record(Message::assistant("answer")),
            record(Message::system("the same old prompt again")),
            record(Message::user("second")),
        ];

        let plan = plan_seed(
            stored,
            "the current prompt",
            &ContextBudget::default(),
            None,
        );

        let roles: Vec<&str> = plan
            .records
            .iter()
            .map(|r| r.message.role.as_str())
            .collect();
        assert_eq!(roles, vec!["system", "user", "assistant", "user"]);
        assert_eq!(plan.records[0].message.text(), "the current prompt");
    }

    #[test]
    fn seeding_keeps_the_conversation_in_order() {
        let stored = vec![
            record(Message::system("prompt")),
            record(Message::user("convert a.md with pandoc")),
            record(Message::assistant("converted it")),
        ];

        let plan = plan_seed(stored, "prompt", &ContextBudget::default(), None);

        assert_eq!(plan.records[1].message.text(), "convert a.md with pandoc");
        assert_eq!(plan.records[2].message.text(), "converted it");
        assert!(plan.report.is_empty());
    }

    /// Truncation must not produce a request a provider will refuse.
    #[test]
    fn seeding_a_truncated_transcript_leaves_no_dangling_call() {
        let stored = vec![
            record(Message::system("prompt")),
            record(Message::user("do it")),
            record(Message::assistant_with_calls("on it", vec![call("c1")])),
        ];

        let plan = plan_seed(stored, "prompt", &ContextBudget::default(), None);

        let last = &plan.records[plan.records.len() - 1].message;
        assert_eq!(last.role, "tool");
        assert_eq!(last.tool_call_id.as_deref(), Some("c1"));
    }

    /* ---------------------------------------------------------------- */
    /* stage two: seeding from a recorded summary                        */
    /* ---------------------------------------------------------------- */

    fn compaction(boundary_seq: i64, summary: &str) -> crate::session::Compaction {
        crate::session::Compaction {
            id: 1,
            boundary_seq,
            summary: summary.to_string(),
            focus: None,
            model: "m".to_string(),
            tokens_before: 9000,
            tokens_after: 1200,
            manual: false,
            created: 1,
        }
    }

    /// The seed is a prefix replacement: the prompt, the block, and then
    /// everything after the boundary verbatim.
    #[test]
    fn a_recorded_summary_replaces_the_prefix_and_nothing_else() {
        let stored = vec![
            record(Message::system("an old prompt")),
            record(Message::user("first")),
            record(Message::assistant("first answer")),
            record(Message::user("second")),
            record(Message::assistant("second answer")),
        ];
        let latest = compaction(2, "## All user messages\n1. first");

        let plan = plan_seed(
            stored,
            "the current prompt",
            &ContextBudget::default(),
            Some(&latest),
        );

        let texts: Vec<String> = plan
            .records
            .iter()
            .map(|r| r.message.text().into_owned())
            .collect();
        assert_eq!(plan.records[0].message.role, "system");
        assert_eq!(texts[0], "the current prompt");
        // The block, and it is a user message, never a system one.
        assert_eq!(plan.records[1].message.role, "user");
        assert!(texts[1].starts_with(crate::compaction::SUMMARY_MARKER_PREFIX));
        assert!(texts[1].contains("1. first"));
        // Then the tail, verbatim and in order. Nothing at or below the
        // boundary is sent, and nothing above it is summarized away.
        assert_eq!(texts[2], "second");
        assert_eq!(texts[3], "second answer");
        assert_eq!(texts.len(), 4);
    }

    /// The block counts as a record. `with_message_records` uses
    /// `records.len()` as the persisted cursor, so a block that did not
    /// count would be handed to the recorder and written into the store,
    /// which is the one thing this whole design is arranged to prevent.
    #[test]
    fn the_summary_block_is_one_of_the_records() {
        let stored = vec![
            record(Message::user("first")),
            record(Message::assistant("first answer")),
            record(Message::user("second")),
        ];
        let latest = compaction(1, "## All user messages\n1. first");

        let with = plan_seed(
            stored.clone(),
            "prompt",
            &ContextBudget::default(),
            Some(&latest),
        );
        let without = plan_seed(stored, "prompt", &ContextBudget::default(), None);

        assert_eq!(with.records.len(), 3, "prompt, block, and the one message");
        assert_eq!(without.records.len(), 4, "prompt and three messages");
    }

    /// With nothing recorded the seed is exactly what it always was.
    #[test]
    fn no_recorded_summary_means_todays_seed() {
        let stored = vec![
            record(Message::system("old")),
            record(Message::user("first")),
            record(Message::assistant("answer")),
        ];
        let plan = plan_seed(stored, "prompt", &ContextBudget::default(), None);
        let roles: Vec<&str> = plan
            .records
            .iter()
            .map(|r| r.message.role.as_str())
            .collect();
        assert_eq!(roles, vec!["system", "user", "assistant"]);
        assert!(!plan.report.needs_summary);
        assert_eq!(plan.report.summary_boundary, None);
    }

    /// Over budget with nothing recorded, the drop still happens, and the
    /// report names the boundary a summary would cover. The plan handed
    /// back is usable as it is: a caller that cannot summarize keeps it.
    #[test]
    fn an_over_budget_seed_asks_for_a_summary_and_still_drops() {
        let budget = ContextBudget::default().with_limit(Some(400));
        let stored = vec![
            record(Message::system("prompt")),
            record(Message::user("x".repeat(3000))),
            record(Message::assistant("first answer")),
            record(Message::user("the newest question")),
        ];

        let plan = plan_seed(stored, "prompt", &budget, None);

        assert!(plan.report.needs_summary, "{:?}", plan.report);
        assert!(plan.report.dropped_messages > 0);
        // The boundary is a stored seq, counted over the record as it is on
        // disk, system message included.
        assert_eq!(plan.report.summary_boundary, Some(2));
        let texts: Vec<String> = plan
            .records
            .iter()
            .map(|r| r.message.text().into_owned())
            .collect();
        assert!(texts.iter().any(|t| t == "the newest question"));
        assert!(
            plan.report.notice().unwrap().contains("without a summary"),
            "the fallback must say it is one"
        );
    }

    /// A summary that is itself too big does not get the turn stuck: the
    /// tail is still dropped under it and the newest exchange survives.
    #[test]
    fn an_oversized_summary_does_not_stop_the_seed_fitting_what_it_can() {
        let budget = ContextBudget::default().with_limit(Some(400));
        let latest = compaction(0, &"s".repeat(4000));
        let stored = vec![
            record(Message::user("first")),
            record(Message::user("x".repeat(3000))),
            record(Message::assistant("first answer")),
            record(Message::user("the newest question")),
        ];

        let plan = plan_seed(stored, "prompt", &budget, Some(&latest));

        let texts: Vec<String> = plan
            .records
            .iter()
            .map(|r| r.message.text().into_owned())
            .collect();
        assert!(texts.iter().any(|t| t == "the newest question"));
    }

    /// Dropping the front of a transcript must not orphan the results of a
    /// call that was announced in a message that just left.
    #[test]
    fn dropping_old_exchanges_leaves_no_orphan_results() {
        let budget = ContextBudget::default().with_limit(Some(400));
        let stored = vec![
            record(Message::system("prompt")),
            record(Message::user("old question ".repeat(60))),
            record(Message::assistant_with_calls("old work", vec![call("c1")])),
            record(Message::tool_result("c1", "old output ".repeat(60))),
            record(Message::assistant("old answer")),
            record(Message::user("the new question")),
        ];

        let plan = plan_seed(stored, "prompt", &budget, None);

        assert!(plan.report.dropped_messages > 0, "nothing was dropped");
        let messages: Vec<Message> = plan.records.iter().map(|r| r.message.clone()).collect();
        assert_eq!(
            repair_tool_calls(messages.clone()),
            messages,
            "the seeded transcript still needed repair"
        );
        assert_eq!(messages.last().unwrap().text(), "the new question");
    }

    /// The newest exchange is what the user is talking about. It stays even if
    /// it alone is over budget: tool-result elision handles that case, and
    /// sending nothing is not an improvement on sending too much.
    #[test]
    fn the_newest_exchange_is_never_dropped() {
        let budget = ContextBudget::default().with_limit(Some(10));
        let stored = vec![
            record(Message::system("prompt")),
            record(Message::user("the only question ".repeat(100))),
        ];

        let plan = plan_seed(stored, "prompt", &budget, None);

        assert_eq!(plan.records.len(), 2);
        assert!(plan.records[1]
            .message
            .text()
            .starts_with("the only question"));
    }

    #[test]
    fn compaction_elides_the_oldest_tool_results_first() {
        let budget = ContextBudget {
            tool_result_bytes: 150,
            ..ContextBudget::default()
        };
        let mut messages = vec![
            Message::system("prompt"),
            Message::user("task"),
            Message::assistant_with_calls("", vec![]),
            Message::tool_result("c1", "x".repeat(100)),
            Message::assistant_with_calls("", vec![]),
            Message::tool_result("c2", "y".repeat(100)),
        ];

        let report = compact_tool_results(&mut messages, &budget);

        assert_eq!(messages[3].text(), "[tool result elided: 100 bytes]");
        assert_eq!(messages[5].text(), "y".repeat(100));
        assert_eq!(report.elided_tool_results, 1);
        assert_eq!(report.elided_bytes, 100);
    }

    /// Removing argument bodies must catch the old drafts that made a long
    /// write_file run grow forever, while preserving enough of the call for
    /// the model to read the file again.
    #[test]
    fn compaction_elides_old_assistant_argument_bodies_but_not_the_latest_turn() {
        let budget = ContextBudget {
            tool_result_bytes: 150,
            ..ContextBudget::default()
        };
        let old_body = "x".repeat(2_000);
        let latest_body = "y".repeat(2_000);
        let mut messages = vec![
            Message::system("prompt"),
            Message::assistant_with_calls("", vec![write_call("c1", old_body.clone())]),
            Message::assistant_with_calls("", vec![write_call("c2", latest_body.clone())]),
        ];

        let report = compact_tool_results(&mut messages, &budget);

        let old = &messages[1].tool_calls[0];
        assert_eq!(old.name, "write_file");
        assert_eq!(old.id, "c1");
        assert_eq!(old.arguments["path"], "/app/solve.py");
        let marker = old.arguments["content"].as_str().unwrap();
        assert!(
            marker.starts_with(ELIDED_ARGUMENT_MARKER_PREFIX),
            "{marker}"
        );
        assert!(marker.contains("2000 bytes"), "{marker}");
        assert!(marker.contains("source of truth"), "{marker}");
        assert!(marker.contains("read_file"), "{marker}");
        assert_eq!(messages[2].tool_calls[0].arguments["content"], latest_body);
        assert_eq!(report.elided_tool_arguments, 1);
        assert_eq!(report.elided_argument_bytes, 2_000);
    }

    /// Trial 3 of the second Terminal-Bench run: a 5 KB python -c command
    /// was elided, the model copied the marker back as its next command,
    /// and the shell ran it three times.
    #[test]
    fn compaction_never_elides_a_command() {
        let budget = ContextBudget {
            tool_result_bytes: 100,
            ..ContextBudget::default()
        };
        let command = format!("python3 -c '{}'", "x".repeat(5_000));
        let mut messages = vec![
            Message::assistant_with_calls(
                "",
                vec![ToolCall {
                    id: "c1".to_string(),
                    name: "run_command".to_string(),
                    arguments: json!({"command": command}),
                }],
            ),
            Message::assistant_with_calls("", vec![write_call("c2", "y".repeat(5_000))]),
            Message::assistant_with_calls("", vec![]),
        ];

        let report = compact_tool_results(&mut messages, &budget);

        assert_eq!(messages[0].tool_calls[0].arguments["command"], command);
        assert!(messages[1].tool_calls[0].arguments["content"]
            .as_str()
            .unwrap()
            .starts_with(ELIDED_ARGUMENT_MARKER_PREFIX));
        assert_eq!(report.elided_tool_arguments, 1);
    }

    #[test]
    fn compaction_leaves_argument_bodies_byte_for_byte_under_budget() {
        let calls = vec![write_call("c1", "x".repeat(2_000))];
        let mut messages = vec![
            Message::assistant_with_calls("", calls),
            Message::assistant(""),
        ];
        let original = messages.clone();

        let report = compact_tool_results(&mut messages, &ContextBudget::default());

        assert_eq!(messages, original);
        assert!(report.is_empty());
    }

    #[test]
    fn compaction_elides_tool_results_before_assistant_arguments() {
        let budget = ContextBudget {
            tool_result_bytes: 2_100,
            ..ContextBudget::default()
        };
        let mut messages = vec![
            Message::assistant_with_calls("", vec![write_call("c1", "x".repeat(2_000))]),
            Message::tool_result("r1", "r".repeat(2_000)),
            Message::assistant_with_calls("", vec![]),
        ];

        let report = compact_tool_results(&mut messages, &budget);

        assert!(messages[1].text().starts_with(ELIDED_MARKER_PREFIX));
        assert_eq!(
            messages[0].tool_calls[0].arguments["content"],
            "x".repeat(2_000)
        );
        assert_eq!(report.elided_tool_results, 1);
        assert_eq!(report.elided_tool_arguments, 0);
    }

    #[test]
    fn estimating_tokens_counts_tool_argument_bytes() {
        let without_body = Message::assistant_with_calls("", vec![write_call("c1", String::new())]);
        let with_body =
            Message::assistant_with_calls("", vec![write_call("c1", "x".repeat(4_000))]);

        assert!(
            estimate_message_tokens(&with_body) > estimate_message_tokens(&without_body) + 900,
            "tool argument bytes did not materially change the estimate"
        );
    }

    /// A token budget compacts a transcript the byte cap would wave through.
    #[test]
    fn a_token_budget_compacts_below_the_byte_cap() {
        let budget = ContextBudget::default().with_limit(Some(100));
        let mut messages = vec![
            Message::system("prompt"),
            Message::assistant_with_calls("", vec![]),
            Message::tool_result("c1", "x".repeat(2000)),
            Message::assistant("done"),
        ];
        assert!(
            tool_result_bytes(&messages) < TOOL_RESULT_HISTORY_BUDGET_BYTES,
            "this case is meant to be under the byte cap"
        );

        let report = compact_tool_results(&mut messages, &budget);

        assert_eq!(report.elided_tool_results, 1);
        assert!(messages[2].text().starts_with(ELIDED_MARKER_PREFIX));
    }

    #[test]
    fn compaction_says_what_it_took() {
        let report = CompactionReport {
            elided_tool_results: 2,
            elided_bytes: 4096,
            elided_tool_arguments: 3,
            elided_argument_bytes: 8192,
            dropped_messages: 3,
            ..CompactionReport::default()
        };
        let notice = report.notice().unwrap();
        assert!(notice.contains("2 older tool results elided"), "{notice}");
        assert!(
            notice.contains("3 older tool call arguments elided"),
            "{notice}"
        );
        assert!(notice.contains("3 older messages dropped"), "{notice}");
        assert!(notice.contains("still on disk"), "{notice}");
        assert_eq!(CompactionReport::default().notice(), None);
    }

    #[test]
    fn an_ollama_refusal_states_its_window() {
        let stated = stated_window(OLLAMA_REFUSAL).unwrap();
        assert_eq!(stated.n_ctx, 4096);
        assert_eq!(stated.n_prompt, Some(8919));
    }

    #[test]
    fn a_maximum_context_length_sentence_states_its_window() {
        let text = "status code 400: {\"error\":{\"message\":\"This model's maximum \
                    context length is 8192 tokens. However, you requested 9100 tokens \
                    (8600 in the messages, 500 in the completion). Please reduce the \
                    length of the messages or completion.\",\"type\":\"invalid_request_error\"}}";
        let stated = stated_window(text).unwrap();
        assert_eq!(stated.n_ctx, 8192);
        assert_eq!(stated.n_prompt, Some(9100));
    }

    #[test]
    fn a_bare_context_size_sentence_states_its_window() {
        let stated =
            stated_window("request (5000 tokens) exceeds the available context size (2048 tokens)")
                .unwrap();
        assert_eq!(stated.n_ctx, 2048);
        assert_eq!(stated.n_prompt, Some(5000));
    }

    #[test]
    fn an_unrelated_error_states_no_window() {
        for text in [
            "",
            "status code 400: {\"error\":{\"message\":\"model 'x' not found\",\"type\":\"api_error\"}}",
            "status code 400: {\"error\":{\"message\":\"tool_choice is not supported\"}}",
            "status code 401: {\"error\":{\"message\":\"invalid api key\"}}",
            "the provider sent nothing for 900 seconds while zorp waited for response headers",
            "status code 400: {\"error\":{\"type\":\"exceed_context_size_error\"}}",
        ] {
            assert_eq!(stated_window(text), None, "{text}");
        }
    }

    #[test]
    fn a_stated_window_explains_itself_without_json() {
        let text = stated_window(OLLAMA_REFUSAL).unwrap().explain();
        assert!(text.contains("8919"), "{text}");
        assert!(text.contains("4096"), "{text}");
        assert!(text.contains("Context length"), "{text}");
        assert!(text.contains("ZORP_CONTEXT_TOKENS"), "{text}");
        assert!(!text.contains("{\"error\""), "{text}");
        let unknown = StatedWindow {
            n_ctx: 4096,
            n_prompt: None,
        }
        .explain();
        assert!(unknown.contains("4096"), "{unknown}");
        assert!(!unknown.contains("about"), "{unknown}");
    }
}
