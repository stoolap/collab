// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, createEvent, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { axisStep, clock, duration } from "../tsp/kinds/tape";
import { tapeRange } from "../tsp/kinds/task-tape";
import { webReplayRoles } from "../tsp/role-names";
import { webSelector } from "../tsp/sheet";
import { isPaneReport } from "./tsp-fixture";

const kinds = "fixtures/kinds/";
const fixture = Array.from(parseRecording(readFileSync(`${kinds}tape.jsonl`, "utf8")), webReplayRoles).filter(message => message.dir === "out");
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
  const key = (name: string) => act(() => { fireEvent.keyDown($(".cb-tape") ?? shadow().querySelector(".cb-region")!, { key: name }); });
  const text = (selector: string) => $(selector)?.textContent;
  const done = () => { act(() => tsp.dispose()); host.remove(); };
  return { sent, keys, replies, frame, $, key, text, shadow, done };
}

test("the task Tape moves focus through three overlaps and Esc closes the story before the Tape", () => {
  const view = mount();
  const day = new Date(2026, 11, 20).getTime(), now = day + 12 * 60 * minute;
  const clock = vi.spyOn(Date, "now").mockReturnValue(now);
  try {
    const root = "layer.tape.t", history = `${root}.history`;
    const row = (task: number, owner: string, from: number, to?: number, extra = {}) => ({
      id: `${history}.${task}`, k: "col", p: { detail: { task, owner, title: "Report", from, to, ...extra } },
    });
    view.frame(["set", root, { detail: "task-timeline" }], ["add", history, root, null, { id: history, k: "col", p: { start: day }, c: [
      row(1, "alice", now - 55 * minute, now - 5 * minute, { ticks: [[now - 24 * minute, "review-back", "carol"]] }),
      row(2, "alice", now - 30 * minute, now - 20 * minute), row(3, "alice", now - 25 * minute),
      row(4, "alice", now - 55 * minute, now - 5 * minute, { hasParts: true }), row(5, "bob", now - 47 * minute, now - 45 * minute),
      row(6, "bob", now - 5 * 60 * minute, now - 4 * 60 * minute - minute),
    ] }]);
    const tape = view.$(".cb-task-tape")!;
    const task = (id: number) => tape.querySelector<HTMLButtonElement>(`[data-task="${id}"]`)!;
    expect(tape.querySelector('[aria-pressed="true"]')?.textContent).toBe("4 h");
    expect([1, 2, 3].map(id => task(id).style.getPropertyValue("--tape-row"))).toEqual(["0", "1", "2"]);
    expect(task(4).hasAttribute("data-parent")).toBe(true);
    expect(task(6)).toBeNull();
    expect(tape.querySelector(".cb-task-tape-review[data-back]")?.closest(".cb-task-tape-lane")?.textContent).toContain("carol");
    expect(task(1).querySelector(".cb-task-tape-return")).not.toBeNull();
    act(() => task(2).focus());
    fireEvent.keyDown(task(2), { key: "ArrowRight" });
    expect(view.shadow().activeElement).toBe(task(3));
    expect(tape.querySelector(".cb-task-tape-hint")?.textContent).toContain("#3 Report · alice · working now");
    fireEvent.keyDown(task(3), { key: "ArrowDown" });
    expect(view.shadow().activeElement).toBe(task(5));
    fireEvent.keyDown(task(5), { key: "Enter" });
    expect(view.sent.at(-1)).toMatchObject({ ev: "action", act: "story", value: 5 });
    fireEvent.keyDown(task(5), { key: "Escape" });
    expect(view.sent.at(-1)).toMatchObject({ act: "story", value: 0 });
    fireEvent.keyDown(task(5), { key: "Escape" });
    expect(view.sent.at(-1)).toMatchObject({ act: "fleet.tape", value: "off" });
    expect(view.sent.filter(e => e.act === "range")).toEqual([expect.objectContaining({ value: day })]);
    expect(view.keys).toEqual([]);
    const wheel = createEvent.wheel(tape.querySelector(".cb-task-tape-grid")!, { deltaX: -10000 });
    fireEvent(tape.querySelector(".cb-task-tape-grid")!, wheel);
    expect(wheel.defaultPrevented).toBe(true);
    expect(tape.querySelector(".cb-task-tape-empty")?.textContent).toBe("No task moved in this range");
    expect(tape.querySelector(".cb-task-tape-nowline")).toBeNull();
    fireEvent.wheel(tape.querySelector(".cb-task-tape-grid")!, { deltaX: 10000 });
    expect(tape.querySelector(".cb-task-tape-empty")).toBeNull();
    expect(task(6)).toBeNull();
    fireEvent.click([...tape.querySelectorAll("button")].find(b => b.textContent === "Today")!);
    expect(task(6)?.getAttribute("aria-label")).toContain("worked");
    fireEvent.click([...tape.querySelectorAll("button")].find(b => b.textContent === "1 h")!);
    expect(task(6)).toBeNull();
    expect(tape.querySelector(".cb-tape-keys, .cb-tape-over, .cb-tape-zoom")).toBeNull();
  } finally { view.done(); clock.mockRestore(); }
});

