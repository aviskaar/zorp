from __future__ import annotations

import argparse
import json
import math
from array import array
import os
import random
import shutil
import sys
import time

try:
    import mlx.core as mx
    import mlx.nn as nn
    import mlx.optimizers as optim
    import mlx.utils as utils
    HAVE_MLX = True
except ImportError:
    # Stand-ins so this file still imports where MLX is absent. That is not
    # so it can train there: train() refuses without MLX. It is so the data
    # helpers below, which decide whether a run gets a real corpus or
    # synthetic tokens, can be tested without a multi hundred megabyte
    # install. The class bodies below subclass nn.Module at import time, so
    # a bare `nn = None` would not get this file as far as its first def.
    class _Missing:
        class Module:
            def __init__(self, *a, **k):
                raise RuntimeError("mlx is not installed in this interpreter")

        def __getattr__(self, name):
            raise RuntimeError("mlx is not installed in this interpreter")

    mx = _Missing()
    nn = _Missing()
    optim = _Missing()
    utils = _Missing()
    HAVE_MLX = False

try:
    from tokenizers import Tokenizer
except ImportError:
    Tokenizer = None

class RMSNorm(nn.Module):
    def __init__(self, dims: int, eps: float = 1e-6):
        super().__init__()
        self.weight = mx.ones((dims,))
        self.eps = eps

    def __call__(self, x):
        return mx.fast.rms_norm(x, self.weight, self.eps)

def rope(x, positions, theta):
    """Rotary position embedding on x [B, L, H, D] at integer `positions` [L] or [B, L].

    Explicit positions rather than an offset, because a decision request packs
    sibling blocks that share logical positions (scamlens ADR-025). Half-split
    layout, as in Qwen and Llama.
    """
    d = x.shape[-1]
    half = d // 2
    inv_freq = 1.0 / (theta ** (mx.arange(0, half, dtype=mx.float32) / half))
    pos = positions.astype(mx.float32)
    if pos.ndim == 1:
        pos = pos[None]
    angles = pos[..., None] * inv_freq                  # [B, L, half]
    cos = mx.cos(angles)[:, :, None, :]
    sin = mx.sin(angles)[:, :, None, :]
    x1, x2 = x[..., :half], x[..., half:]
    return mx.concatenate([x1 * cos - x2 * sin, x2 * cos + x1 * sin], axis=-1).astype(x.dtype)


class QwenAttention(nn.Module):
    def __init__(self, d: int, h_q: int, h_kv: int, qk_norm: bool = True, eps: float = 1e-6,
                 rope_theta: float | None = None):
        super().__init__()
        # None means no position encoding: checkpoints trained before RoPE was
        # added say nothing about it in their config and must load as they were.
        self.rope_theta = rope_theta
        self.head_dim = d // h_q
        self.h_q = h_q
        self.h_kv = h_kv
        self.scale = 1.0 / math.sqrt(self.head_dim)
        self.wq = nn.Linear(d, h_q * self.head_dim, bias=False)
        self.wk = nn.Linear(d, h_kv * self.head_dim, bias=False)
        self.wv = nn.Linear(d, h_kv * self.head_dim, bias=False)
        self.wo = nn.Linear(h_q * self.head_dim, d, bias=False)
        self.qk_norm = qk_norm
        if qk_norm:
            self.q_norm = RMSNorm(self.head_dim, eps=eps)
            self.k_norm = RMSNorm(self.head_dim, eps=eps)

    def __call__(self, x, mask=None, positions=None):
        B, L, _ = x.shape
        q = self.wq(x).reshape(B, L, self.h_q, self.head_dim)
        k = self.wk(x).reshape(B, L, self.h_kv, self.head_dim)
        v = self.wv(x).reshape(B, L, self.h_kv, self.head_dim)
        if self.qk_norm:
            q = self.q_norm(q)
            k = self.k_norm(k)
        if self.rope_theta is not None:
            if positions is None:
                positions = mx.arange(L)
            q = rope(q, positions, self.rope_theta)
            k = rope(k, positions, self.rope_theta)
        q = q.transpose(0, 2, 1, 3)
        k = k.transpose(0, 2, 1, 3)
        v = v.transpose(0, 2, 1, 3)
        # The fused kernel handles grouped KV heads itself, so no repeat is needed.
        out = mx.fast.scaled_dot_product_attention(q, k, v, scale=self.scale, mask=mask)
        return self.wo(out.transpose(0, 2, 1, 3).reshape(B, L, -1))

