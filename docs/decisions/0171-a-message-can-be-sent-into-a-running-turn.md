---
status: accepted
date: 2026-12-23
---

# A message can be sent into a running turn

**Decision:** A person can steer a turn while it runs. In the browser,
Control+Enter (Command+Enter on a Mac) sends what is typed, and everything
already queued, into the running turn. Plain Enter still queues a message for
after the turn, as before.

**The agent takes it between steps and nowhere else.** `Agent::with_steer`
hands the loop a shared inbox. The loop empties it at the top of every step
and appends each entry as an ordinary user message, so the next request
carries it. It never looks between a reply's tool calls and their results,
which providers require to sit together. The run is not stopped or restarted:
a command that is already running finishes first.

**It is the person's message, stored as they wrote it.** No zorp-written
sentence is wrapped round it. It lands in `messages` like any other user
message, so recall, memory and branching read it the way they read every
other thing the person said.

**Accepted is not the same as taken.** `POST /api/sessions/:id/steer` answers
202 when the message is waiting for the next step. A turn on its last model
call never looks again, so the server says when a message really went in,
with a `steered` event at that point in the stream. The browser keeps the
message in its queue, marked, until that event arrives. If the turn ends
first, the server drops what was waiting and the browser sends it as the next
turn, which is what the queue always did. Nothing a person typed is lost
either way, and nothing is sent twice.

**Only a turn can be steered.** The inbox exists while a turn started by
`spawn_turn` is running and is taken away, under the same lock that clears
`running`, as it ends. A panel and an investigate run never have one, so the
route answers 409 for both: reviewers must not hear from anyone mid-review,
and an attempt writes to a pre-registered record. No tool reaches the inbox.

**A steer is text and nothing else.** It carries no skill choice, no memory
toggle and no connection. A queued message that starts with `/name` goes in
as those characters. Sent as its own turn it would have named a skill.

**Left out on purpose.** A steer that arrives during the final answer does
not reopen the turn. It becomes the next turn. Reopening would change which
answer is the turn's last, which the answer count that Branch relies on
depends on. The Mac app and the terminal do not send steers yet.
