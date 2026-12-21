import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Node } from "../../engine";
import { classes, number, plain, text, type NodeAttrs, type NodeView, type Roles } from "../common";
import { layout } from "./layout";
import { TrayElapsed } from "./motion";
import type { ViewStore } from "../store";
import { Icon } from "./symbols";
import { useStore } from "../view";

// The tray as Tern draws it (protocol/surfaces, Tray): the cards in the order sent, a
// lane of their states, a closer look above them, and a menu per card. Every action goes on the
// tray node as Tern sends it, field by field: `{"ev":"action","id":tray,"act","value"}`.

const statuses = ["failed", "queued", "running", "done", "stopped"] as const;
type Status = typeof statuses[number];
const status = (value: unknown): Status => statuses.find(s => s === value) ?? "stopped";
// Tern lets the tray settle before it switches: the cards come in a quarter second after the
// tray stops being quiet and fold nearly a second after it turns quiet.
const comeInMs = 250, foldMs = 950;
const returnMs = 2000;
/** A Kill waits this long for its second press. */
export const killMs = 3000;
// The compact row and the closer look, in px; the transcript keeps 200 px.
const rowPx = 28, peekPx = 152, transcriptPx = 200;

interface Card { id: string; ref: string; status: Status; item: string; look: boolean; count: number; waiting: boolean; watched: boolean }
type Tier = "full" | "row" | "dots";

// One line per child of the tray: a string keeps the snapshot stable while nothing changed.
function summary(store: ViewStore, ids: readonly string[]) {
  return ids.map(id => {
    const p = store.node(id)?.props ?? {};
    return [id, text(p.role) ?? "", text(p.ref) ?? "", text(p.status) ?? "", text(p.item) ?? "", p.look === false ? "" : "1",
      String(Math.floor(number(p.count) ?? 1)), p.waiting === true ? "1" : "", p.watched === true ? "1" : ""].join("\t");
  }).join("\n");
}

export function useTrayChildren(store: ViewStore, ids: readonly string[]) {
  const subscribe = useCallback((notify: () => void) => {
    const off = ids.map(id => store.subscribe(id, notify));
    return () => off.forEach(stop => stop());
  }, [store, ids]);
  const snapshot = useSyncExternalStore(subscribe, () => summary(store, ids));
  return useMemo(() => {
    const cards: Card[] = [];
    let peek: { id: string; ref: string } | undefined;
    for (const line of snapshot ? snapshot.split("\n") : []) {
      const [id, role, ref, state, item, look, count, waiting, watched] = line.split("\t");
      if (role === "collab.view.tray.peek") peek ??= { id, ref };
      else if (role === "collab.view.tray.card" && ref) cards.push({ id, ref, status: status(state), item, look: look === "1", count: Number(count), waiting: waiting === "1", watched: watched === "1" });
    }
    return { cards, peek };
  }, [snapshot]);
}

// The composer's viewing header among the tray's siblings: the agent it names, the node of its way
// back, and whether it names levels above the agent. The first line lists the nodes it was read from.
function viewing(store: ViewStore, parent: string) {
  const ids = [parent];
  let name = "", exit = "", crumb = "";
  for (const editorId of store.node(parent)?.children ?? []) {
    const editor = store.node(editorId);
    if (!text(editor?.props.role)?.startsWith("collab.view.editor")) continue;
    ids.push(editorId);
    for (const focusId of editor!.children) {
      const focus = store.node(focusId);
      if (focus?.props.role !== "collab.view.composer.focus") continue;
      ids.push(focusId, ...focus.children);
      for (const id of focus.children) {
        const node = store.node(id);
        if (node?.props.role === "collab.view.composer.agent") name = plain(node.props.text);
        else if (node?.props.role === "collab.view.composer.exit") exit = id;
        else if (node?.props.role === "collab.view.composer.crumb") crumb = "1";
      }
    }
  }
  return [ids.join(" "), name, exit, crumb].join("\n");
}

function useViewing(store: ViewStore, parent: string) {
  const [ids, setIds] = useState(() => viewing(store, parent).split("\n")[0]);
  const subscribe = useCallback((notify: () => void) => {
    const off = ids.split(" ").map(id => store.subscribe(id, notify));
    return () => off.forEach(stop => stop());
  }, [store, ids]);
  const [read, name, exit, crumb] = useSyncExternalStore(subscribe, () => viewing(store, parent)).split("\n");
  if (read !== ids) setIds(read);
  return { name, exit, crumb: crumb === "1" };
}

