// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";
import { webNames, webSelector } from "../tsp/sheet";
import { isPaneReport } from "./tsp-fixture";

const kinds = "fixtures/kinds/";
const out = (verb: string, body: unknown) => ({ dir: "out" as const, verb, body });
const add = (id: string, parent: string, k: string, p = {}, c: unknown[] = []) => ["add", id, parent, null, { id, k, p, c }];
// jsdom has no layout: each point a gesture file names is the part of the node Tern's point lands on.
const points: Record<string, string> = {
  "overlay 500 700": '[data-id="layer.dialog"] > .cb-ov-dim',
  "overlay 30 120": '[data-id="layer.pop"] .cb-ov-card',
  "picker 20 500": ".cb-picker-dim",
};

function mount() {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Record<string, unknown>[] = [];
  const tsp = mountTsp(host, { send: message => { if (message.verb === "e" && !isPaneReport(message)) sent.push(message.body); } });
  const shadow = () => host.firstElementChild!.shadowRoot!;
  const $ = (selector: string) => shadow().querySelector<HTMLElement>(selector)!;
  const node = (id: string) => $(`[data-id="${id}"]`);
  const play = (kind: string) => act(() => {
    for (const message of parseRecording(readFileSync(`${kinds}${kind}.jsonl`, "utf8"))) if (message.dir === "out") tsp.accept(webReplayRoles(message));
  });
  const done = () => { act(() => tsp.dispose()); host.remove(); };
  return { tsp, sent, shadow, $, node, play, done };
}

test("a selector written for Tern names the Web's classes, and other names stay", () => {
  expect(webNames(".sf-row > .sf-text:first-child, .sf, .pk-dim, .foo.sf-tray, .sf.sf-tray")).toBe(
    ".cb-row > .cb-text:first-child, .cb, .cb-picker-dim, .foo.cb-tray, .cb.cb-tray");
  expect(webNames(".sfx, .my-sf-row, [data-role='collab.view.sf-x'], [title=\".sf-y\"], .cb-row")).toBe(
    ".sfx, .my-sf-row, [data-role='collab.view.sf-x'], [title=\".sf-y\"], .cb-row");
});

test("a declaration list written for Tern keeps its order and strings, with the Web's variables", () => {
  expect(webNames('--sf-pad: 2px; padding-left: var(--sf-pad); padding: 0; color: var(--a, var( --sf-c-accent)); content: "var(--sf-x)"; --my-sf-x: 1px;'))
    .toBe('--cb-pad: 2px; padding-left: var(--cb-pad); padding: 0; color: var(--a, var( --cb-c-accent)); content: "var(--sf-x)"; --my-sf-x: 1px;');
});

test("task search marks a result and restores the query, scroll and focus after Back", async () => {
  const view = mount();
  const user = userEvent.setup();
  const tasks = "layer.board.tasks";
  const input = `${tasks}.task-search`;
  const field = { id: input, k: "input", p: { role: "collab.view.tasks.search", placeholder: "Search tasks", variant: "field",
    text: "map", clear: true, actions: { clear: "clear" } } };
  const match = { id: 42, title: "Fold the map", parent: 40, state: "done",
    match: { field: "title", before: "Fold the ", marked: "map", after: "" } };
  const list = { selected: null, searchState: "ready", searchRows: [match] };
  const acts = { detail: "detail", back: "back", "search-focus": "search-focus" };
  let seq = 0;
  const frame = (...ops: unknown[]) => act(() => view.tsp.accept(out("f", { sf: "s", s: ++seq, ops })));
  act(() => view.tsp.accept(out("o", { id: "s" })));
  frame(add("layer", "s", "col", {}, [{ id: "layer.board", k: "overlay", p: { side: "right" }, c: [{ id: tasks, k: "col",
    p: { role: "collab.view.tasks", actions: acts, ...list }, c: [field] }] }]));
  const row = () => view.$('[data-task-row="42"]');
  const scroll = () => view.$(".cb-tasks-scroll");
  expect(row().querySelector("mark")?.textContent).toBe("map");
  expect(row().textContent).toContain("Part of #40");
  expect(view.node(input).textContent).toContain("map");
  await user.click(view.node(input).querySelector<HTMLButtonElement>('[data-act="clear"]')!);
  expect(view.sent.at(-1)).toMatchObject({ id: input, act: "clear" });
  scroll().scrollTop = 187;
  act(() => row().focus());
  await user.keyboard("{Enter}");
  expect(view.sent.at(-1)).toMatchObject({ id: tasks, act: "detail", value: 42 });
  frame(["del", input], ["set", tasks, { selected: 42, searchState: null, searchRows: null, detail: { row: match } }]);
  expect(scroll().scrollTop).toBe(0);
  await user.click(view.$('[aria-label="Back to Tasks"]'));
  expect(view.sent.at(-1)).toMatchObject({ id: tasks, act: "back" });
  frame(["set", tasks, { ...list, detail: null }], add(input, tasks, field.k, field.p));
  expect(scroll().scrollTop).toBe(187);
  expect(view.shadow().activeElement).toBe(row());
  expect(view.node(input).textContent).toContain("map");
  await user.keyboard("{ArrowUp}");
  expect(view.sent.at(-1)).toMatchObject({ id: tasks, act: "search-focus" });
  frame(["set", tasks, { searchState: "ready", searchRows: [] }]);
  expect(scroll().textContent).toContain("No tasks match");
  frame(["set", tasks, { searchState: "failed" }]);
  expect(scroll().textContent).toContain("Could not search tasks");
  frame(["set", tasks, { searchState: "stopped" }]);
  expect(scroll().textContent).toContain("Search stopped");
  view.done();
});

