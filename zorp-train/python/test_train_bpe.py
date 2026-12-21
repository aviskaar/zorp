"""Self-check for train_bpe.py's handling of combining marks.

Needs `tokenizers`. Trains two tiny tokenizers on the same Hindi text, one
with the stock pre-tokenizer and one with --keep-combining-marks, and checks
that only the second can learn a token that holds a whole word with a vowel
sign in it. The stock pattern splitting at every vowel sign is invisible in a
loss curve; it shows up only as Hindi costing twice the tokens it should.

    python3 zorp-train/python/test_train_bpe.py
"""
import importlib.util
import json
import os
import tempfile
import unicodedata

HERE = os.path.dirname(os.path.abspath(__file__))
HINDI = "आपका खाता आज बंद हो जाएगा। कृपया अपना खाता देखें। आपका दिन शुभ हो।"


def load():
    spec = importlib.util.spec_from_file_location("train_bpe", os.path.join(HERE, "train_bpe.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def train(module, keep_marks):
    from tokenizers import Tokenizer

    tmp = tempfile.mkdtemp()
    data = os.path.join(tmp, "data.jsonl")
    with open(data, "w", encoding="utf-8") as f:
        for _ in range(50):
            f.write(json.dumps({"text": HINDI}, ensure_ascii=False) + "\n")
    out = os.path.join(tmp, "tok")
    module.train_bpe(data, out, 400, ["<|endoftext|>"], keep_marks)
    return Tokenizer.from_file(os.path.join(out, "tokenizer.json")), out


def pieces(tok, text):
    return [tok.decode([i]) for i in tok.encode(text).ids]


def starts_with_mark(piece):
    piece = piece.lstrip()
    return bool(piece) and unicodedata.category(piece[0]).startswith("M")


def main():
    module = load()
    stock, _ = train(module, keep_marks=False)
    marks, out = train(module, keep_marks=True)

    word = "खाता"  # kha + aa vowel sign + ta + aa vowel sign
    assert any(starts_with_mark(p) for p in pieces(stock, word)), \
        "the stock pre-tokenizer is expected to split this word at its vowel sign"
    assert not any(starts_with_mark(p) for p in pieces(marks, HINDI)), \
        "with --keep-combining-marks no piece may begin with a combining mark"
    assert len(marks.encode(HINDI).ids) < len(stock.encode(HINDI).ids), \
        "keeping marks in words should need fewer tokens for the same Hindi"
    assert marks.decode(marks.encode(HINDI).ids) == HINDI, "round trip must be lossless"
    with open(os.path.join(out, "tokenizer_config.json")) as f:
        assert json.load(f)["keep_combining_marks"] is True
    print("ok")


if __name__ == "__main__":
    main()
