"""Tests for ollama_weights.py against a fake Ollama store. No Ollama, no MLX."""

import json
import os
import struct
import sys

import numpy as np
import pytest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import ollama_weights as ow  # noqa: E402

ATTN = "model.llm.layers.0.attn.wq_du.weight"
EXPERT = "model.llm.layers.0.mlp.experts.w13_weight"


def safetensor(tensors, pad=0):
    """tensors: {name: (dtype, shape, raw bytes)} as one safetensors file."""
    header, raw, off = {}, b"", 0
    for name, (dtype, shape, data) in tensors.items():
        header[name] = {"dtype": dtype, "shape": shape, "data_offsets": [off, off + len(data)]}
        raw += data
        off += len(data)
    h = json.dumps(header, separators=(",", ":")).encode()
    h += b" " * (pad + (-len(h) % 8))
    return struct.pack("<Q", len(h)) + h + raw


def bf16(a):
    return ow.to_bf16(np.asarray(a, dtype=np.float32))


@pytest.fixture
def store(tmp_path):
    s = ow.Store(tmp_path)
    (tmp_path / "blobs").mkdir()
    w = bf16(np.arange(12).reshape(3, 4) / 7.0)
    layers = []
    for name, dtype, shape, data in [
        (ATTN, "BF16", [3, 4], w.tobytes()),
        (EXPERT, "U32", [2, 2], np.arange(4, dtype=np.uint32).tobytes()),
        ("draft.layers.0.q.weight", "BF16", [1, 1], bf16([[1.0]]).tobytes()),
    ]:
        d, n = s.put(safetensor({name: (dtype, shape, data)}, pad=5))
        layers.append({"mediaType": ow.TENSOR, "digest": d, "size": n, "name": name})
    d, n = s.put(b'{"model_type":"x"}')
    layers.append({"mediaType": "application/vnd.ollama.image.json", "digest": d, "size": n, "name": "config.json"})
    s.write_model({"schemaVersion": 2, "config": {}, "layers": layers}, "base:latest")
    return s


def digests(store, model):
    return {l.get("name"): l["digest"] for l in store.manifest(model)["layers"]}


def test_bf16_round_trip_and_rounding():
    x = np.array([1.0, -2.5, 3.140625, 1e-3], dtype=np.float32)
    back = ow.as_float32({"dtype": "BF16", "shape": [4]}, ow.to_bf16(x).tobytes())
    assert np.allclose(back, x, rtol=1 / 128)
    # 1 + 2^-8 sits exactly halfway between two BF16 values: ties go to even.
    assert ow.to_bf16(np.array([1 + 2**-8], dtype=np.float32))[0] == 0x3F80
    assert ow.to_bf16(np.array([np.nan], dtype=np.float32))[0] == 0x7FC0


def test_zero_adapter_rewrites_nothing(store, tmp_path):
    adapter = tmp_path / "a.safetensors"
    adapter.write_bytes(safetensor({
        "model.layers.0.self_attn.q_proj.lora_a": ("F32", [4, 2], np.zeros((4, 2), np.float32).tobytes()),
        "model.layers.0.self_attn.q_proj.lora_b": ("F32", [2, 3], np.zeros((2, 3), np.float32).tobytes()),
    }))
    changed, _ = ow.merge(store, "base", str(adapter), 2.0, "zero")
    assert changed == 0
    assert digests(store, "zero") == digests(store, "base")


