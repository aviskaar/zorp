/**
 * The Code view (#365, ADR 0154): a read-only window on the code index.
 *
 * A file tree, a viewer, the symbols in the open file, and a side panel for
 * one symbol with its callers, callees and impact, plus Explain. There is no
 * edit control anywhere in it, and nothing here can write a file.
 *
 * Three rules shape every function below.
 *
 * - Every string from the server is untrusted: a file name, a symbol name, a
 *   line of source and a model's reading were all written by somebody else.
 *   Each lands through `textContent`, and this module never assembles an
 *   HTML string. The tests feed it markup and check none of it becomes an
 *   element.
 * - An unresolved link is never drawn as resolved. It gets its own class and
 *   also says so in words, "unresolved: trait object", so the difference
 *   does not rest on colour alone.
 * - Explain names the model and the host the code will go to, and whether
 *   that is this machine, before it is pressed. The reading that comes back
 *   is labelled as model text, apart from the facts code built.
 *
 * Its own module, like `artifact-tree.ts`, because `main.ts` runs the whole
 * app on import and cannot be loaded from a test. The API is passed in for
 * the same reason.
 */

import { artifactTree } from "./artifact-tree.ts";
import type {
  CodeDiagramMentions,
  CodeEdge,
  CodeFiles,
  CodeImpact,
  CodeIndexStatus,
  CodeLink,
  CodeLinks,
  CodeSearchResult,
  CodeSearchStatus,
  CodeSource,
  CodeSymbol,
  Explanation,
  ExplainTarget,
} from "./api.ts";

/** What the view needs from the server, so a test can stand in for it. */
export interface CodeApi {
  startCodeIndex(): Promise<void>;
  getCodeIndexStatus(): Promise<CodeIndexStatus>;
  getCodeFiles(): Promise<CodeFiles>;
  getCodeFile(path: string): Promise<CodeSource>;
  getCodeSymbols(path: string): Promise<{ rows: CodeSymbol[]; truncated: boolean }>;
  getCodeLinks(id: string, which: "callers" | "callees" | "importers"): Promise<CodeLinks>;
  getCodeImpact(id: string): Promise<CodeImpact>;
  getCodeDiagramMentions(id: string): Promise<CodeDiagramMentions>;
  getExplainTarget(): Promise<ExplainTarget>;
  explainSymbol(id: string): Promise<Explanation>;
  startCodeSearchIndex(): Promise<void>;
  getCodeSearchStatus(): Promise<CodeSearchStatus>;
  searchCode(query: string): Promise<CodeSearchResult>;
}

/** Why code could not settle a link, in words a reader can act on. */
export const REASON_WORDS: Record<string, string> = {
  name_only: "matched by name only",
  trait_object: "trait object",
  dynamic: "dynamic call",
  external: "outside this repository",
  macro: "macro",
};

/** The reading's fields, in the order they are shown, with their headings. */
export const READING_HEADINGS: [string, string][] = [
  ["purpose", "Purpose"],
  ["inputs_outputs", "Inputs and outputs"],
  ["dependencies", "Dependencies"],
  ["usage", "Usage"],
  ["limitations", "Things to check"],
  ["debugging", "Debugging"],
];

/**
 * How a link's resolution reads. Anything but an explicit `resolved` with no
 * reason reads as unresolved, so a malformed row can only ever be drawn as
 * the weaker claim.
 */
export function resolutionText(edge: CodeEdge): string {
  if (edge.resolution === "resolved" && edge.reason === null) {
    return "resolved";
  }
  const why = edge.reason ? (REASON_WORDS[edge.reason] ?? edge.reason) : "no reason given";
  return `unresolved: ${why}`;
}

export function isResolved(edge: CodeEdge): boolean {
  return edge.resolution === "resolved" && edge.reason === null;
}

/** What the Explain button says before it is pressed. */
export function explainLabel(target: ExplainTarget): string {
  const where = target.on_this_machine
    ? "on this machine"
    : "not on this machine, so the code leaves this computer";
  return `Explain with ${target.id} at ${target.host} (${where})`;
}

