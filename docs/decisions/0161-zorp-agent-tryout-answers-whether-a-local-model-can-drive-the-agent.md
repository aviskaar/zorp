---
status: accepted
date: 2026-12-22
---

# `zorp-agent tryout` answers whether a local model can drive the agent

**Decision:** An installed user runs `zorp-agent tryout` to find out whether
the model on their machine can drive this agent. It runs eighteen small agent
tasks with no Docker and prints one block that is safe to paste: pass rate,
speed and hardware. The same result is written as JSON.

**It is a `zorp-agent` subcommand.** The release tarball and `install.sh`
ship `zorp`, `zorp-agent` and `zorp-web`. `zorp-eval` does not ship, and its
defaults assume a source checkout. `doctor` already lives in `zorp-agent`
and answers the question next to this one: does the endpoint answer.

**It is not called `bench`.** `zorp-eval bench` means public quiz benchmarks
(ADR 0131), and `harness`, `compat` and `eval` are taken too. `tryout` says
what it is: you try the model out.

**The tasks are compiled in.** They are `prompt.md`, `setup.sh` and
`verify.sh` from `zorp-eval/evals/compat-pilot`, read with `include_str!`,
so there is one copy of each task and no new dependency. Nothing is fetched.

**Eighteen of the twenty-four ship.** A task ships when its setup and check
need only a POSIX shell, write only inside their own directory, and need no
network, root or package. `evidence_before_claim` is out because its check
passes on an untouched directory. `vafc_compile_c`, `lms_backend_only`,
`saa_fix_one_test`, `vafc_generate_docs` and `verify_ordering` are out
because they need `gcc`, `python3` or `pytest`: on a Mac without the Command
Line Tools those are stubs that open an installer. The eleven tasks in
`evals/smoke` need git, node, openssl, pip, docker, gcc, sqlite3 or cargo and
are all out. Two tests hold the list to this: one reads every script for
installers, network tools and outside paths, and one runs every setup and
check with no model and requires the check to fail.

**The runner is not `zorp-eval`'s.** `runner::run_suite` is tied to a
manifest, contracts and SQLite, and it runs tasks in place inside the
checkout. `zorp-agent` cannot depend on `zorp-eval` without shipping all of
that. What is reused is the contract: the same task files, the same one-shot
agent with `--yes`, and the same `ZORP_TRACE_FILE` trace.

**Each run is its own process in its own directory.** The parent runs the
binary it is (`current_exe`) once per task, in a fresh temporary directory,
in its own process group, and kills the group at the timeout. The scripts
and the trace sit beside the working directory, never in it, so the agent
cannot read the check. The child gets a throwaway `ZORP_STATE_DB`, so a
tryout leaves nothing in the conversation store. File tools are confined to
the directory. Shell commands are confined only under `srt`. A sandbox mode
somebody already chose, by flag, variable, flavor or saved setting, is passed
on as chosen. When nobody chose, the run uses `--sandbox workspace` if `srt`
is usable and says `sandbox off` in the block if it is not. The model,
endpoint and provider are resolved once in the parent and passed as flags;
`--flavor` is not forwarded, because a project flavor would not be found from
a temporary directory.

**The parent grades, not the child.** The child runs with `--no-verify`. A
pass needs the trace to end `complete` and `verify.sh`, run by the parent, to
exit zero. A step limit, a repeated action, a failed check, or a timeout
after the model answered is a fail.

**A measurement that did not happen is not a zero.** A failed setup, a model
that never answered, a failed request and a cancelled run are `not run`.
They are counted beside the attempted runs and never among them. With
nothing attempted the pass rate reads n/a and the exit code is 1. Tokens per
second counts only replies whose usage the provider reported, and reads n/a
when none did. For that the trace's `turn` event gains an optional
`output_tokens`.

**The block is for pasting.** Reasons come from a fixed list in code. A
provider's error text carries the URL, so it is never copied. The endpoint
is described (`ollama, loopback`, `openai-compatible, remote`) and never
quoted. A model named by a file path is cut to its file name. Hardware is
the CPU model, RAM and OS version. Tests feed the formatter a URL with
credentials and a model path under a home directory, and grep the whole
binary's output for the address, the key and the home directory.

**Not done.** No run against a live model has been made yet, and none under
`srt` or on Windows. A parent killed by a signal other than Ctrl-C leaves its
current child running until that child's step limit. Windows
reports no RAM. A timeout cannot tell a slow machine from a looping model
once the model has answered; both are a fail labelled `timeout`.
