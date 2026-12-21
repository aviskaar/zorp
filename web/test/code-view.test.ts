/**
 * Tests for the Code view (#365).
 *
 * The injection cases come first, as elsewhere in this suite: a file name,
 * a symbol name, a line of source and a model's reading are all text
 * somebody else wrote, so each must reach the page as text. After those,
 * the two promises the view makes to a reader: an unresolved link says so
 * in words, and Explain names where the code goes before it is pressed.
 */

import test from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

import {
  CodeView,
  diagramSection,
  explainLabel,
  impactSection,
  linkSection,
  readingView,
  resolutionText,
  searchResults,
  sourceView,
  type CodeApi,
} from "../src/code-view.ts";
import type {
  CodeDiagramMentions,
  CodeEdge,
  CodeLinks,
  CodeSymbol,
  Explanation,
} from "../src/api.ts";

const dom = new JSDOM("<!doctype html><body></body>");
const doc = dom.window.document as unknown as Document;

const EVIL = '<img src=x onerror="alert(1)"><script>alert(2)</script>';

function noMarkup(node: HTMLElement): void {
  assert.equal(node.querySelector("img"), null, "markup became an img");
  assert.equal(node.querySelector("script"), null, "markup became a script");
  assert.ok(node.textContent?.includes("<img"), "the text was dropped instead of shown");
}

function symbol(name: string, extra: Partial<CodeSymbol> = {}): CodeSymbol {
  return {
    id: "a".repeat(32),
    path: "src/lib.rs",
    language: "rust",
    kind: "function",
    name,
    qualified_name: name,
    container: null,
    signature: `pub fn ${name}()`,
    start_line: 1,
    end_line: 3,
    ...extra,
  };
}

function edge(extra: Partial<CodeEdge> = {}): CodeEdge {
  return {
    kind: "call",
    resolution: "resolved",
    reason: null,
    written: "helper",
    path: "src/lib.rs",
    line: 7,
    column: 4,
    ...extra,
  };
}

const unresolvedLinks: CodeLinks = {
  rows: [
    { symbol: symbol("parse"), edge: edge() },
    {
      symbol: null,
      edge: edge({ resolution: "unresolved", reason: "trait_object", written: "s.area", line: 9 }),
    },
  ],
  truncated: true,
};

function explanation(cached = false): Explanation {
  return {
    facts: {
      authored_by: "code",
      symbol: symbol("helper"),
      callers: { rows: [], truncated: false },
      callees: { rows: [], truncated: false },
      importers: { rows: [], truncated: false },
      impact: { depth: 2, truncated: false, paths: [] },
    },
    reading: {
      authored_by: "model",
      fields: {
        purpose: EVIL,
        inputs_outputs: "a str in, a String out",
        dependencies: "none",
        usage: "parse",
        limitations: "check whitespace\ncheck empty input",
        debugging: "look at trim",
      },
      created_at: 1,
    },
    model: { id: "m1", host: "127.0.0.1:11434", on_this_machine: true },
    cached,
  };
}

test("a line of source that holds markup stays text", () => {
  const view = sourceView(doc, `fn a() {}\n// ${EVIL}\n`);
  noMarkup(view);
  const rows = view.querySelectorAll(".code-line");
  assert.equal(rows.length, 2);
  assert.equal(rows[1].querySelector(".code-gutter")?.textContent, "2");
  assert.equal(rows[1].querySelector(".code-text")?.textContent, `// ${EVIL}`);
});

test("a symbol name and a written call that hold markup stay text", () => {
  const links: CodeLinks = {
    rows: [
      { symbol: symbol(EVIL), edge: edge() },
      { symbol: null, edge: edge({ resolution: "unresolved", reason: "dynamic", written: EVIL }) },
    ],
    truncated: false,
  };
  noMarkup(linkSection(doc, "Callers", links, () => {}));
});

