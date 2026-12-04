# Code Intelligence: design

Tracking issue #358. Decision record: `docs/decisions/0154-code-intelligence.md`.
This spec is what #360 to #365 build against. Where it changes an issue,
the change is listed at the end.

## What it is

A person picks a function in their workspace and sees what it is, who calls
it, what it calls, what a change to it could reach, and an explanation of
it. Local first and read only. Milestone 1 is a Rust or Python workspace,
indexed with tree-sitter, functions listed, callers and callees shown, one
function explained with its limitations, in the browser.

## Spike: what an existing MCP server gave

Run before any code, through `zorp-mcp` (`McpRegistry::discover` and
`call_tool` over the stdio transport), from a throwaway driver kept out of
the repository. Fixture, written for the spike with known answers:

- Rust: `parse` and `parse_all` call `helper`; `helper` calls `normalize`;
  `total_area` calls `area` through `&[Box<dyn Shape>]`; `one_circle` calls
  `Circle::area` on a concrete value.
- Python: `parse` calls `helper`; `helper` calls `normalize`; `Runner.run`
  calls a method through `getattr(self, name)()`; `cli.main` imports and
  calls `parse`.

| Question | code-graph-mcp 1.2.4 | mcp-server-tree-sitter 0.7.0 |
|---|---|---|
| Starts on current `mcp` (2.3.0) | no, needs `mcp<2` | no, needs `mcp<2` |
| Functions in the Rust fixture | 0 found (1 "class") | all 6 in `lib.rs`, the file asked; name position only, no body range or signature |
| Functions in the Python fixture | 6 found | all 5 in `core.py`, the file asked; name position only |
| Callers of `helper` | "No callers found" (Rust and Python, wrong) | no callers tool; `find_usage` gives 3 name hits including the definition, no enclosing function |
| Callees of `parse` | "No callees found" (wrong) | no callees tool |
| Calls to `area` | "No callers found" | missed both `s.area()` call sites |
| `getattr` call to `go` | "No callers found" | nothing, and nothing saying a dynamic call exists |
| Resolved or unresolved per edge | no | no |
| Network at run time | no download seen (traffic was not monitored) | downloaded a 26 MB native grammar bundle on first parse |
| Wrote to the fixture | no, byte identical | no, byte identical |
| Shippable in CLI and DMG | no, a Python process | no, a Python process |

Result: neither answers milestone 1, and the worst result is that an
unbuilt or broken graph and a true empty answer give the same reply. The
spike is kept as a UX reference (list symbols, ask callers, ask usage) and
the crate is built.

Feasibility probe, same day: `tree-sitter` 0.27.2 with `tree-sitter-rust`
0.24.2 and `tree-sitter-python` 0.25.0 parsed all 313 `.rs` and `.py`
files in zorp (4.8 MB) with 0 parse errors in 571, 577 and 588 ms (release,
one thread), counted 5,594 definitions and 54,155 call or macro nodes, and
left the tree byte identical. The probe binary with both grammars, built
with the default release profile, was 5.0 MB.

## Crate: `zorp-code-intel`

A new workspace member that depends on no other workspace member and knows
nothing about agents, tools or HTTP, like `zorp-search` and `zorp-skill`.

Dependencies, all added to `[workspace.dependencies]`: `tree-sitter`,
`tree-sitter-rust`, `tree-sitter-python`, `rusqlite` (already there),
`sha2` (already there), `ignore` (in the tree today as a member-local
dependency of `zorp-agent`; it moves to the workspace table and
`zorp-agent` switches to `workspace = true`), and `toml` (already there)
for reading `Cargo.toml` and `pyproject.toml` as text. No `ureq`, nothing
that spawns a process.

