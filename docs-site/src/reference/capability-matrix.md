# What each download includes

zorp ships as three things: the Mac app, the CLI archives, and the source.
They do not carry the same capabilities, because most of zorp is behind
Cargo features that are off by default. This page says which download does
what, as of release **v0.9.0**.

> **Mac app column derived from the build manifest, not yet confirmed by
> running the DMG.** Each Mac app cell comes from the features the app is
> built with and from whether the app's Swift code calls the matching
> route. Nobody launched `Zorp-v0.9.0-universal.dmg` to fill it in.

## The three downloads

| Download | What is in it | Built with |
|---|---|---|
| **Mac app** (`Zorp-v0.9.0-universal.dmg`) | `Zorp.app` only. One universal binary with the `zorp-web` server running in process. No `zorp`, `zorp-agent` or `zorp-web` command, and it does not serve the browser UI. | `research`, `voice`, `recall`, `memory`, `search`, `train` |
| **CLI archives** (Linux x86_64 and arm64, macOS x86_64 and arm64 as `.tar.gz`, Windows x86_64 as `.zip`) | `zorp`, `zorp-agent`, `zorp-web` and the browser UI files. `install.sh` installs the same archives. | Default features, which is none |
| **Source build** | Whatever you ask for. | The features you pass |

The container image also builds with default features, so read the CLI
archives column for it.

## The labels

- **Released**: in the v0.9.0 download. Nothing to build.
- **Source/opt-in**: in the repository, not in that download. Build from
  source, with the feature named in the last column where there is one.
- **Experimental**: source only, and the source itself calls it an
  experiment.

Where a download cannot do something at all, the cell says so in words.
A cell that could not be settled from the sources reads "not determined".

## Availability

| Capability | Mac app (DMG) | CLI archives | Source build |
|---|---|---|---|
| Terminal agent: `zorp` and `zorp-agent`, with tools, approvals, sessions and compaction | No. The DMG has no command line binaries. | Released | Default build |
| Browser chat: `zorp-web` and the web UI | No. The app has its own native window and does not serve the browser UI. | Released | Default build |
| Native Mac window: Chat, Assistant and RL Studio modes, themes, welcome guide | Released | No. Mac only. | `zorp-desktop/scripts/build-bridge.sh`, then `package-dmg.sh`, on a Mac |
| Assistant: one long thread with tasks and a scheduler | Released | Browser: not determined. The server side is in every `zorp-web`. | Default build |
| Skills | Released | Released | Default build |
| Saved model connections with your own key, model speed dial | Released | Released | Default build |
| Panel review | Released | Released (`zorp-agent panel`, and the browser) | Default build |
| Doctor: what this build can do and what it can reach | Released, as a Settings pane | Released (`zorp-agent doctor`, and the browser) | Default build |
| Dreaming mode | Compiled in. No screen for it was found in the app. | Released (`zorp-agent dreams`, and the browser card) | Default build |
| `srt` command sandbox | Compiled in. No control for it was found in the app. | Released. Off by default. Not wired in on Windows. | Default build |
| MCP tools in a turn | No. The app lists configured servers and loads none. | No. `zorp-agent` has no `--mcp` flag here, and a browser turn gets no MCP tools in any build. | Source/opt-in: `-p zorp-agent --features mcp` |
| Web search (`web_search` tool) | Released. How an app opened from Finder is given the provider key: not determined. | No | Source/opt-in: `--features search` on `zorp-agent` or `zorp-web` |
| Conversation search (recall) | Released | No | Source/opt-in: `--features recall` on `zorp-web` (browser) or `zorp-agent` (`zorp-agent recall`) |
| Memory: earlier conversations quoted into a turn | Released | No | Source/opt-in: `-p zorp-web --features memory`, which turns `recall` on too |
| Voice input | Released | No | Source/opt-in: `-p zorp-web --features voice` |
| Speech output: answers read aloud | Compiled in. No read-aloud screen was found in the app. | No | Source/opt-in: `-p zorp-web --features voice`, in the browser |
| Investigate from the chat window, and the aryabhatta ledger reader | Released | No | Source/opt-in: `-p zorp-web --features research` |
| `validate`, `investigate`, `co-write`, `critique` and `deliver` as commands | No. They are `zorp-agent` commands and the DMG has no `zorp-agent`. | No | Source/opt-in: `-p zorp-agent --features research` |
| RL Studio: pretraining, fine-tuning, answer feedback, Specialize, chat with what you trained | Released | No | Source/opt-in: `-p zorp-web --features train` |
| Code Intelligence: callers, callees, impact and code search | No. The app is not built with `code`. | No | Source/opt-in: `--features code` on `zorp-web` or `zorp-agent` |
| System One `decide` tool | No. It is a `zorp-agent` feature with no `zorp-web` counterpart. | No | Source/opt-in: `-p zorp-agent --features systemone` |
| Ensemble: one model works, others review | No | No | Experimental: `-p zorp-agent --features ensemble` |
| OpenTelemetry traces | No | No | Source/opt-in: `-p zorp-agent --features otel` |
| Clipboard paste in the terminal chat | No | No | Source/opt-in: `-p zorp-agent --features clipboard` |
| `zorp-agent tryout`: can your model drive the agent | No. It is a `zorp-agent` command. | No. It merged after v0.9.0. | Source/opt-in: default build of `main`, no feature |
| First-run detection in `zorp --init`: finds a local model server and suggests a model | No. It is a `zorp` command. | No. v0.9.0 has `zorp --init` with fixed prompts. Detection merged after it. | Source/opt-in: default build of `main`, no feature |
| `zorp-eval`: the harness suite, compat runs and public benchmarks | No | No. The release workflow leaves it out on purpose. | Source/opt-in: `cargo run -p zorp-eval`, from a checkout |

