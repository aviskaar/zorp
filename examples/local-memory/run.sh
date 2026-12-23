#!/bin/sh
# Two short conversations, an index over them, and two ways of reading it
# back: a search a person reads, and a turn that puts what was found in
# front of the model. See README.md for what each step should print.
#
# Everything this writes stays in this directory, under state/. Remove it
# with `./run.sh clean`.
set -u

here="$(cd "$(dirname "$0")" && pwd)"

if [ "${1:-}" = "clean" ]; then
    rm -rf "$here/work" "$here/state"
    echo "removed work/ and state/"
    exit 0
fi

if ! command -v zorp-agent >/dev/null 2>&1; then
    echo "zorp-agent is not on PATH. Build it first, see README.md." >&2
    exit 1
fi

# Asked of the help rather than by running `recall`: a build without the
# feature has no such subcommand, takes the word as the start of a task and
# sends it to the model.
help="$(zorp-agent --help)"
if ! echo "$help" | grep -q '^  recall '; then
    echo "This zorp-agent was built without the recall feature, and the release" >&2
    echo "archives are. Build one with it, see README.md:" >&2
    echo "  cargo build --release -p zorp-agent --features memory" >&2
    exit 1
fi

rm -rf "$here/work" "$here/state"
mkdir -p "$here/work" "$here/state"

# This example's own conversation store and index, so the search below
# finds these two conversations and nothing from your real history.
export ZORP_STATE_DB="$here/state/sessions.db"
export ZORP_RECALL_DB="$here/state/recall.db"
export ZORP_SESSION_TITLES=0

cd "$here/work" || exit 1

step() {
    echo
    echo "==> $1"
}

step "1/4 Two conversations to remember."
zorp-agent --no-verify --max-steps 3 \
    "For the record: our release train leaves on the second Tuesday of each month, and Priya owns the release checklist. Do not call any tools. Reply with one sentence confirming it." \
    || echo "(zorp-agent exited $?)"
zorp-agent --no-verify --max-steps 3 \
    "For the record: the office coffee machine needs descaling with citric acid every six weeks. Do not call any tools. Reply with one sentence confirming it." \
    || echo "(zorp-agent exited $?)"

step "2/4 Index them. Each message is embedded by the model at ${ZORP_EMBED_URL:-http://127.0.0.1:11434}."
zorp-agent recall --index || exit 1

step "3/4 Search by meaning. The query shares no keyword with the 'release train' message."
zorp-agent recall --limit 2 "when do we ship the next version" || exit 1

step "4/4 Ask with --recall: what was retrieved is printed, then handed to the model."
if echo "$help" | grep -q -- '--recall'; then
    zorp-agent --recall --no-verify --max-steps 3 \
        "Going by our earlier conversations, when do we ship the next version and who owns the checklist? Do not call any tools." \
        || echo "(zorp-agent exited $?)"
else
    echo "    Skipped: this build has recall but not memory. Build with --features memory for --recall."
fi

echo
echo "Done. ./run.sh clean removes work/ and state/."
