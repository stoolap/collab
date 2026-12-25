import { createContext, Fragment, memo, useCallback, useContext, useLayoutEffect, useMemo, useRef, useSyncExternalStore, type CSSProperties, type KeyboardEvent, type PointerEvent, type ReactNode, type RefObject, type UIEvent } from "react";
import type { Node } from "../engine";
import { ToastLayer, ToastProvider } from "./kinds/notices";
import { attrsFor, byData, classes, text, type NodeView, type Renderer, type WorkFold } from "./common";
import { attach, describe, takesFocus } from "./input/fields";
import { followSlop, startScrollJump, useScrollIntent, type ScrollMotion } from "./input/scroll-intent";
import { FoldedMain, type FoldOptions, type FoldSlots, type RevealFold } from "./kinds/fold";
import { FileViewHost, type FileViewOptions } from "./kinds/file-viewer";
import { ImagePreview } from "./kinds/image-preview";
import { panelWidths, resizePanel } from "./kinds/panel-resize";
import { NarrowRailSwitches, Rail, RailExtras, readerRoom, useRailWidth, watchRailPanel, type RailOptions } from "./kinds/rail";
import { ScrollJump } from "./kinds/scroll-jump";
import { reduceSheetMotion, sheetTiming, slideReader } from "./kinds/sheet-motion";
import { Tooltip } from "./kinds/tooltip";
import { composerPart } from "./parts";
import type { ViewStore } from "./store";

const regionIds = ["main", "dock", "layer"] as const;
const noChildren: readonly string[] = [];
const StoreContext = createContext<ViewStore | null>(null);
const identity = (node: Node | undefined) => node;
const showTabFocus = (event: KeyboardEvent<HTMLDivElement>) => {
  if (event.key !== "Tab") return;
  const surface = event.currentTarget;
  // Native text fields match :focus-visible after a pointer click too.
  if (surface.classList.contains("cb-reader")) surface.setAttribute("data-tab-focus", "");
  // Firefox does not scroll to a control that is in view when only its ring is cut. Its scroll margin is the ring's room.
  const root = surface.getRootNode() as ShadowRoot, from = root.activeElement;
  requestAnimationFrame(() => {
    const to = root.activeElement;
    if (to !== from && to instanceof HTMLElement && to.tabIndex >= 0 && to.matches(":focus-visible")) to.scrollIntoView({ block: "nearest", inline: "nearest" });
  });
};
const hideTabFocus = (event: PointerEvent<HTMLDivElement>) => event.currentTarget.removeAttribute("data-tab-focus");
// The Reader's dock height does not inherit, so a new height does not restyle every node of a long transcript.
// Chromium ignores @property in a shadow root's sheet; a registration is global.
try {
  CSS.registerProperty({ name: "--cb-dock-height", syntax: "<length>", inherits: false, initialValue: "0px" });
} catch { /* registered already, or a browser without registerProperty: the height then inherits as before */ }

const jumpName = "Jump to end";
function describeJump(button: HTMLButtonElement, lines?: number) {
  const label = lines === undefined ? "" : `${lines} ${lines === 1 ? "line" : "lines"} below`;
  const name = label || jumpName;
  if (button.getAttribute("aria-label") === name) return;
  button.setAttribute("aria-label", name);
  button.firstElementChild!.textContent = label;
}

function useSelection<T>(store: ViewStore, id: string, select: (node: Node | undefined, lookup: ViewStore["node"]) => T) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]);
  return useSyncExternalStore(subscribe, () => select(store.node(id), store.node));
}

/** The surface's store, for the kinds that keep local state: `editor` and `input`. */
export const useStore = () => useContext(StoreContext)!;

function useNodeValue<T>(id: string, select: (node: Node | undefined, lookup: ViewStore["node"]) => T) {
  return useSelection(useContext(StoreContext)!, id, select);
}

