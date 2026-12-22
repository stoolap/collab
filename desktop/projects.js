const { invoke, transformCallback } = window.__TAURI_INTERNALS__;
const rows = document.getElementById("project-rows");
const empty = document.getElementById("project-empty");
const count = document.getElementById("projects-count");
const error = document.getElementById("projects-error");
const open = document.querySelector(".open-folder");
const icon = document.getElementById("folder-icon").content;
const quit = document.getElementById("quit-collab");
const stopDialog = document.getElementById("stop-dialog");
const addressDialog = document.getElementById("address-dialog");
const addressField = document.getElementById("address-field");
const addressError = document.getElementById("address-error");
const addressOpen = document.getElementById("address-open");
const cliNotice = document.getElementById("terminal-cli");
const cliHelp = document.getElementById("terminal-cli-help");
const cliDetail = document.getElementById("terminal-cli-detail");
const updateCard = document.getElementById("desktop-update");
const updateDetail = document.getElementById("update-detail");
const updateButtons = Array.from(updateCard.querySelectorAll("[data-update]"));
const cliPreference = "collab.desktop.dismissed-cli";
let cli;
let dismissedCli;
try { dismissedCli = localStorage.getItem(cliPreference); } catch { /* The notice still works in this window. */ }
const states = {
  attention: "M7 10a5 5 0 0 1 10 0v4l2 2H5l2-2zm3 9h4",
  running: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM10 8l6 4-6 4z",
  starting: "M12 3a9 9 0 1 1-9 9", stopping: "M12 3a9 9 0 1 1-9 9",
  stopped: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM9 9h6v6H9z",
  missing: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM12 7v5m0 4h.01",
};
let busy = false;
let dirty = false;
const updates = `__CHANNEL__:${transformCallback(message => { if (!message.end) requestRefresh(); })}`;

function node(tag, className, text = "") {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
}

function lineIcon(outline) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", outline);
  svg.append(path);
  return svg;
}

function item({ id, name, path, state, status: text, can_stop }) {
  const missing = state === "missing";
  const li = document.createElement("li");
  const row = node(missing ? "div" : "button", "project-row");
  const tile = node("span", "project-tile");
  tile.append(icon.cloneNode(true));
  const identity = node("span", "project-identity");
  const label = node("span", "project-name", name);
  const location = node("span", "project-path", path);
  label.title = name;
  location.title = path;
  identity.append(label, location);
  const status = node("span", "project-status");
  status.dataset.state = state;
  status.append(lineIcon(states[state]), text);
  row.append(tile, identity, status);
  if (missing) {
    const remove = node("button", "remove-project", "Remove");
    remove.type = "button";
    remove.setAttribute("aria-label", `Remove ${name} from the list`);
    remove.addEventListener("click", () => act("recent_remove", { id }, true));
    row.append(remove);
  } else {
    row.type = "button";
    row.addEventListener("click", () => act("recent_open", { id }));
    const arrow = node("span", "project-arrow");
    arrow.append(lineIcon("M4 12h15m-6-6 6 6-6 6"));
    row.append(arrow);
  }
  li.append(row);
  if (can_stop) {
    const stop = node("button", "stop-project", "Stop");
    stop.type = "button";
    stop.setAttribute("aria-label", `Stop ${name}`);
    stop.addEventListener("click", () => {
      stopDialog.dataset.id = id;
      stopDialog.returnValue = "cancel";
      document.getElementById("stop-title").textContent = `Stop ${name}?`;
      stopDialog.showModal();
    });
    li.append(stop);
  }
  return li;
}

function renderUpdate(update) {
  const active = document.activeElement;
  updateCard.hidden = !update || update.status === "disabled";
  if (updateCard.hidden) return;
  const release = update.version ? `Collab ${update.version}` : "Collab";
  const messages = {
    idle: "Check whether a new version of Collab is available.",
    checking: "Checking for and verifying an update…",
    current: "Collab is up to date.",
    ready: `${release} is ready to install.`,
    waiting_for_projects: `Stop running projects before installing ${release}, then try again.`,
    waiting_for_terminal: `Close terminal sessions using the packaged Collab CLI before installing ${release}, then try again.`,
    cancelled: "Update cancelled. Nothing was installed.",
    failed: update.version ? `Could not install ${release}. Check for an update to try again.` : "Could not check for an update. Try again.",
    installing: `Installing ${release}…`,
    relaunching: `Reopening ${release}…`,
    relaunch_failed: `${release} was installed but could not reopen.`,
  };
  const message = messages[update.status];
  if (updateDetail.textContent !== message) updateDetail.textContent = message;
  for (const button of updateButtons) button.hidden = !update.actions.includes(button.dataset.update);
  if (updateButtons.includes(active) && active.hidden) {
    (updateButtons.find(button => !button.hidden) ?? open).focus();
  }
}

