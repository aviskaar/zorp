# RL Studio fixes to port to the browser UI and the Mac app

Running list of every `zorp-train` change made while training the ScamLens
models on branch `scamlens/zorp-train-fixes`. The Python trainer and the Rust
server carry each one. The browser (`web/`) and the Mac app
(`zorp-desktop`, whose `ZorpKit/Models/DevMode.swift` mirrors the server's
JSON field for field) do not yet, unless the table says so. Update this file
with every new fix, in the same change.

Status columns: **Py** trainer, **Rust** manifest, supervisor and routes,
**Web** `web/src`, **Mac** `zorp-desktop`. Done, part, or blank.

## Fields and settings

| Change | Py | Rust | Web | Mac | What the UI and the app need |
|---|---|---|---|---|---|
| RoPE position encoding, recorded as `position_encoding` in checkpoint config | Done | | | | Nothing to set. Show it in the checkpoint details. |
| `<\|endoftext\|>` between documents | Done | | | | Nothing to set. |
| Warmup then cosine learning rate, gradient clipping (`grad_clip`) | Done | | | | Clip value as an advanced field. |
| `seq_len` separate from the recipe's window | Done | | | | Field on the pretrain form. |
| `warmup_steps` actually forwarded (was dropped, Python used 1% of steps) | Done | Done | | | Web sends a fixed 50, Mac sends its own: make it a form field and show the default. |
| Fixed validation batches, `val_loss` on step events, `eval_batches` | Done | Done | | | Draw validation loss beside training loss. Absent is not zero. Mac `TrainEvent.step` has no `val_loss`. |
| `val_tokens` on the init event | Done | Done | | | Show tokens held out. Zero means no validation loss. |
| `peak_memory_gb`, `cache_memory_gb` on step events | Done | Done | | | Show peak and cached memory, not only `memory_gb`, which read 0.28 GB against an 11 GB process. |
| `cache_limit_gb` cap on MLX's buffer cache | Done | | | | Advanced field; default unset. Explain that uncapped evaluation held 50 GB. |
| `seed` | Done | | | | Advanced field. |
| `token_cache` (encoded corpus kept, reused only while corpus and tokenizer hash match) | Done | Done | | | Optional path field, or a default beside the run. |
| Parallel encoding, `encode_seconds` and `token_cache_hit` on init | Done | Done | | | Show encoding time and whether the cache was used. Absent is not a miss. |
| Resume: `resume_from`, checkpoints save `optimizer.safetensors` and `train_state.json` | Done | Done | part | | Picker of registry checkpoints. Server resolves through the registry and refuses unlisted ones. Web picker and types written, tests not yet. |
| `resumed_from_step`, `resumed_from` on init | Done | Done | part | | Say "Resumed from step N" and start the curve at N. Web `describeResume` written, untested. |
| Tokenizer `keep_combining_marks` | Done | Done | | | Checkbox on the tokenizer tab. Without it Hindi gets 1.74 chars per token instead of 3.07. |
| Held-out evaluation `mlx_eval.py` (per-group loss, bits per character, `--per-doc`, cache capped) | Done | | | | No route yet. Needs a route, then an Evaluate tab: pick checkpoint and data, show the per-group table. |
| Feature extraction `mlx_features.py` (mean and closing-token vectors from a frozen checkpoint, for a linear probe), with `test_mlx_features.py` | Done | | | | No route yet. With the evaluator, an Evaluate tab could fit a probe on a labelled set and show accuracy, F1 and recall. |
| Decision fine-tune `mlx_decide.py` (whole model plus a Choice head, causal or bidirectional attention, mean or last pooling, fixed epochs, per-document probabilities, single-message latency), with `test_mlx_decide.py` (padding invariance in both modes, mutation-checked; causal matches pretraining's forward pass; learns a toy question) | Done | | | | Task D3. Needs a route and a tab: pick a pretrained checkpoint and a labelled set, choose attention and pooling, stream epoch events, show the scored table and latency. The registry must list decision checkpoints (`decide.json`) apart from language models. |
| `mlx_decide.py` additions: `--also-predict` (score a second set, such as a calibration split, with the final model) and `--distill-weight` with per-document `teacher` probabilities (learn from another model's out-of-fold answers); both covered by `test_mlx_decide.py` | Done | | | | On the decision tab: an optional calibration file, and a teacher file with a weight slider. Show how many training documents carried a teacher. |
| `init_from` in mlx_train (continued pretraining: a checkpoint's weights with a fresh optimizer and schedule; recipe must match), with a self-check in `test_mlx_resume.py`; `initialized_from` on the init event | Done | | | | A "start from checkpoint" picker on the pretrain tab beside resume, saying which of the two it is. Rust `TrainingJobConfig` needs the field and `TrainEvent::Init` the `initialized_from` field. |
| Cross-fitting and ensembles for decision models (done in ScamLens: `decide --folds/--fold/--base`, `finalize --oof`), the recipe that reached 98.2% accuracy at 0.85% false alarms | | | | | Zorp has no notion of a model that is an average of several checkpoints, or of choosing a cut-off from out-of-fold scores. A decision tab would need: run K folds × S seeds, show the out-of-fold curve, pick the cut-off at a target false-alarm rate, and serve the ensemble as one model. |
| Evaluate after every run and compare with earlier runs | | | | | Done outside Zorp for now (`scamlens.pretrain.zorp_run check`): bits per character per held-out part against the best earlier score on the same set, 0.01 tolerance, a scoreboard file. Port as an automatic step after a run, with a "worse than best" warning on the run's page. |

## Known gaps found along the way

- `mlx_serve.py` returns fixed text rather than model output.
- The browser starts every run in `.zorp/training/run` relative to the server's
  working directory. Unless the server was started from the home directory
  that is outside the registry's models directory, so those checkpoints
  cannot be offered for resume or serving.
- Mac `TrainEvent.initial` and `.step` carry none of the fields added above.
