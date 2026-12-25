// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, createEvent, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";
import { idle, type FieldFiles, type FileTarget } from "../tsp/input/fields";
import { encode, paste } from "../tsp/input/keys";
import { isPaneReport } from "./tsp-fixture";

const out = (verb: string, body: unknown) => ({ dir: "out" as const, verb, body });
const modes = { kitty: true, paste: true };
type Sent = { verb: string; body: Record<string, unknown> };

function mount(features: string[] = ["edit", "send"], fields: unknown[] = [], options: { keys?: { kitty?: boolean; paste?: boolean }; files?: FieldFiles } = {}) {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Sent[] = [];
  const tsp = mountTsp(host, { ...options, send: message => {
    if (message.verb === "r" || isPaneReport(message)) return;
    const { typed = last, ...rest } = message;
    last = typed;
    sent.push(rest as Sent);
  } });
  let sequence = 0, last = 0;
  // A frame has every input sent before it, unless the test says which one is its last.
  const frame = (ops: unknown[], typed: number | null = last) => act(() => tsp.accept(out("f", { sf: "s", s: ++sequence,
    ops: sequence === 1 ? ops : [...ops, ["set", "main", { typed }]] })));
  const typed = () => last;
  act(() => {
    tsp.accept(out("q", { q: "hello", v: [1], features }));
    tsp.accept(out("o", { id: "s" }));
  });
  frame([["add", "main", "s", null, { id: "main", k: "col", p: { typed: 0 }, c: fields }]]);
  const shadow = () => host.firstElementChild!.shadowRoot!;
  const node = (id: string) => shadow().querySelector<HTMLElement>(`[data-id="${id}"]`)!;
  // The key box that holds the keys: the text area, or the password input while a secret is focused.
  const ime = () => shadow().querySelector<HTMLTextAreaElement | HTMLInputElement>(".cb-ime:not([hidden])")!;
  const key = (key: string, init: Partial<KeyboardEventInit> = {}) => {
    const target = ime();
    const event = createEvent.keyDown(target, { key, code: key.length === 1 ? `Key${key.toUpperCase()}` : key, ...init });
    act(() => { fireEvent(target, event); });
    return event.defaultPrevented;
  };
  // A typed key: its keydown, then the text area's input, as a browser types.
  const type = (text: string) => {
    for (const ch of text) {
      key(ch);
      act(() => { ime().value = ch; fireEvent.input(ime()); });
    }
  };
  const keys = () => sent.filter(m => m.verb === "k").map(m => m.body.data).join("");
  const events = () => sent.filter(m => m.verb === "e").map(m => m.body);
  const done = () => { act(() => tsp.dispose()); host.remove(); };
  return { tsp, sent, typed, frame, shadow, node, ime, key, type, keys, events, done };
}

const composer = { id: "draft", k: "editor", p: { text: "A draft in the dock, typed on", sendable: true } };
afterEach(() => vi.useRealTimers());

test("the caret inside a line is drawn in its whole character, however long", () => {
  // The last mark is two UTF-16 units: a cut at 64 units would divide it.
  const long = "a" + "\u0301".repeat(62) + "\u{1D165}";
  const view = mount(["edit"], [{ id: "draft", k: "editor", p: { text: `x${long}y`, cursor: 1 } }]);
  try {
    expect(view.node("draft").querySelector(".cb-caret-in > [data-o]")!.textContent).toBe(long);
    expect([...view.node("draft").querySelectorAll("[data-o]")].map(run => run.textContent)).toEqual(["x", long, "y"]);
  } finally { view.done(); }
});

test("Ctrl+X cuts a selection before it can reach a waiting permission", () => {
  const permission = { id: "ask", k: "tool", p: { status: "ask", permission: { member: "ann", request: "wants to run a command" } } };
  for (const waiting of [false, true]) {
    const view = mount(["edit"], [draft("draft"), ...(waiting ? [permission] : [])]);
    try {
      view.frame([["focus", "draft"]]);
      view.key("x", { ctrlKey: true });
      expect(view.keys()).toBe("\x1b[120;5u");
      view.frame([]);
      view.key("a", { ctrlKey: true });
      view.key("x", { ctrlKey: true });
      expect(view.keys()).toBe("\x1b[120;5u");
      expect(view.events().filter(event => event.ev === "edit")).toEqual([
        { ev: "edit", id: "draft", from: 0, to: 5, text: "", cursor: 0, len: 5, sf: "s" },
      ]);
      if (waiting) {
        const deny = view.node("ask").querySelector<HTMLButtonElement>("button[data-tip='Deny (Ctrl+X)']")!;
        act(() => deny.focus());
        expect(view.shadow().activeElement).toBe(deny);
        act(() => fireEvent.keyDown(deny, { key: "x", code: "KeyX", ctrlKey: true }));
        expect(view.keys()).toBe("\x1b[120;5u\x1b[120;5u");
      }
    } finally { view.done(); }
  }
});

test("keys and pastes are the bytes Tern writes to the pty", () => {
  for (const line of readFileSync("fixtures/keys.jsonl", "utf8").trim().split("\n")) {
    const c = JSON.parse(line);
    if (c.paste !== undefined) expect(paste(c.paste, modes)).toBe(c.data);
    else expect(encode({ key: c.key, code: c.code, shiftKey: !!c.shift, ctrlKey: !!c.ctrl, altKey: !!c.alt, metaKey: !!c.meta }, modes), line).toBe(c.data);
  }
  // Without kitty keys and bracketed paste: legacy xterm bytes, and still no control characters.
  const legacy = { kitty: false, paste: false };
  const k = (key: string, mods: Partial<Record<"shiftKey" | "ctrlKey" | "altKey" | "metaKey", boolean>> = {}) =>
    encode({ key, code: key.length === 1 ? `Key${key.toUpperCase()}` : key, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, ...mods }, legacy);
  expect([k("Escape"), k("c", { ctrlKey: true }), k("b", { altKey: true }), k("Tab", { shiftKey: true }), k("F1"), k("Enter", { shiftKey: true })])
    .toEqual(["\x1b", "\x03", "\x1bb", "\x1b[Z", "\x1bOP", "\r"]);
  expect(paste("a\x1b[201~b", legacy)).toBe("a[201~b");
});

test("editor and input draw Tern's DOM and state classes from the fixtures", () => {
  const view = mount([], []);
  view.done();
  for (const kind of ["editor", "input"]) {
    const host = document.createElement("main");
    document.body.append(host);
    const tsp = mountTsp(host, { send: () => undefined });
    act(() => { for (const m of parseRecording(readFileSync(`fixtures/kinds/${kind}.jsonl`, "utf8"))) if (m.dir === "out") tsp.accept(webReplayRoles(m)); });
    const shadow = host.firstElementChild!.shadowRoot!;
    const el = (id: string) => shadow.querySelector<HTMLElement>(`[data-id="${id}"]`)!;
    if (kind === "editor") {
      expect(el("main.empty").className).toBe("cb cb-editor empty");
      expect(el("main.empty").querySelector(".cb-ed-ph")!.textContent).toBe("Empty: the placeholder shows");
      expect(el("main.ghost").querySelector(".cb-ed-prompt")!.textContent).toBe("$ ");
      expect(el("main.ghost").querySelector(".cb-ed-text")!.textContent).toBe("$ git status --short");
      expect(el("main.ghost").querySelector(".cb-ed-ghost")!.textContent).toBe("tus --short");
      expect(el("main.select").querySelector(".cb-ed-sel")!.textContent).toBe("word");
      expect(el("main.code").className).toBe("cb cb-editor readonly code");
      expect(el("main.capped").className).toBe("cb cb-editor capped");
      expect(el("main.decor").querySelector(".cb-t-typo")!.textContent).toBe("typo");
      expect(el("main.decor").querySelector(".cb-ed-virt")!.textContent).toBe("  1 problem");
      expect(el("dock.composer").className).toBe("cb cb-editor focused capped");
      expect(el("dock.composer").dataset.variant).toBe("field");
      // The focused composer is read from the text area that holds the keys, not a second time from its box.
      expect(el("dock.composer").getAttribute("role")).toBeNull();
      expect(el("main.empty").getAttribute("role")).toBe("textbox");
      const ime = shadow.querySelector(".cb-ime:not([hidden])")!;
      expect(ime.getAttribute("aria-label")).toBe("Message");
      expect(shadow.getElementById(ime.getAttribute("aria-describedby")!)!.textContent).toBe("A draft in the dock, typed on");
      expect(el("dock.composer").textContent).toBe("A draft in the dock, typed on");
    } else {
      expect(el("main.empty").getAttribute("aria-label")).toBe("Search members");
      expect(el("main.empty").getAttribute("aria-multiline")).toBe("false");
      expect(el("main.picked").querySelector(".cb-ed-sel")!.textContent).toBe("select all of this");
      expect(el("main.mono").className).toBe("cb cb-input readonly nowrap mono");
      expect(el("main.masked").querySelector(".cb-in-suf")!.textContent).toBe("10 characters");
    }
    act(() => tsp.dispose());
    host.remove();
  }
});

