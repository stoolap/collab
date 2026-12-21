const { invoke } = window.__TAURI_INTERNALS__;
const rows = document.getElementById("project-rows");
const empty = document.getElementById("project-empty");
const count = document.getElementById("projects-count");
const error = document.getElementById("projects-error");
const open = document.querySelector(".open-folder");
const icon = document.getElementById("folder-icon").content;
let busy = false;

function node(tag, className, text = "") {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
}

function item({ id, name, path, state }) {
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
  const status = node("span", "project-status", missing ? "Folder missing" : state === "running" ? "Running" : "Not running here");
  status.dataset.state = state;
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
    const arrow = node("span", "project-arrow", "›");
    arrow.setAttribute("aria-hidden", "true");
    row.append(arrow);
  }
  li.append(row);
  return li;
}

async function refresh() {
  const projects = await invoke("recent_list");
  rows.replaceChildren(...projects.map(item));
  rows.hidden = projects.length === 0;
  empty.hidden = !rows.hidden;
  count.hidden = rows.hidden;
  count.textContent = `${projects.length} ${projects.length === 1 ? "project" : "projects"}`;
  document.getElementById("projects-title").textContent = rows.hidden ? "Open your first project" : "Your projects";
  document.getElementById("projects-intro").textContent = rows.hidden ? "Choose the folder you want to work in." : "Continue a recent project or open another folder.";
}

async function act(command, args, focusAfter = false) {
  if (busy) return;
  busy = true;
  error.hidden = true;
  try {
    if (command) await invoke(command, args);
    await refresh();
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
window.addEventListener("focus", () => act());
void act();
