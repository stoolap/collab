import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
import type { Node } from "../../engine";
import { classes, number, text, type NodeView, type Renderers } from "../common";
import { linkKind } from "../content/markdown-tokens";
import type { ViewStore } from "../store";
import { Icon } from "./symbols";
import { useStore } from "../view";

// The Work Tape as Tern draws `omp.tape` (protocol/surfaces, Tape): a lane per tray item, its
// spans along a time axis, a time cursor, and a moment inspector for the selected lane's span at
// the cursor. Its children are data, none is mounted. While it shows it takes every key, as Tern
// does. What the user does arrives on the `omp.tape` node, field by field as Tern sends it.

/** The props each Tape role takes, on top of its kind's. */
export const tapeRoleProps = {
  "omp.tape": ["start", "now", "follow"],
  "omp.tape.lane": ["ref", "name", "kind", "status", "meta"],
  "omp.tape.span": ["t0", "t1", "state", "label", "target", "tool"],
  "omp.tape.cmd": ["t0", "t1", "state", "label", "runs"],
} as const;

/** ←/→ move the cursor this far. */
export const scrubMs = 30_000;
const second = 1000, minute = 60 * second, hour = 60 * minute, day = 24 * hour;
const steps = [1, 2, 5, 10, 15, 30].map(s => s * second).concat([1, 2, 5, 10, 15, 30].map(m => m * minute), [1, 2, 3, 6, 12].map(h => h * hour));

/** The axis's major step: the smallest that leaves at most five of them; past a day, 1, 2 or 5 times a power of ten days. */
export function axisStep(span: number) {
  const fixed = steps.find(s => span / s <= 5);
  if (fixed) return fixed;
  for (let s = day; ; s *= 10) for (const m of [1, 2, 5]) if (span / (s * m) <= 5) return s * m;
}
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
type Lane = { node: Node; ref: string; name: string; kind: string; status: string; meta?: string; spans: Timed[] };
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
export function stepAt(spans: readonly Timed[], at: number) {
  let step: Timed | undefined;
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
  const now = useSyncExternalStore(subscribe, read).map(node => node.id).join(" ");
  if (now !== ids) setIds(now);
}

