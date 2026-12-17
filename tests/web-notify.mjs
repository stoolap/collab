import assert from "node:assert/strict";

// A fake Notification and page focus, kept in the tab's session storage so a reload keeps them.
export const fakeNotifications = `(() => {
  const read = (key, fallback) => JSON.parse(sessionStorage.getItem(key) ?? JSON.stringify(fallback));
  window.fakeView = read('fake view', { hidden: false, focused: true });
  window.setView = (hidden, focused) => {
    fakeView = { hidden, focused };
    sessionStorage.setItem('fake view', JSON.stringify(fakeView));
    document.dispatchEvent(new Event('visibilitychange'));
    if (focused) window.dispatchEvent(new Event('focus'));
  };
  Object.defineProperty(Document.prototype, 'hidden', { get: () => fakeView.hidden, configurable: true });
  Object.defineProperty(Document.prototype, 'visibilityState', { get: () => fakeView.hidden ? 'hidden' : 'visible', configurable: true });
  Document.prototype.hasFocus = () => fakeView.focused;
  window.fakeNotes = [];
  window.Notification = class {
    static permission = sessionStorage.getItem('fake permission') ?? 'default';
    static async requestPermission() {
      Notification.permission = 'granted';
      sessionStorage.setItem('fake permission', 'granted');
      return 'granted';
    }
    constructor(title, options = {}) {
      this.title = title;
      this.options = options;
      this.closed = false;
      fakeNotes.push(this);
      sessionStorage.setItem('fake notes', JSON.stringify([...read('fake notes', []), { title, body: options.body, icon: options.icon }]));
    }
    close() { this.closed = true; }
  };
})();`;

export async function verifyNotifications({ root, send, dom, click, until, shot, post }) {
  const bell = `${root}?.querySelector('[data-role="collab.notify"]')`;
  const notes = () => dom("JSON.parse(sessionStorage.getItem('fake notes') ?? '[]')");
  const seen = text => until(`the tab saw "${text}"`, async () => (await dom("sessionStorage.getItem('collab-web.1 status') ?? ''")).includes(text));
  const clearOfComposer = label => until(label, () => dom(`(() => {
    const offer = document.querySelector('#offer').getBoundingClientRect();
    const dock = ${root}.querySelector('.sf-dock').getBoundingClientRect();
    return !document.querySelector('#offer').hidden && offer.height > 0 && offer.bottom <= dock.top && offer.top >= 0;
  })()`));

  await until("the notifications switch in the composer bar", () => dom(`${bell}?.getAttribute('aria-pressed') === 'false'`));
  assert.equal(await dom(`${bell}.title`), "Notifications: off");
  await shot("notify-switch-1120");

  // A message while the tab is hidden: notifications are off, so the offer comes on return.
  await dom("setView(true, false), null");
  post("@robin First notice fixture");
  await seen("First notice fixture");
  assert.deepEqual(await notes(), []);
  await dom("setView(false, true), null");
  await clearOfComposer("the offer above the composer");
  assert.equal(await dom("document.querySelector('#offer-text').textContent"),
    "Get a notification when a member needs you and this tab is in the background.");
  await shot("notify-offer-1120");
  await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 640, deviceScaleFactor: 1, mobile: false });
  await clearOfComposer("the offer above the narrow composer");
  await shot("notify-offer-360");
  await send("Emulation.setDeviceMetricsOverride", { width: 1120, height: 700, deviceScaleFactor: 1, mobile: false });
  await click("document.querySelector('#offer-on')");
  await until("the switch on and the offer gone", () => dom(`${bell}?.getAttribute('aria-pressed') === 'true' && document.querySelector('#offer').hidden`));

  // A new message while hidden: one notification, with the logo.
  await dom("setView(true, false), null");
  post("@robin Second notice fixture");
  await until("a notification for the second message", async () => (await notes()).length === 1);
  const [note] = await notes();
  assert.equal(note.title, "Collab");
  assert.match(note.body, /Second notice fixture/);
  assert.match(note.icon ?? "", /^blob:/, "the notification carries the Collab logo");

  // A reload, still hidden: the same event is not told again.
  await send("Page.reload");
  await until("the reloaded tab", () => dom(`Boolean(${bell})`), 20000);
  await seen("Second notice fixture");
  await new Promise(resolve => setTimeout(resolve, 500));
  assert.equal((await notes()).length, 1, "a reload must not notify of the same event again");

  // Another app in front: the tab stays visible and the click still opens the message.
  await dom("setView(false, false), null");
  post("@robin Third notice fixture");
  await until("a notification for the third message", async () => (await notes()).length === 2);
  await dom("setView(false, true), fakeNotes.at(-1).onclick(), null");
  await until("the clicked notice opens its message", () => dom(`${root}?.querySelector('[data-id^="layer.inbox"]')?.textContent.includes('Third notice fixture') ?? false`));
  await shot("notify-opened-1120");

  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  await shot("notify-opened-1120-dark");
  await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 640, deviceScaleFactor: 1, mobile: false });
  await shot("notify-switch-360-dark");
  await send("Emulation.setEmulatedMedia", { features: [] });
  await shot("notify-switch-360");
}
