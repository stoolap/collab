import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const read = name => readFileSync(new URL(`../pages/${name}`, import.meta.url), "utf8");

class Element extends EventTarget {
  dataset = {};
  marks = new Set();
  constructor(button) { super(); this.button = button; }
  toggleAttribute(name, on) { this.marks[on ? "add" : "delete"](name); }
  removeAttribute(name) { this.marks.delete(name); }
  closest() { return this.button ? this : null; }
}

/** The row page after the script that src/tabs.rs gives it on this system: none on Linux. */
function row(system = "window-theme.js") {
  const calls = [];
  const root = new Element(), drag = new Element(), group = Object.assign(new Element(), { hidden: true });
  const [minimize, maximize, close] = [1, 2, 3].map(() => new Element(true));
  const parts = { "window-buttons": group, minimize, maximize, "close-window": close };
  const window = Object.assign(new EventTarget(), {
    __TAURI_INTERNALS__: { invoke: async (command, args) => { calls.push(args ? `${command} ${args.button}` : command); } },
  });
  const document = Object.assign(new EventTarget(), { documentElement: root, getElementById: id => parts[id] });
  for (const name of [system, "window-buttons.js"]) if (name) runInNewContext(read(name), { window, console, Element, document });
  /** The pointer is over `target`, at this place on the screen. */
  const move = (target, screenX, screenY = 10) => {
    const event = Object.assign(new Event("pointermove"), { screenX, screenY });
    Object.defineProperty(event, "target", { value: target });
    window.dispatchEvent(event);
  };
  const hovered = () => [minimize, maximize, close].map(button => button.marks.has("data-hover"));
  return { calls, root, drag, group, minimize, maximize, close, window, move, hovered };
}
const none = [false, false, false];

test("only the Windows row has the buttons, and each asks for its own action", () => {
  for (const system of ["macos-theme.js", null]) {
    const { group, root, window } = row(system);
    assert.deepEqual([group.hidden, root.dataset.windowControls, window.collabWindow], [true, undefined, undefined], system ?? "Linux");
  }
  const { calls, root, group, minimize, maximize, close } = row();
  assert.deepEqual([group.hidden, root.dataset.windowControls], [false, "right"]);
  for (const button of [minimize, maximize, close]) {
    const press = new Event("mousedown", { cancelable: true });
    button.dispatchEvent(press);
    assert.ok(press.defaultPrevented, "the keyboard stays in the project's page");
    button.dispatchEvent(new Event("click"));
  }
  assert.deepEqual(calls, ["window_button minimize", "window_button maximize", "window_button close"]);
});

test("the hover color goes when the window leaves the pointer, and only the pointer brings it back", () => {
  const { calls, root, drag, maximize, close, window, move, hovered } = row();
  move(maximize, 500);
  move(maximize, 501);
  assert.deepEqual(hovered(), [false, true, false]);
  assert.deepEqual(calls, ["window_hover"], "the app learns of each entry once");

  // The press maximizes the window. The page then gets a move of a pointer that rests.
  window.collabWindow(true, true);
  move(maximize, 501);
  move(close, 501);
  assert.deepEqual(hovered(), none);
  move(close, 502);
  assert.deepEqual(hovered(), [false, false, true]);
  assert.deepEqual(calls, ["window_hover", "window_hover"]);

  move(drag, 400);
  assert.deepEqual(hovered(), none, "the empty part of the row");
  move(close, 502);
  root.dispatchEvent(new Event("pointerleave"));
  assert.deepEqual(hovered(), none, "outside the row");
});

test("Maximize is Restore in a maximized window, and a window behind is marked", () => {
  const { root, maximize, window } = row();
  const state = () => [maximize.title, maximize.ariaLabel, maximize.marks.has("data-restore"), root.marks.has("data-inactive")];
  window.collabWindow(true, true);
  assert.deepEqual(state(), ["Restore", "Restore", true, false]);
  window.collabWindow(false, false);
  assert.deepEqual(state(), ["Maximize", "Maximize", false, true]);
});
