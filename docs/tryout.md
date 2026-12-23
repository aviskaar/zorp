# Tryout: can your model drive the agent?

```bash
zorp-agent tryout
```

It runs eighteen small agent tasks against the model you have configured and
prints one block you can paste anywhere:

```text
zorp tryout (zorp 0.9.0)
model     qwen3-coder:30b
weights   Q4_K_M, 30.5B (from ollama)
endpoint  ollama, loopback
hardware  Apple M3 Pro, 36 GB RAM, macOS 15.6 (aarch64)
sandbox   off (shell limited to the task directory by a text check)
limits    20 steps, 300s per task, 1 run(s) each

passed    15 of 17 attempted (88%), 1 not run
speed     41.2 output tokens/sec
steps     4 median per task
time      6m 12s total

  pass     dbr_hidden_flag            5 steps    21.4s
  fail     dbr_typo_script           20 steps    88.0s  step limit
  not run  vafc_update_checksum                   0.1s  setup failed
  ...
```

The numbers above are an illustration of the layout, not a measurement.

## What it does

Each task is a prompt, a setup script and a check. For each one, `tryout`
makes a fresh temporary directory, runs the setup, runs the agent there with
the prompt, and then runs the check. There is no Docker. The tasks are
compiled into the binary and nothing is downloaded.

The model, endpoint and provider are the ones a plain `zorp-agent "..."` run
would use, so `--model`, `--base-url` and `--provider` work the same way, and
so do the model settings of a flavor. A flavor's persona and tool list are not
carried into the task runs. `zorp-agent config` shows what is set.

## What the lines mean

- **pass**: the agent said it was done and the check agrees.
- **fail**: the model answered and the task was not done. The reason is one
  of `check failed`, `step limit`, `repeated one action`, `blocked by policy`
  or a timeout. A timeout says what the run was doing when it was cut off:
  `timeout (repeating)` when its last calls were the same one or two over
  and over, which a longer timeout will not fix, and otherwise
  `timeout (slow: 4 steps in 300s, 3.1 tokens/sec)`, which one might.
- **not run**: nothing was measured. The setup failed, the agent did not
  start, the model never answered, a request to the model failed, or you
  pressed Ctrl-C. These are
  never counted as fails, and the pass rate is over attempted tasks only. If
  nothing could be attempted, the rate reads n/a and the exit code is 1; run
  `zorp-agent doctor` to see whether the endpoint answers.
- **weights**: the quantization and the parameter count, and where that
  came from. `from ollama` is what the Ollama on this machine states for
  exactly that model. `from name` was read off the model name (`q4_K_M`,
  `4bit`, `30b`) and is only as good as the name. `unknown` means nobody
  said: a default quantization is never assumed. One model name at two
  quantizations is two different results, so compare this line first.
- **speed**: output tokens over the time the model took, counting only
  replies whose usage the provider reported. It reads n/a when none did. The
  time includes reading the prompt, so it is lower than a raw generation rate.
- **steps**: the median number of model replies per attempted task.

## Flags

| Flag | Default | |
|------|---------|--|
| `--tasks a,b` | all | Only these tasks. |
| `--list` | | Print the task names and exit. |
| `--reps N` | 1 | Run each task N times. |
| `--timeout SECS` | 300 | Kill one run of one task after this long. |
| `--max-steps N` | 20 | The agent's step limit for each run. |
| `--sandbox MODE` | see below | `off`, `workspace`, `build` or `read-only`. |
| `--out PATH` | dated file | Where the JSON result goes. |

`--max-steps` and `--sandbox` are the agent's own flags. Any flag can go
before or after `tryout`.

## What is safe to share

The block has the model name, its quantization and size, the kind of
endpoint, the CPU model, RAM and OS version. It has no URL, no API key, no hostname, no username and no path. A
remote endpoint reads `openai-compatible, remote` and its host is not named.
A model that is named by a file path is cut down to the file name. The JSON
file holds the same fields plus per-run numbers.

To fill in the weights line, `tryout` makes one request after the tasks
finish, and only when the endpoint is plain HTTP on this machine
(`localhost` or `127.0.0.1`): a GET of `/api/tags` on that port, with no API
key, no redirect and 800 ms to answer. No other machine is ever asked. If it
fails, or the server is not Ollama, the name is used and the run is not
affected.

The path of the JSON file is printed after the block, on stderr, because it
contains your home directory.

## What it runs on your machine

A small model makes mistakes, so a task run gets much less than a normal
`zorp-agent` run. Nobody is asked anything and nothing waits on a prompt:
whatever is not allowed below is refused, the model is told why, and three
refusals in a row end the task as a fail with `blocked by policy`.

- **Tools.** A task run has six tools and no others: `read_file`,
  `list_files`, `search_text`, `write_file`, `apply_patch` and
  `run_command`. No skills, no git tools, no notes, no background
  processes, no subagents, no web search and no MCP servers, whatever is
  installed or configured, so the same model gets the same tools on every
  machine. A persona from your own flavor is left out for the same reason.
- **Files.** The file tools read and write inside the task's temporary
  directory and refuse any path that leaves it.
