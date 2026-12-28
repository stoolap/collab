// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { fireEvent, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { parse } from "postcss";
import { expect, test } from "vitest";
import agent from "../../fixtures/kinds/agent.jsonl?raw";
import background from "../../fixtures/kinds/background-jobs.jsonl?raw";
import block from "../../fixtures/kinds/block.jsonl?raw";
import checklist from "../../fixtures/kinds/checklist.jsonl?raw";
import tool from "../../fixtures/kinds/tool.jsonl?raw";
import folded from "../../fixtures/kinds/work-fold.jsonl?raw";
import type { NodeView } from "../tsp";
import { fixture } from "./tsp-fixture";

test("the background mark counts running jobs and keeps the other segments", () => {
  const { frame, node } = fixture(background);
  const id = "main.stream-activity.background";
  const cases = [
    ["pprrf", "2 background · 1 failed", ["done", "done", "active", "active", "failed"]],
    ["f", "1 failed", ["failed"]],
    ["pp", "Finished", ["done", "done"]],
  ] as const;
  for (const [i, [states, label, segments]] of cases.entries()) {
    frame(i + 2, [["set", id, { states, open: states === "pp" }]]);
    const mark = within(node(id)).getByRole("button");
    expect(mark.textContent).toBe(label);
    expect([...mark.querySelectorAll(".cb-member-task-bars i")].map(part => part.getAttribute("data-state"))).toEqual(segments);
  }
});

test("a long run of a member's own call is named a run, beside the background jobs", () => {
  const { frame, node, shadow } = fixture(background);
  const id = "main.stream-activity.background";
  const cases = [
    [1, "", "1 run", "Runs", ["active"]],
    [2, "rf", "2 runs · 1 background · 1 failed", "Runs and background jobs", ["active", "active", "active", "failed"]],
    [null, "r", "1 background", "Background jobs", ["active"]],
  ] as const;
  fireEvent.click(within(node(id)).getByRole("button"));
  for (const [i, [runs, states, label, title, segments]] of cases.entries()) {
    frame(i + 2, [["set", id, { runs, states, open: true }]]);
    const mark = node(id).querySelector(".cb-background-mark")!;
    expect(mark.textContent).toBe(label);
    expect(shadow.querySelector(".cb-background-pop")?.getAttribute("aria-label")).toBe(title);
    expect([...mark.querySelectorAll(".cb-member-task-bars i")].map(part => part.getAttribute("data-state"))).toEqual(segments);
  }
});

test("standalone tool heads, approvals and agent rows choose the icon from the tool name", () => {
  const bare = fixture(tool, undefined, { foldWork: false });
  const foldedView = fixture(folded);
  const unknown = { name: "deploy", targetKind: "command", access: "execute", icon: "rocket" };
  bare.frame(2, [
    ["set", "main.read", unknown],
    ["set", "main.card", { ...unknown, targetKind: "path", access: "write", icon: "check" }],
    ["add", "worker", "main", null, { id: "worker", k: "agent", p: { name: "Worker", status: "running", tool: unknown } }],
    ["add", "reference-plug", "main", null, { id: "reference-plug", k: "icon", p: { name: "plug" } }],
  ]);
  foldedView.frame(2, [["set", "edit", { ...unknown, targetKind: "path", access: "write" }]]);
  const plug = bare.node("reference-plug").querySelector("svg")?.innerHTML;
  expect(plug).toBeTruthy();
  for (const [surface, glyph] of Object.entries({
    tool: bare.node("main.read").querySelector(".cb-tool-ic svg"),
    approval: bare.node("main.card").querySelector(".cb-tool-ic svg"),
    member: bare.node("worker").querySelector(".cb-agent-now .ic svg"),
  })) expect(glyph?.innerHTML, surface).toBe(plug);
  expect(foldedView.node("edit").querySelector(".cb-work-line [data-access=write]")).toBeTruthy();
});

