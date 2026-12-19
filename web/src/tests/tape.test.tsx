// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { parseRecording } from "../link/recording";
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

test("the Tape's icon-only Close button and Escape send the same action", async () => {
  const view = mount();
  const close = view.$('button[aria-label="Close"][title="Close"]')!;
  expect(close.querySelector(".ico")).not.toBeNull();
  expect(close.textContent).toBe("");
  expect(view.text(".sf-tape-keys")).toContain("Escclose");
  expect(view.text(".sf-tape")).not.toMatch(/glance/i);
  await userEvent.setup().click(close);
  view.key("Escape");
  expect(view.sent).toHaveLength(2);
  expect(view.sent[0]).toMatchObject({ ev: "action", act: "fleet.tape", value: "off" });
  expect(view.sent[1]).toEqual(view.sent[0]);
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

// The axis's labels, as Tern 0.9.60 drew them for the same keys on the same recording.
const labels = (view: ReturnType<typeof mount>) => [...view.shadow().querySelectorAll(".sf-tape-tick")].map(tick => tick.textContent);

test("zoom, pan, focus and fit move the window as they did in Tern; the axis keeps round times", async () => {
  const view = mount();
  const user = userEvent.setup();
  expect(view.text(".sf-tape-zv")).toBe("All");
  expect(view.$(".sf-tape-zout")!.className).toContain("off");
  expect(view.$(".sf-tape-fit")).toBeNull();
  expect(labels(view)).toEqual(["00:00", "05:00", "10:00", "15:00", "20:00 now"]);
  view.key("w");
  expect(view.text(".sf-tape-zv")).toBe("15m 23s");
  expect(labels(view)).toEqual(["06:00", "09:00", "12:00", "15:00", "18:00", "20:00 now"]);
  // Caps Lock's W zooms as w does.
  view.key("W");
  expect(view.text(".sf-tape-zv")).toBe("11m 50s");
  expect(labels(view)).toEqual(["10:00", "12:00", "14:00", "16:00", "18:00", "20:00 now"]);
  // Minor ticks every 30 s between 8:10 and 20:00, as in Tern.
  expect(view.shadow().querySelectorAll(".sf-tape-mt")).toHaveLength(18);
  // A pans a fifth of the window back; the cursor stays on the live edge, now out of sight.
  view.key("a");
  view.key("a");
  expect(labels(view)).toEqual(["04:00", "06:00", "08:00", "10:00", "12:00", "14:00"]);
  expect(view.text(".sf-tape-mode")).toBe("Following live edge");
  expect(view.$(".sf-tape-edge")).toBeNull();
  view.key("d");
  expect(labels(view)).toEqual(["06:00", "08:00", "10:00", "12:00", "14:00", "16:00"]);
  // O fits, as the Fit button does.
  view.key("o");
  expect(view.text(".sf-tape-zv")).toBe("All");
  // F on the running Bash step: 8:00 … now.
  view.key("f");
  expect(view.text(".sf-tape-zv")).toBe("12m 00s");
  await user.click(view.$(".sf-tape-fit")!);
  expect(view.text(".sf-tape-zv")).toBe("All");
  await user.click(view.$(".sf-tape-zin")!);
  expect(view.text(".sf-tape-zv")).toBe("15m 23s");
  view.key("=");
  view.key("-");
  await user.click(view.$(".sf-tape-zout")!);
  expect(view.text(".sf-tape-zv")).toBe("All");
  expect(view.sent).toEqual([]);
  view.done();
});

test(", and . move the cursor from step to step of the selected lane; a cursor off the window brings it along", () => {
  const view = mount();
  const time = () => view.text(".sf-tape-time");
  view.key("Home");
  for (const [key, want] of [[".", "04:00"], [".", "10:00"], [".", "10:00"], [",", "04:00"]]) {
    view.key(key);
    expect(time()).toBe(`Time cursor · ${want}`);
  }
  // @finch: from its step at 04:00 to its next, at 07:00.
  view.key("ArrowDown");
  view.key(".");
  expect(time()).toBe("Time cursor · 07:00");
  // Zoomed to 7m 00s at the live edge, Home brings the window to the start and . to 10:00 centres it there.
  view.key("ArrowUp");
  view.key("End");
  for (let i = 0; i < 4; i++) view.key("w");
  expect(view.text(".sf-tape-zv")).toBe("7m 00s");
  view.key("Home");
  // 0:00 … 7:00; the cursor's own label stands in for 00:00.
  expect(labels(view)).toEqual(["02:00", "04:00", "06:00"]);
  view.key(".");
  view.key(".");
  // 6:30 … 13:30.
  expect(view.text(".sf-tape-ph")).toBe("10:00");
  expect(labels(view)).toEqual(["08:00", "12:00"]);
  view.done();
});

test("the Steps list shows the selected lane's steps and commands; a press puts the cursor at one, a double click focuses it", async () => {
  const view = mount();
  const user = userEvent.setup();
  const calls = () => [...view.shadow().querySelectorAll(".sf-tape-call")];
  expect(view.text(".sf-tape-log-head")).toBe("Steps · @cedar3 steps");
  expect(calls().map(row => [row.querySelector(".sf-tape-call-t")!.textContent, row.querySelector(".sf-tape-call-l")!.textContent, row.querySelector(".sf-tape-call-d")!.textContent]))
    .toEqual([["00:00", "Read src/export.rs", "3m 00s"], ["04:00", "Edit src/export.rs", "5m 00s"], ["10:00", "Bash cargo nextest run", "running"]]);
  expect(calls().map(row => row.classList.contains("at"))).toEqual([false, false, true]);
  // The running step's two commands, each placed along it; the one at the cursor marked.
  const cmds = [...view.shadow().querySelectorAll<HTMLElement>(".sf-tape-cmd")];
  expect(cmds.map(cmd => cmd.querySelector(".sf-tape-cmd-r")?.textContent)).toEqual(["×2", undefined]);
  expect(cmds.map(cmd => [cmd.querySelector<HTMLElement>(".sf-tape-cmd-b")!.style.left, cmd.querySelector<HTMLElement>(".sf-tape-cmd-b")!.style.width]))
    .toEqual([["0%", "30%"], ["40%", "60%"]]);
  expect(cmds.map(cmd => cmd.classList.contains("at"))).toEqual([false, true]);
  expect(view.shadow().querySelector(".sf-tape-calls")!.children[3]).toBe(cmds[0].parentElement);
  await user.click(cmds[0]);
  expect(view.text(".sf-tape-time")).toBe("Time cursor · 10:00");
  await user.click(calls()[1]);
  expect(view.text(".sf-tape-time")).toBe("Time cursor · 04:00");
  expect(view.text(".sf-tape-insp-title")).toBe("Edit src/export.rs");
  await user.dblClick(calls()[1]);
  expect(view.text(".sf-tape-zv")).toBe("6m 00s");
  // Another lane, another list.
  view.key("ArrowDown");
  expect(view.text(".sf-tape-log-head")).toBe("Steps · @finch2 steps");
  expect(view.sent).toEqual([]);
  view.done();
});

test("each span takes its tool's category: its block, its step, the overview and the moment's chip", () => {
  const view = mount();
  view.frame(["set", "tape.cedar.0", { tool: "read" }], ["set", "tape.cedar.1", { tool: "edit" }], ["set", "tape.cedar.2", { tool: "bash" }]);
  const cats = (selector: string) => [...view.shadow().querySelectorAll(selector)].map(el => el.getAttribute("data-cat"));
  expect(cats('[data-lane="cedar"] .sf-tape-span')).toEqual(["explore", "edit", "run"]);
  expect(cats('[data-lane="cedar/b1"] .sf-tape-span')).toEqual(["run"]);
  expect(cats('[data-lane="finch"] .sf-tape-span')).toEqual(["other", "other"]);
  expect(cats(".sf-tape-call")).toEqual(["explore", "edit", "run"]);
  expect(cats(".sf-tape-lg")).toEqual(["explore", "edit", "run", "agents", "other"]);
  expect(view.text(".sf-tape-cat")).toBe("Run · bash");
  view.key("Home");
  expect(view.text(".sf-tape-cat")).toBe("Explore · read");
  view.key("ArrowDown");
  view.key("End");
  expect(view.text(".sf-tape-cat")).toBe("Other");
  // The overview: where each category ran, over the whole Tape, and where a span failed.
  const bars = (cat: string) => [...view.shadow().querySelectorAll<HTMLElement>(`.sf-tape-ov-row[data-cat="${cat}"] > i`)].map(bar => [bar.style.left, bar.style.width]);
  expect(bars("explore")).toEqual([["0%", "15%"]]);
  expect(bars("run")).toEqual([["50%", "50%"]]);
  expect(bars("other")).toEqual([["5%", "55%"]]);
  expect([...view.shadow().querySelectorAll<HTMLElement>(".sf-tape-ov-err > i")].map(bar => [bar.style.left, bar.style.width])).toEqual([["35%", "25%"]]);
  view.done();
});

test("zoomed in, a span outside the window is not drawn and one partly in it is cut at the track's edge", () => {
  const view = mount();
  expect(view.$(".sf-tape-win")).toBeNull();
  for (let i = 0; i < 4; i++) view.key("w");
  // 13:00 … 20:00: of @cedar's steps only the running one shows, from before the window's start.
  const spans = [...view.shadow().querySelectorAll<HTMLElement>('[data-lane="cedar"] .sf-tape-span')];
  expect(spans.map(span => span.querySelector(".sf-tape-sl")!.textContent)).toEqual(["Bash cargo nextest run"]);
  expect(parseFloat(spans[0].style.left)).toBeCloseTo(-3 / 7 * 100, 0);
  expect(view.shadow().querySelectorAll('[data-lane="juniper"] .sf-tape-span')).toHaveLength(0);
  // The overview frames the window.
  expect(parseFloat(view.$(".sf-tape-win")!.style.left)).toBeCloseTo(65, 1);
  view.done();
});

test("a new frame keeps the window: held to the live edge it follows now, else it stays; a new start keeps it inside", () => {
  const view = mount();
  view.key("w");
  view.key("w");
  view.frame(["set", "layer.tape.t", { now: start + 25 * minute }]);
  expect(view.text(".sf-tape-zv")).toBe("11m 50s");
  expect(labels(view).at(-1)).toBe("25:00 now");
  view.key("a");
  const panned = labels(view);
  view.frame(["set", "layer.tape.t", { now: start + 26 * minute }]);
  expect(labels(view)).toEqual(panned);
  // A later start pushes the window inside the Tape; an earlier one leaves it where it was.
  view.frame(["set", "layer.tape.t", { start: start + 12 * minute }]);
  expect(labels(view)[0]).toBe("00:00");
  view.frame(["set", "layer.tape.t", { start: start - 10 * minute }]);
  expect(view.text(".sf-tape-zv")).toBe("11m 50s");
  // A Tape shorter than the window shows all of it.
  view.frame(["set", "layer.tape.t", { start: start + 20 * minute }]);
  expect(view.text(".sf-tape-zv")).toBe("All");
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

test("a Tape months long, or with no start, keeps the axis to at most six major ticks", () => {
  const view = mount();
  for (const from of [start - 90 * 24 * 60 * minute, 0]) {
    view.frame(["set", "layer.tape.t", { start: from }]);
    // The major ticks with a label, the live edge, and the minor ticks between them.
    expect(view.shadow().querySelectorAll(".sf-tape-tick").length).toBeLessThanOrEqual(7);
    expect(view.shadow().querySelectorAll(".sf-tape-mt").length).toBeLessThanOrEqual(30);
  }
  expect([axisStep(20 * minute), axisStep(5 * 24 * 60 * minute), axisStep(90 * 24 * 60 * minute)]).toEqual([5 * minute, 24 * 60 * minute, 20 * 24 * 60 * minute]);
  view.done();
});

test("times on the axis and lengths of time read as Tern writes them", () => {
  expect([clock(0), clock(4 * minute), clock(64 * minute + 5000)]).toEqual(["00:00", "04:00", "1:04:05"]);
  expect([duration(42_000), duration(4 * minute), duration(65 * minute)]).toEqual(["42s", "4m 00s", "1h 05m"]);
});
