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
const addressForm = addressDialog.querySelector("form");
const addressField = document.getElementById("address-field");
const addressError = document.getElementById("address-error");
const addressOpen = document.getElementById("address-open");
const cliNotice = document.getElementById("terminal-cli");
const cliHelp = document.getElementById("terminal-cli-help");
const cliDetail = document.getElementById("terminal-cli-detail");
const cliAction = document.getElementById("terminal-cli-action");
const cliDismiss = document.getElementById("terminal-cli-dismiss");
const cliShow = document.getElementById("terminal-cli-show");
const updateCard = document.getElementById("desktop-update");
const updateDetail = document.getElementById("update-detail");
const updateButtons = Array.from(updateCard.querySelectorAll("[data-update]"));
const cliPreference = "collab.desktop.dismissed-cli";
const cliActions = { undo: "Undo", set_up: "Set up again" };
let cli;
let cliAsked = false;
let dismissedCli;
try { dismissedCli = localStorage.getItem(cliPreference); } catch { /* The notice still works in this window. */ }
const states = {
  attention: "M7 10a5 5 0 0 1 10 0v4l2 2H5l2-2zm3 9h4",
  running: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM10 8l6 4-6 4z",
  starting: "M12 3a9 9 0 1 1-9 9", stopping: "M12 3a9 9 0 1 1-9 9",
  stopped: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM9 9h6v6H9z",
  missing: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM12 7v5m0 4h.01",
};
const forward = "M4 12h15m-6-6 6 6-6 6";
const globe = "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM2 12h20M12 2c5 5.5 5 14.5 0 20M12 2c-5 5.5-5 14.5 0 20";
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
    arrow.append(lineIcon(forward));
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

function addressItem(address) {
  const li = document.createElement("li");
  const row = node("button", "project-row");
  row.type = "button";
  // The dialog shows the wait, Cancel and any error.
  row.addEventListener("click", () => {
    showAddress(address);
    addressForm.requestSubmit();
  });
  const tile = node("span", "project-tile");
  tile.append(lineIcon(globe));
  const label = node("span", "project-name", address);
  label.title = address;
  const arrow = node("span", "project-arrow");
  arrow.append(lineIcon(forward));
  row.append(tile, label, node("span", "project-status", "Address"), arrow);
  const remove = node("button", "remove-project", "Remove");
  remove.type = "button";
  remove.setAttribute("aria-label", `Remove ${address} from the list`);
  remove.addEventListener("click", () => act("address_remove", { address }, true));
  li.append(row, remove);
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

// A card with no key shows only when the person asks for it.
function renderCli() {
  cliNotice.hidden = !cli || !(cliAsked || (cli.key && cli.key !== dismissedCli));
  cliShow.hidden = !cli || !cliNotice.hidden;
  if (cliNotice.hidden) return;
  document.getElementById("terminal-cli-title").textContent = cli.title;
  const lines = document.getElementById("terminal-cli-lines");
  const text = cli.lines.join("\n");
  // The window reads a changed text aloud, so keep an equal one.
  if (lines.dataset.text !== text) {
    lines.dataset.text = text;
    lines.replaceChildren(...cli.lines.map(line => {
      const p = document.createElement("p");
      p.append(...line.split("`").map((part, i) => i % 2 ? node("code", "", part) : part));
      return p;
    }));
  }
  const code = document.getElementById("terminal-cli-code");
  code.hidden = !cli.code;
  code.textContent = cli.code ?? "";
  cliAction.hidden = !cli.action;
  cliAction.textContent = cliActions[cli.action] ?? "";
  cliHelp.hidden = !cli.detail;
  cliDetail.textContent = cli.detail ?? "";
  if (!cli.detail) cliDetail.hidden = true;
}

async function refresh() {
  const { projects, addresses, version, show_quit, terminal_cli, update } = await invoke("recent_list");
  renderUpdate(update);
  cli = terminal_cli;
  renderCli();
  rows.replaceChildren(...projects.map(item));
  document.getElementById("app-version").textContent = `v${version}`;
  quit.hidden = !show_quit;
  rows.hidden = projects.length === 0;
  empty.hidden = !rows.hidden;
  count.hidden = rows.hidden;
  count.textContent = `${projects.length} ${projects.length === 1 ? "project" : "projects"}`;
  document.getElementById("address-rows").replaceChildren(...addresses.map(addressItem));
  document.getElementById("saved-addresses").hidden = addresses.length === 0;
  const [title, intro] = projects.length ? ["Your projects", "Continue a recent project or open another folder."]
    : addresses.length ? ["Open a project", "Choose a folder, or open a saved address."]
    : ["Open your first project", "Choose the folder you want to work in."];
  document.getElementById("projects-title").textContent = title;
  document.getElementById("projects-intro").textContent = intro;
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
function showAddress(address) {
  addressField.value = address;
  addressError.hidden = true;
  addressDialog.showModal();
  addressField.select();
}
document.getElementById("open-address").addEventListener("click", () => showAddress(addressField.value));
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
addressForm.addEventListener("submit", async event => {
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
cliDismiss.addEventListener("click", () => {
  cliAsked = false;
  if (cli.key) {
    dismissedCli = cli.key;
    try { localStorage.setItem(cliPreference, dismissedCli); } catch { /* Keep this window dismissed. */ }
  }
  renderCli();
  cliShow.focus();
});
cliShow.addEventListener("click", () => {
  cliAsked = true;
  renderCli();
  cliDismiss.focus();
});
cliAction.addEventListener("click", async () => {
  if (busy) return;
  // The result shows also when its card has no key. The shell can take seconds.
  cliAsked = true;
  cliAction.disabled = true;
  await act("terminal_command", { action: cli.action });
  cliAction.disabled = false;
  cliAction.focus();
});
void act("recent_watch", { updates });
