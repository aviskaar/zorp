import argparse
import json
import os
from tokenizers import Regex, Tokenizer, decoders, models, normalizers, pre_tokenizers, trainers

# GPT-2's split pattern with combining marks (\p{M}) kept inside words. The
# stock ByteLevel pattern groups letters (\p{L}) only, so in Devanagari and
# every other script that writes vowels as combining marks it cuts each word
# at every vowel sign before BPE sees it, and no merge can ever join them.
# On a Hindi, Hinglish and English corpus at 16K vocab this took Devanagari
# from 1.74 to 3.07 characters per token.
MARK_AWARE_PATTERN = r"""'(?:[sdmt]|ll|ve|re)| ?[\p{L}\p{M}]+| ?\p{N}+| ?[^\s\p{L}\p{M}\p{N}]+|\s+(?!\S)|\s+"""


def pre_tokenizer(keep_combining_marks: bool):
    if not keep_combining_marks:
        return pre_tokenizers.ByteLevel(add_prefix_space=False)
    return pre_tokenizers.Sequence([
        pre_tokenizers.Split(Regex(MARK_AWARE_PATTERN), behavior="isolated"),
        pre_tokenizers.ByteLevel(add_prefix_space=False, use_regex=False),
    ])


def train_bpe(dataset_path: str, output_dir: str, vocab_size: int, special_tokens: list,
              keep_combining_marks: bool = False):
    tokenizer = Tokenizer(models.BPE(unk_token=None))
    tokenizer.normalizer = normalizers.NFKC()
    tokenizer.pre_tokenizer = pre_tokenizer(keep_combining_marks)
    tokenizer.decoder = decoders.ByteLevel()

    trainer = trainers.BpeTrainer(
        vocab_size=vocab_size,
        special_tokens=special_tokens,
        initial_alphabet=pre_tokenizers.ByteLevel.alphabet()
    )

    def text_iterator():
        with open(dataset_path, "r", encoding="utf-8") as f:
            for line in f:
                if not line.strip():
                    continue
                try:
                    row = json.loads(line)
                    if isinstance(row, dict):
                        text = row.get("text") or row.get("content") or row.get("body", "")
                    elif isinstance(row, str):
                        text = row
                    else:
                        text = ""
                    if text:
                        yield text
                except Exception:
                    yield line.strip()

    tokenizer.train_from_iterator(text_iterator(), trainer=trainer)
    os.makedirs(output_dir, exist_ok=True)
    tokenizer.save(os.path.join(output_dir, "tokenizer.json"))
    
    with open(os.path.join(output_dir, "tokenizer_config.json"), "w") as f:
        json.dump({
            "vocab_size": vocab_size,
            "special_tokens": special_tokens,
            "keep_combining_marks": keep_combining_marks
        }, f, indent=2)
    print("TOKENIZER_TRAINED_OK")

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--dataset", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--vocab-size", type=int, default=32768)
    parser.add_argument("--special-tokens", nargs="*", default=["<|endoftext|>", "<|im_start|>", "<|im_end|>", "<|pad|>"])
    parser.add_argument("--keep-combining-marks", action="store_true",
                        help="keep combining marks inside words (needed for Devanagari and other Indic scripts)")
    args = parser.parse_args()
    train_bpe(args.dataset, args.output, args.vocab_size, args.special_tokens, args.keep_combining_marks)
