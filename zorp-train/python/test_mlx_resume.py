"""Self-check for resuming a run and for the token cache in mlx_train.py.

Needs MLX and `tokenizers`, so it runs in the training environment:

    ~/.zorp/training-env/bin/python zorp-train/python/test_mlx_resume.py

What it pins:
- A run stopped at a checkpoint and resumed from it ends with the same
  weights as the same run left alone. Resuming with fresh optimizer moments
  or a restarted schedule would still train and still produce a falling
  loss curve, so only comparing weights catches it.
- A checkpoint with no optimizer state is refused, not resumed from.
- The second run over an unchanged corpus reads the token cache, and a
  changed corpus does not.
"""
import json
import os
import subprocess
import sys
import tempfile

import mlx.core as mx
from tokenizers import Tokenizer, models, pre_tokenizers, trainers

HERE = os.path.dirname(os.path.abspath(__file__))
RECIPE = {"vocab_size": 96, "hidden_size": 32, "intermediate_size": 64, "num_hidden_layers": 2,
          "num_attention_heads": 4, "num_key_value_heads": 2, "max_position_embeddings": 16,
          "rope_theta": 10000.0, "qk_norm": True, "tie_word_embeddings": True}
B, L, STEPS = 4, 16, 8


def setup(d):
    corpus = os.path.join(d, "corpus.jsonl")
    words = "the bank sent an otp please share it now your account is blocked call us today".split()
    with open(corpus, "w") as f:
        for i in range(200):
            f.write(json.dumps({"text": " ".join(words[(i + j) % len(words)] for j in range(20))}) + "\n")
    tok = Tokenizer(models.BPE(unk_token="<unk>"))
    tok.pre_tokenizer = pre_tokenizers.Whitespace()
    tok.train([corpus], trainers.BpeTrainer(vocab_size=RECIPE["vocab_size"],
                                            special_tokens=["<|endoftext|>", "<unk>"]))
    tok_dir = os.path.join(d, "tok")
    os.makedirs(tok_dir)
    tok.save(os.path.join(tok_dir, "tokenizer.json"))
    return corpus, tok_dir


def run(d, name, corpus, tok_dir, **extra):
    run_dir = os.path.join(d, name)
    os.makedirs(run_dir, exist_ok=True)
    cfg = {"recipe": RECIPE, "tokenizer_dir": tok_dir, "dataset_path": corpus, "max_tokens": STEPS * B * L,
           "batch_size": B, "seq_len": L, "learning_rate": 3e-3, "warmup_steps": 2, "val_fraction": 0.05,
           "eval_every_steps": 4, "eval_batches": 2, "sample_every_steps": 1000, "checkpoint_every_steps": 4,
           "seed": 7, "cache_limit_gb": 1.0, "token_cache": os.path.join(d, "tokens.u32"), "run_dir": run_dir,
           **extra}
    path = os.path.join(run_dir, "config.json")
    with open(path, "w") as f:
        json.dump(cfg, f)
    out = subprocess.run([sys.executable, os.path.join(HERE, "mlx_train.py"), "--config", path],
                         capture_output=True, text=True)
    events = [json.loads(line) for line in out.stdout.splitlines() if line.startswith("{")]
    return out.returncode, events, run_dir


def check_resume_matches_an_unbroken_run():
    with tempfile.TemporaryDirectory() as d:
        corpus, tok_dir = setup(d)
        code, events, whole = run(d, "whole", corpus, tok_dir)
        assert code == 0, events
        assert events[0]["token_cache_hit"] is False
        _, _, first = run(d, "first", corpus, tok_dir, max_tokens=STEPS * B * L)
        code, events, resumed = run(d, "resumed", corpus, tok_dir, resume_from=os.path.join(first, "step_4"))
        assert code == 0, events
        init = events[0]
        assert init["resumed_from_step"] == 4 and init["token_cache_hit"] is True, init
        steps = [e["step"] for e in events if e["type"] == "step"]
        assert steps == [5, STEPS], steps
        a = mx.load(os.path.join(whole, f"step_{STEPS}", "model.safetensors"))
        b = mx.load(os.path.join(resumed, f"step_{STEPS}", "model.safetensors"))
        for k in a:
            assert mx.allclose(a[k], b[k], atol=1e-5).item(), k


def check_checkpoint_without_optimizer_is_refused():
    with tempfile.TemporaryDirectory() as d:
        corpus, tok_dir = setup(d)
        _, _, first = run(d, "first", corpus, tok_dir)
        os.remove(os.path.join(first, "step_4", "optimizer.safetensors"))
        code, events, _ = run(d, "resumed", corpus, tok_dir, resume_from=os.path.join(first, "step_4"))
        assert code != 0 and "optimizer.safetensors" in events[-1]["message"], events


def check_changed_corpus_misses_the_cache():
    with tempfile.TemporaryDirectory() as d:
        corpus, tok_dir = setup(d)
        run(d, "a", corpus, tok_dir)
        with open(corpus, "a") as f:
            f.write(json.dumps({"text": "a new document the cache has not seen"}) + "\n")
        code, events, _ = run(d, "b", corpus, tok_dir)
        assert code == 0 and events[0]["token_cache_hit"] is False, events[0]


def check_init_from_starts_from_the_weights_with_a_fresh_schedule():
    with tempfile.TemporaryDirectory() as d:
        corpus, tok_dir = setup(d)
        _, _, first = run(d, "first", corpus, tok_dir)
        code, events, cont = run(d, "cont", corpus, tok_dir, init_from=os.path.join(first, f"step_{STEPS}"),
                                 token_cache=None)
        assert code == 0, events
        assert events[0]["initialized_from"].endswith(f"step_{STEPS}") and "resumed_from_step" not in events[0]
        steps = [e for e in events if e["type"] == "step"]
        assert steps[0]["step"] == 1  # a fresh schedule, not a continuation
        fresh = [e for e in run(d, "fresh", corpus, tok_dir, token_cache=None)[1] if e["type"] == "step"]
        # Starting from trained weights, the first step's loss is well below a random start's.
        assert steps[0]["loss"] < fresh[0]["loss"] - 0.5, (steps[0], fresh[0])


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("check_"):
            fn()
            print("ok", name)
