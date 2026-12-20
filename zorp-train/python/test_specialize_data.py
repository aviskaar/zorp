"""Self-check for specialize_data.py. Stdlib only:

    python3 zorp-train/python/test_specialize_data.py
"""

import json
import os
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import specialize_data as sd  # noqa: E402

PLAN = {"task": "classify", "text_column": "text", "target_column": "label",
        "group_column": "patient", "labels": ["yes", "no"], "metric": "macro_f1",
        "instruction": "Answer yes or no."}


def rows():
    out = []
    for p in range(60):
        label = "yes" if p % 4 == 0 else "no"
        for v in range(3):  # three rows per patient: the leak a row split makes
            out.append({"patient": "p%d" % p, "text": "note %d/%d" % (p, v), "label": label})
    out.append(dict(out[0]))  # an exact duplicate
    out.append({"patient": "p999", "text": "note 1/0", "label": "yes"})  # conflicts with p1's "no"
    return out


def test_groups_never_cross_and_labels_are_stratified():
    out, report = sd.split(rows(), PLAN)
    assert report["overlap"] == {"train_test": 0, "train_val": 0, "val_test": 0}, report
    by_split = {name: {r["patient"] for r in rs} for name, rs in out.items()}
    assert not by_split["train"] & by_split["test"]
    assert report["dropped_duplicates_or_empty"] == 1
    assert report["dropped_conflicting_texts"] == 1
    for name in ("val", "test"):
        assert set(report["label_counts"][name]) == {"yes", "no"}, report


def test_split_is_deterministic():
    a, _ = sd.split(rows(), PLAN)
    b, _ = sd.split(rows(), PLAN)
    assert a == b


def test_no_group_column_uses_text_as_key():
    plan = dict(PLAN, group_column=None)
    data = [{"text": "same", "label": "yes"}] + [{"text": "t%d" % i, "label": "yes" if i % 2 else "no"} for i in range(40)]
    data.append({"text": "same", "label": "yes", "extra": "x"})  # same text, another row
    out, report = sd.split(data, plan)
    homes = [name for name, rs in out.items() if any(r["text"] == "same" for r in rs)]
    assert len(homes) == 1, homes


def test_rare_label_is_pooled_with_a_warning():
    data = [{"patient": "p%d" % i, "text": "t%d" % i, "label": "no"} for i in range(30)]
    data.append({"patient": "rare", "text": "r", "label": "yes"})
    _, report = sd.split(data, PLAN)
    assert any("'yes'" in w for w in report["warnings"]), report


def test_profile_finds_group_key_and_label():
    eda = sd.profile(rows())
    assert "patient" in eda["candidate_group_keys"], eda["candidate_group_keys"]
    assert "label" in eda["candidate_labels"]
    assert eda["duplicate_rows"] == 1


def test_metrics():
    assert sd.parse_label("Yes.", ["yes", "no"]) == "yes"
    assert sd.parse_label("The answer is no", ["yes", "no"]) == "no"
    assert sd.parse_label("yes and no", ["yes", "no"]) == sd.UNPARSEABLE
    assert sd.parse_label("maybe", ["yes", "no"]) == sd.UNPARSEABLE
    gold, pred = ["yes", "no", "no", "no"], ["yes", "no", "no", "yes"]
    f1_yes, f1_no = 2 / 3, 0.8
    assert abs(sd.macro_f1(gold, pred, ["yes", "no"]) - (f1_yes + f1_no) / 2) < 1e-9
    s = sd.score(PLAN, gold, ["yes", "no", "no", "nonsense"])
    assert s["unparseable"] == 1 and s["majority_class_macro_f1"] < s["value"]
    assert sd.rouge_l("a b c d", "a c d") == 2 * (1 * 0.75) / 1.75
    assert sd.token_f1("the cat", "the cat") == 1.0


def test_cli_split_writes_files_and_hash():
    with tempfile.TemporaryDirectory() as tmp:
        data = os.path.join(tmp, "rows.jsonl")
        with open(data, "w") as handle:
            for r in rows():
                handle.write(json.dumps(r) + "\n")
        plan = os.path.join(tmp, "plan.json")
        with open(plan, "w") as handle:
            json.dump(PLAN, handle)
        out_dir = os.path.join(tmp, "split")
        script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "specialize_data.py")
        done = subprocess.run([sys.executable, script, "split", "--data", data, "--plan", plan,
                               "--out-dir", out_dir], capture_output=True, text=True, check=True)
        assert json.loads(done.stdout)["type"] == "done"
        for name in ("train.jsonl", "val.jsonl", "test.jsonl", "train_sft.jsonl", "val_sft.jsonl", "overlap.json"):
            assert os.path.exists(os.path.join(out_dir, name)), name
        report = json.load(open(os.path.join(out_dir, "overlap.json")))
        assert report["test_sha256"] == sd.file_sha256(os.path.join(out_dir, "test.jsonl"))
        first = json.loads(open(os.path.join(out_dir, "train_sft.jsonl")).readline())
        assert first["prompt"].startswith("Answer yes or no.\n\n") and first["completion"] in ("yes", "no")


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
            print("ok", name)
