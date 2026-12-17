// @vitest-environment jsdom
import { act, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { mountTsp, type NodeView } from "../tsp";

const out = (verb: string, body: unknown) => ({ dir: "out" as const, verb, body });
const add = (id: string, parent: string, k: string, p = {}, c: unknown[] = []) => ["add", id, parent, null, { id, k, p, c }];

test("the surface takes its regions, theme and implemented kinds from the same entry", () => {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: unknown[] = [];
  const tsp = mountTsp(host, { send: message => sent.push(message) });
  act(() => {
    tsp.accept(out("q", { q: "hello", v: [1], app: "notes" }));
    tsp.accept(out("o", { id: "surface", font: "sans", role: "notes.session" }));
    tsp.accept(out("f", { sf: "surface", s: 1, ops: [
      add("main", "surface", "col", { gap: "lg", role: "feed" }, [
        { id: "a", k: "row", p: { align: "end", gap: "xs", grow: 1, min: { w: "10ch" }, basis: "content", aria: "Readings" } },
        { id: "b", k: "todo", c: [{ id: "inside", k: "empty", p: { title: "No notes" } }] },
      ]),
      add("dock", "surface", "col", {}, [{ id: "foot", k: "rule", p: { label: "Dock" } }]),
      add("layer", "surface", "col", {}, [{ id: "notice", k: "card", p: { icon: "bell", head: "Layer" } }]),
    ] }));
    tsp.theme(true);
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  expect(sent[0]).toMatchObject({ verb: "r", body: { kinds: expect.arrayContaining(["col", "row", "section", "card", "rule", "spacer", "empty", "split", "scroll", "button", "buttons", "list", "item", "field", "editor", "input"]) } });
  expect(shadow.querySelector(".sf-main")?.outerHTML).toContain('class="sf-region sf-main sf-sans"');
  expect(shadow.querySelector(".sf-main")?.outerHTML).not.toContain("gap-lg");
  expect(shadow.querySelector(".sf-main")?.outerHTML).toContain('data-role="feed"');
  expect(shadow.querySelector(".sf-main")?.outerHTML).toContain('data-surface="notes.session"');
  expect(shadow.querySelector(".sf-main")?.outerHTML).toContain('data-app="notes"');
  expect(shadow.querySelector<HTMLElement>(".sf-row.al-end.gap-xs")?.style.flexShrink).toBe("0");
  expect(shadow.querySelector(".sf-unsupported")?.textContent).toBe("Unsupported: todo◇No notes");
  expect(shadow.querySelector(".sf-dock .sf-rule")?.textContent).toBe("Dock");
  expect(shadow.querySelector('.sf-layer .sf-card-head > .sf-card-ic[aria-hidden="true"] > svg.ico')).not.toBeNull();
  expect(shadow.querySelector(".sf-surface")?.getAttribute("data-theme")).toBe("dark");
  act(() => tsp.dispose());
  host.remove();
});

test("a selection read redraws only the previous and next selected items", () => {
  const host = document.createElement("main");
  const draws: string[] = [];
  function Option({ node, attrs, useNodeValue }: NodeView) {
    const selected = useNodeValue(node.parent, parent => parent?.props.selected === node.id);
    draws.push(node.id);
    return <div {...attrs} role="option" aria-selected={selected} />;
  }
  const tsp = mountTsp(host, { send: () => {}, renderers: {
    list: { View: ({ attrs, children }) => <div {...attrs} role="listbox">{children}</div>, props: ["selected"] },
    item: { View: Option, props: [] },
  } });
  const frame = (s: number, ops: unknown[]) => act(() => tsp.accept(out("f", { sf: "s", s, ops })));
  act(() => tsp.accept(out("o", { id: "s" })));
  frame(1, [add("main", "s", "col", {}, [
    { id: "list", k: "list", p: { selected: "a" }, c: ["a", "b", "c"].map(id => ({ id, k: "item" })) },
  ])]);
  const shadow = host.firstElementChild!.shadowRoot!;
  const selected = () => shadow.querySelector('[aria-selected="true"]')?.getAttribute("data-id");
  expect(selected()).toBe("a");
  draws.length = 0;
  frame(2, [["set", "list", { selected: "b" }]]);
  expect(draws.sort()).toEqual(["a", "b"]);
  expect(selected()).toBe("b");
  act(() => tsp.dispose());
});

test("a toggle card flips once from its body or head without taking a child's own action", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: unknown[] = [];
  const tsp = mountTsp(host, { send: msg => sent.push(msg.body) });
  act(() => {
    tsp.accept(out("o", { id: "s" }));
    tsp.accept(out("f", { sf: "s", s: 1, ops: [add("main", "s", "col", {}, [
      { id: "card", k: "card", p: { head: "Build", collapsible: true, key: "build", actions: { click: "toggle" } }, c: [
        { id: "retry", k: "rule", p: { label: "Retry", actions: { click: "retry" } } },
      ] },
    ])] }));
  });
  const shadow = host.firstElementChild!.shadowRoot!;
  const user = userEvent.setup();
  await user.click(shadow.querySelector(".sf-card-body")!);
  await user.click(shadow.querySelector(".sf-card-head")!);
  await user.click(shadow.querySelector('[data-id="retry"]')!);
  expect(sent).toEqual([
    { ev: "toggle", id: "card", collapsed: true, key: "build", sf: "s" },
    { ev: "toggle", id: "card", collapsed: false, key: "build", sf: "s" },
    { ev: "action", id: "retry", act: "retry", sf: "s" },
  ]);
  act(() => tsp.dispose());
  host.remove();
});

test("only changed nodes redraw; moves update both parents and stale or repeated presses do not send", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: unknown[] = [];
  const draws: string[] = [];
  function Button({ node, attrs, press, emit }: NodeView) {
    draws.push(node.id);
    const action = (current: typeof node) => typeof current.props.act === "string" ? current.props.act : undefined;
    return <button {...attrs} {...press(action, act => emit({ ev: "action", act }))}>{String(node.props.text)}</button>;
  }
  const tsp = mountTsp(host, { send: msg => sent.push(msg), renderers: { sample: { View: Button, props: ["act", "text"] } } });
  const frame = (s: number, ops: unknown[]) => act(() => tsp.accept(out("f", { sf: "s", s, ops })));
  act(() => tsp.accept(out("o", { id: "s" })));
  frame(1, [add("main", "s", "col", {}, [
    { id: "left", k: "col", c: [{ id: "a", k: "sample", p: { text: "A", act: "a" } }] },
    { id: "right", k: "row", c: [{ id: "b", k: "sample", p: { text: "B", act: "b" } }] },
  ])]);
  const shadow = host.firstElementChild!.shadowRoot!;
  const button = (id: string) => shadow.querySelector<HTMLButtonElement>(`button[data-id="${id}"]`)!;
  const user = userEvent.setup();
  draws.length = 0;
  frame(2, [["text", "a", "append", " grows"]]);
  expect(draws).toEqual(["a"]);
  expect(button("a").textContent).toBe("A grows");
  await user.pointer({ keys: "[MouseLeft>]", target: button("a") });
  frame(3, [["set", "a", { act: "other" }]]);
  await user.pointer({ keys: "[/MouseLeft]", target: button("a") });
  expect(sent).toEqual([]);
  fireEvent.keyDown(button("a"), { key: "Enter" });
  frame(4, [["set", "a", { act: "changed-again" }]]);
  fireEvent.keyUp(button("a"), { key: "Enter" });
  expect(sent).toEqual([]);
  await user.dblClick(button("b"));
  expect(sent).toEqual([{ verb: "e", body: { ev: "action", id: "b", sf: "s", act: "b" } }]);
  await user.pointer({ keys: "[MouseLeft>]", target: button("b") });
  frame(5, [["del", "b"], add("b", "left", "sample", { text: "Replacement", act: "b" }), ["move", "a", "right", null]]);
  await user.pointer({ keys: "[/MouseLeft]", target: button("b") });
  expect(sent).toHaveLength(1);
  expect(shadow.querySelector('[data-id="right"] button')?.textContent).toBe("A grows");
  act(() => { tsp.accept(out("x", { id: "s" })); tsp.dispose(); });
  expect(host.children).toHaveLength(0);
  host.remove();
});
