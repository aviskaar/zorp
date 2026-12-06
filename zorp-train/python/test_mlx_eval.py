"""Self-check for mlx_eval.py. Needs MLX, so it runs in the training environment:

    ~/.zorp/training-env/bin/python zorp-train/python/test_mlx_eval.py

What it pins:
- Windows score every token after the first exactly once, for documents
  shorter than, equal to, and longer than the window.
- Padding a short window to share a batch with a long one changes neither
  its loss nor its token count.
- Scoring in windows gives the same total as one pass when the document
  fits, so cutting a document does not quietly change what is measured.
"""
import os
import sys

import mlx.core as mx

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mlx_eval  # noqa: E402
from mlx_train import QwenModel  # noqa: E402

RECIPE = {"vocab_size": 64, "hidden_size": 32, "intermediate_size": 64, "num_hidden_layers": 2,
          "num_attention_heads": 4, "num_key_value_heads": 2, "max_position_embeddings": 16,
          "rope_theta": 10000.0, "position_encoding": "rope"}


def check_windows_cover_each_target_once():
    for n in (2, 5, 16, 17, 40, 49):
        ids = list(range(n))
        targets = [t for w in mlx_eval.windows(ids, 8) for t in w[1:]]
        assert targets == ids[1:], (n, targets)
        assert all(len(w) <= 9 for w in mlx_eval.windows(ids, 8))


def check_padding_changes_nothing():
    mx.random.seed(0)
    model = QwenModel(RECIPE)
    mx.eval(model.parameters())
    short, long = [1, 2, 3, 4], [5, 6, 7, 8, 9, 10, 11, 12, 13]
    alone, n_alone = mlx_eval.score_windows(model, [short])
    both, n_both = mlx_eval.score_windows(model, [short, long])
    assert n_alone[0] == n_both[0] == 3
    assert abs(alone[0] - both[0]) < 1e-4, (alone, both)


def check_one_window_matches_one_pass():
    mx.random.seed(1)
    model = QwenModel(RECIPE)
    mx.eval(model.parameters())
    ids = [3, 9, 27, 17, 51, 25, 11, 33]
    whole, n = mlx_eval.score_windows(model, [ids])
    parts = mlx_eval.windows(ids, 16)
    assert len(parts) == 1 and n[0] == len(ids) - 1
    split, n_split = mlx_eval.score_windows(model, parts)
    assert abs(sum(split) - whole[0]) < 1e-4 and sum(n_split) == n[0]


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("check_"):
            fn()
            print("ok", name)
