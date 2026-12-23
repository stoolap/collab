// The row only draws what the app sends. No project page gets this list.
const list = document.getElementById("tabs");
const all = document.getElementById("all-tabs");
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args).catch(console.error);
const STATES = { waiting: "waiting for you", finished: "task finished", working: "working", notice: "new notification", lost: "disconnected" };
/** The elements of each tab, by its label. A tab keeps them, so a redraw cannot end a press. */
const shown = new Map();
let drawn = false;
let visible = false;
const still = matchMedia("(prefers-reduced-motion: reduce), (forced-colors: active)");

function stopArrivals() {
  for (const { tab } of shown.values()) tab.removeAttribute("data-arrival");
}

function showMotion() {
  const moving = visible && !document.hidden;
  document.body.toggleAttribute("data-visible", moving);
  if (!moving || still.matches) stopArrivals();
}

document.addEventListener("visibilitychange", showMotion);
still.addEventListener("change", showMotion);

/** A press acts at once and keeps the keyboard in the project's page. The keyboard sends only a click. */
function onPress(button, act) {
  button.addEventListener("mousedown", event => {
    event.preventDefault();
    if (event.button === 0) act();
  });
  button.addEventListener("click", event => { if (event.detail === 0) act(); });
}

/** A press that moves less than this, in pixels, only selects its tab. */
const SLACK = 5;
/** The most that the row scrolls in one frame while a tab is held at its edge. */
const SCROLL = 12;
/** The width of a faded edge in tabs.css, in pixels. */
const FADE = 16;
/** The tab that the main button holds. `place` is where a release puts it, once the tab moves. */
let drag;

function onDrag(open, tab, label) {
  open.addEventListener("pointerdown", event => {
    if (event.button !== 0 || !event.isPrimary) return;
    open.setPointerCapture(event.pointerId);
    drag = { tab, label, start: event.clientX, pointer: event.clientX, grab: event.clientX - tab.getBoundingClientRect().left };
  });
  open.addEventListener("pointermove", event => {
    if (drag?.tab !== tab) return;
    // The release went to another app.
    if (!event.buttons) return endDrag(false);
    drag.pointer = event.clientX;
    if (drag.place === undefined) {
      if (Math.abs(drag.pointer - drag.start) < SLACK || shown.size < 2) return;
      list.toggleAttribute("data-dragging", true);
      tab.toggleAttribute("data-dragged", true);
      invoke("tab_drag");
    }
    moveDrag();
  });
  open.addEventListener("pointerup", () => endDrag(true));
  // It also comes after a release, when the drag is over.
  open.addEventListener("lostpointercapture", () => endDrag(false));
}

/** Put the held tab under the pointer. A tab that it covers by half makes room. */
function moveDrag() {
  const { tab } = drag;
  const tabs = [...list.children];
  const from = tabs.indexOf(tab);
  const width = tab.offsetWidth;
  // A transform does not change these.
  const start = other => other.offsetLeft - list.offsetLeft;
  const last = start(tabs.at(-1)) + tabs.at(-1).offsetWidth - width;
  const left = Math.max(0, Math.min(last, drag.pointer - drag.grab - list.getBoundingClientRect().left + list.scrollLeft));
  drag.place = 0;
  tabs.forEach((other, index) => {
    if (other === tab) return;
    const middle = start(other) + other.offsetWidth / 2;
    const before = index < from ? left >= middle : left + width > middle;
    if (before) drag.place++;
    other.style.transform = before === index < from ? "" : `translateX(${before ? -width : width}px)`;
  });
  tab.style.transform = `translateX(${left - start(tab)}px)`;

  cancelAnimationFrame(drag.frame);
  const under = Math.min(0, left - list.scrollLeft), over = Math.max(0, left + width - list.scrollLeft - list.clientWidth);
  const scrolled = list.scrollLeft;
  list.scrollLeft += Math.max(-SCROLL, Math.min(SCROLL, under + over));
  if (list.scrollLeft !== scrolled) drag.frame = requestAnimationFrame(moveDrag);
  fade();
}

/** The held tab takes its new place, or goes back. */
function endDrag(keep) {
  const { tab, label, place, frame } = drag ?? {};
  drag = undefined;
  if (place === undefined) return;
  cancelAnimationFrame(frame);
  list.removeAttribute("data-dragging");
  tab.removeAttribute("data-dragged");
  const tabs = [...list.children];
  for (const other of tabs) other.style.transform = "";
  const from = tabs.indexOf(tab);
  if (from >= 0) {
    // The app draws the same order when it answers.
    if (keep && place !== from) list.insertBefore(tab, tabs.filter(other => other !== tab)[place] ?? null);
    invoke("tab_move", { label, to: keep ? place : from });
  }
  // The drag can have scrolled the front tab away, and the app draws nothing when the order stays.
  fit();
}