test("a model reading that holds markup stays text and is labelled as model text", () => {
  const view = readingView(doc, explanation());
  noMarkup(view);
  assert.equal(view.dataset.authoredBy, "model");
  const label = view.querySelector(".code-reading-label")?.textContent ?? "";
  assert.match(label, /^Model text from m1 at 127\.0\.0\.1:11434/);
  assert.match(label, /not a checked fact/);
  // A field split on newlines becomes paragraphs, never markup.
  const paras = Array.from(view.querySelectorAll(".code-reading-text")).map((p) => p.textContent);
  assert.ok(paras.includes("check whitespace"));
  assert.ok(paras.includes("check empty input"));
});

test("an unresolved link says so in words and in its class", () => {
  const section = linkSection(doc, "Callers", unresolvedLinks, () => {});
  const rows = section.querySelectorAll(".code-link");
  assert.equal(rows.length, 2);
  assert.equal(rows[0].classList.contains("code-link-unresolved"), false);
  assert.equal(rows[0].querySelector(".code-link-resolution")?.textContent, "resolved");
  assert.equal(rows[1].classList.contains("code-link-unresolved"), true);
  assert.equal(rows[1].querySelector(".code-link-resolution")?.textContent, "unresolved: trait object");
  assert.ok(section.querySelector(".code-truncated"), "truncation was not said");
});

test("a row that is not plainly resolved is never drawn as resolved", () => {
  assert.equal(resolutionText(edge()), "resolved");
  // Resolved with a reason is a contradiction; it reads as the weaker claim.
  assert.match(resolutionText(edge({ reason: "name_only" })), /^unresolved/);
  assert.match(resolutionText(edge({ resolution: "unresolved", reason: null })), /^unresolved/);
  assert.equal(
    resolutionText(edge({ resolution: "unresolved", reason: "something_new" })),
    "unresolved: something_new",
  );
});

test("a possible impact path says so and its hops say how they were settled", () => {
  const section = impactSection(
    doc,
    {
      depth: 2,
      truncated: false,
      paths: [
        {
          certainty: "possible",
          hops: [
            { symbol: symbol("parse"), edge: edge() },
            {
              symbol: symbol("run"),
              edge: edge({ resolution: "unresolved", reason: "name_only", line: 30 }),
            },
          ],
        },
      ],
    },
    () => {},
  );
  const path = section.querySelector(".code-path");
  assert.ok(path?.classList.contains("code-link-unresolved"));
  assert.equal(path?.querySelector(".code-path-certainty")?.textContent, "possible");
  const hops = Array.from(path?.querySelectorAll("button") ?? []);
  assert.match(hops[1].title, /unresolved: matched by name only/);
});

test("Explain names the model, the host and whether it is this machine", () => {
  assert.equal(
    explainLabel({ id: "m1", host: "127.0.0.1:11434", on_this_machine: true }),
    "Explain with m1 at 127.0.0.1:11434 (on this machine)",
  );
  const remote = explainLabel({ id: "big", host: "api.example.com", on_this_machine: false });
  assert.match(remote, /api\.example\.com/);
  assert.match(remote, /not on this machine/);
});

test("clicking a link moves the viewer to where it is written", () => {
  const seen: [string, number][] = [];
  const section = linkSection(doc, "Callers", unresolvedLinks, (p, l) => seen.push([p, l]));
  (section.querySelectorAll(".code-link-go")[1] as HTMLElement).click();
  assert.deepEqual(seen, [["src/lib.rs", 9]]);
});

function mentions(label: string, path = "docs/arch.md"): CodeDiagramMentions {
  return {
    rows: [
      {
        diagram: {
          id: 7,
          path,
          start_line: 4,
          format: "mermaid",
          kind: "flowchart-v2",
          components: 3,
          arrows: 2,
          linked: 2,
        },
        component_key: "c",
        component_label: label,
        line: 6,
        link: {
          target_kind: "symbol",
          target: "a".repeat(32),
          target_path: "src/shapes.rs",
          target_name: "Circle",
          strength: "normalized",
          matched: label,
          evidence: `the diagram's "${label}" has the same words as struct Circle in src/shapes.rs`,
          inferred: true,
        },
      },
    ],
  };
}

