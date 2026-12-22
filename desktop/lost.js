// This window has no command: the app reads the button as a navigation and refuses it.
const group = new URLSearchParams(location.search);
document.getElementById("connection-title").textContent = `The connection to ${group.get("host")} ended`;
document.getElementById("connection-hint").textContent = `The group in ${group.get("folder")} may still be running there.`;
document.getElementById("connection-reload").addEventListener("click", () => { location.href = "collab-reconnect://group/"; });
