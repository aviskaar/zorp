---
status: accepted
date: 2026-12-27
---

# Qwen 4's reasoning is capped before it acts

**Decision:** `identity::reasoning_cap` gives Qwen 4 (a model id containing
`qwen4`) a cap of 64,000 characters of reasoning per reply, counted only
while the reply has no text and no tool call. `HttpModel::complete_streaming`
stops reading the stream when the cap is passed and returns what arrived,
marked with the finish reason `reasoning_cap`. The agent loop keeps that
reply in the transcript, adds one user message telling the model to make a
brief plan and its next tool call, and asks again. Every other model has no
cap.

**Why.** The ADR 0173 note asked Qwen to keep its thinking short. On its
round 3 failures plus five passes it halved the share of turns over 20,000
characters, from 5.8% to 2.5%, but not the runaway turn: in
adaptive-rejection-sampler the first turn ran to 155,000 characters and the
task timed out after two turns. Across 743 Qwen turns in both runs, the
median was 1,500 characters and the 99th percentile 51,000, and every long
turn that finished ended in a tool call. Turns up to 50,000 characters came
from tasks that passed. So the cap sits above what useful turns reach and
stops only a turn that is not going to finish in time.

**How it stops.** The cap reads through a stop token of its own, so reaching
it never raises the caller's cancel, which would end the run as cancelled.
The caller's cancel is copied onto it on every payload and still ends the
read. Dropping the read closes the connection, and Ollama stops generating
when its client goes away, so the next request does not queue behind the
abandoned one.

**Not bounded like the other nudges.** A reply cut at the provider's output
limit is asked again twice per run and then ends the run (2026-12-23). A
capped reply is zorp's own choice, not the model failing, so it never ends
the run. Each one costs a step, and `ZORP_MAX_STEPS` bounds them.

**Not done.** No cap for Nemotron, whose long turns are the same shape: its
notes A/B fixed 8 of 23 failures, and a cap is worth testing only after the
full run with notes. No setting changes the number.

**How it is judged.** On Qwen's failures from the notes run plus five
passes, by whether the time-outs from runaway turns go away, not by the
total score.
