import { LiveLink } from "../link/live";
import { TerminalWire, terminalInput } from "../link/terminal";
import { asPosition, mountTsp, type Position } from "../tsp";
import { passiveImage } from "../tsp/kinds/image";

const surface = document.querySelector<HTMLElement>("#surface")!;
const panel = document.querySelector<HTMLElement>("#connection")!;
const status = document.querySelector<HTMLElement>("#status")!;
const form = document.querySelector<HTMLFormElement>("#pair")!;
const code = document.querySelector<HTMLInputElement>("#code")!;
const slots = [...form.querySelectorAll(".code-slots span")];
const notice = document.querySelector<HTMLElement>("#notice")!;
const storage = "collab-web.1 key";
const viewStorage = "collab-web.1 position";

let view: ReturnType<typeof mountTsp> | undefined;
let wire: TerminalWire | undefined;
let noticeTimer: ReturnType<typeof setTimeout> | undefined;
let disconnectedPosition: Position | undefined;
let initialPosition: Position | undefined;
try {
  const value = sessionStorage.getItem(viewStorage);
  sessionStorage.removeItem(viewStorage);
  if (value) initialPosition = asPosition(JSON.parse(value));
} catch { /* Position restoration is optional. */ }

function showNotice(text: string) {
  clearTimeout(noticeTimer);
  notice.textContent = text;
  notice.hidden = false;
  noticeTimer = setTimeout(() => { notice.hidden = true; }, 5500);
}

function closeSurface() {
  wire = undefined;
  view?.dispose();
  view = undefined;
  clearTimeout(noticeTimer);
  notice.hidden = true;
  surface.hidden = true;
  panel.hidden = false;
}

function markCode() {
  const current = Math.min(slots.length - 1, code.selectionStart ?? 0);
  slots.forEach((slot, index) => slot.toggleAttribute("data-current", index === current));
}

function drawCode() {
  slots.forEach((slot, index) => { slot.textContent = code.value[index] ?? ""; });
  markCode();
}

function clearCode() {
  code.value = "";
  drawCode();
}

function codeChanged() {
  drawCode();
  if (code.value.length === slots.length) form.requestSubmit();
}

const endpoint = new URL("/live", location.href);
endpoint.protocol = endpoint.protocol === "https:" ? "wss:" : "ws:";
let saved: string | null = null;
try { saved = sessionStorage.getItem(storage); } catch { /* The active link can still use an in-memory key. */ }

const link = new LiveLink(endpoint, saved, {
  status(text, ask) {
    panel.hidden = false;
    status.textContent = text;
    form.hidden = !ask;
    clearCode();
    if (ask) code.focus();
  },
  open() {
    panel.hidden = true;
    form.hidden = true;
    clearCode();
    surface.hidden = false;
    const position = initialPosition;
    initialPosition = disconnectedPosition = undefined;
    let greeted = false;
    const term = mountTsp(surface, { position, reader: true, roles: { "collab.spin": passiveImage }, send(message) {
      if (message.verb === "r" && message.body.r === "hello") {
        if (greeted) return;
        greeted = true;
        link.send(terminalInput({ verb: "r", body: { ...message.body, term: "collab-web" } }));
      } else link.send(terminalInput(message));
    } });
    view = term;
    wire = new TerminalWire({
      message: message => term.accept(message),
      async clipboard(text) {
        try { await navigator.clipboard.writeText(text); }
        catch { if (view === term) showNotice("Could not copy to the clipboard. Check browser permissions."); }
      },
      error: showNotice,
    });
    // The server needs these capabilities before its SDK session can send its own query.
    term.accept({ dir: "out", verb: "q", body: { q: "hello", v: [1] } });
  },
  bytes: bytes => wire?.feed(bytes),
  closed() {
    disconnectedPosition = view?.position();
    closeSurface();
  },
  key(value) {
    try {
      if (value) sessionStorage.setItem(storage, value);
      else sessionStorage.removeItem(storage);
    } catch { if (value) showNotice("This browser cannot keep the connection after a reload."); }
  },
  reload() {
    try {
      if (disconnectedPosition) sessionStorage.setItem(viewStorage, JSON.stringify(disconnectedPosition));
    } catch { /* Reload even when positioning data cannot be saved. */ }
    location.reload();
  },
});

form.addEventListener("submit", event => {
  event.preventDefault();
  const value = code.value;
  if (form.hidden || !/^[0-9]{6}$/.test(value)) return;
  form.hidden = true;
  clearCode();
  status.textContent = "Checking the code…";
  link.pair(value);
});
code.addEventListener("beforeinput", event => {
  if (event.inputType !== "insertText" || !event.data) return;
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
  const digits = code.value.replace(/[^0-9]/g, "").slice(0, slots.length);
  if (code.value !== digits) code.value = digits;
  codeChanged();
});
code.addEventListener("paste", event => {
  event.preventDefault();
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
document.addEventListener("selectionchange", () => { if (document.activeElement === code) markCode(); });
window.addEventListener("pagehide", () => { link.dispose(); closeSurface(); clearCode(); });
window.addEventListener("pageshow", () => link.connect());
link.connect();
