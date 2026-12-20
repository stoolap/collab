import { useEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent } from "react";
import { object, type Node } from "../../engine";
import { classes, number, text, type NodeView } from "../common";
import { useStore } from "../view";
import { railPanelIcon } from "./rail";
import { Icon } from "./symbols";

const hour = 3_600_000;
const ranges = ["1 h", "4 h", "Today"] as const;
type Range = typeof ranges[number];
type Tick = [number, string, string];
type Task = { id: number; title: string; owner: string; from: number; to?: number; parent: boolean; ticks: Tick[] };
type Lane = { owner: string; blocks: { task: Task; row: number }[]; parents: Task[]; reviews: Tick[]; rows: number };
const displayTime = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
const stamp = (at: number) => displayTime.format(at);

const midnight = (now: number) => new Date(now).setHours(0, 0, 0, 0);

export function tapeRange(range: Range, day: number, now: number, right?: number) {
  const length = Math.min(now - day, range === "Today" ? now - day : (range === "1 h" ? 1 : 4) * hour);
  const to = Math.min(now, Math.max(day + length, right ?? now));
  return { from: to - length, to };
}

function readTask(detail: unknown): Task | undefined {
  if (!object(detail)) return;
  const id = number(detail.task), from = number(detail.from), owner = text(detail.owner);
  if (id === undefined || from === undefined || !owner) return;
  const ticks = Array.isArray(detail.ticks) ? detail.ticks.flatMap((tick): Tick[] =>
    Array.isArray(tick) && typeof tick[0] === "number" && typeof tick[1] === "string" && typeof tick[2] === "string"
      ? [[tick[0], tick[1], tick[2]]] : []) : [];
  return { id, owner, from, to: number(detail.to), title: text(detail.title) ?? "", parent: detail.hasParts === true, ticks };
}

export function taskLanes(tasks: readonly Task[], from: number, to: number) {
  const lanes = new Map<string, Lane>();
  const lane = (owner: string) => {
    let value = lanes.get(owner);
    if (!value) lanes.set(owner, value = { owner, blocks: [], parents: [], reviews: [], rows: 1 });
    return value;
  };
  const visible: Task[] = [];
  const ends = new Map<string, number[]>();
  for (const task of tasks) {
    for (const tick of task.ticks) {
      const [at, kind, actor] = tick;
      if (at >= from && at <= to && actor && (kind === "review-back" || kind === "approved")) lane(actor).reviews.push(tick);
    }
    if (task.from > to || (task.to ?? Infinity) < from) continue;
    visible.push(task);
    const track = lane(task.owner);
    if (task.parent) { track.parents.push(task); continue; }
    const used = ends.get(task.owner) ?? [];
    let row = used.findIndex(end => end <= task.from);
    if (row < 0) row = used.length;
    used[row] = task.to ?? Infinity;
    ends.set(task.owner, used);
    track.rows = used.length;
    track.blocks.push({ task, row });
  }
  return { lanes: [...lanes.values()].sort((a, b) => a.owner.localeCompare(b.owner)), visible };
}

function span(ms: number) {
  const min = Math.floor(ms / 60_000);
  return min >= 60 ? `${Math.floor(min / 60)}h ${min % 60}m` : min ? `${min}m` : `${Math.floor(ms / 1000)}s`;
}

function model(node: Node, nodes: readonly Node[]) {
  const lookup = new Map(nodes.map(n => [n.id, n]));
  const history = lookup.get(`${node.id}.history`);
  const members = lookup.get(`${node.id}.members`);
  const avatars = new Map(members?.children.map(id => [text(lookup.get(id)?.props.seed), id]));
  const tasks = history?.children.flatMap(id => {
    const task = readTask(lookup.get(id)?.props.detail);
    return task ? [task] : [];
  }).sort((a, b) => a.from - b.from || a.id - b.id) ?? [];
  return { day: number(history?.props.start), avatars, tasks };
}

