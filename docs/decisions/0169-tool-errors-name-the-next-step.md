---
status: accepted
date: 2026-12-23
---

# Tool errors name the next step

**Decision:** A tool result a model got wrong now says what to do next, for
every model. Terminal-Bench 2.0 traces of Nemotron-Cascade-3-30B (53 trials)
showed the model retrying the same failing call until the repeat guard ended
the task.

- `read_file` on a directory returns the `list_files` listing with a line
  saying it is a directory. It was an error 76 times, 74 of them `/app`.
- `read_file` on a missing path is still an error. When dropping a repeated
  component finds the file (`/app/app/x` to `/app/x`), the error says "Did
  you mean". Otherwise it shows the first 20 entries of the nearest
  directory that exists. 58 of 87 misses doubled the workspace directory.
  A missing `.zorp/notes` says no notes exist yet and names `take_note` and
  `search_notes`, since `take_note` advertises that directory.
- `read_file` on a file that is not UTF-8 returns its size, its first 64
  bytes in hex, and suggests `file`, `xxd` or `sqlite3` through
  `run_command`. It was an error 18 times.
- `run_command` takes `cmd` as `command`. The rename happens in
  `Registry::resolve_alias`, before policy, so the approval check reads the
  real command. A call with neither names the keys it got and shows an
  example call. 28 calls had no `command`.
- Alias names match without regard to case, so `Bash` runs as `run_command`.
  `bashash` and `edit` stay unknown: no tool's arguments fit them alone.

**Policy is unchanged.** The listing and the hints go through
`resolve_existing` and `list_files`, so nothing outside the root is named.

**Not done.** No rerun of the benchmark has been made with this change.
