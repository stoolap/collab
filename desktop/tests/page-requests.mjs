import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const read = name => readFileSync(new URL(`../${name}`, import.meta.url), "utf8");

/** `remote`: a page at an address, which also shows notifications. */
function page({ remote = false } = {}) {
  const sent = [];
  const window = new EventTarget();
  window.location = { set href(address) { sent.push(address); } };
  runInNewContext(read("page-requests.js") + (remote ? read("address-notice.js") : ""), { window, URLSearchParams });
  const tell = (name, detail) => window.dispatchEvent(Object.assign(new Event(name), { detail }));
  return { window, sent, tell, answer: window.__collabAnswer };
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