test.each(["overlay", "picker", "side"])("%s sends the events Tern recorded for the same gestures", async kind => {
  const view = mount();
  view.play(kind);
  const user = userEvent.setup();
  for (const line of readFileSync(`${kinds}events/${kind}.gestures`, "utf8").trim().split("\n")) {
    const [gesture, ...rest] = line.split(" ");
    const target = rest.join(" ");
    // Key commands and their bytes are checked in Chromium (framework-browser.mjs).
    if (gesture !== "click" && gesture !== "dblclick") continue;
    const el = /^\d/.test(target) ? view.$(points[`${kind} ${target}`]) : /^[.[]/.test(target) ? view.$(webSelector(target)) : view.node(target);
    await user[gesture === "dblclick" ? "dblClick" : "click"](el);
  }
  const tern = readFileSync(`${kinds}events/${kind}.events`, "utf8").trim().split("\n").map(line => JSON.parse(line));
  expect(view.sent).toEqual(tern.filter(event => !("k" in event)));
  view.done();
});

test("an overlay draws Tern's DOM and a modal one covers main and the dock until it goes", () => {
  const view = mount();
  view.play("overlay");
  const pop = view.node("layer.pop"), dialog = view.node("layer.dialog");
  expect(pop.className).toBe("cb cb-overlay sz-sm at-node");
  expect(dialog.className).toBe("cb cb-overlay sz-md at-center modal");
  const card = dialog.querySelector(".cb-ov-card")!;
  expect(card.className).toBe("cb-ov-card foot");
  expect(card.getAttribute("aria-modal")).toBe("true");
  expect(card.getAttribute("aria-label")).toBe("Delete the branch?");
  expect([...card.children].map(el => el.className)).toEqual(["cb-window-head cb-ov-head", "cb-ov-body", "cb-ov-foot"]);
  expect([...card.querySelector(".cb-ov-head")!.children].map(el => el.className)).toEqual(["cb-ov-ic", "cb-ov-title", "cb-ov-meta", "cb-ov-end"]);
  expect(card.querySelector(".cb-ov-end > [data-id]")!.getAttribute("data-id")).toBe("layer.dialog.close");
  expect(card.querySelector(".cb-ov-body")!.children.length).toBe(1);
  expect(card.querySelector(".cb-ov-foot > [data-id]")!.getAttribute("data-id")).toBe("layer.dialog.foot");
  expect(pop.querySelector(".cb-ov-dim")).toBeNull();
  expect(pop.querySelector(".cb-ov-card")!.getAttribute("aria-label")).toBe("Anchored popup");
  const covered = () => [...view.shadow().querySelectorAll(".cb-region.cb-covered")].map(el => el.classList[1]);
  expect(covered()).toEqual(["cb-main", "cb-dock"]);
  act(() => view.tsp.accept(out("f", { sf: "s1", s: 2, ops: [["del", "layer.dialog"]] })));
  expect(covered()).toEqual([]);
  view.done();
});

test("an overlay docks to a side, takes its size and anchor, and has no title row without a head", () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("layer", "s", "col", {}, [
      { id: "a", k: "overlay", p: { side: "right", size: "full", head: "Sheet" } },
      { id: "b", k: "overlay", p: { side: "bottom", size: 0.55, variant: "inset" } },
      { id: "c", k: "overlay", p: { anchor: "top", size: "huge", head: "  " } },
      { id: "d", k: "overlay", p: { anchor: "bottom", size: "lg" } },
      { id: "e", k: "overlay", p: { anchor: { caret: "missing" } } },
      { id: "f", k: "overlay", p: { anchor: "left", size: 0.5 } },
      { id: "g", k: "overlay", p: { side: "up", size: "full" } },
      { id: "h", k: "overlay", p: { head: "", meta: "3 rows", end: "h.end" }, c: [{ id: "h.end", k: "text", p: { text: "esc" } }] },
    ])] }));
  });
  const cls = (id: string) => view.node(id).className.replace("cb cb-overlay ", "");
  expect(["a", "b", "c", "d", "e", "f", "g"].map(cls)).toEqual([
    "sz-md at-side side-right", "at-side side-bottom inset", "sz-md at-top", "sz-lg at-bottom", "sz-sm at-caret", "sz-md at-center", "sz-full at-center",
  ]);
  expect((view.$('[data-id="b"] .cb-ov-card')).style.getPropertyValue("--ov-size")).toBe("55%");
  expect(view.$('[data-id="c"] .cb-ov-card').className).toBe("cb-ov-card nohead");
  expect(view.$('[data-id="c"] .cb-ov-head')).toBeNull();
  // As in Tern (a branch's row count and esc), an empty title keeps the head when it has a meta or an end.
  expect(view.$('[data-id="h"] .cb-ov-card').className).toBe("cb-ov-card");
  expect([view.$('[data-id="h"] .cb-ov-meta').textContent, view.$('[data-id="h"] .cb-ov-end').textContent]).toEqual(["3 rows", "esc"]);
  // A caret anchor without a drawn field hides the card.
  expect(view.$('[data-id="e"] .cb-ov-card').classList.contains("lost")).toBe(true);
  // Only a modal or full overlay covers the view.
  expect(view.shadow().querySelectorAll(".cb-covered").length).toBe(2);
  view.done();
});

