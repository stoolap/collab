// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { parse } from "postcss";
import { expect, test, vi } from "vitest";
import checklist from "../../fixtures/kinds/checklist.jsonl?raw";
import { memberBar, memberBarWithSwitcher } from "../tsp/kinds/member-bar";
import { fixture } from "./tsp-fixture";

test("member details open before history arrives and preserve the member action targets", async () => {
  const { frame, shadow, sent } = fixture(checklist, undefined, { roles: { "collab.member-bar": memberBar } });
  const bar = "layer.member-bar", member = `${bar}.cedar`;
  frame(3, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
    { id: bar, k: "col", p: { role: "collab.member-bar" }, c: [
      { id: member, k: "col", p: { role: "collab.view.tray.card", ref: "cedar", item: "agent", status: "running", waiting: true }, c: [
        { id: `${member}.avatar`, k: "avatar", p: { variant: "pixel", text: "cedar", seed: "cedar", palette: 2 } },
        { id: `${member}.meta`, k: "row", c: [{ id: `${member}.meta.stats`, k: "meter", p: { value: .71 } }] },
      ] },
    ] },
  ] }]]);
  const activity = within(shadow.querySelector<HTMLElement>(".cb-member-bar")!);
  expect(activity.getByRole("group", { name: "Tasks, none" }).textContent).toBe("No tasks");
  const user = userEvent.setup();
  const capsule = activity.getByRole("button", { name: "@cedar, waiting for you, context 71%" });
  expect(capsule.textContent).toBe("cedar");
  expect(capsule.querySelector(".cb-member-meter")?.getAttribute("data-warn")).toBe("true");
  expect(capsule.querySelector(".av-pixel")?.getAttribute("data-avatar-palette")).toBe("2");
  await user.click(capsule);
  expect(activity.getByRole("group", { name: "@cedar details" })).toBeTruthy();
  expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "tray.peek", value: "cedar" } });
  await user.click(activity.getByRole("button", { name: "Steer @cedar's current turn" }));
  expect(sent.slice(-2)).toEqual([
    { verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "agent.steer", value: "cedar" } },
    { verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "tray.peek", value: "" } },
  ]);
  expect(activity.queryByRole("group", { name: "@cedar details" })).toBeNull();
  const count = sent.length;
  frame(4, [["set", bar, { peek: "cedar" }]]);
  expect(activity.getByRole("group", { name: "@cedar details" })).toBeTruthy();
  expect(sent).toHaveLength(count);
});

function activityFixture(barRenderer = memberBar) {
  const view = fixture(checklist, undefined, { roles: { "collab.member-bar": barRenderer } });
  const bar = "layer.member-bar";
  view.frame(3, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
    { id: bar, k: "col", p: { role: "collab.member-bar" }, c: ["cedar", "maple"].map(ref => ({
      id: `${bar}.${ref}`, k: "col", p: { role: "collab.view.tray.card", ref, item: "agent", status: "running" },
    })) },
  ] }], ["move", "dock.hud", bar, null], ["set", "dock.hud", { mode: "topbar" }]]);
  const section = view.shadow.querySelector<HTMLElement>(".cb-member-bar")!;
  const activity = within(section);
  const cedar = activity.getByRole("button", { name: "@cedar, working" });
  const maple = activity.getByRole("button", { name: "@maple, working" });
  const peek = (value: string) => ({ verb: "e", body: { ev: "action", id: bar, sf: "s1", act: "tray.peek", value } });
  return { ...view, section, activity, cedar, maple, peek, bar };
}

