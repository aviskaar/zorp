//! zorp: the smallest harness of all time.
//! Core: zorp_raw / zorp_stream / zorp_to / zorp, plus small pub helpers
//! (build_body, join_url, env_config, extract_content, init_exports) reused by the
//! binary and future companion crates.

pub mod detect;

use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;

/// Shared boxed error: every fallible fn returns this. Both ureq::Error and
/// serde_json::Error satisfy it, so `?` composes and errors cross into async tasks.
pub type BoxErr = Box<dyn std::error::Error + Send + Sync>;

/// Build an OpenAI-style chat body: optional system message + one user message.
pub fn build_body(system: Option<&str>, prompt: &str, model: &str) -> Value {
    let mut messages = Vec::new();
    if let Some(s) = system {
        messages.push(json!({"role": "system", "content": s}));
    }
    messages.push(json!({"role": "user", "content": prompt}));
    json!({"model": model, "messages": messages})
}

/// Join a base URL and a path with exactly one slash, tolerating trailing/leading
/// slashes on either side (so `…/v1` and `…/v1/` both work).
pub fn join_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// Extract assistant text from a buffered chat response. Errors only when there
/// are no choices; a present-but-null/absent content yields "" (tool-call turns).
pub fn extract_content(resp: &Value) -> Result<String, BoxErr> {
    let choices = resp
        .get("choices")
        .and_then(|c| c.as_array())
        .filter(|a| !a.is_empty())
        .ok_or("no choices in response")?;
    Ok(choices[0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .to_string())
}

/// Parse one SSE `data:` payload into its `choices[0].delta` object.
/// Returns None for `[DONE]`, unparseable JSON, or a chunk without a delta.
pub(crate) fn parse_sse_delta(data: &str) -> Option<Value> {
    if data == "[DONE]" {
        return None;
    }
    let mut chunk: Value = serde_json::from_str(data).ok()?;
    // Take the delta out of the parsed chunk instead of deep-cloning it; the
    // rest of the chunk is dropped anyway.
    Some(
        chunk
            .get_mut("choices")?
            .get_mut(0)?
            .get_mut("delta")?
            .take(),
    )
}

/// Shared HTTP agent: built once, cloned per use (a cheap Arc clone). The
/// config is fixed (no per-call knobs), so a single static is enough.
static AGENT: OnceLock<ureq::Agent> = OnceLock::new();

/// Seconds of silence to wait for before giving up on a model, and the
/// variable that overrides it.
///
/// Not 60. A local model that is not resident has to be loaded before it can
/// emit a token, and on ordinary hardware that takes longer than a minute: a
/// cold 4B on an Apple laptop measured 131 seconds to first response. At 60
/// the first message a new user ever sends fails, which reads as "this is
/// broken" rather than "the model is loading".
///
/// 900 and not 300, because an agent loop multiplies this. One attempt is up
/// to 40 model calls and any one of them exceeding the bound kills the whole
/// attempt, so a per-request stall rate of `p` leaves `(1 - p)^40` attempts
/// alive: one request in twenty stalling is seven attempts in eight lost, and
/// one in ten is ninety-nine in a hundred. Measured, at 180 seconds: 9 usable
/// forecasts out of 300 attempts, against 76 out of 123 before any bound
/// existed. That is roughly one request in twelve going quiet for longer than
/// three minutes, which is unremarkable for a reasoning model behind a
/// gateway and catastrophic once it is raised to the fortieth power.
///
/// The number is chosen with the asymmetry in mind rather than from a
/// distribution nobody has. Too long costs one wait on a socket nobody is
/// coming back to; too short costs the run. 900 is five times the value
/// measured to be catastrophic and still catches the 3 hours 18 minutes that
/// put a bound here in the first place, thirteen times over.
///
/// It is also a number that can be wrong safely now, which is the part that
/// matters. Exceeding it used to be silent, so being wrong about it looked
/// like a bad model. See `docs/DECISIONS.md` (2026-08-23).
pub const DEFAULT_READ_TIMEOUT_SECS: u64 = 900;
pub const READ_TIMEOUT_VAR: &str = "ZORP_HTTP_TIMEOUT_SECS";

/// The read timeout in force, in seconds. Public so a caller that has to
/// explain a timeout can name the number the user would have to change.
pub fn read_timeout_secs() -> u64 {
    std::env::var(READ_TIMEOUT_VAR)
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(DEFAULT_READ_TIMEOUT_SECS)
}

/// The one HTTP agent in the workspace, and the one place timeouts are set.
///
/// Public because it has to be. It was private, and the streaming path in
/// `zorp-agent` reached for `ureq::agent()` instead, which is ureq's default
/// agent: no connect timeout and no read timeout. Every real model call
/// streams, so every real model call ran with no bound at all. A 200 sample
/// calibration run against OpenRouter sat at 0% CPU for 3 hours 18 minutes on
/// an established socket and had to be killed. Two ways to configure one
/// thing are one too many, so there is now one function and callers share it.
///
/// `timeout_read` is per read call, not per request. On a streamed response
/// that makes it an idle timeout: it bounds silence between chunks and says
/// nothing about how long an answer may take, so a model that keeps producing
/// tokens for an hour is fine and a model that stops mid-sentence is not.
///
/// Idle pooling is off because ureq 2.12.1 clears socket timeouts when it
/// returns a connection to the pool and does not restore them before the next
/// request waits for response headers. The body reader restores the timeout,
/// but it does not exist yet in that unbounded window. A fresh connection for
/// every model call keeps the per-read bound armed from the first response
/// byte through the last.
pub fn http_agent() -> ureq::Agent {
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                // Connecting is a different problem from waiting for tokens.
                // A host that will not accept a connection in 30 seconds is
                // down, and making the user wait longer to hear that is not
                // kind.
                .timeout_connect(Duration::from_secs(30))
                .timeout_read(Duration::from_secs(read_timeout_secs()))
                .max_idle_connections(0)
                .build()
        })
        .clone()
}

/// Statuses a request is ever sent a second time for, and what to call each
/// one in a sentence a person will read.
///
/// All three mean the same thing in different words: the provider did not
/// take the request. Nothing was generated, nothing was charged, and what it
/// is asking for is to be asked again shortly. 429 is the measured case. A
/// 250 crate calibration run against OpenRouter's free tier threw away 25 of
/// its first 48 attempts to one, every body saying "Please retry shortly",
/// and an attempt is an agent loop of up to 40 model calls, so one 429
/// anywhere in it destroys the whole attempt and everything it had gathered.
///
/// 502 was left out at first, on the argument that a bad gateway means the
/// request was forwarded and something went wrong after that, so a second
/// send could duplicate work an upstream had already done. Then nine of nine
/// benchmark trials died to one, delivered inside a 200 stream, whose own
/// text was "Upstream error from Nvidia: Service temporarily overloaded" with
/// an `error_type` of `provider_unavailable`. That is a 503 wearing a 502's
/// number: the upstream refused the request rather than failing part way
/// through it, and OpenRouter uses the code for exactly that. 504 stays out,
/// because a gateway timeout means the upstream was working on it. 400 and
/// 401 are left out for the plainer reason: they will not get better.
/// Retrying them turns a misconfiguration into a slow misconfiguration, which
/// reads like a network problem and costs somebody an afternoon.
///
/// A 404 is two different things and the body tells them apart. One whose
/// error body names no provider is ours, a wrong URL or model id, and gets
/// the 400 treatment. One whose body names an upstream provider is that
/// provider's failure relayed by a gateway: OpenRouter sends "404 Provider
/// returned error" with `metadata.provider_name` set when the upstream it
/// routed to failed, on the status line or inside a 200 stream. The request
/// was accepted and routed, and a second send may land elsewhere. `provider`
/// is that name when the body carried one. See `docs/DECISIONS.md`
/// (2026-09-04, the 404 entry).
pub fn retry_reason(status: u16, provider: Option<&str>) -> Option<&'static str> {
    match status {
        429 => Some("rate limited"),
        502 => Some("overloaded upstream"),
        503 => Some("unavailable"),
        404 if provider.is_some() => Some("upstream provider error"),
        _ => None,
    }
}

