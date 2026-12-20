---
status: accepted
date: 2026-12-19
---

# RL Studio is a mode of the Mac app, and chats with what it trains

**Decision:** The Mac app has two modes, Chat and RL Studio, switched from
the toolbar. RL Studio covers the whole loop natively: feedback from chat,
fine-tune (and pretrain), the model registry, and "Use in Chat", which serves
a trained model on loopback and sends the next message to it. The separate
Developer Mode window goes.

**Fine-tunes are models.** A fine-tune run writes `checkpoint.json` beside its
adapter (kind `finetune`, base model, steps, final loss). The registry lists
it, and serving starts mlx-lm's server with the base model and the adapter,
answering to the run id. Prompts are rendered with thinking off, the same as
in training.

**Runs live under the registry.** A run not given an absolute directory is
written to `~/.zorp/training/models/<run_id>`. Relative paths resolved against
the server's working directory, which for an app opened from Finder is `/`,
and every run failed there.

**Self-improvement is suggested, never automatic.** Thumbs and better answers
in chat go to the work log (ADR 0143); RL Studio says when there are new
examples since the last round and offers one. A person starts every round. No
model's opinion of an answer becomes a training signal (ADR 0063).