const Item = memo(function Item({ store, id, mark, slots, thought, workOpen, added = 0, removed = 0, setWorkOpen, trail, rail }: {
  store: ViewStore; id: string; mark?: string; slots?: FoldSlots; thought?: NodeView["thought"];
  workOpen?: boolean; added?: number; removed?: number; setWorkOpen?: WorkFold["setOpen"]; trail?: boolean; rail?: (id: string) => void;
}) {
  const node = useSelection(store, id, identity);
  const child = useCallback((childId: string): ReactNode => <Fragment key={childId}>
    {slots?.get(childId)?.before}<Item id={childId} store={store} mark={slots?.get(childId)?.mark} thought={slots?.get(childId)?.thought}
      trail={slots?.get(childId)?.trail} />
  </Fragment>, [store, slots]);
  const ids = node?.children ?? noChildren;
  const children = useMemo(() => ids.map(child), [ids, child]);
  if (!node) return null;
  const role = text(node.props.role);
  const kind: Renderer | undefined = Object.hasOwn(store.kinds, node.kind) ? store.kinds[node.kind] : undefined;
  const byRole = kind && role && Object.hasOwn(store.roles, role) ? store.roles[role] : undefined;
  const renderer = byRole?.View ? byRole as Renderer : kind;
  const attrs = attrsFor(node, !!renderer);
  if (mark) attrs.className += ` ${mark}`;
  if (!renderer) return <div {...attrs} data-kind={node.kind}><div className="cb-unsupported-label">Unsupported: {node.kind}{
    (text(node.props.head) || text(node.props.title)) && <> — {text(node.props.head) || text(node.props.title)}</>}</div>{children}</div>;
  const action = (current: typeof node) => {
    const actions = current.props.actions;
    return typeof actions === "object" && actions && "click" in actions ? text(actions.click) : undefined;
  };
  // An event names its own node unless it names another: a list item's `select` names its list.
  const emit = (event: Parameters<ViewStore["emit"]>[0]) => store.emit({ id, ...event });
  const press = (resolve: typeof action, activate: (action: string) => void) => store.press(id, resolve, activate);
  const click = action(node);
  if (click && click !== "toggle" && !renderer.ownClick) {
    attrs.className += " cb-act";
    // Tern sends `select` and `activate` as their own events, naming the node as the item.
    const events = press(action, act => {
      rail?.(id);
      emit(act === "select" || act === "activate" ? { ev: act, item: id } : { ev: "action", act });
    });
    // A child's own interaction does not activate its ancestors.
    attrs.onPointerDown = e => { e.stopPropagation(); events.onPointerDown(e); };
    attrs.onPointerCancel = events.onPointerCancel;
    attrs.onClick = e => { e.stopPropagation(); events.onClick(e); };
    if (rail) {
      attrs.onKeyDown = events.onKeyDown;
      attrs.onKeyUp = events.onKeyUp;
      attrs.onBlur = events.onBlur;
    }
  }
  const work = workOpen !== undefined && setWorkOpen ? { open: workOpen, added, removed, setOpen: setWorkOpen } : undefined;
  return <renderer.View node={node} attrs={attrs} thought={thought} work={work} trail={trail} rail={!!rail} useNodeValue={useNodeValue} child={child} children={children}
    emit={emit} canAct={() => store.canAct(id)} press={press} />;
});

// Seat the tray against the composer in DOM order, not just in paint order. Keep item keys and wire order intact.
function readerDockChildren(children: readonly string[], lookup: ViewStore["node"]) {
  const tray = children.findIndex(id => lookup(id)?.props.role === "collab.view.tray");
  if (tray < 0) return children;
  const composer = children.findIndex((id, i) => {
    const node = i > tray && lookup(id);
    return node && (node.kind === "editor" || composerPart(node.props) === "composer");
  });
  if (composer <= tray + 1) return children;
  return [...children.slice(0, tray), ...children.slice(tray + 1, composer), children[tray]!, ...children.slice(composer)];
}