def test_merge_changes_only_the_attention_tensor(store, tmp_path):
    a = np.ones((4, 2), np.float32)
    b = np.full((2, 3), 0.5, np.float32)
    adapter = tmp_path / "a.safetensors"
    adapter.write_bytes(safetensor({
        "model.layers.0.self_attn.q_proj.lora_a": ("F32", [4, 2], a.tobytes()),
        "model.layers.0.self_attn.q_proj.lora_b": ("F32", [2, 3], b.tobytes()),
    }))
    changed, _ = ow.merge(store, "base", str(adapter), 2.0, "tuned")
    assert changed == 1
    base, tuned = digests(store, "base"), digests(store, "tuned")
    assert tuned[ATTN] != base[ATTN]
    assert {k: v for k, v in tuned.items() if k != ATTN} == {k: v for k, v in base.items() if k != ATTN}
    _, meta, raw, _ = ow.read_blob(store.blob(tuned[ATTN]))
    _, bmeta, braw, _ = ow.read_blob(store.blob(base[ATTN]))
    expect = ow.to_bf16(ow.as_float32(bmeta, braw) + 2.0 * (b.T @ a.T))
    assert np.array_equal(np.frombuffer(raw, np.uint16).reshape(3, 4), expect)


def test_import_swaps_changed_bf16_tensors_only(store, tmp_path):
    ckpt = tmp_path / "ckpt"
    ckpt.mkdir()
    new_w = bf16(np.ones((3, 4)))
    expert = np.arange(4, dtype=np.uint32).tobytes()
    (ckpt / "model-00001-of-00001.safetensors").write_bytes(safetensor({
        ATTN: ("BF16", [3, 4], new_w.tobytes()),
        EXPERT: ("U32", [2, 2], expert),
        "model.visual.extra": ("BF16", [1], bf16([0.0]).tobytes()),
    }))
    changed, _, summary = ow.import_checkpoint(store, "base", str(ckpt), "ft")
    assert changed == 1 and summary["same"] == 1 and summary["changed"] == [ATTN]
    assert summary["absent"] == ["model.visual.extra"]
    assert digests(store, "ft")[EXPERT] == digests(store, "base")[EXPERT]


def test_import_refuses_a_changed_quantized_tensor(store, tmp_path):
    ckpt = tmp_path / "ckpt"
    ckpt.mkdir()
    (ckpt / "model.safetensors").write_bytes(safetensor({
        EXPERT: ("U32", [2, 2], np.arange(1, 5, dtype=np.uint32).tobytes()),
    }))
    with pytest.raises(ValueError, match="non-BF16"):
        ow.import_checkpoint(store, "base", str(ckpt), "ft")
    with pytest.raises(FileNotFoundError):
        store.manifest("ft")


def test_import_reads_packed_blobs_and_ignores_dtype_labels(store, tmp_path):
    # Ollama packs a quantized weight with its scale; the checkpoint labels
    # the same bytes differently. Equal bytes are unchanged.
    scale = np.arange(4, dtype=np.uint8).tobytes()
    d, n = store.put(safetensor({
        "q.weight": ("U32", [1, 1], np.array([7], np.uint32).tobytes()),
        "q.weight_scale": ("U8", [4], scale),
    }))
    m = store.manifest("base")
    m["layers"].append({"mediaType": ow.TENSOR, "digest": d, "size": n, "name": "q.weight"})
    store.write_model(m, "packed")
    ckpt = tmp_path / "ckpt"
    ckpt.mkdir()
    (ckpt / "model.safetensors").write_bytes(safetensor({
        "q.weight": ("U8", [4], np.array([7], np.uint32).tobytes()),
        "q.weight_scale": ("F8_E4M3", [4], scale),
    }))
    changed, _, summary = ow.import_checkpoint(store, "packed", str(ckpt), "ft")
    assert changed == 0 and summary["same"] == 2 and not summary["refused"]


def test_link_skips_the_drafter_and_keeps_config_names(store, tmp_path):
    out = tmp_path / "linked"
    assert ow.link(store, "base", out) == 2
    names = sorted(p.name for p in out.iterdir())
    assert names == ["config.json", "t00000.safetensors", "t00001.safetensors"]


def test_inkling2_names():
    assert ow.inkling2_tensor("model.layers.7.self_attn.o_proj") == "model.llm.layers.7.attn.wo_ud.weight"
    with pytest.raises(ValueError):
        ow.inkling2_tensor("model.layers.7.mlp.gate")