test("Usage seats limits above its locally selected panel and sends the existing member action", async () => {
  const view = mount();
  const id = "layer.spend";
  const chart = (key: string) => ({ id: `${id}.${key}`, k: "chart", p: { kind: "bars", series: [{ value: 3 }] } });
  const member = (key: number, name: string, input?: number) => ({ id: `${id}.members.${key}`, k: "item", p: {
    label: name, value: "Usage not recorded", usageMember: { context: "context unknown", route: "Claude plan", tokens: input && [input, 200, 10],
      expandable: true, mark: { variant: "pixel", seed: name }, apiEstimate: key === 0, expanded: false },
  } });
  const cedar = member(0, "@cedar", 900);
  const draw = (s: number, ops: unknown[]) => act(() => { view.tsp.accept(out("f", { sf: "s", s, ops })); });
  const usage = { id, k: "overlay", p: { head: "Usage", modal: true, usageLayout: true, actions: { outside: "close" } }, c: [
    { id: `${id}.limits-Claude`, k: "col", c: [
      { id: `${id}.limits-Claude.heading`, k: "text", p: { text: "Claude" } },
      { id: `${id}.limits-Claude.plan`, k: "text", p: { text: "Claude plan" } },
      { id: `${id}.limits-Claude.week`, k: "col", p: { usageLimit: { provider: "Claude", window: "weekly", reset: "resets at 11:30" } }, c: [
        { id: `${id}.limits-Claude.week.caption`, k: "text", p: { text: "weekly limit · 91%" } },
        { id: `${id}.limits-Claude.week.meter`, k: "meter", p: { value: 0.91, thresholds: { warn: 0.75, bad: 0.9 } } },
      ] },
    ] },
    chart("days"), chart("merges"), chart("contexts"),
    { ...chart("activity-calendar"), p: { kind: "heatmap", cells: [[1]] } },
    { id: `${id}.members`, k: "list", c: [cedar, member(1, "@finch", 5000), member(2, "@moss")] },
  ] };
  act(() => { view.tsp.accept(out("o", { id: "s" })); });
  draw(1, [add("layer", "s", "col", {}, [usage])]);
  const user = userEvent.setup();
  const selected = () => view.$('[role="tab"][aria-selected="true"]');
  const panel = () => view.$('[role="tabpanel"]:not([hidden])');
  const members = () => [...panel().querySelectorAll(".cb-usage-member-button")].map(el => el.textContent);
  expect(selected().textContent).toBe("Overview");
  expect(view.shadow().activeElement).toBe(selected());
  expect(view.$(".cb-usage-limits [role=meter]").dataset.level).toBe("bad");
  expect(view.$(".cb-usage-limits").textContent).toContain("resets at 11:30");
  expect(panel().textContent).toContain("Claude plan");
  expect(members()).toEqual(["@finch", "@cedar"]);
  expect(view.shadow().querySelectorAll(".cb-chart")).toHaveLength(2);
  const all = view.$(".cb-usage-top button");
  expect(all.textContent).toMatch(/^All 3 members/);
  await user.click(all);
  expect(selected().textContent).toBe("Members");
  expect(members()).toEqual(["@cedar", "@finch", "@moss"]);
  expect(panel().textContent).toContain("OpenAI API estimate");
  expect(view.shadow().querySelectorAll(".cb-chart")).toHaveLength(1);
  expect(view.node(`${id}.contexts`)).not.toBeNull();
  expect(view.sent).toEqual([]);

  await user.click(view.$(".cb-usage-member-button"));
  expect(view.sent).toEqual([{ ev: "select", sf: "s", id: `${id}.members`, item: `${id}.members.0` }]);
  draw(2, [["set", cedar.id, { usageMember: { ...cedar.p.usageMember, expanded: true } }],
    add(`${id}.members.counts`, `${id}.members`, "item", { label: "900 in, 200 cached, 10 out in 1 request", disabled: true })]);
  expect(panel().querySelector("[aria-expanded=true]")?.textContent).toBe("@cedar");
  expect(panel().textContent).toContain("900 in, 200 cached, 10 out in 1 request");

  selected().focus();
  await user.keyboard("{ArrowRight}");
  expect(selected().textContent).toBe("Activity");
  expect(view.shadow().activeElement).toBe(selected());
  expect(view.node(`${id}.contexts`)).toBeNull();
  expect(view.node(`${id}.activity-calendar`)).not.toBeNull();
  await user.keyboard("{Tab}");
  expect(view.shadow().activeElement).toBe(panel());
  await user.keyboard("{Escape}");
  expect(view.sent.at(-1)).toEqual({ ev: "action", sf: "s", id, act: "close" });
  draw(3, [["del", id]]);
  draw(4, [["add", id, "layer", null, usage]]);
  expect(selected().textContent).toBe("Overview");
  draw(5, [cedar, member(1, "@finch")].map(row => ["set", row.id, { usageMember: { ...row.p.usageMember, tokens: null } }]));
  expect(panel().textContent).toContain("No recorded tokens yet");
  expect(panel().querySelector("table")).toBeNull();
  view.done();
});

