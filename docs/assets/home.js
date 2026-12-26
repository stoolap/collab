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

const session = document.querySelector("[data-session-module]");
if (session) {
  const error = session.querySelector(".player-error");
  const retry = session.querySelector("[data-session-retry]");
  const loader = session.querySelector(".session-loading");
  const still = session.querySelector("#site-still");
  let pending = false;
  let ready = false;
  let attempt = 0;
  let lastButton;
  session.classList.add("is-enabled");
  for (const label of session.querySelectorAll("[data-session-static]")) label.hidden = true;
  for (const button of session.querySelectorAll("[data-session-action]")) button.hidden = false;
  loader.querySelectorAll("circle").forEach((dot, i) => dot.style.setProperty("--dot-delay", `${30 * i}ms`));
  document.querySelector("[data-drawn-copy]").hidden = false;

  async function load(button) {
    if (pending || ready) return;
    lastButton = button;
    pending = true;
    const wasFocused = [button, retry].includes(document.activeElement);
    error.hidden = true;
    button.setAttribute("aria-busy", "true");
    const motion = matchMedia("(prefers-reduced-motion: no-preference)").matches;
    if (motion) {
      session.classList.add("is-loading");
      loader.hidden = false;
      still.style.visibility = "hidden";
    }
    const bloom = motion ? new Promise(resolve => setTimeout(resolve, 900)) : undefined;
    const module = new URL(session.dataset.sessionModule, location.href);
    if (attempt++) module.searchParams.set("retry", attempt);
    try {
      const { mountSiteReplay } = await import(module.href);
      await Promise.all([mountSiteReplay(button.dataset.sessionAction), bloom]);
      ready = true;
      if (wasFocused && document.activeElement === document.body) {
        (button.closest("[hidden]") ? session.querySelector("[data-play]") : button).focus({ preventScroll: true });
      }
    } catch {
      error.hidden = false;
      retry.focus({ preventScroll: true });
    } finally {
      session.classList.remove("is-loading");
      loader.hidden = true;
      still.style.visibility = "";
      pending = false;
      button.removeAttribute("aria-busy");
    }
  }

  session.addEventListener("click", event => {
    const button = event.target.closest("[data-session-action]");
    if (button) void load(button);
  });
  retry.onclick = () => { if (lastButton) void load(lastButton); };
}