test("Live shows whether the task Tape ends at now and brings it back in the same range", () => {
  let narrow = false;
  const listeners = new Set<() => void>();
  vi.stubGlobal("matchMedia", (query: string) => ({ get matches() { return query === "(max-width: 600px)" && narrow; },
    addEventListener(_: string, listener: () => void) { listeners.add(listener); }, removeEventListener(_: string, listener: () => void) { listeners.delete(listener); } }));
  const resize = (value: boolean) => act(() => { narrow = value; listeners.forEach(listener => listener()); });
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 11, 20, 23, 59, 50));
  const view = mount();
  try {
    view.frame(["set", "layer.tape.t", { detail: "task-timeline" }]);
    const button = (name: string) => [...view.shadow().querySelectorAll<HTMLButtonElement>(".cb-task-tape-head button")].find(b => b.textContent === name);
    const pressed = (name: string) => button(name)?.getAttribute("aria-pressed");
    const back = () => fireEvent.wheel(view.$(".cb-task-tape-grid")!, { deltaX: -100 });
    const live = (range: string) => {
      expect(pressed("Live")).toBe("true");
      expect(view.$(".cb-task-tape-axis strong")).not.toBeNull();
      expect(pressed(range)).toBe("true");
    };
    live("4 h");
    for (const range of ["4 h", "1 h"]) {
      fireEvent.click(button(range)!);
      live(range);
      back();
      expect(pressed("Live")).toBe("false");
      expect(view.$(".cb-task-tape-axis strong")).toBeNull();
      fireEvent.click(button("Live")!);
      live(range);
    }
    back();
    fireEvent.click(button("4 h")!);
    live("4 h");
    fireEvent.click(button("Today")!);
    back();
    live("Today");
    fireEvent.click(button("1 h")!);
    // The narrow list cannot move the window: its Live shows only while there is a moved window to bring back.
    resize(true);
    expect(button("Live")).toBeUndefined();
    resize(false);
    back();
    resize(true);
    expect(pressed("Live")).toBe("false");
    fireEvent.click(button("Live")!);
    expect(button("Live")).toBeUndefined();
    resize(false);
    back();
    expect(pressed("Live")).toBe("false");
    act(() => vi.advanceTimersByTime(20_000));
    live("1 h");
    expect(view.sent.filter(e => e.act === "range")).toHaveLength(2);
  } finally { view.done(); vi.useRealTimers(); vi.unstubAllGlobals(); }
});

