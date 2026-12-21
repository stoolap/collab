// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, fireEvent } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { parseRecording } from "../link/recording";
import { workingMark } from "../pages/working-mark";
import { mountTsp } from "../tsp";
import type { Renderers } from "../tsp/common";
import { webReplayRoles } from "../tsp/role-names";
import { chart, short, withUnit } from "../tsp/kinds/chart";
import { formatElapsed } from "../tsp/kinds/motion";

const out = (verb: string, body: unknown) => ({ dir: "out" as const, verb, body });
const node = (id: string, k: string, p = {}) => ({ id, k, p });
// Each step runs in its own act, so the timer a render arms runs in the next step.
const tick = (ms: number) => { for (let left = ms; left > 0; left -= 50) act(() => { vi.advanceTimersByTime(Math.min(50, left)); }); };

function mount(roles?: Renderers) {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Record<string, unknown>[] = [];
  const tsp = mountTsp(host, { roles, send: message => { if (message.verb === "e") sent.push(message.body); } });
  const $ = (selector: string) => host.firstElementChild!.shadowRoot!.querySelector<HTMLElement>(selector)!;
  const $$ = (selector: string) => Array.from(host.firstElementChild!.shadowRoot!.querySelectorAll<HTMLElement>(selector));
  const node = (id: string) => $(`[data-id="${id}"]`);
  const play = (kind: string) => act(() => {
    for (const message of parseRecording(readFileSync(`fixtures/kinds/${kind}.jsonl`, "utf8"))) if (message.dir === "out") tsp.accept(webReplayRoles(message));
  });
  const draw = (nodes: unknown[]) => act(() => {
    tsp.accept(out("o", { id: "s" }));
    tsp.accept(out("f", { sf: "s", s: 1, ops: [["add", "main", "s", null, { id: "main", k: "col", p: {}, c: nodes }]] }));
  });
  const set = (id: string, props: object, s: number, sf = "s1") => act(() => { tsp.accept(out("f", { sf, s, ops: [["set", id, props]] })); });
  view = { done: () => { act(() => tsp.dispose()); host.remove(); } };
  return { sent, $, $$, node, play, draw, set };
}
let view: { done(): void } | undefined;
afterEach(() => { view?.done(); view = undefined; vi.restoreAllMocks(); vi.useRealTimers(); });

