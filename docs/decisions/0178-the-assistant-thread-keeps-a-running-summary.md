---
status: accepted
date: 2026-12-30
---

# The Assistant thread keeps a running summary, for the person only

**Decision:** The Assistant tab shows a short summary of its one long
conversation, at the top of the side pane. After a turn ends, if about 500
tokens of new conversation have built up since the last summary, one model
call folds the previous summary and the new messages into a new summary.

**Why.** The Assistant ([0159](0159-the-assistant-is-one-long-thread-with-tasks-and-a-scheduler.md)) is a single chat that never
ends, so what was asked and settled scrolls out of sight.

**Folding.** The call is shown the old summary and the messages after it,
never the whole thread, so a refresh costs the same at any length. Only what
the two sides said is shown and counted. Tool calls and results are not. One
refresh takes at most 24,000 bytes and the first 4,000 characters of a
message. A thread that was already long is caught up over a few turns, oldest
first, so nothing is skipped. An ordinary long answer is more than 500 tokens
by itself, so in practice this is close to one extra call per turn, and never
more than one.

**Why not the compaction summary.** [0115](0115-context-compaction-summarizes-with-the-model-and-the-summary.md)
writes one only when the window fills or somebody types `/compact`, leaves
out the latest exchanges, and may run to 12,000 characters because the model
has to work from it. A person wants something current that fits in a narrow
pane. Its row also decides what the next turn is seeded with, so writing this
summary there would change what the model sees. What the two share is shared
in code: the fenced transcript and the cleaning of the reply. The call itself
is the one that titles a conversation, on the conversation's own connection
and with no reasoning mode.

**The summary is never evidence.** It is in two columns on `sessions`, the
text and the seq of the last message it covers, and never in `messages`. So
recall does not index it, memory does not quote it, and no turn is seeded with
it. Its only reader besides the person is the next refresh. Deleting the
conversation deletes it, and a branch does not copy it. The reply is cleaned
and cut to 2,000 characters in code, and the app draws it as plain text.

**It cannot hurt a turn.** It runs on its own thread after the reply and the
`done` event have gone out. A failed or empty reply writes nothing, keeps the
old summary, and leaves the same messages for the next turn to try. One runs
at a time. A write that finds a newer summary in place is dropped.

**Not done.** Other conversations have no summary. The browser has no
Assistant tab, so `web/` does not change. There is no switch to turn it off.
Memory items in the pane are later work.
