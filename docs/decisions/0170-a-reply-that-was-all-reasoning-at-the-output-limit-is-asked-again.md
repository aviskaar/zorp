---
status: accepted
date: 2026-12-23
---

# A reply that was all reasoning at the output limit is asked again, and a configured cap reaches an OpenAI-compatible server

**Finding:** in a Terminal-Bench 2.0 run of Nemotron-Cascade-3 on oMLX at
reasoning effort xhigh, 5 of 19 trials ended with "the model's reply was cut
off at the provider's output limit (finish_reason=length) after 0 bytes".
Ten trials across recent runs ended the same way. The model spent the whole
output budget on reasoning and sent no text and no tool call. zorp sent no
`max_tokens` to an OpenAI-compatible server, so the server's default cap
applied, and a person had no way to raise it from zorp. It never happened on
Ollama.

**Decision:** a reply with `finish_reason` of `length`, no tool calls, and
content that is empty or only whitespace does not end the run. The cut reply
stays in the transcript with its reasoning, a user message tells the model to
stop thinking and make its next tool call, and the step is asked again. Two
times per run, counted across the whole run and not per streak, because a
model that keeps thinking past the limit is not going to stop. The third such
reply ends the run with the error ADR 0096 gives.

`max_tokens` is now sent to an OpenAI-compatible endpoint when one is
configured: `--max-tokens`, `ZORP_MAX_TOKENS`, a flavor, or the saved
settings. Harbor sets it with `--ae ZORP_MAX_TOKENS=N`. When none is set,
nothing is sent, as before. The fixed caps internal calls use (titles, the
tool safety verdict, compaction, and the like) were written for Anthropic,
which requires one, and still reach only Anthropic through
`Provider::anthropic_cap`, so a 16 token verdict cap never cuts off a local
reasoning model.

**Not changed:** a cut reply with any text is still an error, as ADR 0096
decided. A cut reply that carries a tool call still runs it.

**Known cost:** the cut reply's reasoning is replayed in the next request, as
every assistant turn's is, so each retry sends up to one output budget of
reasoning back as input. Compaction bounds the transcript as it does any
other.

## Addendum: an empty reply that ended normally

The same failure came back without the limit. In a later Terminal-Bench round
Muse thought, then ended its reply normally with no text and no tool call, and
the empty text was taken as the answer three minutes into a task it had passed
before. Nemotron ended a task the same way in an earlier round. Such a reply is
now asked again with its own nudge, under the same per-run bound of two. After
that the empty answer stands, as it did before, so nothing that used to finish
now errors.