test("Now opens the member or the exact decision, and a story shows only held steps", () => {
  const view = mount();
  const day = new Date(2026, 11, 20).getTime(), now = day + 12 * 60 * minute;
  const clock = vi.spyOn(Date, "now").mockReturnValue(now);
  try {
    const root = "layer.tape.t", history = `${root}.history`, members = `${root}.members`;
    const roster = {
      alice: { task: 7, waitingTask: 7, last: "Asked a question", since: now - minute, decision: ["Answer", "reply:7:83"] },
      bob: { task: 8, decision: ["Allow", "permission:82"] }, carol: {}, dan: { idle: true },
    };
    const task = { task: 7, title: "Release notes", owner: "alice", from: now - 30 * minute };
    view.frame(["set", root, { detail: "task-timeline" }],
      ["add", members, root, null, { id: members, k: "col", p: { detail: roster }, c: Object.keys(roster).map(name =>
        ({ id: `${members}.${name}`, k: "avatar", p: { text: name, seed: name } })) }],
      ["add", history, root, null, { id: history, k: "col", p: { start: day }, c: [
        { id: `${history}.7`, k: "col", p: { detail: task } },
        { id: `${history}.8`, k: "col", p: { detail: { ...task, task: 8, owner: "bob" } } },
      ] }]);
    const tape = view.$(".cb-task-tape")!;
    const button = (name: string) => [...tape.querySelectorAll("button")].find(b => b.textContent === name)!;
    expect([...tape.querySelectorAll(".cb-task-tape-member-open")].map(b => b.getAttribute("aria-label"))).toEqual(["Open @alice", "Open @bob", "Open @carol", "Open @dan"]);
    expect(button("Allow").parentElement?.dataset.decision).toBe("approve");
    expect(button("Answer").parentElement?.dataset.decision).toBe("ask");
    expect(tape.querySelector('[data-task="7"]')?.getAttribute("aria-label")).toContain("waits for you");
    expect(tape.querySelector('[data-task="8"]')?.getAttribute("aria-label")).toContain("working now");
    for (const [name, value] of [["Allow", "permission:82"], ["Answer", "reply:7:83"]]) {
      fireEvent.click(button(name));
      expect(view.sent.at(-1)).toMatchObject({ act: "decision", value });
    }
    fireEvent.click(tape.querySelector('[aria-label="Open @dan"]')!);
    expect(view.sent.at(-1)).toMatchObject({ act: "member", value: "dan" });

    fireEvent.click(tape.querySelector('[data-task="7"]')!);
    const detail = { task: 7, stages: [{ millis: 16 * minute, count: 2 }], parts: [12],
      periods: [{ stage: "review", from: now - 4 * minute, to: now - minute, actor: "bob", result: "review-back" }],
      marks: [{ at: now - minute, kind: "review-back", actor: "bob", finding: "Keep the heading" }] };
    view.frame(["set", history, { detail }]);
    expect(view.text(".cb-task-tape-story")).toContain("Keep the heading");
    expect(view.text(".cb-task-tape-stages")).toContain("Work16m · ×2");
    expect(view.text(".cb-task-tape-story-meta")).toContain("Total 30m");
    expect(view.text(".cb-task-tape-story")).not.toContain("steps");
    fireEvent.click(button("#12"));
    expect(view.sent.at(-1)).toMatchObject({ act: "task", value: 12 });
    fireEvent.click(button("Open task"));
    expect(view.sent.at(-1)).toMatchObject({ act: "task", value: 7 });
    const steps = `${history}.task-steps`, period = `${steps}.0`;
    view.frame(["add", steps, history, null, { id: steps, k: "col", c: [
      { id: period, k: "col", p: { detail: 1 }, c: [{ id: `${period}.1`, k: "col", p: {
        detail: { at: now - 2 * minute, tool: "Read", target: "report", label: "Read report", millis: 12, state: "done" },
      } }] },
    ] }]);
    expect(tape.querySelector('[aria-label="Tool steps"]')?.textContent).toBe("11:58Readreport12msdone");
  } finally { view.done(); clock.mockRestore(); }
});

