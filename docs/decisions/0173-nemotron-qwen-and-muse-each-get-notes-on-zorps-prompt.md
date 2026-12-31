---
status: accepted
date: 2026-12-26
---

# Nemotron, Qwen and Muse each get notes on zorp's prompt

**Decision:** `identity::model_notes` holds a few lines for each of the three
local models zorp is tuned for, picked by a lowercase substring of the model
id: `nemotron`, `qwen4` and `glimmer` (Muse Glimmer). Any other model gets
none. The lines go after `DEFAULT_SYSTEM_PROMPT` in the system message of the
request, added in `HttpModel::openai_body` on the way out. The stored
transcript never holds them.

**Why.** The Terminal-Bench traces show each model failing its own way.

- Nemotron (MLX 4-bit on oMLX) timed out on 17 of 34 tasks. About 10 of those
  were a few turns of 50,000 to 240,000 characters of reasoning each;
  polyglot-c-py spent its whole 15 minutes on 2 turns.
- Qwen4 (NVFP4 on Ollama) did the same on a few tasks, with single turns of
  50,000 to 93,000 characters. In the next run five of its tasks timed out
  the same way: turns of 42,000 to 49,000 characters, and one first turn that
  never finished in 15 minutes. It also left the answer to the end. One run
  spent 22 turns inspecting its input and wrote a guessed answer in its last
  turn, and another installed R through apt and tried to download a
  reference implementation. Its note asks for short thinking, a first
  working answer early, and installed tools before downloads.
- Muse Glimmer reasons briefly, usually under 1,000 characters a turn. It lost
  its time inside long installs and said a task was complete and verified
  while a requirement was still wrong.

One prompt cannot say all of that without telling the other two models
something false about themselves. Each note names a behaviour, never a task,
because the 34 tasks are a development set.

**Where it sits, and what it leaves alone.**

- Per request, not per transcript, so a conversation that switches model
  sends the new model's notes on its next request. The web app pins a model
  per conversation and a turn may change it.
- Only on zorp's own prompt. A system message that does not contain
  `DEFAULT_SYSTEM_PROMPT`, such as one from `ZORP_SYSTEM` or a flavor's
  `system_prompt`, is somebody's own prompt and is sent as written.
- The notes for one model are the same on every request, so the prompt's
  cached prefix holds for the run.
- `ZORP_MODEL_NOTES=0` turns them off, so a run can be compared with and
  without them.
- Only the OpenAI-compatible path. These three models are served locally
  through Ollama or oMLX, never through the Anthropic API.
- Reasoning effort is not changed per model.

**Not done.** Muse's broken tool calls were Ollama 0.40.25's parser dropping
the start of the call, fixed in Ollama 0.40.26, so no note addresses them.
Nemotron's other timeouts, 48 to 87 short turns, are throughput as much as
behaviour, and a note can only cut the trials.

**How it is judged.** By whether the pattern each note targets disappears
from that model's traces, run on its failing tasks plus a passing sample,
not by the total score, which moves by about four tasks a run by chance.

## Mistral 5 Nano (2026-12-31)

Its local baseline scored 25 of 34. Its reasoning stayed short: no reply in
its three time-outs went past 9k characters, so a cap has nothing to stop.
Six of its nine misses ended in a confident "done" on a wrong result, and
four of those finished with about half the task's time unused. That is the
pattern Muse's note answers, so Mistral gets the same kind of note: check
the result against each stated requirement before finishing, and spend any
time left on that check. It is judged the same way as the others, by
whether early wrong finishes drop on a full run.