type Entry = { label: string; act: string; icon: string; danger?: boolean };

/** What a card's menu offers, by its item and state, as Tern 0.9.59 draws it; the done card has none, a read-only tray offers only Open. */
export function menuFor(card: Card, readonly: boolean): Entry[] {
  if (card.item === "done") return [];
  const open = { label: card.item === "agent" ? "Open chat" : "Open", act: "tray.open", icon: "open" };
  if (readonly) return [open];
  const live = card.status === "running" || card.status === "queued";
  const dismiss = [{ label: "Dismiss", act: "tray.dismiss", icon: "x" }, { label: "Dismiss All Finished", act: "tray.dismiss_all", icon: "x" }];
  if (card.item !== "agent") return live ? [open, { label: "Cancel", act: "tray.stop", icon: "x", danger: true }] : [open, ...dismiss];
  const kill = { label: "Kill", act: "tray.kill", icon: "x", danger: true };
  if (live) return [open, { label: "Steer…", act: "agent.steer", icon: "steer" }, { label: "Stop turn", act: "tray.stop", icon: "square" }, kill];
  return card.status === "stopped" ? [open, ...dismiss] : [open, kill, ...dismiss];
}

function Menu({ at, entries, pick, close }: { at: { x: number; y: number }; entries: Entry[]; pick(entry: Entry): void; close(): void }) {
  const box = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<CSSProperties>({ left: at.x, top: at.y, visibility: "hidden" });
  // Above the pointer, as Tern draws it, kept inside the surface.
  useLayoutEffect(() => {
    const el = box.current!;
    const room = (el.offsetParent as HTMLElement | null)?.getBoundingClientRect();
    const width = room?.width ?? Infinity;
    setStyle({ left: Math.max(0, Math.min(at.x, width - el.offsetWidth)), top: Math.max(0, at.y - el.offsetHeight) });
    el.querySelector<HTMLElement>("button")?.focus({ preventScroll: true });
  }, [at]);
  return <>
    <div className="cb-tray-backdrop" onPointerDown={close} onContextMenu={e => { e.preventDefault(); close(); }} />
    <div className="pop cb-tray-menu" ref={box} role="menu" style={style}
      // The menu's own keys: they never reach the program, as in Tern's menu.
      onKeyDown={e => {
        e.stopPropagation();
        const items = [...e.currentTarget.querySelectorAll<HTMLElement>("button")];
        const at = items.indexOf(e.target as HTMLElement);
        if (e.key === "Escape") close();
        else if (e.key === "ArrowDown" || e.key === "ArrowUp") items[(at + (e.key === "ArrowDown" ? 1 : items.length - 1)) % items.length]?.focus();
        else return;
        e.preventDefault();
      }}>
      {entries.map(entry => <button key={entry.act} type="button" role="menuitem" className={classes("mi cb-act", entry.danger && "danger")}
        onClick={e => { e.stopPropagation(); pick(entry); }}>
        <span className="mi-lead"><Icon name={entry.icon} /></span>{entry.label}
      </button>)}
    </div>
  </>;
}

function Head({ id, state, viewed, useNodeValue, child }: { id: string; state: Status; viewed: boolean } & Pick<NodeView, "useNodeValue" | "child">) {
  const ids = useNodeValue(id, node => node?.children);
  return <div data-id={id} className="cb cb-row gap-none" data-role="collab.view.tray.head">
    <i className="cb-fg cb-deco cb-tray-g" data-g={state} />
    {viewed && <span className="cb-tray-eye"><Icon name="eye" /></span>}
    {ids?.map(child)}
    <span className="cb-deco cb-tray-word">{state}</span>
  </div>;
}

type ObserveName = (box: HTMLElement, slide: HTMLElement) => (() => void) | undefined;
const ModelWidths = createContext<ObserveName | undefined>(undefined);

