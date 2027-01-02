---
status: accepted
date: 2027-01-02
---

# RL Studio changes a model Ollama serves in place

**Decision:** RL Studio can change the weights of a model Ollama already
serves without converting or requantizing it. `zorp-train/python/ollama_weights.py`
reads Ollama's own store and does three things. `link` exposes a model's
tensor blobs as a Hugging Face style folder of symlinks, so MLX trains on
the exact weights Ollama serves. `merge` adds a LoRA adapter into the
model's BF16 tensors. `import` takes a fine-tuned checkpoint of the same
model and swaps in only the tensors it changed. Both write a new Ollama
model as a new manifest that reuses every other tensor blob byte for byte.
Only BF16 tensors of unchanged shape may change, and anything else is
refused, so quantized weights are never touched. Nothing is deleted.

## Why

Most people run a local model through Ollama at the quantization Ollama
ships. For Inkling 2 Mini that is NVFP4, and it is also the only format
Thinking Machines releases: there is no BF16 checkpoint to fine-tune and
then quantize. A fine-tune scored before quantizing can lose its effect
after it. Tuning the served build, and scoring that build, avoids the gap.

Ollama 0.40 stores a safetensors model as one blob per tensor, each a
single-tensor safetensors file, listed by a manifest. In Inkling's Ollama
build only the 48 expert tensors are NVFP4; attention and the rest are
BF16. So an attention-only change can be merged in BF16 while the experts
stay the same bytes.

## What was checked (M4 Pro, 64 GB, Ollama 0.40.26, mlx-vlm 0.8.6)

- MLX loads Ollama's Inkling blobs through `link` in 3 seconds at 20.3 GB,
  and its attention weights equal Ollama's tensors bit for bit.
- A zero-delta merge rewrites all 96 attention blobs to the same bytes, so
  the writer is exact. A merge done in numpy gives the same manifest digest
  as one done in MLX.
- A merged model runs in Ollama. At temperature 0 the zero-delta model
  answers exactly like the base, and a trained test adapter changes the
  answer, so the delta survives BF16 rounding.
- The vendor chat template and Ollama give identical prompt token counts on
  eight conversations with tools, thinking, tool calls and results, at two
  reasoning efforts. So training rows rendered with the template match what
  Ollama feeds the model.

- `import` on caveman-so/caveling-2-mini, a published Inkling 2 Mini
  fine-tune: 168 BF16 attention tensors changed (7 kinds in each of 24
  layers), the other 1,076 tensors, experts included, equal Ollama's bytes,
  none refused. That is what its model card says it changed. Ollama packs
  each expert weight with its scale in one blob and labels the bytes
  differently from the checkpoint (U32 and U8 against U8 and F8_E4M3), so
  `import` compares tensors by name and by bytes, one at a time.

## Training Inkling here is not solved

`inkling2_train.py` makes mlx-vlm's Inkling 2 trainable: its attention mask
is built by a Metal kernel with no gradient, and the module routes it to
the plain MLX branch the same function already has. With it, LoRA on the
96 attention projections trains with the experts frozen.

Memory is the limit. Layers 6 to 17 run three times per token, so a
backward pass holds 48 layer visits of activations, about 0.6 GB per 1,000
tokens each. One 1,000 token step peaked at 63.5 GB on a 64 GB machine and
swapped; per-layer checkpointing did not finish in four minutes. Agent
turns run to tens of thousands of tokens. So `import` is the working path
on a 64 GB Mac today: take a fine-tune made elsewhere and check it on the
served build. RL Studio's `mlx_finetune.py` still trains through mlx-lm,
which has no Inkling 2 support outside an open pull request.

## Not done

No route or Mac app control calls any of this yet; it is run by hand. No
tool reaches it, the same rule as the rest of RL Studio.
