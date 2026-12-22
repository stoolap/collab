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
    runInNewContext(read(path), { window, document, console });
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

test("a Mac window reports its own appearance and suppresses motion when requested", () => {
  const calls = [];
  const system = Object.assign(new EventTarget(), { matches: true });
  const reduced = { matches: false };
  const document = Object.assign(new EventTarget(), { documentElement: { dataset: {} }, querySelectorAll: () => [] });
  const window = Object.assign(new EventTarget(), {
    matchMedia: query => query.includes("reduced-motion") ? reduced : system,
    localStorage: { getItem: () => "light", setItem() {} },
    __TAURI_INTERNALS__: { invoke: async (command, args) => { calls.push([command, JSON.stringify(args)]); } },
  });
  for (const path of ["../macos-theme.js", "../../web/public/assets/theme-preference.js"]) {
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
  window.collabMacRail(true);
  reduced.matches = true;
  window.collabMacRail(false);
  assert.deepEqual(calls, [
    ["macos_appearance", '{"dark":false}'],
    ["macos_appearance", '{"dark":true}'],
    ["macos_appearance", '{"dark":null}'],
    ["macos_rail", '{"expanded":true,"animate":true}'],
    ["macos_rail", '{"expanded":false,"animate":false}'],
  ]);
});
