/**
 * "Test this model": can the connected model drive the agent on this machine?
 *
 * A client for `/api/tryout` and nothing more (ADR 0168). The tasks, the
 * grading and the block a person copies are all `zorp-agent tryout`, run by
 * the server. Nothing is graded or reworded here: the copy button copies the
 * server's text byte for byte, and the card only lays out fields the report
 * already has.
 *
 * Two rules decide what is drawn:
 *
 * - A task that did not run is never a fail. A task the run never reached
 *   (a cancel) is drawn as not run, and with nothing attempted the rate
 *   reads n/a, never 0%.
 * - Every state is a word on the page. Colour only repeats it.
 *
 * Everything goes through `textContent`. The model name came off a
 * provider's listing and the hardware strings off the machine.
 */

import type { TryoutRun, TryoutStatus } from "./api.ts";

/** What the view needs from the outside, so it can be tested without a server. */
export interface TryoutDeps {
  fetch: () => Promise<TryoutStatus>;
  start: (full: boolean) => Promise<void>;
  cancel: () => Promise<void>;
  /** Call back when a run moves. Returns the function that stops watching. */
  watch: (onChange: () => void) => () => void;
  copy: (text: string) => Promise<void>;
}

export type TaskState = "pass" | "fail" | "not_run" | "running" | "waiting";

export interface TaskRow {
  task: string;
  state: TaskState;
  /** Steps, time and reason, already worded. Empty when there is nothing to say. */
  detail: string;
}

const STATE_WORD: Record<TaskState, string> = {
  pass: "pass",
  fail: "fail",
  not_run: "not run",
  running: "running",
  waiting: "waiting",
};

/**
 * One row per task that was asked for, in order. The report only lists the
 * tasks a run reached, so the rest are filled in here: waiting while the run
 * is going, and not run once it has stopped.
 */
export function taskRows(run: TryoutRun): TaskRow[] {
  return run.tasks.map((task) => {
    const result = run.runs.find((r) => r.task === task);
    if (result) {
      const parts = [
        result.steps === null ? "" : `${result.steps} steps`,
        `${result.wall_secs.toFixed(1)}s`,
        result.reason,
      ];
      return { task, state: result.status, detail: parts.filter(Boolean).join(", ") };
    }
    if (run.running) {
      return { task, state: run.current === task ? "running" : "waiting", detail: "" };
    }
    return { task, state: "not_run", detail: "not reached" };
  });
}

/** The pass rate over attempted tasks only. Nothing attempted is n/a. */
export function passRateText(run: TryoutRun): string {
  const summary = run.report?.summary;
  const attempted = summary?.attempted ?? 0;
  const passed = summary?.passed ?? 0;
  // Counted from what was asked for, so a task a cancel never reached is
  // in the not run count the list shows.
  const notRun = run.tasks.length - attempted;
  const rate =
    attempted === 0
      ? "n/a (0 attempted)"
      : `${passed} of ${attempted} attempted (${Math.round((100 * passed) / attempted)}%)`;
  return `${rate}, ${notRun} not run`;
}

export function speedText(run: TryoutRun): string {
  const rate = run.report?.summary.output_tokens_per_sec;
  return rate === null || rate === undefined
    ? "n/a (the provider reported no usage)"
    : `${rate.toFixed(1)} output tokens/sec`;
}

/** How many tasks ran out of how many exist, so a quick run is not read as a full one. */
export function scopeText(run: TryoutRun, catalogueSize: number): string {
  const scope = run.full
    ? `Full test: all ${run.tasks.length} tasks`
    : `Quick test: ${run.tasks.length} of ${catalogueSize} tasks`;
  return run.cancelled ? `${scope}. Cancelled before it finished.` : scope;
}

