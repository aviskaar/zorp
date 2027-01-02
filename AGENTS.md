# zorp: Agent Instructions

zorp investigates hard questions and delivers evidence-backed answers,
not just academic research, any question that can be turned into a
defensible answer using evidence. Part of the Aviskaar monorepo. See
`README.md` for positioning and `NOTICE.md` for licensing context. This
file is the tool-agnostic counterpart to `CLAUDE.md`. Keep both in sync
when either changes.

## What this repo is

A Rust workspace, forked from [quecto](https://github.com/adityak74/quecto)
(MIT) and renamed. Crates and binaries are `zorp`, `zorp-agent`,
`zorp-mcp`, `zorp-track`, and `zorp-eval`, not `quecto-*`.
`zorp-search`, `zorp-skill`, `zorp-voice`, `zorp-code-intel`, and `erbga` are further workspace members
and ship no binary; see the bullets below. Env vars use the `ZORP_`
prefix. It's being extended into a harness for
evidence-based
investigation: validate a question, investigate it, co-write the
resulting artifact, deliver it in the right form.

## Working here

- `src/`, `zorp-agent/`, `zorp-mcp/`, `zorp-eval/` are inherited harness
  code. Read `docs/UPSTREAM_QUECTO_README.md` before assuming behavior;
  it documents the original design intent under the old `quecto-*` names
  (mentally substitute `zorp-*`).
- `zorp-desktop/` is zorp's native Mac desktop app: `Zorp.app`, a SwiftUI
  app in `zorp-desktop/Zorp` bundled into a universal `.dmg`. It links
  `zorp-web` through a small Rust static library (`zorp-desktop/bridge`) and
  runs the server in-process on a background Tokio runtime, binding loopback
  port 7777 (falling back to an ephemeral port if occupied). It is
  deliberately excluded from the Cargo workspace (`exclude = ["zorp-desktop"]`
  in root `Cargo.toml`) with its own `Cargo.lock`. The UI is native and talks
  to that server over the same HTTP API the browser uses:
  `ZorpKit/Network/ZorpClient.swift` mirrors `web/src/api.ts` route for route
  and `ZorpKit/Models` mirrors the server's JSON, so a field renamed in
  `zorp-web` has to be renamed in both clients. `Tests/ZorpTests` decodes the
  server's real frames and checks the request bodies the app sends, because a
  guessed body is how sending a message once failed with a bare NSURL error.
  The API key lives in the login keychain and is handed to the server's
  memory at launch, never written to the settings file. A login shell `PATH`
  repair runs at launch. The bridge turns on every `zorp-web` feature by
  default (`research`, `voice`, `recall`, `memory`, `search`, `train`), so the
  DMG has the bolt, voice input, conversation search and memory, web search
  and Developer Mode without a source build; each still reports itself at
  its own status route and still needs what it needs at run time. The bridge
  is built for macOS 14 (`MACOSX_DEPLOYMENT_TARGET` in `build-bridge.sh`), the
  app's own minimum. CI's desktop job builds the bridge, runs `swift test`
  and packages the DMG. See `docs/DECISIONS.md` (2026-10-26). Views take
  colour from one of eight named themes in `ZorpKit/Support/Theme.swift`,
  read as `@Environment(\.zorpTheme)`, and text from `Font.zorp`, which is
  Poppins bundled into the DMG; see `docs/DECISIONS.md` (2026-12-21). The
  Files pane runs an `.html` file as a page with scripts on
  (`ArtifactWebView`), walled by an opaque origin, a non-persistent store and
  a content rule list that refuses loopback addresses as written and the
  rest of the network unless the person allows it for that page, and opens addresses
  a person types (`BrowserPage`); see `docs/DECISIONS.md` (2026-12-22).
- `zorp-track/` is zorp's own research foundation (multi-track evidence
  records, git-backed pre-registration, checkpoints, DuckDB),
  built, not inherited. The four capabilities (validate, investigate,
  co-write, deliver) sit on top of it as `zorp-agent` subcommands,
  behind the `research` feature. All four are built and tested
  (deliver most recently).
- `aryabhatta` is zorp's discovery layer, and it lives in `zorp-track`
  as nine modules: `conditions`, `expectations`, `calibration`,
  `detectors`, `partition`, `rerun`, `anomalies`, `families`, and
  `inquiry`. It is record plus readers, not a fifth capability, and it
  ships no CLI command on purpose. `investigate` is what writes to it:
  every attempt records the conditions it ran under, and, when
  `ZORP_FORECAST` is set, asks for a forecast before doing the work and
  records that too. Both happen before the attempt runs, which is not a
  detail: a condition recorded afterwards describes a different run, and
  an expectation recorded afterwards is a postdiction. Forecasting is
  off by default because it costs a model call on every attempt. Leave
  it off and the ledger stays empty, which is the honest state for a
  record nobody has fed. The `anomalies` table has its own producer and
  its own switch: `zorp-agent/src/investigate/gate.rs` runs after an
  attempt, and only when the outcome fell outside its own stated
  interval, repeats the attempt and hands the repeats to
  `Store::rerun_gate`. It is off unless `ZORP_RERUN_GATE` is set, because
  each repeat is a whole agent run, and it truncates the transcript back
  to the seed before each one so a repeat cannot read the original's
  answer. It runs before the kill threshold, since a breach kills the
  track and repeats would then be impossible. See `docs/DECISIONS.md`
  (2026-09-01) before changing any of it. Two rules hold the whole thing
  up and
  neither is negotiable. Detection is code and the model only
  interprets, the same split `critique` already uses. And no detector,
  and nothing in the search layer, may read a column holding
  model-authored text, or the agent's own speculation becomes tomorrow's
  observation. `expectations` refuses a forecast once its outcome
  exists, which is the one guarantee that stops a prediction being a
  postdiction; it has a mutation test and that test is the point of it.
  `calibration` is a go/no-go for whoever builds on the ledger, and no
  code enforces it. Nothing consults a calibration result before the
  anomaly ledger gets written, so bad coverage will not stop anything on
  its own. `CalibrationReport::verdict` turns a report into a go/no-go,
  but a caller still has to choose to ask for it. The hypothesis-search
  admission gate is four numbers read from the ledger by
  `zorp-track/src/admission.rs`: reproduced admissions, varying condition
  keys, at least one re-run rejection, and a calibration Go. All four must
  hold. `gate_status` prints them, and crossing is still a person's
  decision. See `docs/DECISIONS.md` (2026-09-02). If the stated intervals
  do not have real coverage, the right move is to stop and not build the
  ledger, and that is a decision a person makes. A band with
  too few forecasts to judge is its own no-go and never a miss: a gap
  computed over three rows is arithmetic about three rows, and reporting
  it as a demonstrated miss makes it look exactly like one. A band is a
  bin of adjacent stated confidences, not one per distinct confidence,
  and it is sized by `required_band_n` of its own mean so that free-form
  confidences do not shatter a run into pieces none of which can be
  judged. `bin_boundaries` is handed the stated confidences and never
  the outcomes, because a boundary chosen with the hits in view is
  fitted to the answer, and every scored row lands in exactly one bin
  because dropping the sparse ones biases the curve in silence. Pooling
  averages, which is why `CalibrationBand::parts` puts every stated
  confidence that went into a bin back on the page. See
  `docs/superpowers/specs/2026-08-19-anomaly-driven-inquiry-design.md`
  and `docs/DECISIONS.md` (2026-08-19, 2026-08-20, 2026-08-22) before
  changing any of it.
- `erbga` is wired into `zorp-track` as the large-graph backend of the
  search layer. That reverses part of the 2026-08-15 decision, so read
  the 2026-08-19 entry first. The exact backend is a standing regression
  check on it wherever both can run, and above the crossover a reported
  bundle is a floor on the confounding rather than the whole of it,
  because the search can split a true bundle but never invent one.
- `panel` (`zorp-agent/src/panel/`) is adversarial review: several
  reviewers read one target at once from code-defined lenses, none of
  them sees what the others said, and agreement is counted in code
  afterwards. It is a reader, not a gate, and it is not `critique`;
  critique audits a draft against a track's evidence record and refuses
  if the record moved, this produces opinions and changes nothing. Two
  rules are not negotiable. A reviewer gets strictly less than the panel
  that launched it: a read-only allow-list of tools, so an opinion can
  never edit what it is reviewing. And a panel is launched by a person,
  from the browser, never by a model; there is no `spawn_subagent` tool
  and `agent.rs` has a test saying so. `zorp-web` exposes it at
  `POST /api/sessions/:id/panel` on the existing event stream, and it
  occupies the session exactly as a turn does. See `docs/DECISIONS.md`
  (2026-08-20) before changing any of that.
- `ensemble` (`zorp-agent/src/ensemble/`, non-default `ensemble` feature,
  `zorp-agent ensemble --yes "<instruction>"`) is one model doing a task,
  reviewer models testing it under code-defined lenses, and the
  corroborated findings going back to the first model for a bounded
  revision. It reuses `panel` for lenses, verdict parsing and agreement
  counting. Roles come from the TOML file named by `ZORP_ENSEMBLE` and
  never from the instruction. A reviewer gets the read tools plus a shell
  and no write tool, and the check that it wrote nothing is code: the
  watched set, what the main run changed and what the instruction names,
  is hashed before the reviewers and after each one, and a reviewer that
  altered a file is dropped with its findings. A finding reaches the main
  model when two lenses raised the same locus or one raised it at
  blocking, in one fenced user message with a per-round marker under the
  boundary sentence `memory` and `zorp-skill` use. Verdicts are memoized
  on the hashes of what the reviewer examined, a finding is addressed
  when the file it names changes hash and never on a model's word, and a
  reviewer is dropped only for altering an output or for two unusable
  replies. A dropped reviewer's edit stays in the file, because this
  hashes and never copies, so the main model is told which files were
  altered even when the round corroborated nothing, and that round stops
  with its own reason rather than `nothing corroborated`. Stopping
  quietly there hands the verifier a file a reviewer wrote, and a
  contaminated reward looks exactly like a real one. Every run writes
  `ensemble.json` and the reviewer transcripts to
  `ZORP_ENSEMBLE_LOG_DIR`, and `evals/harbor/ensemble_report.py` reads
  them on code-derived columns only. Four things are not negotiable.
  Code launches every run and review, there is no tool that starts one,
  and `agent.rs` has a test saying so. No roster changes on a model's
  opinion. No reviewer reads another reviewer, by construction and not by
  instruction: a transcript is held in memory and all of them are written
  when the run ends, on every path that ends one, so an earlier
  reviewer's transcript does not exist while a later one is running. A
  reviewer has a shell and would otherwise just read it, agreement
  between two lenses would be an echo, and agreement is the whole of what
  this measures. And findings text is stored as `claim_model_authored`
  and nothing that decides anything reads it. Run `cargo test -p zorp-agent
  --features ensemble` whenever any of it changes. See
  `docs/superpowers/specs/2026-09-05-ensemble-dag-design.md` and
  `docs/DECISIONS.md` (2026-09-05) before changing any of it.
