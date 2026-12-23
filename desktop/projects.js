const { invoke, transformCallback } = window.__TAURI_INTERNALS__;
const rows = document.getElementById("project-rows");
const empty = document.getElementById("project-empty");
const count = document.getElementById("projects-count");
const error = document.getElementById("projects-error");
const open = document.querySelector(".open-folder");
const icon = document.getElementById("folder-icon").content;
const quit = document.getElementById("quit-collab");
const help = document.getElementById("start-help");
const stopDialog = document.getElementById("stop-dialog");
const addressDialog = document.getElementById("address-dialog");
const addressForm = addressDialog.querySelector("form");
const addressField = document.getElementById("address-field");
const addressError = document.getElementById("address-error");
const addressOpen = document.getElementById("address-open");
const sshDialog = document.getElementById("ssh-dialog");
const sshForm = sshDialog.querySelector("form");
const sshHost = document.getElementById("ssh-host");
const sshSecret = document.getElementById("ssh-secret");
const sshError = document.getElementById("ssh-error");
const sshNext = document.getElementById("ssh-next");
const sshCancel = document.getElementById("ssh-cancel");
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
const computer = "M3 5h18v11H3zM9 20h6m-3-4v4";
const globe ="M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM2 12h20M12 2c5 5.5 5 14.5 0 20M12 2c-5 5.5-5 14.5 0 20";
let busy = false;
let dirty = false;
const updates = `__CHANNEL__:${transformCallback(message => { if (!message.end) requestRefresh(); })}`;

function node(tag, className, text = "") {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
}