test("an empty narrow task Tape ignores arrows and Enter but still closes", () => {
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(max-width: 600px)", addEventListener() {}, removeEventListener() {} }));
  const view = mount();
  try {
    view.frame(["set", "layer.tape.t", { detail: "task-timeline" }]);
    const tape = view.$(".cb-task-tape")!;
    expect(tape.querySelector(".cb-task-tape-axis")).toBeNull();
    expect(tape.querySelector(".cb-task-tape-empty")?.textContent).toBe("No task moved in this range");
    const before = view.sent.length;
    for (const key of ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Enter"]) {
      expect(fireEvent.keyDown(tape, { key })).toBe(false);
    }
    expect(view.sent).toHaveLength(before);
    expect(view.keys).toEqual([]);
    fireEvent.keyDown(tape, { key: "Escape" });
    expect(view.sent.at(-1)).toMatchObject({ act: "fleet.tape", value: "off" });
  } finally { view.done(); vi.unstubAllGlobals(); }
});

test("Now advances elapsed time locally and clamps a browser 90 seconds behind to zero", () => {
  vi.useFakeTimers();
  const start = new Date(2026, 11, 20, 12).getTime();
  vi.setSystemTime(start - 90_000);
  const view = mount();
  try {
    const root = "layer.tape.t", members = `${root}.members`;
    view.frame(["set", root, { detail: "task-timeline" }], ["add", members, root, null, {
      id: members, k: "col", p: { detail: { alice: { since: start, last: "Reads the report" } } },
      c: [{ id: `${members}.alice`, k: "avatar", p: { seed: "alice", text: "alice" } }],
    }]);
    const elapsed = () => view.text(".cb-task-tape-member-open time");
    expect(elapsed()).toBe("0s");
    const before = view.sent.length;
    act(() => vi.advanceTimersByTime(91_000));
    expect(elapsed()).toBe("1s");
    act(() => vi.advanceTimersByTime(4_000));
    expect(elapsed()).toBe("5s");
    expect(view.sent).toHaveLength(before);
  } finally { view.done(); vi.useRealTimers(); }
});

test("the task Tape clamps panning at midnight and at the live edge", () => {
  const hour = 60 * minute;
  expect(tapeRange("4 h", 0, 12 * hour, -hour)).toEqual({ from: 0, to: 4 * hour });
  expect(tapeRange("1 h", 0, 12 * hour, 13 * hour)).toEqual({ from: 11 * hour, to: 12 * hour });
  expect(tapeRange("Today", 0, 12 * hour, 4 * hour)).toEqual({ from: 0, to: 12 * hour });
  expect(tapeRange("4 h", 0, hour)).toEqual({ from: 0, to: hour });
});

test("the Tape sends the events Tern recorded for the same gestures", async () => {
  const view = mount();
  const user = userEvent.setup();
  for (const line of readFileSync(`${kinds}events/tape.gestures`, "utf8").trim().split("\n")) {
    const [gesture, arg] = line.split(/ (.*)/s);
    if (gesture === "key") view.key(arg);
    else if (gesture === "type") for (const ch of arg) view.key(ch);
    else await user[gesture === "dblclick" ? "dblClick" : "click"](view.$(webSelector(arg))!);
  }
  const tern = readFileSync(`${kinds}events/tape.events`, "utf8").trim().split("\n").map(line => JSON.parse(line));
  expect(view.sent).toEqual(tern);
  // The Tape's keys do not reach the program as bytes.
  expect(view.keys).toEqual([]);
  view.done();
});

test("the Tape leaves browser shortcuts alone while it has the keys", () => {
  const view = mount();
  try {
    const tape = view.$(".cb-tape")!;
    for (const init of [{ key: "r", metaKey: true }, { key: "F5" }]) {
      const event = createEvent.keyDown(tape, init);
      act(() => { fireEvent(tape, event); });
      expect(event.defaultPrevented).toBe(false);
    }
    expect(view.keys).toEqual([]);
    expect(view.sent).toEqual([]);
  } finally { view.done(); }
});