test("a diagram label and path that hold markup stay text", () => {
  const section = diagramSection(doc, mentions(EVIL, `docs/${EVIL}.md`), () => {});
  noMarkup(section);
});

test("a diagram mention is labelled inferred, never as a dependency", () => {
  const section = diagramSection(doc, mentions("Circle"), () => {});
  const row = section.querySelector(".code-diagram") as HTMLElement;
  assert.ok(row.classList.contains("code-link-unresolved"), "drawn like a settled link");
  assert.match(row.textContent ?? "", /inferred: name match \(normalized\)/);
  assert.match(row.textContent ?? "", /docs\/arch\.md:6/);
  assert.match(section.textContent ?? "", /not a checked dependency/);
});

test("a symbol in no diagram says so", () => {
  const section = diagramSection(doc, { rows: [] }, () => {});
  assert.match(section.textContent ?? "", /No diagram in this workspace names this symbol/);
});

test("clicking a diagram mention opens the diagram where the box is written", () => {
  const seen: [string, number][] = [];
  const section = diagramSection(doc, mentions("Circle"), (p, l) => seen.push([p, l]));
  (section.querySelector(".code-link-go") as HTMLElement).click();
  assert.deepEqual(seen, [["docs/arch.md", 6]]);
});

/** A stand-in server that records what was asked of it. */
function fakeApi(calls: string[]): CodeApi {
  return {
    async startCodeIndex() {
      calls.push("index");
    },
    async getCodeIndexStatus() {
      calls.push("status");
      return {
        workspace: "/w",
        running: false,
        progress: { seen: 0, indexed: 0 },
        last: { finished_at: 1, error: null },
        index: { files: 1, symbols: 2, edges: 1, problems: 0 },
        error: null,
      };
    },
    async getCodeFiles() {
      calls.push("files");
      return { files: [{ path: `src/${EVIL}.rs`, language: "rust", size: 1, has_parse_errors: false }], truncated: false };
    },
    async getCodeFile(path) {
      calls.push(`file ${path}`);
      return { path, language: "rust", text: "pub fn helper() {}\n", stale: true };
    },
    async getCodeSymbols(path) {
      calls.push(`symbols ${path}`);
      return { rows: [symbol("helper", { path })], truncated: false };
    },
    async getCodeLinks(_id, which) {
      calls.push(which);
      return which === "callers" ? unresolvedLinks : { rows: [], truncated: false };
    },
    async getCodeImpact() {
      calls.push("impact");
      return { depth: 3, truncated: false, paths: [] };
    },
    async getCodeDiagramMentions() {
      calls.push("diagrams");
      return mentions("Circle");
    },
    async getExplainTarget() {
      calls.push("target");
      return { id: "big", host: "api.example.com", on_this_machine: false };
    },
    async explainSymbol() {
      calls.push("explain");
      return explanation(true);
    },
    async startCodeSearchIndex() {
      calls.push("search-index");
    },
    async getCodeSearchStatus() {
      calls.push("search-status");
      return {
        workspace: "/w",
        running: false,
        progress: { done: 2, total: 2 },
        last: { finished_at: 1, report: { units: 2 }, error: null },
        index: { units: 2, embedder: "ollama nomic", refreshed_at: 1 },
        error: null,
      };
    },
    async searchCode(query) {
      calls.push(`search ${query}`);
      return {
        note: "ranked by embedding similarity computed on this machine; places to look, not facts about what calls what",
        rows: [
          { kind: "symbol", path: "src/lib.rs", start_line: 1, end_line: 1, title: EVIL, symbol_id: "s1", score: 0.81 },
        ],
      };
    },
  };
}

