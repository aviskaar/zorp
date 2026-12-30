---
status: accepted
date: 2026-12-29
---

# Attachments are workspace files, and an image is also shown to the model

**Decision:** The plus button in the composer attaches files, in the
browser and in the Mac app. The files travel in the turn request and the
server saves them in `<workspace>/scratch/attachments`. The model is told
the path of each one in a line zorp writes. A PNG, JPEG, GIF or WebP is also
sent as an image part. Investigate and the review panel, which the plus menu
held on the Mac, move to the agent menu. In the browser they move from the
composer to the agents pane. Only their place in the UI changes.

**Why.** People press plus to attach a document or a picture. It opened a
menu of research runs that few people start.

**One request.** `POST /api/sessions/:id/turn` takes `attachments`, a list of
`{name, data}` with the data in base64. A separate upload route would need
an id for each file, a rule for uploads nobody sends, and a way to clean
them up. Base64 costs a third more bytes, over loopback. The files are
written last, after every other check, and are removed again if the turn is
refused after that. With no workspace the answer is the usual 409.

**Limits.** 20 MB for one file, 50 MB for one message, 10 files. Over a size
is 413 and over the count is 400, each with a sentence. Both clients check
the same limits when a file is chosen. A message with files still needs
text.

**Where a file lands.** The client sends a name and never a path. The server
keeps the last component, drops control, invisible and bidirectional
characters, replaces the characters Windows reserves, and strips leading
dots. The file is opened with `create_new`, so nothing is replaced and no
link is followed. A taken name gets `-2`. The model can write in the
workspace, so `scratch` and `attachments` are resolved first and refused if
either is a link that leaves it. The type is read from the bytes, never from
the name or the claimed MIME type.

**What is stored.** `messages.content` and `sessions.task` hold what the
person typed and nothing else. The path is a part of the message,
`ContentPart::File`, kept in its own table, `message_attachments`, beside
`message_images`. The line the model reads is made from it each time a
request is built. So recall, memory, titles and quotes never carry a
sentence the person did not write, and branching and deleting treat the
paths as they treat images. A reopened chat shows the file names.
Compaction does include the line, so a path survives a summary.

**Images.** One over 3.7 MB or 8,000 pixels on a side is scaled down for the
model, because a provider refuses the whole request otherwise. The saved
file is untouched. An oversized GIF or WebP goes by path only, since this
build has no decoder for either.

**A model that cannot see.** Before this, the terminal sent a clipboard
image and showed whatever the provider answered. The image is in the
transcript for good, so every later turn failed the same way. Now a refusal
that names images is answered once, inside the same step, with the images
taken out and a line in their place that says so. The person sees a notice.
The stored message keeps its image, so changing to a model that can see
brings it back. The refusal is found by its words, because no provider has a
code for it. The cost is one refused request per later turn on such a model.
The terminal gets this too.

**What an attachment is not.** It grants no tool, changes no approval and
bypasses no denylist entry. The bytes are untrusted and are never run or
drawn as a page. The artifact pane shows such a file under the rules it
already has. No model tool attaches or uploads, and
`no_tool_attaches_a_file_to_a_message` in `agent.rs` says so.

**Investigate and the review panel** are a labelled group, "Runs you start",
under the agents. They are not flavors. They cannot be picked for a
conversation or locked to one, nothing about them is written to
`sessions.agent`, and the trust hashes do not know them. A person starts one
and a model cannot, as in [0054](0054-a-review-panel-is-launched-by-a-person-never-by-a-model.md).
The Assistant's composer has no agent to pick, so its menu says "Runs" and
holds only these two.

**Quoting earlier conversations** was in the same Mac menu. It is now its
own button beside plus, off for each new message and filled while it is on.
In the browser it stays a checkbox under the composer.

**Not done.** A message sent into a running turn carries text only, so one
with files waits for the turn to end. The terminal has no way to attach a
file other than an image. A reopened chat shows names and not thumbnails.
Nothing deletes old files from `scratch/attachments`; they are the person's
own, in their own workspace.