- The bolt (once "Zorp mode") is `investigate` attempts from the browser or
  the Mac app, the write-up they produce, and a read of what landed in the
  aryabhatta ledger. Its control is "Investigator" in the agents pane, or in
  the Mac app's agent menu, under "Runs you start", with the review panel
  beside it. Neither is an agent: a flavor picks what a conversation runs
  under, and these are runs a person starts (ADR 0177). It is not a fifth capability and there is no
  aryabhatta engine behind it; `investigate` is the only thing that
  writes to the record. One press runs `ZORP_BOLT_ATTEMPTS` attempts,
  three by default and capped at ten, truncating the transcript back to
  the seed before each one so no attempt can read the previous answer,
  then hands the track to `co_write` and `critique` and reports the
  draft's path for the artifact pane. A track killed by its own
  threshold stops the loop and gets no write-up: that breach is the
  answer, and a document arguing for a hypothesis its own threshold just
  rejected is the one artifact this must never make. See
  `docs/DECISIONS.md` (2026-09-01) before changing any of it. It lives in
  `zorp-web/src/investigate.rs` behind a non-default `research` feature
  on `zorp-web`, mirrors `panel`'s shape at
  `POST /api/sessions/:id/investigate` on the existing event stream, and
  occupies the session exactly as a turn does. The routes are registered
  whatever the feature says and answer 501 without it, so the page can
  say why the button is off. A run reports where it has got to while it
  runs, as `investigate_progress` frames carrying a phase from a closed
  set (`prereg`, `attempt-started`, `attempt-finished`, `write-up`,
  `critique`), the attempt number and the count. The frames carry no
  prose: the sentence a reader sees is chosen in `web/src/zorp-mode.ts`.
  The ledger rides along on `attempt-finished` rather than being
  fetched, because `read_ledger` opens the project and the run thread is
  holding that DuckDB lock; `GET /api/investigate/ledger` answers 409
  while any session is running and says where the numbers are instead.
  Two rules are not negotiable. A run is
  launched by a person and never by a model, because an attempt writes
  to a pre-registered evidence record; there is no tool that starts one,
  none that answers a checkpoint, none that ends a run, and both
  `agent.rs` and `zorp-web` have tests saying so. And the
  ledger reader names no model-authored text column, so
  `expectations.assumptions` is not in what it returns. Checkpoints are
  auto-approved from the browser by default, and a person can tick
  "Ask me at each research checkpoint" to answer them instead, per run
  and never saved: `checkpoint_mode` is one of the conditions every
  attempt writes, so the ledger says which it was. Nobody answering is
  not somebody saying no. A rejection kills the track and is written
  into the record, so a closed browser or a pressed stop must not come
  back as one: `Decider::answered` defaults to true and
  `record_checkpoint` refuses with `CheckpointBlocked` before writing
  anything when it is false, and `Gate::abandon` is what a stop uses.
  `POST /api/sessions/:id/investigate/stop-after` winds a run down
  rather than cancelling it, letting the running attempt finish and be
  recorded and still writing the track up; it is one way only, because a
  run told to wind down and then told to carry on is a run whose attempt
  count nobody can state afterwards. The pre-registered kill threshold is
  still enforced in code regardless of any of it.
  Forecasting is reported by `GET /api/investigate/status`
  and can never be set from the browser. See `docs/DECISIONS.md`
  (2026-08-21, 2026-09-12) before changing any of that.
- `critique` (`zorp-agent/src/critique/`) is a gate on co-write's
  artifact, not a fifth capability. It audits `draft.md` against the
  track's own evidence record and revises what the record does not
  support, within a bound (`--critique-rounds`, `ZORP_CRITIQUE_ROUNDS`,
  default 2). The audit is code, the model only inventories claims, and
  the pass refuses if the record moved under it, so it cannot touch the
  Kill Threshold or anything else pre-registered. It lives behind
  `research` alongside the four capabilities and is covered by the same
  `cargo test -p zorp-agent --features research` run.
- New, zorp-specific capabilities should be clearly separated from
  inherited harness code as they're added. Use new crates or clearly
  named modules, not the inherited ones.
