"""Make mlx-vlm's Inkling 2 model trainable (ADR 0181). Import before building the model.

mlx-vlm (checked on 0.8.6) builds Inkling 2's banded relative-position
attention mask with a Metal kernel that has no gradient, so a backward pass
fails with "[Primitive::vjp] Not implemented for CustomKernel". The same
function has a plain MLX branch for machines without Metal. This module
routes every call to that branch. Inference is a little slower with it, so
import it only in a training process.

`check()` compares the two on random inputs: run it after an mlx-vlm upgrade.

Memory is the other limit, and this does not solve it: layers 6 to 17 run
three times per token, so a backward pass holds 48 layer visits of
activations, about 0.6 GB per 1,000 tokens each. One 1,000 token step
peaked at 63.5 GB on a 64 GB M4 Pro.
"""

import mlx.core as mx
import mlx_vlm.models.inkling2.language as inkling2_language

_kernel_mask = inkling2_language.banded_additive_mask


def banded_additive_mask(rel, proj, q_offset, S, sliding, rel_extent, left_padding=None, shape_ref=None):
    """mlx_vlm.models.inkling.language.banded_additive_mask, always on its MLX branch."""
    B, LQ, H, _ = rel.shape
    dtype = rel.dtype
    q_offset, S, sliding, rel_extent = int(q_offset), int(S), int(sliding), int(rel_extent)
    rl = (rel @ proj).transpose(0, 2, 1, 3)
    dist = (mx.arange(LQ) + q_offset)[:, None] - mx.arange(S)[None, :]
    gidx = mx.broadcast_to(mx.clip(dist, 0, rel_extent - 1)[None, None], (B, H, LQ, S))
    pb = mx.take_along_axis(rl, gidx, axis=-1)
    pb = mx.where((dist >= rel_extent)[None, None], mx.array(0.0, dtype), pb)
    masked = dist < 0
    if sliding > 0:
        masked = masked | (dist >= sliding)
    mask = mx.where(masked[None, None], mx.array(-1e30, dtype), pb)
    if left_padding is not None:
        valid = mx.arange(S)[None, :] >= left_padding[:, None]
        mask = mx.where(valid[:, None, None, :], mask, mx.array(-1e30, dtype))
    return mask.astype(dtype)


def check():
    """The MLX branch must give what the kernel gives, with and without a sliding window."""
    rel = mx.random.normal((1, 40, 4, 16)).astype(mx.bfloat16)
    proj = mx.random.normal((16, 64)).astype(mx.bfloat16)
    shape_ref = mx.zeros((1, 4, 40, 40))
    for sliding in (0, 24):
        a = _kernel_mask(rel, proj, 0, 40, sliding, 64, shape_ref=shape_ref)
        b = banded_additive_mask(rel, proj, 0, 40, sliding, 64)
        if not mx.allclose(a.astype(mx.float32), b.astype(mx.float32), atol=0.05).item():
            raise AssertionError(f"mask differs from the kernel with sliding={sliding}")


inkling2_language.banded_additive_mask = banded_additive_mask

if __name__ == "__main__":
    check()
    print("mask branch matches the kernel")