test("a double-click shows only that member, or the group again, and leaves no card open", async () => {
  const { activity, cedar, maple, sent, frame, bar } = activityFixture();
  const opened = () => (sent as { body: { act?: string; value?: unknown } }[]).filter(packet => packet.body.act === "tray.open").map(packet => packet.body.value);
  const user = userEvent.setup();
  await user.click(cedar);
  expect(activity.getByRole("group", { name: "@cedar details" })).toBeTruthy();
  expect(opened()).toEqual([]);
  // From another member's open card, then on the member that is shown, with its own card open.
  await user.dblClick(maple);
  expect(opened()).toEqual(["maple"]);
  expect(activity.queryByRole("group", { name: /details$/ })).toBeNull();
  frame(4, [["set", `${bar}.maple`, { watched: true }]]);
  expect(activity.getByRole("button", { name: "@maple, working, stream shows only this member" })).toBe(maple);
  expect(maple.getAttribute("data-watched")).toBe("true");
  expect(cedar.hasAttribute("data-watched")).toBe(false);
  await user.pointer({ target: document.body });
  await user.click(maple);
  await user.dblClick(maple);
  expect(opened()).toEqual(["maple", "maple"]);
  expect(activity.queryByRole("group", { name: /details$/ })).toBeNull();
  frame(5, [["set", `${bar}.maple`, { watched: false }]]);
  expect(activity.getByRole("button", { name: "@maple, working" })).toBe(maple);
  expect(maple.hasAttribute("data-watched")).toBe(false);
});

test("only the native caption state marks bare window drag regions", async () => {
  const { section, cedar, activity, sent, peek } = activityFixture();
  const marker = "data-tauri-drag-region";
  const root = document.documentElement;
  expect(section.hasAttribute(marker)).toBe(false);
  expect(section.querySelector(`[${marker}]`)).toBeNull();
  try {
    root.dataset.windowControls = "left";
    window.dispatchEvent(new Event("window-controls-change"));
    expect(section.getAttribute(marker)).toBe("");
    expect([...section.querySelectorAll(`[${marker}]`)].map(region => region.className)).toEqual([
      "cb-member-strip-wrap", "cb-member-strip", "cb-member-row",
    ]);
    expect(cedar.hasAttribute(marker)).toBe(false);
    expect(activity.getByRole("button", { name: "Tasks, 2/3" }).hasAttribute(marker)).toBe(false);
    await userEvent.setup().click(cedar);
    expect(sent.at(-1)).toEqual(peek("cedar"));
  } finally {
    root.removeAttribute("data-window-controls");
    window.dispatchEvent(new Event("window-controls-change"));
  }
  expect(section.hasAttribute(marker)).toBe(false);
  expect(section.querySelector(`[${marker}]`)).toBeNull();
});

test("the member bar reads the caption inset already set before it mounts", () => {
  const root = document.documentElement;
  root.dataset.windowControls = "left";
  try {
    const { section } = activityFixture();
    expect(section.hasAttribute("data-tauri-drag-region")).toBe(true);
  } finally {
    root.removeAttribute("data-window-controls");
  }
});

test("the caption reads its plain title at mount and keeps it when the controls leave fullscreen space", () => {
  const root = document.documentElement;
  const marker = "data-tauri-drag-region";
  const name = 'A "project" </script><b>title</b>';
  try {
    root.dataset.windowTitle = name;
    root.dataset.windowControls = "left";
    const { section } = activityFixture();
    const title = section.querySelector<HTMLElement>(".cb-window-title")!;
    expect(title.previousElementSibling?.matches(".cb-checklist")).toBe(true);
    expect(title.textContent).toBe(name);
    expect(title.title).toBe(name);
    expect(title.children).toHaveLength(0);
    expect(title.hidden).toBe(false);
    expect(title.hasAttribute(marker)).toBe(true);
    expect(section.querySelector(".cb-project-switcher")).toBeNull();

    delete root.dataset.windowControls;
    root.dataset.windowTitle = "Another project";
    window.dispatchEvent(new Event("window-controls-change"));
    expect(title.textContent).toBe("Another project");
    expect(title.hasAttribute(marker)).toBe(false);

    delete root.dataset.windowTitle;
    window.dispatchEvent(new Event("window-controls-change"));
    expect(title.hidden).toBe(true);
  } finally {
    delete root.dataset.windowTitle;
    delete root.dataset.windowControls;
    window.dispatchEvent(new Event("window-controls-change"));
  }
});

