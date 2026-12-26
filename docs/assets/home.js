import { searchShortcut } from "./search.js";

for (const button of document.querySelectorAll("[data-copy]")) {
  if (!navigator.clipboard) continue;
  button.hidden = false;
  button.onclick = async () => {
    try {
      await navigator.clipboard.writeText(button.previousElementSibling.textContent);
      button.textContent = "Copied";
    } catch {
      button.textContent = "Not copied";
    }
  };
}

const session = document.querySelector("[data-session-frame]");
if (session) {
  const loader = session.querySelector(".session-loading");
  const error = session.querySelector(".player-error");
  const retry = session.querySelector("[data-session-retry]");
  loader.querySelectorAll("circle").forEach((dot, i) => dot.style.setProperty("--dot-delay", `${30 * i}ms`));
  function load() {
    const frame = document.createElement("iframe");
    const restoreFocus = document.activeElement === retry;
    frame.title = "Paper Kite sample session in Collab";
    frame.src = session.dataset.sessionFrame;
    frame.inert = true;
    error.hidden = true;
    loader.hidden = false;
    frame.addEventListener("replay-error", () => {
      frame.remove();
      loader.hidden = true;
      error.hidden = false;
      if (restoreFocus) retry.focus({ preventScroll: true });
    }, { once: true });
    frame.addEventListener("load", () => {
      if (!frame.contentDocument?.querySelector("#site-playback[data-started]")) frame.dispatchEvent(new Event("replay-error"));
    }, { once: true });
    frame.addEventListener("replay-ready", () => {
      frame.contentWindow.addEventListener("keydown", searchShortcut, { capture: true });
      loader.hidden = true;
      frame.inert = false;
      frame.dataset.ready = "";
      document.querySelector("[data-drawn-copy]").hidden = false;
      if (restoreFocus) frame.contentDocument.querySelector("[data-play]").focus({ preventScroll: true });
    }, { once: true });
    session.append(frame);
  }
  retry.onclick = load;
  requestAnimationFrame(() => requestAnimationFrame(load));
}
