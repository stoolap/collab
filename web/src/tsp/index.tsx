import { useLayoutEffect } from "react";
import { flushSync } from "react-dom";
import { createRoot, type Root } from "react-dom/client";
import { object, type Delta, type Effect, type Surface } from "../engine";
import { Surfaces, type Message } from "../engine/surfaces";
import { ansi } from "./kinds/ansi";
import { BlobContext, Blobs, ImagePathLoader, type LoadImagePath } from "./content/blobs";
import { chart } from "./kinds/chart";
import { chat } from "./kinds/chat";
import { chrome } from "./kinds/chrome";
import { code } from "./kinds/code";
import { text, type Renderers, type Roles } from "./common";
import { composerRoles, controls } from "./kinds/controls";
import { diff } from "./kinds/diff";
import { editor } from "./kinds/editor";
import { applyEffects } from "./effects";
import { elements } from "./kinds/el";
import type { FileViewOptions } from "./kinds/file-viewer";
import { send as sendText } from "./input/fields";
import type { FoldOptions, RevealFold } from "./kinds/fold";
import { images } from "./kinds/image";
import type { KeyModes } from "./input/keys";
import { layout } from "./kinds/layout";
import { markdown } from "./kinds/markdown";
import { memberDetailRoles } from "./kinds/member-bar";
import { meter } from "./kinds/meter";
import { motion } from "./kinds/motion";
import { overlay } from "./kinds/overlay";
import { panes } from "./kinds/panes";
import { picker } from "./kinds/picker";
import type { RailOptions } from "./kinds/rail";
import { questionKinds, questionRoles } from "./kinds/questions";
import { scopeSheet } from "./sheet";
import { ViewStore, type Program, type SurfaceEvent } from "./store";
import { symbols } from "./kinds/symbols";
import { FrameCommit, frameReceipt, terminalReports, type TerminalCapabilities, type TerminalEvent } from "./terminal";
import { capturePosition, restorePosition, type Position } from "./input/position";
import { tapeRoles } from "./kinds/tape";
import { tasksRoles } from "./kinds/tasks";
import { prose } from "./kinds/text";
import { trayRoles } from "./kinds/tray";
import { SurfaceView } from "./view";
import { work, workRoles } from "./kinds/work";
import chatCss from "./kinds/chat.css?inline";
import noticesCss from "./kinds/notices.css?inline";
import codeCss from "./kinds/code.css?inline";
import diffCss from "./kinds/diff.css?inline";
import ansiCss from "./kinds/ansi.css?inline";
import controlsCss from "./kinds/controls.css?inline";
import imageCss from "./kinds/image.css?inline";
import layoutCss from "./kinds/layout.css?inline";
import dockCss from "./kinds/dock.css?inline";
import symbolsCss from "./kinds/symbols.css?inline";
import textCss from "./kinds/text.css?inline";
import workCss from "./kinds/work.css?inline";
import editorCss from "./kinds/editor.css?inline";
import elCss from "./kinds/el.css?inline";
import overlayCss from "./kinds/overlay.css?inline";
import reviewCss from "./kinds/review.css?inline";
import usageCss from "./kinds/usage.css?inline";
import performanceCss from "./kinds/performance.css?inline";
import pickerCss from "./kinds/picker.css?inline";
import railCss from "./kinds/rail.css?inline";
import memberBarCss from "./kinds/member-bar.css?inline";
import trayCss from "./kinds/tray.css?inline";
import tapeCss from "./kinds/tape.css?inline";
import tasksCss from "./kinds/tasks.css?inline";
import motionCss from "./kinds/motion.css?inline";
import chartCss from "./kinds/chart.css?inline";
import foldCss from "./kinds/fold.css?inline";
import changesCss from "./kinds/changes.css?inline";
import filesCss from "./kinds/files.css?inline";
import ompLayoutCss from "./kinds/omp-layout.css?inline";
import themeCss from "./theme.css?inline";

// Vite minifies these strings in production. The host installs them only in its shadow root.
const css = themeCss + layoutCss + dockCss + symbolsCss + controlsCss + textCss + codeCss + diffCss + ansiCss + workCss + imageCss + chatCss + noticesCss + editorCss + elCss
  + overlayCss + pickerCss + trayCss + tapeCss + motionCss + chartCss + foldCss + changesCss + filesCss + ompLayoutCss + railCss + memberBarCss + usageCss + performanceCss
  + tasksCss + reviewCss;
export const rendererFamilies = {
  layout, panes, symbols, controls, prose, markdown, code, diff, ansi, work, images, chat, questions: questionKinds, chrome, editor, elements, overlay, picker,
  motion, meter, chart,
} satisfies Record<string, Renderers>;
/** Roles with their own props, and those drawn by their own views. */
export const roleFamilies = { tray: trayRoles, tape: tapeRoles, work: workRoles, controls: composerRoles, questions: questionRoles, members: memberDetailRoles, tasks: tasksRoles } satisfies Record<string, Roles>;
const roleViews: Roles = Object.assign({}, ...Object.values(roleFamilies));
const builtInRenderers: Renderers = Object.assign({}, ...Object.values(rendererFamilies));