test("a secret's text is never in the DOM, its attributes or the text area", () => {
  const view = mount(["edit"], [{ id: "token", k: "input", p: { text: "hunter2🧪", secret: true, buttons: [{ act: "copy", icon: "copy" }] } }]);
  view.frame([["focus", "token"]]);
  const field = view.node("token");
  const all = [...view.shadow().querySelectorAll<HTMLTextAreaElement | HTMLInputElement>(".cb-ime")];
  const everything = () => field.outerHTML + all.map(box => box.outerHTML + box.value).join("");
  expect(field.querySelector(".cb-ed-text")!.textContent).toBe("•".repeat("hunter2🧪".length));
  expect(everything()).not.toContain("hunter2");
  // The keys go to a password input, which a screen reader reads as dots, also while an IME composes.
  expect(view.shadow().activeElement).toBe(view.ime());
  expect(view.ime()).toMatchObject({ type: "password" });
  expect(all.filter(box => !box.hidden)).toEqual([view.ime()]);
  // A screen reader finds the focused secret by its name and reads none of its text, not even its dots.
  expect(view.ime().getAttribute("aria-label")).toBe("Password");
  expect(view.ime().hasAttribute("aria-describedby")).toBe(false);
  view.type("abc");
  expect(field.querySelector(".cb-ed-text")!.textContent).toBe("•".repeat("hunter2🧪abc".length));
  expect(everything()).not.toContain("abc");
  view.frame([["set", "token", { text: "hunter2🧪", cursor: 9 }]]);
  // The eye shows the text, locally; a change of `reveal` owns it again.
  act(() => fireEvent.click(field.querySelector(".cb-in-eye")!));
  expect(field.className).toContain("revealed");
  expect(field.querySelector(".cb-ed-text")!.textContent).toContain("hunter2");
  view.frame([["set", "token", { reveal: false }]]);
  expect(everything()).not.toContain("hunter2");
  expect(view.events()).toEqual([]);
  view.done();
});

test("the text area that holds the keys is the focused field a screen reader finds, once", () => {
  const view = mount(["edit"], [
    { id: "draft", k: "editor", p: { text: "", placeholder: "Message the group", aria: "Message" } },
    { id: "search", k: "input", p: { text: "lu", placeholder: "Search members", readonly: true } },
  ]);
  const ime = view.ime();
  const named = () => Object.fromEntries(["aria-hidden", "aria-label", "aria-placeholder", "aria-multiline", "aria-readonly"]
    .map(name => [name, view.ime().getAttribute(name)]));
  // The text a screen reader reads from the description: its parts hidden from it are left out.
  const read = () => {
    const text = view.shadow().getElementById(view.ime().getAttribute("aria-describedby") ?? "")?.cloneNode(true) as HTMLElement | undefined;
    text?.querySelectorAll('[aria-hidden="true"]').forEach(el => el.remove());
    return text?.textContent;
  };
  const boxes = () => [...view.shadow().querySelectorAll('[role="textbox"]')].map(el => (el as HTMLElement).dataset.id);
  // Keys that wait for shortcuts still go to a named field.
  expect(named()).toEqual({ "aria-hidden": null, "aria-label": "Program keys", "aria-placeholder": null, "aria-multiline": null, "aria-readonly": null });
  expect(boxes()).toEqual(["draft", "search"]);
  view.frame([["focus", "draft"]]);
  expect(named()).toEqual({ "aria-hidden": null, "aria-label": "Message", "aria-placeholder": "Message the group", "aria-multiline": "true", "aria-readonly": null });
  // The placeholder is the field's placeholder, not its text.
  expect(read()).toBe("");
  expect(boxes()).toEqual(["search"]);
  view.type("Hi");
  view.frame([["set", "draft", { text: "Hi", cursor: 2 }]]);
  expect(read()).toBe("Hi");
  view.frame([["focus", "search"]]);
  // A readonly input's program may mask its text: its keys go to the password box, which reads its drawn text.
  expect(view.ime()).toMatchObject({ type: "password" });
  expect(ime.getAttribute("aria-describedby")).toBeNull();
  expect(named()).toEqual({ "aria-hidden": null, "aria-label": "Search members", "aria-placeholder": "Search members", "aria-multiline": "false", "aria-readonly": "true" });
  expect(read()).toBe("lu");
  expect(boxes()).toEqual(["draft"]);
  view.frame([["del", "search"]]);
  expect(named()["aria-label"]).toBe("Program keys");
  expect(ime.hasAttribute("aria-describedby")).toBe(false);
  expect(boxes()).toEqual(["draft"]);
  view.done();
});

test("a picker's search names the key box while it shows, then the focused composer does again", () => {
  const view = mount(["edit"], [{ id: "draft", k: "editor", p: { text: "", aria: "Message" } }]);
  view.frame([["focus", "draft"]]);
  const ime = view.ime();
  const read = () => view.shadow().getElementById(ime.getAttribute("aria-describedby") ?? "")?.textContent;
  view.frame([["add", "pick", "main", "draft", { id: "pick", k: "picker", p: { title: "Model", noun: "models", query: "gp", items: [] } }]]);
  expect([ime.getAttribute("aria-label"), ime.getAttribute("aria-multiline"), read()]).toEqual(["Search models", "false", "gp"]);
  view.type("t");
  expect(view.keys()).toBe("t");
  view.frame([["set", "pick", { query: "gpt" }]]);
  expect(read()).toBe("gpt");
  view.frame([["del", "pick"]]);
  expect([ime.getAttribute("aria-label"), ime.getAttribute("aria-multiline")]).toEqual(["Message", "true"]);
  expect(view.shadow().activeElement).toBe(ime);
  view.done();
});

const drawnText = (field: HTMLElement) => field.querySelector(".cb-ed-text")!.textContent;
const draft = (text: string, props = {}) => ({ id: "draft", k: "editor", p: { text, cursor: text.length, sendable: true, ...props } });

