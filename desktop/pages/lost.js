// This window has no command: the app reads the button as a navigation and refuses it.
const group = new URLSearchParams(location.search);
const name = group.get("name");
/** The app starts a Docker project again by itself, or the person does. An SSH group has no `docker`.
 * @type {Record<string, { title: string; message: string; button?: string }>} */
const docker = {
  starting: { title: "Starting…", message: group.get("folder") ?? "" },
  lost: { title: "Connection lost", message: `The connection to ${name} ended. Its container still runs.`, button: "Reconnect" },
  stopped: { title: `${name} stopped`, message: "Its container ended by itself.", button: "Start again" },
  failed: { title: `${name} did not start in Docker`, message: "The Projects list says why.", button: "Start again" },
};
const ssh = { title: "Connection lost", message: `The connection to ${group.get("host")} ended. The group in ${group.get("folder")} may still be running there.`, button: "Reconnect" };
const { title, message, button } = docker[group.get("docker") ?? ""] ?? ssh;
const hint = /** @type {HTMLElement} */ (document.getElementById("connection-hint"));
const reload = /** @type {HTMLElement} */ (document.getElementById("connection-reload"));

document.title = /** @type {HTMLElement} */ (document.getElementById("connection-title")).textContent = title;
/** @type {HTMLElement} */ (document.getElementById("connection-message")).textContent = message;
hint.textContent = group.get("detail");
hint.hidden = !group.get("detail");
reload.textContent = button ?? "";
reload.hidden = !button;
if (!button) /** @type {HTMLElement} */ (document.querySelector(".connection-logo")).dataset.turn = "";
reload.addEventListener("click", () => { location.href = "collab-reconnect://group/"; });