test("the web announces the tray, so collab sends it the tray and the Tape", () => {
  const view = mount();
  expect(view.replies.find(reply => reply.r === "hello")?.features).toContain("tray");
  view.done();
});

test("the Tape's icon-only Close button and Escape send the same action", async () => {
  const view = mount();
  const close = view.$('button[aria-label="Close"][data-tip="Close  Esc"]')!;
  expect(close.querySelector(".ico")).not.toBeNull();
  expect(close.textContent).toBe("");
  expect(view.text(".cb-tape-keys")).toContain("Escclose");
  expect(view.text(".cb-tape")).not.toMatch(/glance/i);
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
  expect(view.$(".cb-tape")!.className).toContain("follow");
  expect(view.text(".cb-tape-insp-title")).toBe("Bash cargo nextest run");
  expect(view.text(".cb-tape-insp-meta")).toBe("@cedar · 10:00 → now · 10m 00s");
  expect(view.text(".cb-tape-mode")).toBe("Following live edge");
  // @finch at 04:00: the step under the cursor, with its agent door.
  view.key("Home");
  view.key("ArrowDown");
  for (let i = 0; i < 8; i++) view.key("ArrowRight");
  expect(view.text(".cb-tape-time")).toBe("Time cursor · 04:00");
  expect(view.text(".cb-tape-mode")).toBe("Scrubbed into history");
  expect(view.text(".cb-tape-insp-title")).toBe("Ask @cedar for the header list");
  expect(view.text(".cb-tape-door-s")).toBe("Agent thread");
  expect(view.text(".cb-tape-retry")).toBe("Retry @finch");
  // @finch at 06:30, between its steps: the one that ended before the cursor.
  for (let i = 0; i < 5; i++) view.key("ArrowRight");
  expect(view.text(".cb-tape-insp-title")).toBe("Ask @cedar for the header list");
  // @moss has no step; the job lane opens its output.
  view.key("ArrowDown");
  expect(view.text(".cb-tape-insp-body")).toContain("No step at this time");
  view.key("ArrowDown");
  expect(view.text(".cb-tape-open")).toBe("Open job output↵");
  // At the start nothing had begun on @juniper's lane yet.
  view.key("ArrowDown");
  view.key("Home");
  expect(view.text(".cb-tape-insp-body")).toContain("No step at this time");
  // A url door is a link; a file door does nothing.
  view.key("End");
  expect(view.$("a.cb-tape-door")?.getAttribute("href")).toBe("https://example.com/report");
  view.key("ArrowUp");
  view.key("ArrowUp");
  view.key("ArrowUp");
  view.key("ArrowUp");
  view.key("Home");
  expect(view.$("div.cb-tape-door")?.textContent).toContain("src/export.rs");
  act(() => { view.$("div.cb-tape-door")!.click(); });
  expect(view.sent).toEqual([]);
  view.done();
});

test("a new frame redraws the lanes; the cursor stays where the user put it, or rides the new live edge", () => {
  const view = mount();
  view.frame(["set", "layer.tape.t", { now: start + 25 * minute }],
    ["add", "tape.moss.0", "tape.moss", null, { id: "tape.moss.0", k: "row", p: { role: "collab.view.tape.span", t0: start + 21 * minute, state: "run", label: "Read the plan" } }]);
  expect(view.text(".cb-tape-el")).toBe("25m 00s elapsed");
  expect(view.$('[data-lane="moss"] .cb-tape-sl')?.textContent).toBe("Read the plan");
  expect(view.text(".cb-tape-time")).toBe("Time cursor · 25:00");
  view.key("ArrowLeft");
  view.frame(["set", "layer.tape.t", { now: start + 26 * minute }]);
  expect(view.text(".cb-tape-time")).toBe("Time cursor · 24:30");
  view.key("End");
  expect(view.text(".cb-tape-time")).toBe("Time cursor · 26:00");
  view.done();
});

