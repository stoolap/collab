import { createContext, useEffect, useId, useLayoutEffect, useRef, useState, type ComponentType, type CSSProperties, type PointerEvent as ReactPointerEvent, type ReactNode, type Ref,
  type RefObject } from "react";
import { object } from "../../engine";
import { localButton, number, plain, text, tone, type NodeView } from "../common";
import { opener, returnFocus } from "../input/return-focus";
import { reduceSheetMotion, sheetTiming, slideReader } from "./sheet-motion";
import { Icon } from "./symbols";
import { pageCameUnder } from "./tab-row";

type RailSwitch = ComponentType<{ compact?: boolean }>;
type RailSwitches = { notificationSwitch?: RailSwitch; themeSwitch?: RailSwitch; connectionSwitch?: RailSwitch; extras: string };
export type RailOptions = RailSwitches & { name: string; logo: string; storageKey: string | false };
export const RailExtras = createContext<string | undefined>(undefined);
export const NarrowRailSwitches = createContext<RailSwitches | undefined>(undefined);
type Entry = { key: string | RegExp; group: "doors" | "status" | "bottom"; label?: string; panel?: string; railIcon?: string; icon?: string; count?: boolean };
const entries: readonly Entry[] = [
  { key: "folder", group: "doors", label: "Project files" },
  { key: "unread", group: "doors", label: "Messages", panel: "layer.inbox", railIcon: "rail-messages", count: true },
  { key: "tasks", group: "doors", label: "Tasks", panel: "layer.board", railIcon: "list-checks", count: true },
  { key: "crew", group: "doors", label: "Members", count: true },
  { key: "head", group: "doors", label: "Branches" },
  { key: "tape", group: "doors", label: "Work Tape", panel: "layer.tape", railIcon: "rail-tape" },
  { key: /^poll\d+$/, group: "status" },
  { key: "paused", group: "status" },
  { key: /^context\..+$/, group: "status", icon: "brain" },
  { key: "restart", group: "status" },
  { key: "spend", group: "bottom", label: "Usage", panel: "layer.spend", railIcon: "rail-usage" },
  { key: "keys", group: "bottom", panel: "layer.keys", railIcon: "help" },
];
const keyOf = (parent: string, id: string) => id.slice(parent.length + 1);
const matches = (entry: Entry, key: string) => typeof entry.key === "string" ? entry.key === key : entry.key.test(key);
const entryFor = (key: string) => entries.find(entry => matches(entry, key));
export const inRail = (parent: string, id: string) => entryFor(keyOf(parent, id)) !== undefined;
const panelIcons = new Map(entries.flatMap(({ panel, railIcon }) => panel && railIcon ? [[panel, railIcon] as const] : []));
export const railPanelIcon = (id: string) => panelIcons.get(id);

export function railCount(value: unknown) {
  return plain(value).match(/(?:^| · )([1-9]\d*) (?:new|members?)$/)?.[1];
}

// Program panels take the IME keys. Give the keys back with returnFocus when the panel closes.
export function watchRailPanel(door: HTMLElement, layer: HTMLElement, keys: (() => void) | undefined) {
  const current = () => layer.querySelector(":scope > :is(.cb-overlay, .cb-picker):not(.cb-file-sheet, .cb-hidden, .cb-sheet-exit, [inert])");
  const before = current();
  const from = opener(door);
  let panel: Element | null = null;
  const observer = new MutationObserver(() => {
    const next = current();
    if (!panel && next === before) { observe(); return; }
    if (!panel && next) { panel = next; observe(); return; }
    if (panel === next) return;
    observer.disconnect();
    if (!next) returnFocus(from, layer, keys, panel);
  });
  function observe() {
    observer.disconnect();
    observer.observe(layer, { childList: true });
    for (const child of layer.children) observer.observe(child, { attributes: true, attributeFilter: ["class", "inert"] });
  }
  observe();
  return () => observer.disconnect();
}

