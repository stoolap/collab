const { invoke, transformCallback } = window.__TAURI_INTERNALS__;
// The markup test checks that projects.html provides each of these required elements.
/** @param {string} id */
const element = id => /** @type {HTMLElement} */ (document.getElementById(id));
const rows = element("project-rows");
const empty = element("project-empty");
const count = element("projects-count");
const projectsToggle = element("projects-toggle");
/** @type {RecentProject[]} */
let recentProjects = [];
let showAllProjects = false;
const error = element("projects-error");
const open = /** @type {HTMLButtonElement} */ (document.querySelector(".open-folder"));
const icon = /** @type {HTMLTemplateElement} */ (element("folder-icon")).content;
const quit = element("quit-collab");
const help = element("open-help");
const releases = element("open-releases");
const checkUpdates = element("check-updates");
const stopDialog = /** @type {HTMLDialogElement} */ (element("stop-dialog"));
const addressDialog = /** @type {HTMLDialogElement} */ (element("address-dialog"));
const addressForm = /** @type {HTMLFormElement} */ (addressDialog.querySelector("form"));
const addressField = /** @type {HTMLInputElement} */ (element("address-field"));
const addressError = element("address-error");
const addressOpen = /** @type {HTMLButtonElement} */ (element("address-open"));
const sshDialog = /** @type {HTMLDialogElement} */ (element("ssh-dialog"));
const sshForm = /** @type {HTMLFormElement} */ (sshDialog.querySelector("form"));
const sshHost = /** @type {HTMLInputElement} */ (element("ssh-host"));
const sshSecret = /** @type {HTMLInputElement} */ (element("ssh-secret"));
const sshFolder = /** @type {HTMLInputElement} */ (element("ssh-folder"));
const sshFolderError = element("ssh-folder-error");
const sshError = element("ssh-error");
const sshNotice = element("ssh-notice");
const sshNext = /** @type {HTMLButtonElement} */ (element("ssh-next"));
const sshCancel = element("ssh-cancel");
const cliNotice = element("terminal-cli");
const cliHelp = element("terminal-cli-help");
const cliDetail = element("terminal-cli-detail");
const cliAction = /** @type {HTMLButtonElement} */ (element("terminal-cli-action"));
const cliDismiss = element("terminal-cli-dismiss");
const cliShow = element("terminal-cli-show");
const updateCard = element("desktop-update");
const updateDetail = element("update-detail");
const updateCurrent = element("update-current");
// The card's buttons, then the one of the foot row.
const updateButtons = Array.from(/** @type {NodeListOf<HTMLButtonElement>} */ (document.querySelectorAll("[data-update]")));
/** @param {HTMLButtonElement} button */
const updateAction = button => /** @type {UpdateAction} */ (button.dataset.update);
const updateDialog = /** @type {HTMLDialogElement} */ (element("update-dialog"));
const updateClose = element("update-close");
const updateNext = element("update-next");
/** The person's own check that the app shows now. @type {number | null} */
let updateAsked = null;
/** The last one that opened the dialog. A list from before its close must not open it again. @type {number | null} */
let updateShown = null;
const cliPreference = "collab.desktop.dismissed-cli";
const cliActions = { undo: "Undo", set_up: "Set up again" };
/** @type {CliCard | null | undefined} */
let cli;
let cliAsked = false;
/** @type {string | null | undefined} */
let dismissedCli;
try { dismissedCli = localStorage.getItem(cliPreference); } catch { /* The notice still works in this window. */ }
const forward = "M4 12h15m-6-6 6 6-6 6";
const computer = "M3 5h18v11H3zM9 20h6m-3-4v4";
const cross = "m7 7 10 10M17 7 7 17";
const globe = "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM2 12h20M12 2c5 5.5 5 14.5 0 20M12 2c-5 5.5-5 14.5 0 20";
let busy = false;
let dirty = false;
/** The refresh that runs with no action. @type {Promise<void> | undefined} */
let refreshing;
let refreshFailed = false;
const updates = `__CHANNEL__:${transformCallback(/** @param {ChannelMessage<null>} message */ message => { if (!message.end) requestRefresh(); })}`;

/** @template {keyof HTMLElementTagNameMap} K @param {K} tag @param {string} className */
function node(tag, className, text = "") {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
}

