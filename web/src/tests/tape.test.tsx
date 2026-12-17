// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { parseRecording } from "../link";
import { mountTsp } from "../tsp";
import { axisStep, clock, duration } from "../tsp/kinds/tape";
import { isPaneReport } from "./tsp-fixture";

const kinds = "fixtures/kinds/";
const fixture = [...parseRecording(readFileSync(`${kinds}tape.jsonl`, "utf8"))].filter(message => message.dir === "out");
const start = 1765965600000, minute = 60_000;

function mount() {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Record<string, unknown>[] = [];
  const keys: string[] = [];
  const replies: Record<string, unknown>[] = [];
  const tsp = mountTsp(host, { send: message => {
    if (message.verb === "k") keys.push((message.body as { data: string }).data);
    else if (message.verb === "r") replies.push(message.body as Record<string, unknown>);
    else if (message.verb === "e" && !isPaneReport(message)) sent.push(message.body as Record<string, unknown>);
  } });
  act(() => { for (const message of fixture) tsp.accept(message); });
  let sequence = 1;
  const frame = (...ops: unknown[][]) => act(() => tsp.accept({ dir: "out", verb: "f", body: { sf: "s1", s: ++sequence, ops } }));
  const shadow = () => host.firstElementChild!.shadowRoot!;
  const $ = (selector: string) => shadow().querySelector<HTMLElement>(selector);
  const key = (name: string) => act(() => { fireEvent.keyDown($(".sf-tape") ?? shadow().querySelector(".sf-region")!, { key: name }); });
  const text = (selector: string) => $(selector)?.textContent;
  const done = () => { act(() => tsp.dispose()); host.remove(); };
  return { sent, keys, replies, frame, $, key, text, shadow, done };
}

test("the Tape sends the events Tern recorded for the same gestures", async () => {
  const view = mount();
  const user = userEvent.setup();
  for (const line of readFileSync(`${kinds}events/tape.gestures`, "utf8").trim().split("\n")) {
    const [gesture, arg] = line.split(/ (.*)/s);
    if (gesture === "key") view.key(arg);
    else if (gesture === "type") for (const ch of arg) view.key(ch);
    else await user[gesture === "dblclick" ? "dblClick" : "click"](view.$(arg)!);
  }
  const tern = readFileSync(`${kinds}events/tape.events`, "utf8").trim().split("\n").map(line => JSON.parse(line));
  expect(view.sent).toEqual(tern);
  // While it shows, the Tape takes every key: none reaches the program.
  expect(view.keys).toEqual([]);
  view.done();
});

test("the web announces the tray, so collab sends it the tray and the Tape", () => {
  const view = mount();
  expect(view.replies.find(reply => reply.r === "hello")?.features).toContain("tray");
  view.done();
});