async function refresh() {
  const { projects, version, show_quit, terminal_cli, update } = await invoke("recent_list");
  renderUpdate(update);
  cli = terminal_cli;
  cliNotice.hidden = !cli || cli.resolved === dismissedCli;
  if (!cliNotice.hidden) {
    document.getElementById("terminal-cli-found").textContent = cli.found;
    cliDetail.textContent = cli.bundled
      ? `To use the packaged CLI without changing your terminal setup, run the executable at ${cli.bundled}.`
      : "Move Collab to Applications and reopen it before using its CLI from the terminal.";
  }
  rows.replaceChildren(...projects.map(item));
  document.getElementById("app-version").textContent = `v${version}`;
  quit.hidden = !show_quit;
  rows.hidden = projects.length === 0;
  empty.hidden = !rows.hidden;
  count.hidden = rows.hidden;
  count.textContent = `${projects.length} ${projects.length === 1 ? "project" : "projects"}`;
  document.getElementById("projects-title").textContent = rows.hidden ? "Open your first project" : "Your projects";
  document.getElementById("projects-intro").textContent = rows.hidden ? "Choose the folder you want to work in." : "Continue a recent project or open another folder.";
}

function requestRefresh() {
  dirty = true;
  if (!busy) void act();
}

async function act(command, args, focusAfter = false) {
  if (busy) return;
  busy = true;
  error.hidden = true;
  try {
    if (command) await invoke(command, args);
    do {
      dirty = false;
      await refresh();
    } while (dirty);
    if (focusAfter) open.focus();
  } catch (problem) {
    error.textContent = String(problem);
    error.hidden = false;
  } finally {
    busy = false;
  }
}

open.prepend(icon.cloneNode(true));
empty.querySelector(".project-tile").append(icon.cloneNode(true));
open.addEventListener("click", () => act("recent_pick"));
quit.addEventListener("click", () => act("quit_app"));
for (const button of updateButtons) {
  button.addEventListener("click", () => act("desktop_update", { action: button.dataset.update }));
}
stopDialog.addEventListener("close", () => {
  if (stopDialog.returnValue === "stop") void act("recent_stop", { id: stopDialog.dataset.id });
});
document.getElementById("open-address").addEventListener("click", () => {
  addressError.hidden = true;
  addressDialog.showModal();
  addressField.select();
});
document.getElementById("address-cancel").addEventListener("click", () => addressDialog.close());
// The time names one attempt: a reloaded page must not use a number again.
let addressAttempt;
function addressPending(attempt) {
  addressAttempt = attempt;
  addressOpen.disabled = addressField.readOnly = attempt !== undefined;
  addressOpen.textContent = attempt ? "Opening…" : "Open";
}
// Cancel and Escape both close the dialog.
addressDialog.addEventListener("close", () => {
  if (!addressAttempt) return;
  void invoke("address_cancel", { attempt: addressAttempt });
  addressPending();
});
addressDialog.querySelector("form").addEventListener("submit", async event => {
  event.preventDefault();
  if (addressAttempt) return;
  const attempt = Date.now();
  addressPending(attempt);
  addressError.hidden = true;
  let failure;
  try {
    await invoke("address_open", { address: addressField.value, attempt });
  } catch (problem) {
    failure = String(problem);
  }
  if (attempt !== addressAttempt) return;
  addressPending();
  if (failure === undefined) return addressDialog.close();
  addressError.textContent = failure;
  addressError.hidden = false;
  addressField.focus();
});
window.addEventListener("focus", requestRefresh);
cliHelp.addEventListener("click", () => {
  cliDetail.hidden = !cliDetail.hidden;
  cliHelp.setAttribute("aria-expanded", String(!cliDetail.hidden));
});
document.getElementById("terminal-cli-dismiss").addEventListener("click", () => {
  dismissedCli = cli.resolved;
  try { localStorage.setItem(cliPreference, dismissedCli); } catch { /* Keep this window dismissed. */ }
  cliNotice.hidden = true;
  open.focus();
});
void act("recent_watch", { updates });