export type { Message, Renderers, SurfaceEvent };
export type { NodeView, Renderer } from "./common";
export type { FieldFiles } from "./input/fields";
export { asPosition, type Position } from "./input/position";
export type Reply = TerminalCapabilities & { r: "hello"; v: 1; term: string; kinds: string[]; features: string[]; dark: boolean };

interface Options {
  /**
   * Everything for the program, in the order it happened. `k` is the bytes Tern
   * would write to the program's pty for keys, a paste and IME text: write them
   * to its input unchanged. `typed` numbers an input that the page draws before
   * the program answers: give both to the program at once.
   */
  send(message: { verb: "r"; body: Reply } | { verb: "e"; body: SurfaceEvent | TerminalEvent | ({ ev: "error"; msg: string; sf?: string; sheet?: string }); typed?: number } |
    { verb: "k"; body: { data: string }; typed?: number }): void;
  renderers?: Renderers;
  /** Drawing overrides for roles whose kinds are already supported. */
  roles?: Renderers;
  /** The page's rules for its program's roles, added after the Web's own sheet. */
  css?: string;
  term?: string;
  dark?: boolean;
  /** How keys and pastes are written: kitty keys (flag 1) and bracketed paste, as the TSP SDK asks for. Both default on. */
  keys?: Partial<KeyModes>;
  files?: import("./input/fields").FieldFiles;
  /** Open a local image on user activation. Without this, paths remain text. */
  imagePath?: LoadImagePath;
  /** Use the path in this node as the project's display root; file data comes only from the provider. */
  fileView?: FileViewOptions;
  foldWork?: boolean;
  foldThinking?: boolean;
  position?: Position;
  /** Runs once after the first nonempty frame draws, before restoring the position. */
  firstDraw?: () => void;
  /** Center inline transcripts and keep the editor visible in their dock. */
  reader?: boolean;
  rail?: RailOptions;
  panelWidthKey?: string;
}

interface Mounted {
  host: HTMLElement;
  shadow: ShadowRoot;
  store: ViewStore;
  root: Root;
  scope: string;
  sheets: Map<string, { css: string; identity: number; sheet: CSSStyleSheet }>;
  receipt?: ReturnType<typeof frameReceipt>;
  reveal: { current: RevealFold | null };
  geometry?: { frame: number; effects: (readonly Effect[])[]; firstDraw?: boolean; drawn?: number };
  whenDrawn(version: number): void;
  drawn?: boolean;
  firstFocusSeen?: boolean;
  restoredFocus?: HTMLElement;
}

let nextScope = 0;

function FirstDraw({ draw }: { draw(): void }) {
  useLayoutEffect(() => { queueMicrotask(draw); }, [draw]);
  return null;
}