test("a named tool uses its actor mark without duplicating the title prefix", () => {
  const { frame, node } = fixture(folded);
  const actor = { text: "cedar", seed: "cedar", variant: "pixel", palette: 4 };
  frame(2, [["set", "read", { actor, title: "Read" }], ["set", "edit", { actor, title: "Edit" }]]);
  const read = node("read"), edit = node("edit");
  expect(read.querySelector(".cb-step-face")?.getAttribute("data-avatar-palette")).toBe("4");
  expect(read.querySelector(".cb-step-name")?.textContent).toBe("cedar");
  expect(read.querySelector(".cb-tool-title")?.textContent).toBe("Read");
  expect(edit.querySelector(".cb-step-face")).toBeNull();
  expect(edit.querySelector(".cb-work-line")?.getAttribute("aria-label")).toBe("cedar · Edit · src/parser.rs");
  const standalone = fixture(folded, undefined, { foldWork: false });
  standalone.frame(2, [["set", "read", { actor, title: "Read" }]]);
  expect(standalone.node("read").querySelector(".cb-step-name")?.textContent).toBe("cedar");
  expect(standalone.node("read").querySelector(".cb-step-head")?.hasAttribute("data-trail")).toBe(false);
});

test("finishing the reply closes the tail presentation while its tool still runs", () => {
  const { frame, node, shadow } = fixture(folded);
  frame(2, [["del", "next-prompt"], ["del", "follow"],
    ["set", "test", { status: "running" }], ["set", "answer", { stream: true }]]);
  const heading = () => shadow.querySelector(".cb-work-head strong")?.textContent;
  expect(heading()).toBe("Working");
  expect(node("test").matches(".cb-work-now.st-running")).toBe(true);

  frame(3, [["set", "answer", { stream: false }]]);
  expect(heading()).toBe("Working");
  expect(node("test").matches(".cb-work-step.st-running:not(.cb-work-now)")).toBe(true);

  frame(4, [["set", "test", { status: "done" }]]);
  expect(heading()).toBe("Worked");
});

test("the last run says Worked while every member rests", () => {
  const { frame, shadow } = fixture(folded);
  const heading = () => [...shadow.querySelectorAll(".cb-work-head")].at(-1)!;
  const says = (label: string) => {
    expect(heading().querySelector("strong")?.textContent).toBe(label);
    expect(heading().querySelector(".cb-work-ring")?.hasAttribute("data-running")).toBe(label === "Working");
  };
  const notice = (id: string, title: string, text?: string) =>
    ({ id, k: "tool", p: { chatPart: "notice", role: "collab.step.ok", name: "collab", status: "done", title, ...text && { actor: { text, seed: text } } } });
  const card = (ref: string, status: string) =>
    ({ id: `layer.member-bar.${ref}`, k: "col", p: { role: "collab.view.tray.card", item: "agent", ref, status } });
  // No member cards, as in a recording without a member bar: the open tail still reads as work.
  frame(2, [["del", "next-prompt"], ["del", "follow"], ["del", "answer"], ["del", "read"], ["del", "note"], ["del", "edit"], ["del", "test"],
    ["add", "claim", "main", null, notice("claim", "claimed task 1", "cedar")],
    ["add", "review", "main", null, notice("review", "approved task 1", "reed")],
    ["add", "merge", "main", null, notice("merge", "merged collab/cedar into main")]]);
  says("Working");
  frame(3, [["add", "layer", "s1", null, { id: "layer", k: "col" }],
    ["add", "layer.member-bar", "layer", null, { id: "layer.member-bar", k: "col", c: [card("cedar", "done"), card("reed", "stopped")] }]]);
  says("Worked");
  frame(4, [["set", "layer.member-bar.reed", { status: "running" }]]);
  says("Working");
  // The live page adds this row below the chat while a member works.
  frame(5, [["add", "main.stream-activity", "main", null, { id: "main.stream-activity", k: "row", p: { role: "collab.view.stream.activity" } }]]);
  says("Working");
  frame(6, [["set", "layer.member-bar.reed", { status: "done" }]]);
  says("Worked");
  frame(7, [["del", "main.stream-activity"]]);
  says("Worked");
  frame(8, [["add", "layer.member-bar.moss", "layer.member-bar", null, card("moss", "running")]]);
  says("Working");
  frame(9, [["del", "layer.member-bar.moss"]]);
  says("Worked");

  const tool = { id: "late", k: "tool", p: { title: "Test", status: "running", actor: { text: "cedar", seed: "cedar" } } };
  frame(10, [["add", "late", "main", null, tool]]);
  says("Working");
  frame(11, [["set", "late", { status: "pending" }]]);
  says("Working");
  frame(12, [["set", "late", { status: "done" }]]);
  says("Worked");
  frame(13, [["add", "reply", "main", null, { id: "reply", k: "col", p: { chatPart: "reply" }, c: [{ id: "reply-text", k: "md", p: { text: "Done", stream: true } }] }]]);
  says("Working");
  // The activity row stays below the reply while it streams.
  frame(14, [["set", "layer.member-bar.reed", { status: "running" }],
    ["add", "main.stream-activity", "main", null, { id: "main.stream-activity", k: "row", p: { role: "collab.view.stream.activity" } }]]);
  says("Working");
  frame(15, [["set", "reply-text", { stream: null }], ["del", "main.stream-activity"], ["set", "layer.member-bar.reed", { status: "done" }]]);
  says("Worked");
});

