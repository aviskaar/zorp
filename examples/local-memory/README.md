# Local memory example: index a conversation, recall it, see what came back

Two short conversations with your own local model, an index built over
them, and two ways of reading it back:

- `zorp-agent recall`, a search you read yourself. The model sees nothing.
- `zorp-agent --recall`, a turn that looks up earlier conversations first,
  prints the lines it found, and hands them to the model.

Conversation text is embedded by a model on this machine. The embedding
endpoint has to be a loopback address. A remote one is refused by name, and
there is no fallback: with no local embedder, recall says so and does
nothing.

`run.sh` keeps its own conversation store and index in `state/` beside
itself, so it does not read or write your real history.

## Which build this needs

**The release archives and `install.sh` do not include recall.** They are
built with default features, and this is behind two that are off by
default:

| Feature | What it adds |
|---|---|
| `recall` | `zorp-agent recall` and `/recall` in chat |
| `memory` | `--recall` on a turn. Turns on `recall` too. |

So this example needs a build from source. `run.sh` checks before it does
anything and stops with this same instruction if the binary on your `PATH`
has no `recall` command.

## Steps

These are for macOS or Linux. `run.sh` is a POSIX shell script.

### 1. Build zorp-agent with memory

You need Rust 1.95 or newer ([rustup.rs](https://rustup.rs)) and a C
compiler, because SQLite is compiled in: the Xcode command line tools on
macOS (`xcode-select --install`), or `build-essential` on Debian and
Ubuntu.

```bash
git clone --depth 1 https://github.com/aviskaar/zorp.git
cd zorp
cargo build --release -p zorp-agent --features memory
export PATH="$PWD/target/release:$PATH"
```

Check it: `zorp-agent --help` should list `recall` under Commands and
`--recall` under Options.

### 2. Start a local embedder

Recall talks to Ollama's `/api/embeddings` and to nothing else, whichever
server your chat model runs on.

```bash
ollama serve                      # if it is not already running
ollama pull nomic-embed-text
```

The defaults are `http://127.0.0.1:11434` and `nomic-embed-text`. Change
them with `ZORP_EMBED_URL` and `ZORP_EMBED_MODEL`. The URL must still be on
this machine.

### 3. Point it at a local chat model

Any OpenAI-compatible local server works for the chat half.

```bash
export ZORP_BASE_URL="http://localhost:11434/v1"   # Ollama's default
export ZORP_MODEL="qwen2.5:14b"                     # a model you have pulled
```

If you also have the release install, `eval "$(zorp --init)"` finds a
running local server and prints these two lines for you.

### 4. Run it

```bash
cd examples/local-memory
./run.sh
```

### 5. Clean up

```bash
./run.sh clean
```

That removes `work/` and `state/`. Nothing else was written. The embedding
model stays in Ollama until you `ollama rm nomic-embed-text`.

## Expected output

This is the output of the scripted test run described at the bottom, with
the embedder address changed to the default. Your model's answers will be
worded differently and the ids will differ. What should match is the shape,
and which conversation comes first in step 3.

```
==> 1/4 Two conversations to remember.
Noted: the release train leaves on the second Tuesday.
Noted: the coffee machine is descaled every six weeks.

==> 2/4 Index them. Each message is embedded by the model at http://127.0.0.1:11434.
zorp-agent: bringing the index up to date...
zorp-agent: indexed 2, skipped 0, removed 0

==> 3/4 Search by meaning. The query shares no keyword with the 'release train' message.
For the record: our release train leaves on the secon...
  18f3c715  message 2, written by the assistant, a model's earlier answer
  Noted: the release train leaves on the second Tuesday.

For the record: the office coffee machine needs desca...
  18f3c715  message 2, written by the assistant, a model's earlier answer
  Noted: the coffee machine is descaled every six weeks.

Continue one with `zorp-agent resume <id>`.

==> 4/4 Ask with --recall: what was retrieved is printed, then handed to the model.
recalled 4 lines from earlier conversations:
  18f3c715  For the record: our release train leaves on the second Tuesday of each month, and Priya owns the release checklist. Do not call any tools. Reply with one sentence confirming it.  message 1, written by you
  18f3c715  For the record: our release train leaves on the second Tuesday of each month, and Priya owns the release checklist. Do not call any tools. Reply with one sentence confirming it.  message 2, written by the assistant, a model's earlier answer
  18f3c715  For the record: the office coffee machine needs descaling with citric acid every six weeks. Do not call any tools. Reply with one sentence confirming it.  message 2, written by the assistant, a model's earlier answer
  18f3c715  For the record: the office coffee machine needs descaling with citric acid every six weeks. Do not call any tools. Reply with one sentence confirming it.  message 1, written by you
The second Tuesday of each month, and Priya owns it.
```

How to read it:

- **Step 2** is the index. `indexed 2` is two conversations. Run
  `zorp-agent recall --index` again on an unchanged store and they are
  `skipped`, with no embedding call made.
- **Step 3** is what was retrieved, one block per conversation: its title,
  then the id, which message matched and who wrote it, then the matching
  line. The release conversation should be first, found by a query that
  shares no word with it. Which of its two messages matches best depends on
  the embedding model. The coffee conversation is listed second because the
  script asks for two results and there are only two to give.
- **Step 4** names each line it is about to hand to the model before the
  model answers: the conversation it is from, the conversation's title, its
  position there and who wrote it. A line a model wrote earlier is labelled
  as a model's earlier answer, not as a fact. The model gets the text of
  those lines as quoted reference data.
- The short id is the start of a timestamp. Both conversations show the
  same one above because the scripted run finished both within a few
  seconds. With a real model they usually differ.

If step 2 fails with `no local embedder answered`, Ollama is not running or
the embedding model is not pulled. Nothing was sent anywhere else.

## How this example is tested

`zorp-agent/tests/examples.rs` runs this `run.sh` unchanged against a
scripted chat provider and a loopback stand-in for the embedder, when
`zorp-agent` is built with `recall`. It checks that both conversations are
indexed, that the release one ranks first, and that the recalled line
reaches the model. It does not run a real chat model or a real embedding
model, so it says nothing about how well `nomic-embed-text` ranks these
two sentences.
