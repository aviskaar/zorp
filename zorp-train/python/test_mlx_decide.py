"""Self-check for mlx_decide.py. Needs MLX, so it runs in the training environment:

    ~/.zorp/training-env/bin/python zorp-train/python/test_mlx_decide.py

What it pins:
- In both attention modes a document's answer does not change when it shares
  a batch with a longer one. With bidirectional attention a real token would
  otherwise attend to the padding after it.
- The causal mode matches the pretrained model's own forward pass, so a
  causal fine-tune starts from exactly what pretraining produced.
- The trainer learns a separable toy question end to end, which is what
  catches a head that is not wired to the loss, and --also-predict scores a
  second file with that same final model.
"""
import json
import os
import subprocess
import sys
import tempfile

import mlx.core as mx

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mlx_decide  # noqa: E402
from mlx_train import QwenModel  # noqa: E402

RECIPE = {"vocab_size": 96, "hidden_size": 32, "intermediate_size": 64, "num_hidden_layers": 2,
          "num_attention_heads": 4, "num_key_value_heads": 2, "max_position_embeddings": 32,
          "rope_theta": 10000.0, "position_encoding": "rope", "qk_norm": True, "tie_word_embeddings": True}


def decider(attention):
    mx.random.seed(0)
    m = mlx_decide.Decider(QwenModel(RECIPE), 2, attention, "mean")
    mx.eval(m.parameters())
    return m


def check_padding_changes_nothing_in_either_mode():
    short, long = [1, 2, 3, 4], [5, 6, 7, 8, 9, 10, 11, 12, 13]
    for attention in ("causal", "bidirectional"):
        m = decider(attention)
        alone = m(mx.array([short]), mx.array([4]))
        both = m(mx.array([short + [0] * 5, long]), mx.array([4, 9]))
        assert mx.allclose(alone[0], both[0], atol=1e-4).item(), attention


def check_causal_matches_the_pretrained_forward_pass():
    m = decider("causal")
    x = mx.array([[3, 1, 4, 1, 5, 9]])
    ours = m.backbone.embed.as_linear(_hidden(m, x))
    assert mx.allclose(ours, m.backbone(x), atol=1e-5).item()


def _hidden(m, x):
    bb = m.backbone
    h = bb.embed(x)
    mask = mlx_decide.attention_mask(mx.array([x.shape[1]]), x.shape[1], "causal", h.dtype)
    for layer in bb.layers:
        h = layer(h, mask)
    return bb.norm(h)


def check_learns_a_separable_question():
    from tokenizers import Tokenizer, models, pre_tokenizers, trainers
    with tempfile.TemporaryDirectory() as d:
        rows = [{"text": "win prize click link now " * 2, "label": "scam"} for _ in range(40)] + \
               [{"text": "see you at lunch tomorrow ok " * 2, "label": "legit"} for _ in range(40)]
        for name in ("train", "eval"):
            with open(os.path.join(d, f"{name}.jsonl"), "w") as f:
                for r in rows:
                    f.write(json.dumps(r) + "\n")
        tok = Tokenizer(models.BPE(unk_token="<unk>"))
        tok.pre_tokenizer = pre_tokenizers.Whitespace()
        tok.train([os.path.join(d, "train.jsonl")], trainers.BpeTrainer(
            vocab_size=RECIPE["vocab_size"], special_tokens=["<|endoftext|>", "<unk>"]))
        os.makedirs(os.path.join(d, "tok"))
        tok.save(os.path.join(d, "tok", "tokenizer.json"))
        mx.random.seed(0)
        base = QwenModel(RECIPE)
        mx.eval(base.parameters())
        os.makedirs(os.path.join(d, "base"))
        from mlx.utils import tree_flatten
        mx.save_safetensors(os.path.join(d, "base", "model.safetensors"), dict(tree_flatten(base.parameters())))
        with open(os.path.join(d, "base", "config.json"), "w") as f:
            json.dump(RECIPE, f)
        out = subprocess.run([sys.executable, os.path.join(os.path.dirname(__file__), "mlx_decide.py"),
                              "--checkpoint", os.path.join(d, "base"), "--tokenizer-dir", os.path.join(d, "tok"),
                              "--train", os.path.join(d, "train.jsonl"), "--eval", os.path.join(d, "eval.jsonl"),
                              "--out", os.path.join(d, "run"), "--predictions", os.path.join(d, "p.jsonl"),
                              "--attention", "bidirectional", "--epochs", "3", "--batch-size", "8",
                              "--learning-rate", "3e-3", "--latency", "5",
                              "--also-predict", os.path.join(d, "eval.jsonl"),
                              "--also-predictions", os.path.join(d, "also.jsonl")], capture_output=True, text=True)
        events = [json.loads(line) for line in out.stdout.splitlines() if line.startswith("{")]
        assert out.returncode == 0, out.stderr[-2000:]
        epochs = [e for e in events if e["type"] == "epoch"]
        assert epochs[-1]["eval_accuracy"] == 1.0, epochs
        assert events[0]["options"] == ["legit", "scam"]
        preds = [json.loads(line) for line in open(os.path.join(d, "p.jsonl"))]
        assert len(preds) == 80 and preds[0]["scam"] > 0.5 > preds[-1]["scam"]
        assert events[-1]["latency"]["n"] == 5
        # The extra set is scored by the same final model, so the same documents get the same answers.
        also = [json.loads(line) for line in open(os.path.join(d, "also.jsonl"))]
        assert also == preds