/// An error a provider put inside a body it sent with a 200.
///
/// OpenRouter answers an overloaded upstream with HTTP 200, a streaming body,
/// and exactly one event: `"choices":[]` and an `error` object carrying a
/// code and a message. Read as a chunk that is nothing, no delta and no
/// finish_reason, so a stream made of it looked cut off and the sentence the
/// provider wrote was thrown away. This is that object, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    /// The code, when the object carried a number. A provider that writes
    /// `"code": 502` inside a 200 is saying what it would have said as a
    /// status, and [`retry_reason`] reads it the same way.
    pub code: Option<u16>,
    /// What the provider said, verbatim.
    pub message: String,
    /// The upstream the error came from, when the body named one in
    /// `metadata.provider_name`. A gateway relaying an upstream's failure
    /// says whose; a refusal of our own request names nobody.
    pub provider: Option<String>,
    /// `metadata.previous_errors` holds a 429: OpenRouter's router was rate
    /// limited on the way to the error it finally reported.
    pub rate_limited_before: bool,
    /// The free tier's allowance for the day is spent. Waiting a few minutes
    /// does not bring it back.
    pub daily_limit: bool,
}

impl ProviderError {
    /// The error object at the top of `body`, if there is one.
    ///
    /// `{"error": {...}}` and `{"error": "..."}` both count. Anything else,
    /// `"error": null` included, is not an error.
    pub fn in_body(body: &Value) -> Option<Self> {
        let error = body.get("error")?;
        let (code, message, provider) = match error {
            Value::String(text) => (None, text.clone(), None),
            Value::Object(fields) => {
                let code = fields
                    .get("code")
                    .and_then(|code| match code {
                        Value::Number(n) => n.as_u64(),
                        Value::String(s) => s.parse().ok(),
                        _ => None,
                    })
                    .and_then(|n| u16::try_from(n).ok());
                let message = fields
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| error.to_string());
                let provider = fields
                    .get("metadata")
                    .and_then(|metadata| metadata.get("provider_name"))
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    // A status-line error carries the name in
                    // `metadata.provider_name`. An event inside a stream may
                    // carry it only at the top of the chunk: the captured 502
                    // event has `error.metadata.error_type` and a top-level
                    // `provider`, and nothing else names the upstream.
                    .or_else(|| {
                        body.get("provider")
                            .and_then(Value::as_str)
                            .filter(|name| !name.is_empty())
                            .map(str::to_string)
                    });
                (code, message, provider)
            }
            _ => return None,
        };
        let rate_limited_before = error
            .get("metadata")
            .and_then(|metadata| metadata.get("previous_errors"))
            .and_then(Value::as_array)
            .is_some_and(|errors| errors.iter().any(|e| e["code"] == 429));
        Some(Self {
            code,
            message,
            provider,
            rate_limited_before,
            daily_limit: error.to_string().contains("free-models-per-day"),
        })
    }

    /// The error object inside one SSE payload, if there is one.
    ///
    /// The substring check before the parse is not a micro-optimization worth
    /// hiding: a long answer is thousands of content deltas and every one of
    /// them is already parsed once by whoever accumulates it.
    pub fn in_payload(payload: &str) -> Option<Self> {
        if !payload.contains("\"error\"") {
            return None;
        }
        Self::in_body(&serde_json::from_str(payload).ok()?)
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(code) = self.code {
            write!(f, "{code} ")?;
        }
        f.write_str(&self.message)?;
        // The 502 message already reads "Upstream error from Nvidia", so
        // the name goes on only when the message did not say it.
        if let Some(provider) = &self.provider {
            if !self.message.contains(provider.as_str()) {
                write!(f, " from {provider}")?;
            }
        }
        Ok(())
    }
}

/// How an error the provider delivered inside a 200 stream is introduced.
/// Public so the streaming path in `zorp-agent` says it in the same words.
pub const IN_STREAM_ERROR: &str = "the provider reported an error inside the stream";

/// What a connection the peer closed is called on the retry line and in the
/// give-up tail. It has no status code to put in [`retry_reason`], so the
/// reason is named here and handed to [`Retrying::again_for`] directly.
pub const CONNECTION_DROPPED: &str = "connection dropped before a reply";

/// How many times one request may be sent, counting the first, and the
/// variable that overrides it. 1 turns retrying off.
pub const DEFAULT_RETRY_ATTEMPTS: u32 = 4;
pub const RETRY_ATTEMPTS_VAR: &str = "ZORP_RETRY_ATTEMPTS";

/// The most wall clock retrying may add to one request, summed over its
/// waits, and the variable that overrides it. 0 turns retrying off.
///
/// Two bounds rather than one because they stop different things. The count
/// stops a provider that says no instantly and keeps saying it. The budget
/// stops a provider that says `Retry-After: 600`, which is a legitimate thing
/// for a provider to say and not something a foreground request can honour.
///
/// Both numbers are picked with the browser in mind and not the batch run,
/// because the batch run can afford either and the person cannot. Half a
/// minute is inside the range a model answer already takes, so a turn that
/// was rate limited and recovered looks like a slow turn. A minute or two of
/// a spinner does not look like anything except broken, and at that point the
/// retrying is the outage rather than the cure. The batch case sets the same
/// ceiling from the other side: an attempt is up to 40 model calls, so half a
/// minute each is 20 minutes added to one attempt in the worst case anyone
/// would ever see, and the measured rate limiting is nothing like every call.
pub const DEFAULT_RETRY_BUDGET_SECS: u64 = 30;
pub const RETRY_BUDGET_VAR: &str = "ZORP_RETRY_BUDGET_SECS";

/// The same two bounds for a rate limited free OpenRouter model, whose limit
/// is counted per minute, so half a minute of retrying cannot outlast it. The
/// budget is the one meant to bind. The two variables above override these
/// too. Only a caller that can show the wait and stop it uses them, see
/// [`Retrying::watched`] and ADR 0179.
pub const FREE_RETRY_ATTEMPTS: u32 = 12;
pub const FREE_RETRY_BUDGET_SECS: u64 = 300;

/// The least a free model waits once the quick retries are spent: the first
/// time, and every time after. Up to half as much again is added as jitter.
const FREE_FIRST_WAIT: Duration = Duration::from_secs(20);
const FREE_WAIT: Duration = Duration::from_secs(40);

/// The wait before the first retry, doubled for each retry after it.
const RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

/// The most any single backoff may grow to. Only reachable if the attempt
/// count is raised well past its default.
const RETRY_MAX_DELAY: Duration = Duration::from_secs(8);

/// How much is added on top of a `Retry-After` the provider named.
const RETRY_AFTER_JITTER: Duration = Duration::from_millis(250);

/// The bound on retrying: how many sends, and how long they may add in total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Sends allowed for one request, counting the first.
    pub attempts: u32,
    /// The most time this may add to one request, summed over its waits.
    pub budget: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: DEFAULT_RETRY_ATTEMPTS,
            budget: Duration::from_secs(DEFAULT_RETRY_BUDGET_SECS),
        }
    }
}

impl RetryPolicy {
    /// The policy in force. Read per request rather than cached, so a test
    /// can set it and a long-running process can be told to stop retrying
    /// without being restarted.
    pub fn from_env() -> Self {
        Self::from_env_or(Self::default())
    }