function Tape({ node, attrs, emit }: NodeView) {
  const store = useStore();
  useTree(store, node.id);
  const p = node.props;
  const lookup = (id: string) => store.node(id);
  const start = number(p.start) ?? 0;
  const now = Math.max(start, number(p.now) ?? start);
  const span = now - start;
  const lanes: Lane[] = children(node, "omp.tape.lane", lookup).map(lane => ({
    node: lane, ref: text(lane.props.ref) ?? lane.id, name: text(lane.props.name) ?? text(lane.props.ref) ?? lane.id,
    kind: text(lane.props.kind) ?? "agent", status: text(lane.props.status) ?? "stopped", meta: text(lane.props.meta) || undefined,
    spans: timed(lane, "omp.tape.span", now, lookup),
  }));
  // The cursor rides the live edge (`undefined`) until the user moves it.
  const [cursor, setCursor] = useState<number | undefined>(p.follow === false ? now : undefined);
  const [pick, setPick] = useState<string>();
  const selected = lanes.find(lane => lane.ref === pick) ?? lanes[0];
  const follow = cursor === undefined;
  const at = follow ? now : Math.min(now, Math.max(start, cursor));
  const step = selected && stepAt(selected.spans, at);
  const where = (t: number) => span ? 100 * Math.min(1, Math.max(0, (t - start) / span)) : 100;
  const failed = lanes.filter(lane => lane.status === "failed").length;

  const act = (name: string, value: string) => emit({ ev: "action", act: name, value });
  const thread = (ref: string) => { act("tray.thread", ref); act("fleet.tape", "off"); };
  const back = () => act("fleet.tape", "off");
  const lane = (by: number) => {
    const i = selected ? lanes.indexOf(selected) : 0;
    const next = lanes[Math.min(lanes.length - 1, Math.max(0, i + by))];
    if (next) setPick(next.ref);
  };

  // Every key is the Tape's while it shows: its own move the cursor and the lanes, the rest do nothing.
  const keys = useRef<(e: KeyboardEvent) => boolean>(() => false);
  keys.current = e => {
    if (e.metaKey || e.ctrlKey || e.altKey) return true;
    // The key comes from the surface's own listener, not React's: draw its move before the next key.
    flushSync(() => {
      switch (e.key) {
        case "ArrowLeft": case "ArrowRight": setCursor(Math.min(now, Math.max(start, at + (e.key === "ArrowLeft" ? -scrubMs : scrubMs)))); break;
        case "Home": setCursor(start); break;
        case "End": setCursor(undefined); break;
        case "ArrowUp": lane(-1); break;
        case "ArrowDown": lane(1); break;
        case "Enter": if (selected) thread(selected.ref); break;
        case "Escape": back(); break;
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

  // A press or a drag on a track selects its lane and puts the cursor where it is.
  const scrub = (lane: Lane, e: ReactPointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const box = e.currentTarget.getBoundingClientRect();
    const place = (x: number) => setCursor(start + span * Math.min(1, Math.max(0, box.width ? (x - box.left) / box.width : 1)));
    setPick(lane.ref);
    place(e.clientX);
    const el = e.currentTarget;
    el.setPointerCapture?.(e.pointerId);
    const move = (m: PointerEvent) => place(m.clientX);
    const up = () => { el.removeEventListener("pointermove", move); el.removeEventListener("pointerup", up); el.removeEventListener("pointercancel", up); };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
  };

  // The axis: major ticks at a round step, minor ones at a fifth of it, the live edge labelled `now`.
  const major = axisStep(span);
  const ticks: ReactNode[] = [], minors: ReactNode[] = [], grid: ReactNode[] = [];
  for (let t = 0; t < span; t += major / 5) {
    const x = where(start + t), isMajor = t % major === 0;
    if (!isMajor) { minors.push(<i key={t} className="sf-tape-mt" style={{ left: `${x}%` }} />); continue; }
    if (t > 0) grid.push(<i key={t} className="sf-tape-gl" style={{ left: `${x}%` }} />);
    // A label too near the live edge's, or the cursor's while it is off the edge, gives way.
    const crowded = span - t < major * 0.6 || (!follow && Math.abs(start + t - at) < span * 0.06);
    if (!crowded) ticks.push(<span key={t} className={classes("sf-tape-tick", t === 0 && "start")} style={{ left: `${x}%` }}>{clock(t)}</span>);
  }
  const nowHidden = !follow && now - at < span * 0.08;

  const target = step && door(step.node.props.target);
  const stepState = step && text(step.node.props.state);
  return <div {...attrs} className={classes(attrs.className, "sf-tape", follow && "follow", !lanes.length && "empty")}>
    <div className="sf-tape-head">
      <div className="sf-tape-top">
        <h1 className="sf-tape-title">Work Tape</h1>
        <span className="sf-tape-live"><i className="sf-fg sf-tape-glyph" data-g="running" />LIVE</span>
        <span className="sf-tape-gap" />
        <button type="button" className="sf-tape-back" onClick={back}><span className="t">Back to Glance</span><span className="kbd">Esc</span></button>
      </div>
      <div className="sf-tape-sub">
        <span className="sf-tape-n">{lanes.length} {lanes.length === 1 ? "lane" : "lanes"}</span>
        <span className="sf-tape-el">{duration(span)} elapsed</span>
        {failed > 0 && <span className="sf-tape-failed">{failed} failed</span>}
        <span className="sf-tape-gap" />
        <button type="button" className="sf-tape-follow" onClick={() => setCursor(undefined)}><span className="t">Follow live</span></button>
      </div>
    </div>
    <div className="sf-tape-axis">
      <span className="sf-tape-axis-h">Thread / job</span>
      <div className="sf-tape-ticks">
        <div className="sf-tape-strip">
          {ticks}
          {!nowHidden && <span className="sf-tape-tick now" style={{ left: "100%" }}>{clock(span)} now</span>}
          {minors}
          {!follow && <span className="sf-tape-ph" style={{ left: `${where(at)}%` }}>{clock(at - start)}</span>}
        </div>
      </div>
    </div>
    <div className="sf-tape-body">
      <div className="sf-tape-grid">
        <div className="sf-tape-curbox">
          <div className="sf-tape-strip">
            {grid}
            <i className="sf-tape-edge" style={{ left: "100%" }} />
            <i className="sf-tape-cur" style={{ left: `${where(at)}%` }} />
          </div>
        </div>
        {lanes.map(lane => <div key={lane.node.id} className="sf-tape-lane" data-lane={lane.ref} data-status={lane.status}
          aria-selected={lane === selected}>
          <div className="sf-tape-label" onClick={() => setPick(lane.ref)} onDoubleClick={() => thread(lane.ref)}>
            <div className="sf-tape-name"><i className="sf-fg sf-tape-glyph" data-g={lane.status} /><span className="sf-tape-nm">{lane.name}</span></div>
            <div className="sf-tape-meta">{lane.meta ?? (lane.spans.length ? duration(Math.max(...lane.spans.map(s => s.to)) - Math.min(...lane.spans.map(s => s.from))) : "")}</div>
          </div>
          <div className="sf-tape-track" onPointerDown={e => scrub(lane, e)}>
            <div className="sf-tape-strip">
              {lane.spans.map(s => {
                const left = where(s.from), width = where(s.to) - left;
                const ticks = timed(s.node, "omp.tape.cmd", now, lookup);
                return <div key={s.node.id} className={classes("sf-tape-span", s.open && "open", lane === selected && s === step && "at")}
                  data-state={text(s.node.props.state)} title={text(s.node.props.label)} style={{ left: `${left}%`, width: `${width}%` }}>
                  <i className="sf-fg sf-tape-glyph" data-g={glyphOf(s.node.props.state)} />
                  <span className="sf-tape-sl">{text(s.node.props.label)}</span>
                  {ticks.length >= 2 && ticks.map((cmd, i) => <i key={cmd.node.id} className={classes("sf-tape-cmdtick", i % 2 === 1 && "alt")}
                    data-state={text(cmd.node.props.state)} style={{
                      left: `${width ? 100 * (where(cmd.from) - left) / width : 0}%`, width: `${width ? 100 * (where(cmd.to) - where(cmd.from)) / width : 0}%`,
                    }} />)}
                </div>;
              })}
            </div>
          </div>
        </div>)}
      </div>
      {!lanes.length && <div className="sf-tape-none">Nothing ran yet</div>}
    </div>
    <div className="sf-tape-lower">
      <aside className="sf-tape-insp" aria-label="Moment inspector">
        <div className="sf-tape-insp-body">
          <span className="sf-tape-eyebrow">Moment</span>
          {step ? <div className="sf-tape-moment">
            <div className="sf-tape-chips">
              <span className="sf-tape-badge" data-status={glyphOf(stepState)}><i className="sf-fg" data-g={glyphOf(stepState)} />{glyphOf(stepState)}</span>
            </div>
            <h2 className="sf-tape-insp-title">{text(step.node.props.label)}</h2>
            <div className="sf-tape-insp-meta">{selected!.name} · {clock(step.from - start)} → {step.open ? "now" : clock(step.to - start)} · {duration(step.to - step.from)}</div>
          </div> : selected && <span className="sf-tape-insp-meta">No step at this time</span>}
          {target && <Door target={target} thread={thread} />}
        </div>
        {selected && <div className="sf-tape-acts">
          {selected.status === "failed" && <button type="button" className="sf-tape-retry" onClick={() => act("tray.retry", selected.ref)}>
            <span className="t">Retry {selected.name}</span></button>}
          <button type="button" className="sf-tape-open" onClick={() => thread(selected.ref)}>
            <span className="t">{selected.kind === "job" ? "Open job output" : "Open agent thread"}</span><span className="kbd">↵</span></button>
        </div>}
      </aside>
    </div>
    <div className="sf-tape-foot">
      <strong className="sf-tape-time">Time cursor · {clock(at - start)}</strong>
      <span className="sf-tape-mode">{follow ? "Following live edge" : "Scrubbed into history"}</span>
      <span className="sf-tape-gap" />
      <span className="sf-tape-keys">
        <span className="sf-tape-key"><span className="kbd">←</span><span className="kbd">→</span><span>scrub</span></span>
        <span className="sf-tape-key"><span className="kbd">↑</span><span className="kbd">↓</span><span>lane</span></span>
        <span className="sf-tape-key"><span className="kbd">↵</span><span>open</span></span>
        <span className="sf-tape-key"><span className="kbd">Esc</span><span>glance</span></span>
      </span>
    </div>
  </div>;
}

// The inspector's door: an agent's or job's thread goes to the program; a link opens in the
// browser; a file stays where it is, as the browser cannot open the pane's files.
function Door({ target, thread }: { target: Door; thread(ref: string): void }) {
  const body = <>
    <span className="sf-tape-door-ic"><Icon name={doorIcon[target.kind]} /></span>
    <span className="sf-tape-door-w"><span className={classes("sf-tape-door-v", target.kind === "file" && "path")}>{target.value}</span>
      <span className="sf-tape-door-s">{doorSub[target.kind]}</span></span>
    <span className="sf-tape-door-go"><Icon name="open" /></span>
  </>;
  if (target.kind === "url") return linkKind(target.value) === "web"
    ? <a className="sf-tape-door" href={target.value} target="_blank" rel="noopener noreferrer">{body}</a>
    : <div className="sf-tape-door">{body}</div>;
  if (target.kind === "file") return <div className="sf-tape-door" title={target.line ? `${target.value}#L${target.line}` : target.value}>{body}</div>;
  return <button type="button" className="sf-tape-door" onClick={() => thread(target.value)}>{body}</button>;
}

export const tapeRoles = {
  "omp.tape": { View: Tape, props: [] },
} satisfies Renderers;