/** What starting costs, said before the button is pressed. */
export function estimateText(status: TryoutStatus, full: boolean): string {
  const count = full ? status.catalogue.length : status.quick.length;
  const minutes = Math.ceil((count * status.timeout_secs) / 60);
  return (
    `Tests the saved model, ${status.model}. ` +
    `Runs ${count} of ${status.catalogue.length} small agent tasks, one at a time. ` +
    `Each task is stopped after ${status.timeout_secs} seconds, so this takes at most ` +
    `${minutes} minutes. The model is busy until it ends. ` +
    `Commands the model writes run on this machine without asking (sandbox: ${status.sandbox}), ` +
    `and a check on each command's text keeps the shell to the task's own directory.`
  );
}

function node<K extends keyof HTMLElementTagNameMap>(
  doc: Document,
  tag: K,
  className: string,
  text = "",
): HTMLElementTagNameMap[K] {
  const el = doc.createElement(tag);
  el.className = className;
  if (text) {
    el.textContent = text;
  }
  return el;
}

/** The per-task list. The state is the first word of each row. */
export function taskList(doc: Document, rows: TaskRow[]): HTMLElement {
  const list = node(doc, "ol", "tryout-tasks");
  for (const row of rows) {
    const item = node(doc, "li", "tryout-task");
    item.dataset.state = row.state;
    item.append(
      node(doc, "span", "tryout-task-state", STATE_WORD[row.state]),
      node(doc, "span", "tryout-task-name", row.task),
      node(doc, "span", "tryout-task-detail", row.detail),
    );
    list.append(item);
  }
  return list;
}

/** The result card for a finished run, with the copy button. */
export function resultCard(
  doc: Document,
  run: TryoutRun,
  catalogueSize: number,
  copy: (text: string) => Promise<void>,
): HTMLElement {
  const card = node(doc, "div", "tryout-card");
  const report = run.report;
  if (!report) {
    return card;
  }
  const hw = report.hardware;
  const ram = hw.ram_gb === null ? "RAM unknown" : `${hw.ram_gb} GB RAM`;
  const facts = node(doc, "dl", "tryout-facts");
  for (const [label, value] of [
    ["Model", report.model],
    ["Endpoint", report.endpoint],
    ["Hardware", `${hw.cpu}, ${ram}, ${hw.os}`],
    ["Passed", passRateText(run)],
    ["Speed", speedText(run)],
    ["Tasks", scopeText(run, catalogueSize)],
  ]) {
    facts.append(node(doc, "dt", "", label), node(doc, "dd", "", value));
  }
  card.append(facts);

  const text = run.text;
  if (text) {
    const button = node(doc, "button", "btn btn-deny tryout-copy", "Copy result");
    button.type = "button";
    const said = node(doc, "span", "tryout-copy-said");
    said.setAttribute("role", "status");
    button.addEventListener("click", () => {
      copy(text).then(
        () => (said.textContent = "Copied."),
        () => (said.textContent = "Copy failed."),
      );
    });
    card.append(button, said);
  }
  return card;
}

/** One line saying where things stand, for the live region. */
export function statusLine(status: TryoutStatus): string {
  const run = status.run;
  if (!status.available) {
    return status.unavailable_reason ?? "The test cannot run here.";
  }
  if (!run) {
    return "";
  }
  if (run.running) {
    const done = run.runs.length;
    return run.current
      ? `Running task ${done + 1} of ${run.tasks.length}: ${run.current}.`
      : `Running. ${done} of ${run.tasks.length} tasks finished.`;
  }
  return `${run.cancelled ? "Cancelled" : "Finished"}. Passed ${passRateText(run)}.`;
}

/**
 * The button, the estimate, the list and the card, built inside `host`.
 * Mounted twice: under the model form in settings and on the last step of
 * first-run setup. Each asks the server what is true, so they agree.
 */
export class TryoutView {
  private readonly doc: Document;
  private readonly deps: TryoutDeps;
  private readonly full: HTMLInputElement;
  private readonly estimate: HTMLElement;
  private readonly startButton: HTMLButtonElement;
  private readonly cancelButton: HTMLButtonElement;
  private readonly status: HTMLElement;
  private readonly results: HTMLElement;
  private readonly section: HTMLElement;
  private latest: TryoutStatus | null = null;
  private stopWatching: (() => void) | null = null;

