"""Self-check for mlx_features.py. Needs MLX, so it runs in the training environment:

    ~/.zorp/training-env/bin/python zorp-train/python/test_mlx_features.py

What it pins:
- The hidden state is the one the model's own output head reads, so a probe
  sees what pretraining trained and not a copy that drifted from it.
- A document's vectors do not change when it shares a batch with a longer
  one, so batch size cannot move a probe's score.
"""
import os
import sys

import mlx.core as mx

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mlx_features  # noqa: E402
from mlx_train import QwenModel  # noqa: E402

RECIPE = {"vocab_size": 64, "hidden_size": 32, "intermediate_size": 64, "num_hidden_layers": 2,
          "num_attention_heads": 4, "num_key_value_heads": 2, "max_position_embeddings": 16,
          "rope_theta": 10000.0, "position_encoding": "rope"}


def model():
    mx.random.seed(0)
    m = QwenModel(RECIPE)
    mx.eval(m.parameters())
    return m


def check_hidden_is_what_the_head_reads():
    m = model()
    x = mx.array([[1, 5, 9, 3, 7]])
    logits = m(x)
    again = m.embed.as_linear(mlx_features.hidden(m, x))
    assert mx.allclose(logits, again, atol=1e-5).item()


def check_padding_changes_nothing():
    m = model()
    short, long = [1, 2, 3, 4], [5, 6, 7, 8, 9, 10, 11, 12, 13]
    alone = mlx_features.features(m, [short])
    both = mlx_features.features(m, [short, long])
    assert mx.allclose(alone[0], both[0], atol=1e-4).item()


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("check_"):
            fn()
            print("ok", name)