function ReaderRail({ store, surface, options, version, expanded, canExpand, toggle }: {
  store: ViewStore; surface: RefObject<HTMLDivElement | null>; options: RailOptions; version?: string; expanded: boolean; canExpand: boolean; toggle(): void;
}) {
  const ids = useSelection(store, options.extras, node => node?.children ?? noChildren);
  const watched = useRef<() => void>(undefined);
  useLayoutEffect(() => () => watched.current?.(), []);
  const opened = useCallback((id: string) => {
    watched.current?.();
    const el = surface.current;
    const layer = el?.querySelector<HTMLElement>(":scope > .cb-layer");
    const trigger = layer && el && byData(el, "id", id);
    watched.current = trigger && layer && !trigger.closest(".cb-rail-status") ? watchRailPanel(trigger, layer, () => store.keys?.()) : undefined;
  }, [surface, store]);
  return <Rail options={options} version={version} ids={ids} item={id => <Item key={id} id={id} store={store} rail={opened} />}
    expanded={expanded} canExpand={canExpand} toggle={toggle} />;
}

function Region({ store, id, scope, app, fold, reveal, reading }: {
  store: ViewStore; id: typeof regionIds[number]; scope: string; app?: string; fold?: FoldOptions; reveal?: RefObject<RevealFold | null>; reading?: boolean;
}) {
  const node = useSelection(store, id, identity);
  const region = useRef<HTMLDivElement>(null);
  const render = useCallback((child: string, mark?: string, slots?: FoldSlots, work?: WorkFold, trail?: boolean) =>
    <Item key={`item:${child}`} id={child} store={store} mark={mark} slots={slots} workOpen={work?.open}
      added={work?.added} removed={work?.removed} setWorkOpen={work?.setOpen} trail={trail} />, [store]);
  const rootId = store.surface.id;
  const subscribe = useCallback((notify: () => void) => store.subscribe(rootId, notify), [store, rootId]);
  const roots = useSyncExternalStore(subscribe, store.roots);
  // Wait for React to commit the first scene, not just for the first frame to reach the store.
  useLayoutEffect(() => {
    if (node || roots.length) store.enableSheetMotionAfterPaint();
  }, [store, node, roots]);
  const children = reading && node ? readerDockChildren(node.children, store.node) : node?.children;
  return <div ref={region} className={classes("cb-region", `cb-${id}`, store.surface.options.font === "sans" && "cb-sans")}
    data-scope={scope} data-surface={text(store.surface.options.role)} data-role={text(node?.props.role)} data-app={app}>
    {id === "main" && fold && (fold.foldWork || fold.foldThinking)
      ? <FoldedMain store={store} root={region} options={fold} reveal={reveal} render={render} />
      : children?.map(child => <Item key={child} id={child} store={store} />)}
    {id === "main" && roots.filter(child => !regionIds.some(region => region === child)).map(child => <Item key={child} id={child} store={store} />)}
  </div>;
}