test("Performance requests only the selected period and keeps one member detail open", async () => {
  const view = mount(), id = "layer.spend", data = `${id}.performance`;
  const draw = (s: number, ops: unknown[]) => act(() => { view.tsp.accept(out("f", { sf: "s", s, ops })); });
  const usage = { head: "Usage", usageLayout: true, modal: true };
  act(() => { view.tsp.accept(out("o", { id: "s" })); });
  draw(1, [add("layer", "s", "col", {}, [
    { id, k: "overlay", p: usage, c: [{ id: data, k: "col" }] },
    { id: "layer.member-bar", k: "col", p: { memberOfDay: { today: { name: "cedar", merged: 5, firstPass: 3 }, yesterday: null } } },
  ])]);
  const user = userEvent.setup();
  const tab = (name: string) => view.$(`[data-usage-tab="${name}"]`);
  const request = () => view.sent.at(-1)!;
  const card = () => view.$(".cb-perf");
  const rows = () => [...view.shadow().querySelectorAll(".cb-perf-member th strong")].map(el => el.textContent);
  expect(view.sent).toEqual([]);
  await user.click(tab("Members"));
  await user.keyboard("{ArrowRight}");
  expect(view.shadow().activeElement).toBe(tab("Performance"));
  const week = request().value as Record<string, unknown>;
  expect(request()).toMatchObject({ ev: "action", id, act: "usage-performance", value: { period: 7, days: expect.any(Array) } });
  expect(week.days).toHaveLength(7);
  await user.click(view.$('.cb-perf-period button:first-child'));
  const today = request().value as Record<string, unknown>;
  expect(today).toMatchObject({ period: 1, days: [today.from] });
  const members = [
    { name: "pine", left: true, work: { merged: 2, firstPass: 1 }, usage: { retained: true } },
    { name: "cedar", role: "writer", work: { merged: 3, firstPass: 3 }, usage: { input: 1000, output: 100, reportedUsd: 3 } },
    { name: "oak", role: "reviewer", work: { merged: 0, firstPass: 0, reviews: 5, reviewsBack: 0 }, usage: null },
  ];
  const reply = (s: number, range: Record<string, unknown>) => draw(s, [["set", data, {
    performance: { ...range, state: "ready", team: { merged: 5, firstPass: 4 }, members },
  }]]);
  reply(2, week);
  expect(card().textContent).toContain("Loading performance");
  reply(3, today);
  expect(rows()).toEqual(["cedar", "pine", "oak"]);
  const describedHeaders = [...card().querySelectorAll("thead button[aria-describedby]")];
  expect(describedHeaders.map(header => view.shadow().getElementById(header.getAttribute("aria-describedby")!)))
    .toEqual([
      expect.objectContaining({ hidden: true, textContent: "Period input and output tokens divided by finished tasks." }),
      expect.objectContaining({ hidden: true, textContent: "Period reported USD divided by finished tasks." }),
    ]);
  expect(view.$(".cb-perf-winner").textContent).toContain("cedar");
  const star = view.$('.cb-perf-member [aria-label="Member of the day"]');
  expect(star.parentElement?.textContent).toContain("cedar");
  expect(star.querySelector("svg path")).not.toBeNull();
  const reviewer = view.$(".cb-perf-member:last-child");
  expect(reviewer.querySelector("td")?.textContent).toBe("Merged—");
  expect(reviewer.lastElementChild?.textContent).toContain("5 · 0% back");
  await user.click(reviewer.querySelector("button")!);
  const work = view.$(".cb-perf-details dl");
  expect(work.querySelector("dd")?.textContent).toBe("—");
  expect(work.textContent).toContain("First pass—Approved at first review");
  await user.click(view.$('.cb-perf thead th:nth-child(2) button'));
  expect(rows()).toEqual(["pine", "cedar", "oak"]);
  const expand = (row: number) => view.$(`.cb-perf-member:nth-of-type(${row}) button`);
  expand(1).focus();
  await user.keyboard("{Enter}");
  expect(view.$('.cb-perf-details').textContent).toContain("removed by retention");
  expect(expand(1).getAttribute("aria-expanded")).toBe("true");
  await user.click(expand(3));
  expect(view.shadow().querySelectorAll(".cb-perf-details")).toHaveLength(1);
  expect(view.$('.cb-perf-details').textContent).toContain("$3.00");
  expect(card().textContent).toContain("Finished tasks · reporting members");
  // Dollars from before its address changed show, and no mean is made of them.
  const partly = members.map(row => row.name === "cedar" ? { ...row, work: { ...row.work, finished: 3 }, usage: { ...row.usage, priceUnknown: true } } : row);
  draw(3.5, [["set", data, { performance: { ...today, state: "ready", team: { merged: 5, firstPass: 4 }, members: partly } }]]);
  expect(card().textContent).toContain("Finished tasks · leaves out @cedar: price not known");
  expect(view.$('.cb-perf-details').textContent).toContain("$3.00Turns at another API address: price not known");
  reply(3.6, today);
  const focused = view.shadow().activeElement;
  draw(4, [["set", data, { performance: { ...today, state: "loading", dataFrom: today.from, dataUntil: today.until, members } }]]);
  expect(card().getAttribute("aria-busy")).toBe("true");
  expect(view.shadow().activeElement).toBe(focused);
  expect(view.$('.cb-perf-details').textContent).toContain("$3.00");
  draw(5, [["set", data, { performance: { ...today, state: "stopped" } }]]);
  expect(card().textContent).toContain("Performance load stopped");
  await user.click(view.$(".cb-perf [role=status] + button"));
  expect(request()).toMatchObject({ act: "usage-performance", value: today });
  await user.click(tab("Overview"));
  expect(request()).toMatchObject({ act: "usage-performance", value: null });
  expect(card()).toBeNull();
  draw(6, [["del", id]]);
  draw(7, [add(id, "layer", "overlay", { ...usage, initialTab: "Performance" }, [{ id: data, k: "col" }])]);
  expect(tab("Performance").getAttribute("aria-selected")).toBe("true");
  expect(request()).toMatchObject({ act: "usage-performance", value: { period: 7 } });
  const reopened = request().value as Record<string, unknown>;
  draw(8, [["set", data, { performance: { ...reopened, state: "ready", team: { merged: 3 } } }]]);
  expect(card().textContent).toContain("0.4 a day");
  draw(9, [["set", data, { performance: { ...reopened, state: "ready", team: { merged: 0 } } }]]);
  expect(card().textContent).toContain("0 a day");
  const band = (s: number, memberOfDay: unknown) => {
    draw(s, [["set", "layer.member-bar", { memberOfDay }]]);
    return view.$(".cb-perf-winner");
  };
  const cedar = { name: "cedar", merged: 5, firstPass: 3 };
  const open = band(10, { today: null, yesterday: cedar });
  expect([...open.children].map(el => el.textContent)).toEqual(["No member of the day yet", "Yesterday: cedar"]);
  expect(open.hasAttribute("data-empty")).toBe(true);
  expect(open.querySelector("svg")).toBeNull();
  const won = band(11, { today: cedar, yesterday: cedar });
  expect(won.hasAttribute("data-empty")).toBe(false);
  expect(won.textContent).not.toContain("No member of the day yet");
  expect(band(12, { today: null, yesterday: null })).toBeNull();
  view.done();
});

