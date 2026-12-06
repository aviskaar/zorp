"""Self-check for the model in mlx_train.py. Needs MLX, so it runs in the training environment:

    ~/.zorp/training-env/bin/python zorp-train/python/test_mlx_model.py

What it pins:
- RoPE is on for new recipes and off for a recipe that names no position
  encoding, which is every checkpoint saved before RoPE was added here.
- Rotary attention depends only on relative position: shifting every position
  by the same amount changes nothing.
- Explicit positions are honoured, which a packed decision request needs.
- The default mask is causal: a token's output does not depend on later tokens.
- Without positions a bidirectional model cannot tell word order apart, and with
  them it can. That is the bug RoPE fixes.
"""
import importlib.util
import os

import mlx.core as mx

HERE = os.path.dirname(os.path.abspath(__file__))


def load():
    spec = importlib.util.spec_from_file_location("mlx_train", os.path.join(HERE, "mlx_train.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


RECIPE = {"vocab_size": 64, "hidden_size": 32, "intermediate_size": 64, "num_hidden_layers": 2,
          "num_attention_heads": 4, "num_key_value_heads": 2, "rms_norm_eps": 1e-6, "rope_theta": 10000.0,
          "qk_norm": True, "tie_word_embeddings": True}


def model(m, **extra):
    mx.random.seed(0)
    net = m.QwenModel(dict(RECIPE, **extra))
    mx.eval(net.parameters())
    return net


def close(a, b, tol=1e-4):
    return float(mx.max(mx.abs(a - b)).item()) < tol


def test_rope_on_only_when_the_recipe_says_so():
    m = load()
    assert model(m, position_encoding="rope").layers[0].attn.rope_theta == 10000.0
    assert model(m).layers[0].attn.rope_theta is None


def test_rope_is_relative():
    m = load()
    q = mx.random.normal((1, 5, 2, 8))
    k = mx.random.normal((1, 5, 2, 8))
    pos = mx.arange(5)

    def scores(offset):
        rq = m.rope(q, pos + offset, 10000.0).transpose(0, 2, 1, 3)
        rk = m.rope(k, pos + offset, 10000.0).transpose(0, 2, 1, 3)
        return rq @ rk.transpose(0, 1, 3, 2)
    assert close(scores(0), scores(37))


def test_explicit_positions_are_used():
    m = load()
    net = model(m, position_encoding="rope")
    x = mx.array([[3, 7, 9, 11]])
    assert close(net(x), net(x, positions=mx.arange(4)))
    assert not close(net(x), net(x, positions=mx.array([0, 0, 0, 0])))


def test_default_mask_is_causal():
    m = load()
    net = model(m, position_encoding="rope")
    a = net(mx.array([[1, 2, 3, 4, 5]]))
    b = net(mx.array([[1, 2, 3, 60, 61]]))
    assert close(a[:, :3], b[:, :3]), "earlier positions must not see later tokens"


def test_bidirectional_word_order_needs_positions():
    m = load()
    full = mx.zeros((5, 5))
    for extra in ({}, {"position_encoding": "rope"}):
        net = model(m, **extra)
        a = net(mx.array([[1, 2, 3, 4, 5]]), mask=full)[0, 0]
        b = net(mx.array([[1, 5, 4, 3, 2]]), mask=full)[0, 0]
        same = close(a, b)
        assert same == (extra == {}), f"order {'ignored' if same else 'seen'} with {extra or 'no positions'}"


if __name__ == "__main__":
    for name, fn in sorted(globals().items()):
        if name.startswith("test_"):
            fn()
            print("ok", name)
    print("all model checks passed")
