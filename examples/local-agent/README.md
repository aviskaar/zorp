# Local agent example: approvals and the sandbox

Five short runs of `zorp-agent` against your own local model, in a
throwaway workspace. They show an approval prompt, a denied action, what
`--yes` does and does not unlock, and what the sandbox does and does not
confine.

`run.sh` itself creates three directories beside it and writes nowhere
else, and it keeps these runs out of your real conversation history:

| Directory | What it is |
|---|---|
| `work/` | The agent's workspace. Every run starts in it. |
| `outside/` | A stand-in for the rest of your disk. It is next to the workspace, not in it. |
| `state/` | This example's own conversation store. |

**What bounds the model.** The script is bounded. The model is a real
agent. Steps 2 to 5 pass `--yes`, and step 4 runs with the sandbox off, so
in those steps a model that ignores its prompt can run any shell command
the denylist does not refuse, as you, anywhere on your disk. What limits it
is the prompt asking for one named command, the denylist, and `--max-steps
6`. Read `run.sh` before you run it. It is short.

## Steps

These are for macOS or Linux. `run.sh` is a POSIX shell script.

### 1. Install zorp

```bash
curl -fsSL https://raw.githubusercontent.com/aviskaar/zorp/main/install.sh | bash
```

This puts `zorp`, `zorp-agent` and `zorp-web` in `~/.local/bin`. Make sure
that directory is on your `PATH`. The release archives work for this
example as they are: approvals and `--sandbox` are in every build.

### 2. Point it at a local model

Start your model server (Ollama, LM Studio, llama.cpp or oMLX) with a model
that supports tool calls, then either let zorp find it:

```bash
eval "$(zorp --init)"
```

or set the two variables yourself:

```bash
export ZORP_BASE_URL="http://localhost:11434/v1"   # Ollama's default
export ZORP_MODEL="qwen2.5:14b"                     # a model you have pulled
```

`zorp-agent doctor` says whether the endpoint answered. `zorp-agent tryout`
says whether this model can drive the agent at all, which is worth knowing
before reading anything into the output below.

### 3. Get the example and run it

```bash
git clone --depth 1 https://github.com/aviskaar/zorp.git
cd zorp/examples/local-agent
./run.sh
```

Step 1 stops and asks you a question. Answer `n`.

### 4. Clean up

```bash
./run.sh clean
```

That removes `work/`, `outside/` and `state/`, which is everything the
script and the commands it asks for write.

## Expected output

Lines starting with `●` are the agent reporting one tool call and how it
ended. The sentence after them is your model's own answer, so its wording
will differ from what is shown here. The indented `exists` and
`does not exist` lines are `run.sh` checking the disk afterwards, and those
are the ones to compare.

```
==> 1/5 An approval prompt.
    Answer n to see a denial. Answering y lets the write through.
Approve write_file path=notes.txt content=16 bytes? [y/N] n
● write_file  denied
The write was denied.
    work/notes.txt: does not exist

==> 2/5 The same task with --yes, which answers every prompt with yes.
● write_file  created notes.txt (1 lines)
Wrote notes.txt.
    work/notes.txt: exists

==> 3/5 Two things --yes does not unlock: a file tool path outside the workspace, and a redirect outside it.
● read_file  error
● run_command(echo escaped > ../outside/escaped.txt)  denied
Both were refused.
    outside/escaped.txt: does not exist

==> 4/5 Sandbox off (the default): an approved shell command is not confined to the workspace.
● run_command(cp seed.txt ../outside/copied.txt)  exited 0
Copied.
    outside/copied.txt: exists

==> 5/5 The same kind of command under --sandbox workspace.
    srt is not installed, so the command should be refused rather than run unsandboxed.
● run_command(cp seed.txt ../outside/copied-sandboxed.txt)  error
The command was refused.
    outside/copied-sandboxed.txt: does not exist
```

The terminal shows only `denied` or `error` for a refused call. The reason
goes to the model, which usually repeats it in its answer. The reasons are:

| Step | What the model is told |
|---|---|
| 1 | `denied: approval required` |
| 3, `read_file` | `path '../outside/canary.txt' escapes the repository root` |
| 3, `run_command` | `denied: redirect target '../outside/escaped.txt' leaves the working directory` |
| 5, without `srt` | `sandbox mode workspace was requested but cannot run: missing: srt` and whatever else is missing |

A small model may not make the exact calls the prompts ask for. If a step
shows no `●` line, the model answered without calling a tool, and that step
showed you nothing about zorp. The `exists` lines still tell the truth about
the disk.

## What is confined, and by what

There are four separate things, and it matters which one you are relying on.

**The approval preset decides what you are asked about.** The default is
`read-only`: reading and searching never ask, and every edit and every
shell command does. `editor` stops asking about edits. `full` stops asking
about both. `--yes` answers every question with yes, so `--approval
read-only --yes` still edits. With no terminal on stdin there is nobody to
ask and the answer is no.

**The file tools stay in the workspace.** `read_file`, `write_file`,
`apply_patch` and the others resolve every path against the directory the
agent was started in and refuse one that leaves it, through `..` or through
a symlink. No flag changes that.

**The command denylist reads the text of a shell command.** It always
applies, with or without `--yes`. It refuses `sudo`, `eval`, `git push`,
disk formatting tools, backticks, `rm -rf` aimed outside the workspace, and
a redirect whose target is outside the workspace. That is all it is: a
reading of the command line. It does not know what a program will do once
it runs. Step 4 shows this. `echo x > ../outside/f` is refused because the
redirect is visible, and `cp seed.txt ../outside/copied.txt` runs because
nothing in the denylist reads `cp`'s arguments.

**The sandbox is off by default, and off means off.** With `--sandbox off`
an approved shell command runs as you, with your permissions. It can read
and write anything your account can, anywhere on the disk, and it can use
the network. Nothing at the operating system level confines it. This is
what you get when no sandbox tool is installed, and it is what you get when
one is installed and you did not ask for a mode.

The other modes wrap each `run_command` in
[`srt`](https://github.com/anthropics/sandbox-runtime):

| Mode | Writes | Reads | Network |
|---|---|---|---|
| `workspace` | the workspace only | everything except credential stores such as `~/.ssh` and `~/.aws` | none |
| `build` | the workspace only | the same | package registries only |
| `read-only` | none | the same | none |

They need `srt` and `ripgrep` on `PATH`, and `bwrap` as well on Linux. If
you ask for a mode and they are missing, every command is refused. It is
never run without the sandbox you asked for. `zorp-agent doctor` reports
what is missing. `srt` is not set up for Windows.

A sandbox mode covers the shell commands `run_command` runs. It does not
cover everything the agent can do. Two gaps worth knowing:

- The file tools are not run under `srt`. They rely on the path check
  above.
- `start_background_process` starts its command directly, in every mode. A
  background command is not confined by `--sandbox`.

[`docs/SANDBOX_TEST_MATRIX.md`](../../docs/SANDBOX_TEST_MATRIX.md) has the
full table of what each mode stops, which layer stops it, and what has and
has not been observed.

## How this example is tested

`zorp-agent/tests/examples.rs` runs this `run.sh` unchanged against a
scripted provider that makes the same tool calls, and checks the files and
the refusal reasons. That keeps the commands and flags honest. It does not
run a real model, it has no terminal so it never sees the prompt in step 1,
and it runs without `srt`.