- `zorp-code-intel/` is Code Intelligence (#358, ADR 0154): tree-sitter
  parses Rust, Python, TypeScript and JavaScript into files, symbols and raw call and import edges
  in one SQLite file, `code.db` beside the session store (`ZORP_CODE_DB`,
  listed in `state.rs`). Like `zorp-search` it depends on no workspace
  member. Four things are not negotiable. It reads and nothing else: no
  process is spawned, no build tool or language server runs, nothing is
  fetched, the grammars are compiled in, and an index file inside the root
  it indexes is refused; a test hashes the tree before and after. Nothing is
  dropped silently: a file too large, unreadable, not UTF-8, a symlink
  leaving the root, or one with parse errors is a recorded problem. A symbol
  id is a format-checked lookup key and never joined onto a path. The
  graph (callers, callees, importers, impact) is resolved in code from what
  the source says; an edge it cannot settle stays `unresolved` with a reason
  (`name_only`, `trait_object`, `dynamic`, `external`, `macro`) and a CHECK
  constraint on `edges` refuses a row that claims both, so nothing can read
  one back as resolved. An impact path through an unresolved hop is
  `possible`, never `certain`. TypeScript and JavaScript (#370) are one family to
  the resolver: ESM and CommonJS imports, default and namespace imports,
  and `export * from` barrels are followed to the definition. A package
  import is `external`, a relative import of a file the index did not read
  is `name_only`, `obj[name]()` is `dynamic`, and a method called on a
  parameter typed as an interface is `trait_object`. `tsconfig` path
  aliases are not read, so an import through one reads as `external`. And no
  model tool starts, refreshes or deletes an index;
  `no_tool_starts_a_code_index` in `agent.rs` says so. `zorp-web` exposes
  it behind a non-default `code` feature at `/api/code/*`, registered in
  every build and answering 501 without it, 409 `no workspace chosen`
  without a workspace. A person presses Index; the index file is checked
  against the workspace before it or its directory is made. `GET
  /api/code/file` checks the path after canonicalization, the way
  `artifacts::resolve` does, and serves only files the index read, so it is
  not a second door to the workspace. `POST /api/code/explain` (#364) keeps
  two parts apart: `facts`, built by `Index::facts` in code from the index
  and the file (refused as stale if the file changed since indexing), and
  `reading`, a model's JSON over those facts, labelled `authored_by: model`.
  The facts go to the model fenced with a per-call nonce in a `user`
  message, the shape `title` uses, and a reply that is not the asked-for
  JSON is a 502, never a partial explanation. The model comes from
  `SettingsState::model_for`, so it can be remote, and
  `GET /api/code/explain/target` names the model, host and whether it is on
  this machine (`zorp_loopback::LoopbackUrl::parse`) before anything is
  sent. Readings are cached in `explanations` in `code.db`, keyed on the
  symbol's hash, the facts hash and the model, and nothing that decides
  reads that table; `zorp-web/tests/code_explain.rs` pins it on the source
  of recall, memory, titling, dreams and the detectors. The browser's Code
  view (`web/src/code-view.ts`, #365) is read only and starts nothing when
  opened: a file tree through `artifact-tree.ts`, a viewer with one text node
  per line, the open file's symbols, and a side panel whose unresolved rows
  say so in words. Every string lands through `textContent`, the Explain
  button names the model and host before it is pressed, and the reading is
  labelled as model text. The Mac app's mirror of these routes is #366.
  Diagrams (#367) are read in the same refresh: `.mmd` and `.mermaid`
  files, PlantUML files, and `mermaid` or `plantuml` fences in Markdown,
  parsed in code (Mermaid through `merman-core`, already in the tree through
  `merman`, and PlantUML's component and sequence subset by hand) into
  tables of their own, and a diagram file whose hash did not change is not
  parsed again. A box is linked to a type, inline module, file, directory or
  crate by name, in code, with its strength (`exact`, `normalized`,
  `partial`) and an evidence sentence stored. A link is always inferred: no
  column can mark one verified, and every row the routes return carries
  `inferred: true`. Equal matches are narrowed to the ones nearest the
  diagram, and the evidence says how many it set aside. What the graph says
  about an arrow is computed apart from the links, from edges that leave
  code only the first box covers for code only the second covers, and reads
  `found`, `possible`, `none` or `unlinked`. An arrow with no code path is
  the diagram's claim alone and says so. `GET /api/code/diagrams`,
  `GET /api/code/diagrams/:id` (an integer row id that is never reused) and
  `GET /api/code/symbols/:id/diagrams` serve it, `GET /api/code/file` also
  serves a diagram file the index read, and the symbol panel's "In
  diagrams" section draws every row as the weaker claim.
  Semantic search (#369) is its own crate, `zorp-code-search`, so
  `zorp-code-intel` still depends on no workspace member and talks to no
  model. It embeds units the code index already found, a symbol's lines
  (capped at 60 lines and 3,000 characters) and each Markdown section, read
  back through the index's own checked paths, into `code-search.db` beside
  `code.db` (`ZORP_CODE_SEARCH_DB`), listed in `state.rs` and cleared with
  it. The embedder is `zorp-recall`'s `OllamaEmbedder` (`ZORP_EMBED_URL`,
  `ZORP_EMBED_MODEL`): loopback only, redirects and proxy off, no cloud
  fallback, and a connection-counting canary in
  `zorp-code-search/tests/search.rs`. A refresh embeds only units whose
  hash changed, moves line numbers without embedding, keeps the units of a
  file that changed since the code index read it, and starts over when the
  embedder changes. A person builds it with its own button in the Code
  view (`POST /api/code/search/index`), and `GET /api/code/search` and the
  model's `code_search` tool answer with places, each row a path, lines and
  a similarity, under a note saying they are places to look and not facts
  about what calls what. `code_search` opens the file and never creates it,
  and no tool builds it.
  The model can read the index too, through four tools behind
  `zorp-agent`'s `code` feature (`zorp-agent/src/code_tools.rs`, #363):
  `code_symbols`, `code_callers`, `code_callees` and `code_impact`. They
  open `code.db` and never create it, so with no index they say a person
  starts one. They answer only about the workspace the agent runs in, cap
  every list at 50 rows and impact at depth 3, print every link with its
  file, line and resolution, and print an unresolved one as "possibly".
  They never read the cached readings, and a test reads their source to
  say so. They are local reads, allowed without asking, and panel and
  ensemble reviewers get them. Run `cargo test -p zorp-code-intel`,
  `cargo test -p zorp-agent --features code`
  and `cargo test -p zorp-web --features code` whenever it changes, and read
  `docs/superpowers/specs/2026-12-03-code-intelligence-design.md` first. Its
  accuracy and speed are measured by `evals/code_intel/run.sh` (#371) and
  recorded in ADR 0154; it gates nothing, like `bench`.
- `zorp-search/` is zorp's own web search capability: a
  `SearchProvider` trait with two providers, Tavily and a self-hosted
  SearXNG. It depends on no other workspace member and knows nothing
  about agents or tools. `zorp-agent` exposes it as the `web_search`
  built-in behind the non-default `search` feature. It sends queries over
  the network; the only other networked built-in is `decide` (System One,
  behind `systemone`, below). `research` deliberately
  does not enable it; run `--features research,search` when you want it.
  `ZORP_SEARCH_PROVIDER` picks the provider, read in `web_search_tool()`
  and nowhere else: unset or blank means `tavily`, `searxng` means
  SearXNG, and anything else is an error that leaves the tool
  unregistered, never a fallback to the other provider. Tavily's key
  comes from `ZORP_TAVILY_API_KEY`; SearXNG takes no key and reads its
  instance from `ZORP_SEARXNG_BASE_URL`, defaulting to
  `http://localhost:8888`. None of the three ever comes from a flavor
  manifest, because a workspace file the model can write must not move
  where queries go. A local SearXNG is not a loopback capability and must
  not be described as one: it forwards every query to the engines it
  aggregates, so a search still leaves the machine and the availability
  answer still says so. `zorp-web` has its own opt-in `search` feature
  that turns the same built-in on for the browser, off by default for the
  same reason, and it reports whether the tool is really there, and which
  provider it uses, at `GET /api/capabilities`. That answer is observed
  rather than re-derived: `zorp_agent::web_search_availability` shares
  one function with the registration site for whichever provider is
  selected, and a test pins it to `tool_names()`. Run `cargo test -p
  zorp-search`, `cargo test -p zorp-agent --features search` and `cargo
  test -p zorp-web --features search` whenever any of it changes. See
  `docs/DECISIONS.md` (2026-08-21, 2026-09-18) before changing either.
- System One decision models (`zorp-agent/src/systemone.rs`, non-default
  `systemone` feature, issue #279, `docs/DECISIONS.md` 2026-11-02) are
  Ollama's `POST /v1/systemone`: a model takes a `state` plus typed questions
  (`choice`, `noul`, `score`) and returns a probability per option. It is one
  non-streaming request through `zorp::http_agent` and `zorp::send_json`, no
  new transport, under the usual retry rule. It is exposed as the `decide`
  built-in, a networked built-in gated like `web_search`, because of the one
  rule that shapes it: a probability a model returns is model-authored, so
  nothing that decides may read it (detection is code, a model only
  interprets). So it is a tool the model calls and reads back, never a gate
  whose numbers code consumes; the answers reach the transcript as a tool
  result and no detector, recall, memory or title path sees them. The endpoint
  is `ZORP_SYSTEMONE_URL` if set, else the loopback default: it does not
  inherit `ZORP_BASE_URL` or the saved chat `base_url`, because `/v1/systemone`
  is local-only and a `state` can hold a person's files, so falling back to a
  cloud chat base would POST those files to a third party. It is read from the
  environment only, never a flavor (a workspace file must not move where the
  state is sent); the model is `ZORP_SYSTEMONE_MODEL` or the
  tool's `model` arg, with no default, and decision models never appear in the
  chat picker. `doctor` reports whether Ollama answers and is 0.35 or newer
  without printing a key. The client is always compiled and tested; a live
  call against a real GGUF model and a `zorp-eval harness` TOML case are still
  open (see the ADR). Run `cargo test -p zorp-agent` and `cargo test -p
  zorp-agent --features systemone` whenever it changes.
- `zorp-skill/` is zorp's own skill capability: discovery and parsing
  for Claude Code compatible skills (`SKILL.md` in a directory, YAML
  frontmatter plus a markdown body). Like `zorp-search` it depends on no
  other workspace member and knows nothing about agents or tools.
  `zorp-agent` exposes it as the `skill` built-in, on by default, which
  reads local files only. A skill body is untrusted input: it can grant
  no tool, loosen no approval, and bypass no denylist entry, and
  `allowed-tools` in a skill's frontmatter is parsed, warned about, and
  ignored. See `docs/DECISIONS.md` (2026-08-18) before changing any of
  that. Skills are not capsules; the same entry says why both exist.
  `/api/skills` says what is installed and
  `/api/sessions/:id/skills/active` says whose instructions are in one
  conversation's context, which stop being the same answer as soon as a
  conversation is long enough to compact. The second is computed by
  `zorp-agent/src/active_skills.rs` from the plan `seed_transcript` hands
  a turn, never from anything a model wrote, and a load is recognised by
  the header `Skill::instructions` puts on a body rather than by the name
  in the call. Both routes are read-only and neither sends a body.
  The repository ships four of its own under `.claude/skills/`.
  `artifact-design` and `artifact-diagramming` say how to write the
  `.html` and `.svg` files the browser's side pane renders, and
  `landing-page` says how to write a page that leaves the pane and goes on
  a real server, including the authoring rules that make a later move to
  JSX mechanical rather than a rewrite. `react-components` makes that move:
  the same page as React components in a Vite project the person builds,
  on top of `landing-page` rather than repeating it. All four are pinned
  by `zorp-skill/tests/first_party.rs`, because a `SKILL.md` that stops
  parsing takes its skill off every surface with only a warning to say so.
  All four state the constraint that decides everything else about such a
  file: the pane serves it under a bare `Content-Security-Policy: sandbox`,
  so no script in it runs and a page written against the opposite assumption
  renders as nothing. That header does not block an external font, stylesheet
  or image, so keeping those out is a rule the skills state and nothing
  enforces, and a page that loads them previews fine while telling a third
  party who opened it.
  Which skills a model is offered depends on the model, and
  `zorp-agent/src/skill_routing.rs` decides it with a rule in code and no
  model call. A size under 14B read from the id (`qwen2.5:7b`), or a
  context window under 16,384 tokens from `ZORP_CONTEXT_TOKENS` or the
  provider listing's `context_length`, withholds `react-components` from
  the `skill` tool's index, schema and lookup. An id that encodes no size
  (`gpt-4o`, `claude-opus-5`) is offered everything, because those are
  overwhelmingly the large hosted models. `ZORP_SKILL_TIER=full` or
  `plain` overrides it either way. Discovery is unchanged and nothing is
  hidden from the person: `/api/skills` and the active route carry an
  `offer` with the rule's own sentence, the skills panel prints it beside
  the dimmed skill, and the CLI says it on stderr and under `/skills`. See
  `docs/DECISIONS.md` (2026-09-18) before changing the thresholds, the
  default for an unknown size, or the named list.
  Three surfaces now say what is installed, and all three only read.
  `zorp --skills` lists them and `zorp --skill <name> <prompt>` puts one
  skill's instructions in front of a prompt, with `/skills` and
  `/skill <name>` doing the same in that binary's stdin loop; the body goes
  in front of the user's words and never into the system prompt, because
  the system slot is the one channel the harness speaks in.
  `zorp-agent`'s chat REPL gains `/skills`, which prints the same index the
  model is shown, which is the offered set, with the rule under it when it
  withheld anything. Its `/skill <name> <prompt>` does what the browser's
  `/` picker does (ADR 0147, 0165): one zorp-authored sentence naming the skill,
  sent with `Agent::run_with_note`, which puts it on that turn's requests and
  never in the transcript, so the store, the summarizer and the next turn
  never see it; the body still
  travels only through the `skill` tool. And `zorp-web` answers `GET /api/skills` with names,
  descriptions, paths and scopes, reports a count on
  `GET /api/capabilities`, and draws a toolbar pill with a popover behind
  it. **None of those loads a skill.** There is no route that does and
  there must never be one: loading is the `skill` tool, called by the model
  when the task matches, gated exactly as every other tool call is, and
  `zorp-web/tests/skills.rs` has a test saying the routes do not exist. The
  listing carries no skill body either, so a `SKILL.md` cannot reach the
  page at all; the strings that do reach it are a file zorp did not write
  and go on through `textContent` like model output.
  Typing `/` in the browser composer picks an installed skill for one
  message (`web/src/slash-menu.ts`): the picker shows the same names and
  descriptions the pill fetched and never a body, picking writes `/name ` as
  plain text the person can see and delete, and the turn request carries a
  `skill` name the server rechecks against the registry (400 for an unknown
  one, `is_valid_skill_name` and never a path) and turns into one
  zorp-authored sentence on the seed asking the model to load it with the
  `skill` tool. It names a skill and never loads one: there is still no route
  that does, the body still travels only the one way it did, and the sentence
  reaches the model and never the store, the same mechanism and position the
  memory block uses. The 2026-09-10 decision left a composer slash command
  out because a control that pasted a body into the composer makes untrusted
  text look like the person's; this moves a name, not a body, which that
  objection does not reach. A turn that named a skill and made no
  `skill` tool call gets a "did not load" line under the answer, derived in
  code from the turn's tool events. See `docs/DECISIONS.md` (2026-11-02) and
  issue #252.
- An agent is a flavor with a description, not a new format.
  `zorp-agent/src/agents.rs` reads the same two `flavors/` directories
  `--flavor` reads, `sessions.agent` holds the name a person picked, and
  the scope is resolved at turn time so the two surfaces merge layers
  identically. It is locked once a conversation has answered; branching is
  how you change it, and a branch carries the agent. Setting it while a
  turn is running gets the same 409 delete and branch give, because the
  turn has already read the flavor it is running under. A workspace agent
  that wants privilege applies those fields only once somebody has trusted
  its content hash, and editing the file revokes that on its own, because
  the model can write into `<workspace>/.zorp/flavors/`. Three parts of
  that are load bearing. Privilege is every field that widens what a run
  can do or moves where it sends traffic: verify commands, a looser
  approval preset, a base URL, a provider. The hash covers the whole
  merged project layer, `<cwd>/.zorp/flavor.toml` as well as
  `<cwd>/.zorp/flavors/<name>.toml`, or a file written beside a trusted
  one rides in under a hash that still matches. And a preset narrows what
  a surface asks about and never loosens it, because `Decision::Allow`
  skips the approver entirely, so the browser takes the stricter of its
  own floor and what the flavor asked for. No tool picks an agent or
  trusts one; see `no_tool_picks_an_agent_or_trusts_one`. See
  `docs/DECISIONS.md` (2026-09-13).
- `zorp-agent/src/state.rs` is the one list of what zorp keeps on this
  machine: the conversation store, the search index, the input history,
  the trust file and the settings file. It is what `zorp-agent data`,
  `GET /api/data` and the browser's three clearing actions all read, so
  the two surfaces cannot disagree about what a reset means. Nothing in it
  touches a workspace file and there is no code path that can. Resetting
  settings cannot unset `ZORP_API_KEY`, because a process does not own the
  environment it was started in, and `RESET_LEAVES_THE_KEY` says so to
  whoever is about to click. No tool reaches any of it; see
  `no_tool_clears_state_or_resets_settings`.
- `zorp-recall/` is zorp's own conversation search: a loopback guard, an
  embedder that talks to a local Ollama, and a SQLite vector index over the
  conversations in `zorp-agent`'s store. It depends on `zorp-loopback` and
  nothing else in the workspace. `zorp-loopback` is the one copy of the
  guard `zorp-recall` and `zorp-voice` share, `LoopbackUrl::parse` and
  `LoopbackResolver`, and depends on no workspace member itself; each caller
  keeps its own refusal wording, its own redirect and proxy settings, and
  its own canary tests. `zorp-web` exposes it behind the non-default
  `recall` feature as three endpoints and a sidebar search box.
  One background worker sweeps at startup and every 300 seconds by default,
  configurable with `ZORP_RECALL_SWEEP_SECS`, where 0 disables automatic
  sweeps. A finished turn queues its session on that same worker. The worker
  serializes every pass, coalesces repeat session notices, runs outside server
  startup and turns, and relies on the existing fingerprint skip. It logs the
  first failure, stays quiet while it persists, and logs recovery. The Index
  button is gone, but `POST /api/recall/index` remains for tests and scripts
  that need to force a pass.
  One rule holds the whole thing up and it is not negotiable: conversation
  text goes to a loopback address or it goes nowhere. There is no remote
  embedding provider, no flag that adds one, and no fallback when the local
  model is missing, because this corpus is a person's whole history with an
  agent that reads their files. Four layers enforce it. The endpoint must
  pass `LoopbackUrl::parse`, which checks the written form and then the
  resolution. `LoopbackResolver` is the only resolver the HTTP client gets,
  it does no lookup, and it answers for one host and port. Redirects are off.
  Proxy-from-env is off. `tests/no_remote.rs` and `tests/no_proxy.rs` pin all
  of it by counting connections to a loopback canary, not by checking for an
  error, because a failed request and a request never made look the same from
  the caller's side. Run `cargo test -p zorp-web -p zorp-recall
  --features zorp-web/recall` whenever any of it changes. See
  `docs/DECISIONS.md` (2026-08-22, 2026-08-24) before changing any of that,
  especially the choice of SQLite over the LanceDB library `zorp-track`
  used to carry (since removed, 2026-11-02).
- `zorp-voice/` is zorp's own voice transcription client and runtime bootstrap
  for Qwen3-ASR 0.0.6. It depends on `zorp-loopback` and nothing else in
  the workspace. `zorp-web` exposes it behind the non-default `voice`
  feature. The status, readiness, and transcription routes exist in every
  build, and the mutating routes answer
  501 without it. Recorded voice has the same boundary as recall text: the
  endpoint passes written-form and resolution checks, the client gets a
  resolver for that host and port only, redirects are off, and proxy discovery
  is off. Tests count connections to loopback canaries. There is no cloud ASR
  provider or fallback. A person's microphone click starts setup through the
  readiness request while the browser asks for permission. Setup installs
  exactly `qwen-asr[vllm]==0.0.6` or `qwen-asr==0.0.6` in a marked virtual
  environment under the user's local data directory, refuses root, and falls
  back to the embedded Transformers server when pip cannot resolve the vLLM
  extra. The server binds only to loopback and readiness reports real create,
  install, download, load, ready, and error stages. `GET /api/voice/status`
  stays read-only. No command reaches the page.
  `ZORP_VOICE_AUTOSTART=0` disables setup and spawning. HTTPS and path-prefixed
  endpoints still need an operator-managed loopback proxy. No model tool can
  start a runtime or recording. While the microphone is open the composer
  draws a live level meter from the stream, so the page says it is listening
  through a setup that can take minutes. It reads amplitude only, keeps no
  sample and copies the audio nowhere, and a browser with no Web Audio gets an
  inert meter rather than a failed recording. While it is open the microphone
  is a stop button with a pulsing red dot and `aria-pressed`, the status line
  reads "Listening" with a ticking elapsed time, and Escape stops it the way
  the button does. The live transcript is segments: the recorder is stopped
  and restarted at a quiet moment after three seconds, or at eight regardless,
  and each finished segment goes in order, one request at a time, to the same
  `/api/voice/transcribe` route, its text joining a preview line under the
  composer that is one text node set through `textContent`; a failed segment
  leaves `[unclear]` and the recording goes on. On stop the joined text lands
  in the composer as a transcript always did. The Mac app does it the other
  way, because its recorder holds the raw samples: `VoiceRecorder` sends the
  audio since the last kept stretch about once a second, one request at a
  time, and each answer replaces the previous guess shown under the composer,
  so words appear as they are spoken and get corrected as context arrives. A
  stretch is kept at the first pause after four seconds or at fifteen
  regardless, which bounds every request, and on stop the rest is sent once
  more and the whole text lands in the composer. See `docs/DECISIONS.md`
  (2026-09-03). A transcript is untrusted
  editable composer text. It grants no tool, changes no approval, bypasses no
  denylist, and is never sent automatically. Run `cargo test -p zorp-web
  --features voice` and `cargo test -p zorp-voice` whenever it changes. See
  `docs/DECISIONS.md` (2026-08-24) first.
- Text to speech is the other half of voice: `zorp-voice`'s `OllamaSpeech`
  speaks text through a local Ollama server's OpenAI-compatible
  `POST /v1/audio/speech` with the `phonon` model, and lists a model's voices
  from `POST /api/show`. `zorp-web` exposes it behind the same non-default
  `voice` feature at `GET /api/speech/status`, `GET /api/speech/voices`,
  `POST /api/speech/chunks` and `POST /api/speech`, registered in every build
  and answering 501 without it, the way the voice routes do. The browser gets
  a speaker button under every answer, a read-aloud toggle, and model and
  voice pickers in Settings; the TTS model and voice are saved in `config.rs`,
  resolved like the chat model. Three rules are not negotiable. The text goes
  to a loopback address or nowhere, the same boundary as recorded audio and
  recall (`zorp-loopback`, redirects off, proxy off, no cloud fallback), and a
  connection-counting canary in `zorp-voice/tests/no_remote.rs` proves it.
  Speaking is something a person turns on: no tool starts or stops it, and the
  speaker button and read-aloud toggle are the only starts. And spoken text is
  only ever the rendered answer, taken from the live streaming path so
  reopening a conversation does not read its history aloud. The TTS model is a
  setting, not a hardcoded `phonon`, and long text is split on sentence
  boundaries under the per-request limit by the one chunker,
  `zorp_voice::chunk_for_speech`, exposed at `/api/speech/chunks`. Run `cargo
  test -p zorp-voice` and `cargo test -p zorp-web --features voice` whenever it
  changes. The Mac app routes and a fully hands-free speaking mode are
  follow-ups. See `docs/DECISIONS.md` (2026-10-27).
- `memory` (`zorp-web/src/memory.rs`, non-default `memory` feature, which
  turns on `recall`) is the second way that index gets read: not into the
  sidebar, into a live turn. Every finished turn indexes its own session, so
  every conversation feeds the memory without a button press, and a turn
  that asks for it gets earlier conversations quoted into its transcript.
  Four things are not negotiable. The unit is a verbatim message and there
  is no other kind: no model is asked to read the corpus and write down what
  it learned, so there is no claim table and no stored sentence a model
  composed, because that is the shape in which the agent's guesses become
  its own evidence. An assistant line is model-authored text and is labelled
  as such everywhere it surfaces. Recalled text is data: it sits inside a
  fence whose marker carries a per-turn nonce, under the same boundary
  sentence `zorp-skill` puts under a skill body, in a `user` message and
  never the system prompt, and it grants no tool, loosens no approval and
  bypasses no denylist entry. And the block is appended to the seed, so it
  reaches the model and never the store; persisted, it would be re-embedded
  and recalled next turn, which is the tail-eating this whole design avoids.
  Retrieval is per message and off by default, and the model cannot ask for
  it. Run `cargo test -p zorp-web --features memory` whenever any of it
  changes. See `docs/DECISIONS.md` (2026-08-22) first.
- Dreaming mode (`zorp-agent/src/dream/`, the `suggestions` table in
  `zorp-agent/src/session.rs`) looks over how a person has worked and comes
  back with suggestions: a flavor for a request they keep making, a project
  for threads about one topic, a saved fix for a command that keeps failing.
  It is built around the one rule the whole repo is (ADR 0063, 0144): zorp
  stores no sentence a model composed about the person, because the agent's
  guesses must never become its own evidence. Four things are not negotiable.
  Detection is code: the detectors in `dream/detectors.rs` run over
  code-derived columns (the verbatim first message, project membership, the
  code-derived status of the commands a conversation ran) and return evidence
  rows, never prose, the same split `critique` and the aryabhatta detectors
  use. The model only words a pattern, and even that is optional: the default
  `TemplatePhraser` uses no model, and a model-backed `Phraser` frames the
  evidence inside the fenced, nonce-marked `user` block `phrase_prompt` builds,
  the shape `memory` and `title` use. A suggestion is a proposal: it is shown
  with links to the exact conversations and does nothing until a person accepts
  it; accepting creates an ordinary object through the same path a person uses
  (an unfiled cluster becomes a project, a recurring request or repeated
  failure becomes a flavor that is untrusted until trusted, ADR 0123), and a
  dismissed one's signature blocks the same pattern from being raised again.
  And a suggestion never reaches `messages`, `task`, the recall index or the
  memory block: it lives in its own `suggestions` table (kind, evidence ids,
  model-authored wording, state `new`/`accepted`/`dismissed`), the way
  `display_title` is kept from `task` (ADR 0069), and
  `zorp-agent/tests/dream_isolation.rs` pins that the wording never lands in
  any of them. It is local and off by default: the CLI `zorp-agent dreams`
  (`run`, `accept`, `dismiss`) and the browser's "While you were away" card
  (`web/src/dreams.ts`, `GET /api/dreams`, `POST /api/dreams/run` and
  `/api/dreams/:id/{accept,dismiss}`, in every build) run a pass by hand, and
  the background worker beside the recall sweep runs only when `ZORP_DREAM` is
  set (`ZORP_DREAM_SWEEP_SECS` for the interval). No model tool turns it on,
  runs a pass, or acts on a suggestion; `no_tool_starts_a_dream_pass` in
  `zorp-agent/src/agent.rs` says so, and it is listed in
  `zorp-agent/src/state.rs` so it can be seen and cleared. See
  `docs/DECISIONS.md` (2026-10-27) before changing any of it.
- Projects (`projects` in the session store, `sessions.project_id`,
  `/api/projects` and `PUT /api/sessions/:id/project`) group conversations
  in the sidebar and scope what they read. A project is a name a person
  typed and a nullable column on the session row: nothing about a
  conversation changes when it joins one, and no model names, picks, or
  reads a project. Three things are not negotiable. Deleting a project
  unfiles its conversations and deletes none of them, in one transaction,
  which is why the sidebar's delete control asks nothing. The label is
  copied into the recall index as one more column on `conversations`, so
  `GET /api/recall/search?project=` narrows the same scan rather than
  reading a second index file, and it is part of the feed's fingerprint,
  because a conversation that moved has not changed a word and a skip would
  leave the index saying it is where it was. And a turn in a project reads
  only that project's conversations for memory, with no fallback to
  everything: a project is what the person chose as the context, and the
  turn runs with no block and says so rather than quietly widening a scope
  somebody set. A conversation in no project reads everything, as it always
  did. `sessions.task` is untouched by all of it. See
  `docs/DECISIONS.md` (2026-09-09).
- `title` (`zorp-agent/src/title.rs`) is a conversation's short name: one
  model call per conversation, made after the first turn has both a
  question and an answer, on by default and off with
  `ZORP_SESSION_TITLES=0`. It is in `zorp-agent` because both surfaces
  write the column. It used to be in `zorp-web`, which meant a conversation
  started in the terminal never got a name, including later in the browser
  sidebar, where it showed its raw first message forever. `zorp-web` keeps
  only the part that resolves a model out of its saved settings and puts
  the answer on the event stream, the same split `compaction.rs` uses, and
  the project-name path reads the moved `scrub` so there is one set of
  character rules rather than two that drift. Three things are not negotiable. It writes to
  `sessions.display_title` and never to `sessions.task`, because `task`
  is the verbatim first message and `recall::index_one` reads it into the
  search index while `memory::block` quotes that title into a later turn
  and tells the model to cite it; a generated summary in `task` is the
  agent's own sentence coming back as evidence. Both halves of the
  material handed to the call are untrusted, so they are fenced under a
  boundary sentence with a per-call marker, the same shape `zorp-skill`
  and `memory` use. And whatever comes back is clamped in code on the one
  path to the column: one line, one short noun phrase, control and
  bidirectional characters stripped. Every failure writes nothing and
  leaves the first message showing. The sidebar catches up on the
  existing event stream via a `session_title` frame, and the browser puts
  it on the page through `textContent`. See `docs/DECISIONS.md`
  (2026-08-22) before changing any of it.
- The browser and the terminal share one session store, so `zorp-agent
  sessions` lists conversations from both, newest first,
  `zorp-agent resume` with no id continues the most recent one, and
  `zorp-agent rm` and `zorp-agent branch` reach `Store::delete_session` and
  `Store::branch_session`, which the browser was the only caller of. `rm`
  asks before it destroys anything unless `--yes` is passed, and `/branch
  [n]` does the same job from inside the chat REPL, defaulting to the most
  recent answer because a terminal has no answers on screen to click.
  Both read `sessions.status` first and refuse a conversation recorded as
  running, naming what they read, with `--force` to get past it. That
  column is worth exactly what the writes behind it are worth: `zorp-web`
  now writes the closing status where it wrote none before, which is what
  makes it mean anything, and a process killed mid-turn still leaves a
  stale `running` behind, which is why the refusal is one `--force` clears
  rather than a wall.
  `zorp-agent/src/sessions.rs` is the part with rules in it: a name is
  `display_title` when something wrote one and the first line of the
  verbatim `task` otherwise, never the other way round, and it is scrubbed
  of control and bidirectional characters before it reaches a line, because
  an override in a listing reorders every row drawn after it and that is
  how one conversation impersonates another in a list somebody is picking
  from. `resume` takes a unique id prefix the way git takes a short sha. An
  ambiguous prefix prints the candidates and exits non-zero rather than
  guessing: the wrong guess drops somebody into a stranger's thread and the
  transcript that follows reads perfectly plausibly.
- Projects reach the terminal too: `zorp-agent projects`, `projects new`,
  `projects rm`, `sessions --project <id or name>`, and `/project` in the
  chat REPL. A project is a label and nothing else, so `projects rm` says
  in its own output how many conversations it kept, because that is the
  thing a person is afraid of and it is the thing that does not happen. A
  name goes through the same `title::scrub` and the same 80 character limit
  the browser applies, from the same function rather than a second copy: an
  override in a listing reorders every row drawn after it. A project can be
  named by id, id prefix or name, since a person reading a listing has the
  name in front of them. See `docs/DECISIONS.md` (2026-09-09).
- Steering (`POST /api/sessions/:id/steer`, `Agent::with_steer`, ADR 0171)
  sends a message into the turn that is running. Control+Enter in the
  browser composer sends what is typed and everything queued; plain Enter
  still queues for after the turn. The agent loop empties the inbox at the
  top of a step and nowhere else, never between a reply's tool calls and
  their results, and appends each entry as an ordinary user message, word
  for word. A 202 means waiting, not taken: the `steered` event says a
  message went in, the browser keeps it queued until then, and a turn that
  ends first leaves it to go out as the next turn. Only a turn started by
  `spawn_turn` has an inbox, so a panel and an investigate run answer 409,
  and no tool reaches it. The Mac app and the terminal do not send steers
  yet. Run `cargo test -p zorp-web --test steer` and the `web/` commands
  whenever it changes. See `docs/DECISIONS.md` (2026-12-23).
- Attachments (`zorp-web/src/attachments.rs`, ADR 0177) are files a person
  sends with a message. The turn body's `attachments` carries `{name, data}`
  in base64, up to 10 files, 20 MB each and 50 MB together, and the server
  saves them under `<workspace>/scratch/attachments`. The client never names
  a path. Each file is a `ContentPart::File` in the message, stored in
  `message_attachments`; the line that tells the model its path is made when
  a request is built, so `messages.content` and `sessions.task` stay the
  person's words and recall never quotes a sentence zorp wrote. An image,
  sniffed from its bytes, is also an image part
  (`zorp-agent/src/image_input.rs`). A provider that refuses images is asked
  once more without them, in the terminal too. An attachment grants no tool
  and loosens no approval, and no tool attaches one. Run `cargo test -p
  zorp-web attachments`, the `web/` commands and `swift test` whenever it
  changes.
- Branching (`POST /api/sessions/:id/branch`, `Store::branch_session`)
  copies a chat's stored messages up to and including its Nth answer into
  a new session, named by ordinal because the browser counts answers as
  it draws them on both the replay and the live path; the Branch button
  sits next to Copy under every answer. The session row is copied
  verbatim and `task` stays the verbatim first message for the reason the
  `title` bullet gives; file changes are not copied, and a running turn
  gets the same 409 as delete. See `docs/DECISIONS.md` (2026-09-05).
- The tool line's phrase in the browser is the model's own `description`
  argument on its shell call, written in the same call and never asked
  for on its own. The agent hands it to the renderer through
  `Renderer::tool_described`, which the CLI ignores on purpose, and
  `web/src/activity-line.ts` draws it through `textContent` after a clamp
  in code, labelled as model text; a call with none gets the phrase the
  code table computes from the command. The verbatim command stays one
  click under the line, because a description can be wrong.
  `RepeatGuard` fingerprints a call without its `description`, so wording
  cannot hide a repeat. Its first trip in a run sends the model one
  correction and the second ends the run, and a reply whose whole text is
  a call to a registered tool is run as one (ADR 0162). `FailureGuard`
  shares that one correction and that stop: it trips on four failed calls
  in a row by one tool on one target (a patched file, a command's first
  word, a `path`) with no file change, and it reads failure from the
  summaries the shell and `apply_patch` write, so change those and its
  tests together. The phrase survives reopen because it is in the
  stored call's arguments, and `get_session` replays stored tool calls as
  `tool` entries with a status derived from the stored result in code.
  Recall and memory never read `tool_calls`, which is what keeps it out
  of the evidence. The line carries its result as colour and never as a
  word: exactly one of `activity-ok`, `activity-fail` or
  `activity-running` sits on the `.activity-line`, the status text is in
  the line's `title` and under the command in the details, and
  `stateForStatus` in `activity-line.ts` is the one mapping.
  `Renderer::tool_starting` fires from `Agent::run_tool`, after approval
  and before `dispatch`, so a denied call never draws as running; the
  browser appends a running line on the `tool_started` frame and settles
  it in place on the `tool` frame with the same name. Run `cargo test
  --workspace` and the three `web/` commands whenever any of it changes.
  See `docs/DECISIONS.md` (2026-09-04, 2026-09-05).
- `zorp-web` works in a workspace a person chooses, and in no directory
  at all until they have: `--workspace`, then `ZORP_WORKSPACE`, then the
  path saved in the settings file, and never a fallback to the directory
  the server was started in, which is how zorp's own checkout filled up
  with the agent's rendered PDFs. With none of the three set the server
  starts, serves the UI, says so on stderr, and answers a turn, a panel or
  an investigate run with 409 and the exact body `no workspace chosen`.
  `zorp-web/src/workspace.rs` checks every path the same way wherever it
  came from, the path is persisted in the settings file while the API key
  still is not (a path is not a secret), and `<workspace>/scratch` is
  where generated files go, which the turn's system prompt says in one
  sentence. `GET /api/workspace/browse` lists directory names so somebody
  can pick one without typing a path: no file names, no contents, and no
  more exposed than the shell the agent already runs, which is why a
  non-loopback bind still needs a token. See `docs/DECISIONS.md`
  (2026-09-05).
- `zorp-train/` is **RL Studio** (renamed from Developer Mode, ADR 0143):
  dataset manifests, a BPE
  tokenizer trainer, Qwen style architecture recipes with a parameter
  calculator, a pretraining loop on Apple Metal through MLX, and a model
  registry that serves a finished checkpoint back on loopback so "Open in
  Zorp" puts a model you trained into the model picker. It supervises an
  isolated Python environment at `~/.zorp/training-env` and talks to it over
  stdout as JSON lines. `zorp-web` exposes it behind the non-default
  `train` feature at `/api/dev/*` (the prefix is kept through the rename),
  token gated like every other route, and
  `web/src/developer-mode.ts` draws the tabs.
  Three things are not negotiable. A run trains on a real corpus or it says
  it did not: `tokenizer_dir` and `dataset_path` are optional, the supervisor
  forwards them exactly as given and guesses nothing, and with either missing
  the Python side trains on synthetic tokens and names which of the two in
  its init event. That report has to reach the page to be worth anything:
  `TrainEvent::Init` carries `data`, `corpus_tokens` and `dropped_tokens`,
  and the Pretrain tab draws them as a Training Data metric. Serde drops
  unknown fields by default, so those three parsed fine and were silently
  thrown away until the enum named them, which left the browser drawing a
  loss curve with nothing saying what made it. The test that fails if they
  go again is in `zorp-train/tests/manifest.rs`, and it also pins the case
  where a run reported nothing: that reads as "Not reported" and never as
  synthetic. A loss curve over noise looks exactly like a loss curve over
  text, and an earlier draft resolved those paths relative to the process's
  working directory, which made the corpus depend on where the server was
  started. A sample is what the model produced or there is no sample event;
  the placeholder sentence that used to be emitted was indistinguishable on
  the page from a model that had learned to write it.
  And a token id at or past the recipe's `vocab_size` is dropped rather than
  clamped, because clamping trains on a token the text did not contain.
  A checkpoint id on `POST /api/dev/models/:id/serve` is looked up in the
  registry and never joined onto a path, because serving starts a process
  pointed at the directory the id names: `ModelRegistry::resolve_checkpoint`
  answers only with a directory `list_checkpoints` found, so `../` cannot
  walk out of the models directory and an absolute id cannot skip it.
  Nothing here is reachable by a model: no tool starts a run, trains a
  tokenizer, or serves a checkpoint, and
  `no_tool_trains_a_model_or_serves_a_checkpoint` in `zorp-agent/src/agent.rs`
  is what says so. See `docs/DECISIONS.md` (2026-09-19)
  and `docs/superpowers/plans/2026-09-14-zorp-developer-mode-pretraining.md`.
  RL Studio's **Specialize** (ADR 0158, `zorp_train::specialize`,
  `zorp-web/src/specialize.rs`, `python/specialize_*.py`) takes a file and a
  goal to a tuned model through stages each gated on the files before it
  (`missing_for`): group-disjoint stratified split, base and tuned scored on
  one hashed test file, the tuned model kept only if it scores no lower. The
  chat model only proposes the plan; `check_plan` and `audit` (numbers in its
  note must appear in session files) check it, and a person approves.
  RL Studio adds fine-tuning and a feedback loop on top (ADR 0143,
  `docs/superpowers/specs/2026-10-27-rl-studio-design.md`). A fine-tune round
  (LoRA, SFT or DPO through `mlx-lm`, `mlx_finetune.py`) trains on a dataset
  built from a work log, on the same event stream and the same "what did this
  train on" report; an empty build is refused, never run on nothing. The
  feedback signal is the person's or code's and never the model grading
  itself (ADR 0063): a person's thumbs, a "better answer" they typed, and
  tool status derived in code. Those are recorded in a new `rl_work_log`
  table in the session store, which **nothing reads as evidence**, not
  `recall::index_one`, the memory block, titling or branching, and which is
  cleared with the conversations (`state.rs`).
  `zorp_agent::rl_dataset::build` turns the log into an SFT set and a
  preference set in code (a thumbs-down with no edit produces nothing,
  because it says the answer was wrong, not what the right one was). The new
  routes `/api/dev/worklog*`, `/api/dev/dataset/preview` and
  `/api/dev/finetune/start` are behind the same `train` feature, the
  per-answer feedback controls are gated on the `rl_studio` capability, and
  no tool reaches any of it. The Mac app calls the work log and
  `finetune/start` routes. It does not call `dataset/preview`.
  Fine-tune execution needs Apple Silicon, so its Rust plumbing is tested at
  the manifest level and the run itself is verified on Metal. Run `cargo test
  -p zorp-train` and `cargo test -p zorp-web --features train` whenever it
  changes. `python/ollama_weights.py` (ADR 0181) changes a model Ollama
  serves in place: `link` exposes its blobs to MLX, `merge` adds a LoRA into
  its BF16 tensors and `import` swaps in the tensors a fine-tuned checkpoint
  changed, each writing a new manifest that reuses every other blob byte for
  byte. Only BF16 tensors of unchanged shape may change, so quantized
  experts are never requantized, and nothing is deleted.
  `python/inkling2_train.py` makes mlx-vlm's Inkling 2 trainable; memory,
  not code, is what stops a 64 GB Mac training it. Run
  `python -m pytest zorp-train/python/test_ollama_weights.py` (numpy and
  pytest) whenever it changes.
- The Assistant (`zorp-agent/src/assistant.rs`, `zorp-web/src/assistant.rs`,
  the Mac app's Assistant mode, ADR 0159) is one long conversation on the
  fixed session id `assistant`, left out of the sidebar, with a task list,
  scheduled jobs and pings kept in `assistant.json` beside the session store.
  Only that thread gets the `tasks` tool (allowed) and the `schedule` tool
  (Ask under every preset, except `list`), so a person approves every job,
  in Auto mode too: the safety reviewer never clears a `schedule` call. A
  30 second loop in `zorp-web` starts a due job as an ordinary turn through
  `spawn_turn`, under the same policy and approver as a typed message: it
  never interleaves with a running turn, collapses missed slots into one run,
  skips with a ping when no workspace is chosen, and labels its message as a
  scheduled job because the prompt may be model-written. Reminders ping and
  run no model. `GET /api/assistant`, `DELETE /api/assistant/jobs/:id` and
  `PUT`/`DELETE /api/assistant/tasks/:id` serve the tab, which polls and turns
  new pings into notifications. Jobs run only while the app is open. The
  same `GET` carries `summary`, a running summary of the thread
  (`zorp-agent/src/summary.rs`, ADR 0178): after a turn ends, once about 500
  tokens of new conversation have built up, one model call folds the old
  summary and the new messages into a new one. It is for the person only. It
  is kept in columns on `sessions` and never in `messages`, no turn is seeded
  with it, and a failed call keeps the old one. Run
  `cargo test -p zorp-agent` and `cargo test -p zorp-web --test assistant
  --test assistant_summary` whenever it changes.
- `zorp-model-pkg/`, `zorp-runtime/` and `zorp-core/` are the on-device model
  platform (ADR 0155), consumed by the native apps in
  [`aviskaar/zorp-apps`](https://github.com/aviskaar/zorp-apps). The apps hold
  UI and OS glue only; everything else goes through `zorp-core`, the one
  UniFFI surface (`install`, `rollback`, `apply_revocations`, `active_version`, `installed`, `available`, `get_model`,
  `classify`). `zorp-model-pkg` verifies and installs signed packages: a pinned
  root key certifies a release key, which signs manifests and revocation lists
  over RFC 8785 canonical JSON, each with its own domain prefix so one kind of
  document cannot be replayed as another. It checks hashes on a private copy,
  refuses same or older versions, keeps one previous version for rollback, and
  refuses a stale revocation list. `zorp-runtime` is the `Encoder` (the
  manifest's token framing, then truncation) and the ONNX Runtime `Classifier`.
  The manifest schema and fixtures live in `spec/manifest/v1/`, and
  `zorp-model-pkg/tests/spec_fixtures.rs` makes the Rust parser and the JSON
  Schema agree on them. Three things are not negotiable. A package is verified
  after it is copied, never before, so changing the staged files cannot change
  what is installed. Token ids must equal the Python tokenizer's exactly
  (`zorp-runtime/tests/parity.rs`), and the `tokenizers` crate stays pinned to
  the Python 0.23 line it was fixtured against. And no signing key is ever
  generated or held by CI: `zorp-pkg` reads seed files for throwaway keys only,
  and the production root belongs on a hardware token. The models side is
  `pkg/zorp_arch` in `aviskaar/models`: a PyTorch reference of the decoder,
  ONNX export, and `zorp_arch.package`, which refuses to write a manifest when
  the export drifts from the reference. Run `cargo test -p zorp-model-pkg -p
  zorp-runtime -p zorp-core` whenever any of it changes; set
  `ZORP_TEST_PACKAGE` to a built package to include the model tests.
- `erbga/` is a standalone, zero-dependency implementation of published
  prior work (Rao, Janikow, Bhatia, Climer, MWAIS 2018): a genetic
  algorithm for graph community detection, validated against that work's
  four benchmarks. It knows nothing about zorp. The dependency points
  from `zorp-track` to `erbga` and never the other way, as the search
  layer bullet above describes. It came out of a design that was then
  rejected (`docs/DECISIONS.md`, 2026-08-15) and is kept on its own
  terms as a validated artifact. The four benchmarks certify ERBGA on
  graphs and nothing else: a consumer reusing only its
  representation-agnostic scaffolding is running a new algorithm and
  needs its own validation.
- `reference/` is gitignored, local-only material (e.g. AI-Scientist-v2)
  used for design inspiration. Never copy code from it into tracked files;
  its license doesn't permit redistribution under zorp's terms. Read it
  for ideas, then implement independently.
- `docs/superpowers/specs/` holds zorp's own design docs from brainstorming
  sessions. `docs/upstream-quecto/` holds quecto's historical specs, plans,
  and changelog. Read those for context, but don't edit them; they're a
  record of the past, not of zorp.
- `docs/decisions/` is the product and architecture decision log, one ADR
  per file (MADR layout, see its `README.md`). Add a short record whenever a
  real decision gets made (not every change; use judgment), and check it
  before re-deriving a decision that's already there. `docs/DECISIONS.md`
  is only a date-to-record table, so a citation like "`docs/DECISIONS.md`
  (2026-09-05)" still resolves.
- `docs/superpowers/specs/` holds the approved designs, one per
  capability. Check the relevant spec before assuming what zorp's
  capabilities are called or what they cover; both have changed at least
  once already. There is no separate architecture index; there was one and
  it drifted, see `docs/DECISIONS.md` (2026-08-20).
- `zorp-eval` has three parts and only one of them gates. `compat` spawns
  the agent against a live provider and grades what it left behind, which
  answers a question about models: a recent nine task run lost four tasks
  to upstream 404s, so it can never gate a merge. `harness` runs the real
  `zorp-agent` binary against a scripted provider on loopback, and the
  `harness` continuous integration job gates every pull request on it. A
  case is a TOML file in `zorp-eval/evals/harness/`, read by
  `zorp-eval/src/harness/case.rs`, and `zorp-stub/` is the scripted
  provider, lifted out of `zorp-agent/tests/sse_stub/` so the transport
  tests and the suite serve the same bytes. Run it with
  `cargo run -p zorp-eval -- harness --cases zorp-eval/evals/harness
  --agent-binary target/debug/zorp-agent` after
  `cargo build -p zorp-agent`. What belongs there is the layer below the
  `Model` trait: the HTTP client, the streaming parser, the retry bound,
  the read timeout, and the store on disk once the process is gone.
  Everything above it is cheaper as an in-process test in
  `zorp-agent/src/agent.rs`, which already drives a scripted model
  through the run loop about eighty times. Three things are not
  negotiable. An unknown field in a case is an error, because a
  misspelled expectation that is quietly dropped is a case that passes
  having checked nothing. An empty case directory is an error, for the
  same reason. And every inherited `ZORP_` variable is cleared before a
  case sets its own, because a connection count means nothing if the
  developer's shell gets to choose the retry bound. Break a new case on
  purpose and watch it fail before committing it. The catalogue of cases
  worth writing is
  `docs/superpowers/specs/2026-09-05-harness-eval-catalogue.md`, and it
  names what is already proved at a cheaper level so nobody writes it
  twice. See `docs/DECISIONS.md` (2026-09-05).
- `bench` is the third part of `zorp-eval`: live models, real network,
  scored on public benchmarks (MMLU, MMLU-Pro, GPQA, TruthfulQA mc1,
  GSM8K), one table across the runtimes in a manifest.
  `cargo run -p zorp-eval -- bench --manifest <m.yaml> --cases
  zorp-eval/evals/bench`. It is not `harness`, whose name means the
  scripted provider on loopback; its code is `zorp-eval/src/bench/`. It
  reads the manifest `compat` reads (a bench-only manifest leaves out
  `contracts`, and `compat` refuses one without it) and writes each item
  as a `runs` row, with `passed` NULL when there was nothing to grade, plus
  a `bench_results` row keyed by the same `run_id`, so the table is a
  query over the runner's database and not a second store. One rule
  decides everything else and it is not negotiable: a measurement that did
  not happen is not a zero. Every item ends correct, incorrect or
  unevaluable, and an unreachable endpoint, a timeout, a rate limit that
  outlasted the retry bound, an HTTP or in-stream error, a truncated
  stream, a reply cut off at the token limit, a filter refusal or an empty
  reply is unevaluable, never scored, and counted in its own column beside
  attempted and scored, with a row that scored nothing reading n/a. A
  reply that arrived and commits to no readable answer is scored as wrong
  and counted as `unparsed`. Cells come from code-derived columns only, the
  rule `evals/harbor/ensemble_report.py` lives under, and the table carries
  its contamination caveat in text. The same three rules as `harness`
  hold: an unknown field in a case is an error, an empty case directory is
  an error, and every inherited `ZORP_` variable is cleared from the
  process before the first request, with a case stating its timeout and
  retry bound as fields. Requests still go through `zorp::http_agent` and
  `zorp::send_json_retrying`; the case's `timeout_secs` is a deadline on
  each request and `zorp::Retrying::with_policy` carries its retry bound,
  so no second agent and no second copy of the retry rules. Datasets are never vendored: they are fetched once
  from the Hugging Face datasets server into `ZORP_BENCH_CACHE` or the
  user's cache directory. GPQA is gated and is never downloaded; a case
  points at a local CSV, a path inside this repository is refused, and its
  text and replies stay out of the database (`gpqa.toml.example`). Tests
  use invented fixtures in `zorp-eval/tests/fixtures/bench/` and the
  `zorp-stub` provider, never a real dataset or the network. It gates
  nothing and no merge-gating job runs it, for the reason `compat` does
  not. Perplexity, memory and active-parameter counts need local weights
  and are a separate piece of work (#259). Their table,
  `bench_local_results` in `zorp-eval/src/bench/local.rs`, exists and has
  no writer yet, and SQLite itself refuses a measured row with no value or
  an unevaluable row with one. Code-execution benchmarks are not there
  yet. See `docs/DECISIONS.md` (2026-09-18).
- `cargo build --workspace` and `cargo test --workspace` before considering
  Rust changes done. The tree is `cargo fmt` clean and CI gates on it, so
  run `cargo fmt --all` before committing.
- Windows is a release target. `zorp-agent/src/sandbox/group.rs` is the one
  platform specific piece: commands run under Git for Windows' `sh.exe`
  (`ZORP_SH`, then `PATH`, then the installer's locations, never WSL) inside a
  job object, where Unix uses `/bin/sh` inside a process group, and
  `ProcessGroup` is the type both go through. Git Bash rather than PowerShell
  because the `run_command` denylist reads POSIX syntax, and a second command
  language would need a second denylist. The `windows` CI job builds the
  shipped binaries and runs the sandbox's tests, not the whole suite. See
  `docs/DECISIONS.md` (2026-10-26).
- A run can wrap every shell command in
  [`srt`](https://github.com/anthropics/sandbox-runtime) (`zorp-agent/src/sandbox/srt.rs`),
  chosen by `SandboxMode`: `off` (the default, unchanged), `workspace` (writes
  only to the workspace and its `scratch`, reads allowed except credential
  stores, no network), `build` (`workspace` plus a network allowlist of
  crates.io, npm, PyPI and GitHub) and `read-only` (no writes, no network, for
  panel and ensemble reviewers). The mode is resolved through the config chain,
  `--sandbox`, then `ZORP_SANDBOX`, then the flavor, then the saved setting,
  then off, and threaded onto the agent with `with_sandbox_mode`. Four things
  are not negotiable. `ProcessGroup` stays the one platform-specific type:
  `srt` is wrapped inside the group as `srt --settings <file> -- <shell> -c
  <cmd>`, and the timeout, cancel, capture and kill are unchanged. A mode
  narrows and never loosens: the `srt` settings are generated in code per run
  and never read from a file the model can write, and a flavor's `sandbox`
  field is privileged whenever it is set to anything looser than the strictest
  mode (`read-only`), gated behind the same content-hash trust as `base_url`
  and `provider` (ADR 0123). Asked for and missing is loud: a mode other than
  off with `srt`, `bwrap` (Linux) or `ripgrep` missing refuses the command
  rather than running it unsandboxed, and `doctor` and `GET /api/capabilities`
  report it by running the real binaries. And the network is denied by default
  so the agent cannot reach zorp-web's loopback from the sandbox (ADR 0053),
  which `build` keeps true by allowing only the named registries. The DMG does
  not bundle `srt`, and the Mac app has no control for the sandbox mode. See
  `docs/DECISIONS.md` (2026-10-27).
- `zorp::http_agent` is the one HTTP agent for model traffic and the one
  place timeouts are set: 30 seconds to connect, `ZORP_HTTP_TIMEOUT_SECS`
  to read, defaulting to 900. Anything in the workspace that talks to a
  model endpoint goes through it. It was private once and the streaming
  path reached for `ureq::agent()` instead, which has no timeouts at all,
  so every real model call ran unbounded and one of them sat on an
  established socket for 3 hours 18 minutes. `timeout_read` is per read,
  which on a streamed body makes it an idle timeout: it bounds silence,
  never the length of an answer. Do not add a second variable for the
  streaming path. `zorp-recall`, `zorp-search`, `zorp-mcp` and
  `zorp-web`'s settings probes each build their own agent on purpose and
  each sets its own timeouts; `zorp-recall`'s in particular carries the
  loopback resolver and must not be replaced by this one. See
  `docs/DECISIONS.md` (2026-08-22) before changing any of it.
- An agent loop multiplies that bound and the default is picked with the
  multiplication in mind. One attempt is up to 40 model calls and any one
  of them exceeding the bound kills the attempt, so a per-request stall
  rate of `p` leaves `(1 - p)^40` attempts alive: one request in twenty
  stalling loses seven attempts in eight. At 180 seconds a 300 attempt
  calibration run produced 9 usable forecasts; before any bound existed
  the same corpus produced 76 from 123. Two things follow and neither is
  negotiable. Exceeding the bound is loud: `stream_sse` names the timeout
  and `ZORP_HTTP_TIMEOUT_SECS` whatever ureq called the underlying error,
  because on a chunked body ureq reports a read timeout as "Error while
  decoding chunks" and a log full of those says nothing. And a stream that
  ends before the provider says it has finished, no `[DONE]` and no
  `finish_reason`, is an error and not a short answer, because a truncated
  answer that returns `Ok` is indistinguishable from a model that replied
  badly and that is how a nine hour run was misread twice. A reply with no
  tool calls whose `finish_reason` is `length` is the same thing with the
  provider saying so, and the loop ends it as an error rather than returning
  the cut-off text as an answer; see `docs/DECISIONS.md` (2026-09-03). See
  `docs/DECISIONS.md` (2026-08-23) before changing either.
- A 429, a 502 or a 503 is retried and nothing else is. `zorp::Retrying`
  is the one place the bound is counted: `zorp::send_json` uses it for a
  status, and `zorp_raw` and `stream_sse` carry the same one across a 200
  whose body turns out to be an error object, so there is one copy of the
  backoff and one count of sends. The streaming path used to keep its own
  copy of the core's error handling, which is how it went months with no
  timeout at all. The bound is two sided, `ZORP_RETRY_ATTEMPTS` sends in
  total (4) and `ZORP_RETRY_BUDGET_SECS` of added waiting (30), and both
  numbers are picked for the person watching a browser rather than for a
  batch run. A `Retry-After` is waited out in full, with jitter on top and
  never inside, and one that will not fit the budget ends the retrying
  rather than being clamped. Three things are not negotiable. Nothing is
  retried once a payload has reached the caller, because a second send
  would replay the start of one answer over the middle of another. The
  line is the first payload handed up and not the status line: a `data:`
  event carrying a top-level `error` object, which is how OpenRouter
  reports an overloaded upstream inside an HTTP 200, is named with its
  code and message, never handed up as a payload, and retried while no
  delta has reached the caller; the same event after a delta is named and
  not retried, and `retry_rate_limit.rs` counts connections to prove
  both. 400 and 401 are never retried, inside a stream or outside one,
  because a slow misconfiguration reads like a network problem. A 404 is
  the same unless its error body names an upstream provider, in
  `metadata.provider_name` or at the top of the chunk, in which case it
  is a gateway relaying an
  upstream that failed rather than our wrong URL or model id, and it is
  retried on the status line or inside a 200 stream alike, while no delta
  has reached the caller. A free OpenRouter model (`openrouter/free` or a
  `:free` one) that is rate limited, by a 429 or by an upstream error whose
  `previous_errors` hold one, is waited for on the streaming path for up to
  `FREE_RETRY_BUDGET_SECS` (300) per model call. Each wait is a `notice` the
  person sees and Stop ends it, both variables still override it, and a
  buffered call never does it, because nobody could see or stop it. See
  ADR 0179. And
  every retry says so on stderr, for the same reason the bound above is
  loud. It came from a 250 crate calibration run losing 25 of its first
  48 attempts to one 429 whose own body said "Please retry shortly", and
  502 joined when nine of nine benchmark trials died to one delivered
  inside a 200 stream. The agent loop is a different layer with a
  different rule: it records nothing for a reply that never finished, so a
  stream dropped after deltas were delivered is discarded there and the
  step is asked again with a fresh request, `REASKS_PER_STEP` times at
  most (2, a constant and not an env var), each re-ask counted as a step.
  `stream_sse` reports that case as `InStreamError::Dropped`, the browser
  gets an `assistant_withdrawn` frame and takes the fragments down, and
  the transport still never re-sends after a delta;
  `reask_dropped_stream.rs` counts connections to prove it. A connection
  the peer closed, which rustls reports as an unexpected EOF with no TLS
  close_notify and a plain socket as a reset, is that same drop seen from
  our side of the socket and gets the same treatment: after a delta it is
  `InStreamError::Dropped` carrying the transport's words and the loop
  re-asks it, and before any delta, or at send time before a status line,
  it is sent again under the one `Retrying` bound with the reason
  "connection dropped before a reply" on stderr. A timeout is still not
  retried anywhere, and `streaming_timeout.rs` counts connections to
  prove that too. See
  `docs/DECISIONS.md` (2026-08-23, 2026-09-04, 2026-09-05) before changing
  any of it.
- The panel is reachable from both surfaces now: `zorp-agent panel [path]`
  and `/panel [path]` in the chat REPL, beside the browser's button. The
  2026-08-20 rules are unchanged and are what the CLI path is tested
  against: a panel is launched by a person and never by a model, and a
  reviewer gets strictly less than the panel that launched it, which means
  `reviewer_tools()` and never the caller's approval mode. `--yes` on the
  outer command does not reach a reviewer; the CLI passes a fixed
  `AutoApprove` over a tool set with nothing approval gated in it, which is
  the honest name for a gate with nothing behind it rather than a
  loosening. A partial panel says so and exits non-zero, because two of two
  agreeing is a weaker claim than two of five and the count alone cannot
  tell them apart.
- One settings file, `zorp-agent/src/config.rs`, read and written by both
  surfaces: provider, base URL, model and max tokens. `zorp-web` re-exports
  it under the names it already used. `zorp-agent config` prints the
  effective configuration and where each value came from, and
  `zorp-agent config set` writes it, so configuring zorp never requires a
  browser. The chain is flag, environment variable, flavor, saved file,
  default: the file is the new step and it sits below the flavor so nothing
  that used to win stops winning. **The API key is not in that file and
  there is no field for it**, so there is nothing on the struct to
  serialize a secret through; it stays in `ZORP_API_KEY`, which both
  surfaces already read. `workspace` is written there and is the browser's
  alone. The old `web.toml` is still read and never written. See
  `docs/DECISIONS.md` (2026-09-10).
- Model connections (`Saved.connections` in `config.rs`,
  `web/src/connections.ts`, the Mac app's Connections tab) are named
  endpoints kept beside the main model, one of them the default for a new
  conversation. A conversation pins its connection and model on the session
  row, a turn may change them, a branch copies them, and every model call for
  that conversation (turn, title, summary, compaction, tool safety, skill offer) uses
  them. Bring your own key: a connection uses only its own key, typed and held
  in server memory and the Mac keychain, or read from the variable it names,
  and never falls back to `ZORP_API_KEY`. The settings file has no field for a
  key. Panel and investigate still use the main model. No tool touches a
  connection. See `docs/DECISIONS.md` (2026-11-15).
- The model speed dial (`Saved.dial` in `config.rs`, `web/src/speed-dial.ts`)
  is up to nine numbered slots in that same `zorp.toml`, each holding the
  non-secret model fields a settings save holds (provider, base URL, model,
  max tokens) and an optional label, and **never an API key**: `DialSlot`
  has no field for one. Pressing a slot is `PUT /api/settings` with the
  slot's fields and nothing more, the same save the model form does and
  under the same rules, so the next turn reads the new model; the turn code
  is not touched. The browser's chord is Control+Alt+digit (Control+Option
  on a Mac) for 1 to 9, read from `event.code` so Option+digit still counts,
  firing from inside the composer with `preventDefault`, and the slots are
  set up in the settings pane's "Speed dial" section. The terminal has no
  chords: `/dial` lists the slots and `/dial <n>` switches in the chat REPL,
  `zorp-agent config dial <n>` does the same from the CLI, both reading the
  same slots and writing the saved file; in the terminal the switch lands on
  the next session, because the REPL resolves its model once at start rather
  than per turn. Three rules are not negotiable. A slot never holds a key
  (the type has no field, and a round trip is grepped for it the way
  `to_persisted_never_carries_the_api_key` is). An agent's model wins,
  because a flavor sits above the saved file in the chain, so the dial does
  nothing under an agent that sets `model` rather than writing a file that
  will not be read. And no model can press a slot: there is no tool for it
  and `no_tool_presses_a_speed_dial_slot` in `agent.rs` says so. See issue
  #242 and `docs/DECISIONS.md` (2026-11-02).
- `zorp-agent doctor` (`zorp-agent/src/doctor.rs`) says what this build can
  do and whether it can reach anything: which features `cfg!` reports, the
  resolved endpoint, provider and model, whether an API key is set, whether
  the endpoint answered, where the state files are, and the registered
  tools. `/doctor` in the chat REPL prints the same report from the same
  function. Exit code is 0 when everything checked was fine and 1 otherwise,
  so it works in a script. Two rules are not negotiable. **Nothing here
  prints a secret**: a key is reported as set or not set, never its value,
  never a prefix, never its length, and a test greps the whole report to
  prove it, because this is the thing people paste into bug reports. And a
  probe goes where the real path goes, the same resolved endpoint, because a
  doctor that reached a URL the real feature would refuse would report
  healthy on the one configuration that cannot work. It builds its own HTTP
  agent rather than reusing `zorp::http_agent`, whose read timeout is 900
  seconds because it is for answers a model is still writing: a diagnostic
  that hangs for fifteen minutes is worse than one that says it could not
  tell, so this one waits ten, the way `zorp-web`'s settings probes and
  `zorp-search` each build and bound their own. A feature that is off is
  reported and never counted as a failure, or every default build would exit
  non-zero.
- `zorp-agent tryout` (`zorp-agent/src/tryout.rs`, ADR 0164,
  `docs/tryout.md`) answers "can the model on this machine drive this
  agent" for an installed user: eighteen of `compat-pilot`'s tasks, compiled
  in with `include_str!`, each run by the binary spawning itself in a fresh
  temporary directory with no Docker, then one paste-able block and a JSON
  file. It is not `zorp-eval bench` and shares no code with `zorp-eval`,
  which does not ship. Four things are not negotiable. A measurement that
  did not happen is not a zero: a failed setup, a model that never answered
  and a failed request are `not run`, counted beside the attempted runs,
  and a rate with nothing under it reads n/a. The parent grades: the child
  runs `--no-verify`, the check and the trace sit beside the working
  directory and never in it, and a pass needs the trace to end `complete`
  and the check to exit zero. The block is safe to paste: reasons come from
  a fixed list, provider error text is never copied, the endpoint is
  described and never quoted, and tests grep the output for the address, the
  key and the home directory. And a task ships only if its scripts need
  nothing but a POSIX shell and stay in their directory; two tests in
  `tryout.rs` hold the list to that, so a task added later has to pass them.
  The child gets its own `ZORP_STATE_DB`, so a tryout never reaches the
  conversation store. The child never runs with `--yes`: it runs
  `--confined`, which asks nobody and allows a shell command only when
  `Policy::confined_to` passes its text (an allowlist of programs, no path
  out of the directory, and only scripts the setup wrote). That is a text
  check and not a sandbox, and the block's `sandbox` line says so. The
  `weights` line is what a loopback Ollama states for that exact model, or
  a suffix read off the name and marked `from name`, or `unknown`, never a
  guess. Run `cargo test -p zorp-agent --lib tryout` and
  `cargo test -p zorp-agent --test tryout_cli` whenever it changes. The
  "Test this model" button (ADR 0168, `zorp-web/src/tryout.rs`,
  `web/src/tryout.ts`, the Mac app's `TryoutSection`) runs the same
  `tryout::run_all` at `/api/tryout`; also run `cargo test -p zorp-web
  --test tryout`.
- `zorp --init` looks for a local model server first (`src/detect.rs`,
  ADR 0163): it asks `127.0.0.1` on the default ports of Ollama, LM Studio,
  llama.cpp and oMLX for `/v1/models`, lists what answered, and offers that
  base URL and one installed model as defaults. The addresses are constants,
  no key is sent, each probe has 800 ms, and it runs only when stdin is a
  terminal, so piped answers get the old prompts. The model is "suggested",
  a guess from names, sizes and total memory; there is no tested-models
  list and none should be implied. `zorp-agent chat` runs the same sweep and
  shows the same listing (`pick_detected`) only when no base URL is
  configured anywhere, no model is set, and stdin and stdout are both a
  terminal; the pick lasts the session and is not saved. A one-shot task, a
  pipe and any configured start must not sweep, and tests in
  `zorp-agent/src/main.rs` count connections to prove it. `zorp-agent`'s
  Ollama picker shares the parser and the suggestion. `doctor` does not run
  the sweep.
- The terminal is line oriented and stays that way. No alternate screen, no
  panes, no `ratatui`: a full screen mode would cost piping, scrollback,
  selection and screen reader support, and every win it was supposed to buy
  turned out to be better line output instead. A line editor is not a TUI
  and is not ruled out. See `docs/DECISIONS.md` (2026-09-10) before
  reaching for a layout.
- The chat REPL's input line is `zorp-agent/src/line_editor.rs`: cursor
  motion, word motion, Ctrl-A/E/W/U/K, Up and Down through a history that
  survives a restart, Tab completion of slash commands and capsule names,
  and a trailing backslash for a multi line message. Grown rather than
  replaced with `reedline` or `rustyline`, because the buffer is not a
  `String`: it is a run of `Segment`s so a bracketed paste can show as a
  marker and a clipboard image can ride along, and both crates hand back a
  `String` from their own event loop. The history file goes beside the
  other state through `trust::state_path`, is capped, is owner-only, and
  `ZORP_HISTORY=0` turns it off, because a record of what somebody asked an
  agent about their own machine is a sensitive file to start writing
  without saying so. Raw mode is still entered for the input line and left
  around a turn, and a pipe still gets `chat_line_loop` with no editor at
  all. `chat::COMMANDS` is what Tab offers and a test asserts every name in
  it is one `parse_command` recognizes.
- `recall` and `memory` are in `zorp-agent` now, behind non-default
  features of those names, and `zorp-web` re-exports them. They were in
  `zorp-web`, which meant the terminal could not search or recall its own
  conversations even though the index is over a store both surfaces share.
  Lifted rather than copied: two chunkers or two fingerprints means the
  index silently holds two conventions the day they disagree, and
  `there_is_one_chunker_and_one_fingerprint` fails if a second appears.
  They are in `zorp-agent` rather than in `zorp-recall` because that crate
  deliberately depends on no workspace member but `zorp-loopback`, and the
  store the chunker reads is here. `zorp-agent recall <query>`, `--index`,
  `/recall` in the REPL, and `--recall` on a turn. Every rule is unchanged
  and still enforced where it was: conversation text goes to a loopback
  address or it goes nowhere, the unit is a verbatim message, an assistant
  line is labelled as model output in the terminal too, and the block is
  appended to the seed so it reaches the model and never the store. A
  finished CLI turn feeds its own session to the index, the way a finished
  browser turn does. See `docs/DECISIONS.md` (2026-08-22, 2026-08-24).
- `zorp-agent/src/context_window.rs` is the one place that decides how large
  the context window is, how full it is, and what to drop when it fills.
  Compaction there is two stages. Stage one is deterministic and always runs
  first: it elides oldest tool-result bodies, then oldest assistant tool-call
  arguments, never a `command`, and on the seed path drops oldest whole
  exchanges. Stage two, when that is not enough, asks the model for a
  structured summary of the older conversation
  (`zorp-agent/src/compaction.rs`), and `/compact` asks for one on purpose.
  A marker copied back as an argument is refused before it reaches a tool.
  **The summary is never evidence.** It is written to the `compactions`
  table and never to `messages`, which is what keeps it away from the four
  things that read `messages`: the recall feed embeds them, the memory block
  quotes them and tells the model to cite them, titling reads the first
  pair, and branching copies them. It reaches the model as a fenced,
  labelled `user` message standing in front of the messages it replaced,
  put there when the seed is planned and never recorded, the same way the
  memory block reaches a turn without reaching the store; `messages` is not written,
  rewritten or deleted by any of it and the full transcript stays on disk.
  Bounded at three summaries a turn, and a failed one falls back to stage
  one rather than blocking the turn. No model can ask for a compaction and
  there is no tool for it. The window is unknown unless `ZORP_CONTEXT_TOKENS` says otherwise,
  on purpose: no endpoint can be asked and no default is right for everyone.
  `zorp-web` and the CLI's `resume` both seed a turn through its `plan_seed`,
  which is what gives the browser conversational memory. A provider that
  states its window while refusing a request for its size has said it:
  `stated_window` reads the number out of the error, the agent loop adopts
  it, compacts, and sends the step once more, and a second refusal becomes
  a readable error naming both numbers and `ZORP_CONTEXT_TOKENS`. That is
  one retry and never a loop, and it neither guesses a window nor sends
  `num_ctx`. See
  `docs/DECISIONS.md` (2026-08-19, 2026-09-03, 2026-09-09) before changing
  any of that.
- `web/` is TypeScript and no Rust job compiles a line of it. After
  changing anything in there run `npm run check`, `npm test` and
  `npm run build` from `web/`. The tests are jsdom plus `node:test`, and
  most of them are injection cases against `web/src/markdown.ts`, which
  renders model output, and against `web/src/streamed-message.ts`, which
  is the second path onto it now that answers stream. That renderer builds DOM nodes and must never
  assemble an HTML string: everything it puts on the page goes through
  `textContent`, because the text it is rendering came from a model that
  has been reading tool results and web pages. Reach for a markdown
  library and you have reached for `innerHTML`. Inline math is the one
  notation it accepts without implementing: `math` swaps a fixed table of
  LaTeX commands for the characters they mean, produces text nodes only,
  and leaves anything it does not recognise literal. A `$` followed by a
  digit never opens a span, which is what keeps a sentence about money
  safe, and that guard has a test. `web/src/onboarding.ts`
  is the first-run flow and the third path under the same rule: a model id
  and a model name come off a provider's listing, so they land through
  `textContent` too. That flow is a client for the settings endpoints and
  nothing more. It holds no settings of its own, it cannot start a turn, a
  panel or an investigate run, and it calls a model free only when the
  listing stated a price of zero. See `docs/DECISIONS.md` (2026-09-01).
  `web/src/activity-group.ts` is the run of consecutive tool lines folded
  to one native `details`, and `web/src/approval-card.ts` is the approval
  card, open while it waits and folded to its head once settled; both put
  every string on the page through `textContent` and are tested without
  a page. See `docs/DECISIONS.md` (2026-09-05).
  `web/src/artifact-tree.ts` groups the Files pane's listing by directory
  and draws each folder as a native `details`, with the top level open and
  everything under it shut unless it holds the open file or one this turn
  wrote; the row still carries the whole path and shows only the leaf, and a
  folder name is model-written text so it lands through `textContent` like
  the rest. See `docs/DECISIONS.md` (2026-09-05).
  `web/src/file-links.ts` turns a code span or a relative markdown link in
  an answer into a button that opens that file in the artifact pane, and
  the workspace listing is the only thing that decides what is a file, so
  a name it does not know stays plain text and no reference in an answer
  leads out of the workspace; see `docs/DECISIONS.md` (2026-09-05).
- Emoji (#243, `docs/DECISIONS.md` 2026-11-02) are two mechanisms split by
  whether there is a character to expand to. A **standard** emoji is a Unicode
  character and `:rocket:` is a name for it: a table generated by
  `web/scripts/gen-emoji.mjs` from gemoji's `db/emoji.json` into two committed
  files, `web/src/emoji-table.ts` and `zorp-agent/src/emoji_table.rs`, which
  cannot drift (`zorp-agent/tests/emoji_drift.rs` reads both and asserts the
  maps agree, the shape of `there_is_one_chunker_and_one_fingerprint`).
  Expansion happens once, in the composer at send (`web/src/emoji.ts`
  `expandShortcodes`) and on the REPL line on Enter (`zorp-agent/src/emoji.rs`
  `expand`), so the character, not a name, reaches the model, the recall index
  and a later quote; a code span is left alone, an unknown name stays literal,
  and the stored transcript is never rewritten. The renderer expands standard
  shortcodes in model output through the same table, in the `math` text-node
  path. A **custom** emoji is a file in `<config>/emoji/` named
  `<name>.{png,gif,webp,svg}`; there is no character, so `:name:` stays in the
  message and the renderer draws the file on the way back. That `<img>` is the
  one `markdown.ts` ever makes, built in code with `src` `/api/emoji/<name>`
  for a name in the listing the page fetched (`setCustomEmoji`), never a URL
  from the text, so the `LINK` rule still forbids every model-pointed image
  (a test pins that `![x](url)` makes no `img` and `:notlisted:` makes no
  request). Five rules are not negotiable: the renderer builds nodes not an
  HTML string; a custom emoji name is a lookup key, not a path (one component
  of `[a-z0-9_+-]`, ≤64, checked server-side before a file opens and
  page-side before a `src` is built, symlink-escape skipped); an SVG is served
  with the bare `Content-Security-Policy: sandbox` and every file with
  `nosniff` under a 256 KiB cap with the type sniffed not trusted; expansion
  never rewrites the store; and no model tool adds, removes or lists custom
  emoji (`no_tool_manages_custom_emoji` in `agent.rs`). The browser adds
  autocomplete (`web/src/emoji-complete.ts`), a picker beside the microphone
  (`web/src/emoji-picker.ts`) and a settings section; the terminal completes
  `:name:` on Tab and cannot draw a custom emoji, so it prints `:name:`.
  `zorp-web/src/emoji.rs` serves the routes, gated like everything else. Run
  the `web/` commands and `cargo test -p zorp-agent -p zorp-web` whenever any
  of it changes. See `docs/superpowers/specs/2026-11-02-emoji-design.md`.
- `cargo test --workspace` does not exercise the `research` feature
  (validate, investigate, co-write, deliver). Run
  `cargo test -p zorp-agent --features research` and
  `cargo test -p zorp-web --features research` explicitly whenever
  research-feature code changes. CI covers both nightly and on pull
  requests that touch the research stack, but that is a backstop, not a
  substitute for running them locally.
- `Cargo.lock` is committed and CI builds `--locked`. Shared dependency
  versions live in `[workspace.dependencies]` in the root `Cargo.toml`,
  not in the member manifests. MSRV is 1.95, declared as `rust-version`
  in the root `Cargo.toml` and pinned by the `msrv` CI job. It was 1.82
  until the dependency tree walked past it, so read the manifest and
  not this line if the two ever disagree again.

## Writing style

Prose in this repo (README, docs, commit messages, comments) should read
as plainly and humanly as possible. No em dashes or en dashes as
punctuation; use a period, comma, colon, or a plain hyphenated compound
word instead. Prefer short, direct sentences over stacked clauses.

## Status

Early. The base harness and the research foundation
(`zorp-track`) are built and tested. All four capabilities, validate,
investigate, co-write, and deliver, are built and tested. aryabhatta,
the discovery layer, is built and tested as nine modules inside
`zorp-track`. It is record plus readers, not a fifth capability, and it
ships no CLI command on purpose. `investigate` records conditions on
every attempt and, behind `ZORP_FORECAST`, a forecast before each one,
so the record now has a producer. Reading it back is still Rust against
the library. Run 7 scored 151 forecasts from a crates.io corpus, which
is the observed curve that set the calibration tolerance at 0.10; see
`docs/DECISIONS.md` (2026-08-24). Beyond that it is barely exercised.
