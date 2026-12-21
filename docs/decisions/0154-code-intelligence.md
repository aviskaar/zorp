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

The accuracy and speed numbers were #371's to measure; they are under
Measured, below. Diagrams (#367, #368), semantic search (#369), TypeScript (#370), the
Mac app (#366) and the agent tools (#363) come after milestone 1 and keep
every rule above.

## Measured (#371)

`evals/code_intel/run.sh` prints these tables. It gates nothing, like
`bench`; rerun it and update this section when the resolver changes. Every
run below had the network unshared (`unshare -rn`), so a fetch would have
failed rather than passed unnoticed, and every tree was hashed before and
after and came back byte identical.

Accuracy is resolved callers against hand-labelled fixtures in
`evals/code_intel/fixtures`. An unresolved edge is never scored as found;
it is counted on its own, with how many of those candidates were the right
call.

| language | resolved right | resolved wrong | missed | precision | recall | unresolved candidates | of which right |
|---|---|---|---|---|---|---|---|
| JavaScript | 5 | 0 | 1 | 1.00 | 0.83 | 1 | 1 |
| Python | 10 | 0 | 2 | 1.00 | 0.83 | 2 | 2 |
| Rust | 7 | 0 | 2 | 1.00 | 0.78 | 2 | 2 |
| TypeScript | 6 | 0 | 2 | 1.00 | 0.75 | 6 | 2 |

Six of the seven misses are one pattern: a method called on a local
variable (`let c = Cart::new(); c.add(..)`, `q = Queue(); q.push(..)`,
`const t = new Table(); t.render()`). The seventh is a method on the
result of an optional call, `store.get(id)?.title()`. The resolver
reads a parameter's written type but not a local's inferred one, so it
reports the call as unresolved with the right method among the
candidates. That is the honest answer for what it reads, and the place to
improve recall next. The fixtures are small, so the precision says there
was no wrong resolved edge in 28, not that there never is one. The
TypeScript row's six unresolved candidates include the two methods behind
an interface call, `store.get(id)`, which is deliberately not labelled:
the source does not say which implementation answers.

Speed and memory, release build, one 4-core Linux container, indexing a
copy of each tree:

| tree | files | symbols | edges | full index | nothing changed | one file edited | peak RSS |
|---|---|---|---|---|---|---|---|
| zorp at e89a322 | 338 | 9,803 | 77,997 | 2.5 s | 0.02 s | 0.8 s | 60 MB |
| tokio at d64421a | 816 | 16,998 | 72,718 | 2.7 s | 0.03 s | 0.8 s | 46 MB |
| django at 5b0c26e | 2,941 | 59,224 | 284,686 | 10.0 s | 0.09 s | 4.0 s | 171 MB |
| vite at c126c33 | 1,695 | 9,258 | 42,858 | 1.8 s | 0.03 s | 0.6 s | 36 MB |
| zorp's `web/` | 94 | 1,536 | 11,640 | 0.5 s | 0.004 s | 0.2 s | 15 MB |

A refresh re-parses only the files whose hash changed, which is why
"nothing changed" is a few hundredths of a second. It then re-resolves
every edge in the root, because one changed file can change what a name
anywhere else resolves to. That full pass is most of the one-file time,
and on a tree the size of django it is four seconds. Resolving only the
edges that could see the change is the optimisation to reach for if that
number matters.

Diagram correlation (#367) is scored against `diagrams.txt` in the Rust
and Python fixtures: what each box is in the code, one target per box, and
what each arrow's support would be if every box were linked right.

| diagram links right | wrong | missed | precision | recall | arrows agreeing | found when labelled found | found when not |
|---|---|---|---|---|---|---|---|
| 4 | 0 | 3 | 1.00 | 0.57 | 4 of 8 | 2 of 6 | 0 |

The last column is the one that matters most: no arrow was reported as
backed by code when it is not. The three misses are the linking rules
doing what they say. A box named after a function (`Checkout`) finds
nothing, because functions are not candidates; a box named `Main` finds
nothing, because `main` is a stem too generic to link; and `Job Queue`
does not reach `Queue`, because a partial match needs two words left on
both sides. Every arrow the index could not judge is one with an end in
those boxes, so it reads `unlinked`, never `none`.

The tables above are small, so the same listing was read by hand on real
trees (`code_eval diagrams <root>`). zorp's README diagram linked ten of
its boxes to their crates exactly once a box's first line was tried before
its whole label, and seven of its arrows between crates read `found` with
resolved calls behind them. Its `Browser` box, whose first line is not a
code name, fell back to its key `WEB` and linked to `web/` rather than
`zorp-web`, so its arrows read `none`: true of what it linked, and a
reminder that a link is a guess. vite's cyclic-import fixtures linked `dep1.js` to the
six files of that name beside the diagram rather than the two elsewhere in
the tree. Both are what made three rules: a label's first line is tried
first, a file matches by its full name, and equal matches are narrowed to
the ones nearest the diagram. Reading them also found that a call inside
code two boxes share (a type and the crate it is in) was backing any arrow
between them, so an edge now counts only when it leaves code only the
first box covers for code only the second covers.

Indexing the diagrams costs little: zorp has five and still indexes in
3.2 s, vite has two at 1.8 s.

## Later

TypeScript and JavaScript (#370) joined Rust and Python under the same
rules: grammars compiled in, nothing run, and an edge the source does not
settle left unresolved with its reason. Their fixtures and the vite and
`web/` rows in the tables above came with it.

Diagrams (#367) joined in the same refresh, under the same rules: parsed
in code with nothing run, links between boxes and code stored as inferred
with their evidence, and what the call graph says about each arrow kept
apart from the links and counted from resolved and unresolved edges.

Semantic search (#369) is a crate of its own beside the index rather than
inside it, so the index still talks to no model. It embeds the units the
index already found through the same local, loopback-only embedder recall
uses, re-embeds only what changed, and answers with places and a
similarity, never with a link. Its accuracy on real trees has not been
measured: it needs a local embedding model this work was not run with.