function modelWidths(): ObserveName {
  let observer: ResizeObserver | undefined;
  const read = new Map<Element, (width: number) => void>();
  return (box, slide) => {
    if (typeof ResizeObserver === "undefined") return;
    observer ??= new ResizeObserver(entries => {
      for (const { target, contentRect: { width } } of entries) read.get(target)?.(width);
    });
    let room = 0, ink = 0, last = 0;
    const update = () => {
      const distance = room > 0 ? Math.max(0, ink - room) : 0;
      if (distance === last) return;
      last = distance;
      if (distance) {
        slide.style.setProperty("--cb-model-offset", `${-distance}px`);
        // The middle half moves. The outer quarters hold before each turn.
        slide.style.setProperty("--cb-model-leg", `${3 + distance / 10}s`);
      } else {
        slide.style.removeProperty("--cb-model-offset");
        slide.style.removeProperty("--cb-model-leg");
      }
    };
    read.set(box, width => { room = width; update(); });
    read.set(slide, width => { ink = width; update(); });
    observer.observe(box);
    observer.observe(slide);
    return () => {
      for (const element of [box, slide]) {
        observer?.unobserve(element);
        read.delete(element);
      }
    };
  };
}

function ModelName({ attrs, children, ...view }: NodeView) {
  const observe = useContext(ModelWidths);
  const box = useRef<HTMLDivElement>(null), slide = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (box.current && slide.current) return observe?.(box.current, slide.current);
  }, [observe]);
  return observe ? <div {...attrs} ref={box} className={classes(attrs.className, "cb-tray-model")}>
    <div className="cb-tray-model-slide" ref={slide}>{children}</div>
  </div> : <Row {...view} attrs={attrs} children={children} />;
}

interface CardProps extends Pick<NodeView, "useNodeValue" | "child"> {
  card: Card; selected: boolean; viewed: boolean; line: boolean; kill: boolean;
  onClick(card: Card): void; onOpen(card: Card): void; onMenu(card: Card, e: MouseEvent): void; onKill(card: Card): void;
}

function TrayCard({ card, selected, viewed, line, kill, onClick, onOpen, onMenu, onKill, useNodeValue, child }: CardProps) {
  const node = useNodeValue(card.id, (node: Node | undefined) => node);
  const head = useNodeValue(card.id, (node, lookup) => node?.children.find(id => lookup(id)?.props.role === "collab.view.tray.head"));
  if (!node) return null;
  const p = node.props;
  return <div data-id={card.id} data-role="collab.view.tray.card" data-status={card.status} data-item={card.item} data-tone={text(p.tone)}
    data-look={card.look ? undefined : "false"} data-waiting={card.waiting ? "" : undefined} aria-selected={selected} aria-label={text(p.aria)}
    title={text(p.title)} className={classes("cb cb-col gap-none cb-tray-card cb-act", line && "line", kill && "kill", viewed && "viewed")}
    onClick={() => onClick(card)} onDoubleClick={() => onOpen(card)} onContextMenu={e => onMenu(card, e)}>
    {node.children.map(id => id === head ? <Head key={id} id={id} state={card.status} viewed={viewed} useNodeValue={useNodeValue} child={child} /> : child(id))}
    {card.look && <span className="cb-deco cb-tray-cue"><Icon name="chev" /></span>}
    {kill && <button type="button" className="cb-deco cb-tray-kill cb-act" onClick={e => { e.stopPropagation(); onKill(card); }}>Kill? Press again</button>}
  </div>;
}

function Lane({ cards, selected, viewed, first, end, readonly, tape }: {
  cards: Card[]; selected?: string; viewed: string; first: number; end: number; readonly: boolean; tape(): void;
}) {
  const counts = new Map<Status, number>();
  for (const card of cards) counts.set(card.status, (counts.get(card.status) ?? 0) + (card.item === "done" ? card.count : 1));
  return <div className="cb-tray-lane">
    <div className="cb-tray-scrub"><div className="cb-tray-segs">
      {cards.map((card, i) => <i key={card.id} data-status={card.status}
        className={classes(card.ref === selected && "sel", card.ref === viewed && "viewed", (i < first || i >= end) && "out")}>
        {card.status === "failed" && <i className="cb-fg" data-g="failed" />}
      </i>)}
    </div></div>
    <div className="cb-tray-counts">
      {statuses.filter(s => counts.get(s)).map(s => <span key={s} data-status={s}><i className="cb-fg" data-g={s} />{counts.get(s)}</span>)}
    </div>
    {!readonly && <button type="button" className="cb-tray-tape cb-act" onClick={tape}>Tape</button>}
  </div>;
}