test("the packaged page puts the project switcher after the task meter", async () => {
  const open = vi.fn();
  const root = document.documentElement;
  try {
    root.dataset.windowTitle = 'Paper "kite"';
    const { activity } = activityFixture(memberBarWithSwitcher(open));
    const button = activity.getByRole("button", { name: "Switch project" });
    expect(button.querySelector("span")?.textContent).toBe('Paper "kite"');
    expect(button.previousElementSibling?.matches(".cb-window-title[hidden]")).toBe(true);
    expect(button.previousElementSibling?.previousElementSibling?.matches(".cb-checklist")).toBe(true);
    expect(button.hasAttribute("data-tauri-drag-region")).toBe(false);
    await userEvent.setup().click(button);
    expect(open.mock.calls).toEqual([[]]);
    delete root.dataset.windowTitle;
    window.dispatchEvent(new Event("window-controls-change"));
    expect(activity.queryByRole("button", { name: "Switch project" })).toBeNull();
  } finally {
    delete root.dataset.windowTitle;
  }
});

test("the member of the day gets one avatar star and an action in the existing card", async () => {
  const { activity, bar, frame, sent, section } = activityFixture();
  frame(4, [["set", bar, { memberOfDay: { today: { name: "cedar", merged: 4, firstPass: 3 }, yesterday: null } }]]);
  expect(section.querySelectorAll(".cb-member-avatar .cb-member-star")).toHaveLength(1);
  const packets = sent as { body: { act?: string; value?: unknown } }[];
  const range = packets.find(packet => packet.body.act === "performance-day")?.body.value;
  const now = new Date();
  expect(range).toEqual({ yesterday: +new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1),
    today: +new Date(now.getFullYear(), now.getMonth(), now.getDate()), tomorrow: +new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1) });
  const user = userEvent.setup();
  await user.click(activity.getByRole("button", { name: "@cedar, working, member of the day" }));
  const card = activity.getByRole("group", { name: "@cedar details" });
  expect(card.textContent).toContain("3 of 4 merges passed their first review today.");
  await user.click(within(card).getByRole("button", { name: "Open Performance" }));
  expect(packets.some(packet => packet.body.act === "open-performance")).toBe(true);
  frame(5, [["set", bar, { memberOfDay: { today: null, yesterday: { name: "cedar", merged: 4, firstPass: 3 } } }]]);
  expect(section.querySelector(".cb-member-star")).toBeNull();
  expect(packets.filter(packet => packet.body.act === "performance-day")).toHaveLength(1);
});

