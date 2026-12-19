import { LiveLink } from "../link/live";
import { TerminalWire, terminalInput } from "../link/terminal";
import { asPosition, mountTsp, type Position } from "../tsp";
import { passiveImage } from "../tsp/kinds/image";
import { memberBar } from "../tsp/kinds/member-bar";
import { Attachments } from "./attachments";
import { readImagePreview } from "../link/image-preview";
import { projectFiles, projectFolderNode, projectFolderRole } from "../link/files";
import type { Renderers } from "../tsp";
import { projectFolder } from "../tsp/kinds/files";
import { SystemNotices, texts } from "./notify";
import { legacyNotifyRoles, notifySwitch } from "./notify-switch";
import programCss from "./program.css?inline";

const surface = document.querySelector<HTMLElement>("#surface")!;
const root = document.documentElement;
if (navigator.vendor === "Apple Computer, Inc." && navigator.platform === "MacIntel" && navigator.maxTouchPoints === 0) {
  root.setAttribute("data-desktop-apple-webkit", "");
}
const panel = document.querySelector<HTMLElement>("#connection")!;
const status = document.querySelector<HTMLElement>("#status")!;
const form = document.querySelector<HTMLFormElement>("#pair")!;
const code = document.querySelector<HTMLInputElement>("#code")!;
const slots = [...form.querySelectorAll(".code-slots span")];
const notice = document.querySelector<HTMLElement>("#notice")!;
const offer = document.querySelector<HTMLElement>("#offer")!;
const offerText = document.querySelector<HTMLElement>("#offer-text")!;
const offerOn = document.querySelector<HTMLButtonElement>("#offer-on")!;
const offerLater = document.querySelector<HTMLButtonElement>("#offer-later")!;
const storage = "collab-web.1 key";
const viewStorage = "collab-web.1 position";
const composer = "dock.line.ed", reply = "layer.inbox.foot", answer = "dock.question.body.other";

let view: ReturnType<typeof mountTsp> | undefined;
let wire: TerminalWire | undefined;
let noticeTimer: ReturnType<typeof setTimeout> | undefined;
let disconnectedPosition: Position | undefined;
let initialPosition: Position | undefined;
let attachments: Attachments | undefined;
try {
  const value = sessionStorage.getItem(viewStorage);
  sessionStorage.removeItem(viewStorage);
  if (value) initialPosition = asPosition(JSON.parse(value));
} catch { /* Position restoration is optional. */ }

// The notice sits above the dock, the local scroll jump, an open panel's foot and collab's own toast.
const clearOf = () => surface.hidden ? [] : [...surface.querySelectorAll(".tsp-surface")]
  .flatMap(host => [...host.shadowRoot?.querySelectorAll(".cb-dock, .cb-main-jump, .cb-ov-foot, .cb-toast-layer > *") ?? []]);
// A panel without a foot can hold the focused field low on the screen. The keys go to a hidden 1 px box; this is the drawn field.
const focusedField = () => surface.hidden ? undefined : [...surface.querySelectorAll(".tsp-surface")]
  .map(host => host.shadowRoot?.querySelector(".cb-editor.focused, .cb-input.focused")).find(Boolean);
// The notifications offer stacks above a notice shown with it.
function liftNotice() {
  let stacked = 0;
  for (const box of [notice, offer]) if (!box.hidden) stacked += lift(box, stacked) + 8;
}
function lift(box: HTMLElement, stacked: number) {
  const tops = clearOf().map(element => element.getBoundingClientRect()).filter(box => box.height > 0).map(box => box.top);
  let bottom = (tops.length ? innerHeight - Math.min(...tops) + 8 : 16) + stacked;
  const field = focusedField()?.getBoundingClientRect();
  const { offsetWidth: width, offsetHeight: height } = box;
  if (field && field.top < innerHeight - bottom && field.bottom > innerHeight - bottom - height && field.right > innerWidth - 16 - width) {
    bottom = innerHeight - field.top + 8 + stacked;
  }
  // With no room above them, the notice moves to the top edge.
  const top = bottom + height > innerHeight - 8;
  box.style.top = top ? `${8 + stacked}px` : "";
  box.style.bottom = top ? "auto" : `${bottom}px`;
  return height;
}
const keepClear = new ResizeObserver(liftNotice);
function placeNotice() {
  keepClear.disconnect();
  for (const element of [...clearOf(), focusedField()]) if (element) keepClear.observe(element);
  liftNotice();
}
const shown = () => !notice.hidden || !offer.hidden;
addEventListener("resize", () => { if (shown()) placeNotice(); });
// The field draws its focus after the event.
addEventListener("focusin", () => requestAnimationFrame(() => { if (shown()) placeNotice(); }));

function showNotice(text: string) {
  clearTimeout(noticeTimer);
  notice.textContent = text;
  notice.hidden = false;
  placeNotice();
  noticeTimer = setTimeout(() => {
    notice.hidden = true;
    if (offer.hidden) keepClear.disconnect();
    else liftNotice();
  }, 5500);
}

function showOffer() {
  offerText.textContent = texts.offer;
  offer.hidden = false;
  placeNotice();
}

function hideOffer() {
  offer.hidden = true;
  if (notice.hidden) keepClear.disconnect();
  else liftNotice();
}

