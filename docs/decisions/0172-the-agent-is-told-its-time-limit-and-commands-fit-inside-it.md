---
status: accepted
date: 2026-12-23
---

# The agent is told its time limit, and commands fit inside it

**Decision:** `ZORP_DEADLINE_SECS` gives a run a time limit in seconds,
counted from the first `Context` the process builds, so every agent in an
ensemble shares one clock. Unset, nothing changes. Set, three things happen.
The system prompt gets one line naming the total limit. Every tool result
ends with a short note such as `[time left: 9m]`. And `run_command` cuts its
timeout, asked for or the 120 second default, to the time left less 20
seconds, and says so at the end of the result. Separately, and with or
without a deadline, a `timeout_secs` above 600 is clamped to 600 and the
result says `timeout_secs is in seconds; clamped to 600.` The Harbor adapter
sets the variable from the task's agent timeout, less 30 seconds.

**Why.** In Terminal-Bench 2.0 runs with limits of 15, 30 and 60 minutes,
Qwen4-35B-A3B and Muse-Glimmer lost most failed tasks to Harbor's
`AgentTimeoutError`. The agent had no idea of its budget. Models passed
`timeout_secs` of 600 (69 calls), 900 (18), 30000 (33, which reads as
milliseconds) and 120000 (1), and several trials spent ten of fifteen
minutes inside one command. 30000 was already clamped to 600 by the sandbox,
but silently, so the model learned nothing.

**Where each piece sits.**

- The prompt line names the total, never the time left, so the system
  prompt does not change during a run and its cached prefix holds.
- The time note goes on the end of the tool message, after `RepeatGuard`
  and `FailureGuard` have read the result. A changing clock inside the
  content they compare would hide a repeat. It is also after the three
  header lines `summary_from_content` reads.
- The clamp sits in `Context::run_command_for`, the one path a model's
  command takes. The verify gate's command goes to the sandbox directly
  and is not clamped.
- The clamp note has no number in it, so two identical calls still look
  identical to the repeat guard.

**Harbor.** Harbor hands the agent timeout only to its oracle agent. The
adapter reads it back: `task.toml` beside the environment's directory for
`[agent] timeout_sec`, and the trial's `config.json` for
`override_timeout_sec`, `max_timeout_sec` and the multipliers, as
`Trial._compute_agent_timeout_sec` does. That is Harbor internals and not an
API, so any read that fails sets no deadline rather than a wrong one. Per
step limits of multi-step trials are not read. A value passed with `--ae`
still wins.

**Not done.** The agent is not stopped at the deadline; Harbor already does
that. A model that ignores the note still runs out of time.
