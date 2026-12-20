---
status: accepted
date: 2026-12-20
---

# RL Studio's Specialize is gated by code, and keeps the base model when tuning loses

**Context:** A person who knows their data but not ML can tune a model that
looks better and is not: rows about one patient or sender in train and test,
accuracy on a skewed label, no baseline, an instruction asking for answers
the targets never contain. Model Specializer (arXiv 2612.25603) showed an
agent can set this up soundly when steps are gated and its claims are checked
against logs.

**Decision:** RL Studio gets Specialize: a file and a goal in, a tuned model
(or the base) out, in seven stages: profile, plan, split, baseline, train,
score. A session is a directory under `~/.zorp/training/specialize/`; its
stage is read from its files, never stored.

- **Code decides what is sound.** Each step runs only when the files before it
  exist (`zorp_train::specialize::missing_for`). The split keeps every group
  (or every identical text) in one split, stratifies labels 80/10/10 with seed
  42, drops duplicates and texts given two labels, and the gate refuses any
  overlap. Base and tuned are scored on the same test file; the hash is
  checked. Training settings come from the split size, not a model.
- **A model proposes; code checks; a person approves.** The chat model
  proposes the plan (columns, group key, labels, metric, base model,
  instruction). `check_plan` rejects one that does not fit the data, including
  an instruction that never names a label. Every number in the model's note
  must appear in a session file (`audit`), or it is sent back, then dropped.
  The person approves the data summary, the plan, and training (after seeing
  the baseline). No model grades the result (ADR 0063): scores are macro-F1
  for labels, token-F1 or ROUGE-L for text, computed by code.
- **Baseline retention.** If the tuned score is below the base, the base is
  kept and the gain reported is 0.
- **Every fine-tune keeps its best checkpoint**, by held-out loss, not its
  last.

**Not in v1:** prompt optimization, an LLM judge for free text, simulated
persona evaluation. Each can be added behind the same gates.