// The axis's labels, as Tern 0.9.60 drew them for the same keys on the same recording.
const labels = (view: ReturnType<typeof mount>) => [...view.shadow().querySelectorAll(".cb-tape-tick")].map(tick => tick.textContent);

test("zoom, pan, focus and fit move the window as they did in Tern; the axis keeps round times", async () => {
  const view = mount();
  const user = userEvent.setup();
  expect(view.text(".cb-tape-zv")).toBe("All");
  expect(view.$(".cb-tape-zout")!.className).toContain("off");
  expect(view.$(".cb-tape-fit")).toBeNull();
  expect(labels(view)).toEqual(["00:00", "05:00", "10:00", "15:00", "20:00 now"]);
  view.key("w");
  expect(view.text(".cb-tape-zv")).toBe("15m 23s");
  expect(labels(view)).toEqual(["06:00", "09:00", "12:00", "15:00", "18:00", "20:00 now"]);
  // Caps Lock's W zooms as w does.
  view.key("W");
  expect(view.text(".cb-tape-zv")).toBe("11m 50s");
  expect(labels(view)).toEqual(["10:00", "12:00", "14:00", "16:00", "18:00", "20:00 now"]);
  // Minor ticks every 30 s between 8:10 and 20:00, as in Tern.
  expect(view.shadow().querySelectorAll(".cb-tape-mt")).toHaveLength(18);
  // A pans a fifth of the window back; the cursor stays on the live edge, now out of sight.
  view.key("a");
  view.key("a");
  expect(labels(view)).toEqual(["04:00", "06:00", "08:00", "10:00", "12:00", "14:00"]);
  expect(view.text(".cb-tape-mode")).toBe("Following live edge");
  expect(view.$(".cb-tape-edge")).toBeNull();
  view.key("d");
  expect(labels(view)).toEqual(["06:00", "08:00", "10:00", "12:00", "14:00", "16:00"]);
  // O fits, as the Fit button does.
  view.key("o");
  expect(view.text(".cb-tape-zv")).toBe("All");
  // F on the running Bash step: 8:00 … now.
  view.key("f");
  expect(view.text(".cb-tape-zv")).toBe("12m 00s");
  await user.click(view.$(".cb-tape-fit")!);
  expect(view.text(".cb-tape-zv")).toBe("All");
  await user.click(view.$(".cb-tape-zin")!);
  expect(view.text(".cb-tape-zv")).toBe("15m 23s");
  view.key("=");
  view.key("-");
  await user.click(view.$(".cb-tape-zout")!);
  expect(view.text(".cb-tape-zv")).toBe("All");
  expect(view.sent).toEqual([]);
  view.done();
});

test(", and . move the cursor from step to step of the selected lane; a cursor off the window brings it along", () => {
  const view = mount();
  const time = () => view.text(".cb-tape-time");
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
  expect(view.text(".cb-tape-zv")).toBe("7m 00s");
  view.key("Home");
  // 0:00 … 7:00; the cursor's own label stands in for 00:00.
  expect(labels(view)).toEqual(["02:00", "04:00", "06:00"]);
  view.key(".");
  view.key(".");
  // 6:30 … 13:30.
  expect(view.text(".cb-tape-ph")).toBe("10:00");
  expect(labels(view)).toEqual(["08:00", "12:00"]);
  view.done();
});