"Compiled in" means the release asset lists the feature and the server
routes exist inside the app, but no Swift code that calls them was found.
Treat those as not usable from the Mac app until someone confirms
otherwise.

## What each capability needs

Building a feature in is half of it. Most of them also need something
running on your machine.

| Capability | Cargo feature | Needs at run time | Credentials | Platforms | Known limits |
|---|---|---|---|---|---|
| Terminal agent, browser chat | none | Any OpenAI-compatible model endpoint, local or hosted | `ZORP_API_KEY` for a hosted endpoint. None for a local one. | Linux x86_64 and arm64 (glibc 2.35 or newer), macOS x86_64 and arm64, Windows x86_64 | On Windows the agent runs commands under Git Bash, so Git for Windows must be installed, or `ZORP_SH` set. The macOS x86_64 archive is cross-compiled and is the one archive the release does not smoke test. |
| Mac app | bridge defaults (see above) | The same model endpoint | The key goes to the login keychain | macOS 14 or newer, Apple Silicon and Intel | Signed ad hoc by the packaging script. |
| `srt` sandbox | none | `srt` and `ripgrep` on `PATH`, plus `bwrap` on Linux | None | Linux and macOS | Off by default. A mode other than off refuses every command until the helpers are there. Not wired in on Windows. |
| MCP tools | `mcp` (`zorp-agent`) | The MCP servers you name with `--mcp` or in `.zorp/mcp.toml` | Whatever each server needs | Every source build | Terminal only. `zorp-web` has no `mcp` feature. |
| Web search | `search` | Tavily, or your own SearXNG | `ZORP_TAVILY_API_KEY`, or `ZORP_SEARXNG_BASE_URL` for SearXNG | Every build that has the feature | The only built-in tool that leaves the machine. |
| Recall and memory | `recall`, `memory` | A local Ollama with an embedding model (`nomic-embed-text` by default) | None | Every build that has the feature | The embedding endpoint must be loopback. A remote one is refused. Memory is off per message until you tick it. |
| Voice input | `voice` | Python 3. zorp installs and starts a local Qwen3-ASR runtime unless `ZORP_VOICE_AUTOSTART=0`. | None | Every build that has the feature | Loopback only. |
| Speech output | `voice` | A local Ollama with a speech model (`phonon` by default) | None | Every build that has the feature | Loopback only. Browser only, see the table above. |
| Investigate in the chat window | `research` (`zorp-web`) | Nothing beyond the model | None beyond the model's | Every build that has the feature | A person starts an investigation. A model cannot. |
| Research commands | `research` (`zorp-agent`) | `validate` needs a search-capable MCP tool. `deliver` needs a huiban one. | Whatever those servers need | Every source build | `research` pulls in `zorp-track` and DuckDB, which is slow to compile. It turns `mcp` on. |
| RL Studio | `train` | Python and MLX, in an environment zorp installs itself | None | Apple Silicon | The DMG is universal, but training runs through MLX, so an Intel Mac has the screens and cannot train. |
| Code Intelligence | `code` | Nothing for callers and impact. Code search embeds through the same loopback-only embedder as recall. | None | Every source build | Indexes Rust, Python, TypeScript and JavaScript. |
| System One | `systemone` | A local Ollama, 0.35 or newer | None | Every source build | Terminal only. |
| Ensemble | `ensemble` | A roster file named by `ZORP_ENSEMBLE` | Each reviewer model's endpoint and key | Every source build | A harness experiment. |
| `zorp-agent tryout` | none | A configured model. No Docker, nothing downloaded. | The model's | Every source build of `main` | Runs the model's commands without asking, in temporary directories. Uses the sandbox when `srt` is installed. See `docs/tryout.md` in the repository. |
| `zorp --init` detection | none | A local model server on its default port: Ollama, LM Studio, llama.cpp or oMLX | None. No key is sent on the sweep. | Every source build of `main` | Loopback only. Runs only when a person is at the terminal. The suggested model is a guess, not a tested pick. |

