import { createElement, useEffect } from "react";
import { liveLink, packagedPage } from "../link/live";
import { TerminalWire, terminalInput } from "../link/terminal";
import { asPosition, mountTsp, rendererFamilies, type Position, type Renderer } from "../tsp";
import { passiveImage } from "../tsp/kinds/image";
import { memberBar } from "../tsp/kinds/member-bar";
import { coverMemberBar } from "../tsp/kinds/tab-row";
import { Attachments } from "./attachments";
import { readImagePreview } from "../link/image-preview";
import { projectFiles, projectFolderNode, projectFolderRole } from "../link/files";
import type { Renderers } from "../tsp";
import { projectFolder } from "../tsp/kinds/files";
import { Presence } from "./here";
import { SystemNotices, texts } from "./notify";
import { legacyNotifyRoles, notifySwitch } from "./notify-switch";
import { ThemeSwitch } from "./theme-switch";
import { connectionLogo, connectionPanel, withoutAsking } from "./connection";
import { LinkQuality } from "./link-quality";
import { connectionSwitch, slowConnection } from "./slow-connection";
import { placeFlowCard } from "./flow-card";
import { uploadCard } from "./upload-card";
import { workingMark } from "./working-mark";
import programCss from "./program.css?inline";

const surface = document.querySelector<HTMLElement>("#surface")!;
const root = document.documentElement;
if (navigator.vendor === "Apple Computer, Inc." && navigator.platform === "MacIntel" && navigator.maxTouchPoints === 0) {
  root.setAttribute("data-desktop-apple-webkit", "");
}
const panel = document.querySelector<HTMLElement>("#connection")!;
const reconnect = document.querySelector<HTMLDialogElement>("#reconnect")!;
const reconnectTime = document.querySelector<HTMLElement>("#reconnect-time")!;
const reconnectNotice = document.querySelector<HTMLElement>("#reconnect-notice")!;
const reconnectLogo = reconnect.querySelector<HTMLElement>(".connection-logo")!;
const connectionSvg = panel.querySelector<SVGSVGElement>(".connection-logo svg")!;
const workMark = workingMark(connectionSvg);
reconnectLogo.append(connectionSvg.cloneNode(true));
connectionLogo(reconnectLogo);
reconnect.addEventListener("cancel", event => event.preventDefault());
const notice = document.querySelector<HTMLElement>("#notice")!;
const offer = document.querySelector<HTMLElement>("#offer")!;
const offerText = document.querySelector<HTMLElement>("#offer-text")!;
const offerOn = document.querySelector<HTMLButtonElement>("#offer-on")!;
const offerLater = document.querySelector<HTMLButtonElement>("#offer-later")!;
const storage = "collab-web.1 key";
const viewStorage = "collab-web.1 position";
const composer = "dock.line.ed", reply = "layer.inbox.foot", answer = "dock.question.body.other";

type View = { term: ReturnType<typeof mountTsp>; host: HTMLElement; measures: boolean; stopSending(): void };
let view: View | undefined;
let displayed: View | undefined;
let wire: TerminalWire | undefined;
let noticeTimer: ReturnType<typeof setTimeout> | undefined;
let reconnectTimer: ReturnType<typeof setInterval> | undefined;
let disconnectedPosition: Position | undefined;
let initialPosition: Position | undefined;
let attachments: Attachments | undefined;
let stopImageWarmup: (() => void) | undefined;
const quality = new LinkQuality(sample => view?.term.listening() === true && link.probe?.(sample) === true,
  () => document.hidden, () => view?.term.confirmedInput());
const slowCard = document.querySelector<HTMLElement>("#slow-connection")!;
slowCard.querySelector(".connection-logo")!.append(connectionSvg.cloneNode(true));
const displayedRoot = () => displayed?.host.querySelector(".tsp-surface")?.shadowRoot;
const centeredCardOpen = () =>
  !!document.querySelector("dialog[open], .connection-status-card:not(dialog, #slow-connection, [hidden])") ||
  Array.from(displayed?.host.querySelectorAll(".tsp-surface") ?? []).some(host => !!host.shadowRoot?.querySelector(`
    dialog[open], .cb-overlay.at-center:not(.cb-hidden, .cb-sheet-exit),
    .cb-main :is([data-role="collab.setup.dialog"], [data-role="collab.setup.dialog.wide"]):not(.cb-hidden, [hidden]),
    .cb-picker-sheet[aria-modal="true"]`));
