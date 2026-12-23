---
status: accepted
date: 2026-12-22
---

# The REPL names a skill with a note the transcript never holds

**Decision:** `/skill <name> <prompt>` in `zorp-agent`'s chat REPL sends the
one sentence from ADR 0147 with `Agent::run_with_note`. The sentence is held
beside the transcript for the length of one run and spliced into each request
immediately in front of the person's message. It is never in
`Agent::messages`. Issue #332, terminal parity for #252.

**Why not a message marked as already recorded.** The first version pushed
the sentence onto the transcript and counted it as persisted
(`append_unrecorded`). That kept it out of `messages`, and got three other
things wrong on a long-lived agent:

- It was not per turn. The browser seeds every turn from the store, so its
  sentence is gone on the next one. The REPL's stayed until `/clear`, telling
  the model to load the skill "before doing anything else" on every later
  message.
- It moved the live indexes one ahead of the store's seqs.
  `store_seq_offset` assumes that difference is fixed for a run, so a
  compaction that cut in front of the sentence recorded a boundary one too
  low.
- Once old enough it was handed to the summarizer, and a summary is stored.

A message that is never in the transcript cannot do any of the three. `sync`
records from the transcript, the summarizer reads it, and the seqs are counted
against it. The note is dropped where `run_with_note` returns, so a cancelled,
failed or step-limited run drops it too. `compact_at` moves the note's index
the way it moves the recorder's cursor.

**The same sentence, from one function.** `zorp_agent::chosen_skill_note` is
called by the REPL and by `zorp-web/src/turn.rs`.

**What is stored is `/name prompt`.** That is what the browser stores for the
same act, so a conversation reads the same in the sidebar whichever surface it
was typed on, and the model sees the same user message on both. The REPL's own
command word, `skill`, is not kept.

**The name is checked the same way.** `is_valid_skill_name`, then the registry
read fresh from disk. An invalid or missing name is a notice and no turn runs.
Tab after `/skill ` completes from that same fresh read
(`line_editor::complete_skill`).

**"The model did not load `name`"** is printed when the turn holds no `skill`
tool call for that name (`chat::called_skill`). The REPL has the call's
arguments, so unlike the browser's line it also catches a different skill
being loaded. If a compaction during the turn summarized the call itself, the
line is printed though the skill was loaded.

**Cost.** A turn with a note clones the transcript once per request. The note
is not counted in the token estimate; it is one sentence.

**Tested.** `agent.rs` has three tests on a real store: the sentence is on the
first request and not the second, and not in `messages` or `task`; a failed
run drops it; a compaction during the turn never gives it to the summarizer
and records the true boundary. `tests/skill_repl.rs` drives the binary against
a scripted provider.

**Still open.** Not run against a live model, so whether a small local model
obeys the sentence is unmeasured.
