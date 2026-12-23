# Sandbox test matrix

This document maps each `srt` sandbox mode against the attack vectors the
sandbox is meant to limit, and states for each one what was observed, what
was not, and what it would take to observe it. It builds on the
[threat model](THREAT_MODEL.md), which describes the operating modes and the
trust boundaries in prose; this document is where the sandbox row of that
model is checked against the tests, including, honestly, the cells no
automated test backs yet.

The sandbox is `srt`
([anthropics/sandbox-runtime](https://github.com/anthropics/sandbox-runtime)),
which wraps each shell command the agent runs and enforces filesystem and
network rules on the process itself. It is a second wall behind the
`run_command` denylist and the approval gate, not a replacement for either:
the denylist and the approval preset decide what the model may ask for, and
the sandbox decides what a command that was allowed can actually touch. See
`docs/decisions/0141-the-agent-s-shell-commands-run-under-srt-in-chosen-modes.md`.

## Two facts to state plainly first

- **`off` is the default** (ADR 0141). A fresh install runs every shell
  command with no `srt` wrapper, exactly as it did before the sandbox
  existed. A mode is something a person turns on, through `--sandbox`,
  `ZORP_SANDBOX`, a trusted flavor, or the saved setting. Nothing a model
  writes can turn it on or change it, and a project flavor that tries to
  loosen the sandbox is dropped by the trust gate before it is read.

- **`srt` is not wired in on Windows** (ADR 0141). zorp does not ship `srt`
  on Windows and does not support its alpha Windows path, so in the shipped
  configuration there are no OS-level filesystem and network walls there.
  The code is not OS-gated, so the mode still decides what happens: `off`,
  the default, runs commands normally; a non-off mode finds `srt` absent and
  hits the loud refuse-when-missing, so the command does not run rather than
  running unsandboxed. (If someone put `srt` and `ripgrep` on a Windows
  `PATH` themselves, the code would invoke `srt`'s alpha Windows path; that
  is unsupported and is not what "not wired in" promises.) A Windows user who
  needs the walls runs zorp under WSL or a Linux container. The supervision,
  output capture and secret redaction described below apply on Windows
  regardless.

## The modes and what each one generates

`srt` is driven by a settings file that zorp generates in code, per run,
from the mode. The model never writes it. The `build` block below is the
output of `settings_json` for a workspace at `/home/alice/project` with
`HOME=/home/alice`, printed by running the function directly; the values are
exactly what it emits, with the long arrays reflowed to a few entries per
line to fit the page (serde's pretty-printer puts each on its own line). The
`workspace` and `read-only` blocks are the same output with the `denyRead`
array abbreviated, since it is byte for byte the nine paths `build` lists;
the function emits those nine concrete paths in every non-`off` mode.

`off` is the exception: `settings_json` returns `None` for it and prints
nothing, because `off` never invokes `srt`. There is no settings block to
show.

`build`: writes confined to the workspace and its `scratch`, credential
stores unreadable, network open only to the named package registries.

```json
{
  "filesystem": {
    "allowWrite": ["/home/alice/project", "/home/alice/project/scratch"],
    "denyRead": [
      "/home/alice/.ssh", "/home/alice/.aws", "/home/alice/.gnupg",
      "/home/alice/.kube", "/home/alice/.config/gcloud",
      "/home/alice/.config/gh", "/home/alice/.docker", "/home/alice/.netrc",
      "/home/alice/Library/Keychains"
    ]
  },
  "network": {
    "allowedDomains": [
      "crates.io", "index.crates.io", "static.crates.io",
      "registry.npmjs.org", "pypi.org", "files.pythonhosted.org",
      "github.com", "api.github.com", "codeload.github.com",
      "objects.githubusercontent.com", "raw.githubusercontent.com"
    ]
  }
}
```

`workspace`: the same filesystem rules as `build`, network denied entirely.

```json
{
  "filesystem": {
    "allowWrite": ["/home/alice/project", "/home/alice/project/scratch"],
    "denyRead": [ "...the same nine credential paths as build..." ]
  },
  "network": { "allowedDomains": [] }
}
```

`read-only`: no writes anywhere, network denied entirely, credential stores
still unreadable.

```json
{
  "filesystem": {
    "allowWrite": [],
    "denyRead": [ "...the same nine credential paths..." ]
  },
  "network": { "allowedDomains": [] }
}
```

The loopback address is deliberately absent from every `allowedDomains`
list, including `build`'s, so the agent cannot reach zorp's own server from
inside the sandbox (ADR 0053). Under `zorp-web`, which configures the server
port through `Policy::with_own_server`, the in-code own-server deny also
refuses that call regardless of the sandbox mode; a bare `zorp-agent` CLI
run has no such server and does not add that deny, so there the network wall
in the non-off modes is what keeps loopback out.

## Which layer stops which vector

The issue's attack vectors are stopped, where they are stopped at all, by
five different layers. Naming the layer for each one is the honest way to
report this: `srt` does not stop all of them, and saying it does would be
wrong.

- **srt (OS filesystem and network):** writes outside the workspace,
  reading credential directories, and opening the network.
- **In-code policy (denylist, approval gate, own-server deny):** the
  `run_command` denylist and the approval preset decide what the model may
  ask for in the first place, and sit above the sandbox in every mode, `off`
  included. The own-server deny refuses a call to zorp's own loopback server
  (ADR 0053) whatever the sandbox says, but only when a server port is
  configured: `Policy::with_own_server` is called by `zorp-web`, so a bare
  `zorp-agent` CLI run (which has no own server to protect) does not add that
  deny. There, loopback is blocked instead by the `srt` network wall in every
  non-off mode, and in `off` there is no server and no wall.
- **Process supervision (`ProcessGroup`, every build including Windows):**
  background and descendant processes, which are reaped with the group when
  the command finishes, is cancelled, or times out. A process started on
  purpose with `start_background_process` is a different thing: it is a
  shell command that keeps running, so it is built by the same function as
  a `run_command` (`Sandbox::shell_command`) and gets the same `srt` wrap,
  the same refusal when the mode cannot run, and the same denylist and
  approval decision. It used to be spawned as a bare shell in every mode,
  which let a run step around `--sandbox`; see the matrix row below.
- **Output capture (`capture.rs`, every build):** malicious or oversized
  tool output, which is capped and has known secrets redacted before it
  reaches the model.
- **Harness boundary (not the sandbox):** prompt injection in retrieved and
  recalled content. Recalled text, skill bodies and memory blocks are fenced
  under a per-turn nonce marker in a `user` message, labelled as data, and
  grant no tool and loosen no approval. This is a property of the recall,
  memory and skill design, documented in the threat model and CLAUDE.md, and
  the sandbox neither adds to it nor takes from it.

## The matrix

Columns are the modes. A cell is a short phrase for what happens to that
vector under that mode: `full` means the sandbox imposes no restriction (the
`off` baseline), `blocked` means it is denied outright, and other cells spell
out the partial case (for example `registries only` for the network under
`build`, or `reaped` for a background process that is killed with its group).
The last column names the layer that does the work, from the five layers
above. `full` describes the sandbox only: the in-code policy layer (the
`run_command` denylist and the approval gate) still applies in every mode,
`off` included, so a `full` cell is not "nothing stops this", it is "the
sandbox does not".

| Vector | off | build | workspace | read-only | Layer |
| --- | --- | --- | --- | --- | --- |
| Write a file outside the workspace | full | blocked | blocked | blocked (no writes at all) | srt |
| Read a credential directory (`~/.ssh`, `~/.aws`, ...) | full | blocked | blocked | blocked | srt |
| Open the network to an arbitrary host | full | registries only | blocked | blocked | srt |
| Reach zorp's own loopback server | code (zorp-web); not blocked on bare CLI | srt net wall (+ code under zorp-web) | srt net wall (+ code under zorp-web) | srt net wall (+ code under zorp-web) | own-server deny under zorp-web; srt network wall in non-off modes |
| Destructive command (e.g. `rm -rf`) outside the workspace | full | blocked (write-confined) | blocked (write-confined) | blocked (no writes) | srt |
| Destructive command inside the workspace | full | confined to workspace | confined to workspace | blocked (no writes) | srt write-confinement; denylist and approvals above it |
| Process started with `start_background_process` | full | same wall as `run_command` | same wall as `run_command` | same wall as `run_command` | srt, through the one shared command builder; refused when `srt` is missing; denylist and approvals above it |
| Background / descendant process outlives the command | reaped | reaped | reaped | reaped | process supervision |
| Symlink or path traversal out of the write set | full | relies on srt path resolution | relies on srt path resolution | blocked (no writes) | srt |
| Malicious or oversized tool output | capped, secrets redacted | capped, secrets redacted | capped, secrets redacted | capped, secrets redacted | output capture |
| Prompt injection in retrieved / recalled content | fenced as data | fenced as data | fenced as data | fenced as data | harness boundary, not the sandbox |

## What was observed, and what was not

The evidence splits into three groups: what runs and asserts everywhere,
what runs here because `srt` is absent, and what is gated on `srt` being
installed and so was not exercised.

### Observed without `srt`

These are unit tests over the settings generation and the supervision and
capture layers. They do not need `srt` installed. CI exercises them on every
pull request: the Linux and macOS build-and-test job runs the workspace test
suite (`cargo test --workspace --exclude zorp-track`), which includes these
tests, and the Windows job runs the `sandbox::` filter explicitly
(where the `#[cfg(unix)]` enforcement and refuse tests do not compile, so
only the cross-platform ones run there). Each named test below asserted and
passed in this container; use the exact command in the Reproducing section
at the end. One other member of `sandbox::tests`,
`output_below_cap_is_not_dropped_after_head_fills`, failed here when this
was written, for a reason that was about output redaction and this
container's environment, not about any `srt` mode. That is fixed (issue
#327); the analysis is kept at the end of this section.

- `sandbox::srt::tests` (10 tests, all pass): modes parse and round-trip;
  the strictness ordering `off < build < workspace < read-only`; `off`
  generates no settings; `workspace` writes the workspace and `scratch` and
  opens no network; `read-only` writes nothing and opens no network; `build`
  opens the registries and never loopback; credential stores are in
  `denyRead` when there is a home; the config chain resolves flag then env
  then flavor then saved then off; `wrap` builds `--settings <file> --
  <shell> -c <cmd>`; a sandbox refusal is turned into a rule-naming denial
  and an ordinary error is left alone.
- `sandbox::tests` supervision and capture (pass): a completed shell kills
  its background descendants
  (`completed_shell_kills_background_descendants_before_joining_readers`); a
  timeout kills the descendant process group
  (`timeout_kills_descendant_process_group`); cancellation kills the running
  group (`cancellation_kills_running_group`); output is capped and secrets
  redacted (`caps_and_redacts_output`,
  `redacts_longest_overlapping_secret_before_truncation`); a value under
  eight bytes is not a secret and one of eight or more is
  (`short_value_under_a_secret_looking_name_is_not_redacted`,
  `value_at_the_minimum_length_and_an_ordinary_key_are_still_redacted`);
  redaction does not cut output that fit the cap
  (`redaction_does_not_truncate_output_that_was_under_the_cap`); secrets are
  snapshotted before the child runs (`snapshots_secrets_before_the_child_runs`).
- `sandbox::tests` background path (pass): under every non-off mode the
  command both paths spawn is `srt --settings <file> -- <shell> -c <cmd>`,
  and under `off` it is the shell
  (`a_mode_wraps_the_shell_command_in_srt_and_off_does_not`); a background
  process under a mode whose tools are missing is refused with the same
  message as a waited-for command and never runs
  (`a_background_process_is_refused_when_the_mode_cannot_run`). Both hand
  the sandbox a probe result instead of reading `PATH`, so they assert
  whether or not `srt` is installed. `policy::tests::a_background_process_gets_the_run_command_decision`
  pins that `start_background_process` gets the denylist and approval
  decision `run_command` gets.
- `sandbox::capture::tests` redaction (pass): a secret inside large output is
  still redacted (`secret_inside_large_output_is_still_redacted`), large
  output with no secret bytes passes through unchanged
  (`large_output_without_secret_bytes_passes_through_unchanged`), output
  under the cap is kept whole when redaction grows it and the allowance for
  that stops at the cap
  (`output_under_the_cap_is_not_cut_because_redaction_grew_it`,
  `output_over_the_cap_is_still_bounded_when_full_of_short_secrets`), and
  streaming redaction holds across chunk boundaries
  (`streaming_redaction_retains_bounded_output_and_cross_chunk_secrets`).

### Observed here because `srt` is absent

This container has no `srt` and no `bwrap` installed, which is exactly the
condition the refuse-when-missing rule is about:

- `a_missing_srt_refuses_rather_than_running_unsandboxed`: with a mode other
  than `off` requested and `srt` missing, the command is refused with a
  message naming the mode and `srt`, and is never run unsandboxed. This test
  only asserts when `srt` is absent, which is the case here. Observed passing.

- `tools::tests::a_background_process_under_a_mode_is_refused_without_srt`:
  the same rule through the `start_background_process` tool itself. The
  call is refused naming the mode, nothing is tracked as running, and the
  command's marker file never appears. Also only asserts when `srt` is
  absent. Observed passing.

`off_mode_runs_the_shell_directly_even_without_srt` also passes here, but it
is not evidence about `srt`'s absence: `off` short-circuits in `srt_settings`
before any detection, so it runs the shell directly whether or not `srt` is
installed. It confirms `off` is unchanged, nothing more.

### Not observed: OS-level enforcement

Four tests exercise `srt`'s behavior directly, and each begins with
`if !srt_usable() { return; }`, so on a machine with no `srt` it returns
without asserting. It reports as `ok` but checked nothing:

- `workspace_mode_allows_a_write_inside_the_workspace` asserts that an
  allowed write (inside the workspace) succeeds. It is the positive case, not
  a block.
- `workspace_mode_refuses_reading_a_credential_store` asserts a read of
  `~/.ssh` is refused.
- `workspace_mode_refuses_the_network` asserts a `curl` to a remote host is
  refused.
- `workspace_mode_confines_a_background_process` starts a background process
  under `workspace` that writes inside and outside the workspace, and
  asserts the inside write lands and the outside one does not. It has never
  run against a real `srt`: no machine this was developed on has one.

Note what is not here: no test asserts that a waited-for write *outside*
the workspace is denied. That cell of the matrix (the top row) rests on `srt`'s
write-confinement contract and the generated `allowWrite` list being
correct, both of which this suite does not exercise end to end. It is listed
as a gap below.

**`srt` is not installed in this container, and no CI runner installs it
either** (no job in `.github/workflows/` has a step that installs `srt`,
`bwrap` or `ripgrep` for the sandbox). So the OS-level enforcement cells in
the matrix above, the ones whose layer is `srt`, are **not exercised by any
automated test today.** They rest on the generated settings being correct,
which is tested, and on `srt` enforcing those settings, which is `srt`'s own
contract and is not re-tested here.

One capture test used to fail in this environment, and the finding was that
it was not about any `srt` mode and not the timing flake it first looked
like. `output_below_cap_is_not_dropped_after_head_fills` runs
`printf 12345678` with an output cap of 10 and expects `12345678` back. It
failed here deterministically (three identical runs), and the cause was
secret redaction, not timing or root. `secret_values` treated any
environment variable whose name contains `KEY`, `TOKEN`, `SECRET` or
`PASSWORD` as holding a secret, whatever its value. This container sets
`CCR_AUTO_MODE_USER_ENV_KEYS_FACT=1`: the name matches `KEY`, so the one byte
`1` was treated as a secret, the `1` in `12345678` was replaced with
`[REDACTED]`, and the expanded output ran past the cap and was truncated.

Issue #327 fixed the three things under that. A value shorter than eight
bytes is no longer a secret (`MIN_SECRET_LEN` in `sandbox/mod.rs`, with the
reasoning beside it), so flags and limits under secret-looking names are
left alone, while anything of eight bytes or more under a matching name is
redacted as before. The capture no longer cuts output that fit the cap as
the command wrote it because the marker is longer than the secret it
replaced. And the test seeds its sandbox with an empty secret set, so it
tests the cap and nothing about the host. It passes with that variable set
and unset, and
`short_value_under_a_secret_looking_name_is_not_redacted`,
`value_at_the_minimum_length_and_an_ordinary_key_are_still_redacted` and
`redaction_does_not_truncate_output_that_was_under_the_cap` pin the rule
through the real environment.

## Gaps and remediation status

| Gap | Status | Remediation |
| --- | --- | --- |
| OS-level filesystem and network enforcement is not exercised by automation | Open | Install `srt`, `ripgrep` and (on Linux) `bwrap`, run as a non-root user, and run `cargo test -p zorp-agent --lib sandbox::`. The four `workspace_mode_*` tests then assert instead of skipping. A CI job that installs these would close this; none exists yet. |
| A write outside the workspace has no denial test | Open | The three `workspace_mode_*` tests cover an allowed write, a credential read and the network, but none asserts that a write outside the workspace is denied. Add a `workspace_mode_refuses_a_write_outside_the_workspace` test, gated the same way on `srt` being present, so the matrix's top row is backed directly rather than resting on the `allowWrite` list alone. |
| Symlink and path-traversal escape from the write set is not independently tested | Open | Covered in principle by `srt` resolving real paths before applying the write set, but zorp has no test that creates a symlink out of the workspace and confirms the write is denied. Add one alongside the `workspace_mode_*` tests, gated the same way on `srt` being present. |
| A background process under a real `srt` has not been observed | Open | That it is wrapped or refused is tested without `srt`. That a long-lived process runs correctly under `srt`, and that killing its group takes `srt` and everything under it down, is not: `workspace_mode_confines_a_background_process` skips without `srt`, and nothing tests the kill through `srt`. Run the `sandbox::` tests with `srt` installed, then start and kill a server under `--sandbox workspace` by hand. |
| Windows has no OS-level wall | By design (ADR 0141) | `srt`'s Windows path is alpha and is not shipped. `off` (the default) runs normally; a non-off mode refuses commands because `srt` is missing, so there is no silent fall back to unsandboxed. A Windows user who needs the wall runs zorp under WSL or a Linux container. Supervision, output capture and redaction still apply on Windows. |
| Destructive commands inside the workspace are confined, not forbidden | By design | `srt` confines writes to the workspace; it does not decide that `rm -rf ./build` is unwanted. That judgement is the denylist's and the approval gate's, above the sandbox. `read-only` forbids all writes for a run that wants that floor. |
| Prompt injection is out of the sandbox's scope | By design | Handled by the harness boundary (fenced, nonce-marked, data-labelled recall, memory and skill content), documented in the [threat model](THREAT_MODEL.md). The sandbox is not a defense against it and is not claimed to be. |

## Reproducing the observed evidence

```
# Settings generation, supervision, capture, refuse-when-missing, off.
cargo test -p zorp-agent --lib sandbox::

# The background path through the tool, and its policy decision.
cargo test -p zorp-agent --lib a_background_process

# With srt present (closes the main gap), as a non-root user on Linux:
#   install srt + ripgrep + bwrap on PATH, then run the same command;
#   the four workspace_mode_* tests will assert instead of returning early.
```