    /// The policy for a rate limited free OpenRouter model.
    pub fn free_from_env() -> Self {
        Self::from_env_or(Self {
            attempts: FREE_RETRY_ATTEMPTS,
            budget: Duration::from_secs(FREE_RETRY_BUDGET_SECS),
        })
    }

    fn from_env_or(default: Self) -> Self {
        Self {
            attempts: std::env::var(RETRY_ATTEMPTS_VAR)
                .ok()
                .and_then(|v| v.parse::<u32>().ok())
                // 0 and 1 both mean "send it once". Nonsense means the
                // default, the same way the read timeout treats it.
                .map(|attempts| attempts.max(1))
                .unwrap_or(default.attempts),
            budget: std::env::var(RETRY_BUDGET_VAR)
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_secs)
                .unwrap_or(default.budget),
        }
    }

    /// How long to wait before retry number `retry`, or `None` to stop.
    ///
    /// `retry` counts retries and not sends, so the first retry is 1.
    /// `spent` is what the earlier waits on this same request already cost.
    /// `asked` is the provider's own `Retry-After`, when it sent one.
    ///
    /// A `Retry-After` is a floor and not a suggestion. The provider knows
    /// when its own window reopens and a client that guesses over the top of
    /// being told is a client that comes back early and gets refused for it.
    /// The jitter goes on top rather than inside for that reason: never less
    /// than the number given, and never the same instant as everybody else
    /// who was given it.
    ///
    /// Refusing outright rather than clamping a `Retry-After` that will not
    /// fit the budget is deliberate. Waiting less than the provider asked is
    /// the one thing worse than not waiting at all: it spends a send that
    /// cannot succeed and adds load to something already shedding it.
    pub fn delay(&self, retry: u32, spent: Duration, asked: Option<Duration>) -> Option<Duration> {
        if retry >= self.attempts {
            return None;
        }
        let wait = match asked {
            Some(asked) => asked.saturating_add(jitter(RETRY_AFTER_JITTER)),
            None => {
                // Clamped, not because a caller should count from zero or
                // ask for the thousandth retry, but because a shift is a
                // sharp thing to leave a public argument in front of.
                let doublings = retry.clamp(1, 16) - 1;
                let ceiling = RETRY_BASE_DELAY
                    .saturating_mul(2u32.saturating_pow(doublings))
                    .min(RETRY_MAX_DELAY);
                ceiling / 2 + jitter(ceiling / 2)
            }
        };
        if spent.saturating_add(wait) > self.budget {
            return None;
        }
        Some(wait)
    }
}

/// A random slice of `span`, from none of it to all of it.
///
/// Jitter is not decoration. An attempt is up to 40 model calls in a row and
/// a calibration run is several attempts at once, so a set of callers all
/// told "come back in a second" all come back in the same second and rate
/// limit each other again. A backoff schedule with no random component
/// preserves whatever collision produced it, and doubling the wait each time
/// preserves it at a slower tempo.
///
/// No `rand` dependency for this. The core has two dependencies, and what is
/// needed here is "not identical between processes", which the standard
/// library's randomly seeded hasher and the clock cover between them.
fn jitter(span: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos())
            .unwrap_or_default(),
    );
    // 53 bits is the whole of an f64 mantissa, so this is uniform over [0, 1).
    let fraction = (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64;
    span.mul_f64(fraction)
}

/// The provider's own `Retry-After`, when it sent one and it is a count of
/// seconds.
///
/// The header has an HTTP-date form too. It is ignored rather than parsed:
/// the core has two dependencies and a date parser would be the largest thing
/// in the crate, a missing header already has a sensible answer in the
/// backoff, and the providers this talks to send the seconds form.
///
/// Public so a caller that reads a 200 body before finding out the provider
/// refused can honour a header on that 200 the same way.
pub fn retry_after(resp: &ureq::Response) -> Option<Duration> {
    let secs: u64 = resp.header("Retry-After")?.trim().parse().ok()?;
    Some(Duration::from_secs(secs))
}

/// `X-RateLimit-Reset`, which OpenRouter sends with a free model's 429, as
/// time from now. Only the milliseconds since the epoch form is read; the
/// header has a duration form too, and a moment already past says nothing.
fn rate_limit_reset(resp: &ureq::Response) -> Option<Duration> {
    let at: u64 = resp.header("X-RateLimit-Reset")?.trim().parse().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Duration::from_millis(at).checked_sub(now)
}

/// Is this a model OpenRouter serves for free, the router over them included?
pub fn is_free_openrouter(url: &str, model: &str) -> bool {
    url.starts_with("https://openrouter.ai/")
        && (model == "openrouter/free" || model.ends_with(":free"))
}

/// One request's retrying: how many times it has been sent and what its
/// waits have cost so far, against the policy in force.
///
/// Public because the streaming path has to carry it across a response. A
/// provider refuses a request with a status, which [`send_json`] sees, or
/// with an error object inside a 200 body, which only whoever reads the body
/// sees, and both refusals count against one bound. With two counters a
/// stream could be sent `attempts` times for each of `attempts` statuses.
pub struct Retrying<'a> {
    policy: RetryPolicy,
    /// The longer bound, when the model is a free OpenRouter one.
    free: Option<RetryPolicy>,
    /// This request has been rate limited, so `free` is the bound in force.
    limited: bool,
    sent: u32,
    waited: Duration,
    /// Sits out one wait. False means it was abandoned.
    pause: Box<dyn FnMut(Duration) -> bool + 'a>,
}

impl<'a> Retrying<'a> {
    /// Nothing sent yet, under the policy the environment names.
    pub fn from_env() -> Self {
        Self::with_policy(RetryPolicy::from_env())
    }

    /// Nothing sent yet, under a policy the caller states. For a caller
    /// whose bound is part of what it measures: `zorp-eval bench` reports
    /// latency, and a latency number means nothing if the developer's shell
    /// got to choose how many times a request was sent.
    pub fn with_policy(policy: RetryPolicy) -> Self {
        Self {
            policy,
            free: None,
            limited: false,
            sent: 0,
            waited: Duration::ZERO,
            pause: Box::new(|wait| {
                std::thread::sleep(wait);
                true
            }),
        }
    }

    /// For a call somebody is watching and can stop. `pause` sits out each
    /// wait and returns false if it was abandoned, which ends the retrying.
    /// `free` is the bound to use once a free model has been rate limited,
    /// and `None` for every other model.
    pub fn watched(free: Option<RetryPolicy>, pause: impl FnMut(Duration) -> bool + 'a) -> Self {
        Self {
            free,
            pause: Box::new(pause),
            ..Self::from_env()
        }
    }

