import { useId, useLayoutEffect, useRef, useState, type CSSProperties, type MouseEvent, type ReactNode } from "react";
import { object } from "../../engine";
import { byData, classes, number, pick, plain, text, type NodeView, type Renderers } from "../common";
import { nameKeys } from "../input/fields";
import { useStore } from "../view";
import { useNoticeCover } from "./notices";
import { spans } from "./text";
import { useCover } from "./overlay";
import { faceStyle, Icon, initialsOf, pixelMark } from "./symbols";
import { WindowClose, WindowHead } from "./window-head";

// Not drawn yet, as no recorded program sends them: the props
// `anchor`, `density`, `scopeStyle`, `itemsAdd` and `itemsDel` (left unclaimed, so they warn), and
// `search` but its `"list"` value; the `timeline`, `tree` and `tiles` layouts (drawn as `rows`); the `aside` preview (drawn
// `side`); the running timer of an `elapsed` fact; a `text` column growing to its values; the
// sticky group header; the level slider's drag and shader (its steps are buttons); the motion.
// Rows are not virtualized but under a `window`.

type Rec = Record<string, unknown>;
type Entry = { group: Rec } | { item: Rec } | { pending: number };
const recs = (value: unknown) => Array.isArray(value) ? value.filter(object) : [];
const thousands = (n: number) => n.toLocaleString("en-US");
// Picker nouns are plural, including in the search and empty-state labels.
const singular = (noun: string) => /(?:ch|sh|ss|x|z)es$/.test(noun) ? noun.slice(0, -2) : noun.replace(/s$/, "");
const widths: Record<string, number> = { text: 96, num: 52, price: 76, bar: 44, time: 44, elapsed: 52, dim: 64 };
const heights: Record<string, number> = { rows: 36, cards: 54 };
const escapes = (action: Rec) => Array.isArray(action.keys) && action.keys.some(key => key === "esc" || key === "escape");
const reason = (value: unknown) => value === true || !!text(value);

function compact(n: number) {
  return new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 }).format(n).replace("K", "k");
}