const slowNotice = slowConnection(slowCard, quality, centeredCardOpen, displayedRoot);
const ConnectionSwitch = connectionSwitch(quality, slowNotice.toggle);
const uploadElement = document.querySelector<HTMLElement>("#upload-card")!;
const uploadNotice = uploadCard(uploadElement, () => {
  if (centeredCardOpen()) return;
  slowNotice.close();
  return placeFlowCard(uploadElement, displayedRoot());
}, () => attachments?.cancel());
const theme = window.collabTheme;
theme.subscribe(() => {
  const { dark } = theme.snapshot();
  view?.term.theme(dark);
  if (displayed !== view) displayed?.term.theme(dark);
});
try {
  const value = sessionStorage.getItem(viewStorage);
  sessionStorage.removeItem(viewStorage);
  if (value) initialPosition = asPosition(JSON.parse(value));
} catch { /* Position restoration is optional. */ }

// The connection notice and notifications offer clear the dock, scroll jump and panel foot.
const clearOf = () => surface.hidden ? [] : [...surface.querySelectorAll(".tsp-surface")]
  .flatMap(host => [...host.shadowRoot?.querySelectorAll(".cb-dock, .cb-main-jump, .cb-ov-foot") ?? []]);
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
const desktop = packagedPage();
const returned = (entry?: number) => link.send(terminalInput({ verb: "e", body: { ev: "returned", covered: dockCovered(), entry } }));
// The app shows the notifications of its own pages. After a click on one for a message, it calls this with the message's number.
if (desktop) Object.defineProperty(window, "__collabNoticeClick", { value: returned });
const presence = new Presence(document, here => link.send(terminalInput({ verb: "e", body: { ev: "here", here } })));
const notices = new SystemNotices({
  Notification: "Notification" in window ? Notification : undefined,
  native: desktop,
  document,
  local: store(() => localStorage),
  session: store(() => sessionStorage),
  focus: () => window.focus(),
  returned: () => returned(),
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
const back = () => { if (!surface.hidden && !surface.inert && notices.back()) showOffer(); };
addEventListener("focus", () => { back(); presence.tell(); });
// The focus can go to a frame in the page: the document tells after the event.
addEventListener("blur", () => setTimeout(() => presence.tell()));

function disposeView(view: View | undefined) {
  view?.term.dispose();
  view?.host.remove();
}

let working: boolean | undefined;
function updateWorking(next: boolean | undefined) {
  if (next === undefined || next === working) return;
  working = next;
  window.dispatchEvent(new CustomEvent("collab-working", { detail: next }));
}

let waiting: number | undefined;
function updateWaiting(next: number | undefined) {
  if (next === undefined || next === waiting) return;
  waiting = next;
  window.dispatchEvent(new CustomEvent("collab-waiting", { detail: next }));
}

function stopTransport() {
  stopImageWarmup?.();
  stopImageWarmup = undefined;
  uploadNotice.close();
  const interrupted = attachments?.close();
  attachments = undefined;
  wire = undefined;
  if (working === true) updateWorking(false);
  working = undefined;
  if (waiting) updateWaiting(0);
  waiting = undefined;
  view?.stopSending();
  if (view !== displayed) disposeView(view);
  view = undefined;
  notices.close();
  presence.reset();
  return interrupted;
}

function lockSurface() {
  if (reconnect.open) return;
  uploadNotice.close();
  quality.stop(displayed?.measures);
  surface.inert = offer.inert = true;
  coverMemberBar(true);
  const started = performance.now();
  const tick = () => {
    const seconds = Math.floor((performance.now() - started) / 1000);
    reconnectTime.textContent = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  };
  tick();
  reconnect.showModal();
  reconnectTimer = setInterval(tick, 1000);
}

function unlockSurface() {
  clearInterval(reconnectTimer);
  surface.inert = offer.inert = false;
  coverMemberBar(false);
  reconnect.close();
  // The closed dialog holds the focus until the next frame when the element that had it before is gone.
  reconnect.blur();
}

function closeSurface() {
  quality.stop();
  const interrupted = stopTransport();
  disposeView(displayed);
  displayed = undefined;
  clearTimeout(noticeTimer);
  notice.hidden = true;
  offer.hidden = true;
  keepClear.disconnect();
  root.removeAttribute("data-live-connected");
  surface.hidden = true;
  unlockSurface();
  panel.hidden = false;
  if (interrupted) showNotice("Image upload canceled. Your draft is unchanged.");
}

const endpoint = new URL("/live", location.href);
endpoint.protocol = endpoint.protocol === "https:" ? "wss:" : "ws:";
// The proxy serves a generic title until the authenticated project folder arrives.
// `name` is the user's /rename name; an older group sends only `project`, the folder's name.
function pairedTitle(folder: Renderer): Renderer {
  const Folder = folder.View;
  return { ...folder, View: view => {
    const { id, props: { name, project } } = view.node;
    useEffect(() => {
      if (id !== projectFolderNode) return;
      const shown = [name, project].find(value => typeof value === "string" && value);
      const title = shown ? `${shown} · collab` : "collab";
      if (document.title !== title) document.title = title;
    }, [id, name, project]);
    return createElement(Folder, view);
  } };
}
let saved: string | null = null;
try { saved = sessionStorage.getItem(storage); } catch { /* The active link can still use an in-memory key. */ }

const connection = connectionPanel(panel, value => link.pair(value), () => location.reload());
// Collab Desktop sends the code it got over SSH after the page loads, often before the form waits for one.
addEventListener("collab-pair", event => connection.offer((event as CustomEvent<unknown>).detail));
// Collab Desktop sends this event when its SSH connection ended while this page has unsaved text.
// Another program can get the port now, so the page stops for good and only keeps the text on screen.
let over = false;
const overWatchers = new Set<() => void>();
const ending = {
  subscribe(notify: () => void) { overWatchers.add(notify); return () => { overWatchers.delete(notify); }; },
  over: () => over,
  // The app reads this address, opens the group in a new window and keeps this page.
  reconnect: () => withoutAsking(() => { location.href = "collab-reconnect://group/"; }),
  // The app refuses the load and shows its own page.
  leave: () => location.reload(),
};
addEventListener("collab-lost", () => {
  over = true;
  link.dispose();
  quality.stop();
  stopTransport();
  if (reconnect.open) unlockSurface();
  hideOffer();
  for (const notify of overWatchers) notify();
});
const link = liveLink(endpoint, saved, {
  status(state, text) {
    if (displayed && (state === "retrying" || state === "keeps-closing")) {
      reconnectNotice.hidden = state !== "keeps-closing";
      lockSurface();
      return;
    }
    if (displayed && state === "connecting") return;
    if (displayed) closeSurface();
    connection.status(state, text);
  },
  open(access, preview, projectAccess) {
    connection.hide();
    root.setAttribute("data-live-connected", "");
    surface.hidden = false;
    const replacing = displayed !== undefined;
    const measures = link.canProbe?.() === true;
    const position = replacing ? disconnectedPosition : initialPosition;
    initialPosition = undefined;
    const host = document.createElement("div");
    host.className = "live-view";
    host.toggleAttribute("data-staging", replacing);
    surface.append(host);
    let forward = link.send.bind(link);
    let hellos = 0;
    const images = attachments = new Attachments(access, showNotice, uploadNotice.update);
    if (access && measures) stopImageWarmup = quality.subscribe(() => {
      const { level } = quality.snapshot();
      if (level !== "slow" && level !== "very-slow") return;
      stopImageWarmup?.();
      stopImageWarmup = undefined;
      images.load();
    });
    if (!desktop) drawLogo();
    const roles: Record<string, Renderers[string]> = {
      ...legacyNotifyRoles, "collab.spin": passiveImage, "collab.member-bar": memberBar,
      "collab.view.working.mark": workMark,
    };
    const provider = projectAccess ? projectFiles(projectAccess) : undefined;
    const folder = provider ? projectFolder(provider, "collab-web.1 project files") : rendererFamilies.chrome.seg;
    roles[projectFolderRole] = pairedTitle(folder);
    const term = mountTsp(host, { position, reader: true, roles, css: programCss, dark: theme.snapshot().dark,
      firstDraw: replacing || measures ? () => {
        if (view !== next) return;
        if (replacing) {
          disposeView(displayed);
          displayed = next;
          disconnectedPosition = undefined;
          host.removeAttribute("data-staging");
          unlockSurface();
          if (shown()) placeNotice();
        }
        if (measures) quality.start();
      } : undefined,
      rail: { extras: "dock.line.bar.extras", name: "collab", logo: "/assets/favicon.svg", storageKey: "collab-web.1 rail",
        notificationSwitch: notifySwitch(notices, hideOffer), themeSwitch: ThemeSwitch, connectionSwitch: measures ? ConnectionSwitch : undefined },
      panelWidthKey: "collab-web.1 panel widths",
      imagePath: preview ? (path, signal) => readImagePreview(preview, path, signal) : undefined,
      fileView: provider && { folder: projectFolderNode, provider, ending },
      files: {
        upload: access ? images : undefined,
        accepts: (field, ref) => (!access || typeof ref === "string") && (field === composer || field === reply || field === answer),
        add(target, files) {
          void images.add(target.id, files, target.current, path => {
            if (target.id === answer) return target.insert(` ${path.replaceAll(" ", "\\ ")} `);
            // The program draws the mark and numbers a repeated name (#2); the draft shows it with the next frame.
            return target.insert(path);
          });
        },
        wait: id => images.wait(id),
      },
      send(message) {
        if (message.verb === "r" && message.body.r === "hello") {
          // The first reply lets the link attach. Skip the repeated query
          // from that session, not the queries from later startup screens.
          const n = hellos++;
          if (n === 1) return;
          forward(terminalInput({ verb: "r", body: { ...message.body, term: "collab-web" } }));
        } else {
          if (message.verb === "e" && "id" in message.body && typeof message.body.id === "string") {
            const id = message.body.id;
            const field = message.body.ev === "send" ? id : id === "dock.line.bar.send" ? composer : id === "dock.question.foot.save" ? answer : undefined;
            if (field && images.wait(field)) return;
          }
          forward(terminalInput(message));
          if (measures && message.verb !== "r" && message.typed !== undefined) quality.input(message.typed);
        }
      },
    });
    const next: View = { term, host, measures, stopSending: () => { forward = () => {}; term.end(); } };
    view = next;
    if (!replacing) displayed = next;
    wire = new TerminalWire({
      message: message => term.accept(message),
      async clipboard(text) {
        try { await navigator.clipboard.writeText(text); }
        catch { if (view === next) showNotice("Could not copy to the clipboard. Check browser permissions."); }
      },
      error: showNotice,
      status(status) {
        updateWorking(status.working);
        updateWaiting(status.waiting);
        notices.status(status);
        presence.ready();
      },
    });
    // The server needs these capabilities before its SDK session can send its own query.
    term.accept({ dir: "out", verb: "q", body: { q: "hello", v: [1] } });
  },
  attachmentStopped() { attachments?.cancel("Image upload stopped. Your draft is unchanged."); },
  bytes: bytes => wire?.feed(bytes),
  closed() {
    if (!displayed) return;
    if (!reconnect.open) disconnectedPosition = displayed.term.position();
    const interrupted = stopTransport();
    if (interrupted) showNotice("Image upload canceled. Your draft is unchanged.");
  },
  steady() { reconnectNotice.hidden = true; },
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
  quality.visibility();
  presence.tell();
  if (document.hidden) attachments?.cancel("Image upload canceled when you left the tab.");
  else back();
});
for (const type of ["dragover", "drop"] as const) {
  window.addEventListener(type, event => {
    if (!event.dataTransfer?.types.includes("Files")) return;
    // Files over the page often become an upload. Load the image worker during the drag, not after the drop.
    if (type === "dragover") attachments?.load();
    if (!event.defaultPrevented) event.preventDefault();
  });
}

window.addEventListener("pagehide", () => { link.dispose(); closeSurface(); connection.clear(); });
window.addEventListener("pageshow", () => { if (!over) link.connect(); });
link.connect();