    /// [`retry_reason`], plus one case for a free model: any upstream error
    /// that rate limiting led to.
    fn reason(&self, code: u16, error: Option<&ProviderError>) -> Option<&'static str> {
        retry_reason(code, error.and_then(|e| e.provider.as_deref())).or_else(|| {
            (self.free.is_some()
                && matches!(code, 404 | 500..=599)
                && error.is_some_and(|e| e.rate_limited_before))
            .then_some("upstream provider error")
        })
    }

    /// The bound in force.
    fn bound(&self) -> RetryPolicy {
        self.free.filter(|_| self.limited).unwrap_or(self.policy)
    }

    /// How long to wait before the next send, or `None` to stop. A rate
    /// limited free model gets the ordinary quick retries first and then
    /// waits sized for a limit counted per minute.
    fn next_wait(&self, asked: Option<Duration>) -> Option<Duration> {
        let slow = self.free.is_some() && self.limited && self.sent >= DEFAULT_RETRY_ATTEMPTS;
        let asked = if slow {
            let least = if self.sent == DEFAULT_RETRY_ATTEMPTS {
                FREE_FIRST_WAIT
            } else {
                FREE_WAIT
            };
            Some(asked.unwrap_or_default().max(least + jitter(least / 2)))
        } else {
            asked
        };
        self.bound().delay(self.sent, self.waited, asked)
    }

    /// How many times the request has been sent so far, counting the first.
    pub fn sent(&self) -> u32 {
        self.sent
    }

    /// The provider refused with `code` and, when it named one, asked for
    /// `asked`. Wait and return true if the request should go again; false
    /// if the code is not one that is retried or the bound is spent. `said`
    /// is what the provider said, for the line on stderr, and `error` is the
    /// error object in its body, if any, which is what decides a 404.
    ///
    /// Loud, because a retry nobody can see is a run that got slower for no
    /// stated reason. One line per retry on stderr, which is where everything
    /// else in the workspace says this kind of thing and where a browser
    /// session's server log already goes.
    pub fn again(
        &mut self,
        url: &str,
        code: u16,
        error: Option<&ProviderError>,
        asked: Option<Duration>,
        said: &dyn std::fmt::Display,
    ) -> bool {
        let Some(why) = self.reason(code, error) else {
            return false;
        };
        self.limited |= code == 429 || error.is_some_and(|e| e.rate_limited_before);
        self.limited &= !error.is_some_and(|e| e.daily_limit);
        self.again_for(url, why, asked, said)
    }

    /// [`Retrying::again`] for a failure that has no status code: `why` is
    /// the reason already decided, such as [`CONNECTION_DROPPED`]. The same
    /// bound, the same backoff and the same line, so a connection the peer
    /// closed is not a second count of sends.
    pub fn again_for(
        &mut self,
        url: &str,
        why: &str,
        asked: Option<Duration>,
        said: &dyn std::fmt::Display,
    ) -> bool {
        let Some(wait) = self.next_wait(asked) else {
            return false;
        };
        eprintln!(
            "zorp: {url}: {why} ({said}), waiting {:.1}s and sending again \
             (try {} of {})",
            wait.as_secs_f64(),
            self.sent + 1,
            self.bound().attempts
        );
        if !(self.pause)(wait) {
            return false;
        }
        self.waited += wait;
        true
    }

    /// The tail of a give-up error for `code`: how many tries it took, how
    /// long they waited and the two variables that bound it. Empty for a code
    /// that is never retried, because then there was nothing to give up on.
    ///
    /// A run losing half its attempts to rate limiting should be able to say
    /// that from one error line, rather than from somebody noticing a tally
    /// later.
    pub fn exhausted(&self, code: u16, error: Option<&ProviderError>) -> String {
        self.reason(code, error)
            .map_or_else(String::new, |reason| self.exhausted_for(reason))
    }

    /// [`Retrying::exhausted`] for a reason already decided.
    pub fn exhausted_for(&self, reason: &str) -> String {
        format!(
            " (still {reason} after {} {}, {:.1}s of waiting; \
             {RETRY_ATTEMPTS_VAR} and {RETRY_BUDGET_VAR} bound this)",
            self.sent,
            if self.sent == 1 { "try" } else { "tries" },
            self.waited.as_secs_f64(),
        )
    }
}

/// How much of a non-2xx response body gets included in the error message.
/// Enough for any real provider error, small enough to never bloat a message.
const ERROR_BODY_CAP: u64 = 8 * 1024;

/// Send the request, send it again while the provider is asking to be asked
/// again, and turn a status it will not take back into an error that quotes
/// the body. Providers put the useful part ("invalid api key", "model not
/// found", "context length exceeded") in the body, and ureq's own Display
/// drops it.
///
/// Public because `zorp-agent`'s streaming path has to build and send its own
/// request, and it needs both of these behaviors to be the same ones. It had
/// its own copy of the error handling with a comment saying it mirrored this
/// function, and a copy that has to be kept in step by hand is how the
/// streaming path ended up without a timeout for as long as it did.
///
/// Retrying on a status stops here, before anything reaches the caller; the
/// status body is read, capped, only to decide and to quote. A
/// provider can also refuse inside a 200 body, and a caller that finds one
/// there before handing anything up sends again through
/// [`send_json_retrying`] with the same [`Retrying`], so the bound is one
/// bound. Once bytes have been handed to a caller a second send would replay
/// the start of one answer over the middle of another, so nothing retries
/// past that point.
pub fn send_json(req: ureq::Request, body: Value) -> Result<ureq::Response, BoxErr> {
    send_json_retrying(&req, &body, &mut Retrying::from_env())
}

/// [`send_json`] with the retry state held by the caller, for a caller that
/// has to read the body before it knows whether the provider took the request.
pub fn send_json_retrying(
    req: &ureq::Request,
    body: &Value,
    retrying: &mut Retrying,
) -> Result<ureq::Response, BoxErr> {
    loop {
        retrying.sent += 1;
        // The request is cloned rather than consumed because it may be sent
        // again: it is a URL, a method and a few headers, so the copy is
        // nothing. The body is passed by reference and never copied at all,
        // which matters because a body here is a whole conversation.
        match req.clone().send_json(body) {
            Ok(resp) => return Ok(resp),
            Err(ureq::Error::Status(code, resp)) => {
                let url = resp.get_url().to_string();
                let asked = retry_after(&resp)
                    .or_else(|| retrying.free.and_then(|_| rate_limit_reset(&resp)));
                // The body is read before the decision and not after it,
                // because for a 404 the decision is in the body: one naming
                // an upstream provider is that upstream's failure relayed,
                // one naming none is ours.
                let text = error_body(resp);
                let error = ProviderError::in_payload(&text);
                let said = match error.as_ref().and_then(|e| e.provider.as_ref()) {
                    Some(name) => format!("status code {code} from {name}"),
                    None => format!("status code {code}"),
                };
                // Nothing to retry, or nothing left to retry with. Either way
                // the caller gets the status and the body behind it.
                if !retrying.again(&url, code, error.as_ref(), asked, &said) {
                    return Err(status_error(&url, code, &text, retrying, error.as_ref()));
                }
            }
            // A connection the peer closed before a status line is a
            // dropped stream with nothing in it: nothing reached the caller
            // and nothing was generated, so it goes again under the same
            // bound as a 429. A timeout is not that, and is never re-sent.
            Err(e) => {
                if connection_dropped(&e)
                    && retrying.again_for(req.url(), CONNECTION_DROPPED, None, &e)
                {
                    continue;
                }
                return Err(transport_error(e, retrying));
            }
        }
    }
}

/// Keep a response-header timeout as legible as a response-body timeout.
///
/// ureq preserves the timed-out `io::Error` while it reads headers, so this
/// path can use the error chain instead of the clock that `stream_sse` needs
/// after ureq's chunk decoder has discarded the original error kind.
fn transport_error(error: ureq::Error, retrying: &Retrying) -> BoxErr {
    if error.kind() == ureq::ErrorKind::Io && error_chain_timed_out(&error) {
        let limit = read_timeout_secs();
        format!(
            "the provider sent nothing for {limit} seconds while zorp waited \
             for response headers; set {READ_TIMEOUT_VAR} to wait longer \
             (the transport said: {error})"
        )
        .into()
    } else if connection_dropped(&error) {
        format!("{error}{}", retrying.exhausted_for(CONNECTION_DROPPED)).into()
    } else {
        error.into()
    }
}