test("typed text goes to the program and draws in the field until a frame has it", () => {
  const view = mount(["edit"], [draft("Hi ")]);
  view.frame([["focus", "draft"]]);
  expect(view.shadow().activeElement).toBe(view.ime());
  view.type("ab");
  view.key("Backspace");
  view.type("ğ🧪");
  expect(view.keys()).toBe("ab\x7fğ🧪");
  const drawn = () => drawnText(view.node("draft"));
  expect(drawn()).toBe("Hi ağ🧪");
  // A frame with none of the keys, then one with the first four, then all: the drawn text stays.
  view.frame([["set", "draft", { placeholder: "x" }]], 0);
  expect(drawn()).toBe("Hi ağ🧪");
  view.frame([["set", "draft", { text: "Hi ağ", cursor: 5 }]], 4);
  expect(drawn()).toBe("Hi ağ🧪");
  view.frame([["set", "draft", { text: "Hi ağ🧪", cursor: 7 }]]);
  expect(drawn()).toBe("Hi ağ🧪");
  // The program took a key for something else: the frame that has the key says so.
  view.type("z");
  expect(drawn()).toBe("Hi ağ🧪z");
  view.frame([]);
  expect(drawn()).toBe("Hi ağ🧪");
  view.done();
});

test("a Backspace that goes past the typed letters takes the frame's own, not the typed ones only", () => {
  const view = mount(["edit"], [draft("")]);
  view.frame([["focus", "draft"]]);
  view.type("word");
  view.frame([["set", "draft", { text: "wo", cursor: 2 }]], 2);
  for (let i = 0; i < 3; i++) view.key("Backspace");
  expect(drawnText(view.node("draft"))).toBe("w");
  view.type("e");
  view.frame([["set", "draft", { text: "word", cursor: 4 }]], 4);
  expect(drawnText(view.node("draft"))).toBe("we");
  view.done();
});

test("Enter empties the field at once, and the next letters start a new text", () => {
  const view = mount(["edit"], [draft("")]);
  view.frame([["focus", "draft"]]);
  const drawn = () => drawnText(view.node("draft"));
  view.type("one");
  view.key("Enter");
  expect(drawn()).toBe("");
  view.type("two");
  expect(drawn()).toBe("two");
  // The frames come late: with the first text whole, after the send, and with the second one.
  view.frame([["set", "draft", { text: "one", cursor: 3 }]], 3);
  expect(drawn()).toBe("two");
  view.frame([["set", "draft", { text: "", cursor: 0 }]], 4);
  expect(drawn()).toBe("two");
  // A text that the program did not take comes back with its frame.
  view.key("Enter");
  expect(drawn()).toBe("");
  view.frame([["set", "draft", { text: "two", cursor: 3 }]]);
  expect(drawn()).toBe("two");
  view.done();
});

test("a caret move is measured on the letters typed since the frame, and the next text goes there", () => {
  const view = mount(["edit"], [draft("")]);
  view.frame([["focus", "draft"]]);
  view.type("abc");
  view.key("ArrowLeft");
  view.type("x");
  expect(drawnText(view.node("draft"))).toBe("abxc");
  // jsdom lays nothing out, so a double click's word is the measured edit here.
  view.key("a", { ctrlKey: true });
  view.type("n");
  expect(view.events()).toEqual([expect.objectContaining({ ev: "edit", from: 0, to: 4, text: "n", len: 4 })]);
  expect(drawnText(view.node("draft"))).toBe("n");
  view.done();
});

test("where only the program knows the result, the field waits for its frame", () => {
  const cases: [string, string, (view: ReturnType<typeof mount>) => void, string][] = [
    ["Tab", "he", view => { view.key("Tab"); }, "he"],
    ["a program's own key", "he", view => { view.key("r", { ctrlKey: true }); }, "he"],
    ["→ at the end", "he", view => { view.key("ArrowRight"); }, "he"],
    ["undo", "he", view => { view.key("z", { ctrlKey: true }); }, "he"],
    ["an emoji's word", "ok :)", view => { view.type(" "); }, "ok :)"],
    ["a reference", "see pr://1364", view => { view.key("Backspace"); }, "see pr://1364"],
    ["Enter on a listed name", "hi @an", view => { view.key("Enter"); }, "hi @an"],
    ["Enter on a listed command", "/rev", view => { view.key("Enter"); }, "/rev"],
  ];
  for (const [name, text, press, held] of cases) {
    const view = mount(["edit", "undo"], [draft(text)]);
    view.frame([["focus", "draft"]]);
    press(view);
    view.type("x");
    expect(drawnText(view.node("draft")), name).toBe(held);
    // The letter is on its way: the frame that has the first input draws it on the program's text.
    view.frame([["set", "draft", { text: "new ", cursor: 4 }]], view.typed() - 1);
    expect(drawnText(view.node("draft")), name).toBe("new x");
    view.done();
  }
});

test("a shell prefix typed while only the program knows the text waits, so the command never goes as a message", () => {
  for (const [name, text, sent] of [["the Enter sent it", "", "$ ls\r"], ["the Enter took a name", "hi @ann ", "$ls\r"]]) {
    const view = mount(["edit"], [draft("hi @an", { shellPrefix: "$ " })]);
    view.frame([["focus", "draft"]]);
    view.key("Enter");
    // A browser asks before it puts the `$` in the text area.
    let taken = false;
    act(() => { taken = !fireEvent(view.ime(), new InputEvent("beforeinput", { data: "$", inputType: "insertText", bubbles: true, cancelable: true })); });
    expect(taken).toBe(true);
    view.type("ls");
    view.key("Enter");
    expect(view.keys()).toBe("\r");
    view.frame([["set", "draft", { text, cursor: text.length }]]);
    expect(view.keys(), name).toBe(`\r${sent}`);
    view.done();
  }
});

test("what waits for the program goes to its own field or nowhere", () => {
  const cases: [string, unknown[]][] = [
    ["the focus moves", [["focus", "b"]]],
    ["the focus goes away and comes back in one frame", [["focus", "b"], ["focus", "draft"]]],
    ["the field goes", [["del", "draft"]]],
    ["another node takes its ID and the focus", [["del", "draft"], ["add", "draft", "main", "b", draft("", { shellPrefix: "$ " })], ["focus", "draft"]]],
    ["the field takes no more text", [["set", "draft", { readonly: true }]]],
  ];
  for (const [name, ops] of cases) {
    const view = mount(["edit"], [draft("hi @an", { shellPrefix: "$ " }), { ...draft("", { shellPrefix: "$ " }), id: "b" }]);
    view.frame([["focus", "draft"]]);
    view.key("Enter");
    act(() => { fireEvent(view.ime(), new InputEvent("beforeinput", { data: "$", inputType: "insertText", bubbles: true, cancelable: true })); });
    view.type("ls");
    view.key("Enter");
    view.frame(ops);
    view.frame([]);
    expect([view.keys(), view.events()], name).toEqual(["\r", []]);
    view.done();
  }
});

test("what waits in the composer does not go to a sheet that the frame puts over it", () => {
  const view = besideComposer({ text: "abc", cursor: 3 }, ["edit", "send", "undo"]);
  view.key("z", { ctrlKey: true });
  view.type("x");
  view.key("Enter");
  view.frame([["add", "modal", "layer", null, { id: "modal", k: "overlay", p: { head: "Modal", modal: true } }]]);
  expect([view.keys(), view.events().map(event => event.ev)]).toEqual(["", ["undo"]]);
  view.done();
});

test("a secret's waiting text goes when the field stops being one", () => {
  const search = (id: string, p = {}) => ({ id, k: "input", p: { text: "abc", cursor: 3, role: "collab.view.inbox.search", ...p } });
  const view = mount(["edit", "undo"], [search("a", { secret: true })]);
  view.frame([["focus", "a"]]);
  view.key("z", { ctrlKey: true });
  view.type("pw");
  view.frame([["set", "a", { secret: null }]]);
  expect([view.keys(), view.events().map(event => event.ev)]).toEqual(["", ["undo"]]);
  view.done();
});

