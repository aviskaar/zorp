# Self-improving harness: design (draft)

Status: draft. This grows with the Terminal-Bench runs on Nemotron, Qwen,
Muse and Mistral and is finished once their evidence is in (see "What
finishes this draft"). No decision record yet; one is written when the
shape is agreed.

## What it is

Zorp learns, on the person's own machine, how to get the best work out of
the model they run, and gets better the more they use it.

- On any machine, zorp fits the model to the hardware and tunes its own
  settings for that model: context size, output limits, reasoning effort,
  which notes the prompt carries.
- On a machine with room to spare, zorp looks at the person's traces,
  proposes a small fine-tune of the model on the work that went well, runs
  it while the machine is idle, checks it, and switches to it only if it is
  better.

The aim is that a smaller machine gets real work out of a smaller model, and
a larger machine ends up with a model shaped to the person using it. Zorp
becomes the layer that improves the harness and the model together.

## What the benchmark taught us

The same loop, run by hand: run the 34 Terminal-Bench 2.0 tasks, read the
traces, name each failure class, fix it in a way shaped by behaviour (never
by task), run again. Each model's untuned run against its latest full run,
xhigh effort, one run each:

| Model | Untuned | Latest full run |
|---|---|---|
| Nemotron Cascade 3 30B (MLX 4-bit, oMLX) | 5/34 | 13/34 (with notes) |
| Qwen 4 (Ollama) | 17/34 | 25/34 |
| Muse Glimmer 1.5 (Ollama) | 25/34 | 26/34 (with notes) |
| Mistral 5 Nano 95B-A7B (MXFP4, Ollama) | running | |

One run moves about 4 of 34 tasks by chance, and these 34 tasks are a dev
set, so these numbers show direction, not a claim.

The fixes fell into four layers, and each layer maps to something zorp can
do on its own:

1. **Harness fixes that help every model** (#426, #427, #428, #429, #431,
   #432, #433, #434): an unknown tool is an error, not a denial; tool errors
   name the next step; the agent knows its time limit; a reply that was all
   reasoning at the output limit, or empty, is asked again; common shell
   tool names are accepted; repeats are counted over the last six calls.
   These ship in zorp for everyone.
2. **Per-model notes** (#435, ADR 0173 draft): Qwen's timeouts came from
   turns of 42k to 49k characters of thinking and a first turn that never
   finished, so its note asks for short turns and an early working answer.
   Notes are chosen per model automatically.
3. **Runtime settings**: Ollama gives every model a 262144-token context by
   default, so Muse's 19 GB of weights took 52.5 GB of memory. Mistral's
   54 GB does not fit beside that on a 64 GB Mac, and macOS only lets the
   GPU wire about 75% of memory by default. Zorp asks for 64k, so the rest
   is waste the person never sees.
4. **The model server**: Muse's broken tool calls were an Ollama bug, fixed
   in 0.40.26.

Most of the gain came from failure classes that are plain in the traces
and that code can count: timeouts, thinking length per turn, turns before
the first tool call, repeat guard trips, empty or cut replies, tool errors
by kind. That is what makes it reasonable to do on a person's machine.

### When to stop tuning zorp and fine-tune

After a point, zorp changes stop helping a model and only training will.
We mark that point per model when both of these hold:

1. **Zorp changes stop moving it.** Two zorp changes in a row, each aimed
   at that model's largest failure class, each come back within chance on
   their A/B: a net gain (fixed minus lost) of 2 tasks or fewer.
2. **What is left is the model, not the harness.** Most remaining failures
   are runs that ended cleanly: tool calls well formed, no loop, no cut or
   empty reply, no timeout from runaway thinking, and the answer was still
   wrong. Failures of the other kinds are harness work and come first.

Training data never comes from the 34 benchmark tasks, and a fine-tune is
judged on tasks it never saw. Otherwise the score measures memory.

Where each model stands (updated after each A/B):

| Model | Change 1 | Change 2 | Marked |
|---|---|---|---|
| Nemotron | notes: 13/34 vs 11/34 on full runs, net +2 (within chance; the partial run's +6 did not hold) | | no: 18 of 21 failures are timeouts, which is harness work |
| Qwen 4 | notes: 25/34 vs 25/34 on full runs, net 0 (within chance) | thinking cap: fixed 5, lost 1 on 14 tasks (all 9 notes-run failures and 5 passes), net +4 | no: the cap moved it more than 2; a full run with the cap is next |
| Muse | notes: 26/34 vs 24/34 on full runs, fixed 2, lost 0, net +2 | | no: notes cost nothing and lost no task; the next change is untested |

## Levels, by what the machine can do

**Level 0: fit (every machine).** Before a model runs: does it fit, with
what context, on the GPU or partly on the CPU. Zorp sets the context it will
use on the server (for Ollama, `num_ctx`), warns when weights plus cache go
past what the GPU can wire, and suggests a smaller quantization or model
when they do. Nothing is learned here; it is arithmetic over the machine and
the model file.

**Level 1: settings and notes (every machine).** Per model, zorp keeps a
local profile of overrides: context size, output cap, reasoning effort, a
thinking cap, command time limits, and which notes from a shipped library
the prompt carries. Detectors over the person's traces suggest a change;
a check (below) decides whether it stays. The notes are written and tested
by us against the benchmark and shipped with zorp; on the machine they are
only switched on or off, never composed by a model.

**Level 2: fine-tune (machines with headroom).** When the machine has the
memory and the traces hold enough work that went well, zorp proposes a LoRA
round: "Over the last two weeks Qwen took 40 turns that ended in a passing
test after a failed first command. I can train a small adapter on those in
about 20 minutes while you are away, using up to 30 GB. You can keep
working; I switch to it only if it does better on your checks." Training
uses `zorp-train` and `mlx-lm` (ADR 0133, 0143) and the dataset code in
`rl_dataset.rs`.

## The loop

1. **Record.** Sessions are already kept in the session store: messages,
   tool calls with code-derived status, reasoning, timings.
2. **Detect.** Code detectors over code-derived columns, as dreaming mode
   does (ADR 0144): timeouts, reasoning characters per turn, turns before
   the first tool call, repeat guard trips, empty and cut replies, tool
   error kinds, the same command failing across sessions. Each returns
   evidence rows, not prose.
3. **Propose.** A detector's pattern becomes a proposal tied to a fix at one
   level: a setting, a note, a fine-tune. Shown with the sessions it came
   from.
4. **Check.** Replay before switching. The check set is the person's own
   past tasks whose outcome code can judge (tests passed, command exited 0,
   the person kept the result), plus a small shipped set of held-out tasks
   in the shape of `zorp-agent tryout` (ADR 0164). A change stays only if
   it wins by more than chance and nothing it touches gets worse.
5. **Apply and keep a way back.** Every change is a versioned profile or
   adapter the person can see and undo.

## Rules, inherited

- The signal is the person's or code's, never a model grading its own work
  (ADR 0063, 0143). Success is a passing test, an exit code, a result the
  person kept; never a model's opinion of its answer.
- Detection is code. A model may word a proposal from the evidence; that
  wording is labelled model-authored and never fed back as evidence
  (ADR 0144).
- Notes and fixes are shaped by behaviour, never by task. Nothing learns
  the answer to one task.
- Everything stays on the machine and is listed in `state.rs` so it can be
  cleared. Nothing is uploaded.
- No model tool starts training or serves a checkpoint
  (`no_tool_trains_a_model_or_serves_a_checkpoint`).
- A result is a claim only after a frozen build is run again on held-out
  tasks; best-of-N is never the headline.

## What it builds on

- `identity::model_notes` (#435): the notes per model, the start of Level 1.
- Dreaming mode (ADR 0144): the detector and proposal shape, the
  `suggestions` table, the idle worker.
- RL Studio (ADR 0143), `rl_dataset.rs`, `zorp-train`: the dataset and the
  LoRA round for Level 2.
- Specialize (ADR 0158): already takes a goal to a tuned model through
  gated stages, scores base and tuned on one held-out file, and keeps the
  tuned model only if it scores no lower, with the chat model proposing
  the plan and a person approving it. Level 2 is Specialize with the
  traces as its input and an agent task replay as its score.
- `zorp-agent tryout` (ADR 0164): the replay check.
- `doctor.rs`: where the Level 0 fit check can report.

## Open questions for the owner

1. **"You don't have to worry, I'll just do it."** Today a person starts
   every training run (ADR 0143). Proposal: one opt-in, with limits the
   person sets (only when idle and on power, at most N GB and M minutes,
   at most one run a day), after which zorp trains without asking each
   time, tells the person what it did, and keeps the old model one click
   away. That changes ADR 0143 and needs a decision record.
2. **Sharing back.** Off by default. If a person opts in, should zorp send
   counts of failure classes per model (no content) so the shipped notes
   and settings improve for everyone?
3. **Sending `num_ctx`.** Zorp today neither guesses a context window nor
   sends `num_ctx` (`context_window.rs`, ADR of 2026-09-09). Level 0 would
   send it to a loopback Ollama when `ZORP_CONTEXT_TOKENS` is set, so the
   server holds the cache zorp will use and not 262144 tokens of it. That
   reverses part of that decision and needs its own record.
4. **What counts as success in daily use**, where there is no verifier:
   tests run by the agent, exit codes, the person keeping or undoing a
   change, a follow-up message that repeats the request.

## What finishes this draft

- The notes A/B on #435: do the failure patterns the notes target go away?
  If Qwen's long turns stay, the thinking cap (Level 1) is the next fix.
- Muse round 3 on Ollama 0.40.26: what is left once the tool-call bug is
  gone.
- Mistral 5 Nano's first run: a fourth model, and the first that does not
  fit on the GPU with default settings, so it tests Level 0.
- A frozen build run on held-out tasks, as the evidence for any claim.

## First slices

1. Level 0 fit check: context set on the server, memory and GPU limits
   checked, from the numbers above.
2. Trace detectors for the failure classes the benchmark found, reported
   per model.
3. A local profile of overrides per model, with the replay check.
4. Level 2 proposals and the LoRA round, once the open questions are
   answered.
