"""Fine-tune a pretrained checkpoint to answer one Choice question about a document.

    python mlx_decide.py --checkpoint RUN/step_N --tokenizer-dir TOK \
        --train train.jsonl --eval holdout.jsonl --out RUN_DIR \
        [--attention causal|bidirectional] [--pool mean|last] [--epochs 3]

Each line of --train and --eval is {"text": ..., "label": ...}. The options of
the question are the distinct labels in --train, sorted, and a binary yes/no
question is the two-option case. The whole model is trained together with a
new linear head over the pooled final hidden state.

What decides the shape of this:
- Documents are framed as in pretraining, <|endoftext|> on both sides, so the
  fine-tune starts from inputs the model has seen.
- `--attention bidirectional` lets every position see the whole document.
  The pretrained weights only ever saw a causal mask, so whether that helps a
  classifier is a question to measure, not to assume.
- Padding never changes a document's answer: it is masked out of attention as
  a key in both modes and left out of the mean.
- The number of epochs is fixed up front and the last epoch is what is saved.
  --eval is scored after every epoch and reported, never used to choose, so it
  stays a held-out set.

Writes RUN_DIR/model.safetensors (backbone and head), RUN_DIR/decide.json (the
recipe, options, attention, pool and training settings), and with
--predictions FILE one line of option probabilities per --eval document, in
input order. Progress goes to stdout as JSON lines, like mlx_train.py.
With --distill-weight W, a --train line may also carry "teacher": {option:
probability, ...}, another model's answer for that document. Its loss is then
(1 - W) x cross-entropy with the label + W x cross-entropy with the teacher's
probabilities, so the model learns how sure the teacher was, not only which
side it chose. Lines without a teacher use the label alone. For an honest
teacher signal the probabilities must come from a model that never trained on
that document (out-of-fold), or the teacher just repeats the labels.

With --also-predict FILE --also-predictions OUT, a second labelled-or-not set
(for example a calibration split carved from train) is scored after training
and written the same way. It is never scored during training and decides
nothing here; a calibration step reads it afterwards.
With --latency N, the first N --eval documents are then answered one at a
time and p50/p95 milliseconds per document are reported.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import sys
import time

import mlx.core as mx
import mlx.nn as nn
import mlx.optimizers as optim
import numpy as np
from mlx.utils import tree_flatten

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from mlx_eval import load_model  # noqa: E402
from mlx_train import eos_id, load_tokenizer  # noqa: E402


def emit(event):
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()


def attention_mask(lengths, length, attention, dtype):
    """Additive mask, (B, 1, L, L): padded keys hidden, plus the causal triangle when asked."""
    keys = mx.arange(length)[None, :] < lengths[:, None]
    mask = mx.where(keys[:, None, None, :], 0.0, -1e9)
    if attention == "causal":
        mask = mask + nn.MultiHeadAttention.create_additive_causal_mask(length)[None, None]
    return mask.astype(dtype)


class Decider(nn.Module):
    def __init__(self, backbone, n_options, attention="causal", pool="mean"):
        super().__init__()
        self.backbone = backbone
        self.head = nn.Linear(backbone.norm.weight.shape[0], n_options)
        self.attention = attention
        self.pool = pool

    def pooled(self, x, lengths):
        bb = self.backbone
        h = bb.embed(x)
        mask = attention_mask(lengths, x.shape[1], self.attention, h.dtype)
        for layer in bb.layers:
            h = layer(h, mask)
        h = bb.norm(h)
        if self.pool == "last":
            return h[mx.arange(x.shape[0]), lengths - 1]
        valid = (mx.arange(x.shape[1])[None, :] < lengths[:, None]).astype(h.dtype)[..., None]
        return (h * valid).sum(axis=1) / valid.sum(axis=1)

    def __call__(self, x, lengths):
        return self.head(self.pooled(x, lengths))


def encode(tokenizer, texts, eos, window):
    out = []
    for enc in tokenizer.encode_batch(texts):
        ids = [eos] + enc.ids + [eos]
        out.append(ids[:window])
    return out


def batches(ids, labels, size, shuffle, rng, soft=None):
    order = list(range(len(ids)))
    if shuffle:
        rng.shuffle(order)
    for i in range(0, len(order), size):
        idx = order[i:i + size]
        # Pad to a multiple of 16 so there are few distinct shapes to compile kernels for.
        longest = -(-max(len(ids[j]) for j in idx) // 16) * 16
        x = mx.array([ids[j] + [0] * (longest - len(ids[j])) for j in idx])
        lengths = mx.array([len(ids[j]) for j in idx])
        y = mx.array([labels[j] for j in idx]) if labels is not None else None
        if soft is not None:
            yield idx, x, lengths, y, mx.array([soft[j][0] for j in idx]), mx.array([soft[j][1] for j in idx])
        else:
            yield idx, x, lengths, y


def predict(model, ids, size=64):
    probs = [None] * len(ids)
    for idx, x, lengths, *_ in batches(ids, None, size, False, None):
        p = mx.softmax(model(x, lengths), axis=-1)
        mx.eval(p)
        for j, row in zip(idx, np.array(p).tolist()):
            probs[j] = row
    return probs


def read(path):
    with open(path, encoding="utf-8") as f:
        return [json.loads(line) for line in f if line.strip()]


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--checkpoint", required=True)
    ap.add_argument("--tokenizer-dir", required=True)
    ap.add_argument("--train", required=True)
    ap.add_argument("--eval", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--predictions")
    ap.add_argument("--attention", choices=["causal", "bidirectional"], default="causal")
    ap.add_argument("--pool", choices=["mean", "last"], default="mean")
    ap.add_argument("--epochs", type=int, default=3)
    ap.add_argument("--batch-size", type=int, default=32)
    ap.add_argument("--learning-rate", type=float, default=1e-4)
    ap.add_argument("--warmup-fraction", type=float, default=0.06)
    ap.add_argument("--weight-decay", type=float, default=0.01)
    ap.add_argument("--grad-clip", type=float, default=1.0)
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--cache-limit-gb", type=float, default=4.0)
    ap.add_argument("--latency", type=int, default=0)
    ap.add_argument("--distill-weight", type=float, default=0.0)
    ap.add_argument("--also-predict", help="a further JSONL of documents to score after training")
    ap.add_argument("--also-predictions", help="where to write --also-predict's option probabilities")
    args = ap.parse_args(argv)

    start = time.time()
    mx.set_cache_limit(int(args.cache_limit_gb * 1024**3))
    random.seed(args.seed)
    mx.random.seed(args.seed)
    rng = random.Random(args.seed)

    backbone, recipe = load_model(args.checkpoint)
    tokenizer = load_tokenizer(args.tokenizer_dir)
    eos = eos_id(tokenizer) if tokenizer is not None else None
    if eos is None:
        raise SystemExit("the tokenizer is missing or has no <|endoftext|>")
    window = recipe.get("max_position_embeddings", 512)

    train_rows, eval_rows = read(args.train), read(args.eval)
    options = sorted({str(r["label"]) for r in train_rows})
    if len(options) < 2:
        raise SystemExit(f"a question needs at least two options; --train has {options}")
    index = {o: i for i, o in enumerate(options)}
    unknown = sorted({str(r["label"]) for r in eval_rows} - set(options))
    if unknown:
        raise SystemExit(f"--eval has labels that --train never shows: {unknown}")
    train_ids = encode(tokenizer, [r["text"] for r in train_rows], eos, window)
    eval_ids = encode(tokenizer, [r["text"] for r in eval_rows], eos, window)
    train_y = [index[str(r["label"])] for r in train_rows]
    # (teacher distribution, has-teacher flag) per training document.
    n_opt = len(options)
    soft = [([float(r["teacher"].get(o, 0.0)) for o in options], 1.0) if isinstance(r.get("teacher"), dict)
            else ([0.0] * n_opt, 0.0) for r in train_rows]
    with_teacher = int(sum(f for _, f in soft))
    if args.distill_weight and not with_teacher:
        raise SystemExit("--distill-weight was given but no --train line has a teacher")
    eval_y = [index[str(r["label"])] for r in eval_rows]

    model = Decider(backbone, len(options), args.attention, args.pool)
    model.train()
    mx.eval(model.parameters())
    steps_per_epoch = math.ceil(len(train_ids) / args.batch_size)
    total = steps_per_epoch * args.epochs
    warmup = max(1, int(total * args.warmup_fraction))
    schedule = optim.join_schedules([optim.linear_schedule(args.learning_rate / warmup, args.learning_rate, warmup),
                                     optim.cosine_decay(args.learning_rate, max(1, total - warmup))], [warmup])
    optimizer = optim.AdamW(learning_rate=schedule, weight_decay=args.weight_decay)

    w = args.distill_weight

    def loss_fn(m, x, lengths, y, t, has_t):
        logits = m(x, lengths)
        hard = nn.losses.cross_entropy(logits, y)
        if not w:
            return mx.mean(hard)
        soft_ce = -(t * nn.log_softmax(logits, axis=-1)).sum(axis=-1)
        return mx.mean(hard * (1 - w * has_t) + soft_ce * w * has_t)

    loss_and_grad = nn.value_and_grad(model, loss_fn)
    emit({"type": "init", "checkpoint": os.path.abspath(args.checkpoint), "options": options,
          "train_docs": len(train_ids), "eval_docs": len(eval_ids), "attention": args.attention, "pool": args.pool,
          "steps": total, "distill_weight": w, "train_docs_with_teacher": with_teacher, "cut_to_window": sum(len(enc.ids) + 2 > window for enc in
                                               tokenizer.encode_batch([r["text"] for r in train_rows]))})

    step = 0
    for epoch in range(1, args.epochs + 1):
        model.train()
        t0, seen, running = time.time(), 0, 0.0
        for _, x, lengths, y, t, has_t in batches(train_ids, train_y, args.batch_size, True, rng, soft):
            loss, grads = loss_and_grad(model, x, lengths, y, t, has_t)
            if args.grad_clip:
                grads, _ = optim.clip_grad_norm(grads, args.grad_clip)
            optimizer.update(model, grads)
            mx.eval(model.parameters(), optimizer.state, loss)
            step += 1
            seen += x.shape[0]
            running += float(loss.item())
            if step % 50 == 0:
                emit({"type": "step", "step": step, "epoch": epoch, "loss": round(running / 50, 4),
                      "lr": float(schedule(step)), "docs_per_sec": round(seen / (time.time() - t0), 1),
                      "peak_memory_gb": round(mx.get_peak_memory() / 1e9, 2)})
                running = 0.0
        model.eval()
        probs = predict(model, eval_ids)
        nll = -float(np.mean([math.log(max(p[y], 1e-12)) for p, y in zip(probs, eval_y)]))
        acc = float(np.mean([int(np.argmax(p)) == y for p, y in zip(probs, eval_y)]))
        emit({"type": "epoch", "epoch": epoch, "eval_loss": round(nll, 4), "eval_accuracy": round(acc, 4),
              "epoch_seconds": round(time.time() - t0, 1)})

    os.makedirs(args.out, exist_ok=True)
    mx.save_safetensors(os.path.join(args.out, "model.safetensors"), dict(tree_flatten(model.parameters())))
    with open(os.path.join(args.out, "decide.json"), "w") as f:
        json.dump({"recipe": recipe, "options": options, "attention": args.attention, "pool": args.pool,
                   "base_checkpoint": os.path.abspath(args.checkpoint), "tokenizer_dir": args.tokenizer_dir,
                   "epochs": args.epochs, "batch_size": args.batch_size, "learning_rate": args.learning_rate,
                   "distill_weight": w,
                   "seed": args.seed}, f, indent=2)
    if args.predictions:
        with open(args.predictions, "w") as f:
            for p in probs:
                f.write(json.dumps(dict(zip(options, [round(v, 6) for v in p]))) + "\n")

    if args.also_predict:
        if not args.also_predictions:
            raise SystemExit("--also-predict needs --also-predictions")
        also_ids = encode(tokenizer, [r["text"] for r in read(args.also_predict)], eos, window)
        with open(args.also_predictions, "w") as f:
            for p in predict(model, also_ids):
                f.write(json.dumps(dict(zip(options, [round(v, 6) for v in p]))) + "\n")

    latency = None
    if args.latency:
        times = []
        for ids in eval_ids[:args.latency + 10]:
            t = time.perf_counter()
            p = mx.softmax(model(mx.array([ids]), mx.array([len(ids)])), axis=-1)
            mx.eval(p)
            times.append((time.perf_counter() - t) * 1000)
        times = sorted(times[10:])  # the first ten warm the kernels up
        latency = {"n": len(times), "p50_ms": round(times[len(times) // 2], 2),
                   "p95_ms": round(times[int(len(times) * 0.95) - 1], 2)}
    emit({"type": "done", "seconds": round(time.time() - start, 1), "steps": step,
          "peak_memory_gb": round(mx.get_peak_memory() / 1e9, 2), "latency": latency})


if __name__ == "__main__":
    main()
