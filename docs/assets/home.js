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
  const hero = session.closest(".hero");
  const steps = [...hero.querySelectorAll(".steps li")];
  const play = hero.querySelector("[data-play]");
  const status = hero.querySelector(".playback [role=status]");
  const notes = {
    revised: "The revised plan waits for approval.",
    unavailable: "Collab could not load the next part. Try again.",
  };
  // With reduced motion the player opens at the plan. Light its row before the player loads, so no row moves.
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
    for (const row of steps) row.classList.toggle("now", row.matches("[data-still]"));
  }
  let shown = steps.findIndex(row => row.matches(".now"));
  function show({ step, control, plan }) {
    steps.forEach((row, i) => {
      row.classList.toggle("now", i === step);
      if (i === step) row.setAttribute("aria-current", "step");
      else row.removeAttribute("aria-current");
    });
    play.textContent = play.dataset.play = control;
    // The window shows a revised plan itself. Only a failure needs text on the page.
    status.toggleAttribute("data-failed", plan === "unavailable");
    if (plan) status.textContent = notes[plan];
    else if (step !== shown) status.textContent = `${steps[step].querySelector(".step").textContent} · ${step + 1} of ${steps.length}`;
    else if (Object.values(notes).includes(status.textContent)) status.textContent = "";
    shown = step;
  }
  function connect({ goTo, toggle }) {
    steps.forEach((row, i) => {
      const button = document.createElement("button");
      const name = row.querySelector(".step");
      button.type = "button";
      button.className = "step";
      button.textContent = name.textContent;
      button.onclick = () => goTo(i);
      name.replaceWith(button);
    });
    play.onclick = toggle;
    play.hidden = false;
  }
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
    hero.classList.remove("without-steps");
    frame.addEventListener("replay-state", ({ detail }) => show(detail));
    frame.addEventListener("replay-error", () => {
      frame.remove();
      hero.classList.add("without-steps");
      loader.hidden = true;
      error.hidden = false;
      if (restoreFocus) retry.focus({ preventScroll: true });
    }, { once: true });
    frame.addEventListener("load", () => {
      if (!frame.contentDocument?.querySelector("#site-surface[data-started]")) frame.dispatchEvent(new Event("replay-error"));
    }, { once: true });
    frame.addEventListener("replay-ready", ({ detail }) => {
      connect(detail);
      frame.contentWindow.addEventListener("keydown", searchShortcut, { capture: true });
      loader.hidden = true;
      frame.inert = false;
      frame.dataset.ready = "";
      document.querySelector("[data-drawn-copy]").hidden = false;
      if (restoreFocus) play.focus({ preventScroll: true });
    }, { once: true });
    session.append(frame);
  }
  retry.onclick = load;
  requestAnimationFrame(() => requestAnimationFrame(load));
}
