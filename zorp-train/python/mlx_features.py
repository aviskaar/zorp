"""Turn documents into fixed-size vectors from a pretrained checkpoint.

    python mlx_features.py --checkpoint RUN/step_N --tokenizer-dir TOK --data rows.jsonl --out feats.npy

Each line of --data is a JSON object with a "text" field. Every document is
framed the way training saw it, <|endoftext|> then the document then
<|endoftext|>, and run through the model once. Two vectors come out of the
final normalised hidden state and are written side by side, one row per
document in input order:

  mean  the average over every position, which sees the whole document
  last  the closing <|endoftext|>, the one position a causal model lets
        read everything before it

A linear probe trained on these is the cheapest honest question to ask a
pretrained model about a task: the weights are frozen, so the probe can only
use what pretraining put there. A document longer than the window keeps its
first window, and the count of those is reported.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time

import mlx.core as mx
import mlx.nn as nn
import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from mlx_eval import load_model  # noqa: E402
from mlx_train import eos_id, load_tokenizer  # noqa: E402


def hidden(model, x):
    """The final normalised hidden state, the input the output head reads."""
    h = model.embed(x)
    mask = nn.MultiHeadAttention.create_additive_causal_mask(x.shape[1]).astype(h.dtype)
    for layer in model.layers:
        h = layer(h, mask)
    return model.norm(h)


def features(model, batch):
    """Mean and last-position vectors for a batch of id lists of different lengths."""
    longest = max(len(ids) for ids in batch)
    x = mx.array([ids + [0] * (longest - len(ids)) for ids in batch])
    lengths = mx.array([len(ids) for ids in batch])
    h = hidden(model, x)
    # Padding sits after every real token, and attention is causal, so the
    # real positions never see it. It is only left out of the mean.
    valid = (mx.arange(longest)[None, :] < lengths[:, None]).astype(h.dtype)[..., None]
    mean = (h * valid).sum(axis=1) / valid.sum(axis=1)
    last = h[mx.arange(len(batch)), lengths - 1]
    return mx.concatenate([mean, last], axis=-1)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--checkpoint", required=True)
    ap.add_argument("--tokenizer-dir", required=True)
    ap.add_argument("--data", required=True)
    ap.add_argument("--out", required=True, help=".npy file, float32, one row per document")
    ap.add_argument("--batch-size", type=int, default=64)
    ap.add_argument("--cache-limit-gb", type=float, default=2.0)
    args = ap.parse_args(argv)

    start = time.time()
    mx.set_cache_limit(int(args.cache_limit_gb * 1024**3))  # see mlx_eval.py
    model, config = load_model(args.checkpoint)
    tokenizer = load_tokenizer(args.tokenizer_dir)
    if tokenizer is None:
        raise SystemExit(f"no tokenizer.json in {args.tokenizer_dir}")
    eos = eos_id(tokenizer)
    if eos is None:
        raise SystemExit("the tokenizer has no <|endoftext|>; documents cannot be framed as in training")
    window = config.get("max_position_embeddings", 512)
    with open(args.data, encoding="utf-8") as f:
        texts = [json.loads(line)["text"] for line in f if line.strip()]

    rows, cut = [], 0
    for i in range(0, len(texts), args.batch_size):
        batch = []
        for enc in tokenizer.encode_batch(texts[i:i + args.batch_size]):
            ids = [eos] + enc.ids + [eos]
            if len(ids) > window:
                cut += 1
                ids = ids[:window]
            batch.append(ids)
        out = features(model, batch)
        mx.eval(out)
        rows.append(np.array(out, dtype=np.float32))
    np.save(args.out, np.concatenate(rows))
    print(json.dumps({"checkpoint": os.path.abspath(args.checkpoint), "docs": len(texts), "cut_to_window": cut,
                      "dim": int(rows[0].shape[1]), "seconds": round(time.time() - start, 1),
                      "peak_memory_gb": round(mx.get_peak_memory() / 1e9, 3)}))


if __name__ == "__main__":
    main()