fn error_chain_timed_out(error: &(dyn std::error::Error + 'static)) -> bool {
    io_error_in_chain(error, |kind| kind == std::io::ErrorKind::TimedOut)
}

/// Did the peer close the connection under this error?
///
/// The kinds a dead peer produces and nothing else. rustls reports a TCP
/// close with no TLS close handshake as `UnexpectedEof`, "peer closed
/// connection without sending TLS close_notify", which is the line 6 of 35
/// benchmark trials died on. A plain socket reports a reset, ureq reports a
/// close before the status line as `ConnectionAborted`, and a write to a
/// closed peer is a broken pipe. A timeout is none of these and is never
/// retried; the chain is checked for one first, so a timeout wearing another
/// kind's clothes cannot get in this way either. An error that is neither is
/// not retried, because a retry on a transport error nobody can classify is
/// the wrong default.
///
/// Public so `stream_sse`, which reads the body itself, asks the same
/// question of the same kinds.
pub fn connection_dropped(error: &(dyn std::error::Error + 'static)) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
    !error_chain_timed_out(error)
        && io_error_in_chain(error, |kind| {
            matches!(
                kind,
                UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe
            )
        })
}

fn io_error_in_chain(
    error: &(dyn std::error::Error + 'static),
    is: impl Fn(std::io::ErrorKind) -> bool,
) -> bool {
    let mut current = Some(error);
    while let Some(error) = current {
        if error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| is(error.kind()))
        {
            return true;
        }
        current = error.source();
    }
    false
}

/// The body behind a status, capped and trimmed.
fn error_body(resp: ureq::Response) -> String {
    let mut bytes = Vec::new();
    use std::io::Read;
    let _ = resp
        .into_reader()
        .take(ERROR_BODY_CAP)
        .read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// The error a status the provider will not take back becomes.
///
/// The shape of the first half is unchanged, because other things match on
/// it. The tail is [`Retrying::exhausted`]: a request that was sent more than
/// once says so.
fn status_error(
    url: &str,
    code: u16,
    text: &str,
    retrying: &Retrying,
    error: Option<&ProviderError>,
) -> BoxErr {
    let mut message = if text.is_empty() {
        format!("{url}: status code {code}")
    } else {
        format!("{url}: status code {code}: {text}")
    };
    message.push_str(&retrying.exhausted(code, error));
    message.into()
}

/// Buffered primitive: POST an arbitrary JSON body to an arbitrary URL with
/// arbitrary headers; return the full parsed response. No path/auth/shape opinions.
/// A non-2xx status becomes an error that includes the response body, and so
/// does a 200 whose body is an error object: the provider said what happened
/// and the caller gets those words, not "no choices in response".
pub fn zorp_raw(url: &str, headers: &[(&str, &str)], body: Value) -> Result<Value, BoxErr> {
    let mut req = http_agent().post(url);
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let mut retrying = Retrying::from_env();
    loop {
        let resp = send_json_retrying(&req, &body, &mut retrying)?;
        let asked = retry_after(&resp);
        let value: Value = resp.into_json()?;
        let Some(error) = ProviderError::in_body(&value) else {
            return Ok(value);
        };
        // Nothing has reached the caller: the body was parsed whole and is
        // about to be dropped, so sending again is as clean as it is for a
        // status, and it is the same bound.
        let said = format!("{error} inside a 200 body");
        if error
            .code
            .is_some_and(|code| retrying.again(url, code, Some(&error), asked, &said))
        {
            continue;
        }
        let tail = error
            .code
            .map_or(String::new(), |c| retrying.exhausted(c, Some(&error)));
        return Err(format!(
            "{url}: the provider reported an error inside a 200 response: {error}{tail}"
        )
        .into());
    }
}

/// Read the four env knobs, applying defaults for base_url and model.
pub fn env_config() -> (String, Option<String>, String, Option<String>) {
    let base =
        std::env::var("ZORP_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".to_string());
    let key = std::env::var("ZORP_API_KEY").ok();
    let model = std::env::var("ZORP_MODEL").unwrap_or_else(|_| "gpt-4o".to_string());
    let system = std::env::var("ZORP_SYSTEM").ok();
    (base, key, model, system)
}

/// Convenience: build a single-user-message body, POST to <base_url>/chat/completions
/// with optional Bearer auth, return the assistant text ("" on a tool-only turn).
pub fn zorp_to(
    prompt: &str,
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
) -> Result<String, BoxErr> {
    let url = join_url(base_url, "chat/completions");
    let body = build_body(None, prompt, model);
    let auth = api_key.map(|k| format!("Bearer {k}"));
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(a) = &auth {
        headers.push(("Authorization", a.as_str()));
    }
    let resp = zorp_raw(&url, &headers, body)?;
    extract_content(&resp)
}

/// Ergonomic: read env config (incl. optional ZORP_SYSTEM), send, return text.
pub fn zorp(prompt: &str) -> Result<String, BoxErr> {
    let (base, key, model, system) = env_config();
    let url = join_url(&base, "chat/completions");
    let body = build_body(system.as_deref(), prompt, &model);
    let auth = key.map(|k| format!("Bearer {k}"));
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(a) = &auth {
        headers.push(("Authorization", a.as_str()));
    }
    let resp = zorp_raw(&url, &headers, body)?;
    extract_content(&resp)
}

/// Streaming primitive: force stream:true, POST, and deliver each SSE chunk's
/// `choices[0].delta` to `on_delta`; accumulate delta.content into the return String.
/// If the server ignores streaming (no `data:` frames), fall back to buffered: parse
/// the whole body and deliver one synthetic {"content": ...} delta, never silent-empty.
pub fn zorp_stream(
    url: &str,
    headers: &[(&str, &str)],
    mut body: Value,
    mut on_delta: impl FnMut(&Value),
) -> Result<String, BoxErr> {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("stream".to_string(), Value::Bool(true));
    }
    let mut req = http_agent().post(url);
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let resp = send_json(req, body)?;

    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(resp.into_reader());
    // One line buffer reused across frames: read_line + clear instead of a
    // fresh String allocation per SSE frame.
    let mut line = String::new();
    let mut acc = String::new();

    // Find the first non-empty line to decide SSE vs buffered.
    let first = loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            // An empty 200 body must not silently succeed. Surface it (the
            // spec's "never silent-empty" guarantee).
            return Err("empty response body".into());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // SSE comment/heartbeat lines start with ':'. Some proxies emit one
        // before the first data frame. Skip them so they don't trigger the
        // non-SSE fallback (a stray comment must not hard-fail a real stream).
        if trimmed.starts_with(':') {
            continue;
        }
        break trimmed;
    };

    if let Some(payload) = first.strip_prefix("data:") {
        // SSE path: process the first frame, then the rest.
        handle_frame(payload.trim(), &mut acc, &mut on_delta)?;
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(payload) = trimmed.strip_prefix("data:") {
                let payload = payload.trim();
                if payload == "[DONE]" {
                    break;
                }
                handle_frame(payload, &mut acc, &mut on_delta)?;
            }
        }
    } else {
        // Non-SSE fallback: reassemble the whole body and parse as buffered.
        // The joining '\n' can double up with read_line's kept newline; JSON
        // ignores the extra whitespace.
        let mut whole = first.to_string();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            whole.push('\n');
            whole.push_str(&line);
        }
        let resp: Value = serde_json::from_str(&whole)?;
        let content = extract_content(&resp)?;
        on_delta(&json!({"content": content}));
        acc.push_str(&content);
    }
    Ok(acc)
}