test("the view reads only, and Explain is sent only when pressed", async () => {
  const calls: string[] = [];
  const view = new CodeView(doc, fakeApi(calls));
  doc.body.replaceChildren(view.root);
  await view.refresh();
  assert.deepEqual(calls, ["status", "files"], "opening the view started something");
  noMarkup(view.root.querySelector(".code-tree") as HTMLElement);

  const file = view.root.querySelector(".code-file") as HTMLButtonElement;
  file.click();
  await new Promise((r) => setTimeout(r, 0));
  assert.match(view.root.querySelector(".code-stale")?.textContent ?? "", /changed since it was indexed/);

  (view.root.querySelector(".code-symbol") as HTMLButtonElement).click();
  await new Promise((r) => setTimeout(r, 0));
  const button = view.root.querySelector(".code-explain-btn") as HTMLButtonElement;
  assert.match(button.textContent ?? "", /api\.example\.com.*not on this machine/);
  assert.ok(!calls.includes("explain"), "the code was sent before Explain was pressed");
  assert.equal(
    view.root.querySelector(".code-facts")?.getAttribute("data-authored-by"),
    "code",
  );
  assert.ok(calls.includes("diagrams"), "the panel did not ask which diagrams name the symbol");
  assert.ok(view.root.querySelector(".code-diagrams"), "no In diagrams section");

  button.click();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(calls.filter((c) => c === "explain").length, 1);
  const reading = view.root.querySelector(".code-reading") as HTMLElement;
  assert.equal(reading.dataset.authoredBy, "model");
  assert.match(reading.textContent ?? "", /cached/);
  noMarkup(reading);
  assert.ok(!calls.includes("index"), "something other than the Index button started an index");
});

test("the view has no control that edits; its one input is a search query", () => {
  const view = new CodeView(doc, fakeApi([]));
  assert.equal(view.root.querySelector("textarea, [contenteditable]"), null);
  const inputs = [...view.root.querySelectorAll("input")];
  assert.deepEqual(
    inputs.map((i) => (i as HTMLInputElement).type),
    ["search"],
    "an input other than the search query",
  );
});

test("search results are places, say so, and land as text", () => {
  const seen: [string, number][] = [];
  const box = searchResults(
    doc,
    {
      note: "places to look, not facts about what calls what",
      rows: [{ kind: "doc", path: "README.md", start_line: 3, end_line: 9, title: EVIL, symbol_id: null, score: 0.5 }],
    },
    (p, l) => seen.push([p, l]),
  );
  noMarkup(box);
  assert.match(box.querySelector(".code-note")?.textContent ?? "", /not facts about what calls what/);
  assert.match(box.textContent ?? "", /README\.md:3-9/);
  assert.match(box.textContent ?? "", /similarity 0\.50/);
  assert.equal(box.querySelector(".code-link-resolved"), null, "a similarity drawn as a resolved link");
  (box.querySelector(".code-link-go") as HTMLElement).click();
  assert.deepEqual(seen, [["README.md", 3]]);
});

test("an empty search says nothing is close", () => {
  const box = searchResults(doc, { note: "n", rows: [] }, () => {});
  assert.match(box.textContent ?? "", /Nothing in the index is close/);
});

test("search builds and asks only when a person presses", async () => {
  const calls: string[] = [];
  const view = new CodeView(doc, fakeApi(calls));
  doc.body.replaceChildren(view.root);
  await view.refresh();
  assert.ok(!calls.some((c) => c.startsWith("search")), "opening the view touched search");

  (view.root.querySelector(".code-search-build") as HTMLButtonElement).click();
  await new Promise((r) => setTimeout(r, 0));
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(calls.filter((c) => c === "search-index").length, 1);
  assert.match(view.root.querySelector(".code-search-status")?.textContent ?? "", /2 pieces embedded/);

  const input = view.root.querySelector(".code-search-input") as HTMLInputElement;
  input.value = "  ";
  view.root.querySelector("form")!.dispatchEvent(new doc.defaultView!.Event("submit", { cancelable: true }));
  await new Promise((r) => setTimeout(r, 0));
  assert.ok(!calls.some((c) => c.startsWith("search ")), "a blank query was sent");

  input.value = "charge a card";
  view.root.querySelector("form")!.dispatchEvent(new doc.defaultView!.Event("submit", { cancelable: true }));
  await new Promise((r) => setTimeout(r, 0));
  assert.ok(calls.includes("search charge a card"));
  noMarkup(view.root.querySelector(".code-search-out") as HTMLElement);
  assert.ok(!calls.includes("index"), "search started a code index");
});
