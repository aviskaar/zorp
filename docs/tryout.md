# Tryout: can your model drive the agent?

```bash
zorp-agent tryout
```

It runs eighteen small agent tasks against the model you have configured and
prints one block you can paste anywhere:

```text
zorp tryout (zorp 0.9.0)
model     qwen3-coder:30b
endpoint  ollama, loopback
hardware  Apple M3 Pro, 36 GB RAM, macOS 15.6 (aarch64)
sandbox   off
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
  or `timeout`.
- **not run**: nothing was measured. The setup failed, the agent did not
  start, the model never answered, a request to the model failed, or you
  pressed Ctrl-C. These are
  never counted as fails, and the pass rate is over attempted tasks only. If
  nothing could be attempted, the rate reads n/a and the exit code is 1; run
  `zorp-agent doctor` to see whether the endpoint answers.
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

The block has the model name, the kind of endpoint, the CPU model, RAM and OS
version. It has no URL, no API key, no hostname, no username and no path. A
remote endpoint reads `openai-compatible, remote` and its host is not named.
A model that is named by a file path is cut down to the file name. The JSON
file holds the same fields plus per-run numbers.

The path of the JSON file is printed after the block, on stderr, because it
contains your home directory.

## What it runs on your machine

The agent runs with `--yes`: commands the model writes are run without
asking. Its file tools cannot leave the temporary directory. Its shell
commands can, unless `srt` is installed, in which case `tryout` uses
`--sandbox workspace` by default. A sandbox mode you have already chosen, by
flag, `ZORP_SANDBOX`, flavor or saved setting, is used as it is. The block
says which it was. The hard
denylist applies either way. See `docs/THREAT_MODEL.md`.

The setup and check scripts are zorp's own. They use a POSIX shell, write
only inside the task directory, and need no network, root or package. On
Windows they run under Git Bash, like every other command.

A tryout does not add to your conversation list.

## From the browser and the Mac app

Settings has a "Test this model" button under the model form, and first-run
setup offers it on its last step. It runs this same command against the
model you have connected. By default it runs a quick five of the eighteen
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