test("text typed after a click on another field waits for that field, and goes nowhere if the program keeps the focus", () => {
  const search = (id: string) => ({ id, k: "input", p: { text: "", role: "collab.view.inbox.search" } });
  for (const [ops, edits] of [[[["focus", "b"]], [["b", "x"], ["b", "y"]]], [[], []]] as [unknown[], string[][]][]) {
    const view = mount(["edit"], [search("a"), search("b")]);
    view.frame([["focus", "a"]]);
    act(() => { fireEvent.pointerDown(view.node("b"), { button: 0 }); });
    view.type("xy");
    expect(view.events().map(event => event.ev)).toEqual(["focus"]);
    view.frame(ops);
    expect(view.events().slice(1).map(event => [event.id, event.text])).toEqual(edits);
    view.done();
  }
});

test("a program that sends no number gets the same keys, and only its frames are drawn", () => {
  const view = mount(["edit"], [draft("Hi")]);
  view.frame([["focus", "draft"], ["set", "main", { typed: null }]], null);
  view.type("a");
  expect(view.keys()).toBe("a");
  expect(view.typed()).toBe(0);
  expect(drawnText(view.node("draft"))).toBe("Hi");
  view.done();
});

test("the inputs a gone connection did not confirm are not drawn, nor is what is typed after", () => {
  const view = mount(["edit"], [draft("Hi")]);
  view.frame([["focus", "draft"]]);
  view.type("a");
  act(() => view.tsp.end());
  view.type("b");
  expect(drawnText(view.node("draft"))).toBe("Hi");
  view.done();
});

test("beside a side sheet, the keys after an undo wait for its frame, in their order", () => {
  const view = besideComposer({ text: "abc", cursor: 3 }, ["edit", "send", "undo"]);
  view.key("z", { ctrlKey: true });
  view.type("x");
  view.key("Backspace");
  view.type("y");
  view.key("Enter");
  expect(view.events().map(event => event.ev)).toEqual(["undo"]);
  view.frame([["set", "ed", { text: "ab", cursor: 2 }]]);
  expect(view.edits()).toEqual([[2, 2, "x", 3, 2], [2, 3, "", 2, 3], [2, 2, "y", 3, 2]]);
  expect(view.events().at(-1)).toEqual(expect.objectContaining({ ev: "send", text: "aby" }));
  view.done();
});

test("typed text belongs to its field and goes with the node, the node's ID reused or its secret changed", () => {
  const field = (id: string, p = {}) => ({ id, k: "input", p: { text: "", ...p } });
  const view = mount(["edit"], [field("a", { secret: true }), field("b")]);
  const drawn = (id: string) => drawnText(view.node(id));
  view.frame([["focus", "a"]]);
  view.type("pw");
  view.frame([["focus", "b"]], 0);
  view.type("x");
  expect([drawn("a"), drawn("b")]).toEqual(["••", "x"]);
  // a goes and comes back as a plain input with its ID: the secret's text is not drawn.
  view.frame([["del", "a"], ["add", "a", "main", "b", field("a")], ["focus", "a"]], 0);
  expect(drawn("a")).toBe("");
  expect(view.node("a").outerHTML).not.toContain("pw");
  // A field that stops being a secret drops what was typed while it was one.
  view.frame([["set", "a", { secret: true }]]);
  view.type("s");
  expect(drawn("a")).toBe("•");
  view.frame([["set", "a", { secret: null }]], view.typed() - 1);
  expect(drawn("a")).toBe("");
  expect(JSON.stringify(view.events())).not.toContain("pw");
  view.done();
});

test("IME text belongs to the field and secret it started in: a change of either ends it, and its late commit goes nowhere", () => {
  const view = mount(["edit"], [{ id: "t", k: "input", p: { text: "", secret: true } }, { id: "b", k: "input", p: { text: "" } }]);
  const compose = (text: string) => act(() => {
    fireEvent.compositionStart(view.ime());
    fireEvent.compositionUpdate(view.ime(), { data: text });
  });
  const commit = (text: string) => act(() => { fireEvent.compositionEnd(view.ime(), { data: text }); });
  const preedit = (id: string) => view.node(id).querySelector(".cb-ed-preedit")?.textContent;
  const leaked = () => view.shadow().innerHTML.includes("gizli") || view.keys().includes("gizli") || JSON.stringify(view.events()).includes("gizli");
  view.frame([["focus", "t"]]);
  // The secret stops being one while it composes.
  compose("gizli");
  expect(preedit("t")).toBe("•••••");
  view.frame([["set", "t", { secret: null }]]);
  expect(preedit("t")).toBeUndefined();
  commit("gizli");
  // Its ID comes back as another node while it composes.
  view.frame([["set", "t", { secret: true }]]);
  compose("gizli");
  view.frame([["del", "t"], ["add", "t", "main", "b", { id: "t", k: "input", p: { text: "" } }], ["focus", "t"]]);
  commit("gizli");
  // The focus moves while it composes.
  view.frame([["set", "t", { secret: true }]]);
  compose("gizli");
  view.frame([["focus", "b"]]);
  expect(preedit("t")).toBeUndefined();
  commit("gizli");
  expect(leaked()).toBe(false);
  // A composition that stays in its field commits there.
  compose("açık");
  commit("açık");
  expect(view.keys()).toBe("açık");
  view.done();
});

test("a dead key's letter goes once when it ends a composition that never started, as in WebKitGTK", () => {
  const view = mount(["edit"], [composer, { id: "key", k: "input", p: { text: "", secret: true } }]);
  // The events that WebKitGTK 2.52 sends for a dead key and its letter.
  const deadKey = (text: string) => act(() => {
    const box = view.ime();
    fireEvent.keyDown(box, { key: "Unidentified", keyCode: 229 });
    fireEvent(box, new InputEvent("beforeinput", { data: text, inputType: "insertFromComposition", isComposing: true, bubbles: true, cancelable: true }));
    box.value += text;
    fireEvent(box, new InputEvent("input", { data: text, inputType: "insertFromComposition", isComposing: true, bubbles: true }));
    fireEvent.compositionEnd(box, { data: text });
    fireEvent.keyUp(box, { key: "e" });
  });
  view.frame([["focus", "draft"]]);
  view.type("a");
  deadKey("é");
  view.type("b");
  expect(view.keys()).toBe("aéb");
  view.frame([["focus", "key"]]);
  deadKey("ü");
  expect(view.keys()).toBe("aébü");
  view.done();
});

test("WebKitGTK's own end with an IME's text goes once, and nowhere when the composition lost its field", () => {
  const view = mount(["edit"], [{ id: "t", k: "input", p: { text: "", secret: true } }, composer]);
  const compose = () => act(() => {
    fireEvent.compositionStart(view.ime());
    fireEvent.compositionUpdate(view.ime(), { data: "gizl" });
  });
  // An empty end first, then the text in an end that no start came before, then the release of the key.
  const commit = (text: string) => act(() => {
    fireEvent.compositionEnd(view.ime(), { data: "" });
    fireEvent.compositionEnd(view.ime(), { data: text });
    fireEvent.keyUp(view.ime(), { key: " " });
  });
  view.frame([["focus", "draft"]]);
  compose();
  commit("açık");
  expect(view.keys()).toBe("açık");
  view.frame([["focus", "t"]]);
  compose();
  view.frame([["focus", "draft"]]);
  commit("gizli");
  expect(view.keys()).toBe("açık");
  act(() => { fireEvent.compositionEnd(view.ime(), { data: "é" }); });
  expect(view.keys()).toBe("açıké");
  view.done();
});

