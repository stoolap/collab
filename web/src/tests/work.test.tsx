// @vitest-environment jsdom
import { act, fireEvent, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test } from "vitest";
import agent from "../../fixtures/kinds/agent.jsonl?raw";
import block from "../../fixtures/kinds/block.jsonl?raw";
import checklist from "../../fixtures/kinds/checklist.jsonl?raw";
import tool from "../../fixtures/kinds/tool.jsonl?raw";
import { parseRecording } from "../link";
import { mountTsp, type NodeView } from "../tsp";

const cleanups: (() => void)[] = [];
afterEach(() => { for (const cleanup of cleanups.splice(0)) cleanup(); });

function fixture(records: string, options?: Parameters<typeof mountTsp>[1]["renderers"]) {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: unknown[] = [];
  const tsp = mountTsp(host, { send: message => sent.push(message), renderers: options });
  const frames = [...parseRecording(records)].filter(frame => frame.dir === "out");
  act(() => { for (const frame of frames) tsp.accept(frame); });
  const shadow = host.firstElementChild!.shadowRoot!;
  cleanups.push(() => { act(() => tsp.dispose()); host.remove(); });
  return { sent, shadow, node: (id: string) => shadow.querySelector<HTMLElement>(`[data-id="${id}"]`)!,
    frame: (s: number, ops: unknown[]) => act(() => tsp.accept({ dir: "out", verb: "f", body: { sf: "s1", s, ops } })) };
}

test("tool heads, previews and the three approval looks use the reported labels", async () => {
  const { sent, node, shadow } = fixture(tool);
  expect(sent[0]).toMatchObject({ verb: "r", body: { kinds: expect.arrayContaining(["agent", "block", "checklist", "tool"]) } });
  expect(node("main.read").querySelector(".sf-tool-target .ln")?.textContent).toBe(":13-36");
  expect(node("main.bash").matches(".clamped.collapsed")).toBe(true);
  expect(node("main.strip").textContent).toContain("Allow this push?");
  expect(node("main.card").textContent).toContain("Allow once");
  const user = userEvent.setup();
  await user.click(node("main.bash").querySelector(".sf-tool-head")!);
  expect(node("main.bash").matches(".collapsed")).toBe(false);
  await user.click(within(node("main.scopes")).getByRole("radio", { name: "Only this time" }));
  expect(sent.filter(message => (message as { verb: string }).verb === "e")).toEqual([
    { verb: "e", body: { ev: "toggle", id: "main.bash", sf: "s1", collapsed: false } },
  ]);
  await user.dblClick(within(node("main.scopes")).getByRole("button", { name: "Allow" }));
  expect(sent.at(-1)).toEqual({ verb: "e", body: { ev: "action", id: "main.scopes", sf: "s1", act: "allow", value: "once" } });
  expect(sent.filter(message => (message as { verb: string }).verb === "e")).toHaveLength(2);
  expect(shadow.querySelector(".sf-tool-askchip")?.textContent).toBe("Needs your approval");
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

test("agent collapse, checklist HUD and block tabs only send their documented events", async () => {
  const a = fixture(agent);
  const c = fixture(checklist);
  const b = fixture(block);
  const user = userEvent.setup();
  expect(a.node("main.running").querySelector(".sf-agent-meter")?.getAttribute("aria-valuenow")).toBe("78");
  await user.click(a.node("main.running").querySelector(".sf-agent-row")!);
  expect(a.node("main.running").querySelector(".sf-agent-kids")?.hasAttribute("hidden")).toBe(true);
  expect(a.sent.at(-1)).toEqual({ verb: "e", body: { ev: "toggle", sf: "s1", id: "main.running", collapsed: true } });

  await user.click(c.node("dock.hud").querySelector(".sf-ck-pill")!);
  expect(c.node("dock.hud").classList.contains("open")).toBe(true);
  expect(c.sent.at(-1)).toEqual({ verb: "e", body: { ev: "activate", sf: "s1", id: "dock.hud", item: "hud" } });
  const count = c.sent.length;
  await user.click(c.node("main.reminder").querySelector(".sf-ck-rh")!);
  expect(c.node("main.reminder").textContent).toContain("Write the README");
  expect(c.sent).toHaveLength(count);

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
  await user.click(node("fold-tool").querySelector(".sf-tool-head")!);
  const head = node("fold-agent").querySelector<HTMLElement>(".sf-agent-row")!;
  head.focus();
  await user.keyboard("{Enter}");
  await user.click(node("todo-hud").querySelector(".sf-ck-pill")!);
  await user.click(node("todo-list").querySelector(".sf-ck-ph")!);
  await user.click(node("remind").querySelector(".sf-ck-rh")!);
  expect(node("todo-list").querySelector(".sf-ck-ph")?.getAttribute("aria-expanded")).toBe("false");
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
    { verb: "e", body: { ev: "action", id: "host", sf: "s1", act: "outer" } },
  ]);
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
