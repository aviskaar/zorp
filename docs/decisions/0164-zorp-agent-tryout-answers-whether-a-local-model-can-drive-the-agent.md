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
agent, and the same `ZORP_TRACE_FILE` trace. It does not run with `--yes`
as `compat` does; see the next two paragraphs.

**Each run is its own process in its own directory.** The parent runs the
binary it is (`current_exe`) once per task, in a fresh temporary directory,
in its own process group, and kills the group at the timeout. The scripts
and the trace sit beside the working directory, never in it, so the agent
cannot read the check. The child gets a throwaway `ZORP_STATE_DB`, so a
tryout leaves nothing in the conversation store. A sandbox mode
somebody already chose, by flag, variable, flavor or saved setting, is passed
on as chosen. When nobody chose, the run uses `--sandbox workspace` if `srt`
is usable and `off` if it is not. The model,
endpoint and provider are resolved once in the parent and passed as flags;
`--flavor` is not forwarded, because a project flavor would not be found from
a temporary directory.

**A task run is confined without a sandbox.** Most installs have no `srt`,
and the first draft ran the child with `--yes`, so a command a small model
wrote ran on the person's machine behind only the hard denylist. The child
now runs with a hidden `--confined` flag, which is
`ApprovalMode::NonInteractive` plus `Policy::confined_to`
(`zorp-agent/src/policy.rs`),
applied after every flavor override so nothing loosens it. Nothing is asked:
an ask is a no. File tools are allowed, since they already refuse a path
outside the directory. `run_command` is allowed only when its text passes a
check, and denied with the reason otherwise. The check is an allowlist, not
a longer denylist, because the programs that reach a network or run other
text cannot be listed. A command part may start one of about thirty named
programs that only read or write files named in their arguments (`cat`,
`grep`, `echo`, `cp`, `rm`, `tee`), or a script. No word may be an absolute
path, start with `~`, hold `..`, expand a variable or be a brace list
(`{..,x}` expands to `..`), and `cd` is not on the list, so a relative path
stays under the directory. `sed`, `awk`, `find`, `xargs`, `env`, `sort`
(GNU's `--compress-program` runs a file) and every interpreter are out,
because each can run a program or write a file named inside an argument.
The child also registers six tools and no others (`tryout::TOOLS`: read,
list, search, write, patch, run), so skills, the git tools, notes,
background processes and subagents are not there to call, MCP servers are
not started, and the person's flavor persona is left out. The same model is
offered the same tools on every machine. A denial is an
ordinary tool result, and three in a row end the run as `blocked by policy`,
a fail.

**A script runs only if the setup wrote it.** A check of the command text
cannot see `write_file evil.sh` followed by `sh evil.sh`. So the policy
hashes every file in the directory when the child starts, and `sh FILE` runs
only when the file's content is one of those hashes. A renamed copy still
runs. An edited or new script does not. A command that runs a script may
hold nothing else that writes, or the script could change between the check
and the run.

**It is a text check and the block says so.** The line reads `sandbox   off
(shell limited to the task directory by a text check)`. It stops what a
model does by mistake. It does not watch the process: an allowed program
that follows a symbolic link, or reads an argument the check took for data,
is not seen. Nothing on the list makes a link and the setup scripts make
none. Shell syntax the check does not model is refused when it cannot be
parsed, and is a risk when it can. Under `srt` the same check still applies, so the same model is held to
the same rule on every machine, and the operating system enforces the
boundary as well. The check is stricter than a real run: a model that edits
with `sed` is refused and must use the file tools, which costs steps, so a
tryout pass rate is a floor on what the model does unconfined.

**The parent grades, not the child.** The child runs with `--no-verify`. A
pass needs the trace to end `complete` and `verify.sh`, run by the parent, to
exit zero. A step limit, a repeated action, a failed check, three denials
in a row, or a timeout after the model answered is a fail.

**A timeout says what it interrupted.** A slow machine and a looping model
both end at the timeout, and only one of them is helped by a longer one. The
trace's `tool.call` event gains a `call_hash`, a hash of the tool name and
arguments with no argument text in it. When the last six calls hold at most
two distinct hashes, and there are at least four, the reason is `timeout
(repeating)`. The agent's own repeat guard already ends a run on three
identical calls with identical results, so this catches what it does not: two
calls in alternation, or one call whose output keeps changing. Otherwise the
reason is `timeout (slow: N steps in Ts)`, with tokens per second when the
provider reported usage. Both are shapes fixed in code with this program's
own numbers in them.

**A tryout told to end takes its task with it.** The task is in its own
process group, so a SIGTERM or SIGHUP sent to the parent never reached it.
The parent now records both signals (`sandbox/group.rs`, Unix only), the
wait loop kills the group within 50 ms, the temporary directory is removed,
and the parent then dies of the same signal. It does not use `ctrlc`'s
`termination` feature, which would change what SIGTERM means for every
other command in the binary.

**A stopped task is interrupted before it is killed.** The agent runs each
shell command in a process group of its own, so killing the agent's group,
at the timeout or on a signal, left a command that was still running
behind. The parent now sends the group SIGINT, which the agent already
answers by ending its command, waits up to two seconds, and then kills. An
agent blocked on a model that is not answering does not notice and gets the
kill. The agent writes `cancelled` to its trace on the way out, so a run
stopped at the timeout is graded without reading the trace's ending.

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

**The block says which weights, and never guesses.** The same model name at
`Q4_K_M` and at `Q8_0` is two models, and a pass rate without that cannot be
compared. The `weights` line and JSON object hold a quantization, a
parameter size and a source. `ollama`: the endpoint is plain HTTP on
`localhost` or `127.0.0.1`, and a GET of `/api/tags` there lists exactly
this model with `details` (`zorp::detect::ollama_weights`, beside the parser
`zorp --init` uses). `/api/tags` and not `/api/show`, because it is a GET
that sends nothing. `name`: a known suffix in the model id (`q4_K_M`,
`IQ3_XS`, `4bit`, `nvfp4`) and the size `skill_routing` already reads, shown
as `from name` every time. Otherwise `unknown`. Ollama's default
quantization for a tag is not assumed, so `qwen3-coder:30b` on a remote
Ollama reads `quantization unknown, 30B (from name)`. The request goes to
the constant `127.0.0.1`, sends no key, follows no redirect, has 800 ms, is
made after the tasks so it cannot change them, and its failure changes
nothing. What the server returns is kept only if it is a short plain label,
because it lands in a block people paste.

**Not done.** No run against a live model has been made yet, and none under
`srt` or on Windows. The shell check is text and not a boundary; see above.
SIGKILL cannot be caught, so a parent killed that way still leaves its task
running until that task's step limit, and on Windows only Ctrl-C is handled.
Windows reports no RAM. `timeout (repeating)` reads the last six calls only,
so a loop longer than two calls reads as slow.
