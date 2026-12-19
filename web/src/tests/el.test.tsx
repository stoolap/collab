// @vitest-environment jsdom
import { act, fireEvent } from "@testing-library/react";
import { expect, test } from "vitest";
import { mountTsp } from "../tsp";

const out = (verb: string, body: unknown) => ({ dir: "out" as const, verb, body });
type Tree = { id: string; k?: string; p?: Record<string, unknown>; c?: Tree[] };
const el = (id: string, p: Record<string, unknown>, c: Tree[] = []): Tree => ({ id, k: "el", p, c });
const box = (id: string, p: Record<string, unknown> = {}) => el(id, { tag: "input", type: "checkbox", ...p });
const radio = (id: string, p: Record<string, unknown> = {}) => el(id, { tag: "input", type: "radio", ...p });

function mount(nodes: Tree[], open: Record<string, unknown> = {}) {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Record<string, unknown>[] = [];
  const tsp = mountTsp(host, { send: message => { if (message.verb === "e") sent.push(message.body); } });
  let sequence = 0;
  const frame = (ops: unknown[]) => act(() => tsp.accept(out("f", { sf: "s", s: ++sequence, ops })));
  act(() => tsp.accept(out("o", { id: "s", ...open })));
  frame([["add", "main", "s", null, { id: "main", k: "col", c: nodes }]]);
  const node = (id: string) => host.firstElementChild!.shadowRoot!.querySelector<HTMLElement>(`[data-id="${id}"]`)!;
  const click = (id: string) => act(() => { fireEvent.click(node(id)); });
  const checked = (id: string) => node(id).getAttribute("aria-checked");
  const changes = () => sent.filter(e => e.ev === "change").map(e => `${String(e.id)}=${String(e.checked)}`);
  const done = () => { act(() => tsp.dispose()); host.remove(); };
  return { sent, frame, node, click, checked, changes, done };
}

test("an el draws only documented tags, attributes and classes, and reports an unknown tag once per version", () => {
  const view = mount([
    el("doc", { tag: "article", class: "note sf sf-x cb cb-x keep", attrs: {
      "data-ok": "kept", "data-n": 2, "aria-hidden": true, role: "note", colspan: 2, "data-id": "x", "aria-label": "x", onclick: "alert(1)",
      style: "color:red", href: "https://example.invalid", "data-Bad": "x", "data-list": ["no"],
    }, text: "<b>text</b>" }, [el("doc.s", { tag: "strong", text: "child" })]),
    el("bad", { tag: "script", text: "alert(1)" }, [el("bad.c", { tag: "span", text: "kept" })]),
    el("field", { tag: "input", type: "text", text: "dropped" }),
    el("rule", { tag: "hr", text: "dropped" }),
    el("ok", { tag: "form" }),
  ]);
  const doc = view.node("doc");
  expect(doc.tagName).toBe("ARTICLE");
  expect(doc.className).toBe("cb cb-el note keep");
  expect([...doc.attributes].map(a => `${a.name}=${a.value}`).sort()).toEqual([
    "aria-hidden=true", "class=cb cb-el note keep", "colspan=2", "data-id=doc", "data-n=2", "data-ok=kept", "role=note"]);
  expect(doc.innerHTML).toBe('&lt;b&gt;text&lt;/b&gt;<strong class="cb cb-el" data-id="doc.s">child</strong>');
  expect(view.node("bad").tagName).toBe("DIV");
  expect(view.node("bad").textContent).toBe("alert(1)kept");
  expect(view.node("field").outerHTML).toBe('<div class="cb cb-el" data-id="field"></div>');
  expect(view.node("rule").outerHTML).toBe('<hr class="cb cb-el" data-id="rule">');
  expect(view.node("ok").tagName).toBe("DIV");
  const errors = () => view.sent.filter(e => e.ev === "error");
  expect(errors()).toEqual([
    { ev: "error", id: "bad", msg: "unknown el tag script", sf: "s" },
    { ev: "error", id: "field", msg: "unknown el tag input type text", sf: "s" },
  ]);
  // A frame that changes another node sends nothing; a change to the node sends it again.
  view.frame([["set", "doc", { text: "x" }]]);
  expect(errors()).toHaveLength(2);
  view.frame([["set", "bad", { text: "y" }], ["set", "field", { type: null }]]);
  expect(errors().slice(2).map(e => e.msg)).toEqual(["unknown el tag script", "unknown el tag input"]);
  view.done();
});

test("an unknown tag's error is protocol traffic: hidden, not listening or remounted, it goes once per version", () => {
  const view = mount([
    el("wrap", { tag: "div" }, [el("bad", { tag: "script" })]),
    el("hid", { tag: "marquee", hidden: true }),
  ], { listen: false });
  const errors = () => view.sent.filter(e => e.ev === "error").map(e => e.id);
  expect(errors()).toEqual(["bad", "hid"]);
  // A new parent tag draws a new element and remounts the child: its version is the same.
  view.frame([["set", "wrap", { tag: "section" }]]);
  expect(view.node("wrap").tagName).toBe("SECTION");
  expect(errors()).toEqual(["bad", "hid"]);
  view.frame([["set", "bad", { text: "x" }]]);
  expect(errors()).toEqual(["bad", "hid", "bad"]);
  view.done();
});

