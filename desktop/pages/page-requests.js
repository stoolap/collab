// Runs in each page before the page's own scripts. The page has no command for these
// requests: each one goes to the app as a navigation, which the app reads and refuses.
(() => {
  /** @typedef {{ address: string, done?: (open: boolean) => void }} PageRequest */
  /** The kinds in the order in which they wait. @type {PageRequestKind[]} */
  const kinds = ["press", "tabs", "bar", "room", "notice", "working", "waiting"];
  /** The last request of each kind that waits. @type {Map<PageRequestKind, PageRequest>} */
  const waiting = new Map();
  /** @type {PageRequest | undefined} */
  let asked;
  let sending = false;
  let gone = false;
  /** The page asked to load another one or itself again, and is still here. @type {Event | undefined} */
  let leaving;
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let limit;

  // Windows asks the page before the app refuses the navigation, while the
  // address is set. The page must not hold it with its question about unsaved text.
  // Windows calls the listeners in the order they were added, so this one comes before the page's own.
  window.addEventListener("beforeunload", event => {
    if (sending) {
      event.stopImmediatePropagation();
      return;
    }
    // A request now would take the place of that load, and the page would stay without its connection.
    leaving = event;
    clearTimeout(limit);
    limit = setTimeout(stay, 10_000);
  });
  // The load did not come: the person stays, or the app refused it.
  const stay = () => {
    leaving = undefined;
    clearTimeout(limit);
    if (!asked) next();
  };
  // Nothing tells the page that the person stays, but only then can they use it after its question.
  for (const kind of ["pointerdown", "keydown"]) {
    window.addEventListener(kind, event => { if (event.isTrusted && leaving?.defaultPrevented) stay(); }, true);
  }

  // Of two navigations at once only the last arrives, so each waits for the app's answer to the one before.
  /** @param {PageRequestKind} kind @param {string} address @param {PageRequest["done"]} [done] */
  const send = (kind, address, done) => {
    if (asked || leaving) {
      waiting.set(kind, { address, done });
      return;
    }
    asked = { address, done };
    sending = true;
    window.location.href = address;
    sending = false;
  };
  Object.defineProperty(window, "__collabRequest", { value: send });

  // The app calls this after each request: whether the system now shows its notification.
  Object.defineProperty(window, "__collabAnswer", { value: /** @param {boolean} open */ open => {
    const done = asked?.done;
    asked = undefined;
    done?.(open);
    if (!leaving) next();
  } });
  const next = () => {
    const kind = kinds.find(kind => waiting.has(kind));
    const request = kind && waiting.get(kind);
    if (!request) return;
    waiting.delete(kind);
    send(kind, request.address, request.done);
  };

  // A page that goes away takes its member bar down. The app knows that already, and a request must not stop the load.
  window.addEventListener("pagehide", () => {
    gone = true;
    clearTimeout(limit);
  });
  window.addEventListener("pageshow", () => {
    gone = false;
    stay();
  });

  // The page's member bar came on the screen or left it.
  window.addEventListener("member-bar", event => {
    if (gone || !("detail" in event) || typeof event.detail !== "boolean") return;
    send("bar", event.detail ? "collab-caption://bar/?on=1" : "collab-caption://bar/?on=0");
  });
  // The app wants to hide the tab row: leave this room for the window's buttons and say when it is on the screen.
  // The second frame starts after the first one is drawn. A page behind draws no frame, and nobody sees it.
  Object.defineProperty(window, "__collabHideTabs", { value: /** @param {number} room @param {number} turn @param {number} [right] */ (room, turn, right = 0) => {
    const root = document.documentElement;
    root.style.setProperty("--cb-window-controls", `${room}px`);
    if (right) root.style.setProperty("--cb-window-controls-right", `${right}px`);
    root.toggleAttribute("data-tabs-hidden", true);
    const drawn = () => { if (!gone) send("room", `collab-caption://room/?turn=${turn}`); };
    if (document.hidden) drawn();
    else requestAnimationFrame(() => requestAnimationFrame(drawn));
  } });
  window.addEventListener("show-tabs", () => send("tabs", "collab-caption://tabs/"));
  // A press on an empty part of the bar.
  window.addEventListener("window-drag", () => send("press", "collab-caption://drag/"));
  window.addEventListener("window-zoom", () => send("press", "collab-caption://zoom/"));
})();
