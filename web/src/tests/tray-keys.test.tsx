// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, fireEvent } from "@testing-library/react";
import { expect, test } from "vitest";
import { fixture } from "./tsp-fixture";

const read = (name: string) => readFileSync(`fixtures/kinds/${name}`, "utf8").trim();
type Input = { k: string } | Record<string, unknown>;
const join = (entries: Input[]) => entries.reduce<Input[]>((all, entry) => {
  const last = all.at(-1);
  if (typeof last?.k === "string" && typeof entry.k === "string") last.k += entry.k;
  else all.push({ ...entry });
  return all;
}, []);

function setup() {
  const view = fixture(read("tray-keyboard.jsonl"));
  const ime = view.shadow.querySelector<HTMLTextAreaElement>(".cb-ime")!;
  let time = 0;
  const key = (key: string, advance = 90, init: KeyboardEventInit = {}) => {
    time += advance;
    const e = new KeyboardEvent("keydown", { key, bubbles: true, composed: true, cancelable: true, ...init });
    Object.defineProperty(e, "timeStamp", { value: time });
    act(() => { fireEvent(ime, e); });
    return e.defaultPrevented;
  };
  const inputs = () => join((view.sent as { verb: string; body: Record<string, unknown> }[]).flatMap<Input>(m =>
    m.verb === "e" ? [m.body] : m.verb === "k" ? [{ k: m.body.data }] : []));
  const card = (id: string) => view.node(id).getAttribute("aria-selected");
  return { ...view, ime, key, inputs, card };
}

test("the shared key path sends the exact actions and key bytes Tern recorded", () => {
  const view = setup();
  expect(view.card("cedar")).toBe("false");
  for (const line of read("events/tray-keyboard.gestures").split("\n")) view.key(line.slice(4));
  expect(view.inputs()).toEqual(join(read("events/tray-keyboard.events").split("\n").map(line => JSON.parse(line))));
  expect(view.card("done")).toBe("true");
  expect(view.node("wren").hasAttribute("data-key-selected")).toBe(true);
});

test("only consecutive non-repeat Left in a blank draft takes the keyboard", () => {
  const view = setup();
  view.frame(2, [["set", "draft", { text: "not blank" }]]);
  view.key("ArrowLeft"); view.key("ArrowLeft");
  expect(view.card("cedar")).toBe("false");
  view.frame(3, [["set", "draft", { text: " \t" }]]);
  view.key("ArrowLeft"); view.key("ArrowLeft", 10, { repeat: true });
  view.key("ArrowLeft");
  expect(view.card("cedar")).toBe("false");
  view.key("ArrowLeft", 500);
  expect(view.card("cedar")).toBe("false");
  view.key("ArrowLeft", 499);
  expect(view.card("cedar")).toBe("true");
  view.key("Home");
  expect(view.shadow.querySelector(".cb-tray-main.sel")).not.toBeNull();
  view.key("Tab", 1, { shiftKey: true });
  expect(view.shadow.querySelector(".cb-tray-main.sel")).toBeNull();
});

test("focus bumps take the keyboard once, while letters and chords go to the composer", () => {
  const view = setup();
  view.frame(2, [["set", "tray", { focus: 2 }]]);
  expect(view.card("cedar")).toBe("true");
  view.key("ArrowRight");
  view.frame(3, [["set", "tray", { focus: 3 }]]);
  expect(view.card("finch")).toBe("true");
  expect(view.key("a")).toBe(false);
  act(() => { view.ime.value = "a"; fireEvent.input(view.ime); });
  view.key("Backspace");
  view.key("c", 1, { ctrlKey: true, code: "KeyC" });
  expect(view.card("finch")).toBe("true");
  expect(view.inputs()).toEqual([
    { ev: "action", id: "tray", act: "tray.peek", value: "finch", sf: "s1" },
    { k: "a\x7f\x1b[99;5u" },
  ]);
});

test("Escape closes a peek once even if the close frame is delayed", () => {
  const view = setup();
  expect(view.key("Escape")).toBe(true);
  expect(view.key("Escape", 100)).toBe(true);
  expect(view.inputs()).toEqual([{ ev: "action", id: "tray", act: "tray.peek", value: "", sf: "s1" }]);
  view.frame(2, [["del", "peek"], ["set", "tray", { peek: null }]]);
  expect(view.key("Escape", 249)).toBe(true);
  expect(view.inputs()).toEqual([{ ev: "action", id: "tray", act: "tray.peek", value: "", sf: "s1" }]);
  view.key("Escape", 1);
  expect(view.inputs().at(-1)).toEqual({ k: "\x1b[27u" });
});

test("clicking the composer gives its keyboard back without sending a tray action", () => {
  const view = setup();
  view.key("ArrowLeft"); view.key("ArrowLeft");
  expect(view.card("cedar")).toBe("true");
  const pointer = new MouseEvent("pointerdown", { button: 0, bubbles: true, composed: true, cancelable: true });
  act(() => { fireEvent(view.node("draft"), pointer); });
  expect(view.card("cedar")).toBe("false");
  view.key("Enter");
  expect(view.inputs()).toEqual([{ k: "\x1b[D\r" }]);
});