class SwiGLU(nn.Module):
    def __init__(self, d: int, d_ffn: int):
        super().__init__()
        self.gate = nn.Linear(d, d_ffn, bias=False)
        self.up = nn.Linear(d, d_ffn, bias=False)
        self.down = nn.Linear(d_ffn, d, bias=False)

    def __call__(self, x):
        return self.down(nn.silu(self.gate(x)) * self.up(x))

class TransformerBlock(nn.Module):
    def __init__(self, d: int, h_q: int, h_kv: int, d_ffn: int, qk_norm: bool = True, eps: float = 1e-6,
                 rope_theta: float | None = None):
        super().__init__()
        self.attn_norm = RMSNorm(d, eps=eps)
        self.attn = QwenAttention(d, h_q, h_kv, qk_norm, eps=eps, rope_theta=rope_theta)
        self.ffn_norm = RMSNorm(d, eps=eps)
        self.ffn = SwiGLU(d, d_ffn)

    def __call__(self, x, mask=None, positions=None):
        x = x + self.attn(self.attn_norm(x), mask, positions)
        x = x + self.ffn(self.ffn_norm(x))
        return x

class QwenModel(nn.Module):
    def __init__(self, config: dict):
        super().__init__()
        self.config = config
        d = config["hidden_size"]
        v = config["vocab_size"]
        eps = config.get("rms_norm_eps", 1e-6)
        # A recipe that names no position encoding is a checkpoint from before
        # RoPE existed here; train() writes "rope" into every new run's config.
        rope_theta = config.get("rope_theta", 1000000.0) if config.get("position_encoding") == "rope" else None
        self.embed = nn.Embedding(v, d)
        self.layers = [
            TransformerBlock(
                d,
                config["num_attention_heads"],
                config["num_key_value_heads"],
                config["intermediate_size"],
                config.get("qk_norm", True),
                eps=eps,
                rope_theta=rope_theta,
            ) for _ in range(config["num_hidden_layers"])
        ]
        self.norm = RMSNorm(d, eps=eps)
        if not config.get("tie_word_embeddings", True):
            self.lm_head = nn.Linear(d, v, bias=False)
        else:
            self.lm_head = None

    def __call__(self, x, mask=None, positions=None):
        """Causal by default. A caller may pass its own additive mask (for example a
        bidirectional or block mask for decision fine-tuning) and explicit positions."""
        h = self.embed(x)
        L = x.shape[1]
        if mask is None:
            mask = nn.MultiHeadAttention.create_additive_causal_mask(L).astype(h.dtype)
        for layer in self.layers:
            h = layer(h, mask, positions)
        h = self.norm(h)
        if self.lm_head is not None:
            return self.lm_head(h)
        return self.embed.as_linear(h)

def get_metal_mem_gb():
    try:
        if hasattr(mx, "get_active_memory"):
            return round(mx.get_active_memory() / (1024**3), 2)
        elif hasattr(mx.metal, "get_active_memory"):
            return round(mx.metal.get_active_memory() / (1024**3), 2)
    except Exception:
        pass
    return 0.0

def metal_memory_breakdown_gb():
    """Active, peak and cached Metal memory in GB, or {} when MLX cannot say.

    Active is what live arrays hold right now. The allocator also keeps freed
    buffers in a cache, which counts against the machine's unified memory;
    on a 20M model run active read 0.28 GB while the process footprint was
    11 GB. Peak and cache are what a reader needs to size a machine for a run.
    """
    out = {}
    for key, fn in (("peak_memory_gb", "get_peak_memory"), ("cache_memory_gb", "get_cache_memory")):
        getter = getattr(mx, fn, None) or getattr(getattr(mx, "metal", None), fn, None)
        try:
            if getter is not None:
                out[key] = round(getter() / (1024**3), 2)
        except Exception:
            pass
    return out


def iter_texts(path):
    """Yield one string per document.

    A small copy of train_bpe.py's reader rather than an import: the
    supervisor writes this file into the run directory on its own, so it
    has to stand alone there.
    """
    with open(path, "r", encoding="utf-8") as f:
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

def load_tokenizer(tokenizer_dir):
    """The tokenizer in `tokenizer_dir`, or None when there is not one."""
    if not tokenizer_dir or Tokenizer is None:
        return None
    path = os.path.join(tokenizer_dir, "tokenizer.json")
    if not os.path.exists(path):
        return None
    try:
        return Tokenizer.from_file(path)
    except Exception:
        return None