test("a headStart child draws in the head before the title and nowhere else; a list has no start", () => {
  const view = mount();
  const back = (id: string) => ({ id, k: "button", p: { text: "", title: "Back", aria: "Back", icon: "chevron-left", variant: "quiet", size: "sm", key: "back" } });
  const x = (id: string) => ({ id, k: "button", p: { text: "", icon: "x", variant: "quiet", size: "sm", key: "x" } });
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("layer", "s", "col", {}, [
      { id: "a", k: "overlay", p: { side: "right", head: "@bob", headStart: "head-start", end: "a.x" }, c: [
        { id: "a.head-start", k: "row", p: { key: "head-start", gap: "sm" }, c: [back("a.head-start.back"),
          { id: "a.head-start.portrait", k: "el", p: { key: "portrait", tag: "span", attrs: { "aria-hidden": "true" } }, c: [
            { id: "a.head-start.portrait.avatar", k: "avatar", p: { text: "bob", seed: "bob", size: "sm", key: "avatar" } }] }] },
        { id: "a.thread", k: "text", p: { text: "thread", key: "thread" } }, x("a.x")] },
      // A failure detail: Back alone, and no title.
      { id: "b", k: "overlay", p: { side: "right", head: "", headStart: "head-start" }, c: [
        { id: "b.head-start", k: "row", p: { key: "head-start" }, c: [back("b.head-start.back")] }] },
      // The list, and a prop that names no direct child.
      { id: "c", k: "overlay", p: { side: "right", head: "My messages", role: "collab.inbox", headStart: "missing" }, c: [
        { id: "c.list", k: "text", p: { text: "list", key: "list" } }] },
    ])] }));
  });
  const head = view.$('[data-id="a"] .cb-ov-head');
  expect([...head.children].map(n => n.className.split(" ")[0])).toEqual(["cb-ov-start", "cb-ov-ic", "cb-ov-title", "cb-ov-meta", "cb-ov-end"]);
  expect([...head.querySelectorAll("button")].map(b => [b.getAttribute("aria-label"), b.tabIndex])).toEqual([["Back", 0], [null, 0]]);
  expect(head.querySelector(".cb-ov-start .cb-avatar")).not.toBeNull();
  expect(view.$('[data-id="a"] .cb-ov-body').textContent).toBe("thread");
  expect(view.$('[data-id="a"] .cb-ov-body [data-id="a.head-start"]')).toBeNull();
  expect(view.$('[data-id="b"] .cb-ov-card').className).toBe("cb-ov-card");
  expect(view.$('[data-id="b"] .cb-ov-start .cb-avatar')).toBeNull();
  expect(view.$('[data-id="b"] .cb-ov-start button')).not.toBeNull();
  expect(view.$('[data-id="c"] .cb-ov-start')).toBeNull();
  expect(view.$('[data-id="c"] .cb-ov-body').textContent).toBe("list");
  view.done();
});

