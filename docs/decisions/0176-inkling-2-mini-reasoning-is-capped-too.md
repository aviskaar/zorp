---
status: accepted
date: 2026-12-28
---

# Inkling 2 Mini's reasoning is capped too

**Decision:** `identity::reasoning_cap` gives Inkling 2 Mini (a model id
containing `inkling`) a cap of 80,000 characters of reasoning per reply,
counted the same way as Qwen 4's (ADR 0175). Qwen 4 keeps 64,000. Every
other model has no cap.

**Why.** Inkling's first run (round 3 build, Ollama on the M4 Pro) passed 17
of 34; 15 of the 17 failures timed out. In 9 of those 15, the last tool
result showed 2 to 18 minutes left, and then no reply came before the time
ran out: one reply ran for minutes without acting. Another task finished a
single reply of 123,000 characters and then timed out. The longest reply in
a task that passed was 74,000 characters, so the bound sits above it.

**Evidence the cap works.** On Qwen, the cap fixed 5 and lost 1 on 14 tasks
against its notes run (net +4), the largest gain from one zorp change so far.

**How it is judged.** On Inkling's 17 failures plus five passes, against its
first run, by whether the time-outs after a long silence go away. Then a
full run.