test("select and activate actions go as their own events with the form's values", () => {
  const view = mount([el("f", { tag: "form" }, [
    box("f.a", { name: "__proto__", checked: true }),
    el("f.pick", { tag: "span", text: "Pick", actions: { click: "select" } }),
    el("f.open", { tag: "span", text: "Open", actions: { click: "activate" } }),
  ])]);
  view.click("f.pick");
  view.click("f.open");
  // As JSON: a `__proto__` key is kept as data.
  expect(view.sent.map(e => JSON.stringify(e))).toEqual([
    '{"id":"f.pick","ev":"select","item":"f.pick","values":{"__proto__":true},"sf":"s"}',
    '{"id":"f.open","ev":"activate","item":"f.open","values":{"__proto__":true},"sf":"s"}',
  ]);
  view.done();
});

test("controls flip on a click, a label flips its first control, and disabled ones never flip", () => {
  const view = mount([
    el("l1", { tag: "label" }, [box("l1.a", { name: "a" }), el("l1.t", { tag: "span", text: "A" }), box("l1.b", { name: "b" })]),
    el("l2", { tag: "label" }, [box("l2.x", { disabled: true }), el("l2.t", { tag: "span", text: "X" }), box("l2.y")]),
    box("aria", { aria: "Own name" }),
  ]);
  view.click("l1.t");
  view.click("l1.b");
  view.click("l2.t");
  view.click("l2.x");
  expect(view.changes()).toEqual(["l1.a=true", "l1.b=true"]);
  const a = view.node("l1.a");
  expect([a.tagName, a.getAttribute("role"), a.hasAttribute("checked"), a.tabIndex, a.getAttribute("aria-labelledby")])
    .toEqual(["SPAN", "checkbox", true, -1, view.node("l1").id]);
  expect(view.node("l2.x").hasAttribute("disabled")).toBe(true);
  expect(view.node("l2.x").getAttribute("aria-disabled")).toBe("true");
  expect(view.node("aria").getAttribute("aria-labelledby")).toBeNull();
  expect(view.sent.find(e => e.id === "l1.a")).toEqual({ ev: "change", id: "l1.a", name: "a", value: "on", checked: true, sf: "s" });
  view.done();
});

test("a changed checked wins over a flip, other props keep it, and a key keeps it across a new id", () => {
  const view = mount([el("row", { tag: "div" }, [box("c", { key: "k" }), box("d")])]);
  view.click("c");
  view.click("d");
  view.frame([["set", "c", { class: "x" }], ["set", "d", { checked: false }]]);
  expect([view.checked("c"), view.checked("d")]).toEqual(["true", "true"]);
  view.frame([["set", "d", { checked: true }]]);
  view.click("d");
  expect(view.checked("d")).toBe("false");
  // The same key under the same parent keeps the flip; the program's checked did not change.
  view.frame([["del", "c"], ["add", "c2", "row", null, box("c2", { key: "k" })]]);
  expect(view.checked("c2")).toBe("true");
  view.frame([["set", "c2", { checked: true }]]);
  view.click("c2");
  view.frame([["set", "c2", { checked: false }]]);
  expect(view.checked("c2")).toBe("false");
  view.done();
});

test("radios: a group per form, nested forms apart, and a radio the program checks drops its group's flips", () => {
  const view = mount([
    el("f", { tag: "form" }, [radio("f.s", { name: "size", value: "s", checked: true }), radio("f.l", { name: "size", value: "l" }),
      el("f.in", { tag: "form" }, [radio("f.in.s", { name: "size", value: "inner", checked: true })])]),
    radio("out.a", { name: "size", value: "a" }), radio("out.b", { name: "size", value: "b", checked: true }),
    el("g", { tag: "form" }, [radio("g.x", { name: "size", value: "x" }), radio("g.y", { name: "size", value: "y" })]),
  ]);
  view.click("f.l");
  view.click("f.l");
  view.click("out.a");
  expect([view.checked("f.s"), view.checked("f.l"), view.checked("f.in.s"), view.checked("out.b")]).toEqual(["false", "true", "true", "false"]);
  expect(view.sent.map(e => [e.id, e.values])).toEqual([["f.l", { size: "l" }], ["out.a", undefined]]);
  view.click("g.x");
  view.click("g.y");
  view.frame([["set", "g.x", { checked: true }]]);
  expect([view.checked("g.x"), view.checked("g.y")]).toEqual(["true", "false"]);
  view.done();
});

test("form values: by name in document order, disabled and nameless controls left out, on action, select and change", () => {
  const view = mount([el("f", { tag: "form" }, [
    radio("small", { name: "size", value: "s" }), box("n", { name: "notify", checked: true }),
    box("t.a", { name: "tags", value: "a", checked: true }), box("t.b", { name: "tags", value: "b" }),
    box("off", { name: "off", checked: true, disabled: true }), box("anon", { checked: true }),
    { id: "files", k: "list", c: [{ id: "files.a", k: "item", p: { label: "a" } }] },
    el("go", { tag: "button", text: "Go", actions: { click: "submit" } }),
  ]), el("out", { tag: "button", text: "Out", actions: { click: "out" } })]);
  view.click("go");
  view.click("t.b");
  view.click("files.a");
  view.click("out");
  expect(view.sent.map(e => [e.ev, e.values])).toEqual([
    ["action", { size: null, notify: true, tags: ["a"] }],
    ["change", { size: null, notify: true, tags: ["a", "b"] }],
    ["select", { size: null, notify: true, tags: ["a", "b"] }],
    ["action", undefined],
  ]);
  expect(view.node("go").getAttribute("type")).toBe("button");
  view.done();
});

test("controls of a surface that does not listen stay as drawn and send nothing", () => {
  const view = mount([box("c")], { listen: false });
  view.click("c");
  expect([view.checked("c"), view.sent]).toEqual(["false", []]);
  view.done();
});