test("each rename in an idle group leaves a Worked block at once", () => {
  const { frame, shadow } = fixture(folded);
  const heads = () => [...shadow.querySelectorAll(".cb-work-head")].map(head =>
    [head.querySelector("strong")?.textContent, head.querySelector(".cb-work-ring")?.hasAttribute("data-running")]);
  const card = (ref: string, status: string) =>
    ({ id: `layer.member-bar.${ref}`, k: "col", p: { role: "collab.view.tray.card", item: "agent", ref, status } });
  frame(2, [["del", "next-prompt"], ["del", "follow"], ["del", "answer"], ["del", "read"], ["del", "note"], ["del", "edit"], ["del", "test"],
    ["add", "layer", "s1", null, { id: "layer", k: "col" }]]);
  frame(3, [["add", "layer.member-bar", "layer", null, { id: "layer.member-bar", k: "col", c: [card("cedar", "done"), card("reed", "done")] }]]);
  // The rows and the new card of `/rename @old new`, in the order collab sends them.
  const rename = (seq: number, old: string, name: string) => frame(seq, [
    ["add", `said-${name}`, "main", null, { id: `said-${name}`, k: "text", p: { spans: [{ t: `@${old} is now @${name}` }] } }],
    ["add", `join-${name}`, "main", null, { id: `join-${name}`, k: "tool", p: { name: "collab", title: `@${old} · is now @${name}`, status: "done", collapsible: true, collapsed: true } }],
    ["del", `layer.member-bar.${old}`],
    ["add", `layer.member-bar.${name}`, "layer.member-bar", null, card(name, "queued")]]);
  rename(4, "reed", "wren");
  expect(heads()).toEqual([["Worked", false]]);
  rename(5, "wren", "finch");
  expect(heads()).toEqual([["Worked", false], ["Worked", false]]);
});