function useStripReturn(root: React.RefObject<HTMLDivElement | null>, strip: React.RefObject<HTMLDivElement | null>, open: boolean, held: boolean) {
  const sync = useRef<(held: boolean) => void>(null);
  useLayoutEffect(() => {
    const tray = root.current, el = strip.current;
    if (!open || !tray || !el) return;
    const listeners = new AbortController();
    const options = { signal: listeners.signal, passive: true };
    const hasScrollEnd = "onscrollend" in el;
    let hovered = tray.matches(":hover"), touching = false, touchScroll = false;
    let blocked = false, scrolling = false, returning = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const clear = () => { clearTimeout(timer); timer = undefined; };
    const interrupt = () => {
      clear();
      if (returning) {
        returning = false;
        el.scrollTo({ left: el.scrollLeft, behavior: "instant" });
      }
    };
    // A portal can cover the tray and swallow its pointer leave.
    const busy = () => blocked || touching || (hovered && tray.matches(":hover")) || !!tray.querySelector(":focus-visible");
    const schedule = () => {
      if (busy()) { interrupt(); return; }
      if (el.scrollLeft <= 1) { clear(); return; }
      if (timer !== undefined || returning || (touchScroll && scrolling)) return;
      timer = setTimeout(() => {
        timer = undefined;
        touchScroll = false;
        if (busy() || el.scrollLeft <= 1) return;
        returning = !matchMedia("(prefers-reduced-motion: reduce)").matches;
        el.scrollTo({ left: 0, behavior: returning ? "smooth" : "instant" });
      }, returnMs);
    };
    sync.current = held => { blocked = held; schedule(); };
    tray.addEventListener("pointerenter", event => {
      if (event.pointerType !== "touch") { hovered = true; interrupt(); }
    }, options);
    tray.addEventListener("pointerleave", event => {
      if (event.pointerType !== "touch") { hovered = false; schedule(); }
    }, options);
    const input = () => { interrupt(); schedule(); };
    tray.addEventListener("wheel", input, options);
    tray.addEventListener("pointerdown", input, options);
    tray.addEventListener("keydown", input, options);
    tray.addEventListener("focusin", schedule, options);
    tray.addEventListener("focusout", () => queueMicrotask(() => {
      if (!listeners.signal.aborted) schedule();
    }), options);
    // A native pan can cancel the pointer before the finger lifts. Keep waiting for touchend.
    tray.addEventListener("touchstart", () => { hovered = false; touching = touchScroll = true; interrupt(); }, options);
    const release = (event: TouchEvent) => { touching = event.targetTouches.length > 0; schedule(); };
    tray.addEventListener("touchend", release, options);
    tray.addEventListener("touchcancel", release, options);
    el.addEventListener("scroll", () => {
      scrolling = hasScrollEnd;
      if (el.scrollLeft <= 1) { clear(); returning = false; }
      else if (touchScroll) {
        clear();
        // Older browsers have no scrollend. Start the delay at the last pan event instead.
        if (!hasScrollEnd) schedule();
      }
    }, options);
    el.addEventListener("scrollend", () => { scrolling = returning = false; schedule(); }, options);
    return () => { listeners.abort(); interrupt(); sync.current = null; };
  }, [root, strip, open]);
  useLayoutEffect(() => sync.current?.(held), [open, held]);
}