test("the member sheet reads the live capsule and has its own session, activity and actions", async () => {
  const { frame, shadow, sent, bar } = activityFixture();
  const member = `${bar}.cedar`, panel = "layer.member", details = `${panel}.details`, session = `${details}.session`;
  frame(4, [
    ["add", `${member}.avatar`, member, null, { id: `${member}.avatar`, k: "avatar", p: { text: "cedar" } }],
    ["add", panel, "layer", null, { id: panel, k: "overlay", p: { side: "right", aria: "@cedar" }, c: [
      { id: details, k: "col", p: { role: "collab.view.member-details", memberCard: member, detail: {
        context: { used: 80_000, limit: 200_000 }, cache: { state: "cached", share: .8 }, task: { id: 5, title: "Review the layout" },
        branch: { name: "collab/cedar" }, cost: 2.5,
      } }, c: [
        { id: session, k: "col", c: [
          { id: `${session}.what`, k: "text", p: { text: "v2.1 · auto" } },
          { id: `${session}.servers`, k: "row", c: [
            { id: `${session}.servers.0`, k: "badge", p: { text: "collab", tone: "success" } },
            { id: `${session}.servers.1`, k: "badge", p: { text: "docs failed", tone: "error" } },
          ] },
        ] },
        { id: `${details}.stream`, k: "scroll", p: { grow: true, stick: "end" }, c: [
          { id: `${details}.stream.1`, k: "text", p: { text: "A stream entry" } },
        ] },
      ] },
    ] }],
  ]);
  const sheet = within(shadow.querySelector<HTMLElement>(".cb-member-sheet")!);
  expect(sheet.getAllByText("@cedar")).toHaveLength(1);
  expect(sheet.getByText("working")).toBeTruthy();
  expect(sheet.getByText("v2.1 · auto")).toBeTruthy();
  expect(sheet.getByText("docs failed").getAttribute("data-tone")).toBe("error");
  expect(sheet.getByText("Review the layout")).toBeTruthy();
  expect(sheet.getByText("$2.50")).toBeTruthy();
  expect(sheet.getByRole("heading", { name: "Activity" })).toBeTruthy();
  expect(sheet.getByText("A stream entry")).toBeTruthy();
  expect(sheet.queryByText("Recent activity")).toBeNull();
  const user = userEvent.setup();
  const labels = ["Steer @cedar's current turn", "Stop @cedar's current turn", "Close"];
  expect(sheet.getAllByRole("button").map(button => button.getAttribute("aria-label"))).toEqual(labels);
  for (const label of labels) await user.click(sheet.getByRole("button", { name: label }));
  expect(sent.slice(-3)).toEqual(["steer", "stop", "close"].map(act => ({ verb: "e", body: { ev: "action", id: details, sf: "s1", act } })));
  frame(5, [["set", member, { waiting: true }]]);
  expect(sheet.getByText("waiting for you")).toBeTruthy();
  frame(6, [["set", member, { status: "done", waiting: false }], ["del", session]]);
  expect(sheet.getByText("idle")).toBeTruthy();
  expect(sheet.getAllByRole("button").map(button => button.getAttribute("aria-label"))).toEqual(["Close"]);
  expect(sheet.queryByText("Session")).toBeNull();
});

test("the bar marks its Reader while it is shown, without a :has() selector", () => {
  const inline = checklist.replace('"mode":"screen"', '"mode":"inline"');
  const { frame, shadow } = fixture(inline, undefined, { reader: true, roles: { "collab.member-bar": memberBar } });
  const bar = "layer.member-bar";
  frame(3, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [{ id: bar, k: "col", p: { role: "collab.member-bar" } }] }]]);
  const reader = shadow.querySelector(".cb-reader")!;
  expect(reader.hasAttribute("data-member-bar")).toBe(true);
  frame(4, [["del", bar]]);
  expect(reader.hasAttribute("data-member-bar")).toBe(false);
  expect(shadow.querySelector("style")!.textContent).not.toContain(":has(> .cb-layer > .cb-member-bar)");
});