test.each([true, false])("review verdicts keep their label and toggle with work folding %s", async foldWork => {
  const { frame, node } = fixture(folded, undefined, { foldWork });
  const actor = { text: "cedar", seed: "cedar", variant: "pixel", palette: 4 };
  const verdict = { actor, chatPart: "notice", role: "collab.step.ok", status: "done", collapsible: true, collapsed: true };
  frame(2, [
    ["set", "read", { ...verdict, title: "approved task 33 by @finch", reviewState: "approved" }],
    ["set", "edit", { ...verdict, title: "merged collab/cedar into main", reviewState: "merged" }],
  ]);
  const approved = node("read"), merged = node("edit");
  expect(approved.querySelector(".cb-review-state")?.textContent).toBe("Approved");
  expect(approved.querySelector(".cb-tool-title strong")?.textContent).toBe("approved task 33");
  expect(merged.querySelector(".cb-review-state")?.textContent).toBe("Merged");
  expect(merged.querySelector(".cb-step-notice svg")).toBeTruthy();
  expect(merged.querySelector(".cb-step-name")).toBeNull();
  const head = within(merged).getByRole("button", { name: /^cedar · merged collab\/cedar into main/ });
  expect(head.getAttribute("aria-expanded")).toBe("false");
  await userEvent.click(head);
  expect(head.getAttribute("aria-expanded")).toBe("true");
  frame(3, [["set", "edit", { reviewState: "unknown" }]]);
  expect(merged.querySelector(".cb-review-state")).toBeNull();
});

test("tool heads, previews and the three approval looks use the reported labels", async () => {
  const { sent, node, shadow } = fixture(tool);
  expect(sent[0]).toMatchObject({ verb: "r", body: { kinds: expect.arrayContaining(["agent", "block", "checklist", "tool"]) } });
  expect(node("main.read").querySelector(".cb-tool-target .ln")?.textContent).toBe(":13-36");
  expect(node("main.bash").matches(".clamped.collapsed")).toBe(true);
  expect(node("main.strip").textContent).toContain("Allow this push?");
  expect(node("main.card").textContent).toContain("Allow once");
  const user = userEvent.setup();
  await user.click(node("main.bash").querySelector(".cb-work-line")!);
  expect(node("main.bash").matches(".collapsed")).toBe(false);
  await user.click(within(node("main.scopes")).getByRole("radio", { name: "Only this time" }));
  expect(sent.filter(message => (message as { verb: string }).verb === "e")).toEqual([
    { verb: "e", body: { ev: "toggle", id: "main.bash", sf: "s1", collapsed: false } },
  ]);
  await user.dblClick(within(node("main.scopes")).getByRole("button", { name: "Allow" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "action", id: "main.scopes", sf: "s1", act: "allow", value: "once" } });
  expect(sent.filter(message => (message as { verb: string }).verb === "e")).toHaveLength(2);
  expect(shadow.querySelector(".cb-tool-askchip")?.textContent).toBe("Needs your approval");
});

test("changing the permission scope during a press sends no decision", async () => {
  const { sent, node, frame } = fixture(tool);
  const user = userEvent.setup();
  const allow = () => within(node("main.scopes")).getByRole("button", { name: "Allow" });
  const count = sent.length;
  await user.pointer({ keys: "[MouseLeft>]", target: allow() });
  frame(2, [["set", "main.scopes", { ask: { scope: "once", scopes: [{ id: "once", label: "Once" }] } }]]);
  await user.pointer({ keys: "[/MouseLeft]", target: allow() });
  expect(sent).toHaveLength(count);
  await user.click(allow());
  expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "action", id: "main.scopes", sf: "s1", act: "allow", value: "once" } });
});

test("a standalone approval with an actor keeps its decision controls", () => {
  const { node, frame } = fixture(tool, undefined, { foldWork: false });
  frame(2, [["set", "main.card", { actor: { text: "cedar", seed: "cedar", variant: "pixel", palette: 4 } }]]);
  expect(within(node("main.card")).getByRole("button", { name: "Allow once" })).toBeTruthy();
  expect(within(node("main.card")).getByRole("button", { name: "Deny" })).toBeTruthy();
});

test("the decision head has a divider only while its body has content", () => {
  const { node, frame } = fixture(tool);
  const id = "main.card";
  const permission = { member: "ann", request: "wants to run a command" };
  const selectors: string[] = [];
  parse(readFileSync("src/tsp/kinds/work.css", "utf8")).walkDecls("border-block-end", decl => {
    const rule = decl.parent;
    if (rule?.type === "rule" && rule.selector.includes(".cb-decision-head") && decl.value === "1px solid var(--theme-line)") selectors.push(rule.selector);
  });
  expect(selectors).not.toHaveLength(0);
  const divided = () => node(id).querySelector(selectors.join(","));
  frame(2, [["set", id, { permission }]]);
  expect(divided()).toBeNull();
  frame(3, [["set", id, { permission: { ...permission, literal: "printf 'hello'" } }]]);
  expect(divided()).toBe(node(id).querySelector(".cb-decision-head"));
  frame(4, [["set", id, { permission }]]);
  expect(divided()).toBeNull();
});

