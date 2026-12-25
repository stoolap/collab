// Runs in an address window after page-requests.js and before the group's own page.
// The web view refuses every notification there, so the app shows them.
(() => {
  // The page's last notification, and the one that the system shows: over its limit the app keeps an earlier one.
  /** @typedef {{ onclick: (() => void) | null }} NativeNotice */
  /** @type {NativeNotice | undefined} */
  let current;
  /** @type {NativeNotice | undefined} */
  let shown;
  let leaving = false;

  window.addEventListener("beforeunload", event => {
    if (leaving) event.stopImmediatePropagation();
  });

  // The app calls this before it takes the page away: the person has answered already.
  Object.defineProperty(window, "__collabLeave", { value: () => { leaving = true; } });

  window.addEventListener("collab-working", event => {
    if (!("detail" in event) || typeof event.detail !== "boolean") return;
    window.__collabRequest("working", event.detail ? "collab-notice://working/?on=1" : "collab-notice://working/?on=0");
  });

  window.addEventListener("collab-waiting", event => {
    if (!("detail" in event) || typeof event.detail !== "number" || !Number.isInteger(event.detail) || event.detail < 0 || event.detail > 99) return;
    window.__collabRequest("waiting", `collab-notice://waiting/?count=${event.detail}`);
  });

  // The address page uses this shim in place of the browser's notification object.
  window.Notification = /** @type {typeof Notification} */ (/** @type {unknown} */ (class {
    static permission = "granted";
    static async requestPermission() { return "granted"; }
    /** @type {NativeNotice["onclick"]} */
    onclick = null;

    /** @param {string} title @param {NotificationOptions} [options] */
    constructor(title, { body = "" } = {}) {
      current = this;
      window.__collabRequest("notice", `collab-notice://show/?${new URLSearchParams({ title, body })}`, open => {
        if (open) shown = this;
      });
    }

    close() {
      if (current !== this) return;
      current = undefined;
      window.__collabRequest("notice", "collab-notice://close/");
    }
  }));

  // The app calls this after a click on the notification.
  Object.defineProperty(window, "__collabNoticeClick", { value: () => { shown?.onclick?.(); } });
})();