test("an outside press on a centered sheet without a modal takes the pointer, and a press in the card sends nothing", async () => {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("layer", "s", "col", {}, [
      { id: "inbox", k: "overlay", p: { head: "Inbox", actions: { outside: "close" } }, c: [{ id: "inbox.0", k: "text", p: { text: "hi" } }] },
    ])] }));
  });
  const user = userEvent.setup();
  expect(view.node("inbox").style.pointerEvents).toBe("auto");
  await user.click(view.node("inbox.0"));
  await user.click(view.node("inbox"));
  expect(view.sent).toEqual([{ ev: "action", id: "inbox", act: "close", sf: "s" }]);
  view.done();
});

test("a press in an open dialog of the view, as an image preview over a side sheet, does not close the sheet", async () => {
  const view = mount();
  view.play("side");
  const dialog = view.$(".cb-surface").appendChild(document.createElement("dialog"));
  const zoom = dialog.appendChild(document.createElement("button"));
  dialog.open = true;
  const user = userEvent.setup();
  await user.click(zoom);
  expect(view.sent).toEqual([]);
  dialog.remove();
  await user.click(view.node("main.0"));
  expect(view.sent).toEqual([expect.objectContaining({ ev: "action", act: "close" })]);
  view.done();
});

test("a picker draws Tern's rows, groups, facts and marks", () => {
  const view = mount();
  view.play("picker");
  const picker = view.node("layer.models");
  expect(picker.className).toBe("cb cb-picker sz-lg lay-rows pv-side has-cur");
  expect(view.$(".cb-picker-title").textContent).toBe("Modelfor the next turn");
  expect(picker.hasAttribute("title")).toBe(false);
  expect(view.$(".cb-picker-sheet").getAttribute("aria-label")).toBe("Model");
  expect(view.$(".cb-picker-search").textContent).toBe("Search models…");
  expect(view.$(".cb-picker-count").textContent).toBe("4 models");
  expect([...picker.querySelectorAll(".cb-picker-scope")].map(el => `${el.className}:${el.textContent}`)).toEqual([
    "cb-picker-scope nav-row cb-act on:All4", "cb-picker-scope nav-row cb-act:Fast2", "cb-picker-scope nav-row cb-act:Deep2",
  ]);
  expect(picker.querySelector(".cb-picker-sgh")!.textContent).toBe("Speed");
  const rows = [...picker.querySelectorAll(".cb-picker-rows > .cb-picker-row")];
  expect(rows.map(el => el.className)).toEqual(["cb-picker-row grp", "cb-picker-row cb-act cur", "cb-picker-row cb-act sel", "cb-picker-row grp", "cb-picker-row cb-act", "cb-picker-row off"]);
  // Column heads ride on the first group header only.
  expect(rows[0].querySelector(".cb-picker-facts")!.textContent).toBe("ContextPriceLoad");
  expect(rows[3].querySelector(".cb-picker-facts")).toBeNull();
  expect(rows[1].querySelector(".cb-picker-mark")!.textContent).toBe("Ve");
  expect([...rows[1].querySelectorAll(".cb-picker-fact")].map(el => el.textContent)).toEqual(["200k", "$15", ""]);
  expect((rows[1].querySelector(".cb-picker-meter > i") as HTMLElement).style.width).toBe("70%");
  expect([...rows[4].querySelectorAll(".cb-picker-badge")].map(el => el.textContent)).toEqual(["new", "beta", "long", "+1"]);
  expect(rows[4].querySelector(".cb-picker-badge.more")!.getAttribute("data-tip")).toBe("fourth");
  expect(rows[4].querySelector(".cb-picker-lead > .cb-picker-dot")!.getAttribute("data-tone")).toBe("success");
  // A provider's mark is its logo, not the initials.
  expect([rows[4].querySelector(".cb-picker-mark.logo svg.brand"), rows[4].querySelector(".cb-picker-mark")!.textContent]).toEqual([expect.anything(), ""]);
  const description = (row: Element) => view.shadow().getElementById(row.getAttribute("aria-describedby")!);
  expect(description(rows[5])).toMatchObject({ hidden: true, textContent: "Not on your plan" });
  expect(description(rows[4])).toMatchObject({ hidden: true, textContent: "fourth" });
  expect(picker.querySelectorAll("span[hidden][id]")).toHaveLength(3);
  expect(rows[5].getAttribute("data-tip")).toBe("Not on your plan");
  expect(rows[5].querySelector(".cb-picker-lead")!.className).toBe("cb-picker-lead none");
  expect(view.$(".cb-picker-pv-empty").textContent).toBe("Nothing to preview");
  // The head esc gives way to a bar action bound to Escape.
  expect([view.$(".cb-picker-esc").textContent, view.$(".cb-picker-esc").dataset.tip, !!view.$(".cb-picker-esc svg.ico")]).toEqual(["", "Close  Esc", true]);
  expect([...picker.querySelectorAll(".cb-picker-bar > *")].map(el => el.className)).toEqual(["cb-picker-bar-fill", "cb-picker-btn cb-act primary"]);
  expect(view.$(".cb-picker-btn.primary").dataset.tip).toBe("Use  enter");
  expect(view.shadow().querySelector(".cb-region.cb-main")!.classList.contains("cb-covered")).toBe(true);
  view.done();
});