function el<K extends keyof HTMLElementTagNameMap>(
  doc: Document,
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = doc.createElement(tag);
  if (className) {
    node.className = className;
  }
  if (text !== undefined) {
    node.textContent = text;
  }
  return node;
}

/**
 * The source, one row per line with its number in a gutter. No syntax
 * highlighting, so no highlighting library and nothing that renders HTML.
 */
export function sourceView(
  doc: Document,
  text: string,
  mark?: { start: number; end: number },
): HTMLElement {
  const box = el(doc, "div", "code-source");
  box.setAttribute("role", "region");
  box.setAttribute("aria-label", "Source");
  const lines = text.split("\n");
  if (lines.length > 1 && lines[lines.length - 1] === "") {
    lines.pop();
  }
  lines.forEach((line, i) => {
    const n = i + 1;
    const row = el(doc, "div", "code-line");
    row.dataset.line = String(n);
    if (mark && n >= mark.start && n <= mark.end) {
      row.classList.add("code-line-marked");
    }
    row.append(el(doc, "span", "code-gutter", String(n)), el(doc, "span", "code-text", line));
    box.append(row);
  });
  return box;
}

/** Where a link is written, and who is at the far end. */
export function linkRow(
  doc: Document,
  link: CodeLink,
  go: (path: string, line: number) => void,
): HTMLElement {
  const row = el(doc, "li", isResolved(link.edge) ? "code-link" : "code-link code-link-unresolved");
  const button = el(doc, "button", "code-link-go");
  button.type = "button";
  const name = link.symbol ? link.symbol.qualified_name : link.edge.written;
  button.append(
    el(doc, "span", "code-link-name", name),
    el(doc, "span", "code-link-where", `${link.edge.path}:${link.edge.line}`),
  );
  button.addEventListener("click", () => go(link.edge.path, link.edge.line));
  row.append(button, el(doc, "span", "code-link-resolution", resolutionText(link.edge)));
  return row;
}

export function linkSection(
  doc: Document,
  title: string,
  links: CodeLinks,
  go: (path: string, line: number) => void,
): HTMLElement {
  const section = el(doc, "section", "code-links");
  section.append(el(doc, "h3", "code-links-title", `${title} (${links.rows.length})`));
  if (links.rows.length === 0) {
    section.append(el(doc, "p", "code-empty", `No ${title.toLowerCase()} found in the index.`));
  } else {
    const list = el(doc, "ul", "code-link-list");
    for (const link of links.rows) {
      list.append(linkRow(doc, link, go));
    }
    section.append(list);
  }
  if (links.truncated) {
    section.append(el(doc, "p", "code-truncated", "More not shown."));
  }
  return section;
}

/**
 * The diagrams whose boxes name this symbol or its file (#367). Every row is
 * a match on words, so every row is drawn as the weaker claim, with the
 * unresolved class and the word "inferred", and the section says it is not
 * a checked dependency.
 */
export function diagramSection(
  doc: Document,
  mentions: CodeDiagramMentions,
  go: (path: string, line: number) => void,
): HTMLElement {
  const section = el(doc, "section", "code-links code-diagrams");
  section.append(el(doc, "h3", "code-links-title", `In diagrams (${mentions.rows.length})`));
  if (mentions.rows.length === 0) {
    section.append(el(doc, "p", "code-empty", "No diagram in this workspace names this symbol."));
    return section;
  }
  section.append(
    el(
      doc,
      "p",
      "code-note",
      "Matched by name, not a checked dependency. The callers and callees above are what the code shows.",
    ),
  );
  const list = el(doc, "ul", "code-link-list");
  for (const m of mentions.rows) {
    const row = el(doc, "li", "code-link code-link-unresolved code-diagram");
    const button = el(doc, "button", "code-link-go");
    button.type = "button";
    button.append(
      el(doc, "span", "code-link-name", m.component_label),
      el(doc, "span", "code-link-where", `${m.diagram.path}:${m.line}`),
    );
    button.addEventListener("click", () => go(m.diagram.path, m.line));
    const why = el(doc, "span", "code-link-resolution", `inferred: name match (${m.link.strength})`);
    why.title = m.link.evidence;
    row.append(button, why);
    list.append(row);
  }
  section.append(list);
  return section;
}

