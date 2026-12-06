"""Score a pretrained checkpoint on held-out text, per group.

    python mlx_eval.py --checkpoint RUN/step_N --tokenizer-dir TOK --data heldout.jsonl \
        --group-by part [--group-by label] [--out report.json]

Each line of --data is a JSON object with a "text" field and any other
fields named by --group-by. Every document is scored on its own, the way
training saw it: <|endoftext|> in front as context, then the document,
then <|endoftext|>, so the model is also scored on knowing where a document
ends. A document longer than the model's window is cut into consecutive
windows, each starting from the last token of the one before, so no token
is scored twice and none is skipped.

Reported per group: documents, tokens scored, characters, loss in nats per
token, perplexity, and bits per character. Loss per token depends on the
tokenizer, so it cannot compare two tokenizers or two scripts. Bits per
character can, because the character count is the same whatever the
tokenizer did with it.

With --per-doc FILE, one line per document is also written in input order:
its group, tokens, characters and summed loss, for analyses that need
documents rather than group totals.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import sys
import time
from collections import defaultdict

import mlx.core as mx
import mlx.nn as nn

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from mlx_train import QwenModel, eos_id, load_tokenizer  # noqa: E402


def load_model(checkpoint_dir):
    with open(os.path.join(checkpoint_dir, "config.json")) as f:
        config = json.load(f)
    model = QwenModel(config)
    model.load_weights(os.path.join(checkpoint_dir, "model.safetensors"))
    model.eval()
    mx.eval(model.parameters())
    return model, config


def windows(ids, length):
    """Consecutive windows of at most length + 1 ids that overlap by one.

    Window k predicts ids[k*length + 1 : (k+1)*length + 1] from the ids before
    each one, so every id after the first is a target exactly once.
    """
    out = []
    start = 0
    while start < len(ids) - 1:
        out.append(ids[start:start + length + 1])
        start += length
    return out


def score_windows(model, batch):
    """Summed cross-entropy (nats) and target count for each window, in one forward pass."""
    longest = max(len(w) for w in batch)
    xs, ys, mask = [], [], []
    for w in batch:
        pad = longest - len(w)
        xs.append(w[:-1] + [0] * pad)
        ys.append(w[1:] + [0] * pad)
        mask.append([1.0] * (len(w) - 1) + [0.0] * pad)
    m = mx.array(mask)
    ce = nn.losses.cross_entropy(model(mx.array(xs)), mx.array(ys), reduction="none") * m
    return ce.sum(axis=1).tolist(), [int(n) for n in m.sum(axis=1).tolist()]


def evaluate(model, tokenizer, rows, group_by, length, batch_size, per_doc=None):
    eos = eos_id(tokenizer)
    if eos is None:
        raise SystemExit("the tokenizer has no <|endoftext|>; documents cannot be framed as in training")
    totals = defaultdict(lambda: {"docs": 0, "tokens": 0, "chars": 0, "nats": 0.0})
    pending = []  # (group keys, document index, window)
    docs = [{"nats": 0.0, "tokens": 0} for _ in rows]

    def flush():
        if not pending:
            return
        nats, counts = score_windows(model, [w for _, _, w in pending])
        for (keys, i, _), n_nats, n in zip(pending, nats, counts):
            docs[i]["nats"] += n_nats
            docs[i]["tokens"] += n
            for key in keys:
                totals[key]["nats"] += n_nats
                totals[key]["tokens"] += n
        pending.clear()

    for i, row in enumerate(rows):
        text = row["text"]
        group = "|".join(f"{g}={row.get(g)}" for g in group_by) if group_by else "all"
        keys = ("overall", group)
        for key in keys:
            totals[key]["docs"] += 1
            totals[key]["chars"] += len(text)
        ids = [eos] + tokenizer.encode(text).ids + [eos]
        for w in windows(ids, length):
            pending.append((keys, i, w))
            if len(pending) >= batch_size:
                flush()
    flush()
    if per_doc:
        with open(per_doc, "w", encoding="utf-8") as f:
            for row, d in zip(rows, docs):
                group = "|".join(f"{g}={row.get(g)}" for g in group_by) if group_by else "all"
                f.write(json.dumps({"group": group, "tokens": d["tokens"], "chars": len(row["text"]),
                                    "nats": round(d["nats"], 4)}) + "\n")

    report = {}
    for key, t in sorted(totals.items()):
        nats_per_token = t["nats"] / t["tokens"] if t["tokens"] else None
        report[key] = {
            "docs": t["docs"],
            "tokens": t["tokens"],
            "chars": t["chars"],
            "loss": round(nats_per_token, 4) if nats_per_token is not None else None,
            "perplexity": round(math.exp(nats_per_token), 2) if nats_per_token is not None else None,
            "bits_per_char": round(t["nats"] / math.log(2) / t["chars"], 4) if t["chars"] else None,
            "chars_per_token": round(t["chars"] / t["tokens"], 3) if t["tokens"] else None,
        }
    return report


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--checkpoint", required=True)
    ap.add_argument("--tokenizer-dir", required=True)
    ap.add_argument("--data", required=True)
    ap.add_argument("--group-by", action="append", default=[])
    ap.add_argument("--batch-size", type=int, default=32)
    ap.add_argument("--out")
    ap.add_argument("--cache-limit-gb", type=float, default=2.0)
    ap.add_argument("--per-doc", help="also write one line per document, in input order, to this file")
    args = ap.parse_args(argv)

    start = time.time()
    # Every batch has a different padded length, so MLX's buffer cache keeps
    # each shape's freed buffers. Uncapped, an 18.9M model's evaluation held
    # 36 to 50 GB of process footprint against a 2.2 GB peak of live arrays.
    mx.set_cache_limit(int(args.cache_limit_gb * 1024**3))
    model, config = load_model(args.checkpoint)
    tokenizer = load_tokenizer(args.tokenizer_dir)
    if tokenizer is None:
        raise SystemExit(f"no tokenizer.json in {args.tokenizer_dir}")
    length = config.get("max_position_embeddings", 512)
    with open(args.data, encoding="utf-8") as f:
        rows = [json.loads(line) for line in f if line.strip()]
    groups = evaluate(model, tokenizer, rows, args.group_by, length, args.batch_size, args.per_doc)
    result = {
        "checkpoint": os.path.abspath(args.checkpoint),
        "data": os.path.abspath(args.data),
        "group_by": args.group_by,
        "window": length,
        "seconds": round(time.time() - start, 1),
        "peak_memory_gb": round(mx.get_peak_memory() / 1e9, 3),
        "cache_limit_gb": args.cache_limit_gb,
        "groups": groups,
    }
    text = json.dumps(result, indent=2, ensure_ascii=False)
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            f.write(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
