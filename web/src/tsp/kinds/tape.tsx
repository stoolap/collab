import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
import type { Node } from "../../engine";
import { classes, number, text, type NodeView, type Roles } from "../common";
import { linkKind } from "../content/markdown-tokens";
import type { ViewStore } from "../store";
import { railPanelIcon } from "./rail";
import { Icon } from "./symbols";
import { useStore } from "../view";
import { TaskTape } from "./task-tape";
import {
  categories, category, categoryName, center, focus, merged, pan, panShare, place, shown, stepFrom, zoomBy, zoomTo,
  narrowest, type Category, type Zoom,
} from "./tape-view";

// The Work Tape as Tern draws it (protocol/surfaces, Tape): a lane per tray item, its
// spans along a time axis, a time cursor, the steps of the selected lane and a moment inspector
// for its span at the cursor. Its children are data, none is mounted. While it shows it takes
// every key, as Tern does. What the user does arrives on the tape node, field by field as
// Tern sends it; zoom, pan and the overview stay in the page, as Tern keeps them in the pane.

/** ←/→ move the cursor this far. */
export const scrubMs = 30_000;
/** A press on a zoomed track that moves less than this many pixels is a click, not a pan. */
const slop = 4;
/** A wheel's pixel of travel zooms by e^this. */
const wheelZoom = 0.0045;
const second = 1000, minute = 60 * second, hour = 60 * minute, day = 24 * hour;
const steps = [1, 2, 5, 10, 15, 30].map(s => s * second).concat([1, 2, 3, 5, 10, 15, 30].map(m => m * minute), [1, 2, 3, 6, 12].map(h => h * hour));
// The minor step Tern 0.9.60 draws under the major steps it was seen with; under the others, a fifth.
const minors = new Map([[second, 200], [30 * second, 5 * second], [minute, 15 * second], [2 * minute, 30 * second], [3 * minute, minute], [5 * minute, minute]]);

/** The axis's major step: the smallest that leaves at most six of them; past a day, 1, 2 or 5 times a power of ten days. */
export function axisStep(span: number) {
  const fixed = steps.find(s => span / s <= 6);
  if (fixed) return fixed;
  for (let s = day; ; s *= 10) for (const m of [1, 2, 5]) if (span / (s * m) <= 6) return s * m;
}

/** The axis's minor step under the major step `major`. */
export const minorStep = (major: number) => minors.get(major) ?? major / 5;
const two = (n: number) => String(n).padStart(2, "0");

/** A time on the axis, from the Tape's start: `04:00`, `1:04:00`. */
export function clock(ms: number) {
  const s = Math.floor(Math.max(0, ms) / second);
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60;
  return h ? `${h}:${two(m)}:${two(s % 60)}` : `${two(m)}:${two(s % 60)}`;
}