test("the decision head keeps its space and the dock keeps room for the card's outline", () => {
  const value = (file: string, selector: string, prop: string) => {
    const values: string[] = [];
    parse(readFileSync(`src/tsp/kinds/${file}.css`, "utf8")).walkDecls(prop, decl => {
      if (decl.parent?.type === "rule" && decl.parent.selector === selector) values.push(decl.value);
    });
    return values;
  };
  expect(value("work", ".cb-decision-head", "padding")).toEqual(["var(--theme-space-14)"]);
  expect(value("work", ".cb-decision-head:has(+ .cb-decision-body:not(:empty))", "padding-block-end")).toEqual(["var(--theme-space-10)"]);
  expect(value("work", ".cb-decision-body", "padding")).toEqual(["var(--theme-space-10) var(--theme-space-14) var(--theme-space-12)"]);
  // The card draws its 1 px line outside its box, and WebKit clips at the dock's edge.
  expect(value("work", ".cb-decision-card", "box-shadow")).toEqual(["var(--theme-light-card-shadow)"]);
  expect(value("dock", ".cb-reader .cb-dock", "padding")).toEqual(["var(--theme-space-1) var(--theme-space-1) 0"]);
  expect(value("dock", ".cb-reader .cb-dock", "margin-left")).toEqual(["calc(var(--cb-reader-start) - var(--theme-space-1))"]);
  expect(value("dock", ".cb-reader .cb-dock", "margin-right")).toEqual(["calc(var(--cb-reader-right, 0px) - var(--theme-space-1))"]);
});

test("Web permission has one decision band with scoped actions and shortcut titles", async () => {
  const { node, frame, sent } = fixture(tool);
  const id = "main.card";
  const props = { member: "ann", more: 2, literal: "printf 'hello'", detail: "Always allow applies to every member." };
  frame(2, [["set", id, { permission: { ...props, request: "wants to run a command" }, ask: { always: true } }]]);
  const card = () => within(node(id));
  expect(card().getByText("@ann")).toBeTruthy();
  expect(card().getByText("wants to run a command")).toBeTruthy();
  expect(card().getByText("+2 more")).toBeTruthy();
  expect(card().getByText("Needs your permission")).toBeTruthy();
  expect(card().queryByText("Needs your approval")).toBeNull();
  const user = userEvent.setup();
  for (const [label, key, act] of [["Deny", "Ctrl+X", "deny"], ["Always allow", "Ctrl+A", "always"], ["Allow once", "Ctrl+Y", "allow"]]) {
    const button = card().getByRole("button", { name: label });
    expect(button.dataset.tip).toContain(key);
    await user.click(button);
    expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "action", id, sf: "s1", act } });
  }
  const literal = "for n in 1 2; do\n    echo $n\n\ndone";
  frame(3, [["set", id, { permission: { ...props, literal, request: "wants to run a command" } }]]);
  expect(node(id).querySelector("pre.cb-decision-literal")?.textContent).toBe(literal);
  for (const [i, request] of ["wants to call docs · search", "wants to use Read a file"].entries()) {
    frame(i + 4, [["set", id, { permission: { ...props, request, more: 0 }, ask: { always: false } }]]);
    expect(card().getByText(request)).toBeTruthy();
    expect(card().queryByText("+2 more")).toBeNull();
    expect(card().queryByRole("button", { name: "Always allow" })).toBeNull();
  }
});