## Check your own copy

- **A CLI install**: run `zorp-agent doctor`. The `features` line names
  what that binary was built with. It lists `otel`, `mcp`, `search`,
  `research`, `clipboard` and `systemone` only, so it stays silent about
  `recall`, `memory`, `code` and `ensemble` even when they are on.
- **The Mac app**: open Settings, then Doctor.
- **Any release**: each build has a `*.features.json` asset beside it on
  the [release page](https://github.com/aviskaar/zorp/releases/tag/v0.9.0),
  for example `zorp-v0.9.0-desktop.features.json`.

## Where the sources disagree

These were found while filling in the tables. The tables follow the code
and the release assets.

- **The README says the research capabilities "need a source build".**
  That holds for the four commands. The Mac app is built with `research`
  and calls the investigate routes, so investigate from the chat window is
  in the DMG.
- **The README lists fine-tuning as planned**, in "Everything in the
  stack", in the stack table and as an unchecked roadmap item. The v0.9.0
  release notes say fine-tuning shipped behind `train`, and the Mac app
  has a Fine-tune screen in RL Studio.
- **The v0.9.0 release notes disagree with themselves.** The v0.9.0
  section says RL Studio in the Mac app has fine-tuning. The older
  "since v0.7.1" section, still in the same notes, says the Mac app "has
  no read-aloud or fine-tuning screens yet". The Swift code has the
  fine-tuning screen and no read-aloud one.
- **The README stack table says the harness has MCP "in one CLI".**
  `mcp` is not a default feature, so the `zorp-agent` in the archives has
  no `--mcp` flag.
- **The Mac app's manifest comment says it "ships every capability the
  browser build can have".** It does not turn on `code`.
- **The `code` feature comment in `zorp-web/Cargo.toml` says it indexes
  "Rust and Python".** `zorp-code-intel/Cargo.toml` also carries the
  TypeScript and JavaScript grammars.
- **`CLAUDE.md` says the Mac app asks the person to install `srt`.** No
  mention of `srt` or a sandbox mode was found in the app's Swift sources.
  It also says the Mac app's RL Studio routes are a follow-up, and the
  Swift sources have them.
- **`doctor`'s feature list is incomplete.** A comment in
  `zorp-agent/src/doctor.rs` says it has one line per feature in
  `zorp-agent/Cargo.toml`. It leaves out `recall`, `memory`, `code` and
  `ensemble`.
- **The README on `main` tells people who used `install.sh` to run
  `zorp-agent tryout`.** The v0.9.0 archives that script installs do not
  have that command yet.
- **[The web UI](../web-ui.md) page lists five optional features** and
  leaves out `train` and `code`. It names Tavily as the search provider.
  The README names Tavily or SearXNG, and the code reads both.

## How this was checked

Every cell comes from a file in the repository or an asset on the v0.9.0
release. Nothing here was measured by running a download.

- **Feature definitions**: the `[features]` tables in
  `zorp-agent/Cargo.toml` and `zorp-web/Cargo.toml`, and what each
  `cfg(feature = ...)` gates in `zorp-agent/src` and `zorp-web/src`.
- **The Mac app's features**: `default` in
  `zorp-desktop/bridge/Cargo.toml`, which
  `.github/workflows/desktop.yml` builds with no `--features` flag.
- **The archives' features**: the Build step in
  `.github/workflows/release.yml`, which passes no `--features` flag,
  and the release notes text in the same file. The `Dockerfile` for the
  container image.
- **Release assets**: the six `*.features.json` files on v0.9.0. The five
  archives report `"features":[]`. The DMG's reports `memory`, `recall`,
  `research`, `search`, `train` and `voice`.
- **What is inside the DMG**: `zorp-desktop/scripts/package-dmg.sh`, the
  app's `Info.plist`, and the routes the Swift sources under
  `zorp-desktop/Zorp/Sources/ZorpKit` call.
- **Doctor**: `zorp-agent/src/doctor.rs`, and `doctor_report` in
  `zorp-agent/src/main.rs`.
- **The README**: its stack table, quick start and roadmap.
- **New commands**: `docs/tryout.md` and ADR 0164 for `tryout`, ADR 0163
  and `src/detect.rs` for `zorp --init`. Neither file exists at the
  `v0.9.0` tag.

Not checked: the DMG was not opened or run, no archive was downloaded and
run, and no model was called.
