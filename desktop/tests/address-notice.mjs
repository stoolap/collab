import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const script = readFileSync(new URL("../address-notice.js", import.meta.url), "utf8");

function page() {
  const sent = [];
  const asked = [];
  const window = new EventTarget();
  const leave = () => window.dispatchEvent(new Event("beforeunload"));
  window.location = { set href(address) { sent.push(address); leave(); } };
  runInNewContext(script, { window, URLSearchParams, queueMicrotask, setTimeout: (run, ms) => { const timer = setTimeout(run, ms); timer.unref(); return timer; }, clearTimeout });
  // The page's own question about unsaved text.
  window.addEventListener("beforeunload", () => asked.push(true));
  return { window, sent, asked, leave };
}
const turn = () => new Promise(done => setTimeout(done));

test("a notification of the page goes to the app as text, and a new one takes the place of the last", async () => {
  const { window, sent } = page();
  const { Notification } = window;
  assert.equal(Notification.permission, "granted");
  assert.equal(await Notification.requestPermission(), "granted");
  const first = new Notification("Collab", { body: "bob asks: a & b?", icon: "x", tag: "collab" });
  await turn();
  assert.deepEqual(sent, ["collab-notice://show/?title=Collab&body=bob+asks%3A+a+%26+b%3F"]);
  first.close();
  const second = new Notification("Later");
  await turn();
  assert.deepEqual(sent.slice(1), ["collab-notice://show/?title=Later&body="]);
  first.close();
  await turn();
  assert.equal(sent.length, 2, "an old notification must not close the new one");
  second.close();
  await turn();
  assert.deepEqual(sent.slice(2), ["collab-notice://close/"]);
});

test("a click runs only the open notification's own handler", async () => {
  const { window } = page();
  let clicks = 0;
  window.__collabNoticeClick();
  const note = new window.Notification("Collab");
  window.__collabNoticeClick();
  note.onclick = () => { clicks++; };
  window.__collabNoticeClick();
  assert.equal(clicks, 1);
  note.close();
  window.__collabNoticeClick();
  assert.equal(clicks, 1);
});

test("a notification never raises the page's question about unsaved text, and leaving still does", async () => {
  const { window, asked, leave } = page();
  for (let i = 0; i < 3; i++) {
    new window.Notification(`Notice ${i}`);
    await turn();
  }
  assert.equal(asked.length, 0);
  leave();
  assert.equal(asked.length, 1);
});
