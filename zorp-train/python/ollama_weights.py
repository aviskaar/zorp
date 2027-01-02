"""Work on the weights of a model Ollama already serves, in place (ADR 0181).

Ollama 0.40 stores a safetensors model as one blob per tensor, each a
single-tensor safetensors file, listed by a manifest. Three commands:

  link    expose a model's blobs as a Hugging Face style folder of symlinks,
          so MLX can load the exact weights Ollama serves without a copy.
  merge   add a LoRA adapter into the model's BF16 tensors and write a new
          Ollama model.
  import  take a fine-tuned checkpoint of the same model (Hugging Face
          safetensors) and write a new Ollama model that swaps in only the
          tensors it changed.

A new model is a new manifest. Every tensor it does not change keeps its
original blob, byte for byte, so quantized experts are never requantized.
Only BF16 tensors of unchanged shape may change; anything else is refused.
Nothing is deleted: new blobs are added next to the old ones.

usage:
  ollama_weights.py link   MODEL OUT_DIR
  ollama_weights.py merge  MODEL ADAPTER.safetensors SCALE NEW_MODEL
  ollama_weights.py import MODEL CHECKPOINT_DIR NEW_MODEL
options: --models DIR (default $OLLAMA_MODELS or ~/.ollama/models)
"""

import hashlib
import json
import os
import struct
import sys
from pathlib import Path

import numpy as np

TENSOR = "application/vnd.ollama.image.tensor"
DTYPES = {"F32": np.float32, "F16": np.float16, "BF16": np.uint16}


# --- safetensors, read and written by hand so no framework is needed -------


def read_header(path):
    with open(path, "rb") as f:
        n = struct.unpack("<Q", f.read(8))[0]
        header = json.loads(f.read(n))
    header.pop("__metadata__", None)
    return header, 8 + n


def read_blob(path):
    """One Ollama tensor blob: (name, meta, raw data bytes, header length)."""
    header, start = read_header(path)
    if len(header) != 1:
        raise ValueError(f"{path}: expected one tensor, found {len(header)}")
    (name, meta), = header.items()
    with open(path, "rb") as f:
        f.seek(start)
        raw = f.read()
    return name, meta, raw, start - 8


def blob_bytes(name, meta, raw, header_len):
    """Rebuild a blob. Same name, meta and data give the same bytes back."""
    h = json.dumps({name: meta}, separators=(",", ":")).encode()
    if header_len >= len(h):
        h += b" " * (header_len - len(h))
    else:
        h += b" " * (-len(h) % 8)
    return struct.pack("<Q", len(h)) + h + raw


def index_safetensors(path):
    """Where each tensor of a safetensors file is: {name: (meta, path, offset, length)}."""
    header, start = read_header(path)
    return {n: (m, path, start + m["data_offsets"][0], m["data_offsets"][1] - m["data_offsets"][0])
            for n, m in header.items()}


def read_raw(entry):
    _, path, offset, length = entry
    with open(path, "rb") as f:
        f.seek(offset)
        return f.read(length)


def read_safetensors(path):
    """All tensors of a (small) safetensors file as {name: (meta, raw bytes)}."""
    return {n: (e[0], read_raw(e)) for n, e in index_safetensors(path).items()}


def as_float32(meta, raw):
    dt = meta["dtype"]
    if dt not in DTYPES:
        raise ValueError(f"unsupported dtype {dt}")
    a = np.frombuffer(raw, dtype=DTYPES[dt]).reshape(meta["shape"])
    if dt == "BF16":
        return (a.astype(np.uint32) << 16).view(np.float32)
    return a.astype(np.float32)


def to_bf16(x):
    """float32 to BF16 bits, rounding to nearest even (NaN kept as NaN)."""
    u = np.ascontiguousarray(x, dtype=np.float32).view(np.uint32)
    rounded = ((u + 0x7FFF + ((u >> 16) & 1)) >> 16).astype(np.uint16)
    nan = np.isnan(x)
    if nan.any():
        rounded[nan] = 0x7FC0
    return rounded


# --- the Ollama store ---------------------------------------------------------