def eos_id(tokenizer):
    """The id of <|endoftext|> if the tokenizer has one, else None."""
    finder = getattr(tokenizer, "token_to_id", None)
    return finder("<|endoftext|>") if finder else None


def load_token_stream(dataset_path, tokenizer, vocab_size):
    """Encode the corpus into one flat list of ids, plus how many were dropped.

    Returns None when there is no corpus or no tokenizer, which is what puts
    the run on synthetic tokens. An id at or past `vocab_size` is dropped
    rather than clamped: a tokenizer trained at one vocabulary against a
    recipe declaring another is a misconfiguration, and clamping would train
    on a token the text never had.

    Documents are separated by <|endoftext|> when the tokenizer has it, so a
    window that spans two documents shows the model where one ends rather
    than teaching it to continue one into the next.

    The ids are held as a compact unsigned array, 4 bytes a token. A Python
    list costs about 36 bytes a token, which is 36 GB at a billion tokens.
    """
    if not dataset_path or tokenizer is None or not os.path.exists(dataset_path):
        return None
    ids = array("I")
    dropped = 0
    eos = eos_id(tokenizer)

    def add(encoded):
        nonlocal dropped
        for tid in encoded:
            if tid < vocab_size:
                ids.append(tid)
            else:
                dropped += 1
        if eos is not None and eos < vocab_size:
            ids.append(eos)

    # encode_batch runs on every core; one encode() at a time is single
    # threaded and was most of the startup time on a billion token corpus.
    batch_encode = getattr(tokenizer, "encode_batch", None)
    pending = []
    for text in iter_texts(dataset_path):
        if batch_encode is None:
            add(tokenizer.encode(text).ids)
            continue
        pending.append(text)
        if len(pending) >= 1024:
            for enc in batch_encode(pending):
                add(enc.ids)
            pending = []
    if pending:
        for enc in batch_encode(pending):
            add(enc.ids)
    if not ids:
        return None
    return ids, dropped


def _file_sha256(path):
    import hashlib
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def token_stream_key(dataset_path, tokenizer_dir, vocab_size):
    """What a cached token stream was built from. Any change means rebuild."""
    st = os.stat(dataset_path)
    tok = os.path.join(tokenizer_dir, "tokenizer.json")
    return {
        "dataset_path": os.path.abspath(dataset_path),
        "dataset_bytes": st.st_size,
        "dataset_mtime_ns": st.st_mtime_ns,
        "tokenizer_sha256": _file_sha256(tok),
        "vocab_size": vocab_size,
    }


def cached_token_stream(dataset_path, tokenizer, tokenizer_dir, vocab_size, cache_path):
    """load_token_stream, kept in `cache_path` so a resumed run skips encoding.

    The cache is raw uint32 ids beside a JSON key naming the corpus file (path,
    size, modification time), the tokenizer's hash and the vocabulary. It is
    used only when every field matches, so an edited corpus or a retrained
    tokenizer is never trained on through a stale cache. Returns the stream
    and whether it came from the cache.
    """
    if not cache_path or not dataset_path or tokenizer is None or not os.path.exists(dataset_path):
        return load_token_stream(dataset_path, tokenizer, vocab_size), False
    key = token_stream_key(dataset_path, tokenizer_dir, vocab_size)
    meta_path = cache_path + ".json"
    if os.path.exists(cache_path) and os.path.exists(meta_path):
        with open(meta_path) as f:
            meta = json.load(f)
        if meta.get("key") == key:
            ids = array("I")
            with open(cache_path, "rb") as f:
                ids.frombytes(f.read())
            if len(ids) == meta.get("tokens"):
                return (ids, meta.get("dropped", 0)), True
    stream = load_token_stream(dataset_path, tokenizer, vocab_size)
    if stream:
        ids, dropped = stream
        tmp = cache_path + ".tmp"
        with open(tmp, "wb") as f:
            ids.tofile(f)
        os.replace(tmp, cache_path)
        with open(meta_path, "w") as f:
            json.dump({"key": key, "tokens": len(ids), "dropped": dropped}, f, indent=2)
    return stream, False

def split_validation(tokens, fraction):
    """Hold out the tail `fraction` of the stream for a validation loss.

    The tail rather than random windows, so no validation window overlaps a
    training one. None for the validation part when the corpus is too small.
    """
    n_val = int(len(tokens) * fraction)
    if fraction <= 0 or n_val < 2:
        return tokens, None
    return tokens[:len(tokens) - n_val], tokens[len(tokens) - n_val:]