// A side sheet or window over the dock hides a permission card there.
const dockCovered = () => [...surface.querySelectorAll(".tsp-surface")].some(host => {
  const root = host.shadowRoot;
  return !!root && (!!root.querySelector(".cb-dock.cb-covered") ||
    !root.querySelector('[data-sheet="beside"]') && !!root.querySelector(".cb-layer > .cb-overlay:not(.cb-hidden)"));
});

// The Collab logo for system notifications: a PNG, as some systems draw no SVG there.
let logo: string | undefined;
function drawLogo() {
  if (logo !== undefined) return;
  logo = "";
  const image = new Image();
  image.onload = () => {
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 128;
    canvas.getContext("2d")?.drawImage(image, 0, 0, 128, 128);
    canvas.toBlob(png => { if (png) logo = URL.createObjectURL(png); }, "image/png");
  };
  image.src = "/assets/favicon.svg";
}

const store = (get: () => Storage) => { try { return get(); } catch { return undefined; } };
const notices = new SystemNotices({
  Notification: "Notification" in window ? Notification : undefined,
  document,
  local: store(() => localStorage),
  session: store(() => sessionStorage),
  focus: () => window.focus(),
  returned: () => link.send(terminalInput({ verb: "e", body: { ev: "returned", covered: dockCovered() } })),
  icon: () => logo || undefined,
});
offerOn.addEventListener("click", () => {
  void notices.turnOn().then(why => {
    hideOffer();
    if (why) showNotice(why);
  });
});
offerLater.addEventListener("click", () => {
  notices.notNow();
  hideOffer();
});
const back = () => { if (!surface.hidden && notices.back()) showOffer(); };
addEventListener("focus", back);

function closeSurface() {
  const interrupted = attachments?.cancel();
  attachments = undefined;
  wire = undefined;
  view?.dispose();
  view = undefined;
  clearTimeout(noticeTimer);
  notice.hidden = true;
  offer.hidden = true;
  keepClear.disconnect();
  notices.close();
  root.removeAttribute("data-live-connected");
  surface.hidden = true;
  panel.hidden = false;
  if (interrupted) showNotice("Image upload canceled. Your draft is unchanged.");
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
  open(access, preview, projectAccess) {
    panel.hidden = true;
    form.hidden = true;
    clearCode();
    root.setAttribute("data-live-connected", "");
    surface.hidden = false;
    const position = initialPosition;
    initialPosition = disconnectedPosition = undefined;
    let greeted = false;
    const images = attachments = new Attachments(access, showNotice);
    drawLogo();
    const roles: Record<string, Renderers[string]> = {
      ...legacyNotifyRoles, "collab.spin": passiveImage, "collab.member-bar": memberBar,
    };
    const provider = projectAccess ? projectFiles(projectAccess) : undefined;
    if (provider) roles[projectFolderRole] = projectFolder(provider, "collab-web.1 project files");
    const term = mountTsp(surface, { position, reader: true, roles, css: programCss,
      rail: { extras: "dock.line.bar.extras", name: "collab", logo: "/assets/favicon.svg", storageKey: "collab-web.1 rail",
        notificationSwitch: notifySwitch(notices, hideOffer) },
      panelWidthKey: "collab-web.1 panel widths",
      imagePath: preview ? (path, signal) => readImagePreview(preview, path, signal) : undefined,
      fileView: provider && { folder: projectFolderNode, provider },
      files: {
        accepts: (field, ref) => (!access || typeof ref === "string") && (field === composer || field === reply || field === answer),
        add(target, files) {
          void images.add(target.id, files, target.current, path => {
            if (target.id === answer) return target.insert(` ${path.replaceAll(" ", "\\ ")} `);
            // The program draws the mark and numbers a repeated name (#2); the draft shows it with the next frame.
            return target.insert(path, "");
          });
        },
        wait: id => images.wait(id),
      },
      send(message) {
        if (message.verb === "r" && message.body.r === "hello") {
          if (greeted) return;
          greeted = true;
          link.send(terminalInput({ verb: "r", body: { ...message.body, term: "collab-web" } }));
        } else {
          if (message.verb === "e" && "id" in message.body && typeof message.body.id === "string") {
            const id = message.body.id;
            const field = message.body.ev === "send" ? id : id === "dock.line.bar.send" ? composer : id === "dock.question.foot.save" ? answer : undefined;
            if (field && images.wait(field)) return;
          }
          link.send(terminalInput(message));
        }
      },
    });
    view = term;
    wire = new TerminalWire({
      message: message => term.accept(message),
      async clipboard(text) {
        try { await navigator.clipboard.writeText(text); }
        catch { if (view === term) showNotice("Could not copy to the clipboard. Check browser permissions."); }
      },
      error: showNotice,
      status: status => notices.status(status),
    });
    // The server needs these capabilities before its SDK session can send its own query.
    term.accept({ dir: "out", verb: "q", body: { q: "hello", v: [1] } });
  },
  attachmentStopped() { attachments?.cancel("Image upload stopped. Your draft is unchanged."); },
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

document.addEventListener("visibilitychange", () => {
  if (document.hidden) attachments?.cancel("Image upload canceled when you left the tab.");
  else back();
});
for (const type of ["dragover", "drop"] as const) {
  window.addEventListener(type, event => {
    if (!event.defaultPrevented && event.dataTransfer?.types.includes("Files")) event.preventDefault();
  });
}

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
