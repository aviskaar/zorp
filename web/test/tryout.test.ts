/**
 * "Test this model".
 *
 * The rules that matter are about what a reader concludes: a task that did
 * not run is not a fail, nothing attempted is n/a and not 0%, a quick run
 * says it was quick, and the copy button hands over the server's text
 * without touching it. The model name comes off a provider's listing, so it
 * has to land as text.
 */

import test from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

import {
  TryoutView,
  estimateText,
  passRateText,
  resultCard,
  scopeText,
  statusLine,
  taskList,
  taskRows,
  type TryoutDeps,
} from "../src/tryout.ts";
import type { TryoutRun, TryoutRunResult, TryoutStatus } from "../src/api.ts";

function fixture(): Document {
  const dom = new JSDOM('<!doctype html><body><div id="host"></div></body>');
  return dom.window.document as unknown as Document;
}

const QUICK = ["a_task", "b_task", "c_task"];
const CATALOGUE = [...QUICK, "d_task", "e_task", "f_task"];

function result(task: string, status: TryoutRunResult["status"], reason = ""): TryoutRunResult {
  return {
    task,
    repetition: 0,
    status,
    reason,
    steps: status === "not_run" ? null : 3,
    wall_secs: 2.04,
    output_tokens: null,
    timed_ms: 0,
  };
}

/** The exact block, with the spacing the CLI prints. */
const BLOCK =
  "zorp tryout (zorp 9.9.9)\nmodel     stub-model\n\n  pass     a_task                     3 steps     2.0s\n";

function run(runs: TryoutRunResult[], over: Partial<TryoutRun> = {}): TryoutRun {
  const notRun = runs.filter((r) => r.status === "not_run").length;
  return {
    running: false,
    tasks: QUICK,
    full: false,
    timeout_secs: 300,
    current: null,
    cancelled: false,
    runs,
    report: {
      zorp_version: "9.9.9",
      model: "stub-model",
      endpoint: "ollama, loopback",
      hardware: { cpu: "Apple M3 Pro", ram_gb: 36, os: "macOS 15.6 (aarch64)" },
      sandbox: "off",
      max_steps: 20,
      timeout_secs: 300,
      repetitions: 1,
      total_wall_secs: 6,
      summary: {
        passed: runs.filter((r) => r.status === "pass").length,
        attempted: runs.length - notRun,
        not_run: notRun,
        output_tokens_per_sec: 41.23,
        median_steps: 3,
      },
      runs,
    },
    text: BLOCK,
    ...over,
  };
}

function status(over: Partial<TryoutStatus> = {}): TryoutStatus {
  return {
    available: true,
    unavailable_reason: null,
    configured: true,
    model: "stub-model",
    catalogue: CATALOGUE,
    quick: QUICK,
    timeout_secs: 300,
    max_steps: 20,
    sandbox: "off",
    running: false,
    run: null,
    ...over,
  };
}

/* ---------------------------------------------------------------- */
/* pass, fail and not run are three different things                 */
/* ---------------------------------------------------------------- */

test("each task is drawn with its own word: pass, fail, not run", () => {
  const rows = taskRows(
    run([
      result("a_task", "pass"),
      result("b_task", "fail", "check failed"),
      result("c_task", "not_run", "a model request failed"),
    ]),
  );
  assert.deepEqual(
    rows.map((r) => r.state),
    ["pass", "fail", "not_run"],
  );
  const list = taskList(fixture(), rows);
  const words = [...list.querySelectorAll(".tryout-task-state")].map((n) => n.textContent);
  assert.deepEqual(words, ["pass", "fail", "not run"]);
  assert.ok(list.textContent?.includes("check failed"));
  assert.ok(list.textContent?.includes("a model request failed"));
});

test("a task a cancelled run never reached is not run, never a fail", () => {
  const cancelled = run([result("a_task", "not_run", "cancelled")], { cancelled: true });
  const rows = taskRows(cancelled);
  assert.deepEqual(
    rows.map((r) => r.state),
    ["not_run", "not_run", "not_run"],
  );
  assert.equal(rows[2].detail, "not reached");
  assert.ok(!taskList(fixture(), rows).textContent?.includes("fail"));
  // Every task asked for is counted, not only the one the report lists.
  assert.equal(passRateText(cancelled), "n/a (0 attempted), 3 not run");
});

test("while a run is going, the rest are running or waiting, not results", () => {
  const going = run([result("a_task", "pass")], {
    running: true,
    current: "b_task",
    report: null,
    text: null,
  });
  assert.deepEqual(
    taskRows(going).map((r) => r.state),
    ["pass", "running", "waiting"],
  );
  assert.equal(
    statusLine(status({ running: true, run: going })),
    "Running task 2 of 3: b_task.",
  );
});

