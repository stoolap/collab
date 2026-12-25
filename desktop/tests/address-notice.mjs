import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const script = ["page-requests.js", "address-notice.js"].map(name => readFileSync(new URL(`../pages/${name}`, import.meta.url), "utf8")).join("\n");

/** `asks`: the web view asks the page before the app refuses a navigation, as on Windows. */
function page({ asks = false } = {}) {
  const sent = [];
  const asked = [];
  const window = new EventTarget();
  const leave = () => window.dispatchEvent(new Event("beforeunload"));
  window.location = { set href(address) { sent.push(address); if (asks) leave(); } };
  runInNewContext(script, { window, URLSearchParams, setTimeout: () => 0, clearTimeout() {} });
  // The page's own question about unsaved text.
  window.addEventListener("beforeunload", () => asked.push(true));
  return { window, sent, asked, leave, answer: window.__collabAnswer };
}

test("a notification of the page goes to the app as text, and a new one takes the place of the last", async () => {
  const { window, sent, answer } = page();
  const { Notification } = window;
  assert.equal(Notification.permission, "granted");
  assert.equal(await Notification.requestPermission(), "granted");
  const first = new Notification("Collab", { body: "bob asks: a & b?", icon: "x", tag: "collab" });
  assert.deepEqual(sent, ["collab-notice://show/?title=Collab&body=bob+asks%3A+a+%26+b%3F"]);
  answer(true);
  const second = new Notification("Later");
  answer(true);
  assert.deepEqual(sent.slice(1), ["collab-notice://show/?title=Later&body="]);
  first.close();
  assert.equal(sent.length, 2, "an old notification must not close the new one");
  second.close();
  assert.deepEqual(sent.slice(2), ["collab-notice://close/"]);
});

test("one request goes at a time, and of those that wait only the last goes", () => {
  const { window, sent, answer } = page();
  new window.Notification("1").close();
  new window.Notification("2");
  new window.Notification("3");
  assert.equal(sent.length, 1);
  answer(true);
  assert.deepEqual(sent.slice(1), ["collab-notice://show/?title=3&body="]);
  answer(true);
  assert.equal(sent.length, 2);
});

test("a working value waits behind the notice and only the latest waiting value goes", () => {
  const { window, sent, answer } = page();
  const working = detail => window.dispatchEvent(Object.assign(new Event("collab-working"), { detail }));
  working("1");
  window.dispatchEvent(new Event("collab-working"));
  assert.deepEqual(sent, []);
  working(true);
  const note = new window.Notification("Keeps its turn");
  working(true);
  working(false);
  assert.deepEqual(sent, ["collab-notice://working/?on=1"]);
  answer(false);
  note.close();
  working(true);
  working(false);
  answer(true);
  answer(false);
  answer(false);
  assert.deepEqual(sent, [
    "collab-notice://working/?on=1",
    "collab-notice://show/?title=Keeps+its+turn&body=",
    "collab-notice://close/",
    "collab-notice://working/?on=0",
  ]);
});

test("the app, not the remote page, builds a request for a valid count", () => {
  const { window, sent, answer } = page();
  const tell = detail => window.dispatchEvent(Object.assign(new Event("collab-waiting"), { detail }));
  for (const bad of [undefined, "3", null, -1, 100, 1.5, NaN, Infinity]) tell(bad);
  assert.deepEqual(sent, []);
  new window.Notification("Before the count");
  tell(3);
  tell(99);
  answer(true);
  tell(0);
  answer(false);
  assert.deepEqual(sent, [
    "collab-notice://show/?title=Before+the+count&body=",
    "collab-notice://waiting/?count=99",
    "collab-notice://waiting/?count=0",
  ]);
});

test("a click runs only the handler of the notification that the system shows", () => {
  const { window, answer } = page();
  const clicks = [];
  const show = (name, open) => {
    new window.Notification(name).onclick = () => clicks.push(name);
    answer(open);
  };
  window.__collabNoticeClick();
  show("shown", true);
  show("over the limit", false);
  window.__collabNoticeClick();
  assert.deepEqual(clicks, ["shown"]);
  show("later", true);
  window.__collabNoticeClick();
  assert.deepEqual(clicks, ["shown", "later"]);
});

test("the page does not ask when the app takes it away", () => {
  const { window, asked, leave } = page();
  window.__collabLeave();
  leave();
  assert.equal(asked.length, 0);
});

for (const asks of [true, false]) {
  test(`leaving right after a notification asks about unsaved text (the web view ${asks ? "asks" : "does not ask"} for a notification)`, () => {
    const { window, asked, leave, answer } = page({ asks });
    for (let i = 0; i < 3; i++) {
      new window.Notification(`Notice ${i}`);
      if (i < 2) answer(true);
    }
    assert.equal(asked.length, 0);
    leave();
    assert.equal(asked.length, 1);
  });
}