def _toy_run(d, teacher, extra):
    from tokenizers import Tokenizer, models, pre_tokenizers, trainers
    from mlx.utils import tree_flatten
    rows = [{"text": "win prize click link now " * 2, "label": "scam"} for _ in range(40)] + \
           [{"text": "see you at lunch tomorrow ok " * 2, "label": "legit"} for _ in range(40)]
    with open(os.path.join(d, "train.jsonl"), "w") as f:
        for r in rows:
            f.write(json.dumps(dict(r, **({"teacher": teacher} if teacher else {}))) + "\n")
    with open(os.path.join(d, "eval.jsonl"), "w") as f:
        for r in rows:
            f.write(json.dumps(r) + "\n")
    tok = Tokenizer(models.BPE(unk_token="<unk>"))
    tok.pre_tokenizer = pre_tokenizers.Whitespace()
    tok.train([os.path.join(d, "eval.jsonl")], trainers.BpeTrainer(
        vocab_size=RECIPE["vocab_size"], special_tokens=["<|endoftext|>", "<unk>"]))
    os.makedirs(os.path.join(d, "tok"), exist_ok=True)
    tok.save(os.path.join(d, "tok", "tokenizer.json"))
    mx.random.seed(0)
    base = QwenModel(RECIPE)
    mx.eval(base.parameters())
    os.makedirs(os.path.join(d, "base"), exist_ok=True)
    mx.save_safetensors(os.path.join(d, "base", "model.safetensors"), dict(tree_flatten(base.parameters())))
    with open(os.path.join(d, "base", "config.json"), "w") as f:
        json.dump(RECIPE, f)
    out = subprocess.run([sys.executable, os.path.join(os.path.dirname(__file__), "mlx_decide.py"),
                          "--checkpoint", os.path.join(d, "base"), "--tokenizer-dir", os.path.join(d, "tok"),
                          "--train", os.path.join(d, "train.jsonl"), "--eval", os.path.join(d, "eval.jsonl"),
                          "--out", os.path.join(d, "run"), "--predictions", os.path.join(d, "p.jsonl"),
                          "--epochs", "3", "--batch-size", "8", "--learning-rate", "3e-3", *extra],
                         capture_output=True, text=True)
    assert out.returncode == 0, out.stderr[-2000:]
    return [json.loads(line)["scam"] for line in open(os.path.join(d, "p.jsonl"))]


def check_distillation_pulls_toward_the_teacher():
    """A teacher saying 50/50 on every document, at full weight, keeps the model near 50/50 although
    the labels are trivially separable; without distillation the same run becomes confident."""
    with tempfile.TemporaryDirectory() as d:
        plain = _toy_run(d, None, [])
    with tempfile.TemporaryDirectory() as d:
        taught = _toy_run(d, {"scam": 0.5, "legit": 0.5}, ["--distill-weight", "1.0"])
    assert max(abs(p - 0.5) for p in plain) > 0.3, plain[:3]
    assert max(abs(p - 0.5) for p in taught) < 0.15, taught[:3]


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("check_"):
            fn()
            print("ok", name)
