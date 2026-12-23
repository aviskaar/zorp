---
status: accepted
date: 2026-12-22
---

# A tool call written as text is recovered, and the repeat guard corrects once before it stops

**Decision:** Two changes to the `zorp-agent` run loop, both for small local
models. A reply whose whole text is a tool call is run as one. The repeat
guard sends the model one correction the first time it trips, and ends the
run the second time.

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

**Tests.** Unit tests in `model.rs` cover the parser and the delta gate, both
ways. In-process tests in `agent.rs` cover recovery, approval of a recovered
call, the hidden deltas, and the guard. Harness cases 05, 06 and 07 run the
real binary against the scripted provider for the streamed path.

**Still open.** Neither behaviour has been run against a live local model.