function Tray({ node, attrs, child, emit, useNodeValue }: NodeView) {
  const store = useStore();
  const p = node.props;
  const { cards, peek } = useTrayChildren(store, node.children);
  const viewed = useViewing(store, node.parent);
  const readonly = p.readonly === true;
  const root = useRef<HTMLDivElement>(null);
  const strip = useRef<HTMLDivElement>(null);
  const observeModel = useMemo(modelWidths, []);
  useLayoutEffect(() => {
    const tray = root.current;
    if (!tray) return;
    const doc = tray.ownerDocument;
    const visibility = () => tray.toggleAttribute("data-model-paused", doc.hidden);
    visibility();
    doc.addEventListener("visibilitychange", visibility);
    return () => doc.removeEventListener("visibilitychange", visibility);
  }, []);
  const keyboard = useSyncExternalStore(store.tray.subscribe, store.tray.snapshot);
  const selected = keyboard.card ?? undefined;
  const inTray = keyboard.card !== undefined;
  const looking = peek && (text(p.peek) ?? peek.ref);
  useLayoutEffect(() => {
    store.tray.update({ id: node.id, cards, viewed: viewed.name, exit: viewed.exit,
      peek: peek && { id: peek.id, ref: looking ?? peek.ref }, focus: p.focus });
  }, [store, node.id, cards, viewed.name, viewed.exit, peek, looking, p.focus]);
  useLayoutEffect(() => () => store.tray.remove(node.id), [store, node.id]);
  const [kill, setKill] = useState<string>();
  const [menu, setMenu] = useState<{ card: Card; x: number; y: number }>();
  const [inside, setInside] = useState(false);
  const [summoned, setSummoned] = useState(false);
  const [tier, setTier] = useState<{ tier: Tier; peek: boolean }>({ tier: "full", peek: true });
  const fullTier = useRef<HTMLSpanElement>(null);
  const [{ width, fade, min }, setStripSize] = useState({ width: 0, fade: 0, min: 180 });
  const [visible, setVisible] = useState({ l: false, r: false, first: 0, end: 0 });
  const act = (name: string, value: string) => emit({ ev: "action", act: name, value });
  // A menu and a kill confirm hold only while their card is there and still offers them: a frame
  // that drops the card, settles it or makes the tray read-only disarms them.
  const current = (ref?: string) => ref === undefined ? undefined : cards.find(card => card.ref === ref);
  const menuCard = current(menu?.card.ref);
  const entries = menuCard ? menuFor(menuCard, readonly) : [];
  const killCard = current(kill);
  const armed = killCard && menuFor(killCard, readonly).some(entry => entry.act === "tray.kill") ? kill : undefined;
  useEffect(() => {
    if (menu && !entries.length) setMenu(undefined);
    if (kill && !armed) setKill(undefined);
  }, [menu, entries.length, kill, armed]);

  // While the composer views an agent, the tray holds its cards up and marks that agent's card.
  const live = cards.length > 0 && (p.quiet !== true || !!viewed.name);
  const [shown, setShown] = useState(live);
  const held = inTray || inside || summoned || !!entries.length || !!armed;
  useEffect(() => {
    if (live === shown || (!live && held)) return;
    const timer = setTimeout(() => setShown(live), live ? comeInMs : foldMs);
    return () => clearTimeout(timer);
  }, [live, shown, held]);
  useEffect(() => {
    if (!kill) return;
    const timer = setTimeout(() => setKill(undefined), killMs);
    return () => clearTimeout(timer);
  }, [kill]);

  // The strip's width and its faded edges (--cb-tray-fade) set the cards' width.
  const lane = useCallback(() => {
    const el = strip.current;
    if (!el) return;
    const style = getComputedStyle(el);
    const across = el.clientWidth;
    const edge = parseFloat(style.getPropertyValue("--cb-tray-fade")) || 0;
    const card = parseFloat(style.getPropertyValue("--theme-tray-card-min")) || 180;
    setStripSize(was => was.width === across && was.fade === edge && was.min === card ? was : { width: across, fade: edge, min: card });
  }, []);
  // A short pane shrinks the cards to one line, then to the dots, so the transcript keeps its room.
  useLayoutEffect(() => {
    const el = root.current, probe = fullTier.current;
    const dock = el?.parentElement;
    const viewport = el?.closest(".cb-surface")?.querySelector(".cb-main-viewport");
    if (!el || !probe || !dock || !viewport || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      // The pane's height less the dock's other rows (the dock may scroll them) and the transcript's room.
      const room = viewport.clientHeight + dock.clientHeight - (dock.scrollHeight - el.offsetHeight) - transcriptPx;
      const cardsPx = probe.offsetHeight;
      const next: Tier = room >= cardsPx ? "full" : room >= rowPx ? "row" : "dots";
      const look = room >= cardsPx + peekPx;
      setTier(was => was.tier === next && was.peek === look ? was : { tier: next, peek: look });
      lane();
    };
    const observer = new ResizeObserver(measure);
    observer.observe(viewport);
    observer.observe(dock);
    observer.observe(el);
    observer.observe(probe);
    measure();
    return () => observer.disconnect();
  }, [lane]);
  const mode = inTray && tier.tier === "dots" ? "row" : tier.tier;
  const open = cards.length > 0 && (shown || summoned || inTray) && mode !== "dots";
  useStripReturn(root, strip, open && mode === "full", inTray || !!(looking && tier.peek) || !!entries.length || !!armed);
  // With cards out of view, the faded edges show only those cards: the whole ones fit between the edges.
  const fits = (room: number) => Math.max(1, Math.min(cards.length, Math.floor(room / min)));
  const room = fade && cards.length > fits(width) ? Math.max(1, width - 2 * fade) : width;
  const cardWidth = width ? Math.floor(room / fits(room)) : undefined;
  const scrolled = useCallback(() => {
    const el = strip.current;
    if (!el) return;
    const start = el.scrollLeft, finish = start + el.clientWidth;
    const l = start > 1, r = finish < el.scrollWidth - 1;
    const first = cardWidth ? Math.max(0, Math.ceil((start - 1) / cardWidth)) : 0;
    const end = cardWidth ? Math.floor((finish + 1) / cardWidth) : 0;
    setVisible(was => was.l === l && was.r === r && was.first === first && was.end === end ? was : { l, r, first, end });
  }, [cardWidth]);
  // The strip narrows on its own when the Main column shows or hides: the cards fit it again.
  useLayoutEffect(() => {
    const el = strip.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(lane);
    observer.observe(el);
    return () => observer.disconnect();
  }, [lane, open]);
  useLayoutEffect(scrolled, [scrolled, cards.length, width, open, mode]);
  // Bring a keyboard selection into view. Viewing alone does not move the strip.
  const selectedId = selected === undefined ? undefined : cards.find(card => card.ref === selected)?.id;
  useLayoutEffect(() => {
    if (keyboard.card === undefined) return;
    const el = strip.current;
    if (el && keyboard.card === null) { el.scrollLeft = 0; return; }
    const card = [...el?.children ?? []].find(child => child instanceof HTMLElement && child.dataset.id === selectedId) as HTMLElement | undefined;
    if (!el || !card) return;
    if (card.offsetLeft < el.scrollLeft || card.offsetLeft + card.offsetWidth > el.scrollLeft + el.clientWidth) el.scrollLeft = card.offsetLeft;
  }, [selectedId, keyboard.card, open, mode]);
  useLayoutEffect(() => {
    if (keyboard.row && tier.peek) root.current?.querySelector("[data-key-selected]")?.scrollIntoView?.({ block: "nearest" });
  }, [keyboard.row, tier.peek]);

  // The one-line tier shows the selected card, the viewed one, at rest the first.
  const line = [selected, viewed.name].find(ref => cards.some(card => card.ref === ref)) ?? cards[0]?.ref;
  const rowIndex = mode === "row" ? cards.findIndex(card => card.ref === line) : -1;

  // The card whose closer look shows: a click on it closes the look.
  const openCard = (card: Card) => {
    store.tray.select(card.item === "agent" ? card.ref : undefined);
    act("tray.open", card.ref);
  };
  const click = (card: Card) => {
    if (card.look && tier.peek && mode === "full") {
      store.tray.select(card.ref);
      act("tray.peek", card.ref === looking ? "" : card.ref);
    }
    else {
      // A card that has no closer look, or no room for one, opens; a look that shows closes first.
      if (looking) act("tray.peek", "");
      openCard(card);
    }
  };
  const press = (card: Card) => {
    if (armed === card.ref) {
      setKill(undefined);
      act("tray.kill", card.ref);
    } else setKill(card.ref);
  };
  const surface = root.current?.closest<HTMLElement>(".cb-surface");
  const pick = (entry: Entry) => {
    const card = menuCard!;
    setMenu(undefined);
    if (entry.act === "tray.kill") press(card);
    else if (entry.act === "tray.open") openCard(card);
    else act(entry.act, entry.act === "tray.dismiss_all" ? "" : card.ref);
  };
  const dot = (card: Card) => {
    if (mode === "dots") openCard(card);
    else { setSummoned(true); store.tray.select(card.ref); }
  };

  let body: ReactNode;
  if (open) {
    body = <div className="cb-tray-cards">
      <button type="button" className={classes("cb-tray-main", !!viewed.exit && "live cb-act", keyboard.card === null && "sel")}
        onClick={viewed.exit ? () => store.tray.back() : undefined}
        title={viewed.exit ? "Main session" : undefined}><span className="cb-tray-main-label">Main</span></button>
      <div className="cb-tray-strip" ref={strip} onScroll={scrolled} style={cardWidth ? { "--cb-tray-cw": `${cardWidth}px` } as CSSProperties : undefined}>
        {cards.map(card => <TrayCard key={card.id} card={card} selected={card.ref === selected} viewed={card.ref === viewed.name} line={card.ref === line}
          kill={card.ref === armed} onClick={click} onOpen={openCard} onKill={press} useNodeValue={useNodeValue} child={child}
          onMenu={(card, e) => {
            e.preventDefault();
            if (!menuFor(card, readonly).length) return;
            const box = surface?.getBoundingClientRect();
            setMenu({ card, x: e.clientX - (box?.left ?? 0), y: e.clientY - (box?.top ?? 0) });
          }} />)}
      </div>
      <button type="button" className="cb-tray-chev prev cb-act" aria-label="Previous" onClick={() => strip.current?.scrollBy({ left: -(cardWidth ?? min) })}><Icon name="chev" /></button>
      <button type="button" className="cb-tray-chev next cb-act" aria-label="Next" onClick={() => strip.current?.scrollBy({ left: cardWidth ?? min })}><Icon name="chev" /></button>
      <Lane cards={cards} selected={selected} viewed={viewed.name} first={rowIndex < 0 ? visible.first : rowIndex}
        end={rowIndex < 0 ? visible.end : rowIndex + 1} readonly={readonly} tape={() => act("fleet.tape", "on")} />
    </div>;
  } else if (cards.length) {
    body = <div className="cb-deco cb-tray-dots">
      {cards.map(card => <span key={card.id} className="cb-tray-pip cb-act" data-item={card.item} data-status={card.status} data-waiting={card.waiting ? "" : undefined} title={card.ref}
        onClick={() => dot(card)}><i className="cb-fg" data-g={card.status} /></span>)}
    </div>;
  }
  return <div {...attrs} ref={root} data-keyboard={inTray ? "" : undefined}
    className={classes(attrs.className, "cb-tray", `tier-${open ? mode : "dots"}`, open && !!peek && tier.peek && "peek",
      visible.l && "more-l", visible.r && "more-r", !!viewed.name && "viewing", viewed.crumb && "crumb", !cards.length && "cb-void")}
    onPointerEnter={() => setInside(true)} onPointerLeave={() => { setInside(false); setSummoned(false); }}>
    <span ref={fullTier} className="cb-tray-fit" aria-hidden="true" />
    <div className="cb-tray-peek">{peek && child(peek.id)}</div>
    <ModelWidths.Provider value={observeModel}>{body}</ModelWidths.Provider>
    {menu && entries.length > 0 && surface && createPortal(<Menu at={menu} entries={entries} pick={pick} close={() => setMenu(undefined)} />, surface)}
  </div>;
}

