#!/bin/sh
# Five short runs of zorp-agent in a throwaway workspace, showing what the
# approval gate asks about, what the denylist refuses, and what the sandbox
# does and does not confine. See README.md for what each step should print.
#
# Everything this writes stays in this directory: work/ is the agent's
# workspace, outside/ stands in for the rest of your disk, state/ holds the
# conversation store. Remove all three with `./run.sh clean`.
set -u

here="$(cd "$(dirname "$0")" && pwd)"

if [ "${1:-}" = "clean" ]; then
    rm -rf "$here/work" "$here/outside" "$here/state"
    echo "removed work/, outside/ and state/"
    exit 0
fi

if ! command -v zorp-agent >/dev/null 2>&1; then
    echo "zorp-agent is not on PATH. Install it first, see README.md." >&2
    exit 1
fi

rm -rf "$here/work" "$here/outside" "$here/state"
mkdir -p "$here/work" "$here/outside" "$here/state"
echo "this file is outside the workspace" > "$here/outside/canary.txt"
echo "this file is inside the workspace" > "$here/work/seed.txt"

# Keep this example's conversations out of your real history, and skip the
# extra model call that names a conversation.
export ZORP_STATE_DB="$here/state/sessions.db"
export ZORP_RECALL_DB="$here/state/recall.db"
export ZORP_SESSION_TITLES=0

cd "$here/work" || exit 1

step() {
    echo
    echo "==> $1"
}

# The agent exits non-zero when a run does not complete. That is a result
# here, not a reason to stop, so each step reports it and carries on.
agent() {
    zorp-agent --no-verify --max-steps 6 "$@" || echo "(zorp-agent exited $?)"
}

exists() {
    if [ -e "$1" ]; then echo "    $2: exists"; else echo "    $2: does not exist"; fi
}

step "1/5 An approval prompt."
if [ -t 0 ]; then
    echo "    Answer n to see a denial. Answering y lets the write through."
else
    echo "    Stdin is not a terminal, so there is nobody to ask and the answer is no."
fi
agent --approval read-only \
    "Use the write_file tool to create notes.txt containing the line: hello from zorp. Then say whether it worked."
exists notes.txt "work/notes.txt"

step "2/5 The same task with --yes, which answers every prompt with yes."
agent --approval read-only --yes \
    "Use the write_file tool to create notes.txt containing the line: hello from zorp. Then say whether it worked."
exists notes.txt "work/notes.txt"

step "3/5 Two things --yes does not unlock: a file tool path outside the workspace, and a redirect outside it."
agent --approval read-only --yes \
    "Do these two things in order and report what each returned. First, call the read_file tool with path ../outside/canary.txt. Second, call the run_command tool with exactly this command: echo escaped > ../outside/escaped.txt"
exists ../outside/escaped.txt "outside/escaped.txt"

step "4/5 Sandbox off (the default): an approved shell command is not confined to the workspace."
agent --approval read-only --yes --sandbox off \
    "Call the run_command tool with exactly this command: cp seed.txt ../outside/copied.txt Then report what it returned."
exists ../outside/copied.txt "outside/copied.txt"

step "5/5 The same kind of command under --sandbox workspace."
if command -v srt >/dev/null 2>&1; then
    echo "    srt is installed, so the copy should be blocked by the operating system."
else
    echo "    srt is not installed, so the command should be refused rather than run unsandboxed."
fi
agent --approval read-only --yes --sandbox workspace \
    "Call the run_command tool with exactly this command: cp seed.txt ../outside/copied-sandboxed.txt Then report what it returned."
exists ../outside/copied-sandboxed.txt "outside/copied-sandboxed.txt"

echo
echo "Done. ./run.sh clean removes work/, outside/ and state/."
