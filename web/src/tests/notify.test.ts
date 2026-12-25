import { expect, test } from "vitest";
import type { ProgramStatus } from "../link/terminal";
import { SystemNotices, texts } from "../pages/notify";
import { notifySwitch } from "../pages/notify-switch";

class Memory {
  values = new Map<string, string>();
  getItem(key: string) { return this.values.get(key) ?? null; }
  setItem(key: string, value: string) { this.values.set(key, value); }
  removeItem(key: string) { this.values.delete(key); }
}

function fixture({ permission = "granted" as NotificationPermission, choice = "on" as string | null, answer = "granted" as NotificationPermission } = {}) {
  const shown: FakeNote[] = [];
  const page = { hidden: true, focused: false, focus: 0, returned: 0 };
  class FakeNote {
    static permission = permission;
    static async requestPermission() { FakeNote.permission = answer; return answer; }
    onclick: (() => void) | null = null;
    closed = false;
    constructor(readonly title: string, readonly options: NotificationOptions = {}) { shown.push(this); }
    close() { this.closed = true; }
  }
  const local = new Memory(), session = new Memory();
  if (choice) local.setItem("collab-web.1 notifications", choice);
  const env = {
    Notification: FakeNote as unknown as typeof Notification,
    document: { get hidden() { return page.hidden; }, hasFocus: () => page.focused },
    local, session,
    focus: () => { page.focus++; },
    returned: () => { page.returned++; },
    icon: () => "blob:logo",
  };
  const notices = new SystemNotices(env);
  return { notices, shown, page, local, session, env, FakeNote };
}

const ask: ProgramStatus = { state: "blocked", kind: "permission", msg: "@alice asks: Bash cargo test", quiet: false };
const message: ProgramStatus = { state: "blocked", kind: "question", msg: "@bob: Is the plan ready?", title: "Göl", quiet: false };
const failed: ProgramStatus = { state: "error", msg: "@carol's turn failed: See the error in the transcript.", quiet: false };
const done: ProgramStatus = { state: "done", msg: "All work finished · 2 tasks", quiet: false };
const idle: ProgramStatus = { state: "idle", quiet: false };
const working: ProgramStatus = { state: "working", msg: "@alice working", quiet: false };

test("an ask, a message, a failed turn and finished work notify in a hidden tab, working and idle do not", () => {
  const { notices, shown } = fixture();
  for (const status of [working, ask, idle, message, idle, failed, idle, done]) notices.status(status);
  expect(shown.map(note => [note.title, note.options.body, note.options.tag, note.options.icon])).toEqual([
    ["Collab", ask.msg, "collab", "blob:logo"],
    ["Göl", message.msg, "collab", "blob:logo"],
    ["Collab", failed.msg, "collab", "blob:logo"],
    ["Collab", done.msg, "collab", "blob:logo"],
  ]);
});

test("a visible, focused tab gets no notification; an unfocused window does", () => {
  const { notices, shown, page } = fixture();
  page.hidden = false;
  page.focused = true;
  notices.status(ask);
  expect(shown).toHaveLength(0);
  notices.status(idle);
  page.focused = false;
  notices.status(ask);
  expect(shown).toHaveLength(1);
});

test("only granted permission with the switch on notifies", () => {
  for (const [permission, choice, count] of [["granted", "on", 1], ["granted", "off", 0], ["granted", null, 0], ["default", "on", 0], ["denied", "on", 0]] as const) {
    const { notices, shown } = fixture({ permission, choice });
    notices.status(ask);
    expect(shown, `${permission} ${choice}`).toHaveLength(count);
  }
});

test("the same event after a reconnect, reload or restart notifies once; after idle the same text is new", () => {
  const { notices, shown, env } = fixture();
  notices.status(message);
  // a reload: a new page, the same tab's session storage
  const reloaded = new SystemNotices(env);
  reloaded.status(message);
  expect(shown).toHaveLength(1);
  reloaded.status(idle);
  reloaded.status(message);
  expect(shown).toHaveLength(2);
});

test("a quiet record is seen in Tern: no notice, the open one closes, and it is not told again", () => {
  const { notices, shown } = fixture();
  notices.status(ask);
  notices.status({ ...message, quiet: true });
  expect(shown).toHaveLength(1);
  expect(shown[0].closed).toBe(true);
  notices.status(message);
  expect(shown).toHaveLength(1);
});

test("the same event turning quiet closes its notice and brings no offer", () => {
  const { notices, shown } = fixture();
  notices.status(ask);
  notices.status({ ...ask, quiet: true });
  expect([shown.length, shown[0].closed]).toEqual([1, true]);
  const asked = fixture({ permission: "default", choice: null });
  asked.notices.status(ask);
  asked.notices.status({ ...ask, quiet: true });
  asked.page.hidden = false;
  asked.page.focused = true;
  expect(asked.notices.back()).toBe(false);
});

