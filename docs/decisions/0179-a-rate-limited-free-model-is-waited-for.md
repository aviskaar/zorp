---
status: accepted
date: 2026-12-30
---

# A rate limited free model is waited for, in view, for up to five minutes

**Decision:** When a free OpenRouter model (`openrouter/free`, or any id
ending in `:free`) is rate limited, the agent's model call keeps trying for up
to 300 seconds of waiting instead of giving up after about three. The person
sees a line before each long wait, and Stop ends it.

**Why.** Free models are limited per minute. The bound in
[0072](0072-a-provider-asking-to-be-asked-again-is-asked-again-a-bounded.md)
is four sends, which without a `Retry-After` is about three seconds. A turn
died on it several times in a row and went through when the person typed "try
again" a little later.

**What counts.** A 429, or an upstream 404 or 5xx whose
`metadata.previous_errors` hold a 429, which is how the router reports that it
ran out of models to try. Once a request has been limited, a later upstream
error on the same request is waited out too. A 400, a 401, a 404 naming no
upstream and an upstream error with no rate limit behind it behave as before.
So does a spent daily allowance (`free-models-per-day`), which minutes do not
bring back. Paid models are unchanged.

**The waits.** The same quick retries first, then 20 to 30 seconds, then 40 to
60 each time, 12 sends at most. A `Retry-After`, or OpenRouter's
`X-RateLimit-Reset` in milliseconds, is waited out in full from the first
retry, and one that does not fit the budget ends the retrying.
`ZORP_RETRY_ATTEMPTS` and `ZORP_RETRY_BUDGET_SECS` override both numbers, and a
run deadline (`ZORP_DEADLINE_SECS`) caps the budget.

**What changed since 0072.** It kept the bound short because a minute of
spinner looks broken, and ruled out telling the browser because of the
plumbing. Both held for a wait nobody could see. This one is announced through
the existing `notice` event, which the browser, the Mac app and the terminal
already draw, for one more callback on `Model::complete_streaming`. The wait
checks the cancel flag ten times a second, for every model.

**Only the streaming path.** A buffered call (titles, summaries, compaction)
has no cancel flag and nowhere to show a line, so it keeps the short bound.

**The cost.** The budget is per model call, not per turn, so a turn whose
every call is limited and then recovers can be long. One that never recovers
ends at the first call, after five minutes. A scheduled job takes the same
path: the scheduler runs one job at a time, so others wait for it.