test("a post to another project shows the folder and the message in separate boxes", () => {
  const { node, frame } = fixture(tool);
  const id = "main.card";
  const boxes = () => [...node(id).querySelectorAll("pre.cb-decision-literal")].map(el => el.textContent);
  const props = { member: "ann", literal: "/projects/green-fern\n\n@moss First.\n\nSecond.\n" };
  frame(2, [["set", id, { permission: { ...props, request: "wants to post to another project" }, ask: { always: false } }]]);
  expect(boxes()).toEqual(["/projects/green-fern", "@moss First.\n\nSecond.\n"]);
  frame(3, [["set", id, { permission: { ...props, request: "wants to run a command" } }]]);
  expect(boxes()).toEqual([props.literal]);
});

test("agent collapse, checklist HUD and block tabs only send their documented events", async () => {
  const a = fixture(agent);
  const c = fixture(checklist);
  const b = fixture(block);
  const user = userEvent.setup();
  expect(a.node("main.running").querySelector(".cb-agent-meter")?.getAttribute("aria-valuenow")).toBe("78");
  await user.click(a.node("main.running").querySelector(".cb-agent-row")!);
  expect(a.node("main.running").querySelector(".cb-agent-kids")?.hasAttribute("hidden")).toBe(true);
  expect(a.sent.at(-1)).toEqual({ verb: "e", body: { ev: "toggle", sf: "s1", id: "main.running", collapsed: true } });

  await user.click(c.node("dock.hud").querySelector(".cb-ck-pill")!);
  expect(c.node("dock.hud").classList.contains("open")).toBe(true);
  expect(c.sent.at(-1)).toEqual({ verb: "e", body: { ev: "activate", sf: "s1", id: "dock.hud", item: "hud" } });
  const count = c.sent.length;
  await user.click(c.node("main.reminder").querySelector(".cb-ck-rh")!);
  expect(c.node("main.reminder").textContent).toContain("Write the README");
  expect(c.node("dock.hud").classList.contains("open")).toBe(false);
  expect(c.sent.slice(count)).toEqual([{ verb: "e", body: { ev: "activate", sf: "s1", id: "dock.hud", item: "hud" } }]);

  const blockCount = b.sent.length;
  const diff = b.node("main.diff");
  expect(diff.dataset.view).toBe("native");
  await user.click(within(diff).getByRole("button", { name: "Raw" }));
  expect(diff.dataset.view).toBe("raw");
  expect(diff.querySelector('[data-id="main.diff.native"]')).toBeNull();
  expect(b.sent).toHaveLength(blockCount);
});

test("work controls keep pointer and keyboard presses out of an actionable parent", async () => {
  const { frame, node, sent } = fixture(tool, { ansi: {
    props: ["text"], View: ({ node, attrs }) => <pre {...attrs}>{String(node.props.text)}</pre>,
  } });
  const phases = [{ id: "p", title: "Ship", items: [{ id: "item", text: "Test", status: "pending" }] }];
  frame(2, [["add", "host", "main", null, { id: "host", k: "row", p: { actions: { click: "outer" } }, c: [
    { id: "outer-label", k: "empty", p: { title: "Outer target" } },
    { id: "fold-tool", k: "tool", p: { title: "Inspect", collapsible: true } },
    { id: "fold-agent", k: "agent", p: { name: "Worker", collapsible: true } },
    { id: "todo-hud", k: "checklist", p: { mode: "hud", phases } },
    { id: "todo-list", k: "checklist", p: { phases } },
    { id: "remind", k: "checklist", p: { mode: "reminder", phases } },
    { id: "lens", k: "block", c: [{ id: "ansi-first", k: "ansi", p: { text: "Raw output" } }, { id: "lens-view", k: "empty", p: { title: "Native output" } }] },
  ] }]]);
  const user = userEvent.setup();
  const count = sent.length;
  await user.click(node("fold-tool").querySelector(".cb-tool-head")!);
  const head = node("fold-agent").querySelector<HTMLElement>(".cb-agent-row")!;
  head.focus();
  await user.keyboard("{Enter}");
  await user.click(node("todo-hud").querySelector(".cb-ck-pill")!);
  await user.click(node("todo-list").querySelector(".cb-ck-ph")!);
  await user.click(node("remind").querySelector(".cb-ck-rh")!);
  expect(node("todo-list").querySelector(".cb-ck-ph")?.getAttribute("aria-expanded")).toBe("false");
  expect(node("remind").textContent).toContain("Test");
  expect(node("lens-view").textContent).toContain("Native output");
  await user.click(within(node("lens")).getByRole("button", { name: "Raw" }));
  expect(node("ansi-first").textContent).toBe("Raw output");
  expect(node("lens-view")).toBeNull();
  await user.click(within(node("lens")).getByRole("button", { name: "Native" }));
  expect(node("ansi-first")).toBeNull();
  await user.click(node("outer-label"));
  expect(sent.slice(count)).toEqual([
    { verb: "e", body: { ev: "toggle", id: "fold-tool", sf: "s1", collapsed: true } },
    { verb: "e", body: { ev: "toggle", id: "fold-agent", sf: "s1", collapsed: true } },
    { verb: "e", body: { ev: "activate", id: "todo-hud", sf: "s1", item: "hud" } },
    { verb: "e", body: { ev: "activate", id: "todo-hud", sf: "s1", item: "hud" } },
    { verb: "e", body: { ev: "action", id: "host", sf: "s1", act: "outer" } },
  ]);
});