function elapsed(ms: number) {
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)}s`;
  const m = Math.floor(s / 60), h = Math.floor(m / 60), d = Math.floor(h / 24);
  return d ? `${d}d${h % 24}h` : h ? `${h}h${m % 60}m` : `${m}m${Math.floor(s % 60)}s`;
}

function Mark({ mark, className }: { mark: Rec; className?: string }) {
  const pixel = pixelMark(mark, classes("cb-picker-mark", className));
  if (pixel) return pixel;
  const name = text(mark.text) ?? "";
  const icon = Icon({ name: text(mark.icon) });
  return <span className={classes("cb-picker-mark", !!icon && "logo", className)} style={faceStyle(text(mark.seed) ?? name)}
    aria-hidden="true">{icon ?? initialsOf(name)}</span>;
}

function Lead({ item }: { item: Rec }) {
  const dot = pick(item.dot, ["neutral", "accent", "info", "success", "warning", "error", "pending", "muted", "user"]);
  const icon = text(item.icon) ?? text(item.role);
  const face = object(item.mark) ? <Mark mark={item.mark} /> : Icon({ name: icon === "settings" ? "sliders" : icon });
  if (!face && !dot) return <span className="cb-picker-lead none" />;
  return <span className="cb-picker-lead">{face}{dot && <span className={classes("cb-picker-dot", !!face && "corner")} data-tone={dot} />}</span>;
}

function Fact({ value, column, index }: { value: unknown; column: Rec; index: number }) {
  const format = pick(column.format, Object.keys(widths)) ?? "text";
  const n = typeof value === "number" && Number.isFinite(value) ? value : undefined;
  const body = format === "bar" && n !== undefined && n >= 0 && n <= 1
    ? <span className="cb-picker-meter"><i className="grow" style={{ width: `${n * 100}%` }} /></span>
    : format === "elapsed" && n !== undefined ? elapsed(n) : n !== undefined ? compact(n) : spans(value);
  return <span className={`cb-picker-fact c${index} f-${format}`} style={{ width: columnWidth(column) }}>{body}</span>;
}

function columnWidth(column: Rec) {
  const base = widths[pick(column.format, Object.keys(widths)) ?? "text"];
  const min = number(column.min);
  return min ? `max(${base}px, ${min}ch)` : `${base}px`;
}

function Label({ item, hits }: { item: Rec; hits: [number, number][] }) {
  const label = plain(item.label);
  const mono = item.mono === true;
  const split = mono && typeof item.label === "string" && label.includes("/") && !hits.length ? label.lastIndexOf("/") + 1 : 0;
  return <span className={classes("cb-picker-label", mono && "mono", split > 0 && "path")}>
    {split ? <><span className="dir">{label.slice(0, split)}</span><span className="name">{label.slice(split)}</span></> : spans(item.label, hits)}
  </span>;
}

function Tags({ item }: { item: Rec }) {
  const badges = recs(item.badges);
  const chips = recs(item.chips);
  if (!badges.length && !chips.length) return null;
  const rest = badges.slice(3);
  const more = rest.length ? rest.map(badge => text(badge.text)).join(", ") : undefined;
  return <span className="cb-picker-tags">
    {badges.slice(0, 3).map((badge, i) => <span key={i} className="cb-picker-badge cb-tint" data-tone={text(badge.tone)} data-tip={text(badge.title)}
      title={text(badge.title) ? "" : undefined}>{text(badge.text)}</span>)}
    {rest.length > 0 && <span className="cb-picker-badge cb-tint more" title="" data-tip={more}>+{rest.length}</span>}
    {chips.map((chip, i) => <span key={`c${i}`} className={classes("cb-picker-chip", chip.on === true && "on", chip.auto === true && "auto")}>
      {text(chip.dot) && <span className="cb-picker-cdot" data-span={text(chip.dot)} />}{text(chip.text)}</span>)}
  </span>;
}

function hitsOf(value: unknown): [number, number][] {
  return (Array.isArray(value) ? value : []).flatMap(pair => Array.isArray(pair) && typeof pair[0] === "number" && typeof pair[1] === "number"
    ? [[pair[0], pair[1]] as [number, number]] : []).sort((a, b) => a[0] - b[0]);
}

function Picker({ node, attrs, child, emit, canAct }: NodeView) {
  const p = node.props;
  // Tern has one slot, the preview. Here a child keyed `notice` stands over the rows it is about.
  const notice = node.children.find(id => id === `${node.id}.notice`);
  const previewed = node.children.filter(id => id !== notice);
  const root = useRef<HTMLDivElement>(null);
  const sheet = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const size = pick(p.size, ["md", "lg", "screen"]) ?? "lg";
  const layout = pick(p.layout, ["rows", "cards"]) ?? "rows";
  const preview = pick(p.preview, ["side", "below", "none"]) ?? (p.preview === "aside" ? "side" : size === "md" ? "none" : "side");
  const noun = text(p.noun) ?? "items";
  const query = text(p.query);
  const state = pick(p.state, ["loading", "error"]);
  const items = new Map(recs(p.items).flatMap(item => text(item.id) ? [[item.id as string, item]] : []));
  const order: (string | Rec)[] = Array.isArray(p.order) ? p.order.filter(entry => typeof entry === "string" || object(entry)) : [...items.keys()];
  const win = object(p.window) && number(p.window.at) !== undefined && number(p.window.size) !== undefined
    ? { at: Math.floor(p.window.at as number), size: Math.min(Math.floor(p.window.size as number), 1048576) } : undefined;
  const selected = text(p.selected);
  const current = new Set(Array.isArray(p.current) ? p.current.filter((id): id is string => typeof id === "string") : []);
  const columns = recs(p.columns).filter(column => text(column.id)).slice(0, 8);
  const actions = recs(p.actions).filter(action => text(action.id));
  const escape = text(actions.find(action => escapes(action) && action.head !== true)?.id) ?? "close";
  const allHits = object(p.hits) ? p.hits : {};
  // Its search takes the program's keys, so a screen reader reads the key box as the search while it shows.
  const store = useStore();
  const searchId = useId();
  const search = text(p.placeholder) ?? `Search ${noun}`;
  useLayoutEffect(() => {
    nameKeys(store, root, query === undefined ? undefined : store.ime?.text, { label: search, multiline: false, readonly: false, text: searchId });
  }, [store, query, search, searchId]);
  useLayoutEffect(() => () => nameKeys(store, root), [store]);

  // Width states, from the sheet's width; fact columns hide lowest priority first.
  const [width, setWidth] = useState(0);
  const [rowsWidth, setRowsWidth] = useState(0);
  const [sideRoom, setSideRoom] = useState(false);
  useLayoutEffect(() => {
    const el = sheet.current!, rows = scroller.current!, layer = root.current!;
    // Keep the original breakpoint: 980 px of room inside the two 24 px margins.
    const read = () => { setWidth(el.clientWidth); setRowsWidth(rows.clientWidth - 16); setSideRoom(layer.clientWidth >= 1028); };
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(el);
    observer.observe(rows);
    observer.observe(layer);
    return () => observer.disconnect();
  }, []);
  const hidden = new Set<number>();
  if (rowsWidth > 0) {
    const fixed = 22 + 28 + (current.size ? 24 : 0) + 10;
    const factWidth = (i: number) => (widths[pick(columns[i].format, Object.keys(widths)) ?? "text"] ?? 96) + 12;
    let room = rowsWidth - fixed - columns.reduce((sum, _, i) => sum + factWidth(i), 0);
    const byPriority = columns.map((column, i) => [number(column.priority) ?? 100, i] as const).sort((a, b) => a[0] - b[0] || b[1] - a[1]);
    for (const [, i] of byPriority) {
      if (room >= 260) break;
      hidden.add(i);
      room += factWidth(i);
    }
  }
  const narrow = width > 0 && width < 760, below = preview === "side" && width > 0 && !sideRoom, phone = width > 0 && width < 640;

  // Rows: group headers and items. A `window` row is the item at its index, or a pending row.
  const entryAt = (i: number): Entry => {
    const id = win ? order[i - win.at] : undefined;
    const item = typeof id === "string" ? items.get(id) : undefined;
    return item ? { item } : { pending: i };
  };
  const listed: Entry[] = [];
  if (!win) for (const entry of order) {
    if (typeof entry !== "string") { if ("group" in entry) listed.push({ group: entry }); continue; }
    const item = items.get(entry);
    if (item) listed.push({ item });
  }
  const shown = win ? win.size : listed.filter(entry => "item" in entry).length;
  const total = number(p.total);
  const rowHeight = heights[layout];

  const last = useRef<string | undefined>(undefined);
  const action = (act: string, value?: string) => canAct() && emit(value === undefined ? { ev: "action", act } : { ev: "action", act, value });
  // As Tern 0.9.59 does: a click on the selected row or the row clicked last activates it, any other
  // selects it; a double click's second click is such a click. A disabled row only selects.
  const click = (e: MouseEvent, item: Rec) => {
    e.stopPropagation();
    if (!canAct()) return;
    const id = item.id as string;
    const again = selected === id || last.current === id;
    last.current = id;
    emit({ ev: again && !reason(item.disabled) ? "activate" : "select", item: id });
  };

  // The window's rows: only those in sight, overscan included, are mounted.
  const [view, setView] = useState({ top: 0, height: 0 });
  // Tern 0.9.59 mounts 20 rows past each edge of the view.
  const overscan = 20;
  const from = win ? Math.max(0, Math.floor(view.top / rowHeight) - overscan) : 0;
  const to = win ? Math.min(win.size, Math.ceil((view.top + view.height) / rowHeight) + overscan) : listed.length;
  // Only the mounted rows are built: a window may be 1,048,576 rows long.
  const entries = win ? Array.from({ length: Math.max(0, to - from) }, (_, i) => entryAt(from + i)) : listed;
  // A pending row is asked for once until new items or a new window answer; asked again after that
  // (its rows may be gone by then), but not while a span that holds it waits.
  const asked = useRef({ items: p.items, window: p.window, spans: [] as [number, number][] });
  useLayoutEffect(() => {
    if (!win || !view.height) return;
    if (asked.current.items !== p.items || asked.current.window !== p.window) asked.current = { items: p.items, window: p.window, spans: [] };
    const waits = (i: number) => asked.current.spans.some(([a, b]) => a <= i && i < b);
    if (!entries.some(entry => "pending" in entry && !waits(entry.pending))) return;
    asked.current.spans.push([from, to]);
    if (canAct()) emit({ ev: "range", from, to });
  });
  useLayoutEffect(() => {
    const el = scroller.current!;
    const read = () => setView(old => old.top === el.scrollTop && old.height === el.clientHeight ? old : { top: el.scrollTop, height: el.clientHeight });
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // Keep the selection in view when it changes, and when the picker opens.
  useLayoutEffect(() => {
    const el = scroller.current!;
    const at = win ? order.indexOf(selected!) : -1;
    const index = win ? (at < 0 ? -1 : win.at + at) : listed.findIndex(entry => "item" in entry && entry.item.id === selected);
    if (index < 0) return;
    const row = win ? { top: index * rowHeight, bottom: (index + 1) * rowHeight }
      : (() => { const r = byData(el, "v", selected!); return r && { top: r.offsetTop, bottom: r.offsetTop + r.offsetHeight }; })();
    if (!row) return;
    if (row.top < el.scrollTop) el.scrollTop = row.top;
    else if (row.bottom > el.scrollTop + el.clientHeight) el.scrollTop = row.bottom - el.clientHeight;
  }, [selected, layout]);

  useCover(root, true);
  useNoticeCover(p.hidden !== true);
  const confirm = object(p.confirm) ? p.confirm : undefined;
  const heads = columns.some(column => text(column.head));
  const firstGroup = listed.findIndex(entry => "group" in entry);
  const colhead = heads && !win && firstGroup !== 0;
  const facts = (value: (column: Rec, i: number) => ReactNode, cls?: string) =>
    <div className={classes("cb-picker-facts", cls)}>{columns.map((column, i) => value(column, i))}</div>;
  const headFacts = facts((column, i) => <span key={i} className={`cb-picker-fact cb-picker-fh c${i} f-${pick(column.format, Object.keys(widths)) ?? "text"}`}
    style={{ width: columnWidth(column) }}>{text(column.head)}</span>);
  const curSlot = (on: boolean) => <span className="cb-picker-cur">{on && <Icon name="check" />}</span>;

  const row = (entry: Entry, index: number) => {
    const style = win ? { position: "absolute", top: index * rowHeight, left: 0, right: 0, height: rowHeight } as CSSProperties : undefined;
    if ("pending" in entry) return <div key={`p${index}`} className="cb-picker-row pend" style={style} aria-hidden="true"><span className="cb-picker-sk" /></div>;
    if ("group" in entry) {
      const count = number(entry.group.count);
      return <div key={`g${index}`} className="cb-picker-row grp" role="presentation">
        <span className="cb-picker-gl">{spans(entry.group.label)}{count !== undefined && <span className="cb-picker-gc">{thousands(count)}</span>}</span>
        {index === firstGroup && heads && <>{headFacts}{curSlot(false)}</>}
      </div>;
    }
    const item = entry.item, id = item.id as string;
    const off = reason(item.disabled);
    const hits = hitsOf(object(allHits) && Object.hasOwn(allHits, id) ? allHits[id] : item.hits);
    const isSel = id === selected;
    const title = text(item.title);
    const label = plain(item.label);
    const full = title && (title === label || item.mono === true && title.includes("/") ||
      object(item.facts) && Object.values(item.facts).includes(title));
    const tip = text(item.disabled) ?? (full ? undefined : title);
    const badges = recs(item.badges);
    const description = [tip, ...badges.map((badge, i) => i < 3
      ? (badge.title !== badge.text ? text(badge.title) : undefined)
      : text(badge.text))].filter((part, i, parts) => part && part !== label && parts.indexOf(part) === i).join("; ");
    const descriptionId = `${searchId}-option-${index}`;
    return <div key={id} id={`cb-picker-${id}`} role="option" aria-selected={isSel} aria-disabled={off || undefined} style={style}
      className={classes("cb-picker-row", !off && "cb-act", isSel && "sel", current.has(id) && "cur", off && "off")} data-pk="row" data-v={id}
      data-tone={text(item.tone)} title={full && !tip ? title : undefined} data-tip={tip} aria-describedby={description ? descriptionId : undefined}
      onClick={e => click(e, item)}>
      <Lead item={item} />
      <div className="cb-picker-txt"><div className="cb-picker-l1">
        <Label item={item} hits={hits} /><Tags item={item} />
        {layout === "rows" && item.detail != null && <span className="cb-picker-detail"><span className="t">{spans(item.detail)}</span></span>}
      </div>{layout === "cards" && item.detail != null && <div className="cb-picker-detail"><span className="t">{spans(item.detail)}</span></div>}</div>
      {columns.length > 0 && facts((column, i) => <Fact key={i} value={object(item.facts) ? item.facts[column.id as string] : undefined} column={column} index={i} />)}
      {curSlot(current.has(id))}
      {description && <span id={descriptionId} hidden>{description}</span>}
      {isSel && confirm && <div className="cb-picker-confirm" role="alertdialog" onClick={e => e.stopPropagation()}>
        <span className="cb-picker-ct">{spans(confirm.text)}</span>
        <button type="button" className="cb-picker-btn danger cb-act" data-pk="act" onClick={() => action(text(confirm.act) ?? "confirm")}>{text(confirm.label) ?? "Delete"}</button>
        <button type="button" className="cb-picker-btn cb-act" data-pk="act" onClick={() => action("cancel")}>Keep</button>
      </div>}
    </div>;
  };

  const actionButton = (a: Rec, cls: string) => {
    const label = text(a.label) ?? (a.id as string);
    const keys = Array.isArray(a.keys) ? a.keys.filter(key => typeof key === "string").join(" ") : "";
    const off = reason(a.disabled);
    const iconOnly = cls === "cb-picker-hact";
    const help = text(a.disabled);
    const tip = help ?? (keys ? `${label}  ${keys}` : iconOnly ? label : undefined);
    const description = help ? help === label ? undefined : help : keys;
    const descriptionId = `${searchId}-action-${a.id}`;
    return <button key={a.id as string} type="button" data-pk="act" data-v={a.id as string}
      className={classes(cls, !off && "cb-act", a.primary === true && "primary", a.danger === true && "danger", a.on === true && "on", off && "off", escapes(a) && "esc")}
      data-tip={tip} aria-describedby={description ? descriptionId : undefined} aria-label={iconOnly ? label : undefined} aria-pressed={a.on === true || undefined}
      aria-disabled={off || undefined} onClick={e => { e.stopPropagation(); if (!off) action(a.id as string); }}>
      {iconOnly ? Icon({ name: text(a.icon) }) ?? [...label][0] : label}
      {description && <span id={descriptionId} hidden>{description}</span>}
    </button>;
  };
  const headActions = actions.filter(a => a.head === true);
  const barActions = actions.filter(a => a.head !== true);
  const primary = barActions.filter(a => a.primary === true);
  const ends = barActions.filter(a => a.primary !== true && a.end === true);
  const left = barActions.filter(a => a.primary !== true && a.end !== true);

  const scopes = recs(p.scopes).filter(scope => text(scope.id));
  const [menu, setMenu] = useState(false);
  const scopeList = (place: "bar" | "menu") => {
    const out: ReactNode[] = [];
    let group: string | undefined;
    scopes.forEach((scope, i) => {
      const next = text(scope.group);
      if (next !== group && next) out.push(<div key={`h${i}`} className="cb-picker-sgh">{next}</div>);
      else if (next !== group && i > 0) out.push(<div key={`s${i}`} className="cb-picker-ssep" />);
      group = next;
      const dot = text(scope.dot);
      const count = number(scope.count);
      const off = reason(scope.disabled);
      const description = text(scope.disabled);
      const descriptionId = `${searchId}-${place}-scope-${i}`;
      out.push(<button key={scope.id as string} type="button" role="tab" aria-selected={scope.id === p.scope}
        className={classes("cb-picker-scope nav-row", !off && "cb-act", scope.id === p.scope && "on", off && "dis")} data-pk="scope" data-v={scope.id as string}
        data-tip={description} aria-describedby={description ? descriptionId : undefined} onClick={e => { e.stopPropagation(); setMenu(false); action("scope", scope.id as string); }}>
        {object(scope.mark) ? <Mark mark={scope.mark} /> : Icon({ name: text(scope.icon) }) ?? <span className="cb-picker-mark none" />}
        <span className="lbl">{spans(scope.label)}</span>
        {dot && <span className="cb-picker-dot" data-tone={dot} />}
        {off && <span className="cb-picker-lock"><Icon name="lock" /></span>}
        {count !== undefined && <span className="meta">{thousands(count)}</span>}
        {description && <span id={descriptionId} hidden>{description}</span>}
      </button>);
    });
    return out;
  };
  const active = scopes.find(scope => scope.id === p.scope);

  const tabs = recs(p.tabs).filter(tab => text(tab.id));
  const strip = object(p.strip) ? p.strip : undefined;
  const level = object(p.level) ? p.level : undefined;
  const steps = level ? recs(level.steps).filter(step => text(step.id)) : [];
  const levelTip = text(level?.disabled) ?? (Array.isArray(level?.keys) ? level.keys.join(" ") : undefined);
  const empty = !state && !(win ? win.size : listed.length);
  const tabAction = actions.find(a => Array.isArray(a.keys) && a.keys.includes("tab"));
  const retry = actions.find(a => a.id === "retry");
  const title = p.title != null && plain(p.title) !== "";
  const cursor = query === undefined ? 0 : Math.min(number(p.cursor) ?? query.length, query.length);
  // search = "list": no head row; the query, if any, leads the list. The backdrop still sends the escape action.
  const headless = p.search === "list";
  const searchRow = query !== undefined && <div className="cb-picker-search" id={searchId}>
    {headless && <span className="cb-picker-ic"><Icon name="search" /></span>}
    <span className="q">{query.slice(0, cursor)}</span><span className="caret" />
    {query ? <span className="q">{query.slice(cursor)}</span> : <span className="ph" aria-hidden="true">{text(p.placeholder) ?? `Search ${noun}…`}</span>}
  </div>;

  return <div {...attrs} ref={root} className={classes(attrs.className, `sz-${size}`, `lay-${layout}`, `pv-${preview}`, current.size > 0 && "has-cur",
    !title && "no-title", query === undefined && "no-query", state && `st-${state}`, narrow && "narrow", below && "pv-below-auto", phone && "phone",
    ...[...hidden].map(i => `h${i}`))}>
    {size !== "screen" && <div className="cb-picker-dim" aria-hidden="true" onClick={e => { e.stopPropagation(); action(escape); }} />}
    <div ref={sheet} className={`cb-picker-sheet f-${pick(p.focus, ["list", "scopes", "tabs", "strip", "preview"]) ?? "list"}`} role="dialog" aria-modal="true"
      aria-label={plain(p.title) || text(p.placeholder) || noun}>
      {!headless && <WindowHead className="cb-picker-head">
        <span className="cb-picker-ic"><Icon name={text(p.icon) ?? "list"} /></span>
        {title && <div className="cb-picker-title"><span className="t">{spans(p.title)}</span>{p.subtitle != null && <span className="sub">{spans(p.subtitle)}</span>}</div>}
        {scopes.length > 0 && <button type="button" className="cb-picker-scopebtn has cb-act" data-pk="menu" aria-expanded={menu}
          onClick={e => { e.stopPropagation(); setMenu(open => !open); }}><span className="lbl">{spans(active?.label)}</span><Icon name="chev" /></button>}
        {searchRow}
        {(state === "loading" || !!query || (total ?? shown) > 0) && <span className="cb-picker-count">{state === "loading" ? "…" :
          `${total !== undefined && total !== shown ? `${thousands(shown)} of ${thousands(total)}` : thousands(shown)} ${(total ?? shown) === 1 ? singular(noun) : noun}`}</span>}
        {headActions.length > 0 && <span className="cb-picker-hacts">{headActions.map(a => actionButton(a, "cb-picker-hact"))}</span>}
        {!actions.some(escapes) && <WindowClose escape={!confirm && !query} className="cb-picker-esc cb-act" data-pk="act" data-v={escape}
          data-picker-tab-close={query === undefined && !tabAction && !headActions.length && !scopes.length ? "" : undefined}
          onClick={e => { e.stopPropagation(); action(escape); }} />}
      </WindowHead>}
      {narrow && menu && <div className="cb-picker-scopemenu" role="menu">{scopeList("menu")}</div>}
      <div className="cb-picker-body">
        {scopes.length > 0 && <div className="cb-picker-scopes" role="tablist">{scopeList("bar")}</div>}
        <div className="cb-picker-center">
          <div className="cb-picker-main">
            {tabs.length > 0 && <div className={classes("cb-picker-tabs", tabs.length <= 4 ? "seg" : "chips")}><div className="cb-picker-tabs-in">
              {tabs.map(tab => <button key={tab.id as string} type="button" className={classes("cb-picker-tab cb-act", tab.id === p.tab && "on")} data-pk="tab"
                data-v={tab.id as string} onClick={e => { e.stopPropagation(); action("tab", tab.id as string); }}>
                <span className="cb-picker-tab-t">{spans(tab.label)}{number(tab.count) !== undefined && <span className="n">{thousands(tab.count as number)}</span>}</span>
              </button>)}
            </div></div>}
            {headless && searchRow}
            {notice && <div className="cb-picker-notice">{child(notice)}</div>}
            {colhead && <div className="cb-picker-colhead"><span className="cb-picker-ch-fill" />{headFacts}{curSlot(false)}</div>}
            <div className={classes("cb-picker-list", (empty || !!state) && "cb-hidden")}>
              <div className="cb-picker-scroll" ref={scroller} onScroll={e => { const el = e.currentTarget; setView({ top: el.scrollTop, height: el.clientHeight }); }}>
                <div className={classes("cb-picker-rows", !!confirm && "confirming")} role="listbox" aria-activedescendant={selected ? `cb-picker-${selected}` : undefined}
                  style={win ? { height: win.size * rowHeight } : undefined}>
                  {entries.map((entry, i) => row(entry, from + i))}
                </div>
              </div>
            </div>
            {(empty || state) && <div className={classes("cb-picker-state", state ?? "empty")}>
              {state === "loading" && Array.from({ length: 8 }, (_, i) => <div key={i} className="cb-picker-sk" />)}
              {state === "error" && <div className="cb-picker-err" role="alert">{spans(p.message)}{retry && actionButton(retry, "cb-picker-btn")}</div>}
              {empty && <div className="cb-picker-empty">
                <span>{query ? `No ${noun} match “${query}”` : p.empty != null ? spans(p.empty) : `No ${noun} yet`}</span>
                {query ? <button type="button" className="cb-picker-btn cb-act" data-pk="act" data-v="clear" onClick={e => { e.stopPropagation(); action("clear"); }}>Clear search</button>
                  : tabAction && actionButton(tabAction, "cb-picker-btn")}
              </div>}
            </div>}
          </div>
          {preview !== "none" && <div className="cb-picker-pv">
            {!previewed.length && <span className="cb-picker-pv-empty">Nothing to preview</span>}
            <div className="cb-picker-pv-slot">{previewed.map(child)}</div>
          </div>}
        </div>
      </div>
      {strip && <div className="cb-picker-strip" role="toolbar">
        {strip.label != null && <span className="cb-picker-strip-l">{spans(strip.label)}</span>}
        <div className="cb-picker-strip-chips">{recs(strip.items).filter(chip => text(chip.id)).map(chip =>
          <button key={chip.id as string} type="button" className={classes("cb-picker-schip cb-act", chip.on === true && "on", chip.id === strip.selected && "sel")}
            data-pk="strip" data-v={chip.id as string} aria-pressed={chip.on === true} onClick={e => { e.stopPropagation(); action("strip", chip.id as string); }}>
            {text(chip.dot) && <span className="cb-picker-cdot" data-span={text(chip.dot)} />}{spans(chip.label)}
          </button>)}</div>
      </div>}
      {level && <div className={classes("cb-picker-level", reason(level.disabled) && "dis")} data-tip={levelTip}>
        <span className="cb-picker-lv-l">{level.icon ? <Icon name={text(level.icon)} /> : spans(level.label)}</span>
        <div className="cb-picker-lv-track">
          {steps.map(step => <button key={step.id as string} type="button" className={classes("cb-picker-lv-step",
            step.id === level.value ? "on" : !reason(level.disabled) && "cb-act")}
            data-pk="level" data-v={step.id as string} aria-describedby={levelTip ? `${searchId}-level` : undefined} onClick={e => {
              e.stopPropagation();
              if (!reason(level.disabled) && step.id !== level.value) action("level", step.id as string);
            }}>{spans(step.label)}</button>)}
        </div>
        {level.detail != null && <span className="cb-picker-lv-d">{spans(level.detail)}</span>}
        {levelTip && <span id={`${searchId}-level`} hidden>{levelTip}</span>}
      </div>}
      {barActions.length > 0 && <div className="cb-picker-bar" role="toolbar">
        {left.map(a => actionButton(a, "cb-picker-btn"))}<span className="cb-picker-bar-fill" />{ends.map(a => actionButton(a, "cb-picker-btn"))}{primary.map(a => actionButton(a, "cb-picker-btn"))}
      </div>}
    </div>
  </div>;
}

export const picker = {
  picker: {
    props: ["size", "layout", "preview", "subtitle", "icon", "query", "cursor", "placeholder", "noun", "focus", "search", "state", "message", "empty",
      "total", "items", "order", "window", "selected", "current", "hits", "columns", "confirm", "scopes", "scope", "tabs", "tab", "strip", "level"],
    View: Picker, ownClick: true,
  },
} satisfies Renderers;