test("the handover folds the note but keeps the facts and review actions available", () => {
  const v = mount();
  const id = "main.done";
  v.draw([{ id, k: "card", p: { role: "collab.view.review.handover", head: "finished task 3", actor: { text: "cedar" },
    reviewState: "yours", collapsible: true, collapsed: true, preview: { lines: 3 }, end: `${id}.end` }, c: [
    node(`${id}.title`, "text", { text: "Keep the fallback label" }),
    node(`${id}.note`, "md", { text: "Keep the saved format." }),
    node(`${id}.facts`, "text", { text: "3 files +2 −1 · 2m · $0.42 · abc1234" }),
    { id: `${id}.end`, k: "row", p: {}, c: [node(`${id}.end.ok`, "button", { text: "Approve", variant: "primary", actions: { click: "click" } })] },
  ] }]);
  const card = v.node(id);
  const head = card.querySelector<HTMLElement>(".cb-step-head")!;
  const note = card.querySelector<HTMLElement>(".cb-review-note")!;
  expect(card.querySelector(".cb-handover-title")?.textContent).toBe("Keep the fallback label");
  expect(card.querySelector(".cb-review-state")?.textContent).toBe("Needs your review");
  expect(note.hasAttribute("data-folded")).toBe(true);
  expect(note.contains(v.node(`${id}.facts`))).toBe(false);
  fireEvent.click(v.node(`${id}.end.ok`));
  expect(v.sent.at(-1)).toMatchObject({ id: `${id}.end.ok`, ev: "action", act: "click" });
  expect(head.getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(head);
  expect(note.hasAttribute("data-folded")).toBe(false);
  expect(v.sent.at(-1)).toMatchObject({ id, ev: "toggle", collapsed: false });
  v.set(id, { reviewState: "review", reviewer: "finch" }, 2, "s");
  expect(card.querySelector(".cb-review-state")?.textContent).toBe("In review · finch");
});

test("the working mark centres the drawn logo dots in its viewBox", () => {
  const logo = new DOMParser().parseFromString(readFileSync(process.env.COLLAB_WEB_LOGO ?? "../src/tui/logo.svg", "utf8"), "image/svg+xml");
  const role = "collab.view.working.mark";
  const v = mount({ [role]: workingMark(logo.querySelector("svg")!) });
  v.draw([node("mark", "col", { role })]);
  const [x, y, width, height] = v.$('[data-id="mark"] svg').getAttribute("viewBox")!.split(" ").map(Number);
  const dots = v.$$('[data-id="mark"] circle');
  expect(dots).toHaveLength(21);
  for (const [axis, centre] of [["cx", x + width / 2], ["cy", y + height / 2]] as const) {
    const lo = Math.min(...dots.map(dot => Number(dot.getAttribute(axis)) - Number(dot.getAttribute("r"))));
    const hi = Math.max(...dots.map(dot => Number(dot.getAttribute(axis)) + Number(dot.getAttribute("r"))));
    expect(Math.abs((lo + hi) / 2 - centre)).toBeLessThan(0.5);
  }
});

test("a live tool shows each new age without replacing its interval and uses took when stopped", () => {
  vi.useFakeTimers();
  const install = vi.spyOn(globalThis, "setInterval");
  const remove = vi.spyOn(globalThis, "clearInterval");
  const v = mount();
  v.draw([node("tool", "tool", { status: "running", age: 1000 })]);
  const time = () => v.node("tool").querySelector(".cb-tool-time")?.textContent;
  expect(time()).toBe("1.0s");
  expect(install).toHaveBeenCalledTimes(1);
  install.mockClear();
  for (let i = 1; i <= 100; i++) v.set("tool", { age: 1000 + i * 10 }, i + 1, "s");
  expect(time()).toBe("2.0s");
  expect(install).not.toHaveBeenCalled();
  expect(remove).not.toHaveBeenCalled();
  tick(1000);
  expect(time()).toBe("3.0s");
  v.set("tool", { status: "done", took: 477 }, 102, "s");
  expect(time()).toBe("477ms");
  tick(1000);
  expect(time()).toBe("477ms");
  expect(remove).toHaveBeenCalledTimes(1);
});

test("five live work clocks share one ticker and the last unmount clears it", () => {
  vi.useFakeTimers();
  const install = vi.spyOn(globalThis, "setInterval");
  const remove = vi.spyOn(globalThis, "clearInterval");
  const v = mount();
  v.draw([...Array.from({ length: 4 }, (_, i) => node(`tool.${i}`, "tool", { status: "running", age: 1000 })),
    node("retry", "agent", { status: "failed", retry: { attempt: 1, max: 2, age: 1000, delay: 4000 } })]);
  const retry = () => v.node("retry").querySelector('[role="timer"]')?.textContent;
  expect(v.$$('[role="timer"]')).toHaveLength(5);
  expect(install).toHaveBeenCalledExactlyOnceWith(expect.any(Function), 1000);
  expect(retry()).toBe("3.0s");
  tick(1000);
  expect(retry()).toBe("2.0s");
  for (let i = 0; i < 4; i++) v.set(`tool.${i}`, { status: "done" }, i + 2, "s");
  expect(remove).not.toHaveBeenCalled();
  tick(3000);
  expect(retry()).toBe("0ms");
  view?.done();
  view = undefined;
  expect(remove).toHaveBeenCalledTimes(1);
});

test("elapsed reads as Tern's short and clock formats", () => {
  expect([4200, 12399, 59999, 185000, 3723000, -5].map(ms => formatElapsed(ms, "short"))).toEqual(["4.2s", "12.3s", "59.9s", "3m 05s", "1h 02m", "0.0s"]);
  expect([12000, 245000, 3723000].map(ms => formatElapsed(ms, "clock"))).toEqual(["0:12", "4:05", "1:02:03"]);
  expect([4200, 59999, 185000].map(ms => formatElapsed(ms, "seconds"))).toEqual(["4s", "59s", "3m 05s"]);
});

test("the working row's first minute changes once a second, other clocks keep tenths", () => {
  vi.useFakeTimers();
  const v = mount();
  v.draw([{ ...node("working", "row", { role: "collab.view.working" }), c: [node("time", "elapsed", { age: 1000 })] },
    node("other", "elapsed", { age: 1000 })]);
  const texts = () => [v.node("time").textContent, v.node("other").textContent];
  expect(texts()).toEqual(["1s", "1.0s"]);
  tick(900);
  expect(texts()).toEqual(["1s", "1.9s"]);
  tick(100);
  expect(texts()).toEqual(["2s", "2.0s"]);
  expect(v.$$(".cb-elapsed-roll")).toHaveLength(0);
});

test("only changed whole-second digits roll in the working row", () => {
  vi.useFakeTimers();
  const v = mount();
  v.draw([{ ...node("working", "row", { role: "collab.view.working" }), c: [
    node("time", "elapsed", { age: 839_000 }), node("first", "elapsed", { age: 1000 }),
    node("stopped", "elapsed", { stopped: 839_000 }),
  ] }, node("other", "elapsed", { age: 839_000 })]);
  const slots = v.$$(".cb-elapsed-roll");
  const rolls = () => v.$$(".cb-elapsed-roll[data-phase]").map(digit => [digit.dataset.from, digit.textContent, digit.dataset.phase]);
  expect(slots).toHaveLength(4);
  expect(rolls()).toEqual([]);
  tick(1000);
  expect(rolls()).toEqual([["3", "4", "1"], ["5", "0", "1"], ["9", "0", "1"]]);
  expect(v.node("time").textContent).toBe("14m 00s");
  expect(v.node("time").getAttribute("aria-label")).toBe("14m 00s");
  expect(v.node("other").textContent).toBe("14m 00s");
  expect(v.node("first").textContent).toBe("2s");
  tick(1000);
  expect(rolls()).toEqual([["3", "4", "1"], ["5", "0", "1"], ["0", "1", "0"]]);
  v.$$(".cb-elapsed-roll").forEach((digit, index) => expect(digit).toBe(slots[index]));
});

test("only the member card timer drops seconds at the minute boundary", () => {
  vi.useFakeTimers();
  const v = mount();
  const time = (id: string) => node(id, "elapsed", { role: "collab.view.tray.time", age: 59_900 });
  const card = (id: string, item: string) => ({ ...node(id, "col", { item }), c: [
    { ...node(`${id}.head`, "row", { role: "collab.view.tray.head" }), c: [time(`${id}.time`)] },
  ] });
  v.draw([card("member", "agent"), card("job", "job"),
    { ...node("peek", "row", { role: "collab.view.tray.peek.head" }), c: [time("peek.time")] }]);
  const times = () => ["member.time", "job.time", "peek.time"].map(id => v.node(id).textContent);
  expect(times()).toEqual(["59.9s", "59.9s", "59.9s"]);
  tick(100);
  expect(times()).toEqual(["1m", "1m 00s", "1m 00s"]);
  tick(59_000);
  expect(times()).toEqual(["1m", "1m 59s", "1m 59s"]);
  tick(1000);
  expect(times()).toEqual(["2m", "2m 00s", "2m 00s"]);
});

test("a new member card age resumes tenths after the local clock switches to minutes", () => {
  vi.useFakeTimers();
  const v = mount();
  v.draw([{ ...node("member", "col", { item: "agent" }), c: [
    { ...node("head", "row", { role: "collab.view.tray.head" }), c: [
      node("time", "elapsed", { role: "collab.view.tray.time", age: 59_900 }),
    ] },
  ] }]);
  tick(100);
  expect(v.node("time").textContent).toBe("1m");
  v.set("time", { age: 5000 }, 2, "s");
  expect(v.node("time").textContent).toBe("5.0s");
  tick(100);
  expect(v.node("time").textContent).toBe("5.1s");
});

test("elapsed ticks from the age it got, counts down to zero, and waits while the document is hidden", () => {
  vi.useFakeTimers();
  const v = mount();
  v.play("elapsed");
  const read = (id: string) => v.node(id).textContent;
  expect(["main.short.e", "main.minutes.e", "main.clock.e", "main.ticking.e", "main.countdown.e"].map(read))
    .toEqual(["4.2s", "3m 05s", "1:02:03", "1m 30s", "1:00"]);
  expect(v.node("main.short.e").getAttribute("role")).toBe("timer");
  tick(2000);
  expect([read("main.short.e"), read("main.ticking.e"), read("main.countdown.e")]).toEqual(["4.2s", "1m 32s", "0:58"]);
  // A new age starts the count again; a set of other props leaves it running.
  v.set("main.ticking.e", { age: 5000 }, 2);
  expect(read("main.ticking.e")).toBe("5.0s");
  tick(300);
  v.set("main.ticking.e", { title: "t" }, 3);
  expect(read("main.ticking.e")).toBe("5.3s");
  // Hidden: no timer runs; shown again, it reads the time at once.
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  act(() => { document.dispatchEvent(new Event("visibilitychange")); });
  expect(vi.getTimerCount()).toBe(0);
  act(() => { vi.advanceTimersByTime(1000); });
  expect(read("main.ticking.e")).toBe("5.3s");
  hidden.mockReturnValue(false);
  act(() => { document.dispatchEvent(new Event("visibilitychange")); });
  expect(read("main.ticking.e")).toBe("6.3s");
  tick(60000);
  expect(read("main.countdown.e")).toBe("0:00");
  expect(vi.getTimerCount()).toBe(1);
  hidden.mockRestore();
});

test("a new age long after the last tick counts from now, not from that tick", () => {
  vi.useFakeTimers();
  const v = mount();
  v.draw([node("e", "elapsed", { age: -1000 })]);
  tick(1100);
  expect(v.node("e").textContent).toBe("0.0s");
  // at zero the clock stops; ten seconds later a new countdown comes
  act(() => { vi.advanceTimersByTime(10000); });
  v.set("e", { age: -5000 }, 2, "s");
  expect(v.node("e").textContent).toBe("5.0s");
  tick(1000);
  expect(v.node("e").textContent).toBe("4.0s");
});

test("elapsed keeps its pending timeout across new age values at the same precision", () => {
  vi.useFakeTimers();
  const v = mount();
  v.draw([node("e", "elapsed", { age: 5000 })]);
  const install = vi.spyOn(globalThis, "setTimeout");
  const remove = vi.spyOn(globalThis, "clearTimeout");
  for (let i = 1; i <= 100; i++) v.set("e", { age: 5000 + i * 11 }, i + 1, "s");
  expect(v.node("e").textContent).toBe("6.1s");
  expect(install).not.toHaveBeenCalled();
  expect(remove).not.toHaveBeenCalled();
  tick(200);
  expect(v.node("e").textContent).toBe("6.3s");
});

test("an open wave stops moving once reduced motion is turned on", () => {
  vi.useFakeTimers();
  const changed = new Set<() => void>();
  const reduce = {
    matches: false,
    addEventListener: (_: string, f: () => void) => changed.add(f),
    removeEventListener: (_: string, f: () => void) => changed.delete(f),
  };
  const other = { matches: false, addEventListener() {}, removeEventListener() {} };
  vi.stubGlobal("matchMedia", vi.fn((query: string) => query.includes("reduced-motion") ? reduce : other));
  let paints = 0;
  const context = { setTransform() {}, clearRect() { paints++; }, beginPath() {}, roundRect() {}, fill() {}, fillStyle: "" };
  const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(context as never);
  try {
    const v = mount();
    v.draw([node("w", "meter", { style: "wave", value: 0.6 })]);
    tick(500);
    const moving = paints;
    expect(moving).toBeGreaterThan(5);
    reduce.matches = true;
    act(() => changed.forEach(f => f()));
    tick(100);
    // one still frame as it changed, then none
    expect(paints).toBe(moving + 1);
    tick(1000);
    expect(paints).toBe(moving + 1);
  } finally {
    canvas.mockRestore();
    vi.unstubAllGlobals();
  }
});

test("progress clamps and rounds its value and is indeterminate without one", () => {
  const v = mount();
  v.play("progress");
  const now = (id: string) => v.node(id).getAttribute("aria-valuenow");
  expect(["main.zero", "main.part", "main.full", "main.over", "main.error", "main.bare"].map(now)).toEqual(["10", "43", "100", "100", "60", "25"]);
  expect(v.node("main.indeterminate").className).toContain("indeterminate");
  expect(now("main.indeterminate")).toBeNull();
  expect(v.node("main.bare").querySelector(".lbl")!.className).toContain("cb-hidden");
  expect(v.node("main.part").getAttribute("role")).toBe("progressbar");
});

test("meter shapes, levels, parts, blocks and marks follow Tern", () => {
  const v = mount();
  v.play("meter");
  const m = (id: string) => v.node(id);
  expect([m("main.bars.sm.m"), m("main.bars.md.m"), m("main.bars.lg.m")].map(el => [el.dataset.size, el.dataset.level ?? "", el.getAttribute("aria-valuenow")]))
    .toEqual([["sm", "", "30"], ["md", "warn", "72"], ["lg", "bad", "95"]]);
  expect(m("main.bars.sm.m").querySelector(".cb-mt-total")!.textContent).toBe("of 200K");
  const parts = Array.from(m("main.bars.parts.m").querySelectorAll<HTMLElement>(".cb-mt-part"));
  expect(parts.map(part => [part.style.left, part.style.width, part.className])).toEqual([
    ["0%", "42%", "cb-mt-part first"], ["42%", "8%", "cb-mt-part"], ["50%", "10%", "cb-mt-part last hatch"]]);
  expect(m("main.bars.parts.m").title).toBe("used 42% · cache 8% · reserved 10%");
  expect(m("main.bars.parts.m").getAttribute("aria-valuenow")).toBe("60");
  expect(Array.from(m("main.bars.marks.m").querySelectorAll<HTMLElement>(".cb-mt-mark")).map(mark => [mark.style.left, mark.dataset.tone, mark.title]))
    .toEqual([["50%", "warning", "half"], ["80%", "error", "limit"]]);
  expect(m("main.shapes.blocks").querySelectorAll("i").length).toBe(20);
  expect(m("main.shapes.blocks").querySelectorAll("i.on").length).toBe(7);
  expect(m("main.shapes.steps").dataset.steps).toBe("8");
  expect(m("main.shapes.steps").querySelectorAll("i.on").length).toBe(4);
  expect(m("main.shapes.ring").querySelector(".arc")!.getAttribute("stroke-dasharray")).toBe("65 100");
  expect(m("main.shapes.wave").querySelector("canvas.cb-mt-wave")).not.toBeNull();
});

test("a meter mark with an act sends it, and a meter without a value is unknown", () => {
  const v = mount();
  v.draw([node("m", "meter", { value: 0.4, marks: [{ at: 0.9, act: "compact", icon: "info" }, { at: 2 }, { tone: "error" }] }), node("u", "meter"),
    node("b", "meter", { style: "blocks", parts: [{ value: 0.26 }, { value: 0.26, token: "track" }, { value: 0.9, hatch: true }] })]);
  const marks = v.$$('[data-id="m"] .cb-mt-mark');
  expect(marks.map(mark => [mark.style.left, mark.getAttribute("role")])).toEqual([["90%", "button"], ["100%", null]]);
  expect(v.$('[data-id="m"] .cb-mt-track').className).toContain("gapped");
  fireEvent.pointerDown(marks[0], { button: 0 });
  fireEvent.click(marks[0], { detail: 1 });
  expect(v.sent).toEqual([{ ev: "action", id: "m", act: "compact", sf: "s" }]);
  expect(v.node("u").className).toContain("unknown");
  expect(v.node("u").getAttribute("aria-valuenow")).toBeNull();
  // Cells by rounded running sum: 5 of 0.26, 5 gap cells (not lit), then 10 hatched (the last part is cut to 0.48).
  const cells = v.$$('[data-id="b"] i');
  expect(cells.map(cell => cell.className).join(",")).toBe([...Array(5).fill("on"), ...Array(5).fill(""), ...Array(10).fill("on hatch")].join(","));
});

test("spinner, shimmer, effort and stats draw Tern's DOM and names", () => {
  const v = mount();
  v.play("spinner");
  expect(v.node("main.braille").getAttribute("role")).toBe("img");
  expect(v.node("main.braille").getAttribute("aria-label")).toBe("braille (default)");
  expect(v.node("main.braille").querySelectorAll(".cb-spin.braille .strip > span").length).toBe(10);
  expect(v.node("main.dots").querySelectorAll(".cb-dots > i").length).toBe(3);
  expect(v.node("main.orbit").querySelector(".cb-orbit")).not.toBeNull();
  expect(v.node("main.mark").querySelector(".cb-spindle")).not.toBeNull();
  expect(v.node("main.starburst").querySelector(".lbl .cb-t-muted")!.textContent).toBe("thinking");
  expect([v.node("main.bare.s").getAttribute("role"), v.node("main.bare.s").getAttribute("aria-label")]).toEqual([null, "Loading"]);
  expect(v.node("main.bare.s").querySelector(".lbl")!.className).toContain("cb-hidden");
  view!.done();

  const s = mount();
  s.play("shimmer");
  expect(s.node("main.kitt").className).toContain("kitt");
  expect(s.node("main.live").getAttribute("aria-label")).toBe("Text appended later");
  expect(s.node("main.palette").style.getPropertyValue("--sh-hi")).toBe("var(--cb-ink-accent)");
  expect(s.node("main.spans").querySelector(".cb-fx-shimmer .cb-t-path")!.textContent).toBe("src/lib.rs");
  view!.done();

  const e = mount();
  e.play("effort");
  const levels = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
  expect(levels.map(level => e.node(`main.levels.${level}`).getAttribute("aria-valuenow"))).toEqual(["0", "1", "2", "3", "4", "5", "6"]);
  expect(e.node("main.levels.max").getAttribute("aria-valuetext")).toBe("max");
  expect(e.node("main.levels.persistent").getAttribute("role")).toBe("img");
  expect(e.node("main.levels.auto").className).toContain("unknown");
  expect(e.node("main.levels.low").getAttribute("aria-label")).toBe("Thinking effort");
  view!.done();

  const t = mount();
  t.play("stats");
  const tiles = Array.from(t.node("main.four").querySelectorAll<HTMLElement>(".cb-stat"));
  expect(tiles.map(tile => [tile.querySelector(".cb-stat-label")!.textContent, tile.querySelector(".cb-stat-value")!.textContent,
    tile.querySelector(".cb-stat-sub")?.textContent ?? null, tile.dataset.tone ?? null, tile.title || null])).toEqual([
    ["Requests", "12,480", "last 15 min", null, null], ["Error rate", "0.42%", "2 degraded", "error", null],
    ["p95", "182 ms", null, null, "95th percentile latency"], ["Spend today", "$4.10", null, "success", null]]);
  expect(t.node("main.four").getAttribute("role")).toBe("list");
  expect(t.node("main.none").children.length).toBe(0);
});

test("chart values print short, with their unit placed as Tern places it", () => {
  expect([1200, 12.34, 3.14159, 182, 1_500_000, 2e9, -4.5, 0].map(value => short(value))).toEqual(["1.2k", "12.3", "3.14", "182", "1.5M", "2B", "−4.5", "0"]);
  expect([withUnit(51.4, "$"), withUnit(64, "%"), withUnit(182, "ms"), withUnit(-2, "$")]).toEqual(["$51.4", "64%", "182 ms", "−$2"]);
});

test("chart draws heatmap levels, bars, lines with their last value, and a donut with its legend", () => {
  const v = mount();
  v.play("chart");
  const heat = v.node("main.heat");
  expect(heat.dataset.size).toBe("sm");
  expect(heat.getAttribute("aria-label")).toBe("Runs per day");
  expect(Array.from(heat.querySelectorAll<HTMLElement>('.wk[style*="--x: 0"] .c')).map(c => c.dataset.l).join("")).toBe("0130200");
  expect(heat.querySelector(".c")!.getAttribute("aria-label")).toBe("Mon: none");
  expect(Array.from(heat.querySelectorAll(".ml")).map(ml => ml.textContent)).toEqual(["Nov", "Dec"]);
  const bars = Array.from(v.node("main.bars").querySelectorAll<HTMLElement>(".b"));
  expect(bars.map(bar => bar.style.getPropertyValue("--v"))).toEqual(["0.3333333333333333", "0.7777777777777778", "0", "0.5555555555555556", "1"]);
  expect([bars[3].dataset.tone, bars[4].getAttribute("aria-label")]).toEqual(["warning", "nine runs"]);
  expect(v.node("main.bars").querySelector<HTMLElement>(".mk")!.style.getPropertyValue("--v")).toBe("0.6666666666666666");
  const line = v.node("main.line");
  expect(line.querySelector(".lv")!.textContent).toBe("182 ms");
  expect(line.querySelector<HTMLElement>(".lv")!.style.getPropertyValue("--v")).toBe("0.91");
  expect(line.querySelector(".st")!.getAttribute("d")!.match(/M/g)!.length).toBe(2);
  expect(Array.from(line.querySelectorAll(".x")).map(x => [x.textContent, x.className])).toEqual([
    ["Mon", "x s"], ["Tue", "x"], ["Wed", "x"], ["Thu", "x"], ["Fri", "x"], ["Sat", "x e"]]);
  expect(line.querySelector(".col")!.getAttribute("aria-label")).toBe("Mon · 120 ms");
  const lines = v.node("main.lines");
  expect(Array.from(lines.querySelectorAll(".lgi")).map(chip => chip.textContent)).toEqual(["p50", "p99"]);
  expect([lines.querySelectorAll(".end").length, lines.querySelector(".lv"), lines.querySelector(".fa")]).toEqual([2, null, null]);
  expect(v.node("main.area").querySelector(".lv")!.textContent).toBe("today");
  const donut = v.node("main.donut");
  expect(donut.querySelector(".tot")!.textContent).toBe("100%");
  expect(donut.querySelector(".cap")!.textContent).toBe("requests");
  expect(Array.from(donut.querySelectorAll(".lr")).map(row => [row.textContent, row.getAttribute("aria-label")])).toEqual([
    ["api55%", "api · 55% · 55%"], ["web30%", "web · 30% · 30%"], ["jobs15%", "jobs · 15% · 15%"]]);
  expect(donut.querySelector(".dv")!.getAttribute("class")).toBe("dv rd");
  expect([heat, line, donut, v.node("main.bars")].flatMap(plot => [...plot.querySelectorAll("[title], title")])).toEqual([]);
});

test("an unnamed chart shows its value without a filler series name", () => {
  const v = mount();
  v.draw([
    node("main.line", "chart", { kind: "line", unit: "$", series: [{ value: 3.2, title: "Task 7" }, { value: 2.8, label: "Tue", title: "Task 8" }] }),
    node("main.bars", "chart", { kind: "bars", unit: "ms", series: [{ value: 15, label: "Mon" }] }),
  ]);
  const line = v.node("main.line");
  expect(line.querySelector(".lv")!.textContent).toBe("$2.80");
  expect([...line.querySelectorAll(".x")].map(tick => tick.textContent)).toEqual(["Tue"]);
  for (const [id, mark, label, value] of [
    ["main.line", ".col:first-child", "Task 7", "$3.20"], ["main.line", ".col:last-child", "Tue", "$2.80"], ["main.bars", ".b", "Mon", "15 ms"],
  ]) {
    const chart = v.node(id);
    fireEvent.pointerOver(chart.querySelector(mark)!, { pointerType: "mouse" });
    expect(chart.querySelector(".cb-chart-tip-label")!.textContent).toBe(label);
    expect(chart.querySelector(".cb-chart-tip-row")!.textContent).toBe(value);
  }
});

test("a 30-column hover sweep changes the tooltip without rendering the SVG again", () => {
  const View = chart.chart.View;
  const series = Array.from({ length: 3 }, (_, i) => ({ label: `Series ${i}`, values: Array.from({ length: 30 }, (_, x) => x + i) }));
  const readSeries = vi.fn(() => series);
  const role = "test.chart-count";
  const v = mount({ [role]: { props: [], View: view => <View {...view} node={{ ...view.node, props: {
    ...view.node.props, get series() { return readSeries(); },
  } }} /> } });
  v.draw([node("sweep", "chart", { role, kind: "line", unit: "K" })]);
  const cols = v.$$(".cb-chart .col");
  const svg = v.$(".cb-chart svg");
  expect(cols).toHaveLength(30);
  expect(readSeries).toHaveBeenCalled();
  readSeries.mockClear();
  for (let i = 0; i < cols.length; i++) {
    fireEvent.pointerOver(cols[i], { pointerType: "mouse" });
    expect(v.$(".cb-chart-tip strong").textContent).toBe(`${i} K`);
  }
  expect(readSeries).not.toHaveBeenCalled();
  expect(v.$(".cb-chart svg")).toBe(svg);
  expect(v.$$(".cb-chart-tip")).toHaveLength(1);
  expect(v.$(".cb-chart-tip-label")).toBeNull();
});