export function impactSection(
  doc: Document,
  impact: CodeImpact,
  go: (path: string, line: number) => void,
): HTMLElement {
  const section = el(doc, "section", "code-links code-impact");
  section.append(
    el(doc, "h3", "code-links-title", `Impact to depth ${impact.depth} (${impact.paths.length})`),
  );
  if (impact.paths.length === 0) {
    section.append(el(doc, "p", "code-empty", "Nothing in the index reaches this symbol."));
  }
  const list = el(doc, "ul", "code-link-list");
  for (const path of impact.paths) {
    const item = el(
      doc,
      "li",
      path.certainty === "certain" ? "code-path" : "code-path code-link-unresolved",
    );
    // Possible means at least one hop was not settled by code. Said in words.
    item.append(el(doc, "span", "code-path-certainty", path.certainty));
    for (const hop of path.hops) {
      const button = el(doc, "button", "code-link-go", hop.symbol.qualified_name);
      button.type = "button";
      button.title = `${hop.edge.path}:${hop.edge.line}, ${resolutionText(hop.edge)}`;
      button.addEventListener("click", () => go(hop.edge.path, hop.edge.line));
      item.append(el(doc, "span", "code-path-arrow", "<-"), button);
    }
    list.append(item);
  }
  section.append(list);
  if (impact.truncated) {
    section.append(el(doc, "p", "code-truncated", "More paths not shown."));
  }
  return section;
}

/**
 * What semantic search found. Each row is a place to look, ranked by how
 * close its embedding is to the query, and the list says so above it: a
 * similarity is not a call, an import or any other link code settled.
 */
export function searchResults(
  doc: Document,
  result: CodeSearchResult,
  go: (path: string, line: number, mark: { start: number; end: number }) => void,
): HTMLElement {
  const box = el(doc, "section", "code-search-results");
  box.dataset.authoredBy = "code";
  box.append(el(doc, "p", "code-note", `Similar places: ${result.note}.`));
  if (result.rows.length === 0) {
    box.append(el(doc, "p", "code-empty", "Nothing in the index is close to that."));
    return box;
  }
  const list = el(doc, "ul", "code-search-list");
  for (const hit of result.rows) {
    const item = el(doc, "li", "code-search-hit");
    const button = el(doc, "button", "code-link-go");
    button.type = "button";
    button.append(
      el(doc, "span", "code-symbol-kind", hit.kind === "doc" ? "doc" : "code"),
      el(doc, "span", "code-symbol-name", hit.title),
      el(doc, "span", "code-link-where", `${hit.path}:${hit.start_line}-${hit.end_line}`),
      el(doc, "span", "code-search-score", `similarity ${hit.score.toFixed(2)}`),
    );
    button.addEventListener("click", () =>
      go(hit.path, hit.start_line, { start: hit.start_line, end: hit.end_line }),
    );
    item.append(button);
    list.append(item);
  }
  box.append(list);
  return box;
}