test("visible titles are not tooltips, but controls and symbols keep their tips", () => {
  const view = mount();
  const examples = [
    add("empty", "s", "empty", { title: "Nothing saved" }),
    add("tool", "s", "tool", { title: "Read", status: "done", collapsible: true }),
    add("button", "s", "button", { title: "Save a copy", text: "Save" }),
    add("meter", "s", "meter", { title: "Context used", value: .5 }),
    add("avatar", "s", "avatar", { title: "Member details", text: "Ada" }),
    add("image", "s", "image", { title: "Report image", alt: "Report", src: "report.png" }),
  ];
  act(() => {
    view.tsp.accept(out("o", { id: "s", mode: "inline" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: examples }));
  });
  for (const [id, label] of [["empty", "Nothing saved"], ["tool", "Read"]]) {
    expect(view.node(id).hasAttribute("title")).toBe(false);
    expect(view.node(id).textContent).toContain(label);
  }
  expect(view.node("button").getAttribute("data-tip")).toBe("Save a copy");
  expect(view.node("button").getAttribute("title")).toBe("");
  expect(view.node("meter").getAttribute("data-tip")).toBe("Context used");
  for (const [id, title] of [["avatar", "Member details"], ["image", "Report image"]]) {
    expect(view.node(id).getAttribute("title")).toBe(title);
  }
  view.done();
});

function picker(p: object) {
  const view = mount();
  act(() => {
    view.tsp.accept(out("o", { id: "s" }));
    view.tsp.accept(out("f", { sf: "s", s: 1, ops: [add("layer", "s", "col", {}, [{ id: "pk", k: "picker", p }])] }));
  });
  return view;
}