test("the member card says what the member does in its head and parts the rest into sections", async () => {
  const { frame, activity, cedar, bar } = activityFixture();
  const member = `${bar}.cedar`, peek = `${bar}.peek`, tail = `${peek}.tail`;
  frame(4, [
    ["add", `${member}.doing`, member, null, { id: `${member}.doing`, k: "row", c: [{ id: `${member}.doing.call`, k: "text", p: { text: "Bash cargo test" } }] }],
    ["add", `${member}.plan`, member, null, { id: `${member}.plan`, k: "row", c: [{ id: `${member}.plan.plan`, k: "text", p: { text: "2/3 · Compare the headers" } }] }],
    ["add", `${member}.meta`, member, null, { id: `${member}.meta`, k: "row", c: [
      { id: `${member}.meta.runs`, k: "row", p: { title: "gpt-6.2-cedar" } },
      { id: `${member}.meta.effort`, k: "text", p: { level: "medium" } },
    ] }],
  ]);
  await userEvent.setup().click(cedar);
  const row = (n: number, tool: string, text: string) => ({ id: `${tail}.${n}`, k: "row", p: { role: "collab.view.tray.ev", state: "ok" }, c: [
    { id: `${tail}.${n}.tool`, k: "text", p: { role: "collab.view.tray.ev.tool", text: tool } },
    { id: `${tail}.${n}.text`, k: "text", p: { role: "collab.view.tray.ev.text", text } },
    { id: `${tail}.${n}.time`, k: "elapsed", p: { role: "collab.view.tray.time", stopped: 3000 } },
  ] });
  frame(5, [["add", peek, bar, null, { id: peek, k: "col", p: { role: "collab.view.tray.peek", ref: "cedar", detail: {
    task: { id: 42, title: "Compare the saved batches" }, calls: 9, cost: 12.4, branch: { name: "collab/cedar", ahead: 2, behind: 1 },
  } }, c: [{ id: tail, k: "col", p: { role: "collab.view.tray.tail" }, c: [row(1, "", ""), row(2, "MultiEdit", "web/tools/titlebar-browser.mjs")] }] }]]);
  const card = activity.getByRole("group", { name: "@cedar details" });
  expect(card.querySelector(".cb-member-detail-status")?.textContent).toBe("Bash cargo test");
  expect(within(card).getAllByText("Bash cargo test")).toHaveLength(1);
  expect(card.querySelector(".cb-member-detail-title")?.textContent).toContain("· gpt-6.2-cedar");
  expect([...card.querySelectorAll(".cb-member-detail-heading")].map(el => el.textContent)).toEqual(["TaskStep 2/3", "Recent activity9 calls"]);
  expect(within(card).getByText("Compare the headers")).toBeTruthy();
  expect(card.querySelectorAll(".cb-member-effort i[data-lit]")).toHaveLength(3);
  expect(within(card).getByText("Thinking").hasAttribute("data-thinking")).toBe(true);
  expect(card.querySelector(".cb-member-detail-foot")?.textContent).toBe("collab/cedar · 2 ahead, 1 behind$12.40");
  expect(card.querySelector(".cb-member-branch > [aria-hidden='true'] svg")).not.toBeNull();
  expect([...card.querySelectorAll(".cb-member-actions button")].map(el => el.getAttribute("aria-label")))
    .toEqual(["Steer @cedar's current turn", "Show only @cedar in the stream", "Open @cedar in the side panel", "Stop @cedar's current turn"]);
});

test("hover details stay open over their card but close over the task count or the empty bar", async () => {
  const { section, activity, cedar, peek, sent } = activityFixture();
  const user = userEvent.setup();
  const tasks = activity.getByRole("button", { name: /^Tasks,/ });
  const details = () => activity.queryByRole("group", { name: "@cedar details" });
  await user.hover(cedar);
  await user.hover(details()!);
  await waitFor(() => expect(sent.at(-1)).toEqual(peek("cedar")));
  expect(details()).not.toBeNull();
  await user.hover(tasks);
  expect(tasks.getAttribute("aria-expanded")).toBe("true");
  expect(details()).toBeNull();
  expect(sent.at(-1)).toEqual(peek(""));

  await user.hover(cedar);
  expect(details()).not.toBeNull();
  await user.hover(section);
  await waitFor(() => expect(details()).toBeNull());

  await user.click(cedar);
  await user.hover(tasks);
  expect(details()).not.toBeNull();
  expect(sent.at(-1)).toEqual(peek("cedar"));
});

test("when a pinned member leaves, another member can open on hover", async () => {
  const { frame, activity, cedar, maple, peek, sent, bar } = activityFixture();
  const user = userEvent.setup();
  await user.click(cedar);
  frame(4, [["del", `${bar}.cedar`]]);
  expect(activity.queryByRole("group", { name: "@cedar details" })).toBeNull();
  expect(sent.at(-1)).toEqual(peek(""));
  await user.hover(maple);
  expect(activity.getByRole("group", { name: "@maple details" })).toBeTruthy();
  await waitFor(() => expect(sent.at(-1)).toEqual(peek("maple")));
});

