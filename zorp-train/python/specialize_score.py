"""Score a model on a Specialize session's test split.

    python specialize_score.py --model BASE [--adapter-path DIR] \
        --plan plan.json --test test.jsonl --out score.json

The base model alone is the baseline; the same base with the adapter is the
tuned model. Both read the same test.jsonl through the same prompt
(specialize_data.prompt_for), rendered with thinking off as fine-tuning
renders it, and decode greedily, so the two numbers differ only by the
adapter. The file's hash goes into the result and the gate refuses a final
score on a different test set than the baseline's.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import specialize_data as sd  # noqa: E402


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", required=True)
    parser.add_argument("--adapter-path")
    parser.add_argument("--plan", required=True)
    parser.add_argument("--test", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args(argv)

    with open(args.plan, encoding="utf-8") as handle:
        plan = json.load(handle)
    rows = [json.loads(l) for l in open(args.test, encoding="utf-8") if l.strip()]
    if not rows:
        print(json.dumps({"type": "error", "message": "the test split is empty"}))
        return 1
    try:
        from mlx_lm import generate, load
        from mlx_lm.sample_utils import make_sampler
    except ImportError as e:
        print(json.dumps({"type": "error", "message": "mlx-lm is not installed: %s" % e}))
        return 1

    model, tokenizer = load(args.model, adapter_path=args.adapter_path)
    if plan["task"] == "classify":
        max_tokens = 16
    else:
        longest = max(len(tokenizer.encode(r["target"])) for r in rows)
        max_tokens = min(1024, int(longest * 1.5) + 8)
    sampler = make_sampler(temp=0.0)
    outputs = []
    started = time.time()
    for i, row in enumerate(rows):
        messages = [{"role": "user", "content": sd.prompt_for(plan["instruction"], row["text"])}]
        prompt = tokenizer.apply_chat_template(messages, add_generation_prompt=True,
                                               enable_thinking=False)
        outputs.append(generate(model, tokenizer, prompt, max_tokens=max_tokens, sampler=sampler))
        print(json.dumps({"type": "progress", "done": i + 1, "total": len(rows)}), flush=True)

    result = sd.score(plan, [r["target"] for r in rows], outputs)
    result.update({
        "rows": len(rows),
        "model": args.model,
        "adapter_path": args.adapter_path,
        "test_sha256": sd.file_sha256(args.test),
        "seconds": round(time.time() - started, 1),
    })
    with open(os.path.splitext(args.out)[0] + "_outputs.jsonl", "w", encoding="utf-8") as handle:
        for row, out, pred in zip(rows, outputs, result.pop("predictions")):
            handle.write(json.dumps({"text": row["text"], "target": row["target"],
                                     "output": out, "prediction": pred}, ensure_ascii=False) + "\n")
    # predictions live in the outputs file; the score file stays small
    with open(args.out, "w", encoding="utf-8") as handle:
        json.dump(result, handle, indent=2, ensure_ascii=False)
    print(json.dumps({"type": "done", "result": result}), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