test("working alone leaves a notice open, but quiet still closes it and done still notifies", () => {
  const { notices, shown } = fixture();
  notices.status({ ...ask, working: true });
  notices.status({ ...ask, working: false });
  expect(shown).toHaveLength(1);
  expect(shown[0].closed).toBe(false);
  notices.status({ ...ask, working: true, quiet: true });
  expect(shown).toHaveLength(1);
  expect(shown[0].closed).toBe(true);
  notices.status(done);
  expect(shown).toHaveLength(2);
  expect(shown[1].closed).toBe(false);
});

test("answering one of two waits leaves the remaining notice open", () => {
  const { notices, shown, session } = fixture();
  notices.status({ ...ask, working: false, waiting: 2 });
  session.values.clear(); // The status comparison still protects the notice without storage.
  notices.status({ ...ask, working: false, waiting: 1 });
  expect(shown).toHaveLength(1);
  expect(shown[0].closed).toBe(false);
});

test("a resolved event closes its notice; finished work stays until the person is back or a new one comes", () => {
  const { notices, shown, page } = fixture();
  notices.status(ask);
  notices.status(working);
  expect(shown[0].closed).toBe(true);
  notices.status(done);
  notices.status(idle);
  expect(shown[1].closed).toBe(false);
  notices.status(message);
  expect(shown[1].closed).toBe(true);
  page.hidden = false;
  page.focused = true;
  notices.back();
  expect(shown[2].closed).toBe(true);
});

test("a click brings the tab forward, closes the notice and tells collab only that it was clicked", () => {
  const { notices, shown, page } = fixture();
  notices.status(message);
  shown[0].onclick?.();
  expect([page.focus, page.returned, shown[0].closed]).toEqual([1, 1, true]);
});

test("a click whose focus runs back() at once still tells collab", () => {
  const { notices, shown, page, env } = fixture();
  notices.status(message);
  env.focus = () => { page.focus++; page.hidden = false; page.focused = true; notices.back(); };
  shown[0].onclick?.();
  expect([page.focus, page.returned, shown[0].closed]).toEqual([1, 1, true]);
});

test("a late click on a replaced or resolved notice only brings the tab forward", () => {
  const replaced = fixture();
  replaced.notices.status(message);
  replaced.notices.status(failed);
  replaced.shown[0].onclick?.();
  expect([replaced.page.focus, replaced.page.returned, replaced.shown[1].closed]).toEqual([1, 0, false]);
  const resolved = fixture();
  resolved.notices.status(message);
  resolved.notices.status(working);
  resolved.shown[0].onclick?.();
  expect([resolved.page.focus, resolved.page.returned]).toEqual([1, 0]);
});

test("the body is cut at 120 characters", () => {
  const { notices, shown } = fixture();
  notices.status({ ...message, msg: "x".repeat(200) });
  expect(shown[0].options.body).toBe(`${"x".repeat(119)}…`);
});

test("the offer comes once, on the first return after a missed event, while the browser has not been asked", () => {
  const { notices, page } = fixture({ permission: "default", choice: null });
  page.hidden = false;
  page.focused = true;
  expect(notices.back()).toBe(false);
  page.hidden = true;
  notices.status({ ...ask, quiet: true });
  page.hidden = false;
  expect(notices.back()).toBe(false);
  page.hidden = true;
  notices.status(message);
  page.hidden = false;
  expect(notices.back()).toBe(true);
  expect(notices.back()).toBe(false);
  notices.notNow();
  page.hidden = true;
  notices.status(failed);
  page.hidden = false;
  expect(notices.back()).toBe(false);
});

test("a page of the desktop app has no bell, no offer and no notification of its own", () => {
  for (const [permission, choice] of [["default", null], ["granted", "on"]] as const) {
    const { env, page, shown } = fixture({ permission, choice });
    for (const native of [false, true]) {
      const notices = new SystemNotices({ ...env, session: new Memory(), native });
      page.focused = false;
      notices.status(ask);
      page.hidden = false;
      page.focused = true;
      expect(notices.back()).toBe(!native && permission === "default");
      expect(shown.length).toBe(permission === "granted" ? 1 : 0);
      expect(notifySwitch(notices, () => {}) === undefined).toBe(native);
    }
  }
});

test("the switch asks the browser only when turned on, and says why it stays off", async () => {
  const granted = fixture({ permission: "default", choice: null });
  expect(granted.notices.on).toBe(false);
  expect(await granted.notices.turnOn()).toBeUndefined();
  expect(granted.notices.on).toBe(true);
  granted.notices.turnOff();
  expect(granted.notices.on).toBe(false);
  const denied = fixture({ permission: "default", choice: null, answer: "denied" });
  expect(await denied.notices.turnOn()).toBe(texts.denied);
  expect(denied.notices.on).toBe(false);
  const none = new SystemNotices({ ...denied.env, Notification: undefined });
  expect(await none.turnOn()).toBe(texts.unsupported);
  expect(none.on).toBe(false);
});