/* ---------------------------------------------------------------- */
/* nothing attempted is n/a                                          */
/* ---------------------------------------------------------------- */

test("with nothing attempted the rate is n/a and no percentage is shown", () => {
  const nothing = run([
    result("a_task", "not_run", "the model did not answer"),
    result("b_task", "not_run", "the model did not answer"),
    result("c_task", "not_run", "the model did not answer"),
  ]);
  assert.equal(passRateText(nothing), "n/a (0 attempted), 3 not run");
  const card = resultCard(fixture(), nothing, CATALOGUE.length, async () => {});
  assert.ok(!card.textContent?.includes("%"));
  assert.ok(!card.textContent?.includes("0 of"));
});

test("the rate is over attempted tasks only", () => {
  const mixed = run([
    result("a_task", "pass"),
    result("b_task", "fail", "step limit"),
    result("c_task", "not_run", "setup failed"),
  ]);
  assert.equal(passRateText(mixed), "1 of 2 attempted (50%), 1 not run");
});

/* ---------------------------------------------------------------- */
/* the card                                                          */
/* ---------------------------------------------------------------- */

test("the card shows model, endpoint kind, hardware, rate, speed and scope", () => {
  const card = resultCard(fixture(), run([result("a_task", "pass")]), 6, async () => {});
  const facts = Object.fromEntries(
    [...card.querySelectorAll("dt")].map((dt) => [
      dt.textContent,
      dt.nextElementSibling?.textContent,
    ]),
  );
  assert.equal(facts["Model"], "stub-model");
  assert.equal(facts["Endpoint"], "ollama, loopback");
  assert.equal(facts["Hardware"], "Apple M3 Pro, 36 GB RAM, macOS 15.6 (aarch64)");
  assert.equal(facts["Speed"], "41.2 output tokens/sec");
  assert.equal(facts["Tasks"], "Quick test: 3 of 6 tasks");
});

test("a quick run, a full run and a cancelled run each say which they were", () => {
  assert.equal(scopeText(run([]), 18), "Quick test: 3 of 18 tasks");
  assert.equal(
    scopeText(run([], { full: true, tasks: CATALOGUE }), 6),
    "Full test: all 6 tasks",
  );
  assert.ok(scopeText(run([], { cancelled: true }), 18).endsWith("Cancelled before it finished."));
});

test("speed with no usage reported is n/a, not zero", () => {
  const quiet = run([result("a_task", "pass")]);
  quiet.report!.summary.output_tokens_per_sec = null;
  const card = resultCard(fixture(), quiet, 6, async () => {});
  assert.ok(card.textContent?.includes("n/a (the provider reported no usage)"));
});

test("Copy result copies the server's block exactly", async () => {
  const copied: string[] = [];
  const card = resultCard(fixture(), run([result("a_task", "pass")]), 6, async (text) => {
    copied.push(text);
  });
  const button = card.querySelector<HTMLButtonElement>("button.tryout-copy");
  assert.equal(button?.textContent, "Copy result");
  assert.equal(button?.type, "button");
  button?.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(copied, [BLOCK]);
  assert.equal(card.querySelector('[role="status"]')?.textContent, "Copied.");
});

test("a model name with markup in it lands as text", () => {
  const hostile = run([result("a_task", "pass")]);
  hostile.report!.model = "<img src=x onerror=alert(1)>";
  const card = resultCard(fixture(), hostile, 6, async () => {});
  assert.equal(card.querySelectorAll("img").length, 0);
  assert.ok(card.textContent?.includes("<img src=x onerror=alert(1)>"));
});

/* ---------------------------------------------------------------- */
/* before starting                                                   */
/* ---------------------------------------------------------------- */

test("the estimate states the task count, the timeout and that the model is busy", () => {
  const quick = estimateText(status(), false);
  assert.ok(quick.startsWith("Tests the saved model, stub-model."), quick);
  assert.ok(quick.includes("Runs 3 of 6 small agent tasks"), quick);
  assert.ok(quick.includes("300 seconds"), quick);
  assert.ok(quick.includes("at most 15 minutes"), quick);
  assert.ok(quick.includes("The model is busy"), quick);
  assert.ok(quick.includes("without asking (sandbox: off)"), quick);
  assert.ok(estimateText(status(), true).includes("Runs 6 of 6"));
});

/* ---------------------------------------------------------------- */
/* the view                                                          */
/* ---------------------------------------------------------------- */

