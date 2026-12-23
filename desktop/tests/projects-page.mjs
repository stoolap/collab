import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { test } from "node:test";

// desktop/check.sh runs this in the leased Web dependency directory.
const { JSDOM } = createRequire(`${process.cwd()}/package.json`)("jsdom");
const read = name => readFileSync(new URL(`../${name}`, import.meta.url), "utf8");
const settled = () => new Promise(resolve => setImmediate(resolve));

/** The page with one saved SSH group. `calls` has each command that waits for `answer`. */
async function page() {
  const { window } = new JSDOM(read("projects.html"), { runScripts: "outside-only", url: "http://localhost/" });
  const calls = [];
  window.__TAURI_INTERNALS__ = {
    transformCallback: () => 1,
    invoke: command => new Promise(resolve => { calls.push({ command, resolve }); }),
  };
  window.eval(read("projects.js"));
  const list = { projects: [], addresses: [], ssh: { places: [{ host: "trial", folder: "/work" }] }, version: "1" };
  async function answer(command) {
    const call = calls.shift();
    assert.equal(call?.command, command);
    call.resolve(command === "recent_list" ? list : null);
    await settled();
  }
  await answer("recent_watch");
  await answer("recent_list");
  return { window, calls, answer, remove: () => window.document.querySelector("#host-rows .remove-project").click() };
}

test("a press while the list refreshes waits for the refresh", async () => {
  const { window, calls, answer, remove } = await page();
  window.dispatchEvent(new window.Event("focus"));
  remove();
  remove();
  await answer("recent_list");
  await answer("ssh_remove");
  await answer("recent_list");
  assert.deepEqual(calls, [], "two presses are one action");
});

test("a press while another action runs does nothing", async () => {
  const { window, calls, answer, remove } = await page();
  window.document.querySelector(".open-folder").click();
  remove();
  await answer("recent_pick");
  await answer("recent_list");
  assert.deepEqual(calls, []);
});
