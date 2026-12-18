"""Validate fixtures against manifest.schema.json: every valid/ passes, every invalid/ fails.

Run: uv run --with jsonschema python spec/manifest/v1/check.py
"""
import json, pathlib, sys
from jsonschema import Draft202012Validator

here = pathlib.Path(__file__).parent
schema = json.loads((here / "manifest.schema.json").read_text())
Draft202012Validator.check_schema(schema)
v = Draft202012Validator(schema)
bad = []
for kind, want_ok in (("valid", True), ("invalid", False)):
    files = sorted((here / "fixtures" / kind).glob("*.json"))
    assert files, f"no {kind} fixtures"
    for f in files:
        ok = v.is_valid(json.loads(f.read_text()))
        if ok != want_ok:
            bad.append(f"{kind}/{f.name}: expected {'pass' if want_ok else 'fail'}")
print("\n".join(bad) or "ok")
sys.exit(1 if bad else 0)