function mount(first: TryoutStatus, over: Partial<TryoutDeps> = {}) {
  const doc = fixture();
  const calls = { start: [] as boolean[], cancel: 0, watching: 0 };
  let current = first;
  let nudge: () => void = () => {};
  const deps: TryoutDeps = {
    fetch: async () => current,
    start: async (full) => {
      calls.start.push(full);
    },
    cancel: async () => {
      calls.cancel += 1;
    },
    watch: (onChange) => {
      calls.watching += 1;
      nudge = onChange;
      return () => {
        calls.watching -= 1;
      };
    },
    copy: async () => {},
    ...over,
  };
  const host = doc.getElementById("host") as HTMLElement;
  const view = new TryoutView(doc, host, deps);
  const button = (name: string) =>
    host.querySelector<HTMLButtonElement>(`button.tryout-${name}`) as HTMLButtonElement;
  return {
    doc,
    host,
    view,
    calls,
    button,
    set: (next: TryoutStatus) => (current = next),
    nudge: () => nudge(),
    settle: () => new Promise((resolve) => setTimeout(resolve, 0)),
  };
}

test("the controls are real buttons with names, and status is a live region", async () => {
  const ui = mount(status());
  await ui.view.refresh();
  assert.equal(ui.button("start").textContent, "Test this model");
  assert.equal(ui.button("start").type, "button");
  const described = ui.button("start").getAttribute("aria-describedby") as string;
  assert.ok(ui.doc.getElementById(described)?.textContent?.includes("Runs 3 of 6"));
  assert.equal(ui.button("cancel").hidden, true);
  const live = ui.host.querySelector(".tryout-status");
  assert.equal(live?.getAttribute("role"), "status");
  assert.equal(live?.getAttribute("aria-live"), "polite");
  assert.ok(ui.host.querySelector("label input[type=checkbox]"));
});

test("starting asks for the quick run, shows Cancel, and follows the run to its card", async () => {
  const ui = mount(status());
  await ui.view.refresh();
  const going = run([], { running: true, current: "a_task", report: null, text: null });
  ui.set(status({ running: true, run: going }));
  ui.button("start").click();
  await ui.settle();
  assert.deepEqual(ui.calls.start, [false]);
  assert.equal(ui.button("start").disabled, true);
  assert.equal(ui.button("cancel").hidden, false);
  assert.equal(ui.doc.activeElement, ui.button("cancel"));
  assert.equal(ui.calls.watching, 1);
  assert.equal(ui.host.querySelector(".tryout-card"), null);

  ui.set(status({ run: run([result("a_task", "pass")]) }));
  ui.nudge();
  await ui.settle();
  assert.equal(ui.calls.watching, 0);
  assert.equal(ui.button("cancel").hidden, true);
  assert.equal(ui.button("start").textContent, "Test again");
  assert.equal(ui.doc.activeElement, ui.button("start"));
  assert.ok(ui.host.querySelector(".tryout-card"));
  assert.ok(ui.host.querySelector(".tryout-status")?.textContent?.startsWith("Finished."));
});

test("ticking the box asks for every task and the estimate says so first", async () => {
  const ui = mount(status());
  await ui.view.refresh();
  const box = ui.host.querySelector<HTMLInputElement>("input[type=checkbox]") as HTMLInputElement;
  box.checked = true;
  box.dispatchEvent(new (ui.doc.defaultView as unknown as Window & typeof globalThis).Event("change"));
  assert.ok(ui.host.querySelector(".tryout-estimate")?.textContent?.includes("Runs 6 of 6"));
  ui.button("start").click();
  await ui.settle();
  assert.deepEqual(ui.calls.start, [true]);
});

test("Cancel calls the cancel route", async () => {
  const going = run([], { running: true, current: "a_task", report: null, text: null });
  const ui = mount(status({ running: true, run: going }));
  await ui.view.refresh();
  ui.button("cancel").click();
  await ui.settle();
  assert.equal(ui.calls.cancel, 1);
});

test("a server without zorp-agent says why and offers no start", async () => {
  const reason = "The zorp-agent program was not found.";
  const ui = mount(status({ available: false, unavailable_reason: reason }));
  await ui.view.refresh();
  assert.equal(ui.button("start").disabled, true);
  assert.equal(ui.host.querySelector(".tryout-status")?.textContent, reason);
});

test("a refused start shows the server's sentence", async () => {
  const ui = mount(status(), {
    start: async () => {
      throw new Error("A test is already running. Wait for it or cancel it.");
    },
  });
  await ui.view.refresh();
  ui.button("start").click();
  await ui.settle();
  const live = ui.host.querySelector<HTMLElement>(".tryout-status");
  assert.ok(live?.textContent?.includes("already running"));
  assert.equal(live?.dataset.state, "fail");
});