test.each([["password box", true], ["text box", false]])("a late end with the text of a field in the %s goes nowhere after the focus moves", (_, secret) => {
  const view = mount(["edit"], [{ id: "t", k: "input", p: { text: "", ...(secret && { secret }) } }, composer]);
  const key = (box: HTMLElement) => fireEvent.keyDown(box, { key: "Unidentified", keyCode: 229 });
  const end = (box: HTMLElement, data: string) => fireEvent.compositionEnd(box, { data });
  const from = (run: (old: HTMLElement) => void) => {
    view.frame([["focus", "t"]]);
    const old = view.ime();
    act(() => run(old));
    view.frame([["focus", "draft"]]);
    expect(view.ime() === old).toBe(!secret);
    return old;
  };
  const composition = (old: HTMLElement) => {
    key(old);
    fireEvent.compositionStart(old);
    fireEvent.compositionUpdate(old, { data: "gizl" });
    end(old, "");
  };
  // The focus moves between the empty end and the end with the text.
  let old = from(composition);
  act(() => { end(old, "gizli"); });
  // The key that commits comes after the move.
  act(() => { fireEvent.keyUp(view.ime(), { key: " " }); });
  old = from(composition);
  act(() => { key(view.ime()); end(old, "gizli"); });
  act(() => { fireEvent.keyUp(view.ime(), { key: " " }); });
  // The focus moves between a dead key's letter and its end.
  old = from(key);
  act(() => { end(old, "gizli"); });
  act(() => { fireEvent.keyUp(view.ime(), { key: "e" }); });
  if (secret) {
    // The release of the key comes first.
    act(() => { end(old, "gizli"); });
    // So does the next key, in the new field.
    act(() => { key(view.ime()); end(old, "gizli"); });
    act(() => { fireEvent.keyUp(view.ime(), { key: "e" }); });
  }
  expect(view.keys()).toBe("");
  expect(JSON.stringify(view.events())).not.toContain("gizli");
  // The field that has the keys still gets a letter with no start, and an IME's text, once.
  act(() => { key(view.ime()); end(view.ime(), "é"); fireEvent.keyUp(view.ime(), { key: "e" }); });
  act(() => { composition(view.ime()); key(view.ime()); end(view.ime(), "açık"); });
  expect(view.keys()).toBe("éaçık");
  view.done();
});

test("a readonly input's IME text is composed in the password box and drawn as dots, as its program may mask it", () => {
  const view = mount(["edit"], [{ id: "key", k: "input", p: { text: "••••", readonly: true, mono: true, placeholder: "Enter or paste an API key" } }]);
  view.frame([["focus", "key"]]);
  expect(view.ime()).toMatchObject({ type: "password" });
  act(() => {
    fireEvent.compositionStart(view.ime());
    fireEvent.compositionUpdate(view.ime(), { data: "sk-gizli" });
  });
  expect(view.node("key").querySelector(".cb-ed-preedit")!.textContent).toBe("••••••••");
  expect(view.shadow().innerHTML).not.toContain("gizli");
  act(() => { fireEvent.compositionEnd(view.ime(), { data: "sk-gizli" }); });
  expect(view.keys()).toBe("sk-gizli");
  view.done();
});

test("AltGr text goes as text, and Ctrl+Alt as a key", () => {
  const view = mount(["edit"], [composer]);
  view.frame([["focus", "draft"]]);
  // Windows, Turkish Q: AltGr+Q is @, with Ctrl and Alt set.
  let kept = false;
  act(() => { kept = fireEvent.keyDown(view.ime(), { key: "@", code: "KeyQ", ctrlKey: true, altKey: true, modifierAltGraph: true }); });
  expect(kept).toBe(true);
  act(() => { view.ime().value = "@"; fireEvent.input(view.ime()); });
  view.key("q", { ctrlKey: true, altKey: true });
  expect(view.keys()).toBe("@" + encode({ key: "q", code: "KeyQ", shiftKey: false, ctrlKey: true, altKey: true, metaKey: false }, modes));
  view.done();
});

test("native editing sends Tern's edit events, measured against the text after the edits before", () => {
  const view = mount(["edit", "send"], [composer]);
  view.frame([["focus", "draft"]]);
  // As recorded in Tern 0.9.59: ⇧← twice and x, then Ctrl+A and ⌫, then ⇧← in the now empty text.
  view.key("ArrowLeft", { shiftKey: true });
  view.key("ArrowLeft", { shiftKey: true });
  view.type("x");
  view.key("a", { ctrlKey: true });
  view.key("Backspace");
  view.key("ArrowLeft", { shiftKey: true });
  view.key("ArrowLeft");
  const edit = (from: number, to: number, text: string, cursor: number, len: number) => ({ ev: "edit", id: "draft", from, to, text, cursor, len, sf: "s" });
  expect(view.events()).toEqual([edit(27, 29, "x", 28, 29), edit(0, 28, "", 0, 28)]);
  expect(view.keys()).toBe("\x1b[1;2D\x1b[D");
  // A frame with the program's text ends the model: ⇧← and → collapse to the end, Ctrl+X cuts.
  view.frame([["set", "draft", { text: "abc", cursor: 3 }]]);
  view.key("ArrowLeft", { shiftKey: true });
  expect(view.node("draft").querySelector(".cb-ed-sel")!.textContent).toBe("c");
  expect(view.node("draft").className).toContain("selecting");
  view.key("ArrowRight");
  view.key("ArrowLeft", { shiftKey: true, ctrlKey: true });
  view.key("x", { ctrlKey: true, code: "KeyX" });
  expect(view.events().slice(2)).toEqual([edit(3, 3, "", 3, 3), edit(0, 3, "", 0, 3)]);
  view.done();
});

test("undo, send and focus go as Tern's events, each only where Tern sends it", () => {
  const view = mount(["edit", "undo", "send"], [composer, { id: "other", k: "input", p: { text: "x" } }, { id: "ro", k: "editor", p: { text: "r", readonly: true } }]);
  view.frame([["focus", "draft"]]);
  view.key("z", { ctrlKey: true });
  expect(view.tsp.send("s", "draft", "ship it")).toBe(true);
  expect(view.tsp.send("s", "other", "no")).toBe(false);
  act(() => fireEvent.pointerDown(view.node("other"), { button: 0 }));
  act(() => fireEvent.pointerDown(view.node("ro"), { button: 0 }));
  expect(view.events()).toEqual([
    { ev: "undo", id: "draft", sf: "s" },
    { ev: "send", id: "draft", text: "ship it", sf: "s" },
    { ev: "focus", id: "other", sf: "s" },
  ]);
  view.done();
  // Without `undo` the key is the program's, and without `send` nothing is sent.
  const plain = mount(["edit"], [composer]);
  plain.frame([["focus", "draft"]]);
  plain.key("z", { ctrlKey: true });
  expect(plain.tsp.send("s", "draft", "x")).toBe(false);
  expect(plain.sent).toEqual([{ verb: "k", body: { data: "\x1b[122;5u" } }]);
  plain.done();
});

test("browser shortcuts bypass the program while editing and Ctrl commands keep their keys", () => {
  const mac = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
  const view = mount(["edit", "undo"], [composer]);
  try {
    const command = { metaKey: true };
    view.frame([["focus", "draft"]]);
    for (const key of ["r", "w", "q", "l", "t", "n", "1", "+", "-"]) expect(view.key(key, command), key).toBe(false);
    expect(view.key("i", { ...command, altKey: true })).toBe(false);
    for (let n = 1; n <= 12; n++) expect(view.key(`F${n}`)).toBe(false);
    expect(view.sent).toEqual([]);

    expect(view.key("ArrowUp", { ...command, shiftKey: true })).toBe(true);
    // The caret at the selection's start is drawn in its first character, a run of its own.
    expect([...view.node("draft").querySelectorAll(".cb-ed-sel")].map(run => run.textContent).join("")).toBe(composer.p.text);
    expect(view.key("a", command)).toBe(true);
    expect(view.key("c", command)).toBe(true);
    expect(view.key("v", command)).toBe(false);
    act(() => fireEvent.paste(view.ime(), { clipboardData: { getData: () => "paste" } }));
    expect(view.key("z", command)).toBe(true);
    expect(view.key("Backspace", command)).toBe(true);
    expect(view.key("t", { ctrlKey: true })).toBe(true);
    expect(view.key("r", { ctrlKey: true })).toBe(true);
    expect(view.events()).toEqual([
      { ev: "edit", id: "draft", from: 0, to: composer.p.text.length, text: "paste", cursor: 5, len: composer.p.text.length, sf: "s" },
      { ev: "undo", id: "draft", sf: "s" },
    ]);
    expect(view.keys()).toBe("\x1b[127;9u\x1b[116;5u\x1b[114;5u");
  } finally {
    view.done();
    mac.mockRestore();
  }
});

