"""Regenerate expected.json: the framed token ids Python produces, plus fp16 ONNX logits.

    uv run --with "tokenizers<1" --with onnxruntime --with numpy python make_expected.py [package_dir]

The ids are the contract the Rust runtime must reproduce exactly. Logits need a built package
(model.onnx next to manifest.json) and are only checked when the Rust test is given that package.
"""
import json, sys
from pathlib import Path
from tokenizers import Tokenizer

here = Path(__file__).parent
tok = Tokenizer.from_file(str(here / "scamlens-tokenizer.json"))
eos = tok.token_to_id("<|endoftext|>")
CTX = 256
edge = [
    "", " ", "a", "hello", "ＦＵＬＬ　ＷＩＤＴＨ ｋｅｙ", "ﬁnal ﬂight №5 ①②", "Pay ₹5,000 now 🙏🔥 http://bit.ly/x?a=1&b=2",
    "line one\nline two\r\n\ttabbed", "नमस्ते दुनिया 123 आपका खाता", "Aapka KYC expire ho gaya hai!!!",
    "é combining accent", "​‍ zero width", "x" * 3000, "word " * 400, "<|endoftext|> inline special",
]
msgs = json.loads((here / "golden_v1.json").read_text())["messages"] + edge
ids = [([eos] + e.ids + [eos])[:CTX] for e in tok.encode_batch(msgs)]
out = {"context": CTX, "texts": msgs, "ids": ids}
if len(sys.argv) > 1:
    import numpy as np, onnxruntime as ort
    s = ort.InferenceSession(str(Path(sys.argv[1]) / "model.onnx"), providers=["CPUExecutionProvider"])
    out["logits"] = [s.run(["logits"], {"input_ids": np.array([i], dtype=np.int64),
                                        "lengths": np.array([len(i)], dtype=np.int64)})[0][0].tolist() for i in ids]
(here / "expected.json").write_text(json.dumps(out, ensure_ascii=False))
print(len(msgs), "texts;", "logits" in out and "with logits" or "ids only")