// The words between two backticks are code. The rest shows as it is.
function coded(text) {
  return text.split(/`([^`]+)`/).map((part, i) => i % 2 ? node("code", "", part) : part);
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
  const status = node("span", "project-status");
  status.dataset.state = state;
  status.append(lineIcon(states[state]), text);
  row.append(tile, identity(name, path), status);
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

function identity(name, detail) {
  const element = node("span", "project-identity");
  const label = node("span", "project-name", name);
  const more = node("span", "project-path", detail);
  label.title = name;
  more.title = detail;
  element.append(label, more);
  return element;
}

function hostItem({ host, folder }) {
  const li = document.createElement("li");
  const row = node("button", "project-row");
  row.type = "button";
  row.addEventListener("click", () => connectSsh(host, folder));
  const tile = node("span", "project-tile");
  tile.append(lineIcon(computer));
  const arrow = node("span", "project-arrow");
  arrow.append(lineIcon(forward));
  row.append(tile, identity(host, folder), node("span", "project-status", "SSH"), arrow);
  const remove = node("button", "remove-project", "Remove");
  remove.type = "button";
  remove.setAttribute("aria-label", `Remove ${folder} on ${host} from the list`);
  remove.addEventListener("click", () => act("ssh_remove", { place: { host, folder } }, true));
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
      p.append(...coded(line));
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
  const { projects, addresses, ssh: hosts, version, show_quit, show_help, terminal_cli, update } = await invoke("recent_list");
  renderUpdate(update);
  cli = terminal_cli;
  renderCli();
  rows.replaceChildren(...projects.map(item));
  document.getElementById("app-version").textContent = `v${version}`;
  quit.hidden = !show_quit;
  help.hidden = !show_help;
  rows.hidden = projects.length === 0;
  empty.hidden = !rows.hidden;
  count.hidden = rows.hidden;
  count.textContent = `${projects.length} ${projects.length === 1 ? "project" : "projects"}`;
  document.getElementById("address-rows").replaceChildren(...addresses.map(addressItem));
  document.getElementById("saved-addresses").hidden = addresses.length === 0;
  document.getElementById("open-ssh").hidden = !hosts;
  document.getElementById("host-rows").replaceChildren(...(hosts?.places ?? []).map(hostItem));
  document.getElementById("saved-hosts").hidden = !hosts?.places.length;
  if (hosts?.again) connectSsh(hosts.again.host, hosts.again.folder, true);
  const [title, intro] = projects.length ? ["Your projects", "Continue a recent project or open another folder."]
    : hosts?.places.length ?["Open a project", "Choose a folder, or open a group you used before."]
    : addresses.length ? ["Open a project", "Choose a folder, or open a saved address."]
    : ["Open your first project", "Choose the folder you want to work in."];
  document.getElementById("projects-title").textContent = title;
  document.getElementById("projects-intro").textContent = intro;
}

function requestRefresh() {
  dirty = true;
  if (!busy) void act();
}

/** The app calls this too, when a folder cannot open after its dialog closed. */
function showProblem(problem) {
  error.textContent = String(problem);
  error.hidden = false;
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
    showProblem(problem);
  } finally {
    busy = false;
  }
}

open.prepend(icon.cloneNode(true));
empty.querySelector(".project-tile").append(icon.cloneNode(true));
open.addEventListener("click", () => act("recent_pick"));
quit.addEventListener("click", () => act("quit_app"));
document.getElementById("open-help").addEventListener("click", () => act("start_help"));
document.getElementById("open-releases").addEventListener("click", () => act("start_releases"));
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
// One attempt to connect: its number as above, the host, the saved group it
// is for, and the questions of ssh that wait for an answer.
let ssh;
const sshSteps = {
  host: { title: () => "Connect over SSH", detail: "Open a group that runs on another computer.", next: "Connect", focus: sshHost },
  busy: { title: () => "Connecting…", place: () => ssh.host, focus: sshCancel },
  opening: { title: () => "Opening…", place: () => ssh.folder, focus: sshCancel },
  secret: { title: () => `Sign in to ${ssh.host}`, detail: "SSH asks this. Collab gives the answer to SSH and does not save it.", next: "Continue", focus: sshSecret },
  host_key: { title: () => `Trust ${ssh.host}?`, detail: "SSH does not know this computer yet. Compare the fingerprint with one that you trust.", next: "Trust and connect", focus: sshCancel },
  confirm: { title: () => `SSH asks about ${ssh.host}`, detail: "", next: "Allow", focus: sshCancel },
  groups: { title: () => `Groups on ${ssh.host}`, detail: "" },
};

function showSsh(name) {
  const step = sshSteps[name];
  sshDialog.dataset.step = name;
  for (const part of sshDialog.querySelectorAll("[data-steps]")) part.hidden = !part.dataset.steps.split(" ").includes(name);
  document.getElementById("ssh-title").textContent = step.title();
  const detail = document.getElementById("ssh-detail");
  // The place can be longer than its two lines.
  detail.title = step.place?.() ?? "";
  detail.textContent = detail.title || step.detail;
  detail.hidden = !detail.textContent;
  sshNext.textContent = step.next ?? "";
  sshSecret.value = "";
  sshError.hidden = true;
  step.focus?.focus();
}

// ssh asks one question at a time, but one for each host on its way.
function askSsh() {
  const [question] = ssh.questions;
  if (!question) return showSsh("busy");
  // A fingerprint is one part, so that the person can compare it in one line.
  document.getElementById("ssh-prompt").replaceChildren(...question.text.split(/(SHA256:\S+)/).map((text, i) => {
    if (i % 2 === 0) return text;
    const fingerprint = document.createElement("span");
    fingerprint.textContent = text;
    return fingerprint;
  }));
  showSsh(question.step);
}

function answerSsh(answer) {
  const { question } = ssh.questions.shift();
  void invoke("ssh_answer", { attempt: ssh.attempt, question, answer }).catch(() => { /* ssh ended: its last step says why. */ });
  askSsh();
}

function groupItem({ id, folder, web, connected, why }) {
  const li = document.createElement("li");
  const row = node(web ? "button" : "div", "project-row");
  const name = folder.split("/").filter(Boolean).at(-1) ?? folder;
  const text = identity(name, folder);
  const note = web ? connected && "Another window is connected. Opening it here disconnects that one." : why || "It cannot open in a window.";
  if (note) text.append(node("span", "group-note", note));
  row.append(text);
  if (web) {
    row.type = "button";
    row.addEventListener("click", () => openGroup(id, folder));
    const arrow = node("span", "project-arrow");
    arrow.append(lineIcon(forward));
    row.append(arrow);
  }
  li.append(row);
  return li;
}

function openGroup(id, folder) {
  ssh.folder = folder;
  showSsh("opening");
  const { attempt } = ssh;
  invoke("ssh_open", { attempt, id }).catch(problem => failSsh(attempt, String(problem)));
}

function showGroups({ groups, more }) {
  const wanted = groups.find(group => group.folder === ssh.folder && group.web);
  // After a lost connection the host can still count this app's own window.
  if (wanted && (ssh.again || !wanted.connected)) return openGroup(wanted.id, wanted.folder);
  document.getElementById("ssh-groups").replaceChildren(...groups.map(groupItem));
  document.getElementById("ssh-more").textContent = more ? `${more} more ${more === 1 ? "group is" : "groups are"} not in this list.` : "";
  showSsh("groups");
  (document.querySelector("#ssh-groups button") ?? sshCancel).focus();
}

// `detail` is not the app's own text, so it marks no code.
function failSsh(attempt, text, detail = "") {
  if (ssh?.attempt !== attempt) return;
  ssh = undefined;
  showSsh("host");
  sshError.replaceChildren(...coded(text), detail);
  sshError.hidden = false;
}

// `folder` is the group of a saved row, or of a lost window with `again`.
function connectSsh(host, folder, again = false) {
  const open = document.querySelector("dialog[open]");
  if (open !== sshDialog) {
    open?.close();
    sshDialog.showModal();
  }
  const attempt = Date.now();
  sshHost.value = host;
  ssh = { attempt, host, folder, again, questions: [] };
  showSsh("busy");
  const steps = `__CHANNEL__:${transformCallback(({ message, end }) => {
    if (end || ssh?.attempt !== attempt) return;
    if (message.step === "failed") return failSsh(attempt, message.text, message.detail);
    if (message.step === "opened") {
      ssh = undefined;
      return sshDialog.close();
    }
    if (message.step === "groups") return showGroups(message);
    ssh.questions.push(message);
    if (ssh.questions.length === 1) askSsh();
  })}`;
  invoke("ssh_connect", { host, folder, attempt, steps }).catch(problem => failSsh(attempt, String(problem)));
}

document.getElementById("open-ssh").addEventListener("click", () => {
  sshDialog.showModal();
  showSsh("host");
  sshHost.select();
});
sshCancel.addEventListener("click", () => sshDialog.close());
// Cancel and Escape both close the dialog, and no is the answer to an open question.
sshDialog.addEventListener("close", () => {
  sshSecret.value = "";
  // The event comes late: the dialog can already show the next attempt.
  if (!ssh || sshDialog.open) return;
  void invoke("ssh_cancel", { attempt: ssh.attempt });
  ssh = undefined;
});
sshForm.addEventListener("submit", event => {
  event.preventDefault();
  const { step } = sshDialog.dataset;
  if (step === "host") connectSsh(sshHost.value.trim());
  else if (step === "secret") answerSsh(sshSecret.value);
  else if (step === "host_key" || step === "confirm") answerSsh(true);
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
