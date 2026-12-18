import { flushSync } from "react-dom";
import { createRoot, type Root } from "react-dom/client";
import { object, type Delta, type Registry, type Surface } from "../engine";
import { Replay, type Message } from "../engine/replay";
import { AnsiView } from "./kinds/ansi";
import { BlobContext, Blobs, ImagePathLoader, type LoadImagePath } from "./content/blobs";
import { chart } from "./kinds/chart";
import { Message as MessageView, Suggestions } from "./kinds/chat";
import { Segment, Status, Toast } from "./kinds/chrome";
import { CodeView } from "./kinds/code";
import { commonProps, text, type Renderers } from "./common";
import { composerRoles, controls } from "./kinds/controls";
import { DiffView } from "./kinds/diff";
import { editor } from "./kinds/editor";
import { applyEffects } from "./effects";
import { elements } from "./kinds/el";
import type { FileViewOptions } from "./kinds/file-viewer";
import { send as sendText } from "./input/fields";
import type { FoldOptions, RevealFold } from "./kinds/fold";
import { images } from "./kinds/image";
import type { KeyModes } from "./input/keys";
import { layout } from "./kinds/layout";
import { MarkdownView } from "./kinds/markdown";
import { meter } from "./kinds/meter";
import { motion } from "./kinds/motion";
import { overlay } from "./kinds/overlay";
import { panes } from "./kinds/panes";
import { picker } from "./kinds/picker";
import { Questions } from "./kinds/questions";
import { scopeSheet } from "./sheet";
import { ViewStore, type Program, type SurfaceEvent } from "./store";
import { symbols } from "./kinds/symbols";
import { FrameCommit, frameReceipt, terminalReports, type TerminalCapabilities, type TerminalEvent } from "./terminal";
import { capturePosition, restorePosition, type Position } from "./input/position";
import { tapeRoleProps, tapeRoles } from "./kinds/tape";
import { TextView } from "./kinds/text";
import { trayRoleProps, trayRoles } from "./kinds/tray";
import { SurfaceView } from "./view";
import { work } from "./kinds/work";
import chatCss from "./kinds/chat.css?inline";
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
import pickerCss from "./kinds/picker.css?inline";
import trayCss from "./kinds/tray.css?inline";
import tapeCss from "./kinds/tape.css?inline";
import motionCss from "./kinds/motion.css?inline";
import chartCss from "./kinds/chart.css?inline";
import foldCss from "./kinds/fold.css?inline";
import changesCss from "./kinds/changes.css?inline";
import filesCss from "./kinds/files.css?inline";
import ompLayoutCss from "./kinds/omp-layout.css?inline";
import themeCss from "./theme.css?inline";

// Vite minifies these strings in production. The host installs them only in its shadow root.
const css = themeCss + layoutCss + dockCss + symbolsCss + controlsCss + textCss + codeCss + diffCss + ansiCss + workCss + imageCss + chatCss + editorCss + elCss
  + overlayCss + pickerCss + trayCss + tapeCss + motionCss + chartCss + foldCss + changesCss + filesCss + ompLayoutCss;
// Documented roles drawn by their own views.
const roleProps = { ...trayRoleProps, ...tapeRoleProps, "omp.fleet.receipt": ["ref", "status"] };
const roleViews = { ...trayRoles, ...tapeRoles, ...composerRoles };
const prose = {
  text: { View: TextView, props: ["text", "spans", "wrap", "truncate", "lines", "measure"] },
  md: { View: MarkdownView, props: ["text", "stream", "head"] },
  code: { View: CodeView, props: ["text", "lang", "path", "numbers", "start", "nums", "marks", "wrap", "preview"] },
  diff: { View: DiffView, props: ["text", "hunks", "path", "lang", "mode", "stream", "wrap"] },
  ansi: { View: AnsiView, props: ["text", "cols", "preview", "follow"] },
} satisfies Renderers;
const conversation = {
  message: { View: MessageView, props: ["variant", "side", "author", "time", "avatar", "continued", "reactions", "reveal", "status", "pending"] },
  questions: { View: Questions, props: ["items", "answers", "step", "variant", "hint", "submit"] },
  suggestions: { View: Suggestions, props: ["items", "variant"] },
  status: { View: Status, props: ["transparent"] },
  seg: { View: Segment, props: ["text", "spans", "icon", "side", "priority"] },
  toast: { View: Toast, props: ["text", "sub", "ttl", "action", "label"] },
} satisfies Renderers;

export const rendererFamilies = {
  layout, panes, symbols, controls, prose, work, images, conversation, editor, elements, overlay, picker, motion, meter, chart,
} satisfies Record<string, Renderers>;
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
   * to its input unchanged.
   */
  send(message: { verb: "r"; body: Reply } | { verb: "e"; body: SurfaceEvent | TerminalEvent | ({ ev: "error"; msg: string; sf?: string; sheet?: string }) } |
    { verb: "k"; body: { data: string } }): void;
  renderers?: Renderers;
  /** Drawing overrides for roles whose kinds are already supported. */
  roles?: Renderers;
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
  /** Center inline transcripts and keep the editor visible in their dock. */
  reader?: boolean;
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
  firstFocusSeen?: boolean;
  restoredFocus?: HTMLElement;
}

