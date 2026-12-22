import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const script = readFileSync(new URL("../address-caption.js", import.meta.url), "utf8");

function page() {
  const sent = [], asked = [];
  const window = new EventTarget();
  window.top = window;
  const leave = () => window.dispatchEvent(new Event("beforeunload"));
  window.location = { set href(address) { sent.push(address); leave(); } };
  const root = { dataset: {}, hasAttribute: () => true };
  const reconnect = { open: true };
  const document = { getElementById: id => id === "reconnect" ? reconnect : null };
  const getComputedStyle = () => ({ getPropertyValue: name => name.endsWith("inset") ? "96px" : "53px" });
  runInNewContext(script, { window, document, getComputedStyle });
  document.documentElement = root;
  window.addEventListener("beforeunload", () => asked.push(true));
  const region = { getAttribute: () => "" };
  const mouse = (type, fields = {}) => {
    const { target = region, ...rest } = fields;
    const event = new Event(type, { cancelable: true });
    for (const [name, value] of Object.entries({ isTrusted: true, button: 0, detail: 1, clientX: 120, clientY: 20, ...rest })) {
      Object.defineProperty(event, name, { value });
    }
    event.composedPath = () => [target, region];
    window.dispatchEvent(event);
    return event;
  };
  return { root, reconnect, sent, asked, leave, mouse };
}

test("only real primary-button gestures in the active strip send a fixed signal", () => {
  const { root, sent, asked, leave, mouse } = page();
  mouse("mousedown");
  root.dataset.windowControls = "left";
  mouse("mousedown", { isTrusted: false });
  mouse("mousedown", { button: 2 });
  assert.equal(mouse("mousedown", { target: { tagName: "BUTTON" } }).defaultPrevented, false);
  assert.deepEqual(sent, []);
  assert.equal(mouse("mousedown").defaultPrevented, true);
  assert.deepEqual(sent, ["collab-caption://drag/"]);
  assert.deepEqual(asked, []);
  leave();
  assert.deepEqual(asked, [true]);
});

test("zoom is sent only after an unmoved double-click ends in the strip", () => {
  const { root, sent, mouse } = page();
  root.dataset.windowControls = "left";
  mouse("mouseup", { detail: 2 });
  mouse("mousedown", { detail: 2 });
  mouse("mouseup", { detail: 2, clientX: 121 });
  assert.deepEqual(sent, []);
  mouse("mousedown", { detail: 2 });
  mouse("mouseup", { detail: 2 });
  assert.deepEqual(sent, ["collab-caption://zoom/"]);
});

test("only the empty title strip is available over the reconnect backdrop", () => {
  const { root, reconnect, sent, mouse } = page();
  root.dataset.windowControls = "left";
  mouse("mousedown", { target: reconnect, clientX: 80 });
  mouse("mousedown", { target: reconnect, clientY: 70 });
  assert.deepEqual(sent, []);
  mouse("mousedown", { target: reconnect });
  assert.deepEqual(sent, ["collab-caption://drag/"]);
});