export function TaskTape({ source, nodes }: { source: NodeView; nodes: readonly Node[] }) {
  const { node, attrs, child, emit } = source;
  const store = useStore();
  const { day: receivedDay, avatars, tasks } = useMemo(() => model(node, nodes), [node, nodes]);
  const [now, setNow] = useState(Date.now);
  const [range, setRange] = useState<Range>("4 h");
  const [right, setRight] = useState<number>();
  const [selected, setSelected] = useState<number>();
  const [hint, setHint] = useState<number>();
  const [narrow, setNarrow] = useState(() => !!window.matchMedia?.("(max-width: 600px)").matches);
  const frame = useRef<HTMLDivElement>(null);
  const chosen = useRef<number | undefined>(undefined);
  const drag = useRef<{ point: number; right: number; width: number; moved: boolean } | undefined>(undefined);
  const action = (act: string, value: number | string) => emit({ ev: "action", act, value });
  const send = useRef(action);
  send.current = action;
  const localDay = midnight(now);
  useEffect(() => { send.current("range", localDay); setRight(undefined); }, [localDay]);
  useEffect(() => {
    const media = window.matchMedia?.("(max-width: 600px)");
    const resize = () => setNarrow(!!media?.matches);
    const clock = setInterval(() => setNow(Date.now()), 1000);
    media?.addEventListener("change", resize);
    return () => { clearInterval(clock); media?.removeEventListener("change", resize); };
  }, []);
  const day = Math.min(now, Math.max(localDay, receivedDay ?? localDay));
  const { from, to } = tapeRange(range, day, now, right);
  const { lanes, visible } = useMemo(() => taskLanes(tasks, from, to), [tasks, from, to]);
  const recent = useMemo(() => [...visible].reverse(), [visible]);
  const story = tasks.find(task => task.id === selected);
  const length = Math.max(1, to - from);
  const where = (at: number) => 100 * (at - from) / length;
  const open = (id: number) => { chosen.current = id; setSelected(id); action("story", id); };
  const closeStory = () => { setSelected(undefined); action("story", 0); };
  const closeTape = () => action("fleet.tape", "off");
  const setEdge = (edge: number) => setRight(edge >= now ? undefined : Math.max(day + length, edge));

  const keys = useRef<(e: KeyboardEvent) => boolean>(() => false);
  keys.current = e => {
    if (e.metaKey || e.ctrlKey || e.altKey) return false;
    if (e.key === "Escape") { if (story) closeStory(); else closeTape(); return true; }
    const target = e.target as HTMLElement;
    if (e.key === "Tab") {
      const buttons = frame.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)");
      if (buttons?.length) {
        const at = Array.from(buttons).findIndex(button => button === target);
        const next = at < 0 ? (e.shiftKey ? buttons.length - 1 : 0) : (at + (e.shiftKey ? -1 : 1) + buttons.length) % buttons.length;
        buttons[next].focus();
      }
      return true;
    }
    if ((e.key === "Enter" || e.key === " ") && target.matches(".cb-task-tape button")) {
      target.click();
      return true;
    }
    const groups = narrow ? [recent] : lanes.map(lane => [...lane.parents, ...lane.blocks.map(block => block.task)].sort((a, b) => a.from - b.from)).filter(group => group.length);
    let y = groups.findIndex(group => group.some(task => task.id === chosen.current));
    const group = groups[Math.max(0, y)];
    if (!group?.length) return true;
    let x = group.findIndex(task => task.id === chosen.current);
    switch (e.key) {
      case "ArrowLeft": case "ArrowRight": x += e.key === "ArrowLeft" ? -1 : 1; break;
      case "ArrowUp": case "ArrowDown":
        if (narrow) x += e.key === "ArrowUp" ? -1 : 1;
        else y += e.key === "ArrowUp" ? -1 : 1;
        break;
      case "Enter": open(group[Math.max(0, x)].id); return true;
      default: return true;
    }
    const row = groups[Math.min(groups.length - 1, Math.max(0, y))];
    const next = row[Math.min(row.length - 1, Math.max(0, x))];
    frame.current?.querySelector<HTMLElement>(`[data-task="${next.id}"]`)?.focus();
    return true;
  };
  useEffect(() => {
    const handler = (e: KeyboardEvent) => keys.current(e);
    store.tape = handler;
    store.keys?.();
    return () => { if (store.tape === handler) store.tape = undefined; };
  }, [store]);

  const pan = (event: PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || range === "Today" || (event.target as HTMLElement).closest("button")) return;
    drag.current = { point: event.clientX, right: to, width: event.currentTarget.clientWidth, moved: false };
    event.currentTarget.setPointerCapture?.(event.pointerId);
  };
  const shift = (event: PointerEvent<HTMLDivElement>) => {
    const grip = drag.current;
    if (!grip || !grip.width) return;
    const distance = event.clientX - grip.point;
    if (!grip.moved && Math.abs(distance) < 4) return;
    grip.moved = true;
    setEdge(grip.right - distance * length / grip.width);
  };
  const wheel = useRef<(e: WheelEvent) => void>(() => {});
  wheel.current = e => {
    if (range === "Today" || (Math.abs(e.deltaX) <= Math.abs(e.deltaY) && !e.shiftKey)) return;
    e.preventDefault();
    const delta = e.deltaX || e.deltaY;
    setEdge(to + delta * length / Math.max(300, (e.currentTarget as HTMLElement).clientWidth));
  };
  useEffect(() => {
    const grid = frame.current?.querySelector(".cb-task-tape-grid");
    const listen = (event: Event) => wheel.current(event as WheelEvent);
    grid?.addEventListener("wheel", listen, { passive: false });
    return () => grid?.removeEventListener("wheel", listen);
  }, [narrow]);

  const duration = (task: Task) => span(Math.max(0, (task.to ?? now) - task.from));
  const label = (task: Task) => task.to === undefined ? "working now" : "worked";
  const summary = (task: Task) => `#${task.id} ${task.title} · ${task.owner} · ${label(task)} · ${duration(task)}`;
  const focusTask = (id: number) => { chosen.current = id; setHint(id); };
  const block = (task: Task, row: number) => {
    const left = Math.max(0, where(task.from)), end = Math.min(100, where(task.to ?? now));
    return <button key={task.id} type="button" className="cb-task-tape-block" data-task={task.id} data-parent={task.parent || undefined}
      data-running={task.to === undefined || undefined} data-side={left > 72 ? "right" : undefined} aria-label={summary(task)} aria-pressed={task.id === selected}
      style={{ left: `${left}%`, width: `${Math.max(0, end - left)}%`, "--tape-row": row } as CSSProperties}
      onMouseEnter={() => setHint(task.id)} onMouseLeave={() => setHint(undefined)} onFocus={() => focusTask(task.id)} onBlur={() => setHint(undefined)} onClick={() => open(task.id)}>
      <span className="cb-task-tape-no" aria-hidden="true">#{task.id}</span>
      {task.ticks.map(([at, kind], i) => at >= from && at <= to && kind !== "approved" && !task.parent
        ? <i key={i} className="cb-task-tape-return" style={{ left: `${100 * (where(at) - left) / Math.max(0.001, end - left)}%` }} /> : null)}
      {hint === task.id && <span className="cb-task-tape-hint" aria-hidden="true">{summary(task)}</span>}
    </button>;
  };
  const unit = range === "1 h" ? hour / 6 : range === "4 h" ? hour / 2 : 2 * hour;
  const offset = new Date(from).getTimezoneOffset() * 60_000;
  const times = Array.from({ length: Math.floor(length / unit) + 1 }, (_, i) => Math.ceil((from - offset) / unit) * unit + offset + i * unit).filter(at => at < to);
  const avatar = (name: string) => {
    const id = avatars.get(name);
    return id ? child(id) : <span className="cb-task-tape-initial">{name[0]?.toUpperCase()}</span>;
  };
  return <div {...attrs} ref={frame} className={classes(attrs.className, "cb-task-tape")}>
    <header className="cb-task-tape-head">
      <h1><Icon name={railPanelIcon("layer.tape")} />Work Tape</h1>
      <span className="cb-task-tape-count">{lanes.length} members · {visible.length} tasks</span>
      <div className="cb-task-tape-ranges" aria-label="Time range">
        {ranges.map(option => <button key={option} type="button" aria-pressed={range === option} onClick={() => { setRange(option); setRight(undefined); }}>{option}</button>)}
      </div>
      <button type="button" className="cb-task-tape-close" onClick={closeTape} aria-label="Close" title="Close"><Icon name="x" /></button>
    </header>
    {narrow ? (recent.length === 0 ? <p className="cb-task-tape-empty">No task moved in this range</p>
      : <div className="cb-task-tape-list"><h2>Tasks · newest first</h2>{recent.map(task =>
        <button key={task.id} type="button" data-task={task.id} onFocus={() => focusTask(task.id)} onClick={() => open(task.id)} aria-pressed={task.id === selected}>
          {avatar(task.owner)}<span><span><b>#{task.id}</b> {task.title}</span><small>{task.owner} · {label(task)}</small></span><time>{duration(task)}</time>
        </button>)}</div>)
      : <div className="cb-task-tape-grid" onPointerDown={pan} onPointerMove={shift} onPointerUp={() => { drag.current = undefined; }} onPointerCancel={() => { drag.current = undefined; }}>
        <div className="cb-task-tape-axis"><div /> <div>
          {times.map(at => <span key={at} style={{ left: `${where(at)}%` }}>{stamp(at)}</span>)}
          {to >= now && <strong>{stamp(now)}</strong>}
        </div></div>
        {visible.length === 0 && <p className="cb-task-tape-empty">No task moved in this range</p>}
        {lanes.map(lane => <div className="cb-task-tape-lane" key={lane.owner}>
          <div className="cb-task-tape-name">{avatar(lane.owner)}<b>{lane.owner}</b></div>
          <div className="cb-task-tape-track" style={{ "--tape-rows": lane.rows } as CSSProperties}>
            {times.map(at => <i key={at} className="cb-task-tape-gridline" style={{ left: `${where(at)}%` }} />)}
            {to >= now && <i className="cb-task-tape-nowline" />}
            {lane.parents.map(task => block(task, 0))}{lane.blocks.map(({ task, row }) => block(task, row))}
            {lane.reviews.map(([at, kind], i) => <i key={i} className="cb-task-tape-review" data-back={kind === "review-back" || undefined} style={{ left: `${where(at)}%` }} />)}
          </div>
        </div>)}
      </div>}
    {!narrow && lanes.length > 0 && <div className="cb-task-tape-legend"><span>Worked</span><span>Working now</span><span>Review</span><span>Sent back</span></div>}
    {story && <section className="cb-task-tape-story" aria-label="Task story"><b>#{story.id}</b> {story.title}</section>}
  </div>;
}