test("the Steps list shows the selected lane's steps and commands; a press puts the cursor at one, a double click focuses it", async () => {
  const view = mount();
  const user = userEvent.setup();
  const calls = () => [...view.shadow().querySelectorAll(".cb-tape-call")];
  expect(view.text(".cb-tape-log-head")).toBe("Steps · @cedar3 steps");
  expect(calls().map(row => [row.querySelector(".cb-tape-call-t")!.textContent, row.querySelector(".cb-tape-call-l")!.textContent, row.querySelector(".cb-tape-call-d")!.textContent]))
    .toEqual([["00:00", "Read src/export.rs", "3m 00s"], ["04:00", "Edit src/export.rs", "5m 00s"], ["10:00", "Bash cargo nextest run", "running"]]);
  expect(calls().map(row => row.classList.contains("at"))).toEqual([false, false, true]);
  // The running step's two commands, each placed along it; the one at the cursor marked.
  const cmds = [...view.shadow().querySelectorAll<HTMLElement>(".cb-tape-cmd")];
  expect(cmds.map(cmd => cmd.querySelector(".cb-tape-cmd-r")?.textContent)).toEqual(["×2", undefined]);
  expect(cmds.map(cmd => [cmd.querySelector<HTMLElement>(".cb-tape-cmd-b")!.style.left, cmd.querySelector<HTMLElement>(".cb-tape-cmd-b")!.style.width]))
    .toEqual([["0%", "30%"], ["40%", "60%"]]);
  expect(cmds.map(cmd => cmd.classList.contains("at"))).toEqual([false, true]);
  expect(view.shadow().querySelector(".cb-tape-calls")!.children[3]).toBe(cmds[0].parentElement);
  await user.click(cmds[0]);
  expect(view.text(".cb-tape-time")).toBe("Time cursor · 10:00");
  await user.click(calls()[1]);
  expect(view.text(".cb-tape-time")).toBe("Time cursor · 04:00");
  expect(view.text(".cb-tape-insp-title")).toBe("Edit src/export.rs");
  await user.dblClick(calls()[1]);
  expect(view.text(".cb-tape-zv")).toBe("6m 00s");
  // Another lane, another list.
  view.key("ArrowDown");
  expect(view.text(".cb-tape-log-head")).toBe("Steps · @finch2 steps");
  expect(view.sent).toEqual([]);
  view.done();
});

test("each span takes its tool's category: its block, its step, the overview and the moment's chip", () => {
  const view = mount();
  view.frame(["set", "tape.cedar.0", { tool: "read" }], ["set", "tape.cedar.1", { tool: "edit" }], ["set", "tape.cedar.2", { tool: "bash" }]);
  const cats = (selector: string) => [...view.shadow().querySelectorAll(selector)].map(el => el.getAttribute("data-cat"));
  expect(cats('[data-lane="cedar"] .cb-tape-span')).toEqual(["explore", "edit", "run"]);
  expect(cats('[data-lane="cedar/b1"] .cb-tape-span')).toEqual(["run"]);
  expect(cats('[data-lane="finch"] .cb-tape-span')).toEqual(["other", "other"]);
  expect(cats(".cb-tape-call")).toEqual(["explore", "edit", "run"]);
  expect(cats(".cb-tape-lg")).toEqual(["explore", "edit", "run", "agents", "other"]);
  expect(view.text(".cb-tape-cat")).toBe("Run · bash");
  view.key("Home");
  expect(view.text(".cb-tape-cat")).toBe("Explore · read");
  view.key("ArrowDown");
  view.key("End");
  expect(view.text(".cb-tape-cat")).toBe("Other");
  // The overview: where each category ran, over the whole Tape, and where a span failed.
  const bars = (cat: string) => [...view.shadow().querySelectorAll<HTMLElement>(`.cb-tape-ov-row[data-cat="${cat}"] > i`)].map(bar => [bar.style.left, bar.style.width]);
  expect(bars("explore")).toEqual([["0%", "15%"]]);
  expect(bars("run")).toEqual([["50%", "50%"]]);
  expect(bars("other")).toEqual([["5%", "55%"]]);
  expect([...view.shadow().querySelectorAll<HTMLElement>(".cb-tape-ov-err > i")].map(bar => [bar.style.left, bar.style.width])).toEqual([["35%", "25%"]]);
  view.done();
});