// The one place that decides whether a side panel sits beside the conversation or over it. Beside, the
// conversation and the dock move aside (`--cb-reader-left` and `--cb-reader-right`) and the surface has
// `data-sheet="beside"`, so the composer keeps its typing. Over, the full-height panel covers the dock as in Tern.
function fitReaderPanels(surface: HTMLElement, layer: HTMLElement, store: ViewStore, panelWidthKey?: string) {
  if (typeof ResizeObserver === "undefined") return;
  const side = ":scope > .cb-overlay.at-side:is(.side-left, .side-right):not(.modal, .cb-hidden, .cb-sheet-exit)";
  const widths = panelWidthKey ? panelWidths(panelWidthKey) : undefined;
  type Panel = { el: HTMLElement; card: HTMLElement; right: boolean; resize?: ReturnType<typeof resizePanel> };
  let panels: Panel[] = [];
  let left = 0, right = 0;
  let moving: Animation[] = [];
  const fit = (kind?: "slide" | "exit") => {
    let start = 0, end = 0;
    if (panels.length) {
      for (const { el, card, right } of panels) {
        if (!right && card.offsetWidth) start = Math.max(start, card.offsetWidth + parseFloat(getComputedStyle(el).paddingLeft));
      }
      const room = readerRoom(getComputedStyle(surface), layer.clientWidth - start);
      for (const { el, card, right, resize } of panels) {
        if (!right) continue;
        const inset = parseFloat(getComputedStyle(el).paddingRight);
        resize?.limit(Math.floor(room - inset));
        // Transforms do not change offsetWidth or the padding that sets the card's inset.
        const width = resize ? resize.measure() : card.offsetWidth;
        if (width) end = Math.max(end, width + inset);
      }
      // Beside only while the composer's whole column still fits; otherwise the panel opens over and nothing moves.
      // The persistent file tree can share the window with a narrower conversation.
      const reserved = panels.length === 1 && getComputedStyle(panels[0].el).getPropertyValue("--cb-file-pane-beside") === "1";
      if (!reserved && room < end) start = end = 0;
    }
    // Let each panel keep its finish on the copy that animates out.
    for (const { el } of panels) el.toggleAttribute("data-beside", start > 0 || end > 0);
    if (left === start && right === end) return;
    const main = kind && store.sheetMotionReady && !reduceSheetMotion(surface) && surface.querySelector<HTMLElement>(".cb-main");
    const before = main && main.getBoundingClientRect();
    moving.forEach(animation => animation.cancel());
    moving = [];
    if (left !== start) surface.style.setProperty("--cb-reader-left", `${start}px`);
    if (right !== end) surface.style.setProperty("--cb-reader-right", `${end}px`);
    if (start || end) surface.dataset.sheet = "beside";
    else delete surface.dataset.sheet;
    left = start; right = end;
    if (!main || !before || !kind || typeof main.animate !== "function") return;
    moving = slideReader(surface, before, sheetTiming(surface, kind));
  };
  // Watch the layer and the cards, not the conversation whose width they change.
  const sizes = new ResizeObserver(() => fit());
  const changed = new MutationObserver(watch);
  function watch() {
    changed.disconnect();
    changed.observe(layer, { childList: true });
    for (const el of layer.children) if (el.classList.contains("cb-overlay") && !el.classList.contains("cb-sheet-exit")) {
      changed.observe(el, { attributes: true, attributeFilter: ["class"] });
    }
    sizes.disconnect();
    const previous = panels;
    panels = [];
    for (const el of layer.querySelectorAll<HTMLElement>(side)) {
      const card = el.querySelector<HTMLElement>(":scope > .cb-ov-card");
      if (!card) continue;
      const right = el.classList.contains("side-right");
      const existing = previous.find(panel => panel.el === el && panel.card === card && panel.right === right);
      const id = el.dataset.id;
      panels.push(existing ?? { el, card, right, resize: right && id && widths ? resizePanel(card, id, widths) : undefined });
      sizes.observe(card, { box: "border-box" });
    }
    if (panels.length) sizes.observe(layer);
    const opened = panels.some(panel => !previous.includes(panel));
    const removed = previous.filter(panel => !panels.includes(panel));
    removed.forEach(panel => panel.resize?.dispose());
    const closed = removed.length > 0;
    fit(opened ? "slide" : closed ? "exit" : undefined);
  }
  watch();
  return () => {
    sizes.disconnect(); changed.disconnect();
    panels.forEach(panel => panel.resize?.dispose());
    moving.forEach(animation => animation.cancel());
    surface.style.removeProperty("--cb-reader-left");
    surface.style.removeProperty("--cb-reader-right");
    delete surface.dataset.sheet;
  };
}