- **Shell.** A command runs only if every part of it passes a check:
  - The program is one of `ls cat head tail wc grep echo printf pwd true
    false test [ export touch mkdir cp mv rm chmod tee uniq cut tr diff cmp
    nl basename dirname seq`.
  - Or it is a script (`sh FILE`, `bash FILE`, `./FILE`) whose content is
    exactly a file the task's setup put there. A script the model wrote or
    edited does not run. A script runs in a command of its own, with
    nothing beside it that writes.
  - No word is an absolute path, starts with `~`, holds `..`, expands a
    variable, or is a brace list such as `{..,x}`. There is no `cd`, so the
    shell stays in the task directory.
  - No `sh -c`, `eval`, `source`, pipe into a shell, backticks or
    subshell. `$(...)` is held to the same rules.
  - `PATH`, `IFS`, `LD_*` and the like cannot be set.

This is a check on the text of a command. It is not a sandbox. It stops the
mistakes a model makes: `rm -rf ~`, `curl ... | sh`, `pip install`, a
write to `/etc`. What it does not cover:

- It does not watch the process. An allowed program that follows a symbolic
  link out of the directory, or has an option the check took for data, is
  not seen. Nothing allowed makes a link, and the list holds only programs
  with no known option that runs another program.
- Shell syntax the check does not model could get a word past it. It
  refuses what it cannot parse, but it is a reading of text, not the shell.
- Commands run with your environment variables and as you, so an allowed
  command can read any file in the task directory and print it to the model
  you configured. It cannot name a file outside it.
- The setup and check scripts, which are zorp's own, run unchecked.

It is also stricter than a real run, so a model that edits with `sed` or
`python` is told no and has to use the file tools, which costs it steps.

If `srt` is installed, `tryout` also uses `--sandbox workspace` by default,
and that is a real boundary enforced by the operating system. A sandbox mode
you have already chosen, by flag, `ZORP_SANDBOX`, flavor or saved setting, is
used as it is. The block's `sandbox` line says which it was. The hard
denylist applies either way. See `docs/THREAT_MODEL.md`.

The setup and check scripts are zorp's own. They use a POSIX shell, write
only inside the task directory, and need no network, root or package. On
Windows they run under Git Bash, like every other command.

Ctrl-C stops the run and prints what finished. If the `tryout` process is
ended with SIGTERM or by closing its terminal (SIGHUP), it stops the task it
was running first and then ends. A task that is stopped, there or at the
timeout, is interrupted so it can end the command it is running, and killed
two seconds later if it has not gone. `kill -9` cannot be caught, so the task
then runs on until its own step limit.

A tryout does not add to your conversation list.

## Models we have run

One run of all eighteen tasks per model, on 2026-12-23, with the build of
commit `4de3397` (zorp 0.9.0). Every model was served by Ollama 0.40.25 on
one machine: Apple M5 Pro, 48 GB RAM, macOS 26.7.3. Sandbox off, 20 steps and
300 seconds per task, the defaults. Nothing was left out: these are all the
chat models that were installed on that machine.

| Model | Weights, as the block printed them | Passed | Output tokens/sec | Total time | Failed tasks |
|-------|------------------------------------|--------|-------------------|------------|--------------|
| `qwen3.6:35b-a3b-nvfp4` | nvfp4, size unknown (from ollama) | 18 of 18 | 97.4 | 1m 15s | none |
| `qwen4:latest` | unknown | 18 of 18 | 68.2 | 1m 34s | none |
| `inkling-2-mini:26b-a5b-nvfp4` | nvfp4, 26B (from name) | 16 of 18 | 51.7 | 6m 54s | `dbr_missing_env`, `nsbe_read_log` |
| `muse-glimmer-1.5:latest` | nvfp4, size unknown (from ollama) | 16 of 18 | 24.1 | 10m 06s | `dbr_hidden_flag`, `dbr_missing_env` |
| `Distendo/zen-pro:latest` | Q4_K_M, 8.2B (from ollama) | 15 of 18 | 46.7 | 8m 38s | `dbr_hidden_flag`, `dbr_missing_env`, `dbr_wrong_dir` |

Every failure was `check failed`: the model said it was done and the check
disagreed. No task hit the step limit, timed out or went unrun.

How far to trust this:

- It is one run each. A model that passed 16 may pass 15 or 17 next time, so
  a gap of one or two tasks between two rows is not a ranking.
- It is one machine. Speed on yours will differ, and a model that needs more
  memory than you have will not load at all.
- The tasks are small. Passing all eighteen says the model can hold this
  agent's tool loop, not that it can do a day's work.
- Ollama loaded `Distendo/zen-pro` with a 40,960 token context and the other
  four with 262,144.

Run `zorp-agent tryout` on your own model and hardware and post the block in
a discussion or an issue. A result from a machine we do not have is worth
more than another row from this one.

## From the browser and the Mac app

Settings has a "Test this model" button under the model form, and first-run
setup offers it on its last step. It runs this same command against the
model you have connected. By default it runs a quick six of the eighteen
tasks; tick "Run every task" for all of them. The card says which it was.
"Copy result" copies the block above exactly as the terminal prints it, and
Cancel stops the task that is running. The server needs the `zorp-agent`
program beside it or on `PATH`, and says so when it is missing. See
[ADR 0168](decisions/0168-test-this-model-runs-the-tryout-from-the-settings-screen.md).

## How it differs from the other evals

`zorp-eval compat`, `harness` and `bench` are for people working on zorp from
a source checkout. `bench` scores public quiz benchmarks. `tryout` ships in
the installed binary and answers one question about your machine. See
[ADR 0164](decisions/0164-zorp-agent-tryout-answers-whether-a-local-model-can-drive-the-agent.md).