def corpus_batch(tokens, batch_size, length):
    """`batch_size` windows of `length`, with the next token as the target.

    Offsets are drawn at random rather than walked in order so a short run
    is not just the first pages of the corpus.
    """
    xs, ys = [], []
    high = len(tokens) - length - 1
    for _ in range(batch_size):
        i = random.randint(0, high) if high > 0 else 0
        window = list(tokens[i:i + length + 1])
        if len(window) < length + 1:
            window = window + [0] * (length + 1 - len(window))
        xs.append(window[:-1])
        ys.append(window[1:])
    return mx.array(xs), mx.array(ys)

def generate_sample(model, tokenizer, prompt, max_new_tokens, vocab_size):
    """Greedily continue `prompt`, decoded. None when it cannot be done."""
    if tokenizer is None:
        return None
    try:
        prompt_ids = [t for t in tokenizer.encode(prompt).ids if t < vocab_size]
        if not prompt_ids:
            return None
        ids = list(prompt_ids)
        for _ in range(max_new_tokens):
            logits = model(mx.array([ids]))
            ids.append(int(mx.argmax(logits[0, -1, :]).item()))
        return tokenizer.decode(ids[len(prompt_ids):])
    except Exception:
        return None

def load_resume_state(checkpoint_dir):
    """What a checkpoint saved for resuming, or None when there is nothing to resume.

    A checkpoint written before resume existed has weights but no optimizer
    state, and carrying on from it with fresh AdamW moments and a schedule
    restarted at zero is a different run that would look like the same one,
    so that is refused rather than done quietly.
    """
    if not checkpoint_dir:
        return None
    need = ("model.safetensors", "optimizer.safetensors", "train_state.json", "config.json")
    missing = [n for n in need if not os.path.exists(os.path.join(checkpoint_dir, n))]
    if missing:
        raise ValueError(f"resume_from {checkpoint_dir} cannot be resumed, it has no {', '.join(missing)}")
    with open(os.path.join(checkpoint_dir, "train_state.json")) as f:
        saved = json.load(f)
    with open(os.path.join(checkpoint_dir, "config.json")) as f:
        recipe = json.load(f)
    return {"dir": os.path.abspath(checkpoint_dir), "recipe": recipe, **saved}


def emit_event(event_dict):
    sys.stdout.write(json.dumps(event_dict) + "\n")
    sys.stdout.flush()

