// Runs in an address window before the group's own page. The web view refuses
// every notification there, so the app shows them. The page has no command: a
// text goes to the app as a navigation, which the app reads and refuses.
(() => {
  let current;
  let next;
  let leaving = false;
  let wait;

  // Windows asks the page before the app refuses the navigation. The page must
  // not hold it with its question about unsaved text.
  window.addEventListener("beforeunload", event => {
    if (!leaving) return;
    leaving = false;
    event.stopImmediatePropagation();
  }, true);

  // Of two navigations at once only the last arrives, so one goes per turn.
  const send = address => {
    if (!next) queueMicrotask(() => {
      const address = next;
      next = undefined;
      leaving = true;
      clearTimeout(wait);
      wait = setTimeout(() => { leaving = false; }, 500);
      window.location.href = address;
    });
    next = address;
  };

  window.Notification = class {
    static permission = "granted";
    static async requestPermission() { return "granted"; }
    onclick = null;

    constructor(title, { body = "" } = {}) {
      current = this;
      send(`collab-notice://show/?${new URLSearchParams({ title, body })}`);
    }

    close() {
      if (current !== this) return;
      current = undefined;
      send("collab-notice://close/");
    }
  };

  // The app calls this after a click on the notification.
  Object.defineProperty(window, "__collabNoticeClick", { value: () => { current?.onclick?.(); } });
})();
