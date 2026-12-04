#!/usr/bin/env bash
# Code Intelligence: accuracy, performance and read-only checks (#371).
#
#   evals/code_intel/run.sh [<tree> <edit-file>]...
#
# Prints two tables. Accuracy is precision and recall of resolved callers
# against the hand-labelled fixtures in evals/code_intel/fixtures, with
# unresolved candidates counted on their own. Performance indexes a copy of
# this repository, and of every <tree> given, and reports a full index, an
# unchanged refresh, a one-file edit refresh, peak memory and whether the
# copy was left byte identical.
#
# Indexing runs with the network unshared when `unshare -rn` works here, so
# a fetch would fail rather than pass unnoticed; the script says which.
#
# Gates nothing, like `bench`. Record the numbers in
# docs/decisions/0154-code-intelligence.md by hand.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
cd "$repo"
cargo build --release --locked -p zorp-code-intel --example code_eval >&2
bin="$repo/target/release/examples/code_eval"

offline=()
if unshare -rn true 2>/dev/null; then
  offline=(unshare -rn)
  echo "network: off for every run (unshare -rn)"
else
  echo "network: could not be turned off here; runs had it available"
fi
echo

echo "## Accuracy"
"${offline[@]}" "$bin" accuracy "$here/fixtures"
echo
echo "## Performance"
"${offline[@]}" "$bin" perf "$repo" zorp-code-intel/src/lib.rs
while [ "$#" -ge 2 ]; do
  "${offline[@]}" "$bin" perf "$1" "$2" | tail -n 1
  shift 2
done