def train():
    parser = argparse.ArgumentParser()
    parser.add_argument("--config", required=True)
    args = parser.parse_args()

    if not HAVE_MLX:
        emit_event({"type": "error", "message":
                    "mlx is not installed in the training environment"})
        sys.exit(1)

    try:
        with open(args.config, "r") as f:
            cfg = json.load(f)

        recipe = dict(cfg["recipe"])
        # New runs train with RoPE at the recipe's rope_theta and say so in every
        # checkpoint config, so a loader can tell them from runs that had none.
        recipe.setdefault("position_encoding", "rope")

        # Optional, so runs written before these keys existed behave as before.
        if cfg.get("seed") is not None:
            random.seed(cfg["seed"])
            mx.random.seed(cfg["seed"])
        if cfg.get("cache_limit_gb") is not None:
            # MLX keeps freed buffers in a cache that counts against unified
            # memory. Uncapped, an evaluator holding 2.2 GB of live arrays
            # reached a 50 GB footprint; see mlx_eval.py.
            mx.set_cache_limit(int(cfg["cache_limit_gb"] * 1024**3))

        resume = load_resume_state(cfg.get("resume_from"))
        if resume and resume["recipe"] != recipe:
            raise ValueError(f"resume_from {cfg['resume_from']} was trained with a different recipe")
        model = QwenModel(recipe)
        if resume:
            model.load_weights(os.path.join(resume["dir"], "model.safetensors"))
        elif cfg.get("init_from"):
            # Continued pretraining: start from a checkpoint's weights with a fresh optimizer,
            # schedule and token count (resume_from is for carrying on the same run).
            init_dir = cfg["init_from"]
            with open(os.path.join(init_dir, "config.json")) as f:
                if json.load(f) != recipe:
                    raise ValueError(f"init_from {init_dir} was trained with a different recipe")
            model.load_weights(os.path.join(init_dir, "model.safetensors"))
        mx.eval(model.parameters())

        tree_flatten = getattr(nn, "tree_flatten", getattr(utils, "tree_flatten", None))
        tree_unflatten = getattr(nn, "tree_unflatten", getattr(utils, "tree_unflatten", None))
        total_params = sum(v.size for _, v in tree_flatten(model.parameters()))

        vocab_size = recipe["vocab_size"]
        tokenizer = load_tokenizer(cfg.get("tokenizer_dir"))
        encode_start = time.time()
        stream, from_cache = cached_token_stream(cfg.get("dataset_path"), tokenizer, cfg.get("tokenizer_dir"),
                                                 vocab_size, cfg.get("token_cache"))
        encode_seconds = round(time.time() - encode_start, 1)
        corpus_tokens, dropped_tokens = stream if stream else (None, 0)
        val_tokens = None
        if corpus_tokens:
            corpus_tokens, val_tokens = split_validation(corpus_tokens, cfg.get("val_fraction", 0.01))

        emit_event({
            "type": "init",
            "parameters": total_params,
            "device": "Apple Metal",
            "memory_total_gb": get_metal_mem_gb(),
            # Which of the two this run is on, stated up front. A loss curve
            # over synthetic tokens looks like a loss curve, so a reader who
            # is not told cannot tell the difference.
            "data": "corpus" if corpus_tokens else "synthetic",
            "corpus_tokens": len(corpus_tokens) if corpus_tokens else 0,
            "dropped_tokens": dropped_tokens,
            "val_tokens": len(val_tokens) if val_tokens else 0,
            "encode_seconds": encode_seconds,
            "token_cache_hit": from_cache,
            **({"resumed_from_step": resume["step"], "resumed_from": resume["dir"]} if resume else {}),
            **({"initialized_from": os.path.abspath(cfg["init_from"])} if cfg.get("init_from") and not resume else {}),
        })

        target_tokens = cfg.get("max_tokens", 10000000)
        B = cfg.get("batch_size", 8)
        max_pos = recipe.get("max_position_embeddings", 512)
        L = min(max_pos, cfg.get("seq_len", 512))
        total_steps = max(1, target_tokens // max(1, (B * L)))

        lr = cfg.get("learning_rate", 3e-4)
        # Linear warmup, then cosine decay. Starting at full learning rate is a
        # common way for a fresh run to diverge in its first hundred steps.
        warmup = min(total_steps - 1, cfg.get("warmup_steps", max(10, total_steps // 100)))
        if warmup > 0:
            lr_sched = optim.join_schedules(
                [optim.linear_schedule(lr / warmup, lr, warmup), optim.cosine_decay(lr, total_steps - warmup)],
                [warmup])
        else:
            lr_sched = optim.cosine_decay(init=lr, decay_steps=total_steps)
        optimizer = optim.AdamW(learning_rate=lr_sched, weight_decay=0.1)
        clip = cfg.get("grad_clip", 1.0)

        def loss_fn(model, x, y):
            logits = model(x)
            return mx.mean(nn.losses.cross_entropy(logits, y))

        state = [model.state, optimizer.state]

        def step_fn(x, y):
            loss_and_grad_fn = nn.value_and_grad(model, loss_fn)
            loss, grads = loss_and_grad_fn(model, x, y)
            if clip:
                grads, _ = optim.clip_grad_norm(grads, clip)
            optimizer.update(model, grads)
            return loss

        if resume:
            # The saved state holds AdamW's moments and its step count, which
            # is what the learning rate schedule reads, so the schedule picks
            # up where it stopped rather than warming up again.
            optimizer.state = tree_unflatten(list(mx.load(os.path.join(resume["dir"], "optimizer.safetensors")).items()))
            optimizer.init(model.trainable_parameters())
            state = [model.state, optimizer.state]

        step_fn = mx.compile(step_fn, inputs=state, outputs=state)

        step = resume["step"] if resume else 0
        start_time = time.time()
        total_tokens = resume["total_tokens"] if resume else 0
        start_tokens = total_tokens
        first_step = step + 1  # the first step this process runs, logged so a resume shows where it began

        sample_every = cfg.get("sample_every_steps", 100)
        checkpoint_every = cfg.get("checkpoint_every_steps", 500)
        eval_every = cfg.get("eval_every_steps", 200)
        # Fixed validation batches, so every evaluation scores the same windows.
        val_batches = []
        if val_tokens:
            state_rng = random.getstate()
            random.seed(1234)
            val_batches = [corpus_batch(val_tokens, B, L) for _ in range(cfg.get("eval_batches", 20))]
            random.setstate(state_rng)
        if resume and resume.get("random_state"):
            # After the validation batches, which set and restore the state themselves.
            version, internal, gauss = resume["random_state"]
            random.setstate((version, tuple(internal), gauss))

        def val_loss():
            if not val_batches:
                return None
            total = sum(float(loss_fn(model, vx, vy).item()) for vx, vy in val_batches)
            return round(total / len(val_batches), 4)

        while total_tokens < target_tokens:
            step += 1
            if corpus_tokens:
                x, y = corpus_batch(corpus_tokens, B, L)
            else:
                x = mx.random.randint(0, vocab_size, (B, L))
                y = mx.random.randint(0, vocab_size, (B, L))
            loss = step_fn(x, y)
            mx.eval(state, loss)

            tokens_in_step = B * L
            total_tokens += tokens_in_step
            now = time.time()
            elapsed = now - start_time
            tok_per_sec = round((total_tokens - start_tokens) / max(elapsed, 0.001), 1)

            current_lr = float(lr_sched(step).item()) if hasattr(lr_sched(step), "item") else float(lr_sched(step))

            if step % 10 == 0 or step == first_step or total_tokens >= target_tokens:
                vl = val_loss() if (step % eval_every == 0 or total_tokens >= target_tokens) else None
                emit_event({
                    "type": "step",
                    **({"val_loss": vl} if vl is not None else {}),
                    "step": step,
                    "loss": round(float(loss.item()), 4),
                    "lr": current_lr,
                    "tokens": total_tokens,
                    "tok_per_sec": tok_per_sec,
                    "memory_gb": get_metal_mem_gb(),
                    **metal_memory_breakdown_gb(),
                    "eta_seconds": max(0, int((target_tokens - total_tokens) / max(tok_per_sec, 1)))
                })

            # A sample is what this model actually produced, or there is no
            # sample event. The placeholder that used to be emitted here was
            # a fixed sentence no model wrote, which is indistinguishable on
            # the page from a run that had learned to write it.
            if step % sample_every == 0:
                prompt = cfg.get("sample_prompt", "The purpose of a compiler is")
                output = generate_sample(model, tokenizer, prompt,
                                         cfg.get("sample_max_tokens", 24), vocab_size)
                if output is not None:
                    emit_event({
                        "type": "sample",
                        "step": step,
                        "prompt": prompt,
                        "output": output
                    })

            if step % checkpoint_every == 0 or total_tokens >= target_tokens:
                run_dir = cfg.get("run_dir", ".")
                ckpt_dir = os.path.join(run_dir, f"step_{step}")
                os.makedirs(ckpt_dir, exist_ok=True)
                weights = dict(tree_flatten(model.parameters()))
                mx.save_safetensors(os.path.join(ckpt_dir, "model.safetensors"), weights)
                with open(os.path.join(ckpt_dir, "config.json"), "w") as cf:
                    json.dump(recipe, cf, indent=2)
                # The tokenizer travels with the weights, so the checkpoint can
                # be served and read on its own; a synthetic run has none.
                tok_dir = cfg.get("tokenizer_dir")
                if tokenizer is not None and tok_dir and os.path.exists(os.path.join(tok_dir, "tokenizer.json")):
                    shutil.copyfile(os.path.join(tok_dir, "tokenizer.json"), os.path.join(ckpt_dir, "tokenizer.json"))
                with open(os.path.join(ckpt_dir, "checkpoint.json"), "w") as kf:
                    json.dump({
                        "kind": "pretrain",
                        "run_id": os.path.basename(os.path.abspath(run_dir)),
                        "step": step,
                        "loss": float(loss.item()),
                        "created_at_iso": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                    }, kf)
                # What resume_from needs to carry on as if the run had not
                # stopped: the optimizer's moments and step, the tokens seen,
                # and the batch sampler's random state.
                mx.save_safetensors(os.path.join(ckpt_dir, "optimizer.safetensors"),
                                    dict(tree_flatten(optimizer.state)))
                version, internal, gauss = random.getstate()
                with open(os.path.join(ckpt_dir, "train_state.json"), "w") as sf:
                    json.dump({"step": step, "total_tokens": total_tokens, "target_tokens": target_tokens,
                               "random_state": [version, list(internal), gauss]}, sf)
                emit_event({
                    "type": "checkpoint",
                    "step": step,
                    "loss": round(float(loss.item()), 4),
                    "path": ckpt_dir
                })

    except Exception as e:
        emit_event({
            "type": "error",
            "message": str(e)
        })
        sys.exit(1)

if __name__ == "__main__":
    train()
