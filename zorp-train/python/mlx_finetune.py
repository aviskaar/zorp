"""Fine-tune a base model on a dataset built from work logs, through mlx-lm.

This is the fine-tuning counterpart to mlx_train.py. It trains LoRA adapters
(method "lora" or "sft") over a JSONL of `{"messages": [...]}` or
`{"prompt","completion"}` rows. "dpo" is refused.

It emits the same JSON-line events mlx_train.py does, read by the Rust
supervisor: an `init` event that names what it trained on (the dataset path
and the example count, so the "what did this train on" metric is honest),
`step` events with the loss, `checkpoint` events when it saves an adapter, and
an `error` event on any failure.

Two rules carry over from pretraining (ADR 0133): a run trains on a real
dataset or it says it did not, so a missing or empty dataset is an `error` and
the process exits non-zero rather than training on nothing; and the device and
data are reported, never guessed. mlx-lm and Apple Metal are required at run
time; where they are absent this reports a clear error instead of pretending.
"""

import argparse
import functools
import json
import os
import shutil
import sys
import time
import types


def emit_event(event_dict):
    sys.stdout.write(json.dumps(event_dict) + "\n")
    sys.stdout.flush()


def load_jsonl(path):
    rows = []
    with open(path, "r", encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if not line:
                continue
            rows.append(json.loads(line))
    return rows


def to_messages(row):
    """One dataset row as chat messages, ending in the answer to be learned."""
    if isinstance(row.get("messages"), list) and row["messages"]:
        last = row["messages"][-1]
        if not (
            isinstance(last, dict)
            and last.get("role") == "assistant"
            and isinstance(last.get("content"), str)
        ):
            raise ValueError("`messages` must end with an assistant answer")
        return row["messages"]
    if "prompt" in row and "completion" in row:
        return [
            {"role": "user", "content": row["prompt"]},
            {"role": "assistant", "content": row["completion"]},
        ]
    raise ValueError(
        "a row needs `messages`, or `prompt` and `completion`; got keys %s"
        % sorted(row)
    )


def split_by_length(rows, length, limit):
    """Rows that fit in `limit`, and the total length of those that do not.

    An over-long row is dropped whole: truncating it would cut off the answer,
    which is the part being learned.
    """
    kept, dropped = [], 0
    for row in rows:
        n = length(row)
        if n <= limit:
            kept.append(row)
        else:
            dropped += n
    return kept, dropped


def is_prefix(prompt, full):
    """Whether `full` starts with `prompt` and has something after it."""
    return len(prompt) < len(full) and full[: len(prompt)] == prompt


def device_report():
    """Best-effort device and memory, the way mlx_train.py reports them."""
    device = "unknown"
    memory_total_gb = 0.0
    try:
        import mlx.core as mx  # noqa: F401

        device = "mlx-metal"
        try:
            import subprocess

            out = subprocess.run(
                ["sysctl", "-n", "hw.memsize"], capture_output=True, text=True
            )
            memory_total_gb = round(int(out.stdout.strip()) / (1024**3), 2)
        except Exception:
            memory_total_gb = 0.0
    except ImportError:
        device = "cpu"
    return device, memory_total_gb


def fail(message):
    emit_event({"type": "error", "message": message})
    return 1


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--config", required=True)
    args = parser.parse_args()

    with open(args.config, "r", encoding="utf-8") as handle:
        config = json.load(handle)

    run_dir = config.get("run_dir", ".")
    method = config.get("method", "lora")
    base_model = config.get("base_model", "")
    dataset_path = config.get("dataset_path", "")
    val_dataset_path = config.get("val_dataset_path", "")
    max_seq_length = int(config.get("max_seq_length", 8192))
    iters = int(config.get("iters", 100))

    # A run trains on a real dataset or it says it did not. A missing or empty
    # dataset is an error here, never a fall back to training on nothing.
    if not dataset_path or not os.path.exists(dataset_path):
        return fail(
            "no dataset to fine-tune on: build one from your work "
            "logs first. dataset_path was %r" % dataset_path
        )
    try:
        rows = [{"messages": to_messages(r)} for r in load_jsonl(dataset_path)]
        val_rows = (
            [{"messages": to_messages(r)} for r in load_jsonl(val_dataset_path)]
            if val_dataset_path
            else []
        )
    except Exception as exc:  # noqa: BLE001
        return fail("could not read dataset: %s" % exc)
    if not rows:
        return fail("the dataset is empty; there is nothing to train on")

    if method == "dpo":
        return fail(
            "DPO fine-tuning is not wired up, so nothing was trained. "
            "Use the SFT or LoRA method."
        )

    try:
        import mlx.optimizers as optim
        import mlx_lm
        from mlx_lm.tuner import TrainingArgs, train
        from mlx_lm.tuner.datasets import CacheDataset, ChatDataset
        from mlx_lm.tuner.utils import linear_to_lora_layers
    except ImportError as exc:
        return fail(
            "fine-tuning needs mlx-lm on an Apple Metal machine, which "
            "is not available here (%s)." % exc
        )

    try:
        model, tokenizer = mlx_lm.load(base_model)
    except Exception as exc:  # noqa: BLE001
        return fail("could not load base model %r: %s" % (base_model, exc))

    # Thinking is off, as it is when the model is served. ChatDataset passes no
    # template arguments of its own, so they are bound here.
    templater = types.SimpleNamespace(
        apply_chat_template=functools.partial(
            tokenizer.apply_chat_template, enable_thinking=False
        )
    )

    def render(messages, **kwargs):
        return templater.apply_chat_template(messages, return_dict=False, **kwargs)

    def length(row):
        return len(render(row["messages"]))

    try:
        # The prompt is masked by its token count. A template that renders it
        # differently once the answer follows would train on the wrong tokens.
        for row in rows + val_rows:
            prompt = render(row["messages"][:-1], add_generation_prompt=True)
            if not is_prefix(prompt, render(row["messages"])):
                return fail(
                    "this model's chat template does not render a row's prompt "
                    "as the start of the full row, so the answer cannot be "
                    "separated from it"
                )
        rows, dropped = split_by_length(rows, length, max_seq_length)
        val_rows, _ = split_by_length(val_rows, length, max_seq_length)
        corpus_tokens = sum(length(r) for r in rows)
    except Exception as exc:  # noqa: BLE001
        return fail("could not apply the chat template: %s" % exc)
    if not rows:
        return fail(
            "every row is longer than max_seq_length (%d tokens); "
            "nothing to train on" % max_seq_length
        )
    if val_dataset_path and not val_rows:
        return fail("no validation row fits in max_seq_length")

    device, memory_total_gb = device_report()
    emit_event(
        {
            "type": "init",
            "parameters": 0,
            "device": device,
            "memory_total_gb": memory_total_gb,
            # Names the real data source and its size, so the page never shows
            # a loss curve with nothing saying what produced it.
            "data": "dataset:%s" % os.path.basename(dataset_path),
            "corpus_tokens": corpus_tokens,
            "dropped_tokens": dropped,
            "mlx_lm_version": mlx_lm.__version__,
        }
    )

    def dataset_for(rows):
        # Only the final assistant turn is trained on.
        return CacheDataset(ChatDataset(rows, templater, mask_prompt=True))

    adapter_dir = os.path.join(run_dir, "adapters")
    os.makedirs(adapter_dir, exist_ok=True)

    # LoRA and SFT both train a small set of adapters here; a full-parameter
    # SFT would unfreeze the whole model, which is a larger machine's job.
    lora_layers = int(config.get("lora_layers", 8))
    lora_parameters = {"rank": 8, "scale": 20.0, "dropout": 0.0}
    # mlx-lm reads this to rebuild the layers when it loads the adapter.
    with open(os.path.join(adapter_dir, "adapter_config.json"), "w") as handle:
        json.dump(
            {
                "fine_tune_type": "lora",
                "num_layers": lora_layers,
                "lora_parameters": lora_parameters,
            },
            handle,
        )

    last_loss = [0.0]
    val_losses = {}

    class EventCallback:
        def on_train_loss_report(self, info):
            last_loss[0] = float(info.get("train_loss", 0.0))
            emit_event(
                {
                    "type": "step",
                    "step": int(info.get("iteration", 0)),
                    "loss": float(info.get("train_loss", 0.0)),
                    "lr": float(info.get("learning_rate", 0.0)),
                    "tokens": int(info.get("trained_tokens", 0)),
                    "tok_per_sec": float(info.get("tokens_per_second", 0.0)),
                    "memory_gb": float(info.get("peak_memory", 0.0)),
                    "eta_seconds": 0,
                }
            )

        def on_val_loss_report(self, info):
            # mlx-lm measures this before step `iteration + 1` updates the
            # weights, and saves a checkpoint after that step, so the loss is
            # filed under the checkpoint it was measured next to.
            # ponytail: one update off; exact would need eval after the save.
            val_losses[int(info.get("iteration", 0)) + 1] = float(info.get("val_loss", 0.0))
            emit_event(
                {
                    "type": "val",
                    "step": int(info.get("iteration", 0)),
                    "loss": float(info.get("val_loss", 0.0)),
                }
            )

    try:
        model.freeze()
        linear_to_lora_layers(model, lora_layers, lora_parameters)
        train(
            model=model,
            optimizer=optim.Adam(
                learning_rate=float(config.get("learning_rate", 1e-5))
            ),
            train_dataset=dataset_for(rows),
            val_dataset=dataset_for(val_rows) if val_rows else None,
            args=TrainingArgs(
                # mlx-lm refuses a dataset smaller than one batch, and a first
                # round can be a single rated answer.
                batch_size=max(1, min(int(config.get("batch_size", 1)), len(rows))),
                iters=iters,
                steps_per_report=1,
                steps_per_save=int(config.get("checkpoint_every_steps", 50)),
                # Each saved checkpoint gets a loss over the whole held-out set,
                # so one can be picked by it.
                steps_per_eval=int(config.get("checkpoint_every_steps", 50)),
                val_batches=-1,
                max_seq_length=max_seq_length,
                grad_checkpoint=bool(config.get("grad_checkpoint", True)),
                adapter_file=os.path.join(adapter_dir, "adapters.safetensors"),
            ),
            training_callback=EventCallback(),
        )
    except Exception as exc:  # noqa: BLE001
        return fail("fine-tune failed: %s" % exc)

    # The adapter that is kept is the one with the lowest held-out loss, not
    # the last one: on a small set, later steps overfit (arXiv 2612.25603
    # found validation-selected checkpoints best of six ways to pick).
    selected_step = iters
    saved = {
        step: os.path.join(adapter_dir, "%07d_adapters.safetensors" % step)
        for step in val_losses
    }
    candidates = {s: l for s, l in val_losses.items() if s == iters or os.path.exists(saved[s])}
    if candidates:
        selected_step = min(candidates, key=lambda s: (candidates[s], -s))
        if selected_step != iters:
            shutil.copyfile(saved[selected_step], os.path.join(adapter_dir, "adapters.safetensors"))

    # What the model registry lists and serves: the adapter only means
    # something on top of the base model it was trained from.
    with open(os.path.join(adapter_dir, "checkpoint.json"), "w", encoding="utf-8") as handle:
        json.dump(
            {
                "kind": "finetune",
                "run_id": config.get("run_id", os.path.basename(os.path.abspath(run_dir))),
                "step": selected_step,
                "loss": last_loss[0],
                "val_loss": val_losses.get(selected_step),
                "base_model": base_model,
                "method": method,
                "created_at_iso": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            },
            handle,
        )
    emit_event(
        {"type": "checkpoint", "step": selected_step, "loss": last_loss[0], "path": adapter_dir}
    )
    time.sleep(0.05)
    return 0


if __name__ == "__main__":
    sys.exit(main())
