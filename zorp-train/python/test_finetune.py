"""Tests for mlx_finetune.py. The end-to-end ones need mlx-lm on Apple Silicon."""

import importlib.util
import json
import os
import subprocess
import sys

import pytest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from mlx_finetune import is_prefix, split_by_length, to_messages  # noqa: E402

BASE = "mlx-community/Qwen3-0.6B-4bit"
needs_mlx_lm = pytest.mark.skipif(
    importlib.util.find_spec("mlx_lm") is None, reason="needs mlx-lm"
)


def test_prompt_completion_becomes_chat():
    assert to_messages({"prompt": "p", "completion": "c"}) == [
        {"role": "user", "content": "p"},
        {"role": "assistant", "content": "c"},
    ]


def test_messages_pass_through():
    messages = [{"role": "user", "content": "p"}, {"role": "assistant", "content": "c"}]
    assert to_messages({"messages": messages}) == messages


@pytest.mark.parametrize("messages", [
    [{"role": "user", "content": "p"}],
    [{"role": "user", "content": "p"}, {"role": "assistant"}],
    ["not a message"],
])
def test_a_row_without_a_final_answer_is_refused(messages):
    with pytest.raises(ValueError):
        to_messages({"messages": messages})


def test_unknown_row_is_refused():
    with pytest.raises(ValueError):
        to_messages({"text": "x"})


def test_overlong_rows_are_dropped_and_counted():
    kept, dropped = split_by_length(
        [{"n": 5}, {"n": 50}], length=lambda r: r["n"], limit=10
    )
    assert kept == [{"n": 5}] and dropped == 50


def test_masked_prompt_must_be_a_prefix_of_the_full_render():
    assert is_prefix([1, 2], [1, 2, 3])
    assert not is_prefix([1, 9], [1, 2, 3])
    assert not is_prefix([1, 2, 3], [1, 2, 3])  # nothing left to learn


def run_script(tmp_path, rows=4, **extra):
    rows = [
        {"prompt": "add %d and %d" % (i, i), "completion": str(2 * i)} for i in range(rows)
    ]
    data = tmp_path / "data.jsonl"
    data.write_text("".join(json.dumps(r) + "\n" for r in rows))
    config = {
        "run_dir": str(tmp_path),
        "method": "lora",
        "base_model": BASE,
        "dataset_path": str(data),
        "val_dataset_path": str(data),
        "iters": 2,
        "batch_size": 1,
        "lora_layers": 2,
        "checkpoint_every_steps": 50,
    }
    config.update(extra)
    path = tmp_path / "config.json"
    path.write_text(json.dumps(config))
    proc = subprocess.run(
        [sys.executable, os.path.join(HERE, "mlx_finetune.py"), "--config", str(path)],
        capture_output=True,
        text=True,
    )
    events = [
        json.loads(line) for line in proc.stdout.splitlines() if line.startswith('{"')
    ]
    return proc, events


@needs_mlx_lm
def test_two_steps_save_a_loadable_adapter(tmp_path):
    import mlx_lm

    proc, events = run_script(tmp_path)
    assert proc.returncode == 0, proc.stdout + proc.stderr
    init = next(e for e in events if e["type"] == "init")
    assert init["corpus_tokens"] > 4 and init["dropped_tokens"] == 0
    assert init["mlx_lm_version"]
    assert [e["step"] for e in events if e["type"] == "step"] == [1, 2]
    assert any(e["type"] == "val" for e in events)
    last = [e for e in events if e["type"] == "step"][-1]
    final = events[-1]
    assert final["type"] == "checkpoint" and final["loss"] == last["loss"]
    # The registry lists and serves the adapter from this record.
    record = json.loads((tmp_path / "adapters" / "checkpoint.json").read_text())
    assert record["kind"] == "finetune" and record["base_model"] == BASE
    assert record["step"] == 2 and record["loss"] == last["loss"]
    mlx_lm.load(BASE, adapter_path=str(tmp_path / "adapters"))


@needs_mlx_lm
def test_one_rated_answer_is_enough_for_a_round(tmp_path):
    # A first round can be one thumbs-up; mlx-lm refuses fewer rows than a batch.
    proc, events = run_script(tmp_path, rows=1, batch_size=4)
    assert proc.returncode == 0, proc.stdout + proc.stderr
    assert [e["step"] for e in events if e["type"] == "step"] == [1, 2]


@needs_mlx_lm
def test_all_rows_overlong_is_an_error_not_a_run(tmp_path):
    proc, events = run_script(tmp_path, max_seq_length=3)
    assert proc.returncode == 1
    assert events[-1]["type"] == "error" and "max_seq_length" in events[-1]["message"]
    assert not (tmp_path / "adapters" / "adapters.safetensors").exists()


@needs_mlx_lm
def test_the_adapter_kept_is_the_one_with_the_lowest_held_out_loss(tmp_path):
    proc, events = run_script(tmp_path, iters=4, checkpoint_every_steps=1)
    assert proc.returncode == 0, proc.stdout + proc.stderr
    # mlx-lm reports a loss measured before step k+1 as step k; it is filed
    # under checkpoint k+1, the one saved next to where it was measured.
    vals = {e["step"] + 1: e["loss"] for e in events if e["type"] == "val"}
    adapters = tmp_path / "adapters"
    candidates = {s: l for s, l in vals.items() if s == 4 or (adapters / ("%07d_adapters.safetensors" % s)).exists()}
    best = min(candidates, key=lambda s: (candidates[s], -s))
    record = json.loads((adapters / "checkpoint.json").read_text())
    assert record["step"] == best and record["val_loss"] == candidates[best]
    kept = (adapters / "adapters.safetensors").read_bytes()
    assert kept == (adapters / ("%07d_adapters.safetensors" % best)).read_bytes()
