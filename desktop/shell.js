const heading = /** @type {HTMLElement} */ (document.getElementById("connection-title"));
const message = /** @type {HTMLElement} */ (document.getElementById("connection-message"));
const { invoke } = window.__TAURI_INTERNALS__;

/** @param {string} reason */
function stopped(reason) {
  heading.textContent = "Collab stopped";
  heading.hidden = false;
  message.textContent = reason;
}

async function poll() {
  try {
    const view = await invoke("startup_view");
    if (view !== null) stopped(view);
    else setTimeout(poll, 100);
  } catch (error) {
    stopped(String(error));
  }
}

void poll();