const closed = 48, open = 232;
export function readerRoom(css: CSSStyleDeclaration, width: number) {
  return width - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight) - parseFloat(css.getPropertyValue("--cb-reader-column"));
}
export function readerFits(css: CSSStyleDeclaration, width: number) {
  return readerRoom(css, width) >= 0;
}

// The width the eye sees: the rail's box less the clip of a motion under way.
function shownWidth(rail: HTMLElement | null) {
  if (!rail) return undefined;
  const clip = /^inset\(\S+ ([\d.]+)px/.exec(getComputedStyle(rail).clipPath);
  return rail.getBoundingClientRect().width - (clip ? parseFloat(clip[1]) : 0);
}

// The rail keeps its open box while it moves; a clip shows it grow or shrink from the width the eye saw.
function clipRail(rail: HTMLElement, start: number, end: number) {
  rail.dataset.moving = end === open ? "open" : "close";
  const motion = rail.animate([{ clipPath: `inset(0 ${open - start}px 0 0)` }, { clipPath: `inset(0 ${open - end}px 0 0)` }], sheetTiming(rail, "slide"));
  motion.onfinish = () => delete rail.dataset.moving;
  return motion;
}
// The shadow keeps to the edge that the clip shows, and fades as the rail nears its closed width.
function slideShade(shade: HTMLElement, start: number, end: number) {
  const at = (width: number) => ({ transform: `translateX(${width - open}px)`, opacity: (width - closed) / (open - closed), visibility: "visible" });
  return shade.animate([at(start), at(end)], sheetTiming(shade, "slide"));
}
const animates = (el: HTMLElement | null | undefined): el is HTMLElement => !!el && typeof el.animate === "function" && !reduceSheetMotion(el);

export function useRailWidth(surface: RefObject<HTMLElement | null>, storageKey?: string | false) {
  const [expanded, setExpanded] = useState(() => {
    if (!storageKey) return false;
    try { return localStorage.getItem(storageKey) === "open"; } catch { return false; }
  });
  const [max, setMax] = useState(0);
  useLayoutEffect(() => {
    const el = surface.current;
    if (storageKey === undefined || !el || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      const css = getComputedStyle(el);
      setMax(readerFits(css, el.clientWidth - open) ? open : readerFits(css, el.clientWidth - closed) ? closed : 0);
    };
    measure();
    const sizes = new ResizeObserver(measure);
    sizes.observe(el);
    return () => sizes.disconnect();
  }, [storageKey, surface]);
  const width = storageKey !== undefined && max ? expanded && max === open ? open : closed : 0;
  // Only a click moves the rail, with no layout on each frame: the rail keeps its open width and a clip shows it grow or
  // shrink, and the conversation, the dock and a left panel slide along by transform. Each start is where the eye sees
  // it, so a second click mid-way turns back from there.
  const from = useRef<{ rail: number; main?: DOMRect; panels: [HTMLElement, DOMRect][] }>(undefined);
  useLayoutEffect(() => {
    const el = surface.current, start = from.current;
    from.current = undefined;
    const rail = el?.querySelector<HTMLElement>(".cb-rail");
    if (!el || !start || !rail) return;
    const timing = sheetTiming(el, "slide");
    const moving = [clipRail(rail, start.rail, width),
      ...start.main ? slideReader(el, start.main, timing) : [],
      ...start.panels.flatMap(([panel, before]) => {
        const dx = before.left - panel.getBoundingClientRect().left;
        return Math.abs(dx) < 1 ? [] : [panel.animate([{ transform: `translateX(${dx}px)` }, { transform: "none" }], timing)];
      })];
    return () => {
      moving.forEach(motion => motion.cancel());
      delete rail.dataset.moving;
    };
  }, [surface, width]);
  return { width, expanded: width === open, canExpand: max === open, toggle() {
    if (!storageKey) return;
    const el = surface.current;
    if (animates(el)) {
      from.current = { rail: shownWidth(el.querySelector(".cb-rail")) ?? width, main: el.querySelector(".cb-main")?.getBoundingClientRect(),
        panels: Array.from(el.querySelectorAll<HTMLElement>(":scope > .cb-layer > .cb-overlay.side-left:not(.cb-hidden)"), panel => [panel, panel.getBoundingClientRect()]) };
    }
    const next = !expanded;
    setExpanded(next);
    try { localStorage.setItem(storageKey, next ? "open" : "closed"); } catch { /* Optional preference. */ }
  } };
}

// A closed rail opens for a moment when the pointer rests on it, over the conversation: nothing beside it moves and the
// stored choice stays. A press before the delay ends, a held button or touch opens nothing; the toggle pins it.
const peekDelay = 1000, leaveDelay = 200;
function usePeek(expanded: boolean) {
  const nav = useRef<HTMLElement>(null), shade = useRef<HTMLDivElement>(null);
  const [peek, setPeek] = useState(false);
  const timer = useRef<number>(undefined);
  const from = useRef<number>(undefined);
  const shown = peek && !expanded;
  const later = (delay?: number, next?: boolean) => {
    window.clearTimeout(timer.current);
    timer.current = delay === undefined ? undefined : window.setTimeout(() => {
      if (animates(nav.current)) from.current = shownWidth(nav.current);
      setPeek(next!);
    }, delay);
  };
  useEffect(() => () => window.clearTimeout(timer.current), []);
  // A pinned rail, by the toggle or by a wider window, ends the peek and its timer.
  useEffect(() => {
    if (!expanded) return;
    window.clearTimeout(timer.current);
    setPeek(false);
  }, [expanded]);
  useLayoutEffect(() => {
    const rail = nav.current, start = from.current;
    from.current = undefined;
    if (!rail || !shade.current || start === undefined) return;
    const end = shown ? open : closed;
    const moving = [clipRail(rail, start, end), slideShade(shade.current, start, end)];
    return () => {
      moving.forEach(motion => motion.cancel());
      delete rail.dataset.moving;
    };
    // The toggle's own motion takes over from a peek that still closes.
  }, [shown, expanded]);
  // Project files is a portal from a rail item. Use DOM boundaries, not React ancestry.
  const crossesRail = (event: ReactPointerEvent) => {
    const contains = (target: EventTarget | null) => target instanceof Node && event.currentTarget.contains(target);
    return contains(event.target) && !contains(event.relatedTarget);
  };
  return { nav, shade, peek: shown, events: {
    onPointerOver(event: ReactPointerEvent) {
      if (expanded || event.pointerType === "touch" || event.buttons || !crossesRail(event)) return;
      // The person did not point at the rail, and an open rail covers the button that shows the desktop app's tab row.
      if (!shown && pageCameUnder(event)) return;
      later(shown ? undefined : peekDelay, true);
    },
    onPointerOut(event: ReactPointerEvent) {
      if (crossesRail(event)) later(shown ? leaveDelay : undefined, false);
    },
    onPointerDownCapture() { if (!shown) later(); },
  } };
}

export function Rail({ options, ids, item, version, expanded, canExpand, toggle }: {
  options: RailOptions; ids: readonly string[]; item(id: string): ReactNode; expanded: boolean; canExpand: boolean; toggle(): void;
  version?: string;
}) {
  const tip = useId();
  const { nav, shade, peek, events } = usePeek(expanded);
  const { notificationSwitch: Notifications, themeSwitch: Theme } = options;
  const grouped = (group: Entry["group"]) => entries.filter(entry => entry.group === group).flatMap(entry => {
    const children = ids.filter(id => matches(entry, keyOf(options.extras, id))).map(item);
    return entry.key === "keys" ? [Notifications && <Notifications key="notifications" />, Theme && <Theme key="theme" />, ...children] : children;
  });
  const name = expanded ? "Collapse toolbar" : peek && canExpand ? "Keep toolbar open" : "Expand toolbar";
  const style = { "--cb-rail-open": `${open}px` } as CSSProperties;
  return <><div className="cb-rail-shade" ref={shade} data-peek={peek || undefined} style={style} />
  <nav className="cb-rail" ref={nav} aria-label="Workspace tools" data-expanded={expanded || undefined} data-peek={peek || undefined}
    style={style} {...events}
    onKeyDown={event => { if (event.key === "Tab") event.stopPropagation(); }}>
    <div className="cb-rail-scroll">
      <div className="cb-rail-brand">
        <i aria-hidden="true" style={{ maskImage: `url("${options.logo}")` }} />
        <span className="cb-rail-brand-line">
          <b>{options.name}</b>
          {version && <span className="cb-rail-brand-version">v{version}</span>}
        </span>
        <button className="cb-rail-item cb-rail-toggle" type="button" aria-label={name} aria-describedby={tip} aria-expanded={expanded || peek} disabled={!canExpand} {...localButton(toggle)}>
          <Icon name={expanded ? "rail-collapse" : "rail-expand"} />
          <span id={tip} className="cb-rail-tip" role="tooltip">{name}</span>
        </button>
      </div>
      <div className="cb-rail-doors">{grouped("doors")}</div>
      <div className="cb-rail-status">{grouped("status")}{options.connectionSwitch && <options.connectionSwitch />}</div>
      <div className="cb-rail-bottom">{grouped("bottom")}</div>
    </div>
  </nav></>;
}

export function RailSegment({ attrs, node, element }: Pick<NodeView, "attrs" | "node"> & { element?: Ref<HTMLDivElement> }) {
  const tip = useId();
  const entry = entryFor(keyOf(node.parent, node.id))!;
  const p = node.props;
  const value = p.spans ?? p.text;
  const project = entry.key === "folder" ? text(p.project) : undefined;
  const label = project || entry.label || plain(value);
  const explicitCount = number(p.count);
  const count = entry.count ? explicitCount || railCount(value) : undefined;
  const branch = entry.key === "head" ? plain(value) : undefined;
  const heading = project ? `Project files · ${project}` : branch ? `${label} · ${branch}` : count ? `${label} · ${count}` : label;
  const name = project ? `Project files: ${project}` : branch ? heading : count ? `${label}, ${count}${entry.key === "unread" ? " new" : ""}` : label;
  const [title, shortcut] = (attrs.title ?? text(p.title) ?? "").split(/ {2,}/, 2);
  const detail = !project && !branch && entry.key !== "tape" && title !== label && title !== name ? title : undefined;
  const given = attrs["data-tone"] ?? (Array.isArray(value) && object(value[0]) ? tone(value[0].s) : undefined);
  // Tern keeps a quiet segment pale. In the rail, use the same ink for all doors.
  const state = entry.group !== "status" && given === "muted" ? undefined : given;
  return <div {...attrs} className={`${attrs.className} cb-rail-item`} ref={element} tabIndex={0} aria-label={name}
    role={attrs.onClick ? "button" : "group"} aria-describedby={tip} title={undefined} data-tone={state} data-project-door={project ? "" : undefined}
    onPointerUp={event => event.stopPropagation()}>
    <Icon name={entry.railIcon ?? p.icon ?? entry.icon} />
    <span className="cb-rail-label" aria-hidden="true">{label}</span>
    {count && <span className="cb-rail-count" aria-hidden="true">{count}</span>}
    {branch && <span className="cb-rail-value" aria-hidden="true">{branch}</span>}
    <span id={tip} className="cb-rail-tip" role="tooltip">
      <strong>{heading}</strong>{shortcut && <kbd>{shortcut}</kbd>}
      {detail && <span className="cb-rail-tip-detail">{detail}</span>}
    </span>
  </div>;
}
