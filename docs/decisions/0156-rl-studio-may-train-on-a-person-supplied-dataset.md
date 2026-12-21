---
status: accepted
date: 2026-12-18
---

# RL Studio may train on a dataset a person supplies

**Decision:** `POST /api/dev/finetune/start` takes optional `external_dataset`
and `external_val_dataset`, paths to JSONL files of `{"messages": [...]}` or
`{"prompt","completion"}` rows. This amends ADR 0143, which built the
fine-tune dataset only from the work log. Without `external_dataset`, nothing
changes.

**Why.** A specialized model (ADR 0155) learns from far more examples than one
person's feedback clicks produce, such as fixes whose patches passed an
automated check.

**What a person may supply:** fixes written by people, or answers that passed a
check run by code. A model's own opinion of an answer is still never the signal
(ADR 0063): a model may write a candidate, but only a check or a person keeps
it. The route cannot verify where a file came from; choosing it is the
person's responsibility.

**What stays.** No tool can start a run. The files are copied into the run
directory before training, so a run records what it trained on. A file that is
missing, empty or has a malformed row is refused. Paths named inside the job
config are ignored.

There is no browser control for this yet; it is an API field.
