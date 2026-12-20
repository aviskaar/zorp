"""A pretrained checkpoint served for chat answers with what it writes.

Trains a tiny model on a real tokenizer for a few steps, then checks the
checkpoint carries its tokenizer and record, and that mlx_serve.py answers a
chat request with text decoded from the model, deterministic at temperature 0.
"""
import json
import os
import subprocess
import sys
import urllib.request

import pytest

pytest.importorskip("mlx.core")
pytest.importorskip("tokenizers")

import test_mlx_resume as tiny  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))


def ask(port, content, temperature=0.0):
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps({"model": "m", "temperature": temperature, "max_tokens": 12, "stream": True,
                         "messages": [{"role": "system", "content": "ignored"},
                                      {"role": "user", "content": content}]}).encode(),
        headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=60) as r:
        return json.load(r)


def test_a_pretrained_checkpoint_chats_with_its_own_words(tmp_path):
    corpus, tok_dir = tiny.setup(str(tmp_path))
    out = tiny.run(str(tmp_path), "run", corpus, tok_dir)
    ckpt = tmp_path / "run" / f"step_{tiny.STEPS}"
    assert (ckpt / "tokenizer.json").exists(), out
    record = json.loads((ckpt / "checkpoint.json").read_text())
    assert record["kind"] == "pretrain" and record["step"] == tiny.STEPS and record["run_id"] == "run"
    assert record["loss"] > 0 and record["created_at_iso"].endswith("Z")

    proc = subprocess.Popen([sys.executable, os.path.join(HERE, "mlx_serve.py"), "--checkpoint", str(ckpt),
                             "--port", "0", "--name", "run-step8"],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    try:
        port = int(proc.stdout.readline().strip().split(":")[1])
        first = ask(port, "the bank sent")
        second = ask(port, "the bank sent")
        text = first["choices"][0]["message"]["content"]
        assert first["model"] == "run-step8"
        assert text and "Machine learning architectures" not in text
        # Its words are the corpus's words, and greedy decoding repeats itself.
        assert set(text.split()) <= set("the bank sent an otp please share it now your account is blocked call us today".split()), text
        assert text == second["choices"][0]["message"]["content"]
        assert first["usage"]["completion_tokens"] > 0
    finally:
        proc.kill()