function menuClipboard(box: HTMLElement, type: string) {
  const event = new Event(type, { bubbles: true, cancelable: true, composed: true });
  const setData = vi.fn();
  Object.assign(event, { clipboardData: { setData } });
  act(() => { box.dispatchEvent(event); });
  return { canceled: event.defaultPrevented, setData };
}

test.each([false, true])("macOS Edit menu reaches the drawn composer (undo supported: %s)", undo => {
  const source = readFileSync(`${process.env.COLLAB_WEB_RUST_SRC ?? "../src"}/../desktop/pages/edit-menu.js`, "utf8");
  const menu = new Function("action", `(${source})(action)`);
  const mac = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
  const view = mount(["send", "edit", ...(undo ? ["undo"] : [])], [composer]);
  const expected = undo ? [{ ev: "undo", id: "draft", sf: "s" }] : [];
  const field = document.createElement("input");
  const previous = Object.getOwnPropertyDescriptor(document, "execCommand");
  const native = vi.fn();
  Object.defineProperty(document, "execCommand", { configurable: true, value: native });
  document.body.append(field);
  try {
    view.frame([["focus", "draft"]]);
    view.ime().focus();
    act(() => { menu("selectAll"); });
    expect(view.node("draft").querySelector(".cb-ed-sel")?.textContent).toBe(composer.p.text);
    act(() => { menu("undo"); menu("redo"); });
    expect(view.events()).toEqual(expected);
    // An older program declares no `undo` and gets nothing.
    expect(view.keys()).toBe(undo ? "\x1b[122;6u" : "");
    expect(view.ime().value).toBe(idle);
    view.frame([["set", "draft", { text: "" }]]);
    act(() => { menu("selectAll"); });
    expect(view.node("draft").querySelector(".cb-ed-sel")).toBeNull();
    expect(view.events()).toEqual(expected);
    expect(native).not.toHaveBeenCalled();

    field.focus();
    for (const action of ["selectAll", "undo", "redo"]) menu(action);
    expect(native.mock.calls).toEqual([["selectAll"], ["undo"], ["redo"]]);
    expect(view.events()).toEqual(expected);
  } finally {
    view.done();
    field.remove();
    if (previous) Object.defineProperty(document, "execCommand", previous);
    else Reflect.deleteProperty(document, "execCommand");
    mac.mockRestore();
  }
});

test.each(["copy", "cut"])("the Edit menu can %s a drawn selection without filling the key box", command => {
  const view = mount(["edit"], [{ id: "draft", k: "editor", p: { text: "abc" } }]);
  try {
    view.frame([["focus", "draft"]]);
    const box = view.ime();
    expect(menuClipboard(box, `before${command}`).canceled).toBe(false);
    expect(menuClipboard(box, command).setData).not.toHaveBeenCalled();
    expect(view.events()).toEqual([]);
    expect(view.node("draft").querySelector(".cb-ed-text")?.textContent).toBe("abc");
    view.key("ArrowLeft", { shiftKey: true });
    view.key("ArrowLeft", { shiftKey: true });
    expect(menuClipboard(box, `before${command}`).canceled).toBe(true);
    const copied = menuClipboard(box, command);
    expect(copied.canceled).toBe(true);
    expect(copied.setData.mock.calls).toEqual([["text/plain", "bc"]]);
    expect(view.events()).toEqual(command === "cut" ? [
      { ev: "edit", id: "draft", from: 1, to: 3, text: "", cursor: 1, len: 3, sf: "s" },
    ] : []);
    expect(box.value).toBe(idle);
  } finally {
    view.done();
  }
});

test.each(["copy", "cut"])("a %s event takes only dots from a secret", command => {
  const view = mount(["edit"], [{ id: "token", k: "input", p: { text: "secret", secret: true } }]);
  try {
    view.frame([["focus", "token"]]);
    const box = view.ime();
    view.key("ArrowLeft", { shiftKey: true });
    const copied = menuClipboard(box, command);
    expect(copied.setData.mock.calls).toEqual([["text/plain", "•"]]);
    expect(box.value).toBe("");
  } finally {
    view.done();
  }
});

test("Copy and Cut leave native fields and page selections to the browser", () => {
  const view = mount(["edit"], [{ id: "draft", k: "editor", p: { text: "abc" } }]);
  try {
    view.frame([["focus", "draft"]]);
    view.key("ArrowLeft", { shiftKey: true });
    const text = document.createElement("p");
    text.textContent = "page text";
    const field = document.createElement("textarea");
    field.value = "native field";
    view.shadow().querySelector(".cb-surface")!.append(text, field);
    field.focus();
    field.select();
    const range = document.createRange();
    range.selectNodeContents(text);
    document.getSelection()!.addRange(range);
    for (const [target, commands] of [[field, ["copy", "cut"]], [text, ["copy"]]] as const) {
      for (const command of commands) {
        expect(menuClipboard(target, `before${command}`).canceled).toBe(false);
        const copied = menuClipboard(target, command);
        expect(copied.canceled).toBe(false);
        expect(copied.setData).not.toHaveBeenCalled();
      }
    }
    expect(view.events()).toEqual([]);
  } finally {
    document.getSelection()!.removeAllRanges();
    view.done();
  }
});

test.each(["c", "x"])("one Ctrl+%s writes the selection only once and cancels the browser shortcut", key => {
  userEvent.setup();
  const write = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue();
  const view = mount(["edit"], [{ id: "draft", k: "editor", p: { text: "abc" } }]);
  try {
    view.frame([["focus", "draft"]]);
    view.key("ArrowLeft", { shiftKey: true });
    expect(view.key(key, { ctrlKey: true })).toBe(true);
    expect(write.mock.calls).toEqual([["c"]]);
    expect(view.events()).toHaveLength(key === "x" ? 1 : 0);
    expect(view.ime().value).toBe(idle);
  } finally {
    view.done();
    write.mockRestore();
  }
});