/** A length of time: `42s`, `4m 00s`, `1h 05m`. */
export function duration(ms: number) {
  const s = Math.floor(Math.max(0, ms) / second);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${two(s % 60)}s`;
  return `${Math.floor(s / 3600)}h ${two(Math.floor(s / 60) % 60)}m`;
}

type Lookup = (id: string) => Node | undefined;
type Timed = { node: Node; from: number; to: number; open: boolean };
type Step = Timed & { cat: Category; cmds: Timed[] };
type Lane = { node: Node; ref: string; name: string; kind: string; status: string; meta?: string; spans: Step[] };
type Door = { kind: "file" | "agent" | "job" | "url"; value: string; line?: number };

function children(node: Node, role: string, lookup: Lookup) {
  const out: Node[] = [];
  for (const id of node.children) {
    const child = lookup(id);
    if (child?.props.role === role) out.push(child);
  }
  return out;
}

// Spans that began by `now`, each ending at its `t1`, else running to `now`.
function timed(node: Node, role: string, now: number, lookup: Lookup) {
  const out: Timed[] = [];
  for (const child of children(node, role, lookup)) {
    const from = number(child.props.t0), end = number(child.props.t1);
    if (from === undefined || from > now || (end !== undefined && end < from)) continue;
    out.push({ node: child, from, to: Math.min(end ?? now, now), open: end === undefined });
  }
  return out;
}

function door(value: unknown): Door | undefined {
  if (typeof value !== "object" || !value) return undefined;
  const target = value as Record<string, unknown>;
  const kind = (["file", "agent", "job", "url"] as const).find(k => k === target.kind);
  const to = text(target.value);
  return kind && to ? { kind, value: to, line: number(target.line) } : undefined;
}

/** The selected lane's span at the cursor, else the last one that ended before it. */
export function stepAt<T extends Timed>(spans: readonly T[], at: number) {
  let step: T | undefined;
  for (const span of spans) {
    if (span.from > at) continue;
    const covers = span.to >= at;
    if (!step || (covers ? step.to < at || span.from >= step.from : step.to < at && span.to >= step.to)) step = span;
  }
  return step;
}

const glyphOf = (state: unknown) => state === "err" ? "failed" : state === "run" ? "running" : "done";
const doorSub = { agent: "Agent thread", job: "Job output", file: "File", url: "Link" } as const;
const doorIcon = { agent: "user", job: "terminal", file: "file", url: "link" } as const;
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

// The Tape's nodes below it, read again when any of them changes: its lanes, spans and commands are
// data it draws itself, not views of their own. The array stays the same while none changed.
function useTree(store: ViewStore, id: string) {
  const last = useRef<Node[]>([]);
  const read = () => {
    const nodes: Node[] = [];
    const walk = (at: string) => {
      const node = store.node(at);
      if (!node) return;
      nodes.push(node);
      node.children.forEach(walk);
    };
    walk(id);
    const was = last.current;
    if (nodes.length !== was.length || nodes.some((node, i) => node !== was[i])) last.current = nodes;
    return last.current;
  };
  const [ids, setIds] = useState(() => read().map(node => node.id).join(" "));
  const subscribe = useCallback((notify: () => void) => {
    const off = ids.split(" ").map(at => store.subscribe(at, notify));
    return () => off.forEach(stop => stop());
  }, [store, ids]);
  const nodes = useSyncExternalStore(subscribe, read);
  const now = nodes.map(node => node.id).join(" ");
  if (now !== ids) setIds(now);
  return nodes;
}

// Follows a press until its release: `move` with each pointer move, `up` with the release.
function follow(e: ReactPointerEvent<HTMLElement>, move: (m: PointerEvent) => void, up?: (m: PointerEvent) => void) {
  const el = e.currentTarget;
  el.setPointerCapture?.(e.pointerId);
  const end = (m: PointerEvent) => {
    el.removeEventListener("pointermove", move); el.removeEventListener("pointerup", end); el.removeEventListener("pointercancel", end);
    if (m.type === "pointerup") up?.(m);
  };
  el.addEventListener("pointermove", move);
  el.addEventListener("pointerup", end);
  el.addEventListener("pointercancel", end);
}

function Tape({ node, attrs, emit }: NodeView) {
  const store = useStore();
  const nodes = useTree(store, node.id);
  const p = node.props;
  const start = number(p.start) ?? 0;
  const now = Math.max(start, number(p.now) ?? start);
  const span = now - start;
  // Rebuilt only when a node below the Tape changed, so a scrub redraws no step or overview row. A
  // lane whose nodes stayed the same, none of them open or yet to begin, is the same object as
  // before, and so is the list when every lane is: a frame that only moves `now` redraws neither.
  const built = useRef<{ lanes: Lane[]; by: Map<string, { nodes: Node[]; now: number; live: boolean; lane: Lane }> }>({ lanes: [], by: new Map() });
  const lanes: Lane[] = useMemo(() => {
    const lookup = (id: string) => store.node(id);
    const by = new Map<string, { nodes: Node[]; now: number; live: boolean; lane: Lane }>();
    const next = children(node, "collab.view.tape.lane", lookup).map(lane => {
      const nodes = [lane];
      for (const id of lane.children) {
        const span = lookup(id);
        if (!span) continue;
        nodes.push(span);
        for (const at of span.children) { const cmd = lookup(at); if (cmd) nodes.push(cmd); }
      }
      const was = built.current.by.get(lane.id);
      if (was && was.nodes.length === nodes.length && was.nodes.every((n, i) => n === nodes[i]) && (!was.live || was.now === now)) {
        by.set(lane.id, was);
        return was.lane;
      }
      const live = nodes.some(n => n !== lane && (n.props.t1 === undefined || (number(n.props.t0) ?? 0) > now));
      const kind = text(lane.props.kind) ?? "agent";
      const spans = timed(lane, "collab.view.tape.span", now, lookup).sort((a, b) => a.from - b.from)
        .map(s => ({ ...s, cat: category(text(s.node.props.tool), kind), cmds: timed(s.node, "collab.view.tape.cmd", now, lookup) }));
      const made: Lane = {
        node: lane, ref: text(lane.props.ref) ?? lane.id, name: text(lane.props.name) ?? text(lane.props.ref) ?? lane.id,
        kind, status: text(lane.props.status) ?? "stopped", meta: text(lane.props.meta) || undefined, spans,
      };
      by.set(lane.id, { nodes, now, live, lane: made });
      return made;
    });
    const same = next.length === built.current.lanes.length && next.every((lane, i) => lane === built.current.lanes[i]);
    built.current = { lanes: same ? built.current.lanes : next, by };
    return built.current.lanes;
  }, [nodes, store]); // `nodes` changes with any node below the Tape, `node` and `now` among them
  // The cursor rides the live edge (`undefined`) until the user moves it.
  const [cursor, setCursor] = useState<number | undefined>(p.follow === false ? now : undefined);
  const [pick, setPick] = useState<string>();
  const [zoom, setZoom] = useState<Zoom>();
  const selected = lanes.find(lane => lane.ref === pick) ?? lanes[0];
  const following = cursor === undefined;
  const at = following ? now : clamp(cursor, start, now);
  const step = selected && stepAt(selected.spans, at);
  const cmdAt = step?.cmds.find(cmd => cmd.from <= at && cmd.to >= at);
  const view = shown(zoom, start, now);
  const len = view.to - view.from;
  // A window as long as the Tape, or longer once its start moved, shows all of it.
  const zoomed = zoom && zoom.len < span ? zoom : undefined;
  const where = (t: number) => len ? 100 * (t - view.from) / len : 100;
  const inView = (t: number) => t >= view.from && t <= view.to;
  const failed = lanes.filter(lane => lane.status === "failed").length;

  const act = (name: string, value: string) => emit({ ev: "action", act: name, value });
  const thread = (ref: string) => { act("tray.thread", ref); act("fleet.tape", "off"); };
  const back = () => act("fleet.tape", "off");
  const lane = (by: number) => {
    const i = selected ? lanes.indexOf(selected) : 0;
    const next = lanes[Math.min(lanes.length - 1, Math.max(0, i + by))];
    if (next) setPick(next.ref);
  };
  // The cursor put at `t`; a window that no longer shows it comes to it.
  const moveCursor = (t: number) => {
    const to = clamp(t, start, now);
    setCursor(to);
    setZoom(z => center(z, start, now, to));
  };
  const toLive = () => { setCursor(undefined); setZoom(z => z && { len: z.len }); };
  const zoomIn = () => setZoom(z => zoomTo(z, start, now, len / zoomBy, at));
  const zoomOut = () => setZoom(z => zoomTo(z, start, now, len * zoomBy, at));
  const focusOn = (s: Timed) => setZoom(focus(s.from, s.to, start, now));
  const stepBy = (by: 1 | -1) => {
    const next = selected && stepFrom(selected.spans, step, by);
    if (next) moveCursor(next.from);
  };

  // The Steps list's calls reach the latest state through this, so the list redraws only when its lane or step does.
  const latest = useRef({ moveCursor, focusOn });
  latest.current = { moveCursor, focusOn };
  const stepActs = useMemo(() => ({ cursor: (t: number) => latest.current.moveCursor(t), focus: (s: Timed) => latest.current.focusOn(s) }), []);
  const setWindow = useCallback((z: Zoom) => setZoom(z), []);

  // Every key is the Tape's while it shows: its own move the cursor, the window and the lanes, the rest do nothing.
  const keys = useRef<(e: KeyboardEvent) => boolean>(() => false);
  keys.current = e => {
    if (e.metaKey || e.ctrlKey || e.altKey) return true;
    // The key comes from the surface's own listener, not React's: draw its move before the next key.
    flushSync(() => {
      switch (e.key.length === 1 ? e.key.toLowerCase() : e.key) {
        case "ArrowLeft": case "ArrowRight": moveCursor(at + (e.key === "ArrowLeft" ? -scrubMs : scrubMs)); break;
        case "Home": moveCursor(start); break;
        case "End": toLive(); break;
        case "ArrowUp": lane(-1); break;
        case "ArrowDown": lane(1); break;
        case "Enter": if (selected) thread(selected.ref); break;
        case "Escape": back(); break;
        case "w": case "=": case "+": zoomIn(); break;
        case "s": case "-": zoomOut(); break;
        case "a": case "d": setZoom(z => pan(z, start, now, (e.key.toLowerCase() === "a" ? -panShare : panShare) * len)); break;
        case ",": stepBy(-1); break;
        case ".": stepBy(1); break;
        case "f": if (step) focusOn(step); break;
        case "o": setZoom(undefined); break;
      }
    });
    return true;
  };
  useEffect(() => {
    const take = (e: KeyboardEvent) => keys.current(e);
    store.tape = take;
    // As in Tern, the Tape has the keys from the moment it shows.
    store.keys?.();
    return () => { if (store.tape === take) store.tape = undefined; };
  }, [store]);

  // The wheel over a track zooms about the time under the pointer; sideways, it pans.
  const body = useRef<HTMLDivElement>(null);
  const wheel = useRef<(e: WheelEvent) => void>(() => {});
  wheel.current = e => {
    const track = (e.target as Element | null)?.closest?.(".cb-tape-track");
    if (!track) return;
    e.preventDefault();
    const box = track.getBoundingClientRect();
    const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? box.width : 1;
    const dx = e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX, dy = e.shiftKey ? 0 : e.deltaY;
    if (Math.abs(dx) > Math.abs(dy)) {
      setZoom(z => pan(z, start, now, box.width ? dx * unit * len / box.width : 0));
      return;
    }
    const pointer = view.from + len * clamp(box.width ? (e.clientX - box.left) / box.width : 1, 0, 1);
    setZoom(z => zoomTo(z, start, now, len * Math.exp(dy * unit * wheelZoom), pointer));
  };
  useEffect(() => {
    const el = body.current;
    if (!el) return;
    const take = (e: WheelEvent) => wheel.current(e);
    el.addEventListener("wheel", take, { passive: false });
    return () => el.removeEventListener("wheel", take);
  }, []);

  const timeAt = (box: DOMRect, x: number) => view.from + len * clamp(box.width ? (x - box.left) / box.width : 1, 0, 1);
  // A press or a drag on the axis puts the cursor where it is.
  const scrubAxis = (e: ReactPointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const box = e.currentTarget.getBoundingClientRect();
    moveCursor(timeAt(box, e.clientX));
    follow(e, m => moveCursor(timeAt(box, m.clientX)));
  };
  // A press on a track selects its lane. Showing all of the Tape, it puts the cursor where it is and
  // a drag scrubs; zoomed in, a drag moves the window and a press that hardly moves puts the cursor.
  const press = (lane: Lane, e: ReactPointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const box = e.currentTarget.getBoundingClientRect();
    setPick(lane.ref);
    if (!zoomed) {
      moveCursor(timeAt(box, e.clientX));
      follow(e, m => moveCursor(timeAt(box, m.clientX)));
      return;
    }
    const x0 = e.clientX, z0 = zoomed;
    let panning = false;
    follow(e, m => {
      if (!panning && Math.abs(m.clientX - x0) < slop) return;
      panning = true;
      setZoom(pan(z0, start, now, box.width ? -(m.clientX - x0) * len / box.width : 0));
    }, m => { if (!panning) moveCursor(timeAt(box, m.clientX)); });
  };

  // The axis: major ticks at round times from the Tape's start, minor ones between, the live edge labelled `now`.
  const major = axisStep(len);
  const minor = minorStep(major), per = Math.round(major / minor);
  const ticks: ReactNode[] = [], small: ReactNode[] = [], grid: ReactNode[] = [];
  const edgeShows = view.to === now;
  for (let i = Math.ceil((view.from - start) / minor); start + i * minor < view.to; i++) {
    const t = i * minor, x = where(start + t);
    if (i % per !== 0) { small.push(<i key={t} className="cb-tape-mt" style={{ left: `${x}%` }} />); continue; }
    if (start + t > view.from) grid.push(<i key={t} className="cb-tape-gl" style={{ left: `${x}%` }} />);
    // A label too near the live edge's, or the cursor's while it is off the edge, gives way.
    const crowded = (edgeShows && view.to - (start + t) < major * 0.6) || (!following && Math.abs(start + t - at) < len * 0.06);
    if (!crowded) ticks.push(<span key={t} className={classes("cb-tape-tick", t === 0 && "start")} style={{ left: `${x}%` }}>{clock(t)}</span>);
  }
  const nowShows = edgeShows && (following || now - at >= len * 0.08);

  const target = step && door(step.node.props.target);
  const stepState = step && text(step.node.props.state);
  const tool = step && text(step.node.props.tool);
  return <div {...attrs} className={classes(attrs.className, "cb-tape cb-tape-palette", following && "follow", zoomed && "zoomed", !lanes.length && "empty")}>
    <div className="cb-tape-head">
      <div className="cb-tape-top">
        <h1 className="cb-tape-title"><Icon name={railPanelIcon("layer.tape")} />Work Tape</h1>
        <span className="cb-tape-live"><i className="cb-fg cb-tape-glyph" data-g="running" />LIVE</span>
        <span className="cb-tape-gap" />
        <button type="button" className="cb-button only-ic cb-tape-back" data-variant="quiet" data-size="md"
          aria-label="Close" data-tip="Close" onClick={back}><span className="cb-btn-ic"><Icon name="x" /></span></button>
      </div>
      <div className="cb-tape-sub">
        <span className="cb-tape-n">{lanes.length} {lanes.length === 1 ? "lane" : "lanes"}</span>
        <span className="cb-tape-el">{duration(span)} elapsed</span>
        {failed > 0 && <span className="cb-tape-failed">{failed} failed</span>}
        <span className="cb-tape-gap" />
        <div className="cb-tape-zoom">
          <button type="button" className={classes("cb-tape-zout", !zoomed && "off")} aria-label="Zoom out" disabled={!zoomed} onClick={zoomOut}><span className="t">−</span></button>
          <span className="cb-tape-zv">{zoomed ? duration(len) : "All"}</span>
          <button type="button" className={classes("cb-tape-zin", len <= narrowest && "off")} aria-label="Zoom in" disabled={len <= narrowest} onClick={zoomIn}><span className="t">+</span></button>
        </div>
        {zoomed && <button type="button" className="cb-tape-fit" onClick={() => setZoom(undefined)}><span className="t">Fit</span></button>}
        <button type="button" className="cb-tape-follow" onClick={toLive}><span className="t">Follow live</span></button>
      </div>
    </div>
    <Overview lanes={lanes} start={start} now={now} from={view.from} to={view.to} zoom={zoomed} setZoom={setWindow} />
    <div className="cb-tape-axis">
      <span className="cb-tape-axis-h">Thread / job</span>
      <div className="cb-tape-ticks" onPointerDown={scrubAxis}>
        <div className="cb-tape-strip">
          {ticks}
          {nowShows && <span className="cb-tape-tick now" style={{ left: "100%" }}>{clock(span)} now</span>}
          {small}
          {!following && inView(at) && <span className="cb-tape-ph" style={{ "--tape-pos": `${where(at)}%` } as CSSProperties}>{clock(at - start)}</span>}
        </div>
      </div>
    </div>
    <div className="cb-tape-body" ref={body}>
      <div className="cb-tape-grid">
        <div className="cb-tape-curbox">
          <div className="cb-tape-strip">
            {grid}
            {edgeShows && <i className="cb-tape-edge" style={{ left: "100%" }} />}
            {inView(at) && <i className="cb-tape-cur" style={{ left: `${where(at)}%` }} />}
          </div>
        </div>
        {lanes.map(lane => <div key={lane.node.id} className="cb-tape-lane" data-lane={lane.ref} data-status={lane.status}
          aria-selected={lane === selected}>
          <div className="cb-tape-label" onClick={() => setPick(lane.ref)} onDoubleClick={() => thread(lane.ref)}>
            <div className="cb-tape-name"><i className="cb-fg cb-tape-glyph" data-g={lane.status} /><span className="cb-tape-nm">{lane.name}</span></div>
            <div className="cb-tape-meta">{lane.meta ?? (lane.spans.length ? duration(Math.max(...lane.spans.map(s => s.to)) - Math.min(...lane.spans.map(s => s.from))) : "")}</div>
          </div>
          <div className="cb-tape-track" onPointerDown={e => press(lane, e)}>
            <div className="cb-tape-strip">
              {lane.spans.map(s => {
                // A span outside the window is not drawn; one partly in it is cut at the track's edge.
                if (s.to < view.from || s.from > view.to) return null;
                const left = where(s.from), width = where(s.to) - left;
                const ticks = s.cmds;
                return <div key={s.node.id} className={classes("cb-tape-span", s.open && "open", lane === selected && s === step && "at")}
                  data-state={text(s.node.props.state)} data-cat={s.cat} data-tip={text(s.node.props.label)} style={{ left: `${left}%`, width: `${width}%` }}>
                  <i className="cb-fg cb-tape-glyph" data-g={glyphOf(s.node.props.state)} />
                  <span className="cb-tape-sl">{text(s.node.props.label)}</span>
                  {ticks.length >= 2 && ticks.map((cmd, i) => <i key={cmd.node.id} className={classes("cb-tape-cmdtick", i % 2 === 1 && "alt")}
                    data-state={text(cmd.node.props.state)} style={{
                      left: `${width ? 100 * (where(cmd.from) - left) / width : 0}%`, width: `${width ? 100 * (where(cmd.to) - where(cmd.from)) / width : 0}%`,
                    }} />)}
                </div>;
              })}
            </div>
          </div>
        </div>)}
      </div>
      {!lanes.length && <div className="cb-tape-none">Nothing ran yet</div>}
    </div>
    <div className="cb-tape-lower">
      {selected && <Steps lane={selected} at={step} cmdAt={cmdAt} start={start} acts={stepActs} />}
      <aside className="cb-tape-insp" aria-label="Moment inspector">
        <div className="cb-tape-insp-body">
          <span className="cb-tape-eyebrow">Moment</span>
          {step ? <div className="cb-tape-moment">
            <div className="cb-tape-chips">
              <span className="cb-tape-badge" data-status={glyphOf(stepState)}><i className="cb-fg" data-g={glyphOf(stepState)} />{glyphOf(stepState)}</span>
              <span className="cb-tape-cat" data-cat={step.cat}><i className="cb-tape-sw" />{categoryName[step.cat]}{tool ? ` · ${tool}` : ""}</span>
            </div>
            <h2 className="cb-tape-insp-title">{text(step.node.props.label)}</h2>
            <div className="cb-tape-insp-meta">{selected!.name} · {clock(step.from - start)} → {step.open ? "now" : clock(step.to - start)} · {duration(step.to - step.from)}</div>
          </div> : selected && <span className="cb-tape-insp-meta">No step at this time</span>}
          {target && <Door target={target} thread={thread} />}
        </div>
        {selected && <div className="cb-tape-acts">
          {selected.status === "failed" && <button type="button" className="cb-tape-retry" onClick={() => act("tray.retry", selected.ref)}>
            <span className="t">Retry {selected.name}</span></button>}
          <button type="button" className="cb-tape-open" onClick={() => thread(selected.ref)}>
            <span className="t">{selected.kind === "job" ? "Open job output" : "Open agent thread"}</span><span className="kbd">↵</span></button>
        </div>}
      </aside>
    </div>
    <div className="cb-tape-foot">
      <strong className="cb-tape-time">Time cursor · {clock(at - start)}</strong>
      <span className="cb-tape-mode">{following ? "Following live edge" : "Scrubbed into history"}</span>
      <span className="cb-tape-gap" />
      <span className="cb-tape-keys">
        <span className="cb-tape-key"><span className="kbd">←</span><span className="kbd">→</span><span>scrub</span></span>
        <span className="cb-tape-key"><span className="kbd">↑</span><span className="kbd">↓</span><span>lane</span></span>
        <span className="cb-tape-key"><span className="kbd">,</span><span className="kbd">.</span><span>step to step</span></span>
        <span className="cb-tape-key"><span className="kbd">W</span><span className="kbd">S</span><span>zoom</span></span>
        <span className="cb-tape-key"><span className="kbd">A</span><span className="kbd">D</span><span>pan</span></span>
        <span className="cb-tape-key"><span className="kbd">F</span><span>focus</span></span>
        <span className="cb-tape-key"><span className="kbd">O</span><span>fit</span></span>
        <span className="cb-tape-key"><span className="kbd">↵</span><span>open</span></span>
        <span className="cb-tape-key"><span className="kbd">Esc</span><span>close</span></span>
      </span>
    </div>
  </div>;
}

// The legend and the overview: a row per category over all of `start → now`, where any of its
// spans ran, failed spans underlined. Zoomed in, a frame shows the window. A press outside the
// frame brings the window there and a drag there draws a new one; a drag in the frame moves it.
const Overview = memo(function Overview({ lanes, start, now, from, to, zoom, setZoom }: {
  lanes: Lane[]; start: number; now: number; from: number; to: number; zoom: Zoom; setZoom(z: Zoom): void;
}) {
  const view = zoom && { from, to };
  const span = now - start;
  const at = (t: number) => span ? 100 * (t - start) / span : 0;
  const rows = useMemo(() => {
    const by = new Map<Category, Timed[]>();
    const errs: Timed[] = [];
    for (const lane of lanes) for (const s of lane.spans) {
      const list = by.get(s.cat);
      if (list) list.push(s); else by.set(s.cat, [s]);
      if (s.node.props.state === "err") errs.push(s);
    }
    return { cats: categories.map(cat => ({ cat, runs: merged(by.get(cat) ?? []) })), errs: merged(errs) };
  }, [lanes]);
  const bar = (r: { from: number; to: number }, i: number) => <i key={i} style={{ left: `${at(r.from)}%`, width: `${at(r.to) - at(r.from)}%` }} />;
  const press = (e: ReactPointerEvent<HTMLElement>) => {
    if (e.button !== 0 || !zoom || !view) return;
    const box = e.currentTarget.getBoundingClientRect();
    const timeAt = (x: number) => start + span * clamp(box.width ? (x - box.left) / box.width : 0, 0, 1);
    const t0 = timeAt(e.clientX), x0 = e.clientX;
    if (t0 >= view.from && t0 <= view.to) {
      follow(e, m => setZoom(pan(zoom, start, now, box.width ? (m.clientX - x0) * span / box.width : 0)));
      return;
    }
    let drawn = false;
    follow(e, m => {
      if (!drawn && Math.abs(m.clientX - x0) < slop) return;
      drawn = true;
      const t = timeAt(m.clientX);
      setZoom(place(Math.min(t0, t), Math.abs(t - t0), start, now));
    }, () => { if (!drawn) setZoom(center(zoom, start, now, t0)); });
  };
  return <div className="cb-tape-orow">
    <div className="cb-tape-legend">
      {categories.map(cat => <span key={cat} className="cb-tape-lg" data-cat={cat}><i className="cb-tape-sw" />{categoryName[cat]}</span>)}
    </div>
    <div className="cb-tape-over" onPointerDown={press}>
      {rows.cats.map(({ cat, runs }) => <div key={cat} className="cb-tape-ov-row" data-cat={cat}>{runs.map(bar)}</div>)}
      <div className="cb-tape-ov-err">{rows.errs.map(bar)}</div>
      {view && <>
        <i className="cb-tape-dim" style={{ left: 0, width: `${at(view.from)}%` }} />
        <i className="cb-tape-dim" style={{ left: `${at(view.to)}%`, right: 0 }} />
        <i className="cb-tape-win" style={{ left: `${at(view.from)}%`, width: `${at(view.to) - at(view.from)}%` }} />
      </>}
    </div>
  </div>;
});

// The selected lane's steps: when each began, its category, what it was, how it ended and how long
// it ran; a step's commands under it from two on, each placed along the step. A press puts the
// cursor at a step's or command's start; a double click focuses the step, as F does.
const Steps = memo(function Steps({ lane, at, cmdAt, start, acts }: {
  lane: Lane; at?: Step; cmdAt?: Timed; start: number; acts: { cursor(t: number): void; focus(s: Timed): void };
}) {
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => { list.current?.querySelector(".cb-tape-call.at")?.scrollIntoView?.({ block: "nearest" }); }, [at]);
  const n = lane.spans.length;
  return <div className="cb-tape-log">
    <div className="cb-tape-log-head">
      <span className="cb-tape-eyebrow">Steps · {lane.name}</span>
      <span className="cb-tape-log-n">{n} {n === 1 ? "step" : "steps"}</span>
    </div>
    <div className="cb-tape-calls" ref={list}>
      {lane.spans.map(s => <Fragment key={s.node.id}>
        <div className={classes("cb-tape-call", s === at && "at")} data-cat={s.cat}
          onClick={() => acts.cursor(s.from)} onDoubleClick={() => { acts.cursor(s.from); acts.focus(s); }}>
          <span className="cb-tape-call-t">{clock(s.from - start)}</span>
          <i className="cb-tape-sw" />
          <span className="cb-tape-call-l">{text(s.node.props.label)}</span>
          <i className="cb-fg" data-g={glyphOf(s.node.props.state)} data-state={text(s.node.props.state)} />
          <span className="cb-tape-call-d">{s.open ? "running" : duration(s.to - s.from)}</span>
        </div>
        {s.cmds.length >= 2 && <div className="cb-tape-cmds">
          {s.cmds.map(cmd => {
            const whole = s.to - s.from, runs = number(cmd.node.props.runs);
            return <div key={cmd.node.id} className={classes("cb-tape-cmd", cmd === cmdAt && "at")} onClick={() => acts.cursor(cmd.from)}>
              <i className="cb-fg" data-g={glyphOf(cmd.node.props.state)} data-state={text(cmd.node.props.state)} />
              <span className="cb-tape-cmd-l">{text(cmd.node.props.label)}</span>
              {runs !== undefined && runs > 1 && <span className="cb-tape-cmd-r">×{runs}</span>}
              <span className="cb-tape-cmd-w"><i className="cb-tape-cmd-b" data-state={text(cmd.node.props.state)}
                style={{ left: `${whole ? 100 * (cmd.from - s.from) / whole : 0}%`, width: `${whole ? 100 * (cmd.to - cmd.from) / whole : 100}%` }} /></span>
              <span className="cb-tape-cmd-d">{cmd.open ? "running" : duration(cmd.to - cmd.from)}</span>
            </div>;
          })}
        </div>}
      </Fragment>)}
    </div>
  </div>;
});

// The inspector's door: an agent's or job's thread goes to the program; a link opens in the
// browser; a file stays where it is, as the browser cannot open the pane's files.
function Door({ target, thread }: { target: Door; thread(ref: string): void }) {
  const body = <>
    <span className="cb-tape-door-ic"><Icon name={doorIcon[target.kind]} /></span>
    <span className="cb-tape-door-w"><span className={classes("cb-tape-door-v", target.kind === "file" && "path")}>{target.value}</span>
      <span className="cb-tape-door-s">{doorSub[target.kind]}</span></span>
    <span className="cb-tape-door-go"><Icon name="open" /></span>
  </>;
  if (target.kind === "url") return linkKind(target.value) === "web"
    ? <a className="cb-tape-door" href={target.value} target="_blank" rel="noopener noreferrer">{body}</a>
    : <div className="cb-tape-door">{body}</div>;
  if (target.kind === "file") return <div className="cb-tape-door" title={target.line ? `${target.value}#L${target.line}` : target.value}>{body}</div>;
  return <button type="button" className="cb-tape-door" onClick={() => thread(target.value)}>{body}</button>;
}

/** Tape's roles and the props each takes on top of its kind's; Tape reads its lanes, spans and commands as data. */
function TaskTimeline(source: NodeView) {
  const nodes = useTree(useStore(), source.node.id);
  return <TaskTape source={source} nodes={nodes} />;
}

// Older Tern captures still have lane and span nodes. Live Web uses task history.
function TapeScreen(source: NodeView) {
  return source.node.props.detail === "task-timeline" ? <TaskTimeline {...source} /> : <Tape {...source} />;
}

export const tapeRoles = {
  "collab.view.tape": { View: TapeScreen, props: ["start", "now", "follow"] },
  "collab.view.tape.lane": { props: ["ref", "name", "kind", "status", "meta"] },
  "collab.view.tape.span": { props: ["t0", "t1", "state", "label", "target", "tool"] },
  "collab.view.tape.cmd": { props: ["t0", "t1", "state", "label", "runs"] },
} satisfies Roles;