test("a checklist's one phase with a null title draws no header, as in Tern", () => {
  const { frame, node } = fixture(tool);
  const items = [{ id: "item", text: "Test", status: "pending" }];
  frame(2, [["add", "lists", "main", null, { id: "lists", k: "col", c: [
    { id: "untitled", k: "checklist", p: { phases: [{ id: "p", title: null, items }] } },
    { id: "titled", k: "checklist", p: { phases: [{ id: "p", title: "Ship", items }] } },
  ] }]]);
  expect(node("untitled").querySelector(".cb-ck-ph")).toBeNull();
  expect(node("untitled").textContent).toContain("Test");
  expect(node("titled").querySelector(".cb-ck-ph")?.textContent).toContain("Ship");
});

test("a tool's hover controls distinguish activation from an action with modifiers", () => {
  const { frame, node, sent } = fixture(tool);
  frame(2, [["set", "main.bash", { tools: [{ id: "activate", label: "Activate" }, { id: "rerun=clean", label: "Rerun" }] }]]);
  const head = within(node("main.bash"));
  fireEvent.click(head.getByRole("button", { name: "Activate" }), { detail: 0 });
  fireEvent.click(head.getByRole("button", { name: "Rerun" }), { detail: 0, shiftKey: true, altKey: true });
  expect(sent.slice(-2)).toEqual([
    { verb: "e", body: { ev: "activate", id: "main.bash", item: "main.bash", sf: "s1" } },
    { verb: "e", body: { ev: "action", id: "main.bash", act: "rerun", value: "clean", mods: ["shift", "alt"], sf: "s1" } },
  ]);
});

test("changing one streamed tool updates that card in place without redrawing its peer", () => {
  const changed: string[] = [];
  function Sample({ node, attrs }: NodeView) { changed.push(node.id); return <span {...attrs} />; }
  const { frame, node } = fixture(tool, { sample: { View: Sample, props: [] } });
  frame(2, [
    ["add", "probe-a", "main.grep", null, { id: "probe-a", k: "sample" }],
    ["add", "probe-b", "main.failed", null, { id: "probe-b", k: "sample" }],
  ]);
  const running = node("main.grep");
  const failed = node("main.failed");
  expect(changed).toEqual(["probe-a", "probe-b"]);
  changed.length = 0;
  frame(3, [["set", "main.grep", { note: "120 matches" }]]);
  expect(changed).toEqual([]);
  expect(node("main.grep")).toBe(running);
  expect(node("main.failed")).toBe(failed);
  expect(running.textContent).toContain("120 matches");
});
