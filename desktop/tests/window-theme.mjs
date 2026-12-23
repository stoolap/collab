import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");

test("the window takes each theme choice once and System gives it back", () => {
  const calls = [];
  const system = Object.assign(new EventTarget(), { matches: false });
  const document = Object.assign(new EventTarget(), { documentElement: { dataset: {} }, querySelectorAll: () => [] });
  const window = Object.assign(new EventTarget(), {
    matchMedia: () => system,
    localStorage: { getItem: () => "dark", setItem() {} },
    __TAURI_INTERNALS__: { invoke: async (command, { value }) => { calls.push([command, value]); } },
  });
  // The order in the app: the window's script runs before the page's own.
  for (const path of ["../window-theme.js", "../../web/public/assets/theme-preference.js"]) {
    runInNewContext(read(path), { window, document, console, MutationObserver: class { observe() {} } });
  }
  document.dispatchEvent(new Event("DOMContentLoaded"));
  // the window's own theme reaches the page as a system change, and the button's order stays
  const { next } = window.collabTheme.snapshot();
  system.matches = true;
  system.dispatchEvent(new Event("change"));
  assert.equal(window.collabTheme.snapshot().next, next);
  for (let step = 0; step < 3; step++) window.collabTheme.advance();
  assert.deepEqual(calls, ["dark", "light", null, "light"].map(value => ["plugin:window|set_theme", value]));
});

test("the Windows title bar has the color of the tab row when system colors or contrast change", () => {
  const queries = new Map(["(prefers-color-scheme: dark)", "(forced-colors: active)"]
    .map(query => [query, Object.assign(new EventTarget(), { matches: false })]));
  const change = (name, matches) => {
    const query = queries.get(name);
    query.matches = matches;
    query.dispatchEvent(new Event("change"));
  };
  const calls = [];
  let filled;
  const pixel = {
    fillRect() { filled = this.fillStyle; },
    getImageData() { return { data: [Number(filled), 0, 0, 255] }; },
  };
  const root = { dataset: {} }, body = {};
  const document = Object.assign(new EventTarget(), {
    documentElement: root, body, querySelectorAll: () => [], createElement: () => ({ getContext: () => pixel }),
  });
  const window = Object.assign(new EventTarget(), {
    matchMedia: query => queries.get(query),
    getComputedStyle: part => ({ backgroundColor: part !== body ? "0" : queries.get("(prefers-color-scheme: dark)").matches ? "12" : "11" }),
    __TAURI_INTERNALS__: { invoke: async (command, args) => { calls.push([command, JSON.stringify(args)]); } },
  });
  let marked;
  const MutationObserver = class { constructor(callback) { marked = callback; } observe() {} };
  for (const path of ["../window-theme.js", "../../web/public/assets/theme-preference.js"]) {
    runInNewContext(read(path), { window, document, console, MutationObserver });
  }
  document.dispatchEvent(new Event("DOMContentLoaded"));
  assert.deepEqual(calls, [["plugin:window|set_theme", '{"value":null}']]);
  root.dataset.windowBackdrop = "windows";
  marked();
  change("(prefers-color-scheme: dark)", true);
  change("(forced-colors: active)", true);
  change("(forced-colors: active)", false);
  assert.deepEqual(calls.slice(1), [
    '{"rgb":[11,0,0]}', '{"rgb":[12,0,0]}', '{"rgb":null}', '{"rgb":[12,0,0]}',
  ].map(args => ["windows_caption", args]));
});

test("a Mac window reports its own appearance", () => {
  const calls = [];
  const system = Object.assign(new EventTarget(), { matches: true });
  const document = Object.assign(new EventTarget(), { documentElement: { dataset: {} }, querySelectorAll: () => [] });
  const window = Object.assign(new EventTarget(), {
    matchMedia: () => system,
    localStorage: { getItem: () => "light", setItem() {} },
    __TAURI_INTERNALS__: { invoke: async (command, args) => { calls.push([command, JSON.stringify(args)]); } },
  });
  for (const path of ["../macos-theme.js","../../web/public/assets/theme-preference.js"]) {
    runInNewContext(read(path), { window, document, console });
  }
  document.dispatchEvent(new Event("DOMContentLoaded"));
  system.matches = false;
  system.dispatchEvent(new Event("change"));
  window.collabTheme.advance();
  window.collabTheme.advance();
  system.matches = true;
  system.dispatchEvent(new Event("change"));
  assert.equal(window.collabTheme.snapshot().dark, true);
  assert.deepEqual(calls, [
    ["macos_appearance", '{"dark":false}'],
    ["macos_appearance", '{"dark":true}'],
    ["macos_appearance", '{"dark":null}'],  ]);
});