test("zoomed in, a span outside the window is not drawn and one partly in it is cut at the track's edge", () => {
  const view = mount();
  expect(view.$(".cb-tape-win")).toBeNull();
  for (let i = 0; i < 4; i++) view.key("w");
  // 13:00 … 20:00: of @cedar's steps only the running one shows, from before the window's start.
  const spans = [...view.shadow().querySelectorAll<HTMLElement>('[data-lane="cedar"] .cb-tape-span')];
  expect(spans.map(span => span.querySelector(".cb-tape-sl")!.textContent)).toEqual(["Bash cargo nextest run"]);
  expect(parseFloat(spans[0].style.left)).toBeCloseTo(-3 / 7 * 100, 0);
  expect(view.shadow().querySelectorAll('[data-lane="juniper"] .cb-tape-span')).toHaveLength(0);
  // The overview frames the window.
  expect(parseFloat(view.$(".cb-tape-win")!.style.left)).toBeCloseTo(65, 1);
  view.done();
});

test("a new frame keeps the window: held to the live edge it follows now, else it stays; a new start keeps it inside", () => {
  const view = mount();
  view.key("w");
  view.key("w");
  view.frame(["set", "layer.tape.t", { now: start + 25 * minute }]);
  expect(view.text(".cb-tape-zv")).toBe("11m 50s");
  expect(labels(view).at(-1)).toBe("25:00 now");
  view.key("a");
  const panned = labels(view);
  view.frame(["set", "layer.tape.t", { now: start + 26 * minute }]);
  expect(labels(view)).toEqual(panned);
  // A later start pushes the window inside the Tape; an earlier one leaves it where it was.
  view.frame(["set", "layer.tape.t", { start: start + 12 * minute }]);
  expect(labels(view)[0]).toBe("00:00");
  view.frame(["set", "layer.tape.t", { start: start - 10 * minute }]);
  expect(view.text(".cb-tape-zv")).toBe("11m 50s");
  // A Tape shorter than the window shows all of it.
  view.frame(["set", "layer.tape.t", { start: start + 20 * minute }]);
  expect(view.text(".cb-tape-zv")).toBe("All");
  view.done();
});

test("the keys go back to the composer once the Tape is gone", () => {
  const view = mount();
  view.key("x");
  expect(view.keys).toEqual([]);
  view.frame(["del", "layer.tape"]);
  expect(view.$(".cb-tape")).toBeNull();
  act(() => { fireEvent.keyDown(view.shadow().querySelector(".cb-region")!, { key: "Escape" }); });
  expect(view.keys).toHaveLength(1);
  view.done();
});

test("a Tape months long, or with no start, keeps the axis to at most six major ticks", () => {
  const view = mount();
  for (const from of [start - 90 * 24 * 60 * minute, 0]) {
    view.frame(["set", "layer.tape.t", { start: from }]);
    // The major ticks with a label, the live edge, and the minor ticks between them.
    expect(view.shadow().querySelectorAll(".cb-tape-tick").length).toBeLessThanOrEqual(7);
    expect(view.shadow().querySelectorAll(".cb-tape-mt").length).toBeLessThanOrEqual(30);
  }
  expect([axisStep(20 * minute), axisStep(5 * 24 * 60 * minute), axisStep(90 * 24 * 60 * minute)]).toEqual([5 * minute, 24 * 60 * minute, 20 * 24 * 60 * minute]);
  view.done();
});

test("times on the axis and lengths of time read as Tern writes them", () => {
  expect([clock(0), clock(4 * minute), clock(64 * minute + 5000)]).toEqual(["00:00", "04:00", "1:04:05"]);
  expect([duration(42_000), duration(4 * minute), duration(65 * minute)]).toEqual(["42s", "4m 00s", "1h 05m"]);
});
