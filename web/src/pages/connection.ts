import type { LiveStatus } from "../link/live";

// The shared SVG lists the dots from the centre out. The retry capsule can use the same loop.
export function connectionLogo(logo: HTMLElement) {
  const dots = [...logo.querySelectorAll<SVGCircleElement>("circle")];
  dots.forEach((dot, index) => dot.style.setProperty("--dot-delay", `${index * 30}ms`));
  return (digits: number) => {
    const lit = Math.round(dots.length * digits / 6);
    dots.forEach((dot, index) => dot.toggleAttribute("data-lit", index < lit));
  };
}

// For its own `beforeunload`, Chromium calls the listeners in the order they were added, also the capturing ones.
// So this one is added with the page, before the file editor adds its question.
let silent = false;
addEventListener("beforeunload", event => { if (silent) event.stopImmediatePropagation(); });

/** Runs a navigation that Collab Desktop reads and refuses. The page stays, so it does not ask about unsaved text.
 * Windows asks while the address is set. A close right after this must ask again. */
export function withoutAsking(go: () => void) {
  silent = true;
  try { go(); } finally { silent = false; }
}

export function connectionPanel(panel: HTMLElement, submit: (code: string) => void, reload: () => void) {
  const logo = panel.querySelector<HTMLElement>(".connection-logo")!;
  const drawLogo = connectionLogo(logo);
  const title = panel.querySelector<HTMLElement>("#connection-title")!;
  const message = panel.querySelector<HTMLElement>("#connection-message")!;
  const hint = panel.querySelector<HTMLElement>("#connection-hint")!;
  const hintLead = panel.querySelector<HTMLElement>("#connection-hint-lead")!;
  const other = panel.querySelector<HTMLElement>("#connection-other")!;
  const notice = panel.querySelector<HTMLElement>("#connection-notice")!;
  const useHere = panel.querySelector<HTMLButtonElement>("#connection-reload")!;
  const form = panel.querySelector<HTMLFormElement>("#pair")!;
  const code = panel.querySelector<HTMLInputElement>("#code")!;
  const slots = [...form.querySelectorAll(".code-slots span")];
  let clearWrong: ReturnType<typeof setTimeout> | undefined;
  let offered: string | undefined, taken = false;

  function markCode() {
    const current = Math.min(slots.length - 1, code.selectionStart ?? 0);
    slots.forEach((slot, index) => slot.toggleAttribute("data-current", index === current));
  }

  function drawCode() {
    slots.forEach((slot, index) => { slot.textContent = code.value[index] ?? ""; });
    drawLogo(panel.hasAttribute("data-rejecting") ? 0 : code.value.length);
    markCode();
  }

  function cancelWrong() {
    clearTimeout(clearWrong);
    panel.removeAttribute("data-rejecting");
  }

  function useOffered() {
    if (offered === undefined || form.hidden || code.readOnly) return;
    code.value = offered;
    offered = undefined;
    form.requestSubmit();
  }

  function clearCode() {
    cancelWrong();
    code.value = "";
    drawCode();
  }

  function clear() {
    offered = undefined;
    clearCode();
  }

  function drawStatus(state: LiveStatus | "checking", text: string) {
    panel.dataset.state = state;
    const asks = state === "code" || state === "checking" || state === "wrong" || state === "expired";
    const lost = state === "retrying" || state === "keeps-closing";
    title.textContent = state === "ended" ? text : state === "other-tab" ? "Open in another tab"
      : lost || state === "reload-page" ? "Connection lost" : "Connect to this project";
    // Under the code field its line stays, so the card keeps its height while a code is checked.
    message.hidden = !asks && !lost && state !== "connecting";
    message.textContent = message.hidden ? "" : lost ? "Reconnecting…" : text;
    hint.hidden = !asks && state !== "ended";
    hintLead.textContent = state === "ended" ? "Start Collab in the project again, then get a new code" : "Get the code";
    other.hidden = state !== "other-tab";
    notice.hidden = state !== "reload-page";
    code.setAttribute("aria-invalid", String(state === "wrong" || state === "expired"));
    useHere.hidden = other.hidden && notice.hidden;
    useHere.textContent = state === "reload-page" ? "Reload project page" : "Use it here";
    logo.toggleAttribute("data-loop", state === "connecting" || state === "retrying");
    logo.toggleAttribute("data-turn", state === "checking");
  }

  function codeChanged() {
    if (panel.dataset.state === "wrong" || panel.dataset.state === "expired") drawStatus("code", "");
    drawCode();
    if (code.value.length === slots.length) form.requestSubmit();
  }

  form.addEventListener("submit", event => {
    event.preventDefault();
    if (form.hidden || code.readOnly || !/^[0-9]{6}$/.test(code.value)) return;
    code.readOnly = true;
    drawCode();
    drawStatus("checking", "Checking the code…");
    submit(code.value);
  });
  code.addEventListener("beforeinput", event => {
    if (event.inputType !== "insertText" || !event.data || code.readOnly) return;
    const start = code.selectionStart ?? 0;
    const end = code.selectionEnd ?? start;
    if (!/^[0-9]+$/.test(event.data)) event.preventDefault();
    else if (start === end && end < code.value.length) {
      event.preventDefault();
      code.setRangeText(event.data.slice(0, slots.length - start), start, start + event.data.length, "end");
      codeChanged();
    }
  });
  code.addEventListener("input", () => {
    if (code.readOnly) return;
    const digits = code.value.replace(/[^0-9]/g, "").slice(0, slots.length);
    if (code.value !== digits) code.value = digits;
    codeChanged();
  });
  code.addEventListener("paste", event => {
    event.preventDefault();
    if (code.readOnly) return;
    const text = event.clipboardData?.getData("text/plain").trim() ?? "";
    if (!/^[0-9]{3}[ -]?[0-9]{3}$/.test(text)) return;
    code.value = text.replace(/[ -]/, "");
    codeChanged();
  });
  code.addEventListener("click", event => {
    const index = slots.findIndex(slot => event.clientX <= slot.getBoundingClientRect().right);
    const position = Math.min(index < 0 ? slots.length : index, code.value.length);
    code.setSelectionRange(position, position);
    markCode();
  });
  panel.ownerDocument.addEventListener("selectionchange", () => {
    if (panel.ownerDocument.activeElement === code) markCode();
  });
  useHere.addEventListener("click", reload);

  return {
    status(state: LiveStatus, text: string) {
      cancelWrong();
      drawStatus(state, text);
      panel.hidden = false;
      form.hidden = state !== "code" && state !== "wrong" && state !== "expired";
      code.readOnly = state === "wrong";
      if (state === "wrong") {
        panel.setAttribute("data-rejecting", "");
        clearWrong = setTimeout(() => {
          clearCode();
          code.readOnly = false;
          code.focus();
          useOffered();
        }, 600);
      } else code.value = "";
      drawCode();
      if (!form.hidden && !code.readOnly) code.focus();
      useOffered();
    },
    /** Collab Desktop's code for this page: the first valid one, kept only until the form can send it. */
    offer(value: unknown) {
      if (panel.hidden || taken || typeof value !== "string" || !/^[0-9]{6}$/.test(value)) return;
      taken = true;
      offered = value;
      useOffered();
    },
    hide() {
      // WebKit moves the focus off a hidden field only later. The message box, which comes now, takes it only when it is free.
      code.blur();
      panel.hidden = form.hidden = true;
      clear();
    },
    clear,
  };
}