class Store:
    def __init__(self, root):
        self.root = Path(root)

    def blob(self, digest):
        return self.root / "blobs" / digest.replace(":", "-")

    def manifest_path(self, model):
        name, _, tag = model.partition(":")
        tag = tag or "latest"
        ns, _, name = name.rpartition("/")
        ns = ns or "library"
        for p in (
            self.root / "manifests-v2" / "ollama.com" / ns / name / tag,
            self.root / "manifests" / "registry.ollama.ai" / ns / name / tag,
        ):
            if p.exists():
                return p
        raise FileNotFoundError(f"no Ollama model {model!r} under {self.root}")

    def manifest(self, model):
        return json.loads(self.manifest_path(model).read_text())

    def put(self, data):
        digest = "sha256:" + hashlib.sha256(data).hexdigest()
        p = self.blob(digest)
        if not p.exists():
            tmp = p.with_name(p.name + ".partial")
            tmp.write_bytes(data)
            os.replace(tmp, p)
        return digest, len(data)

    def write_model(self, manifest, new_model):
        """Write a manifest blob and point a v2 model name at it."""
        digest, _ = self.put(json.dumps(manifest, separators=(",", ":")).encode())
        name, _, tag = new_model.partition(":")
        ns, _, name = name.rpartition("/")
        out = self.root / "manifests-v2" / "ollama.com" / (ns or "library") / name
        out.mkdir(parents=True, exist_ok=True)
        link = out / (tag or "latest")
        if link.is_symlink() or link.exists():
            link.unlink()
        link.symlink_to(os.path.relpath(self.blob(digest), out))
        return digest


# --- commands -----------------------------------------------------------------


def link(store, model, out, skip_prefixes=("draft",)):
    """Symlink a model's blobs into OUT as HF style files. Returns tensor count.

    Drafter (speculative decoding) tensors are left out: they are not part of
    the model a trainer loads. Config and tokenizer files keep their names.
    """
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    n = 0
    for layer in store.manifest(model)["layers"]:
        name = layer.get("name")
        if layer["mediaType"] == TENSOR:
            if (name or "").startswith(skip_prefixes):
                continue
            name = f"t{n:05d}.safetensors"
            n += 1
        if not name or "/" in name:
            continue
        dst = out / name
        if not (dst.is_symlink() or dst.exists()):
            dst.symlink_to(store.blob(layer["digest"]))
    return n


def replace_tensors(store, model, new_model, new_values):
    """new_values: {tensor name: BF16 bits array}. Returns (changed, manifest digest)."""
    manifest = store.manifest(model)
    by_name = {l.get("name"): l for l in manifest["layers"] if l["mediaType"] == TENSOR}
    missing = sorted(set(new_values) - set(by_name))
    if missing:
        raise KeyError(f"not in {model}: {missing[:5]}")
    changed = 0
    for name, bits in new_values.items():
        layer = by_name[name]
        tname, meta, raw, hlen = read_blob(store.blob(layer["digest"]))
        if meta["dtype"] != "BF16" or list(bits.shape) != list(meta["shape"]):
            raise ValueError(f"{name}: only BF16 tensors of the same shape may change")
        digest, size = store.put(blob_bytes(tname, meta, bits.astype(np.uint16).tobytes(), hlen))
        changed += digest != layer["digest"]
        layer["digest"], layer["size"] = digest, size
    return changed, store.write_model(manifest, new_model)


def inkling2_tensor(adapter_module):
    """mlx-vlm module path of an Inkling 2 attention projection to Ollama's tensor name."""
    rename = {"q_proj": "wq_du", "k_proj": "wk_dv", "v_proj": "wv_dv", "r_proj": "wr_du", "o_proj": "wo_ud"}
    parts = adapter_module.split(".")
    # model.layers.{i}.self_attn.{proj}
    if len(parts) != 5 or parts[:2] != ["model", "layers"] or parts[3] != "self_attn":
        raise ValueError(f"not an Inkling 2 text attention module: {adapter_module}")
    return f"model.llm.layers.{parts[2]}.attn.{rename[parts[4]]}.weight"


