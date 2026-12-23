// The row only draws what the app sends. No project page gets this list.
const list = document.getElementById("tabs");
const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args).catch(console.error);
const STATES = { waiting: "waiting for you", working: "working", lost: "disconnected" };
/** The elements of each tab, by its label. A tab keeps them, so a redraw cannot end a press. */
const shown = new Map();
let drawn = false;

/** A press acts at once and keeps the keyboard in the project's page. The keyboard sends only a click. */
function onPress(button, act) {
  button.addEventListener("mousedown", event => {
    event.preventDefault();
    if (event.button === 0) act();
  });
  button.addEventListener("click", event => { if (event.detail === 0) act(); });
}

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
  // As in a browser, a close waits for the release on the same button.
  close.addEventListener("mousedown", event => event.preventDefault());
  close.addEventListener("click", () => invoke("tab_close", { label }));
  return { tab, open, dot, name, close };
}

window.collabTabs = rows => {
  drawn = true;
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
    if (list.children[index] !== tab) list.insertBefore(tab, list.children[index] ?? null);
    tab.toggleAttribute("data-front", row.front);
    open.setAttribute("aria-selected", String(row.front));
    open.setAttribute("aria-label", row.dot ? `${row.name}, ${STATES[row.dot]}` : row.name);
    open.title = name.textContent = row.name;
    dot.hidden = !row.dot;
    dot.dataset.dot = row.dot ?? "";
    close.hidden = !row.front || !row.close;
    close.setAttribute("aria-label", `Close ${row.name}`);
    if (row.front) tab.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  });
};

onPress(document.getElementById("new-tab"), () => invoke("tab_new"));
// The app can draw a newer list before this answer comes.
invoke("tab_list").then(rows => { if (!drawn && rows) window.collabTabs(rows); });