let nextScope = 0;

/** Mount one program. The caller owns TSP transport, not region layout. */
export function mountTsp(host: HTMLElement, options: Options) {
  const doc = host.ownerDocument;
  const mounted = new Map<string, Mounted>();
  const fold: FoldOptions = { foldWork: options.foldWork ?? true, foldThinking: options.foldThinking ?? false };
  const blobs = new Blobs();
  const renderers = { ...builtInRenderers, ...options.renderers };
  const roles = options.roles ? { ...roleViews, ...options.roles } : roleViews;
  const kinds = Object.keys(renderers);
  const registry: Registry = {
    kinds: Object.fromEntries(Object.entries(renderers).map(([kind, { props }]) => [kind, [...commonProps, ...props]])),
    roles: [], pending: { kinds: {}, roles: [] }, roleProps,
  };
  const appearance = doc.defaultView?.matchMedia?.("(prefers-color-scheme: dark)");
  let dark = options.dark ?? appearance?.matches ?? false;
  let app: string | undefined;
  let greeted = false;
  let listening = 0;
  let position = options.position;
  const send = (body: SurfaceEvent | TerminalEvent) => options.send({ verb: "e", body });
  const reports = terminalReports(host, send);
  const ack = (sf: string, s: number) => send({ ev: "ack", sf, s });
  const platform = (doc.defaultView?.navigator as Navigator & { userAgentData?: { platform: string } } | undefined);
  const program: Program = {
    features: new Set(), keys: { kitty: options.keys?.kitty ?? true, paste: options.keys?.paste ?? true },
    mac: /mac|iphone|ipad/i.test(platform?.userAgentData?.platform ?? platform?.platform ?? ""),
    write: data => options.send({ verb: "k", body: { data } }),
  };
  const error = (msg: string, sf?: string, sheet?: string) => options.send({ verb: "e", body: { ev: "error", msg, sf, sheet } });
  const render = (view: Mounted) => view.root.render(<BlobContext.Provider value={blobs}>
    <ImagePathLoader.Provider value={options.imagePath}>
      <SurfaceView store={view.store} scope={view.scope} dark={dark} app={app} fold={fold} reveal={view.reveal} reader={options.reader} fileView={options.fileView} />
    </ImagePathLoader.Provider>
    {view.receipt && <FrameCommit receipt={view.receipt} onDraw={position?.surface === view.store.surface.id ? () => {
      if (!position || !view.host.isConnected) return;
      const saved = position;
      position = undefined;
      const focus = restorePosition(view.shadow, view.store, saved);
      if (focus && !view.firstFocusSeen) view.restoredFocus = focus;
    } : undefined} />}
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
    view.receipt?.cancel();
    view.store.close();
    view.root.unmount();
    view.host.remove();
  };
  let nextSheet = 0;
  const styles = (surface: Surface) => {
    const view = mounted.get(surface.id);
    if (!view) return;
    const next: Mounted["sheets"] = new Map();
    for (const { name, css } of replay.sheets(surface)) {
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
      style.textContent = css;
      const content = doc.createElement("div");
      content.className = "sf-host";
      shadow.append(style, content);
      const store = new ViewStore(surface, renderers, send, program, roles, options.files);
      view = { host: container, shadow, store, root: createRoot(content), scope: `sf${++nextScope}`, sheets: new Map(), reveal: { current: null } };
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
    // Effects act on the drawn frame, so a frame with effects is drawn at once, with the view itself
    // when it opened in this frame or one before it that has not been drawn yet.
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
      applyEffects(view.shadow, delta.effects, id => {
        const open = drawn.reveal.current;
        if (open) flushSync(() => open(id));
      });
      restoreFocus?.focus({ preventScroll: true });
    } else {
      if (view.restoredFocus && sequence !== undefined) view.restoredFocus = undefined;
      store.update(delta);
      if (sequence !== undefined) receipt?.accept(sequence);
    }
    if (opened || delta?.reset) styles(surface);
  };
  const replay = new Replay(registry, {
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
    replay.visibility(hidden);
    reports.visibility();
    if (hidden) for (const view of mounted.values()) view.receipt?.flush();
  };
  doc.addEventListener("visibilitychange", visibility);
  if (options.dark === undefined) appearance?.addEventListener?.("change", appearanceChanged);
  visibility();
  return {
    accept(message: Message) {
      if (message.dir === "out" && message.verb === "b") void blobs.accept(message.body, message.params);
      else replay.accept(message);
    },
    /** Submit `text` through composer `id` of surface `sf`, as Tern's `send`: only to a `sendable` field of a program with `send`. */
    send(sf: string, id: string, text: string) {
      const view = mounted.get(sf);
      return view ? sendText(view.store, id, text) : false;
    },
    position() {
      const views = [...mounted.values()];
      const view = views.find(view => view.shadow.activeElement) ?? views[0];
      return view && capturePosition(view.shadow, view.store);
    },
    theme,
    dispose() {
      doc.removeEventListener("visibilitychange", visibility);
      appearance?.removeEventListener?.("change", appearanceChanged);
      reports.dispose();
      for (const id of mounted.keys()) close(id);
      blobs.close();
    },
  };
}
