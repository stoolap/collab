import { flushSync } from "react-dom";
import { createRoot, type Root } from "react-dom/client";
import { object, type Delta, type Registry, type Surface } from "../engine";
import { Replay, type Message } from "../engine/replay";
import { AnsiView } from "./ansi";
import { BlobContext, Blobs } from "./blobs";
import { Message as MessageView, Suggestions } from "./chat";
import { Segment, Status, Toast } from "./chrome";
import { CodeView } from "./code";
import { commonProps, text, type Renderers } from "./common";
import { controls } from "./controls";
import { DiffView } from "./diff";
import { editor } from "./editor";
import { applyEffects } from "./effects";
import { elements } from "./el";
import { send as sendText } from "./fields";
import { images } from "./image";
import type { KeyModes } from "./keys";
import { layout } from "./layout";
import { MarkdownView } from "./markdown";
import { overlay } from "./overlay";
import { panes } from "./panes";
import { picker } from "./picker";
import { Questions } from "./questions";
import { scopeSheet } from "./sheet";
import { ViewStore, type Program, type SurfaceEvent } from "./store";
import { symbols } from "./symbols";
import { TextView } from "./text";
import { SurfaceView } from "./view";
import { work } from "./work";
import chatCss from "./chat.css?raw";
import codeCss from "./code.css?raw";
import controlsCss from "./controls.css?raw";
import imageCss from "./image.css?raw";
import layoutCss from "./layout.css?raw";
import symbolsCss from "./symbols.css?raw";
import textCss from "./text.css?raw";
import workCss from "./work.css?raw";
import editorCss from "./editor.css?raw";
import elCss from "./el.css?raw";
import sheetsCss from "./sheets.css?raw";

// Each family of kinds brings its own sheet.
const css = layoutCss + symbolsCss + controlsCss + textCss + codeCss + workCss + imageCss + chatCss + editorCss + elCss + sheetsCss;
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

export type { Message, Renderers, SurfaceEvent };
export type { NodeView, Renderer } from "./common";
export type Reply = { r: "hello"; v: 1; term: "web"; kinds: string[]; features: string[]; dark: boolean };

interface Options {
  /**
   * Everything for the program, in the order it happened. `k` is the bytes Tern
   * would write to the program's pty for keys, a paste and IME text: write them
   * to its input unchanged.
   */
  send(message: { verb: "r"; body: Reply } | { verb: "e"; body: SurfaceEvent | ({ ev: "error"; msg: string; sf?: string; sheet?: string }) } |
    { verb: "k"; body: { data: string } }): void;
  renderers?: Renderers;
  dark?: boolean;
  /** How keys and pastes are written: kitty keys (flag 1) and bracketed paste, as the TSP SDK asks for. Both default on. */
  keys?: Partial<KeyModes>;
}

interface Mounted {
  host: HTMLElement;
  shadow: ShadowRoot;
  store: ViewStore;
  root: Root;
  scope: string;
  sheets: Map<string, { css: string; identity: number; sheet: CSSStyleSheet }>;
}

let nextScope = 0;

/** Mount one program. The caller owns TSP transport, not region layout. */
export function mountTsp(host: HTMLElement, options: Options) {
  const doc = host.ownerDocument;
  const mounted = new Map<string, Mounted>();
  const blobs = new Blobs();
  const renderers = { ...layout, ...panes, ...symbols, ...controls, ...prose, ...work, ...images, ...conversation, ...editor, ...elements,
    ...overlay, ...picker, ...options.renderers };
  const kinds = Object.keys(renderers);
  const registry: Registry = {
    kinds: Object.fromEntries(Object.entries(renderers).map(([kind, { props }]) => [kind, [...commonProps, ...props]])),
    roles: [], pending: { kinds: {}, roles: [] },
  };
  let dark = options.dark ?? doc.defaultView?.matchMedia?.("(prefers-color-scheme: dark)").matches ?? false;
  let app: string | undefined;
  const send = (body: SurfaceEvent) => options.send({ verb: "e", body });
  const platform = (doc.defaultView?.navigator as Navigator & { userAgentData?: { platform: string } } | undefined);
  const program: Program = {
    features: new Set(), keys: { kitty: options.keys?.kitty ?? true, paste: options.keys?.paste ?? true },
    mac: /mac|iphone|ipad/i.test(platform?.userAgentData?.platform ?? platform?.platform ?? ""),
    write: data => options.send({ verb: "k", body: { data } }),
  };
  const error = (msg: string, sf?: string, sheet?: string) => options.send({ verb: "e", body: { ev: "error", msg, sf, sheet } });
  const render = (view: Mounted) => view.root.render(<BlobContext.Provider value={blobs}><SurfaceView store={view.store} scope={view.scope} dark={dark} app={app} /></BlobContext.Provider>);
  const close = (id: string) => {
    const view = mounted.get(id);
    if (!view) return;
    mounted.delete(id);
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
  const update = (surface: Surface, delta?: Delta) => {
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
      const store = new ViewStore(surface, renderers, send, program);
      view = { host: container, shadow, store, root: createRoot(content), scope: `sf${++nextScope}`, sheets: new Map() };
      mounted.set(surface.id, view);
      host.append(container);
      render(view);
    }
    const store = view.store;
    // Effects act on the drawn frame, so a frame with effects is drawn at once, with the view itself
    // when it opened in this frame or one before it that has not been drawn yet.
    if (delta?.effects.length) {
      const drawn = view;
      flushSync(() => {
        render(drawn);
        store.update(delta);
      });
      applyEffects(view.shadow, delta.effects);
    } else store.update(delta);
    if (opened || delta?.reset) styles(surface);
    if (delta?.error) error(delta.error, surface.id);
  };
  const replay = new Replay(registry, {
    update, close, warn: error, style: styles, styleError: (sf, sheet, msg) => error(msg, sf, sheet),
    hello: body => {
      if (!object(body) || body.q !== "hello") return;
      app = text(body.app);
      // Each hello replaces the program features of the last one.
      program.features = new Set(Array.isArray(body.features) ? body.features.filter(f => typeof f === "string") : []);
      for (const view of mounted.values()) render(view);
      if (Array.isArray(body.v) && body.v.includes(1)) {
        options.send({ verb: "r", body: { r: "hello", v: 1, term: "web", kinds: [...kinds], features: ["dock", "styles", "font", "scroll", "window"], dark } });
      }
    },
  });
  const visibility = () => replay.visibility(doc.hidden);
  doc.addEventListener("visibilitychange", visibility);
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
    theme(value: boolean) {
      if (dark === value) return;
      dark = value;
      for (const view of mounted.values()) {
        render(view);
        if (view.store.canAct()) send({ ev: "theme", sf: view.store.surface.id, dark });
      }
    },
    dispose() {
      doc.removeEventListener("visibilitychange", visibility);
      for (const id of mounted.keys()) close(id);
      blobs.close();
    },
  };
}