test.each([false, true])("the empty text area rests on a selection that no text has (touch: %s)", coarse => {
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: coarse && query === "(pointer: coarse)", addEventListener() {}, removeEventListener() {} }));
  const view = mount(["edit"], [{ id: "draft", k: "editor", p: { text: "" } }, { id: "token", k: "input", p: { text: "", secret: true } }]);
  try {
    view.frame([["focus", "draft"]]);
    const box = view.ime();
    // A touch keyboard gets the empty box.
    const rests = () => expect([box.value, box.selectionStart, box.selectionEnd]).toEqual(coarse ? ["", 0, 0] : [idle, 0, 1]);
    const input = (value: string) => act(() => { box.value = value; fireEvent.input(box); });
    rests();
    view.type("a ");
    rests();
    // An engine can put text beside the character, or delete it.
    if (!coarse) box.setSelectionRange(1, 1);
    fireEvent(box, new InputEvent("beforeinput", { data: "b", inputType: "insertText", bubbles: true }));
    input(coarse ? "b" : `${idle}b`);
    input("");
    rests();
    // Text that brings its own such character keeps it.
    for (const text of [`c${idle}d`, `${idle}e`, idle]) {
      fireEvent(box, new InputEvent("beforeinput", { data: text, inputType: "insertText", bubbles: true }));
      input(text);
      rests();
    }
    // An input that changed nothing sends nothing.
    fireEvent.input(box);
    rests();
    act(() => fireEvent.compositionStart(box, { data: box.value }));
    act(() => fireEvent.compositionEnd(box, { data: "か" }));
    rests();
    act(() => fireEvent.compositionStart(box, { data: box.value }));
    act(() => { box.value = ""; fireEvent.compositionEnd(box, { data: "" }); });
    rests();
    expect(view.keys()).toBe(`a bc${idle}d${idle}e${idle}か`);
    // The window gets the keys back: the same selection again is no change, so it goes away first.
    const steps: string[] = [];
    vi.spyOn(box, "setSelectionRange").mockImplementation((from, to) => { steps.push(`${from}-${to}`); });
    const select = box.select.bind(box);
    vi.spyOn(box, "select").mockImplementation(() => { steps.push("all"); vi.mocked(box.setSelectionRange).mockRestore(); select(); });
    act(() => { fireEvent.focus(box); });
    // jsdom's own `value` setter also moves the selection.
    expect([steps[0], steps.at(-1)]).toEqual(["0-0", coarse ? "0-0" : "all"]);
    vi.restoreAllMocks();
    rests();
    // The password box shows a dot for each character: it stays empty.
    view.frame([["focus", "token"]]);
    const secret = view.ime() as unknown as HTMLInputElement;
    expect(secret).toMatchObject({ type: "password", value: "" });
    act(() => { secret.value = `${idle}s`; fireEvent.input(secret); });
    expect(secret.value).toBe("");
    expect(view.keys().endsWith(`${idle}s`)).toBe(true);
    view.frame([["focus", "draft"]]);
    rests();
  } finally {
    view.done();
    vi.unstubAllGlobals();
  }
});

test("a paste and IME text go as text, a paste cannot end itself, and a selection takes both as one edit", () => {
  const view = mount(["edit"], [composer]);
  view.frame([["focus", "draft"]]);
  const pasteText = (text: string) => act(() => {
    const event = new Event("paste", { bubbles: true, cancelable: true, composed: true });
    Object.assign(event, { clipboardData: { getData: () => text } });
    view.ime().dispatchEvent(event);
  });
  pasteText("x\x1b[201~\x1b_tsp;e;{}\x1b\\");
  expect(view.keys()).toBe("\x1b[200~x[201~_tsp;e;{}\\\x1b[201~");
  act(() => fireEvent.compositionStart(view.ime()));
  act(() => fireEvent.compositionUpdate(view.ime(), { data: "か" }));
  expect(view.node("draft").querySelector(".cb-ed-preedit")!.textContent).toBe("か");
  act(() => fireEvent.compositionEnd(view.ime(), { data: "か" }));
  expect(view.node("draft").querySelector(".cb-ed-preedit")).toBeNull();
  expect(view.keys().endsWith("か")).toBe(true);
  view.key("ArrowLeft", { shiftKey: true });
  pasteText("ş");
  expect(view.events()).toEqual([{ ev: "edit", id: "draft", from: 45, to: 46, text: "ş", cursor: 46, len: 46, sf: "s" }]);
  view.done();
});

test("the composer takes typed text as an edit only while the surface shows it beside a side sheet", () => {
  const view = mount();
  view.frame([
    ["add", "dock", "s", null, { id: "dock", k: "col", c: [{ id: "ed", k: "editor", p: { text: "", sendable: true } }] }],
    ["add", "layer", "s", null, { id: "layer", k: "col", c: [{ id: "panel", k: "overlay", p: { side: "right", head: "Tasks" } }] }],
    ["focus", "ed"],
  ]);
  // Over the dock (no data-sheet), the keys are the program's, as in Tern.
  view.type("a");
  expect(view.keys()).toBe("a");
  expect(view.events()).toEqual([]);
  view.shadow().querySelector<HTMLElement>(".cb-surface")!.dataset.sheet = "beside";
  view.type("b");
  expect(view.keys()).toBe("a");
  expect(view.events()).toEqual([expect.objectContaining({ ev: "edit", id: "ed", text: "b" })]);
  // A modal over both covers the dock: the keys are the program's again.
  view.frame([["add", "modal", "layer", null, { id: "modal", k: "overlay", p: { head: "Modal", modal: true } }]]);
  view.type("c");
  expect(view.keys()).toBe("ac");
  expect(view.events()).toHaveLength(1);
  view.done();
});

function besideComposer(props: Record<string, unknown>, features?: string[]) {
  const view = mount(features);
  view.frame([
    ["add", "dock", "s", null, { id: "dock", k: "col", c: [{ id: "ed", k: "editor", p: { sendable: true, ...props } }] }],
    ["add", "layer", "s", null, { id: "layer", k: "col", c: [{ id: "panel", k: "overlay", p: { side: "right", head: "Tasks" } }] }],
    ["focus", "ed"],
  ]);
  view.shadow().querySelector<HTMLElement>(".cb-surface")!.dataset.sheet = "beside";
  const edits = () => view.events().filter(event => event.ev === "edit").map(({ from, to, text, cursor, len }) => [from, to, text, cursor, len]);
  return { ...view, edits };
}

test("a send the program did not take leaves the draft, and the next edits are measured on it", () => {
  const view = besideComposer({ text: "/review", cursor: 7 });
  view.key("Enter");
  expect(view.events()).toEqual([expect.objectContaining({ ev: "send", id: "ed", text: "/review" })]);
  view.frame([["set", "ed", { kept: 1 }]]);
  view.type(" 3");
  expect(view.edits()).toEqual([[7, 7, " ", 8, 7], [8, 8, "3", 9, 8]]);
  // A second refusal of the same draft counts again.
  view.frame([["set", "ed", { text: "/review 3", cursor: 9 }]]);
  view.key("Enter");
  view.frame([["set", "ed", { kept: 2 }]]);
  view.key("Backspace");
  expect(view.edits().at(-1)).toEqual([8, 9, "", 8, 9]);
  view.done();
});

test("text typed before the refusal arrives joins the kept draft, however the frames group it", () => {
  for (const together of [false, true]) {
    const view = besideComposer({ text: "/review", cursor: 7 });
    view.key("Enter");
    view.type("ab");
    expect(view.edits()).toEqual([[0, 0, "a", 1, 0], [1, 1, "b", 2, 1]]);
    view.frame([["set", "ed", together ? { kept: 1, text: "/reviewa", cursor: 8 } : { kept: 1 }]], together ? 2 : 1);
    expect(drawnText(view.node("ed"))).toBe("/reviewab");
    view.type("c");
    expect(view.edits().at(-1)).toEqual([9, 9, "c", 10, 9]);
    view.frame([["set", "ed", { text: "/reviewabc", cursor: 10 }]]);
    view.type("d");
    expect(view.edits().at(-1)).toEqual([10, 10, "d", 11, 10]);
    view.done();
  }
});

