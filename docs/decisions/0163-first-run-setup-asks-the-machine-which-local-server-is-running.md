---
status: accepted
date: 2026-12-22
---

# First-run setup asks the machine which local server is running

**Decision:** `zorp --init` looks for a local model server before it asks
anything. It lists what answered and the models installed there, and offers
that base URL and one installed model as defaults. The code is
`zorp::detect` (`src/detect.rs`), in the root crate so `zorp-agent` can use
it too.

**Why.** The prompt used to ask for a base URL and a model name with nothing
to go on. A person who had just installed Ollama or LM Studio had to know a
port and type a model tag from memory, and a wrong tag fails later, somewhere
less obvious.

**Loopback only, and the addresses are constants.** The sweep goes to
`127.0.0.1` on the default ports of the servers this repo already names:
Ollama 11434, LM Studio 1234, llama.cpp 8080 and oMLX 8000. No address comes
from the environment, a file or a response, no name is resolved and redirects
are off. It asks `GET /v1/models`, and Ollama's `/api/tags` for sizes. A port
counts as a model server only when the body is a model list, because 8080 and
8000 are often something else.

**No credentials on the sweep.** `ZORP_API_KEY` is never sent to a port
nobody has confirmed. A port that answers 401 is reported as wanting a key
and is never a default. A model id is another process's text, so control
characters are dropped before it is printed.

**It cannot hang setup.** The probes run in parallel on their own agent with
800 ms each. `zorp::http_agent` is for model traffic and would wait fifteen
minutes on a port that accepts and says nothing.

**The suggestion is a guess and says so.** No list of tested models exists in
this repo, so none was invented. `suggest` picks among installed models only:
it skips names that are not chat models (embedders), prefers a model that
fits in memory, then a name that says coding, then a family that usually
ships a tool-calling template, then the largest that fits. Fit means at most
60 percent of total memory, using the size the server reported or else a
guess from a parameter count in the name at 0.7 GB per billion. Memory is
read from `/proc/meminfo` or `sysctl hw.memsize`, with no new dependency, and
is unknown elsewhere, in which case size is not used. The prompt says
"suggested" and "a guess, not a tested pick", never "recommended".

**Scripted setup is unchanged.** The sweep runs only when stdin is a
terminal. Piped answers get the old fixed prompts, where a blank line means
"not set". With a person at the keyboard and a server found, Enter accepts
the default, so the export lines name the server that was found and not the
built-in 11434. Everything a person reads goes to stderr, because stdout is
`eval`ed.

**`zorp-agent chat` runs the same sweep on a bare first run.** When no base
URL comes from a flag, the environment, a flavor or the saved file, no model
is set either, and stdin and stdout are both a terminal, `chat` sweeps once
before it resolves anything and shows the listing `--init` shows, from the
same code (`pick_detected` beside `init_exports_detected`). It asks for the
base URL and the model only, with what was found as the defaults, and the
answer is used for that session as if it had been `--base-url` and `--model`.
Nothing is saved, so the next bare start asks again; `zorp-agent config set`
is how a choice is kept. Configured is decided by where the value came from
and not by what it is: `--base-url http://localhost:11434/v1` is somebody
saying where the model is, and gets no sweep. The sweep is not called at all
when any of those conditions fails, so a one-shot task, a pipe, `resume` and
every configured start cost what they did before. With nothing found it says
so in one line and goes on as before.

**Also.** `zorp-agent`'s Ollama model picker uses the same parser and marks
the same suggestion, and Enter takes it. It is unchanged, and still runs for
the default Ollama URL whenever the sweep above did not produce a model.
`doctor` does not run the sweep: it reports on the endpoint that is
configured, and probing other ports there would change a report people
script against.

**Limits.** Total memory is the wrong budget on a machine with a discrete
GPU. A size guessed from a name assumes 4-bit weights. The name lists are
hints and will age.