test("a picker window mounts only the rows in sight and asks for a span once until an answer", () => {
  const items = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => ({ id: `r${from + i}`, label: `row ${from + i}` }));
  const view = picker({ items: [], window: { at: 0, size: 1048576 } });
  const scroller = view.$(".cb-picker-scroll");
  Object.defineProperty(scroller, "clientHeight", { value: 360 });
  const scrollTo = (top: number) => act(() => { scroller.scrollTop = top; scroller.dispatchEvent(new Event("scroll")); });
  let s = 1;
  const set = (p: object) => act(() => view.tsp.accept(out("f", { sf: "s", s: ++s, ops: [["set", "pk", p]] })));
  const ranges = () => view.sent.filter(event => event.ev === "range").map(({ from, to }) => `${from}:${to}`);
  scrollTo(0);
  // 10 rows in sight and 20 past the edge: 30 rows mounted out of 1,048,576.
  expect(view.shadow().querySelectorAll(".cb-picker-row").length).toBe(30);
  expect(ranges()).toEqual(["0:30"]);
  set({ title: "Rows" });
  expect(ranges()).toEqual(["0:30"]);
  set({ items: items(0, 30) });
  expect(view.$('[data-v="r29"]')).not.toBeNull();
  scrollTo(36000);
  expect(view.shadow().querySelectorAll(".cb-picker-row").length).toBe(50);
  // A frame and a scroll that show only rows a waiting span holds ask for nothing new.
  set({ title: "Still rows" });
  scrollTo(36000);
  expect(ranges()).toEqual(["0:30", "980:1030"]);
  set({ items: items(980, 1030), window: { at: 980, size: 1048576 } });
  expect(view.$('[data-v="r1000"]')).not.toBeNull();
  // Back at the top, the rows of the first answer are gone: the span is asked for again.
  scrollTo(0);
  expect(ranges()).toEqual(["0:30", "980:1030", "0:30"]);
  view.done();
});

test("a picker's empty state, tabs, strip, level and bar send Tern's actions", async () => {
  const view = picker({
    title: "Pick", noun: "files", query: "zz", size: "md", items: [], total: 1200,
    tabs: [{ id: "a", label: "A", count: 3 }, { id: "b", label: "B" }], tab: "a",
    strip: { label: "Show", items: [{ id: "x", label: "X", on: true }, { id: "y", label: "Y" }] },
    level: { label: "Effort", steps: [{ id: "low", label: "low" }, { id: "high", label: "high" }], value: "low" },
    actions: [{ id: "close", label: "Cancel", keys: ["esc"] }, { id: "off", label: "Off", disabled: "Not now" }],
  });
  expect(view.node("pk").className).toBe("cb cb-picker sz-md lay-rows pv-none");
  expect(view.$(".cb-picker-count").textContent).toBe("0 of 1,200 files");
  expect(view.$(".cb-picker-empty").textContent).toBe("No files match “zz”Clear search");
  expect(view.$(".cb-picker-esc")).toBeNull();
  expect(view.$(".cb-picker-tabs").className).toBe("cb-picker-tabs seg");
  const user = userEvent.setup();
  for (const selector of ['[data-v="clear"]', '.cb-picker-tab[data-v="b"]', '.cb-picker-schip[data-v="y"]', '.cb-picker-lv-step[data-v="low"]',
    '.cb-picker-lv-step[data-v="high"]', '.cb-picker-btn[data-v="off"]', '.cb-picker-btn[data-v="close"]']) await user.click(view.$(selector));
  expect(view.sent.map(({ act, value }) => value === undefined ? act : `${act}=${value}`)).toEqual(["clear", "tab=b", "strip=y", "level=high", "close"]);
  view.done();
});

test("a loading picker shows skeleton rows, and a confirm strip sends its act or cancel", async () => {
  const loading = picker({ state: "loading", noun: "rows", items: [{ id: "a", label: "a" }] });
  expect(loading.node("pk").className).toContain("st-loading");
  expect(loading.$(".cb-picker-count").textContent).toBe("…");
  expect(loading.shadow().querySelectorAll(".cb-picker-sk").length).toBe(8);
  loading.done();
  const view = picker({ items: [{ id: "a", label: "a" }, { id: "b", label: "b" }], selected: "b", confirm: { text: "Delete b?", act: "drop" } });
  const user = userEvent.setup();
  await user.click(view.$(".cb-picker-confirm .danger"));
  await user.click(view.$(".cb-picker-confirm .cb-picker-btn:not(.danger)"));
  expect(view.$(".cb-picker-rows").className).toBe("cb-picker-rows confirming");
  expect(view.sent.map(({ act }) => act)).toEqual(["drop", "cancel"]);
  view.done();
});
