---
status: accepted
date: 2026-12-22
---

# "Test this model" runs the tryout from the settings screen

**Decision:** The browser and the Mac app get a "Test this model" button,
under the model form in Settings and on the last step of first-run setup. It
runs `zorp-agent tryout` (ADR 0164) against the model that is configured and
shows the result, so a person learns whether the model can drive the agent
before real work fails.

**There is one implementation.** The loop that runs every task and builds
the report moved out of the `tryout` command in `main.rs` into
`zorp_agent::tryout::run_all`. The CLI calls it and `zorp-web/src/tryout.rs`
calls it. Nothing in `zorp-web`, TypeScript or Swift runs a task, grades one
or words the block. The server returns the library's `Report` and the text
`render` made, untouched, and the Copy button copies that text.

**The server calls the library and still needs the program.** `zorp-web`
already depends on `zorp-agent`, so it calls `run_all` directly. That keeps
the cancel flag, which kills the running task's process group, and gives
progress per task without reading another process's stderr. But each task is
run by the `zorp-agent` program itself, and `zorp-web` is not that program.
It looks beside its own executable and then on `PATH`. The release tarball
ships the two side by side. When the program is not found, `GET /api/tryout`
says `available: false` with a sentence, the start answers 503 with the same
sentence, and nothing else changes.

**The key goes by environment, never by argument.** A key typed in the
browser lives only in server memory. `tryout::Options` gains `api_key`, which
the library sets as `ZORP_API_KEY` on the child. The CLI passes none and the
child inherits as before.

**Four routes, behind the same gates as their neighbours.**
`GET /api/tryout` is the whole state: what a run would be (task names, the
quick subset, timeout, step limit, sandbox mode), and the run in progress or
the last one finished. `POST /api/tryout/start` begins a run and answers 202,
or 409 when one is running. `POST /api/tryout/cancel` raises the cancel flag.
`GET /api/tryout/events` is a server-sent stream in the shape
`/api/dev/train/stream` has, one frame when a run starts, when a task starts
or finishes, and when the run ends. A frame is a nudge and the status route
is the state, so a missed frame costs nothing. The session event stream was
not used because a tryout belongs to no conversation. No response or frame
carries the base URL or the key, and a test greps for both.

**One run at a time, and the last result is kept in memory.** It is gone
when the server stops. The CLI's dated files are the durable record.

**Quick by default.** The full set is eighteen tasks with a 300 second limit
each, ninety minutes at worst. The button runs `tryout::QUICK`, six tasks,
one from each family, unless the person ticks "Run every task". The result
card says "Quick test: 6 of 18 tasks" or "Full test: all 18 tasks", outside
the copied block, which stays exactly what the CLI prints.

**What is said before starting.** The model that will be tested, which is
the saved one and not an unsaved edit in the form, the task count, the per-task timeout, the
worst-case minutes, that the model is busy until it ends, and that commands
the model writes run without asking, with the sandbox mode named.

**A task that did not run is never drawn as a fail.** The report lists only
the tasks a run reached, so a cancelled run lists fewer than were asked for.
The status route carries the names that were asked for, and both clients draw
the rest as `not run`. With nothing attempted the rate reads n/a.

**A person starts it.** No tool does, and `no_tool_starts_a_tryout` in
`agent.rs` says so.

**Not done.** No run against a live model has been made through the button.
The Mac app's view compiles and its tests compile, but the app has not been
run. The DMG does not bundle `zorp-agent`, so in the Mac app the button says
the program was not found unless one is on `PATH`. A turn running in a
conversation does not block a tryout, and the two then share the model. The
last result does not survive a restart. Stopping the server in the middle of
a run leaves the task that was running to end by its own step limit. A
`zorp-agent` found on `PATH` can be a different version from the server, and
the block's version line is the server's. The copied block of a quick or
cancelled run does not say it was one; only the card does.