// The words between two backticks are code. The rest shows as it is.
/** @param {string} text */
function coded(text) {
  return text.split(/`([^`]+)`/).map((part, i) => i % 2 ? node("code", "", part) : part);
}

/** The error of a dialog. The first sentence of `text` says what happened and the rest what to do.
 *  `detail` is not the app's own text, so it marks no code. It can come alone.
 *  @param {HTMLElement} box @param {string} text */
function showNotice(box, text, detail = "") {
  // A colon at the end leads to the detail, which has its own line.
  const [, happened = "", next = ""] = /^(.*?)(?:\. (.*)|\.|: )?$/s.exec(text) ?? [];
  drawNotice(box, text ? coded(happened) : [detail], coded(next), text && detail);
}

/** @param {HTMLElement} box @param {(Node | string)[]} happened @param {(Node | string)[]} next @param {string} detail */
function drawNotice(box, happened, next, detail) {
  const title = node("b", ""), rest = node("span", "");
  title.append(...happened);
  rest.append(...next);
  box.replaceChildren(...[title, rest, node("span", "notice-detail", detail)].filter(part => part.textContent));
  box.hidden = false;
}

/** @param {HTMLInputElement} field @param {HTMLElement} box @param {string} text An empty text takes the error away. */
function fieldError(field, box, text) {
  field.setAttribute("aria-invalid", String(!!text));
  box.replaceChildren(...coded(text));
  box.hidden = !text;
}

/** @param {string} outline */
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

function arrow() {
  const arrow = node("span", "project-arrow");
  arrow.append(lineIcon(forward));
  return arrow;
}

/** @param {RecentProject["state"]} state @param {string} text */
function projectStatus(state, text) {
  const status = node("span", "project-status", state === "attention" ? `${text} for you` : text);
  status.dataset.state = state;
  return status;
}

/** @param {RecentProject} project */
function item({ id, name, path, state, status: text, can_stop }) {
  const missing = state === "missing";
  const li = document.createElement("li");
  const row = node(missing ? "div" : "button", "project-row");
  const tile = node("span", "project-tile");
  tile.append(icon.cloneNode(true));
  row.append(tile, identity(name, path));
  // Most projects are stopped, so that state has no text.
  if (state !== "stopped") row.append(projectStatus(state, text));
  if (missing) {
    const remove = node("button", "remove-project", "Remove");
    remove.type = "button";
    remove.setAttribute("aria-label", `Remove ${name} from the list`);
    remove.addEventListener("click", () => act("recent_remove", { id }, true));
    row.append(remove);
  } else {
    (/** @type {HTMLButtonElement} */ (row)).type = "button";
    row.addEventListener("click", () => act("recent_open", { id }));
    if (!can_stop) row.append(arrow());
  }
  li.append(row);
  if (can_stop) {
    const stop = node("button", "stop-project", "Stop");
    stop.type = "button";
    stop.setAttribute("aria-label", `Stop ${name}`);
    stop.addEventListener("click", () => {
      stopDialog.dataset.id = id;
      stopDialog.returnValue = "cancel";
      element("stop-title").textContent = `Stop ${name}?`;
      stopDialog.showModal();
    });
    li.append(stop);
  }
  return li;
}

/** @param {string} outline @param {HTMLElement} label @param {number | undefined} waiting @param {string} named
 *  @param {() => void} open @param {() => void} forget */
function remoteItem(outline, label, waiting, named, open, forget) {
  const li = document.createElement("li");
  const row = node("button", "project-row");
  row.type = "button";
  row.addEventListener("click", open);
  const tile = node("span", "project-tile");
  tile.append(lineIcon(outline));
  row.append(tile, label);
  if (waiting) row.append(projectStatus("attention", `${waiting} waiting`));
  row.append(arrow());
  const remove = node("button", "remove-project");
  remove.type = "button";
  remove.append(lineIcon(cross));
  remove.setAttribute("aria-label", `Remove ${named} from the list`);
  remove.title = "Remove from the list";
  remove.addEventListener("click", forget);
  li.append(row, remove);
  return li;
}

/** @param {string} address @param {number | undefined} waiting */
function addressItem(address, waiting) {
  return remoteItem(globe, identity(address.replace(/^https?:\/\//, ""), address), waiting, address,
    () => openAddress(address), () => act("address_remove", { address }, true));
}

/** @param {string} name @param {string} detail */
function identity(name, detail) {
  const element = node("span", "project-identity");
  const label = node("span", "project-name", name);
  const more = node("span", "project-path", detail);
  label.title = name;
  more.title = detail;
  element.append(label, more);
  return element;
}

/** @param {SshPlace & { waiting?: number }} place */
function hostItem({ waiting, ...place }) {
  const { host, folder } = place;
  return remoteItem(computer, identity(folderName(folder), `${host}:${folder}`), waiting, `${folder} on ${host}`,
    () => connectSaved(place), () => act("ssh_remove", { place }, true));
}

/** The last part of a path on another computer. @param {string} folder */
function folderName(folder) {
  return folder.split("/").filter(Boolean).at(-1) ?? folder;
}

/** The dialog of the person's own check. @param {UpdateView["status"]} status @param {string} release @param {string} installed */
function renderUpdateDialog(status, release, installed) {
  /** @type {Partial<Record<UpdateView["status"], { title: string, detail?: string, problem?: string, close: string, next?: string }>>} */
  const steps = {
    checking: { title: "Checking for updates…", close: "Cancel" },
    current: { title: "Collab is up to date", detail: `Version ${installed}`, close: "Close" },
    ready: { title: `${release} is ready to install`, close: "Later", next: "Restart to update" },
    failed: { title: "Check for updates", problem: "Could not check for updates. Check your internet connection, then try again.", close: "Close", next: "Try again" },
  };
  const step = steps[status];
  if (updateAsked === null || !step) {
    if (updateDialog.open) updateDialog.close();
    return;
  }
  const { title, detail = "", problem = "", close, next = "" } = step;
  element("update-turning").hidden = status !== "checking";
  const notice = element("update-notice");
  if (!problem) {
    notice.replaceChildren();
    notice.hidden = true;
  } else if (notice.hidden) showNotice(notice, problem);
  /** @type {[HTMLElement, string][]} */
  const texts = [[element("update-dialog-title"), title], [element("update-dialog-detail"), detail], [updateClose, close], [updateNext, next]];
  // The window reads a changed text aloud, so keep an equal one.
  for (const [part, text] of texts) {
    if (part.textContent !== text) part.textContent = text;
    part.hidden = !text;
  }
  updateNext.dataset.action = status === "failed" ? "check" : "install";
  if (updateShown !== updateAsked && !updateDialog.open) updateDialog.showModal();
  updateShown = updateAsked;
  if (updateDialog.open && updateNext.hidden) updateClose.focus();
}

/** The dialog shows the person's own check. The card shows an update that the app found, and each install.
 *  @param {RecentList["update"]} update @param {string} installed @param {boolean} inFoot The app has no menu for the check. */
function renderUpdate(update, installed, inFoot) {
  const { status, version, actions, asked } = update ?? { status: "disabled", version: null, actions: [], asked: null };
  const release = version ? `Collab ${version}` : "Collab";
  updateAsked = asked;
  renderUpdateDialog(status, release, installed);
  const active = document.activeElement;
  // A status with no text shows no card.
  const messages = {
    disabled: "",
    idle: "",
    checking: "",
    current: "",
    ready: `${release} is ready to install.`,
    waiting_for_projects: `Stop running projects before installing ${release}, then try again.`,
    waiting_for_terminal: `Close terminal sessions using the packaged Collab CLI before installing ${release}, then try again.`,
    cancelled: "Update cancelled. Nothing was installed.",
    failed: `Could not install ${release}. Check for an update to try again.`,
    installing: `Installing ${release}…`,
    relaunching: `Reopening ${release}…`,
    relaunch_failed: `${release} was installed but could not reopen.`,
  };
  const message = asked === null ? messages[status] : "";
  const current = status === "current" ? "Up to date" : "";
  updateCard.hidden = !message;
  // The window reads a changed text aloud, so keep an equal one.
  if (updateDetail.textContent !== message) updateDetail.textContent = message;
  if (updateCurrent.textContent !== current) updateCurrent.textContent = current;
  // Behind the dialog, the foot row's button stays: the focus goes back to it.
  for (const button of updateButtons) button.hidden = button === checkUpdates
    ? !inFoot || (asked === null && !actions.includes("check")) : !actions.includes(updateAction(button));
  const focused = updateButtons.find(button => button === active);
  if (focused && (focused.hidden || (updateCard.hidden && updateCard.contains(focused)))) {
    (updateCard.hidden ? open : updateButtons.find(button => !button.hidden) ?? open).focus();
  }
}

// A card with no key shows only when the person asks for it.
function renderCli() {
  cliNotice.hidden = !cli || !(cliAsked || (cli.key && cli.key !== dismissedCli));
  cliShow.hidden = !cli || !cliNotice.hidden;
  if (!cli || cliNotice.hidden) return;
  element("terminal-cli-title").textContent = cli.title;
  const lines = element("terminal-cli-lines");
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
  const code = element("terminal-cli-code");
  code.hidden = !cli.code;
  code.textContent = cli.code ?? "";
  cliAction.hidden = !cli.action;
  cliAction.textContent = cli.action ? cliActions[cli.action] : "";
  cliHelp.hidden = !cli.detail;
  cliDetail.textContent = cli.detail ?? "";
  if (!cli.detail) cliDetail.hidden = true;
}

function renderProjects() {
  const folded = recentProjects.filter(({ state }, i) => i < 5 || (state !== "stopped" && state !== "missing"));
  const total = recentProjects.length;
  rows.replaceChildren(...(showAllProjects ? recentProjects : folded).map(item));
  rows.hidden = total === 0;
  empty.hidden = !rows.hidden;
  count.hidden = rows.hidden;
  count.textContent = `${total} ${total === 1 ? "project" : "projects"}`;
  projectsToggle.hidden = folded.length === total;
  projectsToggle.textContent = showAllProjects ? "Show fewer" : `Show all ${total} projects`;
  projectsToggle.setAttribute("aria-expanded", String(showAllProjects));
}

async function refresh() {
  const { projects, addresses, address_waiting, ssh: hosts, version, show_quit, show_help, terminal_cli, update } = await invoke("recent_list");
  renderUpdate(update, version, show_help);
  cli = terminal_cli;
  renderCli();
  recentProjects = projects;
  renderProjects();
  element("app-version").textContent = `v${version}`;
  quit.hidden = !show_quit;
  help.hidden = releases.hidden = !show_help;
  element("address-rows").replaceChildren(...addresses.map(address => addressItem(address, address_waiting?.[address])));
  element("saved-addresses").hidden = addresses.length === 0;
  element("open-ssh").hidden = !hosts;
  element("host-rows").replaceChildren(...(hosts?.places ?? []).map(hostItem));
  element("saved-hosts").hidden = !hosts?.places.length;
  if (hosts?.again) connectSsh(hosts.again.host, hosts.again, true);
  const [title, intro] = projects.length ? ["Projects", "Continue a project or open another folder."]
    : hosts?.places.length ? ["Open a project", "Choose a folder, or open a group you used before."]
    : addresses.length ? ["Open a project", "Choose a folder, or open a saved address."]
    : ["Open your first project", "Choose the folder you want to work in."];
  element("projects-title").textContent = title;
  element("projects-intro").textContent = intro;
}

function requestRefresh() {
  dirty = true;
  if (!busy) refreshing = act().finally(() => { refreshing = undefined; });
}

/** The app calls this too, when a folder from its dialog or its menu cannot open. @param {unknown} problem */
function showProblem(problem) {
  error.textContent = String(problem);
  error.hidden = false;
  refreshFailed = false;
}

/** @typedef {"recent_open" | "recent_remove" | "recent_stop" | "recent_pick" | "recent_watch" | "quit_app"
 *  | "start_help" | "start_releases" | "desktop_update" | "terminal_command" | "address_remove" | "ssh_remove"} ProjectCommand
 */
/** @param {[] | [...NativeCall<ProjectCommand>, focusAfter?: boolean]} call */
async function act(...call) {
  // The window's focus starts a refresh, so a press can come while it runs.
  if (call.length && refreshing) await refreshing;
  if (busy) return;
  busy = true;
  // The list refreshes when its tab comes to the front. That must not hide why a folder did not open.
  if (call.length || refreshFailed) error.hidden = true;
  try {
    if (call.length) await invoke(.../** @type {NativeCall<ProjectCommand>} */ (call.slice(0, 2)));
    do {
      dirty = false;
      await refresh();
    } while (dirty);
    if (call[2]) open.focus();
  } catch (problem) {
    showProblem(problem);
    refreshFailed = !call.length;
  } finally {
    busy = false;
  }
}

open.prepend(icon.cloneNode(true));
(/** @type {HTMLElement} */ (empty.querySelector(".project-tile"))).append(icon.cloneNode(true));
open.addEventListener("click", () => act("recent_pick"));
projectsToggle.addEventListener("click", () => {
  showAllProjects = !showAllProjects;
  renderProjects();
});
quit.addEventListener("click", () => act("quit_app"));
help.addEventListener("click", () => act("start_help"));
releases.addEventListener("click", () => act("start_releases"));
for (const button of updateButtons) {
  button.addEventListener("click", () => act("desktop_update", { action: updateAction(button) }));
}
updateNext.addEventListener("click", () => act("desktop_update", { action: /** @type {UpdateAction} */ (updateNext.dataset.action) }));
// The button and Escape both close the dialog. The app cancels a check that still runs.
updateDialog.addEventListener("close", () => {
  if (updateDialog.open) return;
  // The button that had the focus can be gone.
  if (document.activeElement === document.body) open.focus();
  if (updateAsked !== null) invoke("desktop_update", { action: "close" }).catch(showProblem);
});
stopDialog.addEventListener("close", () => {
  if (stopDialog.returnValue === "stop") void act("recent_stop", { id: /** @type {string} */ (stopDialog.dataset.id) });
});
/** @param {string} address */
function showAddress(address) {
  addressField.value = address;
  fieldError(addressField, addressError, "");
  if (!addressDialog.open) addressDialog.showModal();
  addressField.select();
}
/** Open a saved address. The app calls this too, for a row of its menu. The dialog shows the wait, Cancel and any error.
 *  @param {string} address */
function openAddress(address) {
  // Its own `close` event would come late and cancel the new attempt.
  if (addressAttempt) void invoke("address_cancel", { attempt: addressAttempt });
  addressPending();
  const open = /** @type {HTMLDialogElement | null} */ (document.querySelector("dialog[open]"));
  if (open !== addressDialog) open?.close();
  showAddress(address);
  addressForm.requestSubmit();
}
element("open-address").addEventListener("click", () => showAddress(addressField.value));
element("address-cancel").addEventListener("click", () => addressDialog.close());
// The time names one attempt: a reloaded page must not use a number again.
/** @type {number | undefined} */
let addressAttempt;
/** @param {number} [attempt] */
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
  fieldError(addressField, addressError, "");
  let failure;
  try {
    await invoke("address_open", { address: addressField.value, attempt });
  } catch (problem) {
    failure = String(problem);
  }
  if (attempt !== addressAttempt) return;
  addressPending();
  if (failure === undefined) return addressDialog.close();
  fieldError(addressField, addressError, failure);
  addressField.focus();
});
// One attempt to connect: its number as above, the host, the group it is for,
// and the questions of ssh that wait for an answer.
/** @typedef {{ attempt: number, host: string, wanted: SshPlace | undefined, again: boolean, picked: boolean, questions: SshQuestion[], folder: string }} SshAttempt */
/** @type {SshAttempt | undefined} */
let ssh;
/** The attempt that failed: the next one to the same host is for the same group. @type {SshAttempt | undefined} */
let failedSsh;
/** @typedef {"host" | "busy" | "opening" | "groups" | "folder" | "starting" | "start_waiting" | SshQuestion["step"]} SshDialogStep */
/** @type {Record<SshDialogStep, { title: () => string, detail?: string, next?: string, focus?: HTMLElement, place?: () => string | undefined }>} */
const sshSteps = {
  host: { title: () => "Connect over SSH", detail: "Open a group that runs on another computer.", next: "Connect", focus: sshHost },
  busy: { title: () => "Connecting…", place: () => ssh?.host, focus: sshCancel },
  opening: { title: () => "Opening…", place: () => ssh?.folder || ssh?.wanted?.folder, focus: sshCancel },
  secret: { title: () => `Sign in to ${ssh?.host}`, detail: "SSH asks this. Collab gives the answer to SSH and does not save it.", next: "Continue", focus: sshSecret },
  host_key: { title: () => `Trust ${ssh?.host}?`, detail: "SSH does not know this computer yet. Compare the fingerprint with one that you trust.", next: "Trust and connect", focus: sshCancel },
  confirm: { title: () => `SSH asks about ${ssh?.host}`, detail: "", next: "Allow", focus: sshCancel },
  groups: { title: () => `Groups on ${ssh?.host}`, detail: "", next: "Try again" },
  folder: { title: () => `Start a group on ${ssh?.host}`, next: "Start", focus: sshFolder },
  starting: { title: () => "Starting…", place: () => ssh?.folder, focus: sshCancel },
  start_waiting: { title: () => `Groups on ${ssh?.host}`, next: "Try again" },
};
/** What happened to the wanted group, and what to do. @type {Record<SshMissing["reason"], (name: string, host: string) => [string, string]>} */
const missingTexts = {
  not_running: (name, host) => [`${name} is not running on ${host}`, "Start it there, then try again."],
  no_answer: (name, host) => [`${name} did not answer on ${host} in time`, "It is running. Wait a moment, then try again."],
  no_room: (name, host) => [`${name} is not in the list from ${host}`, `Not all groups fit in the list. If ${name} runs there, stop a group that you do not need, then try again.`],
  unknown: (name, host) => [`${name} is not in the list from ${host}`, "Check that it runs there, then try again."],
  no_web: (name, host) => [`${name} cannot open in a window`, `Check it on ${host}, then try again.`],
};

/** @param {SshDialogStep} name */
function showSsh(name) {
  const step = sshSteps[name];
  sshDialog.dataset.step = name;
  for (const part of /** @type {NodeListOf<HTMLElement>} */ (sshDialog.querySelectorAll("[data-steps]"))) {
    part.hidden = !part.dataset.steps?.split(" ").includes(name);
  }
  element("ssh-title").textContent = step.title();
  const detail = element("ssh-detail");
  // The place can be longer than its two lines.
  detail.title = step.place?.() ?? "";
  detail.textContent = detail.title || step.detail || "";
  detail.hidden = !detail.textContent;
  sshNext.textContent = step.next ?? "";
  sshNext.disabled = name === "folder" && !sshFolder.value.trim();
  sshSecret.value = "";
  fieldError(sshHost, sshError, "");
  fieldError(sshFolder, sshFolderError, "");
  sshNotice.hidden = true;
  step.focus?.focus();
}

// ssh asks one question at a time, but one for each host on its way.
function askSsh() {
  const question = ssh?.questions[0];
  if (!question) return showSsh("busy");
  // A fingerprint is one part, so that the person can compare it in one line.
  element("ssh-prompt").replaceChildren(...question.text.split(/(SHA256:\S+)/).map((text, i) => {
    if (i % 2 === 0) return text;
    const fingerprint = document.createElement("span");
    fingerprint.textContent = text;
    return fingerprint;
  }));
  showSsh(question.step);
}

/** @param {string | boolean} answer */
function answerSsh(answer) {
  const question = ssh?.questions.shift();
  if (!ssh || !question) return;
  void invoke("ssh_answer", { attempt: ssh.attempt, question: question.question, answer }).catch(() => { /* ssh ended: its last step says why. */ });
  askSsh();
}

/** @param {SshGroup} group */
function groupItem({ id, folder, web, connected, why }) {
  const li = document.createElement("li");
  const row = node(web ? "button" : "div", "project-row");
  const text = identity(folderName(folder), folder);
  const note = web ? connected && "Another window is connected. Opening it here disconnects that one." : why || "It cannot open in a window.";
  if (note) text.append(node("span", "group-note", note));
  row.append(text);
  if (web) {
    (/** @type {HTMLButtonElement} */ (row)).type = "button";
    row.addEventListener("click", () => openGroup(id, folder));
    row.append(arrow());
  }
  li.append(row);
  return li;
}

/** @param {string} id @param {string} folder */
function openGroup(id, folder) {
  if (!ssh) return;
  // Picked by hand, so a failure leads back to the whole list.
  ssh.picked = true;
  ssh.folder = "";
  const { attempt, host } = ssh;
  ssh.wanted = { host, folder, id };
  showSsh("opening");
  invoke("ssh_open", { attempt, id }).catch(problem => failSsh(attempt, String(problem)));
}

/** @param {SshGroups | SshStartWaiting} result */
function showGroups(result) {
  const { groups, more } = result;
  const items = groups.map(groupItem);
  element("ssh-groups").replaceChildren(...items);
  element("ssh-more").textContent = more ? `${more} more ${more === 1 ? "group is" : "groups are"} not in this list.` : "";
  showSsh(result.step);
  element("ssh-groups").hidden = !items.length;
  if (result.step === "start_waiting" && ssh) {
    drawNotice(sshNotice, [`${result.name} is still starting on ${ssh.host}`], ["Wait a moment, then try again."], "");
    return sshNext.focus();
  }
  const missing = result.step === "groups" ? result.missing : null;
  sshNext.hidden = !missing;
  // The wanted group did not open, and Enter must not open another one: two groups can look the same.
  if (missing && ssh) {
    if (ssh.wanted?.host === ssh.host) ssh.folder = ssh.wanted.folder;
    // The name can have any character, so it is only text here.
    const [happened, next] = missingTexts[missing.reason](missing.name, ssh.host);
    drawNotice(sshNotice, [happened], [next], missing.why ?? "");
    return sshNext.focus();
  }
  const first = ssh?.wanted ? undefined : items.map(item => item.querySelector("button")).find(Boolean);
  (first ?? sshCancel).focus();
}

/** @type {Record<SshFolderError, (host: string) => string>} */
const folderErrors = {
  relative: () => "Type a path that starts with `/` or `~/`.",
  no_such_folder: host => `This folder does not exist on ${host}.`,
  not_a_folder: () => "This is not a folder.",
  cannot_read_folder: host => `Collab cannot read this folder on ${host}.`,
};

/** @param {Omit<SshFolder, "step">} result */
function showFolder({ folder, empty, error, notice }) {
  if (!ssh) return;
  const { host } = ssh;
  sshFolder.value = ssh.folder = folder;
  showSsh("folder");
  const detail = element("ssh-detail");
  detail.textContent = empty ? `No group runs on ${host}. Collab starts one in a folder there and opens it here.`
    : `Collab starts the group in a folder on ${host} and opens it here.`;
  detail.hidden = false;
  element("ssh-folder-hint").replaceChildren(...coded("Type a path that starts with `/` or `~/`."), ` The folder must exist on ${host}.`);
  fieldError(sshFolder, sshFolderError, error ? folderErrors[error](host) : "");
  if (notice?.kind === "failed") {
    drawNotice(sshNotice, [`${notice.name} did not start on ${host}`], ["Check the folder there, then start it again."], notice.detail);
  } else if (notice?.kind === "old_host") {
    drawNotice(sshNotice, [`Collab on ${host} cannot start a group yet`], coded("Run `collab update` there, or start the group there with `collab web serve DIR`."), "");
  }
}

/** End the attempt and ask for the host again. @param {number} attempt */
function endSsh(attempt) {
  if (ssh?.attempt !== attempt) return false;
  ssh = undefined;
  showSsh("host");
  return true;
}

/** @param {number} attempt @param {string} text @param {string} [detail] */
function failSsh(attempt, text, detail) {
  const failed = ssh;
  if (!endSsh(attempt)) return;
  failedSsh = failed?.picked ? undefined : failed;
  showNotice(sshNotice, text, detail);
}

/** The app calls this too, for a row of its menu. @param {SshPlace} place */
function connectSaved(place) {
  connectSsh(place.host, place);
}

// `wanted` is the group of a saved row, or of a lost window with `again`.
/** @param {string} host @param {SshPlace} [wanted] */
function connectSsh(host, wanted, again = false) {
  const open = /** @type {HTMLDialogElement | null} */ (document.querySelector("dialog[open]"));
  if (open !== sshDialog) {
    open?.close();
    sshDialog.showModal();
  }
  const attempt = Date.now();
  sshHost.value = host;
  ssh = { attempt, host, wanted, again, picked: false, questions: [], folder: "" };
  failedSsh = undefined;
  showSsh("busy");
  const steps = `__CHANNEL__:${transformCallback(/** @param {ChannelMessage<SshStep>} payload */ ({ message, end }) => {
    if (end || ssh?.attempt !== attempt) return;
    if (message.step === "failed") return failSsh(attempt, message.text, message.detail);
    if (message.step === "opened") {
      ssh = undefined;
      return sshDialog.close();
    }
    if (message.step === "opening") return showSsh("opening");
    if (message.step === "groups" || message.step === "start_waiting") return showGroups(message);
    if (message.step === "folder") return showFolder(message);
    if (message.step === "starting") {
      ssh.folder = message.folder;
      return showSsh("starting");
    }
    ssh.questions.push(message);
    if (ssh.questions.length === 1) askSsh();
  })}`;
  // The app refuses only the text of the host here. All else that fails is a step.
  invoke("ssh_connect", { host, wanted, again, attempt, steps }).catch(problem => {
    if (endSsh(attempt)) fieldError(sshHost, sshError, String(problem));
  });
}

element("open-ssh").addEventListener("click", () => {
  sshDialog.showModal();
  showSsh("host");
  sshHost.select();
});
// A host that the person types is a new wish.
sshHost.addEventListener("input", () => { failedSsh = undefined; });
sshFolder.addEventListener("input", () => {
  fieldError(sshFolder, sshFolderError, "");
  sshNext.disabled = !sshFolder.value.trim();
});
element("ssh-start-group").addEventListener("click", () => {
  if (ssh) showFolder({ folder: ssh.folder, empty: false, error: null, notice: null });
});
sshCancel.addEventListener("click", () => sshDialog.close());
// Cancel and Escape both close the dialog, and no is the answer to an open question.
sshDialog.addEventListener("close", () => {
  sshSecret.value = "";
  // The event comes late: the dialog can already show the next attempt.
  if (sshDialog.open) return;
  failedSsh = undefined;
  if (!ssh) return;
  void invoke("ssh_cancel", { attempt: ssh.attempt });
  ssh = undefined;
});
sshForm.addEventListener("submit", event => {
  event.preventDefault();
  const { step } = sshDialog.dataset;
  if (step === "host") {
    const host = sshHost.value.trim();
    const failed = failedSsh?.host === host ? failedSsh : undefined;
    connectSsh(host, failed?.wanted, failed?.again);
  } else if (step === "secret") answerSsh(sshSecret.value);
  else if (step === "host_key" || step === "confirm") answerSsh(true);
  else if (step === "groups" && ssh) connectSsh(ssh.host, ssh.wanted, ssh.again);
  else if (step === "folder" && ssh) {
    const { attempt, host } = ssh;
    const folder = sshFolder.value.trim();
    if (!folder) return;
    if (!folder.startsWith("/") && !folder.startsWith("~/")) {
      fieldError(sshFolder, sshFolderError, folderErrors.relative(host));
      return sshFolder.focus();
    }
    // This is a new choice, not a retry of the saved group.
    ssh.picked = true;
    ssh.wanted = undefined;
    ssh.again = false;
    ssh.folder = folder;
    showSsh("starting");
    void invoke("ssh_start", { attempt, folder }).catch(problem => failSsh(attempt, String(problem)));
  } else if (step === "start_waiting" && ssh) {
    const { attempt } = ssh;
    showSsh("starting");
    void invoke("ssh_start_retry", { attempt }).catch(problem => failSsh(attempt, String(problem)));
  }
});
window.addEventListener("focus", requestRefresh);
cliHelp.addEventListener("click", () => {
  cliDetail.hidden = !cliDetail.hidden;
  cliHelp.setAttribute("aria-expanded", String(!cliDetail.hidden));
});
cliDismiss.addEventListener("click", () => {
  cliAsked = false;
  if (cli?.key) {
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
  if ((busy && !refreshing) || !cli?.action) return;
  // The result shows also when its card has no key. The shell can take seconds.
  cliAsked = true;
  cliAction.disabled = true;
  await act("terminal_command", { action: cli.action });
  cliAction.disabled = false;
  cliAction.focus();
});
// page-requests.js sends these events to the app, as for the member bar of a project's page.
/** @param {string} name @param {boolean} [detail] */
const tell = (name, detail) => window.dispatchEvent(new CustomEvent(name, { detail }));
const showTabs = element("show-tabs");
showTabs.addEventListener("mousedown", event => event.preventDefault());
showTabs.addEventListener("click", event => {
  tell("show-tabs");
  // The button leaves with the focus of a press from the keyboard.
  if (event.detail === 0) open.focus();
});
const bar = /** @type {HTMLElement} */ (document.querySelector(".projects-bar"));
/** Whether the press is on the bar and not on its button. The shade of an open dialog covers the bar.
 * @param {MouseEvent} event */
const onBar = event => event.button === 0 && event.clientY < bar.getBoundingClientRect().bottom
  // Only the macOS app moves the window for the page. On Windows the system does it, and the page gets no press.
  && parseFloat(document.documentElement.style.getPropertyValue("--cb-window-controls")) > 0
  && !(/** @type {Element} */ (event.target)).closest("button, form");
/** The second press of a double click. @type {MouseEvent | undefined} */
let second;
window.addEventListener("mousedown", event => {
  second = undefined;
  if (!onBar(event)) return;
  // The focus stays where it is.
  event.preventDefault();
  if (event.detail === 1) tell("window-drag");
  else if (event.detail === 2) second = event;
});
window.addEventListener("mouseup", event => {
  if (event.detail === 2 && second?.clientX === event.clientX && second.clientY === event.clientY) tell("window-zoom");
  second = undefined;
});
tell("member-bar", true);
if (!document.hidden && document.activeElement === document.body) open.focus();
void act("recent_watch", { updates });
