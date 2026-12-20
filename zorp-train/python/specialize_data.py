"""Specialize: profile a dataset and split it so no group crosses splits.

    python specialize_data.py profile --data rows.csv --out eda.json
    python specialize_data.py split --data rows.csv --plan plan.json --out-dir DIR

Stdlib only, so the gates and their tests never need MLX. The rules come
from arXiv 2612.25603 (Model Specializer):

- Rows that share a group key (a patient, a claim, a document) all go to one
  split. With no group column the text itself is the key, so a duplicated
  text can never sit in train and in test at once.
- Labels are stratified: each label's groups are split 80/10/10 on their
  own, seed 42. A label with fewer than 3 groups cannot be, so its groups
  are pooled and split together, and eda/overlap says so.
- Exact duplicate rows are dropped, and a text given two different labels
  is dropped with all its rows: there is no right answer to learn from it.
- `prompt_for` is the one place a row becomes a prompt. Training rows and
  the scorer both use it, so the model is scored on the prompt it learned.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import os
import random
import re
import sys
from collections import Counter, defaultdict

SEED = 42
FRACTIONS = (0.8, 0.1, 0.1)
MAX_LABELS = 20
UNPARSEABLE = "UNPARSEABLE"


def load_rows(path):
    """A CSV (header row) or JSONL file as a list of dicts of strings."""
    with open(path, encoding="utf-8") as handle:
        if path.lower().endswith(".csv"):
            return [dict(r) for r in csv.DictReader(handle)]
        rows = []
        for n, line in enumerate(handle, 1):
            if not line.strip():
                continue
            row = json.loads(line)
            if not isinstance(row, dict):
                raise ValueError("line %d is not a JSON object" % n)
            rows.append({k: "" if v is None else (v if isinstance(v, str) else json.dumps(v))
                         for k, v in row.items()})
        return rows


def percentile(values, q):
    if not values:
        return 0
    values = sorted(values)
    return values[min(len(values) - 1, int(q * len(values)))]


def profile(rows):
    """What the person and the agent see before anything is decided."""
    columns = list(rows[0]) if rows else []
    n = len(rows)
    out = {"rows": n, "columns": {}, "duplicate_rows": n - len({json.dumps(r, sort_keys=True) for r in rows})}
    for col in columns:
        values = [r.get(col, "") for r in rows]
        present = [v for v in values if v.strip()]
        counts = Counter(present)
        lengths = [len(v) for v in present]
        info = {
            "missing": n - len(present),
            "distinct": len(counts),
            "length_p50": percentile(lengths, 0.5),
            "length_p95": percentile(lengths, 0.95),
            "repeated_values": sum(1 for c in counts.values() if c > 1),
        }
        if 2 <= len(counts) <= MAX_LABELS:
            info["label_counts"] = dict(counts.most_common())
        out["columns"][col] = info
    # A group key repeats (several rows per entity) but is not a label.
    out["candidate_group_keys"] = [
        c for c, i in out["columns"].items()
        if i["repeated_values"] and i["distinct"] > MAX_LABELS
    ]
    out["candidate_labels"] = [c for c, i in out["columns"].items() if "label_counts" in i]
    return out


def prompt_for(instruction, text):
    return instruction.strip() + "\n\n" + text


def split(rows, plan):
    text_col, target_col = plan["text_column"], plan["target_column"]
    group_col = plan.get("group_column") or None
    classify = plan["task"] == "classify"
    report = {"warnings": []}

    seen, kept = set(), []
    for r in rows:
        key = (r.get(text_col, ""), r.get(target_col, ""), r.get(group_col, "") if group_col else "")
        if not key[0].strip() or not key[1].strip() or key in seen:
            continue
        seen.add(key)
        kept.append(r)
    report["dropped_duplicates_or_empty"] = len(rows) - len(kept)

    if classify:
        targets = defaultdict(set)
        for r in kept:
            targets[r[text_col]].add(r[target_col])
        conflicted = {t for t, s in targets.items() if len(s) > 1}
        report["dropped_conflicting_texts"] = len(conflicted)
        kept = [r for r in kept if r[text_col] not in conflicted]

    groups = defaultdict(list)
    for r in kept:
        groups[r[group_col] if group_col else r[text_col]].append(r)

    def stratum(members):
        if not classify:
            return ""
        return Counter(r[target_col] for r in members).most_common(1)[0][0]

    strata = defaultdict(list)
    for key in sorted(groups):
        strata[stratum(groups[key])].append(key)
    pooled = [k for s, keys in strata.items() if len(keys) < 3 for k in keys]
    for s, keys in list(strata.items()):
        if len(keys) < 3:
            report["warnings"].append("label %r has %d group(s); split unstratified" % (s, len(keys)))
            del strata[s]
    if pooled:
        strata["\0pooled"] = pooled

    rng = random.Random(SEED)
    assigned = {"train": [], "val": [], "test": []}
    for s in sorted(strata):
        keys = list(strata[s])
        rng.shuffle(keys)
        n_test = max(1, round(len(keys) * FRACTIONS[2])) if len(keys) >= 3 else 0
        n_val = max(1, round(len(keys) * FRACTIONS[1])) if len(keys) >= 3 else 0
        assigned["test"] += keys[:n_test]
        assigned["val"] += keys[n_test:n_test + n_val]
        assigned["train"] += keys[n_test + n_val:]

    out = {name: [r for k in keys for r in groups[k]] for name, keys in assigned.items()}
    sets = {name: set(keys) for name, keys in assigned.items()}
    report["overlap"] = {
        "train_test": len(sets["train"] & sets["test"]),
        "train_val": len(sets["train"] & sets["val"]),
        "val_test": len(sets["val"] & sets["test"]),
    }
    report["rows"] = {name: len(rs) for name, rs in out.items()}
    report["groups"] = {name: len(keys) for name, keys in assigned.items()}
    if classify:
        report["label_counts"] = {name: dict(Counter(r[target_col] for r in rs)) for name, rs in out.items()}
    return out, report


def write_split(out, plan, out_dir):
    """test.jsonl/val.jsonl/train.jsonl keep the raw text and target; the
    *_sft.jsonl files are what fine-tuning reads. Returns the test hash."""
    os.makedirs(out_dir, exist_ok=True)
    group_col = plan.get("group_column") or None
    for name, rows in out.items():
        raw = [{"text": r[plan["text_column"]], "target": r[plan["target_column"]],
                "group": r[group_col] if group_col else r[plan["text_column"]]} for r in rows]
        with open(os.path.join(out_dir, name + ".jsonl"), "w", encoding="utf-8") as handle:
            for r in raw:
                handle.write(json.dumps(r, ensure_ascii=False) + "\n")
        if name != "test":
            with open(os.path.join(out_dir, name + "_sft.jsonl"), "w", encoding="utf-8") as handle:
                for r in raw:
                    handle.write(json.dumps({"prompt": prompt_for(plan["instruction"], r["text"]),
                                             "completion": r["target"]}, ensure_ascii=False) + "\n")
    return file_sha256(os.path.join(out_dir, "test.jsonl"))


def file_sha256(path):
    with open(path, "rb") as handle:
        return hashlib.sha256(handle.read()).hexdigest()


# ---- metrics: no sklearn, so they run anywhere ----

def normalize(s):
    return re.sub(r"[^\w]+", " ", s.lower()).strip()


def parse_label(output, labels):
    """The label a generation names, or UNPARSEABLE. Never the majority
    class: guessing for the model would score it on our guess."""
    out = normalize(output)
    by_norm = {normalize(l): l for l in labels}
    if out in by_norm:
        return by_norm[out]
    found = {l for n, l in by_norm.items() if re.search(r"\b%s\b" % re.escape(n), out)}
    return found.pop() if len(found) == 1 else UNPARSEABLE


def macro_f1(gold, pred, labels):
    scores = []
    for label in labels:
        tp = sum(1 for g, p in zip(gold, pred) if g == label and p == label)
        fp = sum(1 for g, p in zip(gold, pred) if g != label and p == label)
        fn = sum(1 for g, p in zip(gold, pred) if g == label and p != label)
        scores.append(0.0 if tp == 0 else 2 * tp / (2 * tp + fp + fn))
    return sum(scores) / len(scores) if scores else 0.0


def accuracy(gold, pred):
    return sum(1 for g, p in zip(gold, pred) if g == p) / len(gold) if gold else 0.0


def token_f1(ref, hyp):
    r, h = normalize(ref).split(), normalize(hyp).split()
    common = sum((Counter(r) & Counter(h)).values())
    if not r or not h or not common:
        return float(r == h)
    p, q = common / len(h), common / len(r)
    return 2 * p * q / (p + q)


def rouge_l(ref, hyp):
    r, h = normalize(ref).split(), normalize(hyp).split()
    if not r or not h:
        return float(r == h)
    prev = [0] * (len(h) + 1)
    for a in r:
        cur = [0]
        for j, b in enumerate(h):
            cur.append(prev[j] + 1 if a == b else max(prev[j + 1], cur[j]))
        prev = cur
    lcs = prev[-1]
    if not lcs:
        return 0.0
    p, q = lcs / len(h), lcs / len(r)
    return 2 * p * q / (p + q)


def score(plan, gold, outputs):
    """The plan's metric over the test rows, plus what a reader needs to
    trust it: row count, unparseable count, and the majority-class floor."""
    if plan["task"] == "classify":
        labels = plan["labels"]
        pred = [parse_label(o, labels) for o in outputs]
        majority = Counter(gold).most_common(1)[0][0] if gold else ""
        return {
            "metric": "macro_f1",
            "value": macro_f1(gold, pred, labels),
            "accuracy": accuracy(gold, pred),
            "unparseable": pred.count(UNPARSEABLE),
            "majority_class_macro_f1": macro_f1(gold, [majority] * len(gold), labels),
            "predictions": pred,
        }
    fn = rouge_l if plan["metric"] == "rouge_l" else token_f1
    values = [fn(g, o) for g, o in zip(gold, outputs)]
    return {"metric": plan["metric"], "value": sum(values) / len(values) if values else 0.0,
            "predictions": outputs}


def main(argv=None):
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("profile")
    p.add_argument("--data", required=True)
    p.add_argument("--out", required=True)
    s = sub.add_parser("split")
    s.add_argument("--data", required=True)
    s.add_argument("--plan", required=True)
    s.add_argument("--out-dir", required=True)
    args = parser.parse_args(argv)
    try:
        rows = load_rows(args.data)
        if not rows:
            raise ValueError("no rows in %s" % args.data)
        if args.cmd == "profile":
            result = profile(rows)
            with open(args.out, "w", encoding="utf-8") as handle:
                json.dump(result, handle, indent=2, ensure_ascii=False)
        else:
            with open(args.plan, encoding="utf-8") as handle:
                plan = json.load(handle)
            out, report = split(rows, plan)
            report["test_sha256"] = write_split(out, plan, args.out_dir)
            with open(os.path.join(args.out_dir, "overlap.json"), "w", encoding="utf-8") as handle:
                json.dump(report, handle, indent=2, ensure_ascii=False)
            result = report
    except (OSError, ValueError, KeyError) as e:
        print(json.dumps({"type": "error", "message": str(e)}))
        return 1
    print(json.dumps({"type": "done", "result": result}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