// A step of a closer look and a finished agent's row: a `row` whose state colors its mark.
const Row = layout.row.View;
function Stated({ attrs, ...view }: NodeView) {
  const p = view.node.props;
  return <Row {...view} attrs={{ ...attrs, "data-state": text(p.state), "data-status": text(p.status) } as NodeAttrs} />;
}

function DoneRow({ attrs, ...view }: NodeView) {
  const { tray } = useStore();
  const selected = useSyncExternalStore(tray.subscribe, () => tray.snapshot().row === view.node.id);
  return <Stated {...view} attrs={{ ...attrs, "data-key-selected": selected ? "" : undefined } as NodeAttrs} />;
}

/** The tray's roles and the props each takes on top of its kind's; the tray reads its cards, dots and peek as data. */
export const trayRoles = {
  "collab.view.tray": { View: Tray, props: ["main", "quiet", "focus", "peek", "readonly"] },
  "collab.view.tray.card": { props: ["item", "ref", "status", "acted", "look", "count", "waiting", "watched", "compacting"] },
  "collab.view.tray.dot": { props: ["status"] },
  "collab.view.tray.peek": { props: ["ref", "detail"] },
  "collab.view.tray.time": { View: TrayElapsed, props: [] },
  "collab.view.tray.runs": { View: ModelName, props: [] },
  "collab.view.tray.ev": { View: Stated, props: ["state"] },
  "collab.view.tray.done.item": { View: DoneRow, props: ["ref", "status"] },
} satisfies Roles;