/// One frame: a delta goes to the caller, an error object the provider put in
/// the stream is named instead of dropped. Not retried here: this primitive
/// is the one-shot CLI's, and `zorp-agent`'s `stream_sse` is the path that
/// sends again.
fn handle_frame(
    payload: &str,
    acc: &mut String,
    on_delta: &mut impl FnMut(&Value),
) -> Result<(), BoxErr> {
    if let Some(error) = ProviderError::in_payload(payload) {
        return Err(format!("{IN_STREAM_ERROR}: {error}").into());
    }
    if let Some(delta) = parse_sse_delta(payload) {
        if let Some(t) = delta.get("content").and_then(|v| v.as_str()) {
            acc.push_str(t);
        }
        on_delta(&delta);
    }
    Ok(())
}

/// Interactive env bootstrap: prompt (on `prompts`) for each knob, read answers
/// from `input`, and return the (var, value) pairs the user actually set (blanks
/// skipped). The binary prints these as `export VAR="value"`; the agent's wizard
/// reuses it for its first section.
pub fn init_exports(
    input: &mut impl std::io::BufRead,
    prompts: &mut impl std::io::Write,
) -> std::io::Result<Vec<(String, String)>> {
    let fields = [
        ("ZORP_BASE_URL", "Base URL [http://localhost:11434/v1]: "),
        ("ZORP_API_KEY", "API key (blank for none): "),
        ("ZORP_MODEL", "Model [gpt-4o]: "),
        ("ZORP_SYSTEM", "System prompt (blank for none): "),
    ];
    let mut out = Vec::new();
    for (var, prompt) in fields {
        write!(prompts, "{prompt}")?;
        prompts.flush()?;
        let mut line = String::new();
        input.read_line(&mut line)?;
        let val = line.trim();
        if !val.is_empty() {
            out.push((var.to_string(), val.to_string()));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_body_user_only() {
        let b = build_body(None, "hi", "m");
        assert_eq!(b["model"], "m");
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
        assert_eq!(b["messages"][0]["role"], "user");
        assert_eq!(b["messages"][0]["content"], "hi");
    }

    #[test]
    fn build_body_with_system() {
        let b = build_body(Some("sys"), "hi", "m");
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[0]["content"], "sys");
        assert_eq!(msgs[1]["role"], "user");
    }

    #[test]
    fn join_url_variants() {
        assert_eq!(
            join_url("http://x/v1", "chat/completions"),
            "http://x/v1/chat/completions"
        );
        assert_eq!(
            join_url("http://x/v1/", "chat/completions"),
            "http://x/v1/chat/completions"
        );
        assert_eq!(
            join_url("http://x/v1", "/chat/completions"),
            "http://x/v1/chat/completions"
        );
    }

    #[test]
    fn extract_content_ok() {
        let r = json!({"choices":[{"message":{"content":"hello"}}]});
        assert_eq!(extract_content(&r).unwrap(), "hello");
    }

    #[test]
    fn extract_content_null_is_empty() {
        let r = json!({"choices":[{"message":{"tool_calls":[]}}]});
        assert_eq!(extract_content(&r).unwrap(), "");
    }

    #[test]
    fn extract_content_no_choices_errs() {
        let r = json!({"error":"x"});
        assert!(extract_content(&r).is_err());
    }

    #[test]
    fn parse_sse_delta_content() {
        let d = parse_sse_delta(r#"{"choices":[{"delta":{"content":"hi"}}]}"#).unwrap();
        assert_eq!(d["content"], "hi");
    }

    #[test]
    fn parse_sse_delta_done_none() {
        assert!(parse_sse_delta("[DONE]").is_none());
    }

    #[test]
    fn parse_sse_delta_bad_json_none() {
        assert!(parse_sse_delta("not json").is_none());
    }

    #[test]
    fn parse_sse_delta_no_delta_none() {
        assert!(parse_sse_delta(r#"{"choices":[{}]}"#).is_none());
    }

    /// The event OpenRouter sent, verbatim, as the only event of a 200
    /// stream, for nine of nine benchmark trials (ZOR-26). As a delta it is
    /// nothing, which is how the provider's own sentence got thrown away.
    const OVERLOADED: &str = r#"{"id":"gen-1788503823-rSnjToVnWKeIBMh0SRHz","object":"chat.completion.chunk","created":1788503823,"model":"nvidia/nemotron-3-ultra-550b-a55b:free","provider":"Nvidia","choices":[],"error":{"code":502,"message":"Upstream error from Nvidia: Service temporarily overloaded","metadata":{"error_type":"provider_unavailable"}}}"#;

    #[test]
    fn an_error_event_names_its_code_and_message() {
        assert!(parse_sse_delta(OVERLOADED).is_none());
        let error = ProviderError::in_payload(OVERLOADED).unwrap();
        assert_eq!(error.code, Some(502));
        assert_eq!(
            error.to_string(),
            "502 Upstream error from Nvidia: Service temporarily overloaded"
        );
        assert!(
            retry_reason(502, None).is_some(),
            "an overloaded upstream is a refusal, not a failure"
        );
    }

    /// A code that is never retried is still named. The retry decision is
    /// the caller's, made through `retry_reason`, not this parser's.
    #[test]
    fn an_error_event_with_a_code_that_is_never_retried_is_still_named() {
        let error = ProviderError::in_payload(
            r#"{"choices":[],"error":{"code":400,"message":"tool_choice is not supported"}}"#,
        )
        .unwrap();
        assert_eq!(error.code, Some(400));
        assert_eq!(error.to_string(), "400 tool_choice is not supported");
        assert!(retry_reason(400, None).is_none());
    }

    /// A gateway relaying an upstream's failure says whose it was, and the
    /// name is carried and shown. A body naming nobody, or naming an empty
    /// string, has no provider and reads as it always did.
    #[test]
    fn an_error_object_names_its_upstream_when_the_body_does() {
        let relayed = ProviderError::in_body(&json!({"error": {
            "message": "Provider returned error",
            "code": 404,
            "metadata": {"raw": "", "provider_name": "Nvidia", "is_byok": false}
        }}))
        .unwrap();
        assert_eq!(relayed.provider.as_deref(), Some("Nvidia"));
        assert_eq!(
            relayed.to_string(),
            "404 Provider returned error from Nvidia"
        );
        let ours = ProviderError::in_body(
            &json!({"error": {"message": "No endpoints found for x.", "code": 404}}),
        )
        .unwrap();
        assert_eq!(ours.provider, None);
        assert_eq!(ours.to_string(), "404 No endpoints found for x.");
        let blank = ProviderError::in_body(
            &json!({"error": {"message": "m", "code": 404, "metadata": {"provider_name": ""}}}),
        )
        .unwrap();
        assert_eq!(blank.provider, None);
    }

    /// The other shapes an error object arrives in, and the shapes that are
    /// not one.
    #[test]
    fn error_object_shapes() {
        // A string code that is a number is a number; one that is a word is
        // not a status and the message carries the sense.
        let coded =
            ProviderError::in_body(&json!({"error": {"code": "429", "message": "slow down"}}));
        assert_eq!(coded.unwrap().code, Some(429));
        let worded = ProviderError::in_body(
            &json!({"error": {"code": "invalid_api_key", "message": "bad key"}}),
        )
        .unwrap();
        assert_eq!(worded.code, None);
        assert_eq!(worded.to_string(), "bad key");
        // A bare string is a message with no code.
        let bare = ProviderError::in_body(&json!({"error": "model not found"})).unwrap();
        assert_eq!(
            (bare.code, bare.message.as_str()),
            (None, "model not found")
        );
        // An object with no message is shown whole rather than as nothing.
        let mute = ProviderError::in_body(&json!({"error": {"type": "overloaded"}})).unwrap();
        assert!(mute.message.contains("overloaded"));
        // Not errors: a delta, a null, the sentinel, junk, and content that
        // happens to be the word.
        assert!(
            ProviderError::in_body(&json!({"choices": [{"delta": {"content": "hi"}}]})).is_none()
        );
        assert!(ProviderError::in_body(&json!({"error": null, "choices": []})).is_none());
        assert!(ProviderError::in_payload("[DONE]").is_none());
        assert!(ProviderError::in_payload("not json").is_none());
        assert!(
            ProviderError::in_payload(r#"{"choices":[{"delta":{"content":"error"}}]}"#).is_none()
        );
    }

    #[test]
    fn init_exports_skips_blanks() {
        use std::io::Cursor;
        // base set, key blank, model set, system blank
        let mut input = Cursor::new("http://localhost:11434/v1\n\nqwen\n\n");
        let mut prompts = Vec::new();
        let pairs = init_exports(&mut input, &mut prompts).unwrap();
        assert_eq!(
            pairs,
            vec![
                (
                    "ZORP_BASE_URL".to_string(),
                    "http://localhost:11434/v1".to_string()
                ),
                ("ZORP_MODEL".to_string(), "qwen".to_string()),
            ]
        );
    }
}

/// The arithmetic of the bound, tested where it costs no wall clock.
///
/// Every case here hands [`RetryPolicy`] an explicit policy rather than
/// setting an environment variable, so nothing in this module can race
/// anything else in the suite and no test has to sleep to find out what the
/// schedule would have been.
#[cfg(test)]
mod retry_tests {
    use super::*;

    const ONE_MINUTE: Duration = Duration::from_secs(60);

    fn policy(attempts: u32) -> RetryPolicy {
        RetryPolicy {
            attempts,
            budget: ONE_MINUTE,
        }
    }

    /// The kinds a dead peer produces are a dropped connection, wherever in
    /// the chain ureq put them. A timeout and a refused connect are not,
    /// and a timeout is not even when it sits under a dropped kind.
    #[test]
    fn a_dropped_connection_is_told_from_a_timeout_and_from_a_refusal() {
        use std::io::{Error, ErrorKind};
        let rustls_eof = Error::new(
            ErrorKind::UnexpectedEof,
            "peer closed connection without sending TLS close_notify",
        );
        assert!(connection_dropped(&rustls_eof));
        assert!(connection_dropped(&ureq::Error::from(Error::from(
            ErrorKind::ConnectionReset
        ))));
        // ureq wraps a status-line read failure in an io::Error carrying
        // its own error, which carries the original underneath.
        let wrapped = Error::new(
            ErrorKind::ConnectionAborted,
            ureq::Error::from(Error::from(ErrorKind::ConnectionAborted)),
        );
        assert!(connection_dropped(&ureq::Error::from(wrapped)));

        assert!(!connection_dropped(&Error::from(ErrorKind::TimedOut)));
        assert!(!connection_dropped(&Error::from(
            ErrorKind::ConnectionRefused
        )));
        // `io::Error::source` skips its own inner error and returns that
        // error's source, so the timeout has to sit one wrapper down to be
        // in the chain at all, which is where ureq puts it.
        let timeout_underneath = Error::new(
            ErrorKind::UnexpectedEof,
            ureq::Error::from(Error::from(ErrorKind::TimedOut)),
        );
        assert!(!connection_dropped(&timeout_underneath));
    }

    #[test]
    fn a_provider_named_only_at_the_top_of_the_chunk_is_read_and_not_said_twice() {
        let chunk = serde_json::json!({
            "provider": "Nvidia",
            "choices": [],
            "error": {"code": 502, "message": "Upstream error from Nvidia: overloaded",
                      "metadata": {"error_type": "provider_unavailable"}}
        });
        let error = ProviderError::in_body(&chunk).expect("an error object");
        assert_eq!(error.provider.as_deref(), Some("Nvidia"));
        assert_eq!(
            error.to_string(),
            "502 Upstream error from Nvidia: overloaded"
        );
        let named = serde_json::json!({"error": {"code": 404, "message": "Provider returned error",
            "metadata": {"provider_name": "Nvidia"}}});
        assert_eq!(
            ProviderError::in_body(&named)
                .expect("an error object")
                .to_string(),
            "404 Provider returned error from Nvidia"
        );
    }

    #[test]
    fn only_a_provider_asking_to_be_asked_again_is_retried() {
        assert_eq!(retry_reason(429, None), Some("rate limited"));
        assert_eq!(retry_reason(502, None), Some("overloaded upstream"));
        assert_eq!(retry_reason(503, None), Some("unavailable"));
        for refused in [400, 401, 403, 404, 422, 500, 504] {
            assert_eq!(retry_reason(refused, None), None, "for {refused}");
        }
        // A 404 is the upstream's when the body names one and ours when it
        // does not. The name changes nothing else: a 400 or a 401 is ours
        // whoever relayed it.
        assert_eq!(
            retry_reason(404, Some("Nvidia")),
            Some("upstream provider error")
        );
        for refused in [400, 401, 403, 422, 500, 504] {
            assert_eq!(retry_reason(refused, Some("Nvidia")), None, "for {refused}");
        }
    }

    /// Four sends means three retries, and the fourth retry is where it
    /// stops. Off-by-one here is the difference between the bound and no
    /// bound at all.
    #[test]
    fn the_attempt_count_is_a_count_of_sends() {
        let policy = policy(4);
        for retry in 1..=3 {
            assert!(
                policy.delay(retry, Duration::ZERO, None).is_some(),
                "retry {retry} was refused inside the bound"
            );
        }
        assert!(policy.delay(4, Duration::ZERO, None).is_none());
        // 1 is the off switch: the request is sent once and never again.
        let once = super::RetryPolicy {
            attempts: 1,
            budget: ONE_MINUTE,
        };
        assert!(once.delay(1, Duration::ZERO, None).is_none());
    }

    /// The backoff grows, and every wait stays inside the window its retry
    /// number allows. Bounds rather than an exact number, because the jitter
    /// is the point.
    #[test]
    fn the_backoff_doubles_and_is_never_the_same_wait_twice() {
        let policy = policy(8);
        for retry in 1..=4u32 {
            let ceiling = RETRY_BASE_DELAY * 2u32.pow(retry - 1);
            for _ in 0..64 {
                let wait = policy.delay(retry, Duration::ZERO, None).unwrap();
                assert!(
                    wait >= ceiling / 2 && wait <= ceiling,
                    "retry {retry} waited {wait:?}, outside [{:?}, {ceiling:?}]",
                    ceiling / 2
                );
            }
        }
        // Sixty four draws landing on one value would mean no jitter at all,
        // which is the failure this is here to catch.
        let waits: std::collections::BTreeSet<_> = (0..64)
            .filter_map(|_| policy.delay(1, Duration::ZERO, None))
            .collect();
        assert!(waits.len() > 1, "every backoff was the same wait");
    }

    /// What the provider asked for is a floor, never a ceiling.
    #[test]
    fn a_retry_after_is_waited_out_in_full() {
        let policy = policy(4);
        let asked = Duration::from_secs(3);
        for _ in 0..32 {
            let wait = policy.delay(1, Duration::ZERO, Some(asked)).unwrap();
            assert!(
                wait >= asked,
                "waited {wait:?}, less than the {asked:?} asked"
            );
            assert!(
                wait <= asked + RETRY_AFTER_JITTER,
                "waited {wait:?}, well past the {asked:?} asked"
            );
        }
    }

    /// The other bound. A provider that asks for longer than the budget is
    /// not haggled with, it is believed and given up on.
    #[test]
    fn a_wait_that_will_not_fit_the_budget_stops_the_retrying() {
        let policy = RetryPolicy {
            attempts: 4,
            budget: Duration::from_secs(30),
        };
        assert!(policy
            .delay(1, Duration::ZERO, Some(Duration::from_secs(600)))
            .is_none());
        // And the budget counts what earlier retries already spent, so a
        // request cannot creep past it one wait at a time.
        assert!(policy
            .delay(1, Duration::from_secs(29), Some(Duration::from_secs(5)))
            .is_none());
        assert!(policy
            .delay(1, Duration::from_secs(20), Some(Duration::from_secs(5)))
            .is_some());
    }

    /// A budget of zero is the off switch that does not need the count
    /// changed, and it must not be reachable by accident: an unset or
    /// nonsense variable means the default and not "never retry".
    #[test]
    fn the_bound_comes_from_the_environment_and_falls_back_to_the_default() {
        let zero = RetryPolicy {
            attempts: 4,
            budget: Duration::ZERO,
        };
        assert!(zero.delay(1, Duration::ZERO, None).is_none());
        assert_eq!(
            RetryPolicy::default(),
            RetryPolicy {
                attempts: DEFAULT_RETRY_ATTEMPTS,
                budget: Duration::from_secs(DEFAULT_RETRY_BUDGET_SECS),
            }
        );
    }

    /// A rate limited free model, with the waits recorded and not slept.
    fn free(waits: &mut Vec<u64>) -> Retrying<'_> {
        Retrying {
            sent: 1,
            ..Retrying::watched(
                Some(RetryPolicy {
                    attempts: FREE_RETRY_ATTEMPTS,
                    budget: Duration::from_secs(FREE_RETRY_BUDGET_SECS),
                }),
                |wait| {
                    waits.push(wait.as_secs());
                    true
                },
            )
        }
    }

    /// Fail with `body` until the retrying stops.
    fn fail(mut retrying: Retrying, code: u16, body: &Value, asked: Option<Duration>) -> Duration {
        let error = ProviderError::in_body(body);
        while retrying.again("u", code, error.as_ref(), asked, &"no") {
            retrying.sent += 1;
        }
        retrying.waited
    }

    fn relayed(code: u16, previous: Value) -> Value {
        json!({"error": {"code": code, "message": "Provider returned error", "metadata":
            {"provider_name": "Nvidia", "previous_errors": previous}}})
    }

    fn per_minute() -> Value {
        json!([{"code": 429, "message": "Rate limit exceeded: free-models-per-min. "}])
    }

    #[test]
    fn only_openrouters_free_models_are_free() {
        let openrouter = "https://openrouter.ai/api/v1/chat/completions";
        assert!(is_free_openrouter(openrouter, "openrouter/free"));
        assert!(is_free_openrouter(openrouter, "google/gemma:free"));
        assert!(!is_free_openrouter(openrouter, "openrouter/auto"));
        assert!(!is_free_openrouter(openrouter, "google/gemma"));
        assert!(!is_free_openrouter("http://localhost:11434/v1", "x:free"));
        assert!(!is_free_openrouter(
            "https://openrouter.ai.evil.test/",
            "x:free"
        ));
    }

    /// Quick retries, then waits a per minute limit can clear in, and a
    /// total that stays inside the budget.
    #[test]
    fn a_rate_limited_free_model_is_waited_for() {
        for (code, body) in [
            (429, relayed(429, json!([]))),
            (404, relayed(404, per_minute())),
            (500, relayed(500, per_minute())),
        ] {
            let mut waits = Vec::new();
            let waited = fail(free(&mut waits), code, &body, None);
            assert!(waits[..3].iter().all(|w| *w < 3), "{code}: {waits:?}");
            assert!((20..=30).contains(&waits[3]), "{code}: {waits:?}");
            assert!(
                waits[4..].iter().all(|w| (40..=60).contains(w)),
                "{waits:?}"
            );
            assert!(
                (200..=300).contains(&waited.as_secs()),
                "{code}: {waited:?}"
            );
        }
    }

    #[test]
    fn what_waiting_cannot_fix_is_not_waited_for() {
        let daily = json!([{"code": 429, "message": "Rate limit exceeded: free-models-per-day. "}]);
        for (code, body, tries) in [
            (400, relayed(400, per_minute()), 0),
            (401, relayed(401, per_minute()), 0),
            (
                404,
                json!({"error": {"code": 404, "message": "No such model"}}),
                0,
            ),
            (500, relayed(500, json!([])), 0),
            (404, relayed(404, json!([])), 3),
            (404, relayed(404, daily), 3),
        ] {
            let mut waits = Vec::new();
            fail(free(&mut waits), code, &body, None);
            assert_eq!(waits.len(), tries, "{body}: {waits:?}");
            assert!(waits.iter().all(|w| *w < 3), "{body}: {waits:?}");
        }
        // A paid model keeps the bound it had, whatever led to the error.
        let mut waits = Vec::new();
        let paid = Retrying {
            free: None,
            ..free(&mut waits)
        };
        fail(paid, 429, &relayed(429, per_minute()), None);
        assert_eq!(waits.len(), 3, "{waits:?}");
        assert!(waits.iter().all(|w| *w < 3), "{waits:?}");
    }

    #[test]
    fn a_free_model_waits_as_long_as_it_was_asked_to_or_not_at_all() {
        let body = relayed(429, json!([]));
        let mut waits = Vec::new();
        fail(free(&mut waits), 429, &body, Some(Duration::from_secs(70)));
        assert_eq!(waits, [70, 70, 70, 70]);
        let mut waits = Vec::new();
        fail(
            free(&mut waits),
            429,
            &body,
            Some(Duration::from_secs(3600)),
        );
        assert!(waits.is_empty(), "{waits:?}");
    }

    /// Milliseconds since the epoch and still ahead, or nothing.
    #[test]
    fn the_rate_limit_reset_header_is_read_as_time_from_now() {
        let reset = |value: String| {
            let head = format!("HTTP/1.1 429 No\r\nX-RateLimit-Reset: {value}\r\n\r\n");
            rate_limit_reset(&head.parse().unwrap())
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let wait = reset((now + 45_000).to_string()).unwrap();
        assert!((40..=45).contains(&wait.as_secs()), "{wait:?}");
        assert_eq!(reset((now - 1_000).to_string()), None);
        assert_eq!(reset("58s".into()), None);
    }

    #[test]
    fn an_abandoned_wait_ends_the_retrying() {
        let mut asked = 0;
        let retrying = Retrying {
            sent: DEFAULT_RETRY_ATTEMPTS,
            ..Retrying::watched(Some(RetryPolicy::free_from_env()), |_| {
                asked += 1;
                false
            })
        };
        fail(retrying, 429, &relayed(429, json!([])), None);
        assert_eq!(asked, 1);
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;
    use std::sync::Mutex;

    static ENV: Mutex<()> = Mutex::new(());

    #[test]
    fn the_default_read_timeout_outlasts_a_cold_model_load() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var(READ_TIMEOUT_VAR);
        // A cold 4B measured 131 seconds to first response. The default has to
        // clear that with room, or a new user's first message fails.
        assert!(read_timeout_secs() >= 180, "got {}", read_timeout_secs());
    }

    #[test]
    fn the_read_timeout_is_overridable() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var(READ_TIMEOUT_VAR, "42");
        assert_eq!(read_timeout_secs(), 42);
        std::env::remove_var(READ_TIMEOUT_VAR);
    }

    /// Nonsense and zero fall back rather than producing an agent that times
    /// out instantly.
    #[test]
    fn a_bad_override_falls_back_to_the_default() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        for bad in ["0", "-5", "soon", ""] {
            std::env::set_var(READ_TIMEOUT_VAR, bad);
            assert_eq!(
                read_timeout_secs(),
                DEFAULT_READ_TIMEOUT_SECS,
                "for {bad:?}"
            );
        }
        std::env::remove_var(READ_TIMEOUT_VAR);
    }
}