/** Mount one program. The caller owns TSP transport, not region layout. */
export function mountTsp(host: HTMLElement, options: Options) {
  const doc = host.ownerDocument;
  const win = doc.defaultView!;
  const mounted = new Map<string, Mounted>();
  const fold: FoldOptions = { foldWork: options.foldWork ?? true, foldThinking: options.foldThinking ?? false };
  const blobs = new Blobs();
  const renderers = { ...builtInRenderers, ...options.renderers };
  const roles = options.roles ? { ...roleViews, ...options.roles } : roleViews;
  const kinds = Object.keys(renderers);
  const appearance = doc.defaultView?.matchMedia?.("(prefers-color-scheme: dark)");
  let dark = options.dark ?? appearance?.matches ?? false;
  let app: string | undefined;
  let version: string | undefined;
  let greeted = false;
  let listening = 0;
  let position = options.position;
  let firstDraw = options.firstDraw;
  const send = (body: SurfaceEvent | TerminalEvent, typed?: number) => options.send({ verb: "e", body, ...(typed !== undefined && { typed }) });
  const reports = terminalReports(host, send);
  const ack = (sf: string, s: number) => send({ ev: "ack", sf, s });
  const platform = (doc.defaultView?.navigator as Navigator & { userAgentData?: { platform: string } } | undefined);
  const program: Program = {
    features: new Set(), keys: { kitty: options.keys?.kitty ?? true, paste: options.keys?.paste ?? true },
    mac: /mac|iphone|ipad/i.test(platform?.userAgentData?.platform ?? platform?.platform ?? ""),
    write: (data, typed) => options.send({ verb: "k", body: { data }, ...(typed !== undefined && { typed }) }),
  };
  const error = (msg: string, sf?: string, sheet?: string) => options.send({ verb: "e", body: { ev: "error", msg, sf, sheet } });
  const restore = (view: Mounted) => {
    if (position?.surface !== view.store.surface.id || !view.host.isConnected) return;
    const saved = position;
    position = undefined;
    const focus = restorePosition(view.shadow, view.store, saved);
    if (focus && !view.firstFocusSeen) view.restoredFocus = focus;
  };
  // The program's focus comes in a frame after the scene, and a page that reconnects refuses it while inert.
  // Keys typed before it go to the program, as in a terminal.
  const takeKeys = (view: Mounted) => {
    const active = doc.activeElement;
    if (!active || active === doc.body) view.store.onFocus?.(!!view.shadow.querySelector(".cb-dock .cb-editor[data-id]"));
  };
  const finishFrame = (view: Mounted, drawn: number) => {
    if (view.receipt?.current() !== drawn) return;
    try { restore(view); } finally { view.receipt.flush(drawn); }
  };
  const render = (view: Mounted) => view.root.render(<BlobContext.Provider value={blobs}>
    <ImagePathLoader.Provider value={options.imagePath}>
      <SurfaceView store={view.store} scope={view.scope} dark={dark} app={app} version={version} fold={fold} reveal={view.reveal} reader={options.reader} rail={options.rail}
        panelWidthKey={options.panelWidthKey} fileView={options.fileView} />
    </ImagePathLoader.Provider>
    {firstDraw && view.store.surface.sequence > 0 && <FirstDraw draw={() => {
      if (!firstDraw || !view.host.isConnected) return;
      queueGeometry(view).firstDraw = true;
    }} />}
    {view.receipt && <FrameCommit receipt={view.receipt} whenDrawn={view.whenDrawn} />}
  </BlobContext.Provider>);
  const theme = (value: boolean) => {
    if (dark === value) return;
    dark = value;
    for (const view of mounted.values()) render(view);
    reports.theme(dark);
  };
  const appearanceChanged = () => theme(appearance?.matches ?? false);
  const close = (id: string) => {
    const view = mounted.get(id);
    if (!view) return;
    mounted.delete(id);
    if (view.geometry) win.cancelAnimationFrame(view.geometry.frame);
    view.receipt?.cancel();
    view.store.close();
    view.root.unmount();
    view.host.remove();
  };
  let nextSheet = 0;
  const queueGeometry = (view: Mounted) => {
    if (!view.geometry) view.geometry = { effects: [], frame: win.requestAnimationFrame(() => {
      const pending = view.geometry;
      view.geometry = undefined;
      if (!pending) return;
      try {
        if (pending.firstDraw && firstDraw && view.host.isConnected) {
          const ready = firstDraw;
          firstDraw = undefined;
          ready();
          takeKeys(view);
          restore(view);
        }
        applyEffects(view.shadow, pending.effects, id => {
          const open = view.reveal.current;
          if (open) flushSync(() => open(id));
        });
      } finally {
        if (pending.drawn !== undefined) finishFrame(view, pending.drawn);
      }
    }) };
    return view.geometry;
  };
  const styles = (surface: Surface) => {
    const view = mounted.get(surface.id);
    if (!view) return;
    const next: Mounted["sheets"] = new Map();
    for (const { name, css } of surfaces.sheets(surface)) {
      const previous = view.sheets.get(name);
      if (previous?.css === css) { next.set(name, previous); continue; }
      const identity = previous?.identity ?? ++nextSheet;
      const report = scopeSheet(css, view.scope, identity);
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(report.css);
      next.set(name, { css, identity, sheet });
      if (report.dropped.length) error(`Ignored CSS: ${report.dropped.join(", ")}`, surface.id, name);
    }
    view.shadow.adoptedStyleSheets = [...next.values()].map(entry => entry.sheet);
    view.sheets = next;
  };
  const update = (surface: Surface, delta?: Delta, sequence?: number) => {
    let view = mounted.get(surface.id);
    const opened = view?.store.surface !== surface;
    if (!view || opened) {
      close(surface.id);
      const container = doc.createElement("div");
      container.className = "tsp-surface";
      container.style.height = "100%";
      container.dataset.tspSurface = surface.id;
      const shadow = container.attachShadow({ mode: "open" });
      const style = doc.createElement("style");
      style.textContent = css + (options.css ?? "");
      const content = doc.createElement("div");
      content.className = "cb-host";
      shadow.append(style, content);
      const store = new ViewStore(surface, renderers, send, program, roles, options.files);
      const created: Mounted = { host: container, shadow, store, root: createRoot(content), scope: `cb${++nextScope}`,
        sheets: new Map(), reveal: { current: null }, whenDrawn(version) {
          if (!created.drawn) {
            created.drawn = true;
            takeKeys(created);
          }
          if (created.geometry || position?.surface === surface.id) queueGeometry(created).drawn = version;
          else finishFrame(created, version);
        } };
      view = created;
      mounted.set(surface.id, view);
      host.append(container);
      render(view);
    }
    if (greeted && sequence !== undefined && !view.receipt) {
      view.receipt = frameReceipt(s => ack(surface.id, s));
      render(view);
    }
    const store = view.store;
    const receipt = view.receipt;
    // Commit focus and its target together. Placement effects read the committed DOM later.
    if (delta?.effects.length) {
      const drawn = view;
      // Initial program focus can arrive in a separate frame from the scene.
      // Preserve a restored DOM target through that focus, unless the person moved it.
      let restoreFocus: HTMLElement | undefined;
      if ((position?.surface === surface.id || drawn.restoredFocus) && delta.effects.some(effect => effect.type === "focus")) {
        drawn.firstFocusSeen = true;
        if (drawn.shadow.activeElement === drawn.restoredFocus) restoreFocus = drawn.restoredFocus;
        drawn.restoredFocus = undefined;
      }
      flushSync(() => {
        render(drawn);
        store.update(delta);
        if (sequence !== undefined) receipt?.accept(sequence);
      });
      // Target geometry runs after the receive task, once per browser frame. Keep scroll order.
      if (delta.effects.some(effect => effect.type !== "focus")) queueGeometry(drawn).effects.push(delta.effects);
      restoreFocus?.focus({ preventScroll: true });
    } else {
      if (view.restoredFocus && sequence !== undefined) view.restoredFocus = undefined;
      store.update(delta);
      if (sequence !== undefined) receipt?.accept(sequence);
    }
    if (opened || delta?.reset) styles(surface);
  };
  const surfaces = new Surfaces({
    update, close, warn: error, style: styles, styleError: (sf, sheet, msg) => error(msg, sf, sheet),
    frameError: (msg, sf, s, op) => options.send({ verb: "e", body: { ev: "error", msg,
      ...(sf !== undefined && { sf }), ...(s !== undefined && { s }), ...(op !== undefined && { op }) } }),
    listening: (surface, open) => {
      if (open) {
        listening++;
        if (greeted) reports.setActive(true);
      } else {
        mounted.get(surface.id)?.receipt?.cancel();
        if (--listening === 0) reports.setActive(false);
      }
    },
    hiddenFrame: (surface, sequence) => { if (greeted) ack(surface.id, sequence); },
    hello: body => {
      if (!object(body) || body.q !== "hello") return;
      app = text(body.app);
      version = text(body.ver)?.trim();
      // Each hello replaces the program features of the last one.
      program.features = new Set(Array.isArray(body.features) ? body.features.filter(f => typeof f === "string") : []);
      for (const view of mounted.values()) render(view);
      if (Array.isArray(body.v) && body.v.includes(1)) {
        const first = !greeted;
        greeted = true;
        options.send({ verb: "r", body: { r: "hello", v: 1, term: options.term ?? "web", kinds: [...kinds],
          features: ["dock", "styles", "font", "scroll", "window", "motion", "tray"], dark, ...reports.capabilities() } });
        if (first && listening) reports.setActive(true);
      }
    },
  });
  const visibility = () => {
    const hidden = doc.hidden;
    surfaces.visibility(hidden);
    reports.visibility();
    if (hidden) for (const view of mounted.values()) view.receipt?.flush();
  };
  doc.addEventListener("visibilitychange", visibility);
  if (options.dark === undefined) appearance?.addEventListener?.("change", appearanceChanged);
  visibility();
  return {
    accept(message: Message) {
      if (message.dir === "out" && message.verb === "b") void blobs.accept(message.body, message.params);
      else surfaces.accept(message);
    },
    /** Submit `text` through composer `id` of surface `sf`, as Tern's `send`: only to a `sendable` field of a program with `send`. */
    send(sf: string, id: string, text: string) {
      const view = mounted.get(sf);
      return view ? sendText(view.store, id, text) : false;
    },
    listening: () => listening > 0,
    confirmedInput() {
      for (const { store } of mounted.values()) {
        if (store.surface.options.listen === false) continue;
        const n = store.confirmedInput();
        if (n !== undefined) return n;
      }
    },
    position() {
      const views = [...mounted.values()];
      const view = views.find(view => view.shadow.activeElement) ?? views[0];
      return view && capturePosition(view.shadow, view.store);
    },
    theme,
    /** The program is gone, and this view stays: draw only what it confirmed. */
    end() {
      program.ended = true;
      for (const { store } of mounted.values()) store.end();
    },
    dispose() {
      doc.removeEventListener("visibilitychange", visibility);
      appearance?.removeEventListener?.("change", appearanceChanged);
      reports.dispose();
      for (const id of mounted.keys()) close(id);
      blobs.close();
    },
  };
}
