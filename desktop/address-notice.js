// Runs in an address window before the group's own page. The web view refuses
// every notification there, so the app shows them. The page has no command: a
// text goes to the app as a navigation, which the app reads and refuses.
(() => {
  // The page's last notification, and the one that the system shows: over its limit the app keeps an earlier one.
  /** @typedef {{ onclick: (() => void) | null }} NativeNotice */
  /** @typedef {{ address: string, note?: NativeNotice }} NoticeRequest */
  /** @type {NativeNotice | undefined} */
  let current;
  /** @type {NativeNotice | undefined} */
  let shown;
  /** @type {NoticeRequest | undefined} */
  let asked;
  /** @type {NoticeRequest | undefined} */
  let next;
  let sending = false;
  let leaving = false;

  // Windows asks the page before the app refuses the navigation, while the
  // address is set. The page must not hold it with its question about unsaved text.
  // Windows calls the listeners in the order they were added, so this one comes before the page's own.
  window.addEventListener("beforeunload", event => {
    if (sending || leaving) event.stopImmediatePropagation();
  });

  // The app calls this before it takes the page away: the person has answered already.
  Object.defineProperty(window, "__collabLeave", { value: () => { leaving = true; } });

  // Of two navigations at once only the last arrives, so each waits for the app's answer to the one before.
  /** @param {NoticeRequest} request */
  const send = request => {
    if (asked) {
      next = request;
      return;
    }
    asked = request;
    sending = true;
    window.location.href = request.address;
    sending = false;
  };

  // The address page uses this shim in place of the browser's notification object.
  window.Notification = /** @type {typeof Notification} */ (/** @type {unknown} */ (class {
    static permission = "granted";
    static async requestPermission() { return "granted"; }
    /** @type {NativeNotice["onclick"]} */
    onclick = null;

    /** @param {string} title @param {NotificationOptions} [options] */
    constructor(title, { body = "" } = {}) {
      current = this;
      send({ note: this, address: `collab-notice://show/?${new URLSearchParams({ title, body })}` });
    }

    close() {
      if (current !== this) return;
      current = undefined;
      send({ address: "collab-notice://close/" });
    }
  }));

  // The app calls this after each request: whether the system now shows its notification.
  Object.defineProperty(window, "__collabNoticeAnswer", { value: /** @param {boolean} open */ open => {
    if (open) shown = asked?.note;
    asked = undefined;
    const request = next;
    next = undefined;
    if (request) send(request);
  } });

  // The app calls this after a click on the notification.
  Object.defineProperty(window, "__collabNoticeClick", { value: () => { shown?.onclick?.(); } });
})();