test("only a reply for the selected member resolves its history placeholder", async () => {
  const { frame, activity, cedar, bar } = activityFixture();
  const history = () => activity.queryByRole("status", { name: "Loading tool history" });
  await userEvent.setup().click(cedar);
  expect(history()?.children).toHaveLength(3);
  const peek = { id: `${bar}.peek`, k: "col", p: { role: "collab.view.tray.peek", ref: "maple", detail: { calls: 0 } } };
  frame(4, [["add", peek.id, bar, null, peek]]);
  expect(history()).not.toBeNull();
  frame(5, [["set", peek.id, { ref: "cedar" }]]);
  expect(history()).toBeNull();
  expect(activity.getByRole("group", { name: "@cedar details" }).querySelector(".cb-member-history")).toBeNull();
});

test("the member history shows the first argument line with the full argument in the row title", async () => {
  const { frame, activity, cedar, bar } = activityFixture();
  await userEvent.setup().click(cedar);
  const peek = `${bar}.peek`, tail = `${peek}.tail`, row = `${tail}.1`, arg = `${row}.text`;
  const argument = "comparison/first.csv\ncomparison/second.csv";
  frame(4, [["add", peek, bar, null, { id: peek, k: "col", p: { role: "collab.view.tray.peek", ref: "cedar" }, c: [
    { id: tail, k: "col", p: { role: "collab.view.tray.tail" }, c: [
      { id: row, k: "row", p: { role: "collab.view.tray.ev", state: "run" }, c: [
        { id: `${row}.tool`, k: "text", p: { role: "collab.view.tray.ev.tool", text: "Read", wrap: "none" } },
        { id: arg, k: "text", p: { role: "collab.view.tray.ev.text", text: argument, wrap: "none" } },
        { id: `${row}.time`, k: "elapsed", p: { role: "collab.view.tray.time", stopped: 120 } },
      ] },
    ] },
  ] }]]);
  const firstLine = activity.getByText("comparison/first.csv…");
  expect(firstLine.parentElement?.getAttribute("title")).toBe(argument);
  expect(activity.queryByText(/second\.csv/)).toBeNull();
  frame(5, [["set", arg, { text: "comparison/updated.csv" }]]);
  expect(activity.getByText("comparison/updated.csv").parentElement?.getAttribute("title")).toBe("comparison/updated.csv");
});

test("the open member card shows compaction until the next context measurement", async () => {
  const { frame, activity, cedar, bar } = activityFixture();
  await userEvent.setup().click(cedar);
  const card = within(activity.getByRole("group", { name: "@cedar details" }));
  const member = `${bar}.cedar`, meta = `${member}.meta`, stats = `${meta}.stats`, peek = `${bar}.peek`;
  frame(4, [["add", peek, bar, null, { id: peek, k: "col", p: { role: "collab.view.tray.peek", ref: "cedar", detail: { context: null } } }]]);
  expect(card.queryByText("Context")).toBeNull();
  frame(5, [["add", meta, member, null, { id: meta, k: "row" }],
    ["add", stats, meta, null, { id: stats, k: "text", p: { role: "collab.view.tray.stats", text: "compacted" } }]]);
  expect(card.getByText("compacted")).toBeTruthy();
  expect(card.queryByText(/of 200k/)).toBeNull();
  frame(6, [["del", stats], ["add", stats, meta, null, { id: stats, k: "meter", p: { role: "collab.view.tray.stats", value: .2 } }],
    ["set", peek, { detail: { context: { used: 40_000, limit: 200_000 } } }]]);
  expect(card.queryByText("compacted")).toBeNull();
  expect(card.getByText("20% · 40k of 200k")).toBeTruthy();
});

