---
status: accepted
date: 2026-12-22
---

# A tool call written as text is recovered, and the repeat guard corrects once before it stops

**Decision:** Three changes to the `zorp-agent` run loop, all for small local
models. A reply whose whole text is a tool call is run as one. The repeat
guard sends the model one correction the first time it trips, and ends the
run the second time. A second guard catches the loop the first one cannot
see, one tool failing on one target with different arguments each time, and
feeds the same correction and the same stop.

**Why.** A small model on a local runtime (qwen2.5-coder on Ollama is the
one this was seen with) sometimes writes its call into the reply content and
leaves `tool_calls` empty. zorp read only the native field, so the text was
taken as the final answer and nothing ran. The same models also fall into
calling one tool with the same arguments again and again, and the guard
ended the run at the third identical call without telling the model why.

**The rule for a text call is strict.** A JSON example inside a normal answer
must never be executed, so `recover_text_tool_calls`
(`zorp-agent/src/model.rs`) recovers only when all of this holds:

- the reply has no native tool calls and was not cut off
  (`finish_reason` is not `length`);
- the whole trimmed content is the call or calls and nothing else, as one or
  more `<tool_call>{...}</tool_call>` blocks with only whitespace between
  them, or exactly one fenced block with no language or `json`, or exactly
  one bare JSON object;
- each object has exactly two keys, a string `name` and an object
  `arguments`;
- every `name` is a tool in the run's registry.

It is all or nothing. One word of prose, an extra key or one unregistered
name recovers nothing, and the reply stays the answer it was. `parameters`
in place of `arguments` and a JSON array of calls are not accepted; add them
when a real model is seen to write them.

**One place, above the model trait.** Recovery is in `Agent::run_loop`,
straight after the reply lands, because that is where the registry is and
because the buffered and the streaming path both return through it.
`parse_assistant_completion` and the streaming accumulator are unchanged.
Recovered calls replace the reply text, get ids of their own, and go through
the same malformed-argument, policy and approval checks as native calls. The
stored assistant message holds the calls and empty content.

**The browser never draws the call.** Deltas reach the renderer before the
reply is complete, so the loop holds them back while the text so far could
still be a call: a `<tool_call>` opening, a `{`, or a bare or `json` fence
whose body opens with `{`. They are released as soon as the text stops
looking like one, dropped if a call is recovered, and delivered as one delta
at the end otherwise. The cost is that an answer opening with `{` or a JSON
fence arrives in one piece.

**The repeat guard corrects once per run.** `REPEAT_STREAK_LIMIT` is still
three. On the first trip the loop finishes the results of the reply in hand,
appends one user message (`REPEAT_CORRECTION`: the same call returned the
same result three times, try a different approach or give the final answer),
resets the repeat streak and the denial streak, and goes on. On the second
trip the run ends with `Outcome::RepeatedAction` as before, so a model that
does not listen makes six identical calls and not three. The correction is a
user message, like the verifier's observation, because a system message in
the middle of a transcript breaks some chat templates. Everything that reads
`RepeatedAction` (the CLI, `zorp-web`, the subagent tool) is unchanged.

**A failure guard for the loop that varies.** A stuck model rarely repeats
itself exactly. It retries an edit of the same file with slightly different
search text, or runs the same failing command with one more flag, so no two
calls match and the run burned to the step limit. `FailureGuard`
(`zorp-agent/src/agent.rs`) trips on `FAILURE_STREAK_LIMIT`, four, calls in a
row that all failed, by the same tool, on the same target, with no file
change among them. Four and not three because it knows less than the exact
guard does.

- Failed is read from the summary each tool writes, because only a
  `ToolError` is an `error`: the shell says `exited N` with N not zero or
  `timed out`, and `apply_patch` says `0/N blocks applied`. A denial is not
  a failure here; the denial streak owns those. Exit status 1 from `grep`,
  `rg`, `diff`, `cmp`, `test` and `[` is an answer and not a failure.
- The target is the files an `apply_patch` names, the first word of a
  `run_command` (past a leading `cd dir &&`, or every command run from a
  subdirectory would share the target `cd`), or a `path` argument. A call
  with none of these is never counted.
- Any other call starts the streak over: a success, another tool, another
  target. So does a change in the file change count, which is what keeps a
  test command that fails after every real edit from tripping it.

It does not add a second mechanism. A trip of either guard takes the run's
one correction, and the next trip of either ends it with
`Outcome::RepeatedAction`, whose trace string is unchanged. The correction
names what is repeating (`apply_patch has failed 4 times in a row on
src/lib.rs ...`), with the target cut to 200 characters because it is the
model's own text. When both guards trip on one call the exact one's wording
is sent.

It is conservative on purpose and misses real loops: one that reads the
file between failed edits, one whose patch never parses and so names no
file, one that pipes a failing command into `tail` and so exits zero, and
one that edits through the shell, which the change count does not see.
Loosen it when a transcript shows the miss, not before.

**Tests.** Unit tests in `model.rs` cover the parser and the delta gate, both
ways. In-process tests in `agent.rs` cover recovery, approval of a recovered
call, the hidden deltas, and both guards. The failure guard's loop tests use
the real `apply_patch` and the real shell, since it reads the summaries
those two write. Harness cases 05, 06, 07 and 08 run the real binary against
the scripted provider for the streamed path.

**Still open.** None of the three has been run against a live local model.

## Addendum, 2026-12-25: repeats in a window, not only in a row

The guard counted only back to back repeats, so two calls taking turns
reset it every time. In a Terminal-Bench run Nemotron spent 64 of 206
calls reading the same two binary files in turn and ran out of steps
without the guard ever speaking. The guard now trips when one call,
result and change count appears 3 times among the last 6 calls
(`REPEAT_WINDOW`). Back to back repeats still trip at the third, and a
file change still breaks the match. Replayed over every saved
Terminal-Bench trace (about 200 runs on three models), with the window
cleared after the correction as the loop does, the new rule ends no
passing run and stops four failing ones sooner, one of them 132 calls
sooner.