export function SurfaceView({ store, scope, app, version, dark, fold, reveal, reader, rail, panelWidthKey, fileView }: {
  store: ViewStore; scope: string; app?: string; version?: string; dark: boolean; fold?: FoldOptions; reveal?: RefObject<RevealFold | null>; reader?: boolean; rail?: RailOptions;
  panelWidthKey?: string;
  fileView?: FileViewOptions;
}) {
  const scroller = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const jump = useRef<HTMLButtonElement>(null);
  const jumpLine = useRef(0);
  const surface = useRef<HTMLDivElement>(null);
  const ime = useRef<HTMLTextAreaElement>(null);
  const imeRef = useCallback((el: HTMLTextAreaElement | null) => {
    ime.current = el;
    if (el) describe(el);
  }, []);
  // Set before the fields' layout effects run, so a field focused in the first frame names its key box.
  // The secret's box comes after the text area, so both are set here.
  const secretRef = useCallback((el: HTMLInputElement | null) => {
    store.ime = el && ime.current ? { text: ime.current, secret: el } : undefined;
    if (!el) return;
    el.hidden = true;
    describe(el);
  }, [store]);
  const lastTop = useRef(0);
  const lastEnd = useRef(0);
  // When rows above the reader grow, the browser's scroll anchor also moves the view toward the
  // old end. That growth moves the last row; a scroll by the reader does not.
  const lastRow = useRef<{ row: HTMLElement | null; top: number }>({ row: null, top: 0 });
  const markLastRow = useCallback(() => {
    const row = (body.current?.firstElementChild?.lastElementChild ?? null) as HTMLElement | null;
    lastRow.current.row = row;
    lastRow.current.top = row?.offsetTop ?? 0;
  }, []);
  const lastRowStayed = () => !!lastRow.current.row?.isConnected && lastRow.current.row.offsetTop === lastRow.current.top;
  const motion = useRef<ScrollMotion>(null);
  const updateJump = useCallback((view: HTMLElement, gap: number, resized = false) => {
    const button = jump.current;
    if (!button || motion.current) return;
    const hidden = gap <= 2 || view.hasAttribute("data-following");
    if (hidden !== button.hidden) {
      if (hidden) {
        if ((view.getRootNode() as ShadowRoot).activeElement === button) view.focus({ preventScroll: true });
        button.removeAttribute("data-expanded");
        describeJump(button);
      }
      button.hidden = hidden;
    }
    if (hidden || !button.hasAttribute("data-expanded")) return;
    if (resized) jumpLine.current = parseFloat(getComputedStyle(view).getPropertyValue("--theme-prose-line"));
    describeJump(button, Math.ceil(gap / jumpLine.current));
  }, []);
  const expandJump = (button: HTMLButtonElement, open: boolean) => {
    if (button.hidden || button.hasAttribute("data-expanded") === open) return;
    button.toggleAttribute("data-expanded", open);
    const view = scroller.current!;
    if (open) updateJump(view, view.scrollHeight - view.clientHeight - view.scrollTop, true);
    else describeJump(button);
  };
  const followEnd = useCallback(() => {
    const view = scroller.current;
    if (!view) return;
    motion.current?.cancel(false);
    view.toggleAttribute("data-following", true);
    view.scrollTop = view.scrollHeight;
    lastTop.current = lastEnd.current = view.scrollTop;
    updateJump(view, 0);
  }, [updateJump]);
  const wheelFollow = useCallback((view: HTMLElement, towardEnd: boolean) => {
    const following = view.hasAttribute("data-following");
    if (towardEnd) {
      // At the end a wheel input can have no scroll event to resume on.
      if (!following && view.scrollHeight - view.clientHeight - view.scrollTop <= 2) followEnd();
    } else if (following && view.scrollTop > 0) {
      // Leave before a resize can pin the viewport between the wheel and scroll events.
      view.removeAttribute("data-following");
    }
  }, [followEnd]);
  const userScroll = useScrollIntent(scroller, true, motion, wheelFollow);
  const mode = text(store.surface.options.mode) ?? "inline";
  const jumpToEnd = (button: HTMLButtonElement) => {
    const view = scroller.current!;
    if ((view.getRootNode() as ShadowRoot).activeElement === button) view.focus({ preventScroll: true });
    startScrollJump(view, motion, end => {
      view.setAttribute("data-following", "");
      lastTop.current = lastEnd.current = end;
      updateJump(view, 0);
    }, () => {
      lastTop.current = view.scrollTop;
      lastEnd.current = Math.max(0, view.scrollHeight - view.clientHeight);
      markLastRow();
      updateJump(view, lastEnd.current - lastTop.current);
    });
  };
  const reading = reader && mode === "inline";
  const toolbar = useRailWidth(surface, reading ? rail?.storageKey : undefined);
  useLayoutEffect(() => {
    const boxes = store.ime!;
    const keyboard = attach(store, surface.current!, boxes, () => scroller.current, followEnd);
    store.keys = keyboard.focus;
    // A focus op must not clear a browser selection or take the keys from another control.
    store.onFocus = editor => {
      const el = surface.current;
      const root = el?.getRootNode() as ShadowRoot | Document | undefined;
      const active = el?.ownerDocument.activeElement;
      const host = (root as ShadowRoot | undefined)?.host;
      const ours = root?.activeElement === boxes.text || root?.activeElement === boxes.secret;
      const given = takesFocus(root?.activeElement?.getAttribute("data-role"));
      if ((store.focus || editor) && (ours || given || !active || active === active.ownerDocument.body || !active.isConnected || active === host)) keyboard.focusUnlessSelected();
    };
    store.onFocus();
    return () => { keyboard.dispose(); store.onFocus = store.keys = undefined; };
  }, [store, followEnd]);
  useLayoutEffect(() => {
    const view = scroller.current!;
    const content = body.current!;
    const host = surface.current!;
    const dock = reading ? host.querySelector<HTMLElement>(":scope > .cb-dock") : null;
    // WebKit can report the new value for an explicit inherit but keep its consumers at zero.
    const parts = dock && host.querySelectorAll<HTMLElement>(".cb-main-viewport, .cb-main-content, .cb-main-floats, .cb-main-fade");
    let overlap = 0;
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(entries => {
      const size = dock && entries.find(entry => entry.target === dock)?.borderBoxSize[0];
      if (size && parts && size.blockSize !== overlap) {
        overlap = size.blockSize;
        const value = `${overlap}px`;
        for (let i = 0; i < parts.length; i++) parts[i].style.setProperty("--cb-dock-height", value);
        // The new padding changes the content's border box. Read its scroll range in that delivery.
        return;
      }
      if (motion.current) motion.current.height = view.clientHeight;
      else if (view.hasAttribute("data-following")) followEnd();
      else {
        lastEnd.current = Math.max(0, view.scrollHeight - view.clientHeight);
        markLastRow();
        updateJump(view, lastEnd.current - view.scrollTop, true);
      }
    });
    observer.observe(content, { box: "border-box" });
    observer.observe(view);
    if (dock) observer.observe(dock, { box: "border-box" });
    return () => {
      observer.disconnect();
      parts?.forEach(part => part.style.removeProperty("--cb-dock-height"));
    };
  }, [followEnd, markLastRow, reading, updateJump]);
  useLayoutEffect(() => {
    const el = surface.current!;
    const layer = reader && mode === "inline" && el.querySelector<HTMLElement>(":scope > .cb-layer");
    if (layer) return fitReaderPanels(el, layer, store, panelWidthKey);
  }, [reader, mode, store, panelWidthKey]);
  const regions = <>
    <textarea className="cb-ime" ref={imeRef} tabIndex={-1} autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false} />
    <input className="cb-ime" type="password" ref={secretRef} tabIndex={-1} autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false} />
    {rail && !!toolbar.width && <ReaderRail store={store} surface={surface} options={rail} version={version} {...toolbar} />}
    <div className="cb-main-area">
      <div className="cb-main-viewport" ref={scroller} tabIndex={0} data-following="" onScrollCapture={onScroll}>
        <div className="cb-main-content" ref={body}><Region store={store} id="main" scope={scope} app={app} fold={fold} reveal={reveal} /></div>
        {reading && <div className="cb-main-fade" aria-hidden="true" />}
      </div>
      <div className="cb-main-floats">
        <ScrollJump className="cb-main-jump" ref={jump} hidden aria-label={jumpName}
          onPointerEnter={e => { if (e.pointerType !== "touch") expandJump(e.currentTarget, true); }}
          onPointerLeave={e => { if (!e.currentTarget.matches(":focus-visible")) expandJump(e.currentTarget, false); }}
          onFocus={e => { if (e.currentTarget.matches(":focus-visible")) expandJump(e.currentTarget, true); }}
          onBlur={e => { if (!e.currentTarget.matches(":hover")) expandJump(e.currentTarget, false); }}
          onPointerDown={e => { if (e.button === 0) e.preventDefault(); }}
          onPointerUp={e => e.stopPropagation()}
          onClick={e => { e.stopPropagation(); jumpToEnd(e.currentTarget); }}><span className="cb-jump-label" aria-hidden="true" /></ScrollJump>
      </div>
      <ToastLayer />
    </div>
    <Region store={store} id="dock" scope={scope} app={app} reading={reading} />
    <Region store={store} id="layer" scope={scope} app={app} />
  </>;
  return <StoreContext.Provider value={store}><ToastProvider store={store}><div className={classes("cb-surface", reading && "cb-reader")} ref={surface} tabIndex={-1} data-theme={dark ? "dark" : "light"} data-mode={text(store.surface.options.mode)}
    style={toolbar.width ? { "--cb-rail-width": `${toolbar.width}px` } as CSSProperties : undefined}
    onKeyDownCapture={showTabFocus} onPointerDownCapture={reading ? hideTabFocus : undefined}><ImagePreview store={store}>
    <RailExtras.Provider value={toolbar.width ? rail?.extras : undefined}>
      <NarrowRailSwitches.Provider value={toolbar.width ? undefined : rail}>
        {fileView ? <FileViewHost options={fileView} store={store}>{regions}</FileViewHost> : regions}
      </NarrowRailSwitches.Provider>
    </RailExtras.Provider>
  </ImagePreview><Tooltip /></div></ToastProvider></StoreContext.Provider>;

  function onScroll(e: UIEvent<HTMLDivElement>) {
    const view = e.currentTarget;
    if (e.target !== view) return;
    if (motion.current) {
      if (e.nativeEvent.isTrusted) return;
      // A program scroll or an explicit keyboard placement takes over from the jump.
      motion.current.cancel(false);
    }
    const top = view.scrollTop;
    const following = view.hasAttribute("data-following");
    if (e.nativeEvent.isTrusted && following && top === lastTop.current) return;
    const previousEnd = lastEnd.current;
    const end = lastEnd.current = Math.max(0, view.scrollHeight - view.clientHeight);
    if (!e.nativeEvent.isTrusted) {
      // Explicit scroll, reveal and position restoration report the position immediately.
      lastTop.current = top;
      view.toggleAttribute("data-following", end - top <= 2);
    } else if (following) {
      const up = Math.min(lastTop.current, end) - top;
      if (up <= 1) return;
      if (!userScroll.current?.(e.nativeEvent)) {
        // The range can shrink and grow before the browser reports its clamp.
        followEnd();
        return;
      }
      if (up <= followSlop) return;
      lastTop.current = top;
      view.removeAttribute("data-following");
    } else if (top > lastTop.current && (end - top <= 2 || Math.abs(previousEnd - top) <= 2 && lastRowStayed()) &&
      userScroll.current?.(e.nativeEvent, true)) {
      // Content can grow after a native scroll reaches the last observed end.
      followEnd();
      return;
    } else {
      lastTop.current = top;
    }
    markLastRow();
    updateJump(view, end - top);
  }
}