addEventListener("keydown", event => {
  if (event.key === "Escape" && drag?.place !== undefined) endDrag(false);
});

function makeTab(label) {
  const [tab, open, dot, name, close] = ["div", "button", "span", "span", "button"].map(kind => document.createElement(kind));
  tab.className = "tab";
  tab.setAttribute("role", "presentation");
  open.type = close.type = "button";
  open.setAttribute("role", "tab");
  dot.className = "tab-dot";
  name.className = "tab-name";
  close.className = "tab-close";
  open.append(dot, name);
  tab.append(open, close);
  onPress(open, () => invoke("tab_show", { label }));
  onDrag(open, tab, label);
  // As in a browser, a close waits for the release on the same button.
  close.addEventListener("mousedown", event => event.preventDefault());
  close.addEventListener("click", () => invoke("tab_close", { label }));
  dot.addEventListener("animationend", event => {
    if (event.animationName === "tab-pop") tab.removeAttribute("data-arrival");
  });
  return { tab, open, dot, name, close, arrival: undefined };
}

window.collabTabs = snapshot => {
  const { rows } = snapshot;
  const canArrive = drawn && visible && snapshot.visible && !document.hidden && !still.matches;
  drawn = true;
  visible = snapshot.visible;
  showMotion();
  const labels = new Set(rows.map(row => row.label));
  for (const [label, { tab }] of shown) {
    if (labels.has(label)) continue;
    tab.remove();
    shown.delete(label);
  }
  rows.forEach((row, index) => {
    let parts = shown.get(row.label);
    if (!parts) shown.set(row.label, parts = makeTab(row.label));
    const { tab, open, dot, name, close } = parts;
    if (list.children[index] !== tab) {
      // Moving a node can restart its CSS animation. Treat its arrival as seen.
      tab.removeAttribute("data-arrival");
      list.insertBefore(tab, list.children[index] ?? null);
    }
    tab.toggleAttribute("data-front", row.front);
    open.setAttribute("aria-selected", String(row.front));
    const state = row.dot === "failed" ? `failed: ${row.failed_members.join(", ")}` : STATES[row.dot];
    const label = state ? `${row.name}, ${state}` : row.name;
    open.setAttribute("aria-label", label);
    open.title = label;
    name.textContent = row.name;
    dot.hidden = !row.dot;
    dot.dataset.dot = row.dot ?? "";
    close.hidden = !row.front || !row.close;
    close.setAttribute("aria-label", `Close ${row.name}`);
    const news = row.dot === "waiting" || row.dot === "finished" || row.dot === "notice" || row.dot === "failed";
    if (row.front || !news || tab.dataset.arrival !== row.dot) {
      tab.removeAttribute("data-arrival");
    }
    if (canArrive && !row.front && news && parts.arrival !== undefined && row.arrival !== parts.arrival) {
      if (tab.hasAttribute("data-arrival")) {
        tab.removeAttribute("data-arrival");
        // Finish the style change before starting a new arrival of the same colour.
        void tab.offsetWidth;
      }
      tab.dataset.arrival = row.dot;
    }
    parts.arrival = row.arrival;
  });
  fit();
  // The tabs around the held one can be others now.
  if (drag && !drag.tab.isConnected) endDrag(false);
  else if (drag?.place !== undefined) moveDrag();
};

/** Show the button of the menu while the narrowest tabs need more room than the row has. */
function fit() {
  // The list gets the button's room, and the 8px of its margins, back when the button goes.
  const full = list.scrollWidth > list.clientWidth + (all.hidden ? 0 : all.offsetWidth + 8);
  all.hidden = !full;
  if (full) {
    all.textContent = shown.size;
    all.setAttribute("aria-label", `All projects, ${shown.size} tabs`);
  }
  if (drag?.place === undefined) list.querySelector("[data-front]")?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  fade();
}

/** Fade an edge of the list that hides tabs, but not the front tab when it is at that edge. */
function fade() {
  const box = list.getBoundingClientRect(), front = list.querySelector("[data-front]")?.getBoundingClientRect();
  const clear = room => !front || Math.abs(room) >= FADE;
  list.toggleAttribute("data-more-left", list.scrollLeft > 1 && clear(front?.left - box.left));
  list.toggleAttribute("data-more-right", list.scrollWidth - list.clientWidth - list.scrollLeft > 1 && clear(box.right - front?.right));
}

list.addEventListener("scroll", fade, { passive: true });
addEventListener("resize", fit);
all.addEventListener("mousedown", event => event.preventDefault());
all.addEventListener("click", () => invoke("tab_menu", { left: all.getBoundingClientRect().left }));
onPress(document.getElementById("new-tab"), () => invoke("tab_new"));
// The app can draw a newer list before this answer comes.
invoke("tab_list").then(snapshot => { if (!drawn && snapshot) window.collabTabs(snapshot); });
