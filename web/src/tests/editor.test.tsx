// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, createEvent, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";
import type { FieldFiles, FileTarget } from "../tsp/input/fields";
import { encode, paste } from "../tsp/input/keys";
import { aheadMs } from "../tsp/store";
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
    sent.push(message as Sent);
  } });
  let sequence = 0;
  const frame = (ops: unknown[]) => act(() => tsp.accept(out("f", { sf: "s", s: ++sequence, ops })));
  act(() => {
    tsp.accept(out("q", { q: "hello", v: [1], features }));
    tsp.accept(out("o", { id: "s" }));
  });
  frame([["add", "main", "s", null, { id: "main", k: "col", c: fields }]]);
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
  return { tsp, sent, frame, shadow, node, ime, key, type, keys, events, done };
}

const composer = { id: "draft", k: "editor", p: { text: "A draft in the dock, typed on", sendable: true } };
afterEach(() => vi.useRealTimers());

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
  expect(field.querySelector(".cb-ed-ahead")!.textContent).toBe("•••");
  expect(everything()).not.toContain("abc");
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

test("typed text goes to the program and draws at the caret until a frame shows it", () => {
  vi.useFakeTimers();
  const view = mount(["edit"], [composer]);
  view.frame([["focus", "draft"]]);
  expect(view.shadow().activeElement).toBe(view.ime());
  view.type("ab");
  view.key("Backspace");
  view.type("ğ🧪");
  expect(view.keys()).toBe("ab\x7fğ🧪");
  const ahead = () => view.node("draft").querySelector(".cb-ed-ahead")?.textContent;
  expect(ahead()).toBe("ağ🧪");
  // A frame that changes other text does not overwrite it; one that shows it ends it.
  view.frame([["set", "draft", { placeholder: "x" }]]);
  expect(ahead()).toBe("ağ🧪");
  act(() => vi.advanceTimersByTime(aheadMs - 1));
  expect(ahead()).toBe("ağ🧪");
  view.frame([["text", "draft", "append", "ağ🧪"]]);
  expect(ahead()).toBeUndefined();
  // With no frame that shows it, it goes five seconds after the first frame since the last key.
  view.type("z");
  act(() => vi.advanceTimersByTime(aheadMs * 2));
  expect(ahead()).toBe("z");
  view.frame([["set", "draft", { cursor: 1 }]]);
  act(() => vi.advanceTimersByTime(aheadMs));
  expect(ahead()).toBeUndefined();
  view.done();
});

test("typed-ahead text has a wait for each field and goes with its node, the node's ID reused or its secret changed", () => {
  vi.useFakeTimers();
  const field = (id: string, p = {}) => ({ id, k: "input", p: { text: "", ...p } });
  const view = mount(["edit"], [field("a", { secret: true }), field("b")]);
  const ahead = (id: string) => view.node(id).querySelector(".cb-ed-ahead")?.textContent;
  // Keys typed into b do not end a's wait.
  view.frame([["focus", "a"]]);
  view.type("pw");
  view.frame([["set", "a", { placeholder: "p" }]]);
  view.frame([["focus", "b"]]);
  view.type("x");
  act(() => vi.advanceTimersByTime(aheadMs));
  view.frame([["focus", "a"]]);
  expect(ahead("a")).toBeUndefined();
  // a goes and comes back as a plain input with its ID: the secret's text is not drawn.
  view.type("pw");
  view.frame([["focus", "b"]]);
  view.type("y");
  view.frame([["del", "a"], ["add", "a", "main", "b", field("a")], ["focus", "a"]]);
  expect(ahead("a")).toBeUndefined();
  expect(view.node("a").outerHTML).not.toContain("pw");
  // A field that stops being a secret drops what was typed while it was one.
  view.frame([["set", "a", { secret: true }]]);
  view.type("s");
  expect(ahead("a")).toBe("•");
  view.frame([["set", "a", { secret: null }]]);
  expect(ahead("a")).toBeUndefined();
  expect(ahead("b")).toBeUndefined();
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

test("a frame that shows only the first typed keys keeps the rest ahead, at its caret", () => {
  const view = mount(["edit"], [{ id: "q", k: "input", p: { text: "", cursor: 0 } }]);
  view.frame([["focus", "q"]]);
  view.type("ab");
  const drawn = () => view.node("q").textContent;
  expect(drawn()).toBe("ab");
  view.frame([["set", "q", { text: "a", cursor: 1 }]]);
  expect(drawn()).toBe("ab");
  view.frame([["set", "q", { text: "ab", cursor: 2 }]]);
  expect(drawn()).toBe("ab");
  expect(view.node("q").querySelector(".cb-ed-ahead")).toBeNull();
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
    expect(view.node("draft").querySelector(".cb-ed-sel")?.textContent).toBe(composer.p.text);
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
    expect(box.value).toBe("");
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
    expect(view.ime().value).toBe("");
  } finally {
    view.done();
    write.mockRestore();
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
  expect(view.events()).toEqual([{ ev: "edit", id: "draft", from: 28, to: 29, text: "ş", cursor: 29, len: 29, sf: "s" }]);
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

function besideComposer(props: Record<string, unknown>) {
  const view = mount();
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
    view.frame([["set", "ed", together ? { kept: 1, text: "/reviewa", cursor: 8 } : { kept: 1 }]]);
    view.type("c");
    expect(view.edits().at(-1)).toEqual([9, 9, "c", 10, 9]);
    view.frame([["set", "ed", { text: "/reviewabc", cursor: 10 }]]);
    view.type("d");
    expect(view.edits().at(-1)).toEqual([10, 10, "d", 11, 10]);
    view.done();
  }
});

test("two sends before a frame keep the page in step, whichever of them the program did not take", () => {
  const cases: [string, Record<string, unknown>[], string][] = [
    ["the first, its frame alone", [{ kept: 1 }], "$ pwd"],
    ["the first, then the joined text goes through", [{ kept: 1 }, { text: "", cursor: 0 }], ""],
    ["the first, both in one frame", [{ kept: 1, text: "", cursor: 0 }], ""],
    ["the second", [{ kept: 1, text: "pwd", cursor: 3 }], "pwd"],
    ["both, in one frame", [{ kept: 2, text: "$ pwd", cursor: 5 }], "$ pwd"],
    ["both, in two frames", [{ kept: 1 }, { kept: 2, text: "$ pwd", cursor: 5 }], "$ pwd"],
  ];
  for (const [name, frames, draft] of cases) {
    const view = besideComposer({ text: "$ ", cursor: 2 });
    view.key("Enter");
    view.type("pwd");
    view.key("Enter");
    expect(view.events().filter(event => event.ev === "send").map(event => event.text)).toEqual(["$ ", "pwd"]);
    for (const frame of frames) view.frame([["set", "ed", frame]]);
    // After the first frame alone, the second send still counts as taken.
    const at = name === "the first, its frame alone" ? 0 : draft.length;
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
    view.frame([["set", "ed", { text: "", cursor: 0 }]]);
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
  expect(view.node("draft").querySelector(".cb-ed-ahead")?.textContent).toBe("!");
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
  act(() => { expect(pending.insert("/a/image.png", "")).toBe(true); });
  expect(pending.insert("/b/image.png", "")).toBe(false);
  view.frame([["set", "draft", { text: "[image image.png] ", cursor: 18 }]]);
  act(() => { expect(pending.insert("/b/image.png", "")).toBe(true); });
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