  constructor(doc: Document, host: HTMLElement, deps: TryoutDeps) {
    this.doc = doc;
    this.deps = deps;

    const id = `tryout-${host.id || "view"}`;
    const heading = node(doc, "h4", "tryout-heading", "Can this model drive the agent?");
    this.estimate = node(doc, "p", "tryout-estimate");
    this.estimate.id = `${id}-estimate`;

    const fullLabel = node(doc, "label", "tryout-full");
    this.full = doc.createElement("input");
    this.full.type = "checkbox";
    this.full.addEventListener("change", () => this.draw());
    fullLabel.append(this.full, node(doc, "span", "", " Run every task (takes longer)"));

    this.startButton = node(doc, "button", "btn btn-deny tryout-start", "Test this model");
    this.startButton.type = "button";
    this.startButton.setAttribute("aria-describedby", this.estimate.id);
    this.startButton.addEventListener("click", () => void this.start());

    this.cancelButton = node(doc, "button", "btn btn-deny tryout-cancel", "Cancel test");
    this.cancelButton.type = "button";
    this.cancelButton.hidden = true;
    this.cancelButton.addEventListener("click", () => void this.cancel());

    const actions = node(doc, "div", "settings-actions tryout-actions");
    actions.append(this.startButton, this.cancelButton);

    this.status = node(doc, "p", "settings-result tryout-status");
    this.status.setAttribute("role", "status");
    this.status.setAttribute("aria-live", "polite");
    this.results = node(doc, "div", "tryout-results");

    // Nothing shows until the server has said what a run would be.
    this.section = node(doc, "section", "tryout");
    this.section.hidden = true;
    const section = this.section;
    section.setAttribute("aria-label", "Test this model");
    section.append(heading, this.estimate, fullLabel, actions, this.status, this.results);
    host.replaceChildren(section);
  }

  /** Ask the server where things stand and draw it. */
  async refresh(): Promise<void> {
    try {
      this.latest = await this.deps.fetch();
      this.draw();
    } catch (error) {
      this.say(error);
    }
  }

  private async start(): Promise<void> {
    this.startButton.disabled = true;
    try {
      await this.deps.start(this.full.checked);
      await this.refresh();
      this.cancelButton.focus();
    } catch (error) {
      await this.refresh();
      this.say(error);
    }
  }

  private async cancel(): Promise<void> {
    this.cancelButton.disabled = true;
    this.status.textContent = "Cancelling.";
    try {
      await this.deps.cancel();
    } catch (error) {
      await this.refresh();
      this.say(error);
    }
  }

  private say(error: unknown): void {
    this.status.textContent = error instanceof Error ? error.message : String(error);
    this.status.dataset.state = "fail";
  }

  private draw(): void {
    const status = this.latest;
    if (!status) {
      return;
    }
    this.section.hidden = false;
    const running = status.running;
    // Watch only while there is something to watch.
    if (running && !this.stopWatching) {
      this.stopWatching = this.deps.watch(() => void this.refresh());
    } else if (!running && this.stopWatching) {
      this.stopWatching();
      this.stopWatching = null;
    }

    const hadFocus = this.doc.activeElement === this.cancelButton;
    this.estimate.textContent = estimateText(status, this.full.checked);
    this.full.disabled = running;
    this.startButton.disabled = running || !status.available || !status.configured;
    this.startButton.textContent = status.run && !running ? "Test again" : "Test this model";
    this.cancelButton.hidden = !running;
    this.cancelButton.disabled = false;
    if (hadFocus && !running) {
      this.startButton.focus();
    }

    delete this.status.dataset.state;
    this.status.textContent = status.configured
      ? statusLine(status)
      : "Connect a model first, then test it.";

    const run = status.run;
    if (!run) {
      this.results.replaceChildren();
      return;
    }
    const parts: HTMLElement[] = [taskList(this.doc, taskRows(run))];
    if (!run.running) {
      parts.unshift(resultCard(this.doc, run, status.catalogue.length, this.deps.copy));
    }
    this.results.replaceChildren(...parts);
  }
}
