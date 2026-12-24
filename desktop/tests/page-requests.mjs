import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const read = name => readFileSync(new URL(`../pages/${name}`, import.meta.url), "utf8");

/** `remote`: a page at an address, which also shows notifications. */
function page({ remote = false } = {}) {
  const sent = [];
  const window = new EventTarget();
  window.location = { set href(address) { sent.push(address); } };
  const root = {}, frames = [], timers = new Map();
  const setTimeout = run => { timers.set(timers.size + 1, run); return timers.size; };
  const set = (name, value) => { root[name] = value; };
  const document = { hidden: false, documentElement: { style: { setProperty: set }, toggleAttribute: set } };
  runInNewContext(read("page-requests.js") + (remote ? read("address-notice.js") : ""),
    { window, document, requestAnimationFrame: run => frames.push(run), URLSearchParams, setTimeout, clearTimeout: id => timers.set(id, undefined) });
  const tell = (name, detail) => window.dispatchEvent(Object.assign(new Event(name), { detail }));
  const late = () => [...timers].forEach(([id, run]) => { timers.set(id, undefined); run?.(); });
  /** Only the browser makes a trusted event. */
  const press = (trusted = true) => {
    const event = new Event("pointerdown");
    if (trusted) Object.defineProperty(event, "isTrusted", { value: true });
    window.dispatchEvent(event);
  };
  return { window, sent, tell, answer: window.__collabAnswer, document, root, frames, late, press };
}

test("the page's events go to the app as exact addresses, one at a time", () => {
  const { sent, tell, answer } = page();
  tell("member-bar", "1");
  tell("member-bar");
  assert.deepEqual(sent, [], "a value that is not a boolean says nothing");
  const events = [["member-bar", true], ["member-bar", false], ["show-tabs"], ["window-drag"], ["window-zoom"]];
  for (const [name, detail] of events) {
    tell(name, detail);
    answer(false);
  }
  assert.deepEqual(sent, ["collab-caption://bar/?on=1", "collab-caption://bar/?on=0", "collab-caption://tabs/", "collab-caption://drag/",
    "collab-caption://zoom/"]);
});

test("no kind of request takes the place of another, and of one kind the last goes", () => {
  const { window, sent, tell, answer } = page({ remote: true });
  new window.Notification("shown");
  tell("collab-working", true);
  tell("member-bar", true);
  tell("member-bar", false);
  new window.Notification("later");
  tell("show-tabs");
  tell("window-drag");
  for (let i = 0; i < 8; i++) answer(false);
  assert.deepEqual(sent, [
    "collab-notice://show/?title=shown&body=",
    "collab-caption://drag/",
    "collab-caption://tabs/",
    "collab-caption://bar/?on=0",
    "collab-notice://show/?title=later&body=",
    "collab-notice://working/?on=1",
  ]);
});

test("the answer to another request does not count for a notification", () => {
  const { window, tell, answer } = page({ remote: true });
  const clicks = [];
  tell("member-bar", true);
  new window.Notification("waits").onclick = () => clicks.push("waits");
  answer(true);
  window.__collabNoticeClick();
  assert.deepEqual(clicks, [], "the app has not shown it yet");
  answer(true);
  window.__collabNoticeClick();
  assert.deepEqual(clicks, ["waits"]);
});

test("the page says that it left the room only after it drew it, and a page behind at once", () => {
  const { window, sent, tell, answer, document, frames, root } = page();
  const frame = () => frames.splice(0).forEach(run => run());
  window.__collabHideTabs(88, 3);
  assert.deepEqual(root, { "--cb-window-controls": "88px", "data-tabs-hidden": true });
  frame();
  assert.deepEqual(sent, [], "the first frame is not drawn yet");
  frame();
  assert.deepEqual(sent, ["collab-caption://room/?turn=3"]);
  answer(false);

  document.hidden = true;
  window.__collabHideTabs(0, 4);
  assert.deepEqual([root["--cb-window-controls"], sent[1]], ["0px", "collab-caption://room/?turn=4"]);
  assert.equal("--cb-window-controls-right" in root, false, "only Windows has its buttons at the right");
  answer(false);

  document.hidden = false;
  window.__collabHideTabs(88, 5);
  tell("pagehide");
  frame();
  frame();
  assert.equal(sent.length, 2, "a request must not stop the load of the next page");

  window.__collabHideTabs(0, 6, 138);
  assert.deepEqual(root, { "--cb-window-controls": "0px", "--cb-window-controls-right": "138px", "data-tabs-hidden": true });
});

test("a page that goes away does not say that its bar left", () => {
  const { sent, tell, answer } = page();
  tell("member-bar", true);
  answer(false);
  tell("pagehide");
  tell("member-bar", false);
  assert.equal(sent.length, 1);
  tell("pageshow");
  tell("member-bar", true);
  assert.equal(sent.length, 2);
});

test("from the start of a load no request goes before the page is back", () => {
  const { sent, tell, answer, late, press } = page();
  tell("member-bar", true);
  tell("beforeunload");
  tell("member-bar", false);
  answer(false);
  press();
  assert.equal(sent.length, 1, "a request must not take the place of the load");
  tell("pagehide");
  late();
  assert.equal(sent.length, 1, "the page is gone");
  tell("pageshow");
  assert.deepEqual(sent.slice(1), ["collab-caption://bar/?on=0"]);
});

test("the requests go when the load did not come", () => {
  const { window, sent, tell, answer, late, press } = page();
  tell("beforeunload");
  tell("member-bar", true);
  assert.deepEqual(sent, []);
  late();
  assert.deepEqual(sent, ["collab-caption://bar/?on=1"], "the app refused the load");
  answer(false);

  window.addEventListener("beforeunload", event => event.preventDefault());
  window.dispatchEvent(new Event("beforeunload", { cancelable: true }));
  tell("window-drag");
  press(false);
  assert.equal(sent.length, 1, "a script of the page makes no press");
  press();
  assert.deepEqual(sent.slice(1), ["collab-caption://drag/"], "the person stays");
});
