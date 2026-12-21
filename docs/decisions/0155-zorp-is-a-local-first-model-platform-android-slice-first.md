---
status: accepted
date: 2026-12-17
---

# Zorp is a local-first model platform, and v1 is the Android slice

**Decision:** Zorp trains specialized models in RL Studio, distributes them
through Hugging Face and Cloudflare, and runs them on the user's device.
Train once, distribute everywhere, run locally. For the next 12 months it is
an internal platform: Aviskaar ships its own models on it. A public developer
story waits until model #2 passes the proof rule below.

**Repositories.** `aviskaar/zorp` holds the platform, RL Studio, the Rust
runtime core, the manifest spec and desktop. `aviskaar/models` holds training,
experiments, benchmarks and a shared PyTorch architecture library (MLX stays
as the training mirror). `aviskaar/zorp-apps` holds the native Android
(Kotlin) and iOS (Swift/SwiftUI) apps, and only UI and OS glue. It consumes
the core as an AAR and an XCFramework, never as source. The core is three
crates in `aviskaar/zorp`: `zorp-model-pkg` (trust, verify, store),
`zorp-runtime` (tokenizer and ONNX Runtime) and `zorp-core` (the UniFFI surface).

**Artifact and runtime.**
- The manifest is one versioned JSON Schema in `aviskaar/zorp`, with fixtures.
  It carries generative-ready fields (tokenizer, I/O schema, streaming, context
  length), the tokenizer's special-token framing (so every runtime frames input
  the same way), a minimum runtime API version, a required ONNX opset, the artifact
  SHA-256 and the precision with its parity tolerance. Compatibility is checked
  at install time, never at inference time.
- Export is the PyTorch reference to ONNX. The same reference is the parity
  oracle. Shipped precision is fp16; int8 only when a budget is missed.
- ONNX Runtime Mobile ships first on both platforms. Core ML and LiteRT are
  added only when a model misses its latency or memory budget.
- The Rust core owns the tokenizer, pre and post processing, verification, the
  model store with rollback, and driving ORT. Kotlin and Swift own UI,
  scheduling, permissions and OS integration. Tokenizer parity across Python,
  Android and iOS is a CI gate.
- A generic capability host renders each model from its manifest. A new
  renderer type is an app update.
- ScamLens System One ships as the single 42.2M model, not the 12-model
  ensemble. Closing the gap is a distillation task.

**Distribution and trust.**
- Hugging Face is the canonical release. The verified package is mirrored to
  Cloudflare R2; the manifest lists R2 first and Hugging Face second.
- A Zorp root key, pinned in the app, certifies a release key that signs each
  manifest. The release is signed locally with a hardware-held root key. CI
  builds the candidate and never holds signing keys.
- The app pins two root keys, each on its own hardware token, and accepts a
  release certificate signed by either. Losing one token does not strand
  installed apps.
- Apps poll: on launch and in an OS-scheduled background check. No push. The
  check runs on any network for the small signed files, so revocations land
  promptly; model artifacts download only on an unmetered network.
- The registry serves a signed revocation list. A revoked version falls back to
  the previous verified one, or the capability is disabled with a message.
- Only manifest fetches and model downloads use the network. No message
  content, model output or usage analytics leaves the device. Crash reports are
  opt-in and content-free.

**Gates and proof.**
- Tier 1 (label independent, enforced now): parity with the reference on a
  golden set, defined on class probabilities and verdicts (max probability
  difference within the manifest's tolerance, zero verdict flips) and not on raw
  logits, because fp16 logits legitimately drift by a few hundredths on ARM, latency and memory budgets on one reference Android device
  and one iPhone, and a valid signature. The north-star is hours from first
  training run to a package that passes Tier 1.
- Tier 2 (F1 and false-alarm thresholds) stays advisory until the holdout is
  adjudicated by two reviewers plus a tie-breaker. That starts now, in
  parallel. Until then the 0.978 macro F1 is labelled unverified.
- Proof rule: model #2 passes only if it ships with zero changes to the Rust
  core, the registry Workers, the manifest schema's major version and the
  Tier 1 gate. A new renderer type is the one allowed exception. Any other
  change is logged as a platform gap and fixed before model #3.

**Scope of v1.** The Android vertical slice only. Done means, on a real
Android device: a signed ScamLens package passes Tier 1, installs from the
registry by polling, runs a share-sheet inference, survives a rollback, and
handles a revoked release. Input is paste and share-sheet only; automatic SMS
scanning is a later decision with its own policy review. The golden parity
tests run on iOS from day one. iOS and desktop follow v1.

**Why:** The value is in making each new specialized model cheaper to create
and ship, not in any one model. Each choice above removes a cost that would
otherwise be paid per model: a second tokenizer, a second port, a second
runtime, a second app.

**Not done:** No code, schema or repository was created by this record.
DocLens does not exist; the manifest is checked on paper against one real
small open generative model instead. Push notifications, int8, Core ML,
LiteRT, SMS scanning and a public developer program are all deferred.

**Interim exception (2026-12-19), ends with app 0.2.** The first public
Android build (0.1, an APK from zorp.dev while Play verification is pending)
pins two *software* roots instead of hardware-token roots, because no tokens
are on hand. Each root is an Ed25519 seed encrypted with its own passphrase
(`scripts/software-keys.sh`), generated by the key holder on their own
machine, kept offline in two separate places and never in git, CI or cloud
sync. Root A certifies a release key valid for one year; root B is the
spare. App 0.2 pins hardware-token roots (`docs/hardware-token-signing.md`)
and these software roots are retired. Until people update, a stolen root
seed could certify a release key for 0.1 installs: that is the accepted risk.