/** The model's reading, labelled as model text wherever it goes. */
export function readingView(doc: Document, explanation: Explanation): HTMLElement {
  const box = el(doc, "section", "code-reading");
  box.dataset.authoredBy = "model";
  const m = explanation.model;
  const label = el(
    doc,
    "p",
    "code-reading-label",
    `Model text from ${m.id} at ${m.host}${explanation.cached ? ", cached" : ""}. ` +
      "It is a reading of the facts above, not a checked fact; the callers, callees and impact are code's.",
  );
  box.append(label);
  for (const [key, heading] of READING_HEADINGS) {
    const value = explanation.reading.fields[key];
    if (typeof value !== "string") {
      continue;
    }
    box.append(el(doc, "h4", "code-reading-heading", heading));
    for (const para of value.split("\n").filter((p) => p.trim().length > 0)) {
      box.append(el(doc, "p", "code-reading-text", para));
    }
  }
  return box;
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** The whole view. Built once, then driven by clicks. */
export class CodeView {
  readonly root: HTMLElement;
  private readonly status: HTMLElement;
  private readonly tree: HTMLElement;
  private readonly viewer: HTMLElement;
  private readonly symbols: HTMLElement;
  private readonly panel: HTMLElement;
  private readonly indexButton: HTMLButtonElement;
  private readonly searchBox: HTMLElement;
  private readonly searchInput: HTMLInputElement;
  private readonly searchBuild: HTMLButtonElement;
  private readonly searchStatus: HTMLElement;
  private readonly searchOut: HTMLElement;
  private openPath: string | null = null;
  private readonly doc: Document;
  private readonly api: CodeApi;

  constructor(doc: Document, api: CodeApi, onBack?: () => void) {
    this.doc = doc;
    this.api = api;
    this.root = el(doc, "div", "code-shell-inner");
    const header = el(doc, "header", "code-header");
    if (onBack) {
      const back = el(doc, "button", "model-btn code-back", "Back to chat");
      back.type = "button";
      back.addEventListener("click", onBack);
      header.append(back);
    }
    header.append(el(doc, "h2", "code-title", "Code"));
    this.indexButton = el(doc, "button", "model-btn code-index-btn", "Index");
    this.indexButton.type = "button";
    this.indexButton.addEventListener("click", () => void this.index());
    this.status = el(doc, "p", "code-status");
    this.status.setAttribute("aria-live", "polite");
    header.append(this.indexButton, this.status);
    // Semantic search: its own strip, its own button. Nothing here runs
    // until a person presses Build or Search.
    this.searchBox = el(doc, "form", "code-search");
    this.searchBox.setAttribute("role", "search");
    this.searchInput = el(doc, "input", "code-search-input");
    this.searchInput.type = "search";
    this.searchInput.maxLength = 500;
    this.searchInput.placeholder = "Search by meaning";
    this.searchInput.setAttribute("aria-label", "Search the code by meaning");
    const go = el(doc, "button", "model-btn code-search-btn", "Search");
    go.type = "submit";
    this.searchBuild = el(doc, "button", "model-btn code-search-build", "Build search index");
    this.searchBuild.type = "button";
    this.searchBuild.addEventListener("click", () => void this.buildSearch());
    this.searchStatus = el(doc, "p", "code-status code-search-status");
    this.searchStatus.setAttribute("aria-live", "polite");
    this.searchOut = el(doc, "div", "code-search-out");
    this.searchBox.append(this.searchInput, go, this.searchBuild, this.searchStatus);
    this.searchBox.addEventListener("submit", (event) => {
      event.preventDefault();
      void this.search();
    });
    const body = el(doc, "div", "code-body");
    this.tree = el(doc, "nav", "code-tree");
    this.tree.setAttribute("aria-label", "Indexed files");
    this.viewer = el(doc, "div", "code-viewer");
    this.symbols = el(doc, "div", "code-symbols");
    this.panel = el(doc, "aside", "code-panel");
    body.append(this.tree, this.viewer, this.symbols, this.panel);
    this.root.append(header, this.searchBox, this.searchOut, body);
  }

  private say(text: string): void {
    this.status.textContent = text;
  }

  /** Read the index status and the file list. Starts nothing. */
  async refresh(): Promise<void> {
    try {
      const s = await this.api.getCodeIndexStatus();
      this.indexButton.disabled = s.running;
      if (s.running) {
        this.say(`Indexing: ${s.progress.seen} files read, ${s.progress.indexed} parsed.`);
        return;
      }
      if (!s.index) {
        this.say("This workspace has not been indexed. Press Index to read it; nothing is written to it.");
        this.tree.replaceChildren();
        return;
      }
      const i = s.index;
      this.say(
        `${i.files} files, ${i.symbols} symbols, ${i.edges} links` +
          (i.problems > 0 ? `, ${i.problems} files with problems` : "") +
          (s.last?.error ? `. The last refresh failed: ${s.last.error}` : "."),
      );
      await this.drawTree();
    } catch (error) {
      this.say(message(error));
    }
  }

  /** A person pressed Index. */
  async index(): Promise<void> {
    this.indexButton.disabled = true;
    try {
      await this.api.startCodeIndex();
      this.say("Indexing started.");
    } catch (error) {
      this.say(message(error));
      this.indexButton.disabled = false;
    }
  }

  /** A person pressed Build search index. */
  async buildSearch(): Promise<void> {
    this.searchBuild.disabled = true;
    try {
      await this.api.startCodeSearchIndex();
      this.searchStatus.textContent =
        "Building the search index on this machine. Only changed pieces are embedded again.";
      await this.watchSearch();
    } catch (error) {
      this.searchStatus.textContent = message(error);
    } finally {
      this.searchBuild.disabled = false;
    }
  }

  /** Read the search index's status until its build finishes. */
  private async watchSearch(): Promise<void> {
    for (;;) {
      const s = await this.api.getCodeSearchStatus();
      if (s.running) {
        this.searchStatus.textContent = `Embedding ${s.progress.done} of ${s.progress.total} pieces.`;
        await new Promise((r) => setTimeout(r, 1000));
        continue;
      }
      if (s.last?.error) {
        this.searchStatus.textContent = `The search index was not built: ${s.last.error}`;
      } else if (s.index) {
        this.searchStatus.textContent = `${s.index.units} pieces embedded with ${s.index.embedder}.`;
      }
      return;
    }
  }

  /** A person pressed Search. */
  async search(): Promise<void> {
    const query = this.searchInput.value.trim();
    if (!query) {
      return;
    }
    try {
      const result = await this.api.searchCode(query);
      const go = (path: string, line: number, mark: { start: number; end: number }) =>
        void this.openFile(path, line, mark);
      this.searchOut.replaceChildren(searchResults(this.doc, result, go));
    } catch (error) {
      this.searchOut.replaceChildren(el(this.doc, "p", "code-error", message(error)));
    }
  }

  private async drawTree(): Promise<void> {
    const listing = await this.api.getCodeFiles();
    const list = el(this.doc, "ul", "artifact-list code-file-list");
    list.append(
      ...artifactTree(this.doc, listing.files, {
        row: (file, label) => {
          const button = el(this.doc, "button", "artifact-item code-file", label);
          button.type = "button";
          button.dataset.path = file.path;
          button.title = file.has_parse_errors ? `${file.path} (has parse errors)` : file.path;
          button.addEventListener("click", () => void this.openFile(file.path));
          return button;
        },
        reveal: this.openPath ? new Set([this.openPath]) : undefined,
      }),
    );
    const children: HTMLElement[] = [list];
    if (listing.truncated) {
      children.push(el(this.doc, "p", "code-truncated", "More files not shown."));
    }
    this.tree.replaceChildren(...children);
  }

  /** Show one file, and its symbols beside it. */
  async openFile(path: string, line?: number, mark?: { start: number; end: number }): Promise<void> {
    try {
      const [source, symbols] = await Promise.all([
        this.api.getCodeFile(path),
        this.api.getCodeSymbols(path),
      ]);
      this.openPath = path;
      const head = el(this.doc, "p", "code-viewer-path", source.path);
      const children: HTMLElement[] = [head];
      if (source.stale) {
        children.push(
          el(
            this.doc,
            "p",
            "code-stale",
            "This file changed since it was indexed, so line numbers here may not match the links. Press Index to refresh.",
          ),
        );
      }
      const view = sourceView(this.doc, source.text, mark);
      children.push(view);
      this.viewer.replaceChildren(...children);
      if (line !== undefined) {
        const row = view.querySelector(`[data-line="${line}"]`) as HTMLElement | null;
        row?.classList.add("code-line-target");
        row?.scrollIntoView?.({ block: "center" });
      }
      const list = el(this.doc, "ul", "code-symbol-list");
      for (const s of symbols.rows.filter((s) => s.kind !== "module" && s.kind !== "import")) {
        const item = el(this.doc, "li");
        const button = el(this.doc, "button", "code-symbol");
        button.type = "button";
        button.append(
          el(this.doc, "span", "code-symbol-kind", s.kind),
          el(this.doc, "span", "code-symbol-name", s.qualified_name),
        );
        button.addEventListener("click", () => void this.select(s));
        item.append(button);
        list.append(item);
      }
      this.symbols.replaceChildren(el(this.doc, "h3", "code-links-title", "Symbols"), list);
    } catch (error) {
      this.viewer.replaceChildren(el(this.doc, "p", "code-error", message(error)));
    }
  }

  /** One symbol in the side panel: its links, then Explain. */
  async select(symbol: CodeSymbol): Promise<void> {
    const go = (path: string, line: number) => void this.openFile(path, line);
    try {
      if (this.openPath !== symbol.path) {
        await this.openFile(symbol.path, symbol.start_line, {
          start: symbol.start_line,
          end: symbol.end_line,
        });
      }
      const [callers, callees, impact, diagrams, target] = await Promise.all([
        this.api.getCodeLinks(symbol.id, "callers"),
        this.api.getCodeLinks(symbol.id, "callees"),
        this.api.getCodeImpact(symbol.id),
        this.api.getCodeDiagramMentions(symbol.id).catch((e: unknown) => e),
        this.api.getExplainTarget().catch((e: unknown) => e),
      ]);
      const head = el(this.doc, "header", "code-panel-head");
      head.append(
        el(this.doc, "h3", "code-panel-name", symbol.qualified_name),
        el(this.doc, "p", "code-panel-where", `${symbol.kind} in ${symbol.path}, lines ${symbol.start_line} to ${symbol.end_line}`),
      );
      if (symbol.signature) {
        head.append(el(this.doc, "pre", "code-panel-signature", symbol.signature));
      }
      const facts = el(this.doc, "div", "code-facts");
      facts.dataset.authoredBy = "code";
      facts.append(
        linkSection(this.doc, "Callers", callers, go),
        linkSection(this.doc, "Callees", callees, go),
        impactSection(this.doc, impact, go),
      );
      // Its own block, outside the facts code settled: a name match is
      // computed in code but proves no connection.
      const inDiagrams =
        diagrams instanceof Error || !diagrams
          ? el(this.doc, "p", "code-error", `Diagrams are unavailable: ${message(diagrams)}`)
          : diagramSection(this.doc, diagrams as CodeDiagramMentions, go);
      const explain = el(this.doc, "div", "code-explain");
      if (target instanceof Error || !target) {
        explain.append(el(this.doc, "p", "code-error", `Explain is unavailable: ${message(target)}`));
      } else {
        const button = el(this.doc, "button", "model-btn code-explain-btn", explainLabel(target as ExplainTarget));
        button.type = "button";
        button.addEventListener("click", () => void this.explain(symbol, explain, button));
        explain.append(button);
      }
      this.panel.replaceChildren(head, facts, inDiagrams, explain);
    } catch (error) {
      this.panel.replaceChildren(el(this.doc, "p", "code-error", message(error)));
    }
  }

  private async explain(symbol: CodeSymbol, box: HTMLElement, button: HTMLButtonElement): Promise<void> {
    button.disabled = true;
    const waiting = el(this.doc, "p", "code-status", "Asking the model...");
    box.append(waiting);
    try {
      const explanation = await this.api.explainSymbol(symbol.id);
      waiting.remove();
      box.append(readingView(this.doc, explanation));
    } catch (error) {
      waiting.textContent = message(error);
      button.disabled = false;
    }
  }
}