Public surface (names may move in #360, the shape should not):

```rust
pub struct Index { /* an open code.db */ }

impl Index {
    pub fn open(db: &Path) -> Result<Index, Error>;
    /// Walk `root` (already canonical, checked by the caller) and bring the
    /// index for it up to date. Refuses when `db` is inside `root`.
    pub fn refresh(&mut self, root: &Path, progress: impl FnMut(Progress)) -> Result<Report, Error>;
    pub fn status(&self, root: &Path) -> Result<Status, Error>;
    pub fn files(&self, root: &Path) -> Result<Vec<FileRow>, Error>;
    pub fn symbols(&self, root: &Path, query: SymbolQuery) -> Result<Page<SymbolRow>, Error>;
    pub fn symbol(&self, id: &SymbolId) -> Result<Option<SymbolRow>, Error>;
    pub fn callers(&self, id: &SymbolId, limit: usize) -> Result<Page<EdgeRow>, Error>;
    pub fn callees(&self, id: &SymbolId, limit: usize) -> Result<Page<EdgeRow>, Error>;
    pub fn importers(&self, id: &SymbolId, limit: usize) -> Result<Page<EdgeRow>, Error>;
    pub fn impact(&self, id: &SymbolId, depth: u8, limit: usize) -> Result<Impact, Error>;
}
```

`Page<T>` carries `rows` and `truncated: bool`. A bounded answer always says
it was bounded; it never quietly drops rows.

### The walk (#360)

- `ignore::WalkBuilder` over the root: respects `.gitignore`, skips hidden
  entries, and additionally skips `target/`, `node_modules/`, `vendor/`,
  `.venv/`, `venv/` and `__pycache__/`.
- Files: `.rs` (Rust) and `.py` (Python). Over 1 MiB is skipped.
- Symlinks are not followed. A symlinked file whose canonical path leaves
  the root is skipped.
- Every skip that is not plain ignoring is a recorded problem with its
  path: `too_large`, `symlink_outside`, `unreadable`, `not_utf8`,
  `parse_error`. Nothing is dropped silently. A parse error does not stop
  the walk: tree-sitter still returns a tree, symbols outside the error
  regions are kept, and the file is flagged.
- Reads files and nothing else. No process, no network.

### Storage

One SQLite file, `code.db`, beside the session store; `ZORP_CODE_DB`
overrides it. `zorp-agent/src/state.rs` gets `code_index_path()`, a
`files()` entry ("code index": symbols and call graph of indexed
workspaces, rebuilt from the source; also caches model explanations), and
`delete_code_index()` removing the file and its `-wal` and `-shm`.
The crate takes the path from its caller; it does not decide it.

Tables (the crate owns the schema and a `meta.schema_version`):

| table | holds | written by |
|---|---|---|
| `roots` | canonical root path, last refresh time | #360 |
| `files` | root, relative path (forward slashes), language, content hash, size, has_parse_errors | #360 |
| `problems` | root, path, kind, detail | #360 |
| `symbols` | id, root, path, kind, name, qualified name, container, signature, start and end line, content hash of the symbol's text | #360 |
| `raw_edges` | from symbol, kind (`call`, `method_call`, `import`), the target text as written, path, line, column | #360 |
| `edges` | from symbol, to symbol or null, kind, resolution (`resolved` or `unresolved`), reason, path, line | #361 |
| `explanations` | symbol id, symbol content hash, facts hash, model id, endpoint host, created at, the reading as JSON | #364 |

Every table but `explanations` is reproducible from the source alone.
`explanations` is a cache of model-authored text and the only table that is
not.

Incremental refresh: a file whose content hash is unchanged is untouched. A
changed file has its `symbols`, `raw_edges` and `problems` rows dropped and
rebuilt. A file no longer present is removed. Resolution (`edges`) is then
recomputed for the root; at zorp's size that is cheap, and #371 measures it.
An `explanations` row is used only while its symbol content hash and facts
hash both still match, so editing the file invalidates it.

Symbol id: the first 32 hex characters of the sha256 of root path, relative
path, kind, qualified name and an ordinal among same-named siblings. Line
numbers are not part of it, so an edit above a function does not change its
id. It is a lookup key: anything that is not exactly 32 lowercase hex
characters is refused before a query runs, and it is never joined onto a
path.

### Resolution (#361)

All in code; no model call anywhere.

- Rust: same file, same module, `use` paths and their aliases, `mod`
  declarations mapped to files, `self::`, `super::`, `crate::`, and a method
  on a type whose `impl` is in the index when the receiver's type is known
  in code (a struct literal, a typed binding, `Self`). Crate names come from
  parsing `Cargo.toml` as text.
- Python: same module, `import` and `from ... import`, relative imports, and
  `self.method` inside a class whose methods are in the index.
- Anything else is kept as `unresolved` with a reason: `name_only` (a name
  matched more than one or an unknown definition), `trait_object`, `dynamic`
  (`getattr`, `obj[name]`), `external` (not in this repository, such as a
  standard library call), `macro`.
- An unresolved edge is never promoted to resolved. Callers and callees
  return both, marked.
- Impact: reverse reachability over callers, depth 3 by default and 6 at
  most, cycle safe, returning paths. Each hop carries its resolution; a path
  with any unresolved hop is `possible`, otherwise `certain`.

## zorp-web routes (#362, #364)

Behind a non-default `code` feature on `zorp-web`. Every route is registered
in every build and answers 501 without the feature, with a sentence the page
shows, the way voice and research do. Token gated like every other route.
With no workspace chosen, 409 `no workspace chosen`.

| route | does | notes |
|---|---|---|
| `POST /api/code/index` | start a refresh of the current workspace | 202; 409 if one is already running; runs on a blocking thread |
| `GET /api/code/index/status` | running or idle, counts, last refresh, problems | |
| `DELETE /api/code/index` | delete `code.db` through `state::delete_code_index` | 409 while a refresh runs |
| `GET /api/code/files` | indexed files with language and problem flags | |
| `GET /api/code/file?path=` | read-only source for the viewer | path checked after canonicalization like `artifacts::resolve`; same size cap as the walk |
| `GET /api/code/symbols?q=&path=&kind=` | search by name, or list one file's symbols | bounded, `truncated` |
| `GET /api/code/symbols/:id` | one symbol | id format checked |
| `GET /api/code/symbols/:id/callers` | edges in | each row: symbol, file, line, resolution, reason |
| `GET /api/code/symbols/:id/callees` | edges out | same row shape |
| `GET /api/code/symbols/:id/importers` | for a module | same row shape |
| `GET /api/code/symbols/:id/impact?depth=` | reverse reachability | paths with `certain` or `possible` |
| `POST /api/code/explain` | explain one symbol (#364) | body `{ symbol, connection?, model? }` |
| `GET /api/code/explain/target?connection=&model=` | the model and host Explain would send to, and `on_this_machine` (#364) | sends nothing |

`GET /api/capabilities` gains `code: { available, reason }`, observed
rather than re-derived. `GET /api/data` and `zorp-agent data` list the index
through `state::files()`.

No route writes, moves or deletes a workspace file. The one write route
that touches anything is `DELETE /api/code/index`, and it touches only
`code.db`.

## Explain (#364)

1. Code builds the facts block: the symbol's source (capped at 400 lines),
   signature, file and line range, callers, callees and importers (each
   capped at 50, with `truncated`), and impact paths at depth 2, every row
   with file, line and resolution.
2. The facts block goes to the model fenced as untrusted data, under a
   boundary sentence of its own, with a per-call nonce in the fence marker,
   in a `user` message: the shape `memory`, `title` and `compaction` use. The model is never handed anything else
   from the repository.
3. The model is asked for JSON with `purpose`, `inputs_outputs`,
   `dependencies`, `usage`, `limitations` and `debugging`. Limitations are
   asked for, and shown, as risks to check, never as "this is a bug". A
   reply that does not parse is an error, not a partial explanation.
4. The response keeps two parts apart: `facts`, copied from the block code
   built and never from the model, and `reading`, the model's JSON, marked
   as model text. It also carries `model: { id, host, on_this_machine }`
   and `cached`.
5. The model is chosen like a conversation's: `connection` and `model` in
   the body go through `SettingsState::model_for`, defaulting to the default
   connection or the main model. `on_this_machine` is true only when the
   endpoint passes `zorp_loopback::LoopbackUrl::parse`.
6. Cached in `explanations` keyed on the symbol's content hash, the facts
   hash and the model id. Nothing but this route and the browser's panel
   reads that table: not recall, memory, titling, dreams, detectors or
   anything that decides.

## Browser (#365)

A Code view beside the existing panes, read only, no edit control:

- File tree from `GET /api/code/files`, drawn with `web/src/artifact-tree.ts`
  rather than a second tree.
- Viewer: one text node per line with a line number gutter, set through
  `textContent`. No syntax highlighting in milestone 1, so no highlighting
  library and nothing that renders an HTML string.
- Symbols of the open file listed beside it.
- Side panel for the selected symbol: callers, callees, impact. Each row
  navigates the viewer. An unresolved row is styled differently and also
  says so in words ("unresolved: trait object"), so the difference does not
  rest on colour alone.
- Explain: the button names the model and host it will send the code to,
  and whether that is this machine, before it is pressed. The reading is
  labelled as model text, the way a tool description is.
- A file name, symbol name, source line and model reading are all untrusted
  and land through `textContent`.

## Tests each issue owes

Beyond each issue's own Done when list:

- #360: extraction on Rust and Python fixtures; edit one file and only its
  rows change; delete removes rows; a parse error is reported with its
  path; a symlink out of the root is skipped and reported; an index path
  inside the root is refused; the fixture tree is byte identical after
  indexing (hash before and after); `no_tool_starts_a_code_index` in
  `zorp-agent/src/agent.rs`; zorp's own repo indexed, with the time in the
  PR.
- #361: exact expected caller and callee sets for the spike fixture
  (including the `dyn Shape` call as `unresolved: trait_object` and the
  `getattr` call as `unresolved: dynamic`); no unresolved edge ever comes
  back resolved; impact depth bound and a cycle.
- #362: every route, 501 without the feature, 409 with no workspace, `../`
  and absolute paths refused, a malformed symbol id refused, the workspace
  tree byte identical after indexing through the route, the index listed in
  `GET /api/data`.
- #364: with a scripted model, the facts section is identical to the
  code-built block whatever the model says; cache hit; invalidation on
  edit; an injection string in a source comment stays inside the fence;
  explanation text never appears in the conversation store, the recall
  index or a memory block.
- #365: jsdom tests for the panel, an injection case in a symbol name and in
  a source comment, unresolved rows marked in words.

## Changes to the issues, applied once this is merged

- #360: `ignore` moves to `[workspace.dependencies]`; the index path inside
  the root is refused; `no_tool_starts_a_code_index` lands here.
- #362: adds `DELETE /api/code/index`, `GET /api/code/symbols/:id/importers`
  and the `path` and `kind` filters on `GET /api/code/symbols`; states
  `GET /api/code/file` uses the `artifacts::resolve` containment check.
- #364: the model is chosen with `connection` and `model` through
  `SettingsState::model_for`.
- #365: no syntax highlighting in milestone 1.
- #363: unchanged, still after milestone 1.

## Out of milestone 1

Language servers (see the ADR), agent tools (#363), the Mac app (#366),
diagrams (#367, #368), semantic search (#369), TypeScript and JavaScript
(#370). #371 measures accuracy and speed as each piece lands.

## Diagrams (#367)

Diagram source is read during the same refresh as code. `.mmd` and
`.mermaid` files are one Mermaid diagram each, `.puml`, `.plantuml`, `.pu`
and `.iuml` files hold `@startuml` blocks, and Markdown files contribute
their `mermaid` and `plantuml` fences; a fence of any other language is
skipped whole, so a diagram quoted inside a code sample is not read. A
file over 64 KiB, more than 50 diagrams in a file, or more than 500 parts
in a diagram is cut off there. Mermaid is parsed by `merman-core` and
PlantUML's component and sequence subset by a small parser in
`diagram.rs`. A diagram that does not parse is a `parse_error` problem.
Each diagram file's hash is kept, and an unchanged file is not parsed
again.

Tables: `diagram_files`, `diagrams` (row ids are `AUTOINCREMENT`, so a page
holding the id of a diagram that was edited away gets a 404 and never
another diagram), `diagram_components`, `diagram_arrows` and
`diagram_links`. `diagram_links` has no column that could say a link was
checked.

Linking is code. The candidates are types, traits, classes, inline
modules, files (by stem, and by full name, so `dep1.js` matches), source
directories and crates; a crate's directory is offered once, as the crate,
and generic names (`src`, `lib`, `mod`, `index`) are not candidates on
their own. A box is tried by its label's first line, then its whole label,
then its key, and the first that matches anything wins. Strength is
`exact` (the same characters), `normalized` (the same words once case and
separators are ignored) or `partial` (one word dropped, in order, with two
left). Only the strongest strength present is kept, ties are narrowed to
the candidates sharing the most directories with the diagram, and at most
eight links are kept per box. The evidence sentence names the box's text,
the rule and the code name, and says how many farther matches were set
aside.

Code evidence for an arrow is computed when a diagram is read, from
`edges`: resolved and unresolved edges, each way, that leave code only the
first box's links cover for code only the second's (a type's own lines and
its methods, a file, a directory or crate prefix). Support is `found` when
there is a resolved one, `possible` when there are only unresolved ones,
`none` when both ends are linked and there are none, and `unlinked` when an
end is linked to nothing. The browser and the routes never show a link as
a dependency, and the symbol panel's "In diagrams" section draws every row
with the unresolved style and the word "inferred".

Routes: `GET /api/code/diagrams`, `GET /api/code/diagrams/:id` and
`GET /api/code/symbols/:id/diagrams`, read only, 501 without the `code`
feature and 409 with no workspace. `GET /api/code/file` serves a diagram
file the index read, so a mention can be opened where its box is written.

## Semantic search (#369)

A crate of its own, `zorp-code-search`, so the code index keeps depending
on no workspace member and talking to no model, and `zorp-recall` keeps
depending on `zorp-loopback` alone. Units come from the code index:
`Index::units` turns each symbol other than an import, module or impl into
its lines, capped at 60 lines and 3,000 characters, and each Markdown file
the index read into one unit per ATX heading outside a fence. Files are
read through the same canonicalized, root-checked path the file route
uses, and a file whose hash no longer matches the index is listed as stale
rather than read.

The index is `code-search.db` (`ZORP_CODE_SEARCH_DB`), with a `roots` table
naming the embedder each root was built with and a `units` table holding
each unit's hash and vector. A refresh refuses a database inside the
workspace, embeds only units whose hash changed in batches of 100, updates
moved line numbers without embedding, keeps a stale file's units, removes
units that are gone, and deletes a root's rows when the embedder changed.
Search is brute-force cosine over the root's rows, at most 50 hits, and a
query against a root built with another embedder is refused.

The embedder is `zorp_recall::OllamaEmbedder`, so the loopback rule is the
one recall already enforces, and `tests/search.rs` counts connections to a
canary behind a redirect to prove nothing left. Routes:
`POST /api/code/search/index` (a person's button; 409 when the embedder is
off this machine, before anything is created), `GET /api/code/search/status`
and `GET /api/code/search?q=`. The `code_search` tool is a local read,
allowed like the other code tools. Every answer says it is places to look,
ranked by similarity, and not facts about structure.

## Reproducing the spike

Each server was installed in its own virtual environment from PyPI
(`code-graph-mcp==1.2.4`, `mcp-server-tree-sitter==0.7.0`, then
`mcp<2` in each so they start), and driven by a small Rust program that
depends on `zorp-mcp` by path, builds one `ServerConfig` with the stdio
transport, calls `McpRegistry::discover`, then `call_tool` for each
question. `code-graph-mcp` ran with `--project-root <fixture>` and
`analyze_codebase { rebuild_graph: true }` before the questions; without
the rebuild every question also answered "No callers found". The fixture
was hashed before and after each run. The driver and fixture are not
committed: they are a one-off, and the numbers above are the record.
