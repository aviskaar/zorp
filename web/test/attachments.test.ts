/**
 * Files waiting to go out with a message: the chips, the limits, and that a
 * file's name is only ever text.
 */

import { strict as assert } from "node:assert";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { JSDOM } from "jsdom";
import {
  attachedNames,
  MAX_FILE_BYTES,
  MAX_FILES,
  PendingAttachments,
  readUploads,
} from "../src/attachments.ts";

const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");

function page() {
  const { window } = new JSDOM(html);
  const doc = window.document;
  const live = new Set<string>();
  let made = 0;
  const pending = new PendingAttachments(doc, {
    createObjectURL: () => {
      const url = `blob:test/${++made}`;
      live.add(url);
      return url;
    },
    revokeObjectURL: (url) => void live.delete(url),
  });
  const file = (name: string, type = "", size?: number): File => {
    const made = new window.File(["hello"], name, { type });
    if (size !== undefined) {
      Object.defineProperty(made, "size", { value: size });
    }
    return made as unknown as File;
  };
  const chips = () => [...doc.querySelectorAll<HTMLElement>("#attachment-list .attachment-chip")];
  const note = doc.getElementById("attachment-note") as HTMLElement;
  return { window, doc, pending, file, chips, note, live };
}

test("a chosen file is a chip that can be taken off again", () => {
  const { doc, pending, file, chips, live } = page();
  pending.add([file("shot.png", "image/png"), file("paper.pdf", "application/pdf")]);
  assert.equal(doc.getElementById("attachment-list")?.hidden, false);
  assert.deepEqual(
    chips().map((chip) => chip.querySelector(".attachment-name")?.textContent),
    ["shot.png", "paper.pdf"],
  );
  assert.ok(chips()[0].querySelector("img"));
  assert.equal(chips()[1].querySelector("img"), null);

  const remove = chips()[0].querySelector("button") as HTMLButtonElement;
  assert.equal(remove.getAttribute("aria-label"), "Remove shot.png");
  remove.click();
  assert.equal(chips().length, 1);
  assert.equal(live.size, 0, "a removed thumbnail kept its URL");

  assert.deepEqual(pending.take().map((held) => held.name), ["paper.pdf"]);
  assert.equal(pending.count, 0);
  assert.equal(doc.getElementById("attachment-list")?.hidden, true);
});

test("a file name is text and never markup", () => {
  const { doc, pending, file, chips } = page();
  const name = `<img src=x onerror="alert(1)">.txt`;
  pending.add([file(name, "text/plain")]);
  assert.equal(chips()[0].querySelector(".attachment-name")?.textContent, name);
  assert.equal(chips()[0].querySelector("img"), null);

  const sent = attachedNames(doc, [name]) as HTMLElement;
  assert.equal(sent.textContent, name);
  assert.equal(sent.querySelector("img"), null);
  assert.equal(attachedNames(doc, []), null);
});

test("an SVG gets no thumbnail", () => {
  const { pending, file, chips } = page();
  pending.add([file("x.svg", "image/svg+xml")]);
  assert.equal(chips()[0].querySelector("img"), null);
});

test("a file over a limit is refused by name and the rest are kept", () => {
  const { pending, file, chips, note } = page();
  pending.add([file("big.bin", "", MAX_FILE_BYTES + 1), file("ok.txt")]);
  assert.equal(chips().length, 1);
  assert.equal(note.hidden, false);
  assert.match(note.textContent ?? "", /big\.bin is over the 20 MB limit/);

  pending.take();
  assert.equal(note.hidden, true);
  pending.add(Array.from({ length: MAX_FILES + 1 }, (_, n) => file(`${n}.txt`)));
  assert.equal(chips().length, MAX_FILES);
  assert.match(note.textContent ?? "", /up to 10 files/);

  pending.take();
  pending.add(["a", "b", "c"].map((name) => file(name, "", MAX_FILE_BYTES)));
  assert.equal(chips().length, 2);
  assert.match(note.textContent ?? "", /c would take this message over 50 MB/);
});

test("files are read as base64 for the request", async () => {
  const { window, file } = page();
  const before = globalThis.FileReader;
  globalThis.FileReader = window.FileReader as unknown as typeof FileReader;
  try {
    const empty = new window.File([], "empty.txt") as unknown as File;
    assert.deepEqual(await readUploads([file("a.txt", "text/plain"), empty]), [
      { name: "a.txt", data: "aGVsbG8=" },
      { name: "empty.txt", data: "" },
    ]);
  } finally {
    globalThis.FileReader = before;
  }
});

test("the plus button attaches, and the runs a person starts are in the agents pane", () => {
  const { doc } = page();
  const composer = doc.getElementById("composer") as HTMLElement;
  assert.ok(composer.querySelector("#attach-btn"));
  assert.equal(
    (composer.querySelector("#attach-input") as HTMLInputElement).multiple,
    true,
  );
  const runs = doc.querySelector("#agents-pane .agent-runs") as HTMLElement;
  assert.ok(runs.querySelector("#investigate-run"));
  assert.ok(runs.querySelector("#review-panel"));
  assert.ok(runs.querySelector("#ask-checkpoints"));
  // Recall is a choice about the message being written, so it stays with it.
  assert.ok(doc.querySelector(".composer-actions #use-memory"));
});
