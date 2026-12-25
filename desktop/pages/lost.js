// This window has no command: the app reads the button as a navigation and refuses it.
const group = new URLSearchParams(location.search);
/** @type {HTMLElement} */ (document.getElementById("connection-message")).textContent = `The connection to ${group.get("host")} ended. The group in ${group.get("folder")} may still be running there.`;
/** @type {HTMLElement} */ (document.getElementById("connection-reload")).addEventListener("click", () => { location.href = "collab-reconnect://group/"; });
