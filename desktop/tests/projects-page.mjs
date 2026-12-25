import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { test } from "node:test";

// desktop/check.sh runs this in the leased Web dependency directory.
const { JSDOM } = createRequire(`${process.cwd()}/package.json`)("jsdom");
const read = name => readFileSync(new URL(`../pages/${name}`, import.meta.url), "utf8");
const settled = () => new Promise(resolve => setImmediate(resolve));

/** The page with one saved SSH group. `calls` has each command that waits for `answer`. */
async function page(projects = [], addresses = []) {
  const { window } = new JSDOM(read("projects.html"), { runScripts: "outside-only", url: "http://localhost/" });
  const calls = [];
  window.__TAURI_INTERNALS__ = {
    transformCallback: () => 1,
    invoke: command => new Promise(resolve => { calls.push({ command, resolve }); }),
  };
  window.eval(read("projects.js"));
  const list = { projects, addresses, ssh: { places: [{ host: "trial", folder: "/work" }] }, version: "1" };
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

const trialProjects = count => Array.from({ length: count }, (_, i) => {
  const state = i === 7 ? "running" : i === 6 ? "missing" : "stopped";
  return { id: `${i}`, name: `Trial ${i + 1}`, path: `/trial/${i + 1}`, state, status: state };
});

test("recent projects fold without hiding active projects or changing the remote lists", async () => {
  const { window, answer, calls } = await page(trialProjects(12), ["https://group.invalid"]);
  const { document } = window;
  const toggle = document.getElementById("projects-toggle");
  const names = () => [...document.querySelectorAll("#project-rows .project-name")].map(row => row.textContent);
  const folded = ["Trial 1", "Trial 2", "Trial 3", "Trial 4", "Trial 5", "Trial 8"];
  assert.deepEqual(names(), folded);
  assert.equal(document.getElementById("projects-count").textContent, "12 projects");
  assert.equal(toggle.textContent, "Show all 12 projects");
  assert.equal(toggle.getAttribute("aria-controls"), "project-rows");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(toggle.tabIndex, 0);
  toggle.focus();
  toggle.click();
  assert.equal(names().length, 12);
  assert.equal(toggle.textContent, "Show fewer");
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  window.dispatchEvent(new window.Event("focus"));
  await answer("recent_list");
  assert.equal(names().length, 12);
  assert.equal(document.activeElement, toggle);
  toggle.click();
  assert.deepEqual(names(), folded);
  assert.equal(document.querySelectorAll("#host-rows li").length, 1);
  assert.equal(document.querySelectorAll("#address-rows li").length, 1);
  const ssh = document.querySelector("#host-rows button");
  const address = document.querySelector("#address-rows button");
  assert.equal(toggle.compareDocumentPosition(ssh), window.Node.DOCUMENT_POSITION_FOLLOWING);
  assert.equal(ssh.compareDocumentPosition(address), window.Node.DOCUMENT_POSITION_FOLLOWING);
  assert.deepEqual(calls, []);
});

test("recent projects have no toggle when every row already shows", async () => {
  for (const projects of [trialProjects(5), trialProjects(12).map(project => ({ ...project, state: "starting" }))]) {
    const { window } = await page(projects);
    assert.equal(window.document.querySelectorAll("#project-rows li").length, projects.length);
    assert.equal(window.document.getElementById("projects-toggle").hidden, true);
  }
});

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

test("the empty bar moves the window only while it has room for the window's buttons", async () => {
  const { window } = await page();
  const { document } = window;
  const sent = [];
  for (const name of ["show-tabs", "window-drag", "window-zoom"]) window.addEventListener(name, () => sent.push(name));
  const bar = document.querySelector(".projects-bar"), show = document.getElementById("show-tabs"), dialog = document.getElementById("stop-dialog");
  bar.getBoundingClientRect = () => ({ bottom: 44 });
  /** A press at `clientX`, and its release at `up`. Returns whether the page takes the press from the focus. */
  function press(target, detail, { clientX = 300, up = clientX, clientY = 20, button = 0 } = {}) {
    const send = (kind, clientX) => target.dispatchEvent(new window.MouseEvent(kind, { bubbles: true, cancelable: true, detail, clientX, clientY, button }));
    const free = send("mousedown", clientX);
    send("mouseup", up);
    return !free;
  }
  const events = () => sent.splice(0);

  document.documentElement.style.setProperty("--cb-window-controls", "0px");
  assert.equal(press(bar, 1), false);
  press(bar, 2);
  assert.deepEqual(events(), [], "a window with a title bar");

  document.documentElement.style.setProperty("--cb-window-controls", "88px");
  assert.equal(press(bar, 1), true);
  press(bar, 2);
  assert.deepEqual(events(), ["window-drag", "window-zoom"]);
  press(dialog, 1);
  assert.deepEqual(events(), ["window-drag"], "the shade of a dialog");
  press(bar, 2, { up: 320 });
  press(bar, 3);
  press(bar, 1, { button: 2 });
  press(bar, 1, { clientY: 44 });
  press(show, 1);
  press(dialog.querySelector("form"), 1);
  assert.deepEqual(events(), []);

  show.click();
  assert.deepEqual(events(), ["show-tabs"]);
});

test("a press while another action runs does nothing", async () => {
  const { window, calls, answer, remove } = await page();
  window.document.querySelector(".open-folder").click();
  remove();
  await answer("recent_pick");
  await answer("recent_list");
  assert.deepEqual(calls, []);
});