def merge(store, model, adapter, scale, new_model, tensor_name=inkling2_tensor):
    """Add a LoRA (lora_a [in, r], lora_b [r, out], as mlx saves them) into BF16 weights.

    The sum is formed in float32 and rounded to BF16 once.
    """
    tensors = read_safetensors(adapter)
    modules = sorted({k.rsplit(".", 1)[0] for k in tensors if k.endswith((".lora_a", ".lora_b"))})
    by_name = {l.get("name"): l for l in store.manifest(model)["layers"]}
    new_values = {}
    for m in modules:
        a = as_float32(*tensors[m + ".lora_a"])
        b = as_float32(*tensors[m + ".lora_b"])
        name = tensor_name(m)
        _, meta, raw, _ = read_blob(store.blob(by_name[name]["digest"]))
        w = as_float32(meta, raw)
        new_values[name] = to_bf16(w + np.float32(scale) * (b.T @ a.T))
    return replace_tensors(store, model, new_model, new_values)


def tensors_by_name(store, manifest):
    """Where every tensor in a model's blobs is, by name (see index_safetensors).

    Most blobs hold one tensor; Ollama packs a quantized weight and its scale
    into one blob. Nothing is read until asked for, so a 20 GB model is
    compared one tensor at a time.
    """
    out = {}
    for layer in manifest["layers"]:
        if layer["mediaType"] == TENSOR:
            out.update(index_safetensors(store.blob(layer["digest"])))
    return out


def import_checkpoint(store, model, checkpoint_dir, new_model):
    """Swap in the tensors a fine-tuned checkpoint changed; refuse if more changed than BF16 weights.

    A tensor whose bytes are equal counts as unchanged even when the two files
    label them differently: a Hugging Face checkpoint stores NVFP4 weights as
    U8 and scales as F8_E4M3 where Ollama says U32 and U8. Returns (changed,
    manifest digest, summary dict).
    """
    ours = tensors_by_name(store, store.manifest(model))
    files = sorted(Path(checkpoint_dir).glob("model*.safetensors"))
    if not files:
        raise FileNotFoundError(f"no model*.safetensors in {checkpoint_dir}")
    same, new_values, refused, absent = 0, {}, [], []
    for f in files:
        for name, entry in index_safetensors(f).items():
            if name not in ours:
                absent.append(name)
                continue
            meta, ometa = entry[0], ours[name][0]
            raw = read_raw(entry)
            if entry[3] == ours[name][3] and read_raw(ours[name]) == raw:
                same += 1
            elif meta["dtype"] == "BF16" and ometa["dtype"] == "BF16" and ometa["shape"] == meta["shape"]:
                new_values[name] = np.frombuffer(raw, dtype=np.uint16).reshape(meta["shape"])
            else:
                refused.append(name)
    summary = {"same": same, "changed": sorted(new_values), "refused": refused, "absent": absent}
    if refused:
        raise ValueError(f"{len(refused)} non-BF16 or reshaped tensors differ, e.g. {refused[:3]}")
    changed, digest = replace_tensors(store, model, new_model, new_values)
    return changed, digest, summary


def main(argv):
    root = os.environ.get("OLLAMA_MODELS") or str(Path.home() / ".ollama" / "models")
    if "--models" in argv:
        i = argv.index("--models")
        root = argv[i + 1]
        argv = argv[:i] + argv[i + 2:]
    store = Store(root)
    cmd, args = argv[0], argv[1:]
    if cmd == "link":
        print(f"{link(store, *args)} tensor files linked into {args[1]}")
    elif cmd == "merge":
        model, adapter, scale, new = args
        changed, digest = merge(store, model, adapter, float(scale), new)
        print(f"{new}: {changed} tensors changed, manifest {digest}")
    elif cmd == "import":
        changed, digest, s = import_checkpoint(store, *args)
        print(json.dumps({"model": args[2], "changed": changed, "manifest": digest,
                          "same": s["same"], "absent": len(s["absent"]),
                          "changed_tensors": s["changed"]}, indent=1))
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
