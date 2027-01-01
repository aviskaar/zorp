---
status: accepted
date: 2026-12-30
---

# A reply whose reasoning loops is stopped

**Decision:** while a reply streams, zorp watches its reasoning for a loop,
for every model. It counts only lines of 40 characters or more, and a line
counts as a repeat from its third copy in the same reply. When 13 of the
latest 16 counted lines are such repeats and the reply has no text and no
tool call yet, zorp stops reading it, marks it `reasoning_loop`, and tells
the model to make the call it kept coming back to. Like a capped reply
(ADR 0175), it never ends the run. A cancel from the person always wins:
if theirs is raised, the read ends as a cancel, not as a loop.

**Why.** In Terminal-Bench traces, Inkling 2 Mini and Nemotron wrote the same
lines again and again without acting. One Inkling reply wrote "Let me check
the disassembly at the offset 0x1a8e8." 190 times instead of running
objdump once. Such a reply ran until the reasoning cap or the time limit:
6 to 12 minutes of a 15 minute task. In 6 of Inkling's 9 replies that
reached its cap, 74 to 94% of the lines were repeats, and the first repeat
came within the first 2,000 to 15,000 characters. The cap (ADR 0176) stops
such a reply only at 80,000 characters; this stops it near where the loop
begins. Any long session can loop like this, so the guard is not tied to
a model or a task.

**Checked before shipping.** Replayed offline over the reasoning of 4,100
saved replies from six models: it fired 35 times, and 31 of those were
loops. The other 4 were thinking that copied something out a third time,
such as a list of model layers. It fired 7 times on Inkling, 20 on Nemotron
and 8 on Qwen. It never fired on Muse, or on DeepSeek V4.1 Flash or Mistral
5 Nano over OpenRouter.

**What it does not do.** Long thinking that moves on is left alone, and the
caps stay for that. A loop whose wording changes a little each time is not
caught, because only exact lines are compared.

**How it is judged.** By how often it fires and what the model does next,
not by a score on the 34 tasks. First on Inkling's time-outs plus some of
its passes, then on full runs.

**First run (Inkling 2 Mini, 22 tasks, 2026-12-31).** The guard fired 75
times in 8 tasks. It cut each loop early (about 4,000 characters of
reasoning instead of 80,000), and time-outs on these tasks fell from 16 to
11. Passes went from 9 to 11, which is within what one run moves by chance.
But only 9 of the 75 replies after a nudge made a tool call. The rest looped
again on the same lines: one task was stopped 36 times in a row. The
looping reasoning is not sent back to the model, so it rebuilt the same
thoughts from the same context, and the bare nudge did not change that.

**Change.** The nudge now quotes the line the model repeated most (at least
three times, at least 40 characters, cut to 200). Loops usually circle a
step the model means to take, such as checking a directory again, so the
quote names that step. If the line is a doubt rather than a step, the nudge
asks the model to settle it with one command. This is judged the same way:
the share of nudges followed by a tool call.

**Second run (the 8 tasks where it fired, 2026-12-31).** With the quote,
the guard fired 35 times instead of 75, and 14 of the next replies made a
tool call (40%, up from 12%). One task went from 36 stops in a row to 9.
Passes were the same, 2 of 8: getting out of a loop does not make the next
attempt right. Where it still failed, the loop was the model restating its
design ("sample from tails with probability ..."), so the quoted line named
no step to take. That kind of loop may need a different nudge, such as
writing the design down in a file and testing it.

**Change.** The quoted line now comes with a way out that fits its kind.
A line that is mostly not words (a hex dump, a directory listing) is tool
output the model kept re-reading in its head: it is told to write a short
script that pulls out what it needs. A line that says "let me" (or "I'll",
"I need to") followed by an action verb is a step: it is told to take it.
Anything else is an idea it kept weighing: it is told to write its current
best version to a file, run it, and let the result decide.

**Third run (the 3 tasks that loop on ideas, 2026-12-31).** With the three
messages, 3 of 19 stops were followed by a tool call (16%), against 6 of 21
(29%) with the plain quote on the same tasks. All 3 still timed out. On
samples this small that is no change either way, and the split is not yet
earning its code: loops of an idea resisted every message we tried. Formula
lines were also sorted as tool output, since they are mostly symbols.

So the split was taken out again. The nudge is back to the plain quoted
line. The split can return if a full run shows loops on tool output or on a
named step, which this rerun did not test.

## Inkling full run (2026-12-31)

All 34 tasks with the cap and the guard (0a08668): 17/34 with 16 time-outs,
against 18/34 with the cap alone and 17/34 untuned. That is within chance.
The guard stopped 34 loops in 5 tasks and none of those tasks passed. After
a stop Inkling went back into the same loop, up to 15 times in one task.
The guard stays, since it costs nothing when no loop runs and it frees time
on other models. For Inkling the limit is how the model reasons, so the next
step is a fine-tune, not more harness work.
