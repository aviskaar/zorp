---
status: accepted
date: 2026-12-20
---

# The Assistant is one long thread with a task list and a scheduler

**Decision:** The Mac app gets a third mode, in the order Chat, Assistant, RL
Studio. The Assistant is one conversation that never ends, on the fixed
session id `assistant`, with a task list, scheduled jobs and pings that the
app shows as macOS notifications.

**It reuses the conversation.** The thread is an ordinary session: the same
turn route, store, compaction, event stream, approval and model picker. It is
left out of the Chat sidebar. The only new state is `assistant.json` beside
the session store (`zorp-agent/src/assistant.rs`), listed in `state.rs` so it
can be seen and cleared.

**Two tools, for this thread only.** `tasks` (add, list, done, undo, remove)
is allowed like a read, because it only touches the person's list.
`schedule` (add, list, cancel) is Ask under every preset except `list`, so a
person approves every job before it exists. A job is a prompt and one of
three schedules: once, every N minutes (at least 5), or daily at a local
`HH:MM`. A reminder pings and runs no model. At most 50 jobs wait at once.

**The scheduler runs a job, it never widens one.** A loop in `zorp-web`
(`zorp-web/src/assistant.rs`) looks every 30 seconds. A due run starts a turn
on the thread through `spawn_turn` with the same policy and approver as a
typed message, so a call that needs approval waits for a person and is
denied after the existing five minutes. A run never interleaves with a
running turn; it waits for the next tick. With no workspace it is skipped and
a ping says why. Missed slots collapse into one run. A job's message is put in
the thread labelled as a scheduled job set up earlier, because its prompt may
have been written by a model.

**Scope.** Jobs run only while Zorp is open; a launchd agent can come later.
"All local" is a default and not a lock: the tab says when the model is not
on this Mac. Cross-conversation memory stays the per-message toggle. The web
client gets the routes and not the tab yet. No cron syntax and no cron crate:
three schedule shapes cover what people ask for, and `chrono`, already in the
lockfile through `zorp-track`, does the local time.