test("two sends before a frame keep the page in step, whichever of them the program did not take", () => {
  // Each frame has the number of the last input that it holds: the first send is 1, the second is 5.
  const cases: [string, [Record<string, unknown>, number][], string][] = [
    ["the first, its frame alone", [[{ kept: 1 }, 1]], ""],
    ["the first, then the joined text goes through", [[{ kept: 1 }, 1], [{ text: "", cursor: 0 }, 5]], ""],
    ["the first, both in one frame", [[{ kept: 1, text: "", cursor: 0 }, 5]], ""],
    ["the second", [[{ kept: 1, text: "pwd", cursor: 3 }, 5]], "pwd"],
    ["both, in one frame", [[{ kept: 2, text: "$ pwd", cursor: 5 }, 5]], "$ pwd"],
    ["both, in two frames", [[{ kept: 1 }, 1], [{ kept: 2, text: "$ pwd", cursor: 5 }, 5]], "$ pwd"],
  ];
  for (const [name, frames, draft] of cases) {
    const view = besideComposer({ text: "$ ", cursor: 2 });
    view.key("Enter");
    view.type("pwd");
    view.key("Enter");
    expect(view.events().filter(event => event.ev === "send").map(event => event.text)).toEqual(["$ ", "pwd"]);
    for (const [frame, typed] of frames) view.frame([["set", "ed", frame]], typed);
    // After the first frame alone, the second send still counts as taken.
    const at = draft.length;
    expect(drawnText(view.node("ed")), name).toBe(draft);
    view.type("x");
    expect(view.edits().at(-1), name).toEqual([at, at, "x", at + 1, at]);
    view.done();
  }
});

test("a send that goes through clears the draft before its frame, without a count or with an earlier one", () => {
  for (const earlier of [{}, { kept: 3 }]) {
    const view = besideComposer({ text: "hello", cursor: 5, ...earlier });
    view.key("Enter");
    view.type("a");
    view.frame([["set", "ed", { text: "", cursor: 0 }]], 1);
    view.type("b");
    expect(view.edits()).toEqual([[0, 0, "a", 1, 0], [1, 1, "b", 2, 1]]);
    view.done();
  }
});

function fileEdits(fields: unknown[] = []) {
  const add = vi.fn<(target: FileTarget, files: readonly File[]) => void>();
  const view = mount(["edit"], fields, { files: { accepts: () => true, add, wait: () => false } });
  const pasteImage = () => act(() => {
    fireEvent.paste(view.ime(), { clipboardData: { getData: () => "", files: [new File([], "attachment.png")] } });
  });
  return { ...view, add, pasteImage };
}

test("when the panel covers the focused draft, only its own reply editor accepts images", () => {
  const view = fileEdits();
  view.frame([
    ["add", "dock", "s", null, { id: "dock", k: "col", c: [{ id: "ed", k: "editor", p: { text: "draft" } }] }],
    ["add", "layer", "s", null, { id: "layer", k: "col", c: [{ id: "panel", k: "overlay", p: { side: "right", head: "Messages" },
      c: [{ id: "reply", k: "editor", p: { text: "hi" } }] }] }],
    ["focus", "ed"],
  ]);
  const surface = view.shadow().querySelector<HTMLElement>(".cb-surface")!;
  surface.dataset.sheet = "beside";
  view.pasteImage();
  const pending = view.add.mock.calls[0]![0];
  expect(pending.current()).toBe(true);
  delete surface.dataset.sheet;
  expect(pending.current()).toBe(false);
  expect(pending.insert("/attachment.png")).toBe(false);
  view.pasteImage();
  expect(view.add).toHaveBeenCalledTimes(1);
  expect(view.events()).toEqual([]);
  view.frame([["focus", "reply"]]);
  view.pasteImage();
  const reply = view.add.mock.calls[1]![0];
  expect(reply.current()).toBe(true);
  act(() => { expect(reply.insert("/attachment.png")).toBe(true); });
  expect(view.events()).toEqual([expect.objectContaining({ ev: "edit", id: "reply", text: "/attachment.png" })]);
  view.done();
});

test("an image does not send a stale edit while a typed key awaits its frame", () => {
  const view = fileEdits([{ id: "draft", k: "editor", p: { text: "Hi", cursor: 2 } }]);
  view.frame([["focus", "draft"]]);
  view.pasteImage();
  const pending = view.add.mock.calls[0]![0];
  view.type("!");
  expect(view.keys()).toBe("!");
  expect(drawnText(view.node("draft"))).toBe("Hi!");
  expect(pending.current()).toBe(true);
  expect(pending.insert("/attachment.png")).toBe(false);
  expect(view.events()).toEqual([]);
  view.frame([["set", "draft", { text: "Hi!", cursor: 3 }]]);
  act(() => { expect(pending.insert("/attachment.png")).toBe(true); });
  expect(view.events()).toEqual([expect.objectContaining({ ev: "edit", id: "draft", len: 3, from: 3, to: 3, text: "/attachment.png" })]);
  view.done();
});

test("an image waits for the frame that shows the previous image's mark", () => {
  const view = fileEdits([{ id: "draft", k: "editor", p: { text: "", cursor: 0 } }]);
  view.frame([["focus", "draft"]]);
  view.pasteImage();
  const pending = view.add.mock.calls[0]![0];
  act(() => { expect(pending.insert("/a/image.png")).toBe(true); });
  expect(drawnText(view.node("draft"))).toBe("");
  expect(pending.insert("/b/image.png")).toBe(false);
  view.frame([["set", "draft", { text: "[image image.png] ", cursor: 18 }]]);
  act(() => { expect(pending.insert("/b/image.png")).toBe(true); });
  expect(view.events()).toEqual([
    expect.objectContaining({ ev: "edit", len: 0, from: 0, text: "/a/image.png" }),
    expect.objectContaining({ ev: "edit", len: 18, from: 18, text: "/b/image.png" }),
  ]);
  view.done();
});

test("a selected composer draft under a side sheet edits nothing; the sheet's own field and the draft beside it still edit", () => {
  const view = mount();
  view.frame([
    ["add", "dock", "s", null, { id: "dock", k: "col", c: [{ id: "ed", k: "editor", p: { text: "draft", sendable: true } }] }],
    ["add", "layer", "s", null, { id: "layer", k: "col", c: [{ id: "panel", k: "overlay", p: { side: "right", head: "Tasks" },
      c: [{ id: "reply", k: "editor", p: { text: "hi" } }] }] }],
    ["focus", "ed"],
  ]);
  const surface = view.shadow().querySelector<HTMLElement>(".cb-surface")!;
  const pasteText = (text: string) => act(() => {
    const event = new Event("paste", { bubbles: true, cancelable: true, composed: true });
    Object.assign(event, { clipboardData: { getData: () => text } });
    view.ime().dispatchEvent(event);
  });
  surface.dataset.sheet = "beside";
  view.key("a", { ctrlKey: true });
  // The window narrows: the sheet now covers the dock, and the selection must not take the keys.
  delete surface.dataset.sheet;
  view.type("x");
  view.key("Backspace");
  pasteText("y");
  view.key("ArrowLeft", { shiftKey: true });
  expect(view.events()).toEqual([]);
  expect(view.keys()).toBe("x\x7f\x1b[200~y\x1b[201~\x1b[1;2D");
  // Wide again: the kept selection takes the next key as one edit.
  surface.dataset.sheet = "beside";
  view.type("z");
  expect(view.events()).toEqual([expect.objectContaining({ ev: "edit", id: "ed", from: 0, to: 5, text: "z" })]);
  // Over the dock, the sheet's own field still edits its selection.
  delete surface.dataset.sheet;
  view.frame([["focus", "reply"]]);
  view.key("a", { ctrlKey: true });
  view.type("o");
  expect(view.events()[1]).toEqual(expect.objectContaining({ ev: "edit", id: "reply", from: 0, to: 2, text: "o" }));
  view.done();
});

test("the keys stay the program's with no field focused, and a button press does not take them", () => {
  const view = mount([], [{ id: "go", k: "button", p: { text: "Go" } }]);
  view.frame([["focus", null]]);
  act(() => view.ime().focus());
  view.key("Enter");
  act(() => { fireEvent.pointerUp(view.node("go"), { button: 0 }); });
  expect(view.keys()).toBe("\r");
  view.done();
});
