---
status: accepted
date: 2026-12-03
---

# Code Intelligence: our own tree-sitter crate, read only, structure in code

**Decision:** Code Intelligence (#358) is built as a new standalone crate,
`zorp-code-intel`, that parses Rust and Python with tree-sitter, stores
symbols and edges in its own SQLite file, and resolves the call and
reference graph in code. It depends on no other workspace member, the way
`zorp-search` and `zorp-skill` do. `zorp-web` exposes it behind a
non-default `code` feature; `zorp-agent` gets read-only tools behind a
feature of the same name later (#363). Milestone 1 is #360, #361, #362,
#364 and #365. The full shape is in
`docs/superpowers/specs/2026-12-03-code-intelligence-design.md`.

## The spike came first, and it said build

#358 asked whether an existing code graph MCP server, reached through
`zorp-mcp`, already answers milestone 1. Two were run through
`zorp-mcp`'s stdio transport against a fixture with hand-known callers
(Rust: `parse` and `parse_all` call `helper`, a `dyn Shape` call to
`area`; Python: `parse` calls `helper`, a `getattr` call to `go`):

- `code-graph-mcp` 1.2.4 has `find_callers` and `find_callees`, the closest
  fit. On the Rust fixture it found 0 functions. On the Python fixture it
  found 6 functions and still answered "No callers found" for `helper`,
  whose caller is on the next line. That reply is word for word the reply
  for a function nobody calls, so a wrong answer and a true empty one look
  the same. That is the failure zorp's evidence rules exist to prevent.
- `mcp-server-tree-sitter` 0.7.0 lists symbols correctly, but has no
  callers, callees or impact. Its `find_usage` is a name search: it returns
  the definition itself as a "reference", gives no enclosing caller, missed
  both `s.area()` method call sites, and says nothing about the `getattr`
  call. On first parse it downloaded a 26 MB bundle of native grammar
  libraries from the network and loaded them.
- Neither marks an edge as resolved or unresolved. Both are Python
  processes the CLI and the DMG cannot ship. Both broke on the current
  `mcp` 2.x Python package and needed `mcp<2` pinned to start at all.
- Both left the fixture byte identical, so reading only is achievable and
  was not the problem.

So no server covers milestone 1, and the useful thing the spike showed is
the shape of the questions, not an implementation. Serena, which answers
the same questions through language servers, was not run: see the next
section.

A feasibility probe of `tree-sitter` 0.27 with the Rust and Python grammar
crates parsed all 313 `.rs` and `.py` files in zorp (4.8 MB) with no parse
errors in about 0.58 seconds, release build, one thread, three runs, and
left the tree byte identical. The grammars are compiled into the binary at
build time and nothing is fetched at run time. All four crates are MIT and
declare a Rust floor of 1.90 or none, under zorp's 1.95.

## Why each part is the way it is

**No language servers.** `rust-analyzer` runs `build.rs` and procedural
macros, and several Python and TypeScript servers load project config and
plugins. That is running repository code, which this feature never does.
A sandbox confines what code does, it does not stop it running, so `srt`
alone does not make a server acceptable. A language server comes back only
through a later ADR that names the server, shows with a test that it
executes nothing from the repository (or decides, as a reversal of this
one, that confined execution is acceptable), and names the `srt` mode it
runs under.

**Nothing is executed and nothing is fetched while indexing.** No process
is spawned, no build tool is run, no network is used. Crate and package
layout is read by parsing `Cargo.toml` and `pyproject.toml` as text,
never by running `cargo metadata` or importing a package.

**Read only.** Nothing writes, moves or deletes a file in the workspace.
The index file lives outside it, and an index path that falls inside the
root being indexed is refused. Tests hash the source tree before and after.

**Structure is code, wording is the model.** Callers, callees, importers
and impact are computed in code and every row carries its evidence: file,
line, and whether the edge is resolved or unresolved. An unresolved edge
is never shown as resolved, and an impact path through one is marked as
possible. The model only words an explanation over a facts block code
assembled; the facts section of an answer is copied from that block, never
from the model.

**Model text is quarantined.** A stored explanation is model-authored. It
is labelled as model text wherever it is shown, cached in its own table
keyed on the symbol's content hash and the model, and never read by
recall, memory, titling, dreams, detectors or anything that decides. It
lives in the code index file, which none of those open, and a test pins it
the way `dream_isolation.rs` does.

**Repository text is untrusted.** It reaches the model fenced as data
under a boundary sentence with a per-call nonce, in a `user` message, the
shape `memory` and `title` use. In the browser it lands through
`textContent`.

**Where the code goes is said.** An explanation uses a model chosen the
way a conversation's is, through `SettingsState::model_for` (a saved
connection or the main model), so it can be remote. The page names the
model and the host before the request and says whether it is on this
machine. Embeddings and the vision model, when they come (#368, #369), are
loopback only through `zorp-loopback`, with no cloud fallback.

**A person starts an index.** Milestone 1 indexes when a person presses
Index, and pressing it again refreshes only changed files. No model tool
starts, refreshes or deletes an index, and `agent.rs` gets a
`no_tool_starts_a_code_index` test. Indexing on workspace pick and keeping
it fresh in the background is a follow-up, like recall's sweep.

**One state file, listed.** The index is one SQLite file, `code.db`,
beside the session store, with `ZORP_CODE_DB` to move it, listed in
`zorp-agent/src/state.rs` so `zorp-agent data` and `GET /api/data` show
it and it can be cleared. It holds every indexed root, keyed by canonical
path, so picking another workspace does not destroy the first one's index.

**Paths.** Everything is under the chosen workspace, resolved by
`zorp-web/src/workspace.rs`, with 409 `no workspace chosen` when there is
none. A requested file path is checked after canonicalization the way
`artifacts::resolve` does. A symlink that leaves the root is skipped while
walking. A symbol id is a lookup key checked for its format and never
joined onto a path; the file it points at comes from the index row and is
checked again before it is read.

## Not decided here

The accuracy and speed numbers are #371's to measure and record in this
file. Diagrams (#367, #368), semantic search (#369), TypeScript (#370), the
Mac app (#366) and the agent tools (#363) come after milestone 1 and keep
every rule above.

## Later

TypeScript and JavaScript (#370) joined Rust and Python under the same
rules: grammars compiled in, nothing run, and an edge the source does not
settle left unresolved with its reason.