test("the top task strip has no action until the first task arrives", async () => {
  const { activity, section, frame, sent } = activityFixture();
  const update = (s: number, items: unknown[]) => frame(s, [["set", "dock.hud", { phases: [{ id: "tasks", items }] }]]);
  const user = userEvent.setup();
  const name = "Tasks, none";
  update(4, [{ id: "old", text: "Dropped task", status: "dropped" }]);
  const empty = activity.getByRole("group", { name });
  expect(empty.textContent).toBe("No tasks");
  expect(section.querySelector(".cb-member-task-bars")).toBeNull();
  expect(activity.queryByRole("button", { name: /^Tasks/ })).toBeNull();
  const count = sent.length;
  await user.hover(empty);
  await user.click(empty);
  expect(sent).toHaveLength(count);
  expect(empty.tabIndex).toBe(-1);
  await user.keyboard("{Enter} ");
  expect(section.querySelector(".cb-member-checklist")).toBeNull();

  const items = [{ id: "first", text: "First task", status: "pending" }];
  update(5, items);
  const task = activity.getByRole("button", { name: "Tasks, 0/1" });
  expect(section.querySelectorAll(".cb-member-task-bars i")).toHaveLength(1);
  task.focus();
  await user.keyboard("{Enter}");
  expect(activity.getByText("First task")).toBeTruthy();
  update(6, []);
  expect(activity.getByRole("group", { name })).toBeTruthy();
  expect(section.querySelector(".cb-member-checklist")).toBeNull();
  update(7, items);
  expect(activity.getByRole("button", { name: "Tasks, 0/1", expanded: false })).toBeTruthy();
});

test("the empty Open Tasks button aligns like the read-only strip", () => {
  const { activity, frame } = activityFixture();
  frame(4, [["set", "dock.hud", { phases: [], taskLinks: true }]]);
  const button = activity.getByRole("button", { name: "Open Tasks" });
  // jsdom cannot lay out the shadow tree. Check that the actual button matches the end-alignment rule.
  const css = parse(readFileSync("src/tsp/kinds/member-bar.css", "utf8"));
  const endAligned = (el: HTMLElement) => {
    let matches = 0;
    css.walkDecls("justify-content", declaration => {
      const rule = declaration.parent;
      if (rule?.type === "rule" && declaration.value === "flex-end" && el.matches(rule.selector)) matches++;
    });
    return matches;
  };
  expect(button.textContent).toBe("No tasks");
  expect(endAligned(button)).toBe(1);
  frame(5, [["set", "dock.hud", { taskLinks: false }]]);
  expect(endAligned(activity.getByRole("group", { name: "Tasks, none" }))).toBe(1);
});

test("top task status counts the task rows, not their heading or dropped parts", async () => {
  const { frame, node } = fixture(checklist);
  const phases = [{ id: "42", title: "Parent", taskStatus: "active", items: [
    { id: "43", text: "Done part", status: "done" }, { id: "44", text: "Open part", status: "active" },
  ] }, { id: "tasks", title: "Other tasks", items: [
    { id: "45", text: "Lone task", status: "pending" }, { id: "46", text: "Dropped task", status: "dropped" },
  ] }];
  frame(3, [["set", "dock.hud", { mode: "topbar", phases }]]);
  const tasks = node("dock.hud");
  expect([...tasks.querySelectorAll<HTMLElement>(".cb-member-task-bars i")].map(el => el.dataset.state)).toEqual(["done", "active", "pending"]);
  const button = within(tasks).getByRole("button", { name: "Tasks, 1/3" });
  await userEvent.setup().click(button);
  const list = tasks.querySelector<HTMLElement>(".cb-member-checklist")!;
  expect(list.querySelectorAll(".cb-ck-item:is(.st-active, .st-pending)")).toHaveLength(2);
  expect(within(list).getByText("Done part")).toBeTruthy();
  frame(4, [["set", "dock.hud", { mode: "topbar", phases: [
    { ...phases[0], items: phases[0].items.map(item => ({ ...item, status: "done" })) },
  ] }]]);
  expect(within(tasks).getByRole("button", { name: "Tasks, 2/2" })).toBeTruthy();
  const heading = within(list).getByRole("button", { name: /^Parent\s*2\/2$/, expanded: false });
  expect(heading.querySelector(".cb-ring .fl")?.getAttribute("stroke-dasharray")).toBe("1 1");
});