test("the inspector shows the selected lane's step at the cursor, else the last one before it", () => {
  const view = mount();
  // At the live edge: @cedar's open step, with its live time.
  expect(view.$(".sf-tape")!.className).toContain("follow");
  expect(view.text(".sf-tape-insp-title")).toBe("Bash cargo nextest run");
  expect(view.text(".sf-tape-insp-meta")).toBe("@cedar · 10:00 → now · 10m 00s");
  expect(view.text(".sf-tape-mode")).toBe("Following live edge");
  // @finch at 04:00: the step under the cursor, with its agent door.
  view.key("Home");
  view.key("ArrowDown");
  for (let i = 0; i < 8; i++) view.key("ArrowRight");
  expect(view.text(".sf-tape-time")).toBe("Time cursor · 04:00");
  expect(view.text(".sf-tape-mode")).toBe("Scrubbed into history");
  expect(view.text(".sf-tape-insp-title")).toBe("Ask @cedar for the header list");
  expect(view.text(".sf-tape-door-s")).toBe("Agent thread");
  expect(view.text(".sf-tape-retry")).toBe("Retry @finch");
  // @finch at 06:30, between its steps: the one that ended before the cursor.
  for (let i = 0; i < 5; i++) view.key("ArrowRight");
  expect(view.text(".sf-tape-insp-title")).toBe("Ask @cedar for the header list");
  // @moss has no step; the job lane opens its output.
  view.key("ArrowDown");
  expect(view.text(".sf-tape-insp-body")).toContain("No step at this time");
  view.key("ArrowDown");
  expect(view.text(".sf-tape-open")).toBe("Open job output↵");
  // At the start nothing had begun on @juniper's lane yet.
  view.key("ArrowDown");
  view.key("Home");
  expect(view.text(".sf-tape-insp-body")).toContain("No step at this time");
  // A url door is a link; a file door does nothing.
  view.key("End");
  expect(view.$("a.sf-tape-door")?.getAttribute("href")).toBe("https://example.com/report");
  view.key("ArrowUp");
  view.key("ArrowUp");
  view.key("ArrowUp");
  view.key("ArrowUp");
  view.key("Home");
  expect(view.$("div.sf-tape-door")?.textContent).toContain("src/export.rs");
  act(() => { view.$("div.sf-tape-door")!.click(); });
  expect(view.sent).toEqual([]);
  view.done();
});

test("a new frame redraws the lanes; the cursor stays where the user put it, or rides the new live edge", () => {
  const view = mount();
  view.frame(["set", "layer.tape.t", { now: start + 25 * minute }],
    ["add", "tape.moss.0", "tape.moss", null, { id: "tape.moss.0", k: "row", p: { role: "omp.tape.span", t0: start + 21 * minute, state: "run", label: "Read the plan" } }]);
  expect(view.text(".sf-tape-el")).toBe("25m 00s elapsed");
  expect(view.$('[data-lane="moss"] .sf-tape-sl')?.textContent).toBe("Read the plan");
  expect(view.text(".sf-tape-time")).toBe("Time cursor · 25:00");
  view.key("ArrowLeft");
  view.frame(["set", "layer.tape.t", { now: start + 26 * minute }]);
  expect(view.text(".sf-tape-time")).toBe("Time cursor · 24:30");
  view.key("End");
  expect(view.text(".sf-tape-time")).toBe("Time cursor · 26:00");
  view.done();
});

test("the keys go back to the composer once the Tape is gone", () => {
  const view = mount();
  view.key("x");
  expect(view.keys).toEqual([]);
  view.frame(["del", "layer.tape"]);
  expect(view.$(".sf-tape")).toBeNull();
  act(() => { fireEvent.keyDown(view.shadow().querySelector(".sf-region")!, { key: "Escape" }); });
  expect(view.keys).toHaveLength(1);
  view.done();
});

test("a Tape months long, or with no start, keeps the axis to at most five major ticks", () => {
  const view = mount();
  for (const from of [start - 90 * 24 * 60 * minute, 0]) {
    view.frame(["set", "layer.tape.t", { start: from }]);
    // The major ticks with a label, the live edge, and the minor ticks between them.
    expect(view.shadow().querySelectorAll(".sf-tape-tick").length).toBeLessThanOrEqual(6);
    expect(view.shadow().querySelectorAll(".sf-tape-mt").length).toBeLessThanOrEqual(20);
  }
  expect([axisStep(20 * minute), axisStep(5 * 24 * 60 * minute), axisStep(90 * 24 * 60 * minute)]).toEqual([5 * minute, 24 * 60 * minute, 20 * 24 * 60 * minute]);
  view.done();
});

test("times on the axis and lengths of time read as Tern writes them", () => {
  expect([clock(0), clock(4 * minute), clock(64 * minute + 5000)]).toEqual(["00:00", "04:00", "1:04:05"]);
  expect([duration(42_000), duration(4 * minute), duration(65 * minute)]).toEqual(["42s", "4m 00s", "1h 05m"]);
});
