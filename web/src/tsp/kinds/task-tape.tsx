import { useEffect, useMemo, useRef, useState, type CSSProperties, type PointerEvent } from "react";
import { object, type Node } from "../../engine";
import { classes, number, text, type NodeView } from "../common";
import { useStore } from "../view";
import { FileLink } from "./file-link";
import { railPanelIcon } from "./rail";
import { useSecondClock } from "./second-clock";
import { Icon } from "./symbols";
import { WindowClose, WindowHead } from "./window-head";

const hour = 3_600_000;
const ranges = ["1 h", "4 h", "Today"] as const;
type Range = typeof ranges[number];
type Tick = [number, string, string];
type Task = { id: number; title: string; owner: string; from: number; to?: number; parent: boolean; ticks: Tick[] };
type Activity = { owner: string; from: number; to?: number };
type Segment = { from: number; to?: number; work: boolean };
type StepGroup = { count: number; rows: { key: string; detail: Record<string, unknown> }[] };
type Lane = { owner: string; blocks: { task: Task; row: number }[]; parents: Task[]; reviews: Tick[]; activity: Activity[]; rows: number };
const displayTime = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
const stamp = (at: number) => displayTime.format(at);
const records = (value: unknown) => Array.isArray(value) ? value.filter(object) : [];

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

export function taskLanes(tasks: readonly Task[], from: number, to: number, activity: readonly Activity[] = []) {
  const lanes = new Map<string, Lane>();
  const lane = (owner: string) => {
    let value = lanes.get(owner);
    if (!value) lanes.set(owner, value = { owner, blocks: [], parents: [], reviews: [], activity: [], rows: 1 });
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
  for (const period of activity) {
    if (period.from <= to && (period.to ?? Infinity) >= from) lane(period.owner).activity.push(period);
  }
  return { lanes: [...lanes.values()].sort((a, b) => a.owner.localeCompare(b.owner)), visible };
}

function span(ms: number) {
  const min = Math.floor(ms / 60_000);
  return min >= 60 ? `${Math.floor(min / 60)}h ${min % 60}m` : min ? `${min}m` : `${Math.floor(ms / 1000)}s`;
}

function stepGroups(parent: Node | undefined, lookup: ReadonlyMap<string, Node>) {
  const groups = new Map<number, StepGroup>();
  parent?.children.forEach(id => {
    const node = lookup.get(id), count = number(node?.props.detail);
    const index = Number(id.slice(id.lastIndexOf(".") + 1));
    if (count !== undefined && node) groups.set(index, { count, rows: node.children.flatMap(key => {
      const detail = lookup.get(key)?.props.detail;
      return object(detail) ? [{ key, detail }] : [];
    }) });
  });
  return groups;
}

function readSegments(value: unknown) {
  const tasks = new Map<number, Segment[]>();
  if (Array.isArray(value)) for (const row of value) {
    if (!Array.isArray(row) || typeof row[0] !== "number" || !Array.isArray(row[1])) continue;
    tasks.set(row[0], row[1].flatMap((period: unknown): Segment[] => Array.isArray(period) && typeof period[0] === "number"
      ? [{ from: period[0], to: number(period[1]), work: period[2] === true }] : []));
  }
  return tasks;
}

const activityId = ({ owner, from }: Activity) => `${owner}:${from}`;

function model(node: Node, nodes: readonly Node[]) {
  const lookup = new Map(nodes.map(n => [n.id, n]));
  const history = lookup.get(`${node.id}.history`);
  const members = lookup.get(`${node.id}.members`);
  const nowRows = members?.props.detail;
  const roster = (members?.children ?? []).flatMap(id => {
    const name = text(lookup.get(id)?.props.seed);
    const row = name && object(nowRows) ? nowRows[name] : undefined;
    const detail = object(row) ? row : undefined;
    const [decision, door] = Array.isArray(detail?.decision) ? detail.decision.map(text) : [];
    return name ? [{ id, name, detail, decision, door, idle: !door && detail?.idle === true }] : [];
  });
  const activeRows = roster.filter(row => row.detail && !row.idle).sort((a, b) => Number(!!b.door) - Number(!!a.door));
  const idleRows = roster.filter(row => row.idle);
  const avatars = new Map(roster.map(({ name, id }) => [name, id]));
  const waiting = new Set(roster.flatMap(({ detail }) => typeof detail?.waitingTask === "number" ? [detail.waitingTask] : []));
  const tasks = history?.children.flatMap(id => {
    const task = readTask(lookup.get(id)?.props.detail);
    return task ? [task] : [];
  }).sort((a, b) => a.from - b.from || a.id - b.id) ?? [];
  const detail = history?.props.detail;
  const day = number(history?.props.start);
  const activityData = lookup.get(`${history?.id}.activity`)?.props.detail;
  const activity = day !== undefined && object(activityData) ? Object.entries(activityData).flatMap(([owner, rows]) =>
    Array.isArray(rows) ? rows.flatMap((row): Activity[] => Array.isArray(row) && typeof row[0] === "number"
      ? [{ owner, from: day + row[0], to: typeof row[1] === "number" ? day + row[1] : undefined }] : []) : []) : [];
  const segmentNode = lookup.get(`${history?.id}.segments`);
  const bucket = number(segmentNode?.props.start);
  const segments = bucket === undefined ? undefined : { bucket, tasks: readSegments(segmentNode?.props.detail) };
  const taskSteps = stepGroups(lookup.get(`${history?.id}.task-steps`), lookup);
  const activityNode = lookup.get(`${history?.id}.activity-story`);
  const activityStory = activityNode?.props.detail;
  return { day, avatars, roster, activeRows, idleRows, waiting, tasks, detail: object(detail) ? detail : undefined,
    taskSteps, activity, segments, activityStory: object(activityStory) ? activityStory : undefined, activitySteps: stepGroups(activityNode, lookup).get(0) };
}

export function TaskTape({ source, nodes }: { source: NodeView; nodes: readonly Node[] }) {
  const { node, attrs, child, emit } = source;
  const store = useStore();
  const { day: receivedDay, avatars, roster, activeRows, idleRows, waiting, tasks, detail, taskSteps,
    activity, segments, activityStory, activitySteps } = useMemo(() => model(node, nodes), [node, nodes]);
  const now = useSecondClock(true);
  const [range, setRange] = useState<Range>("4 h");
  const [right, setRight] = useState<number>();
  const [selected, setSelected] = useState<number>();
  const [selectedActivity, setSelectedActivity] = useState<Activity>();
  const [panning, setPanning] = useState(false);
  const [hint, setHint] = useState<number>();
  const [showIdle, setShowIdle] = useState(false);
  const [narrow, setNarrow] = useState(() => !!window.matchMedia?.("(max-width: 600px)").matches);
  const frame = useRef<HTMLDivElement>(null);
  const chosen = useRef<number | undefined>(undefined);
  const drag = useRef<{ point: number; right: number; width: number; moved: boolean } | undefined>(undefined);
  const action = (act: string, value: number | string) => emit({ ev: "action", act, value });
  const send = useRef(action);
  send.current = action;
  const localDay = midnight(now);
  useEffect(() => { send.current("range", localDay); setRight(undefined); setSelected(undefined); setSelectedActivity(undefined); }, [localDay]);
  useEffect(() => {
    const media = window.matchMedia?.("(max-width: 600px)");
    const resize = () => setNarrow(!!media?.matches);
    media?.addEventListener("change", resize);
    return () => media?.removeEventListener("change", resize);
  }, []);
  const day = Math.min(now, Math.max(localDay, receivedDay ?? localDay));
  const { from, to } = tapeRange(range, day, now, right);
  // The narrow list cannot move the window. It shows Live only for a window that a wider view moved back.
  const live = to >= now;
  const windowBucket = !narrow && range === "1 h" && receivedDay === localDay ? day + Math.floor((to - day) / hour) * hour : undefined;
  const requested = useRef<number | undefined>(undefined);
  const segmentCache = useRef(new Map<number, Map<number, Segment[]>>());
  useEffect(() => { segmentCache.current.clear(); }, [localDay]);
  useEffect(() => { if (segments) segmentCache.current.set(segments.bucket, segments.tasks); }, [segments]);
  useEffect(() => {
    if (panning || requested.current === windowBucket) return;
    requested.current = windowBucket;
    send.current("stage-window", windowBucket ?? 0);
  }, [panning, windowBucket]);
  const stageSlices = windowBucket === undefined ? undefined
    : segments?.bucket === windowBucket ? segments.tasks : segmentCache.current.get(windowBucket);
  const { lanes, visible } = useMemo(() => taskLanes(tasks, from, to, narrow ? [] : activity), [tasks, from, to, activity, narrow]);
  const recent = useMemo(() => [...visible].reverse(), [visible]);
  const story = tasks.find(task => task.id === selected);
  const storyDetail = selected === detail?.task ? detail : undefined;
  const memberDetail = selectedActivity && activityStory?.name === selectedActivity.owner && activityStory?.from === selectedActivity.from ? activityStory : undefined;
  const length = Math.max(1, to - from);
  const where = (at: number) => 100 * (at - from) / length;
  const open = (id: number) => {
    chosen.current = id;
    if (selected === id) return;
    setSelected(id); setSelectedActivity(undefined); action("story", id);
  };
  const openActivity = (period: Activity) => {
    const id = activityId(period);
    if (selectedActivity && activityId(selectedActivity) === id) return;
    setSelectedActivity(period); setSelected(undefined); action("activity-story", id);
  };
  const closeStory = () => { setSelected(undefined); setSelectedActivity(undefined); action("story", 0); };
  const closeTape = () => action("fleet.tape", "off");
  const setEdge = (edge: number) => setRight(edge >= now ? undefined : Math.max(day + length, edge));

  const keys = useRef<(e: KeyboardEvent) => boolean>(() => false);
  keys.current = e => {
    if (e.metaKey || e.ctrlKey || e.altKey) return false;
    if (e.key === "Escape") { if (story || selectedActivity) closeStory(); else closeTape(); return true; }
    const target = e.target as HTMLElement;
    if (e.key === "Tab") {
      const buttons = frame.current?.querySelectorAll<HTMLElement>("button:not(:disabled), [role='link'][tabindex='0']");
      if (buttons?.length) {
        const at = Array.from(buttons).findIndex(button => button === target);
        const next = at < 0 ? (e.shiftKey ? buttons.length - 1 : 0) : (at + (e.shiftKey ? -1 : 1) + buttons.length) % buttons.length;
        buttons[next].focus();
      }
      return true;
    }
    if (((e.key === "Enter" || e.key === " ") && target.matches(".cb-task-tape button")) ||
      (e.key === "Enter" && target.matches(".cb-task-tape [role='link']"))) {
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
    setPanning(true);
    event.currentTarget.setPointerCapture?.(event.pointerId);
  };
  const endPan = () => { drag.current = undefined; setPanning(false); };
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
  const waits = (task: Task) => task.to === undefined && waiting.has(task.id);
  const label = (task: Task) => task.to !== undefined ? "worked" : waits(task) ? "waits for you" : "working now";
  const summary = (task: Task) => `#${task.id} ${task.title} · ${task.owner} · ${label(task)} · ${duration(task)}`;
  const focusTask = (id: number) => { chosen.current = id; setHint(id); };
  const block = (task: Task, row: number) => {
    const left = Math.max(0, where(task.from)), end = Math.min(100, where(task.to ?? now));
    const percent = (at: number) => 100 * (where(at) - left) / Math.max(0.001, end - left);
    return <button key={task.id} type="button" className="cb-task-tape-block" data-task={task.id} data-parent={task.parent || undefined}
      data-running={task.to === undefined || undefined} data-waiting={waits(task) || undefined} data-side={left > 72 ? "right" : undefined}
      aria-label={summary(task)} aria-pressed={task.id === selected}
      style={{ left: `${left}%`, width: `${Math.max(0, end - left)}%`, "--tape-row": row } as CSSProperties}
      onMouseEnter={() => setHint(task.id)} onMouseLeave={() => setHint(undefined)} onFocus={() => focusTask(task.id)} onBlur={() => setHint(undefined)} onClick={() => open(task.id)}>
      {!task.parent && stageSlices?.get(task.id)?.map((period, index) => {
        const start = Math.max(0, percent(period.from)), end = Math.min(100, percent(period.to ?? now));
        return start < end && <i key={index} aria-hidden="true" className="cb-task-tape-segment" data-work={period.work || undefined}
          style={{ left: `${start}%`, width: `${end - start}%` }} />;
      })}
      <span className="cb-task-tape-no" aria-hidden="true">#{task.id}</span>
      {task.ticks.map(([at, kind], i) => at >= from && at <= to && kind !== "approved" && !task.parent
        ? <i key={i} className="cb-task-tape-return" style={{ left: `${percent(at)}%` }} /> : null)}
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
  const nowRow = ({ name, detail, decision, door, idle }: typeof roster[number]) => {
    if (!detail) return null;
    const task = number(detail.task);
    const since = number(detail.since);
    return <div key={name} className="cb-task-tape-member" data-idle={idle || undefined}
      data-decision={door ? decision === "Answer" || decision === "Vote" ? "ask" : "approve" : undefined}>
      <button type="button" className="cb-task-tape-member-open" aria-label={`Open @${name}`} onClick={() => action("member", name)}>
        {avatar(name)} <b>{name}</b>{task !== undefined && <small>#{task}</small>}
        <span title={text(detail.last)}>{text(detail.last)}</span><time>{since === undefined ? "—" : span(Math.max(0, now - since))}</time>
      </button>
      {decision && door && <button type="button" className="cb-task-tape-door" onClick={() => action("decision", door)}>{decision}</button>}
    </div>;
  };
  const nowPanel = (activeRows.length > 0 || idleRows.length > 0) && <section className="cb-task-tape-roster" aria-label="Now">
    <h2>Now</h2>
    <div>{(narrow ? activeRows : roster).map(nowRow)}
      {narrow && idleRows.length > 0 && <button type="button" className="cb-task-tape-idle" aria-expanded={showIdle}
        onClick={() => setShowIdle(!showIdle)}>{idleRows.length} idle <Icon name={showIdle ? "chevron-up" : "chevron-down"} /></button>}
      {narrow && showIdle && idleRows.map(nowRow)}
    </div>
  </section>;
  return <div {...attrs} ref={frame} className={classes(attrs.className, "cb-task-tape")}>
    <WindowHead className="cb-task-tape-head">
      <h1 className="cb-tape-title"><Icon name={railPanelIcon("layer.tape")} />Work Tape</h1>
      <span className="cb-task-tape-count">{roster.length} members · {visible.length} tasks</span>
      <div className="cb-task-tape-ranges" aria-label="Time range">
        {ranges.map(option => <button key={option} type="button" aria-pressed={range === option} onClick={() => { setRange(option); setRight(undefined); }}>{option}</button>)}
      </div>
      {(!narrow || !live) && <button type="button" className="cb-task-tape-live" aria-pressed={live} onClick={() => setRight(undefined)}>Live</button>}
      <WindowClose escape={!story && !selectedActivity} className="cb-task-tape-close" onClick={closeTape} />
    </WindowHead>
    {!narrow && nowPanel}
    {narrow ? <div className="cb-task-tape-narrow">{nowPanel}
      {recent.length === 0 ? <p className="cb-task-tape-empty">No task moved in this range</p>
      : <div className="cb-task-tape-list"><h2>Tasks · newest first</h2>{recent.map(task =>
        <button key={task.id} type="button" data-task={task.id} onFocus={() => focusTask(task.id)} onClick={() => open(task.id)} aria-pressed={task.id === selected}>
          {avatar(task.owner)}<span><span><b>#{task.id}</b> {task.title}</span><small>{task.owner} · {label(task)}</small></span><time>{duration(task)}</time>
        </button>)}</div>}
    </div>
      : <div className="cb-task-tape-grid" onPointerDown={pan} onPointerMove={shift} onPointerUp={endPan} onPointerCancel={endPan}>
        <div className="cb-task-tape-axis"><div /> <div>
          {times.map(at => <span key={at} style={{ left: `${where(at)}%` }}>{stamp(at)}</span>)}
          {live && <strong>{stamp(now)}</strong>}
        </div></div>
        {visible.length === 0 && <p className="cb-task-tape-empty">No task moved in this range</p>}
        {lanes.map(lane => <div className="cb-task-tape-lane" key={lane.owner}>
          <div className="cb-task-tape-name">{avatar(lane.owner)}<b>{lane.owner}</b></div>
          <div className="cb-task-tape-track" data-activity={lane.activity.length > 0 || undefined} style={{ "--tape-rows": lane.rows } as CSSProperties}>
            {times.map(at => <i key={at} className="cb-task-tape-gridline" style={{ left: `${where(at)}%` }} />)}
            {live && <i className="cb-task-tape-nowline" />}
            {lane.parents.map(task => block(task, 0))}{lane.blocks.map(({ task, row }) => block(task, row))}
            {lane.reviews.map(([at, kind], i) => <i key={i} className="cb-task-tape-review" data-back={kind === "review-back" || undefined} style={{ left: `${where(at)}%` }} />)}
            {lane.activity.map(period => {
              const left = Math.min(100, Math.max(0, where(period.from))), end = Math.min(100, where(period.to ?? now));
              const name = `Steps · @${period.owner} · ${stamp(period.from)}`;
              return <button key={activityId(period)} type="button" className="cb-task-tape-activity" aria-label={name} data-tip={name}
                aria-pressed={selectedActivity && activityId(period) === activityId(selectedActivity)} onClick={() => openActivity(period)}
                style={{ left: `${left}%`, width: `${Math.max(0, end - left)}%` }} />;
            })}
          </div>
        </div>)}
      </div>}
    {!narrow && lanes.length > 0 && <div className="cb-task-tape-legend"><span>Worked</span><span>Working now</span><span>Waits for you</span>
      <span>Holds a task with parts</span><span>Review</span><span>Sent back</span><span>Member activity</span></div>}
    {story && <TaskStory key={story.id} task={story} detail={storyDetail} groups={taskSteps} now={now} openTask={id => action("task", id)} expand={index => action("show-all-steps", index)} />}
    {!narrow && selectedActivity && <MemberStory key={activityId(selectedActivity)} owner={selectedActivity.owner} detail={memberDetail} group={memberDetail ? activitySteps : undefined} now={now}
      openMember={() => action("member", selectedActivity.owner)} expand={() => action("show-all-steps", 0)} />}
  </div>;
}

const stages = ["Work", "Check", "Review", "Merge"];
const events: Record<string, string> = { done: "Delivered", "check-back": "Check sent it back", "review-back": "Review sent it back",
  approved: "Approved", merged: "Merged", dropped: "Dropped" };

function StepRows({ group, now, expand }: { group?: StepGroup; now: number; expand(): void }) {
  const [requested, setRequested] = useState(false);
  if (!group?.rows.length) return null;
  return <>
    <ol className="cb-task-tape-steps" aria-label="Tool steps">{group.rows.map(({ key, detail }) => {
      const at = number(detail.at), millis = number(detail.millis), state = text(detail.state), tool = text(detail.tool);
      const label = text(detail.label), target = text(detail.target) || (label !== tool ? label : undefined);
      const tip = label !== target && label !== tool ? label : undefined;
      return <li key={key} data-state={state} title={tip ? undefined : label}>
        <time>{at === undefined ? "—" : stamp(at)}</time><b data-tip={tip} aria-description={tip}>{tool}</b>
        <span>{detail.file === true && target ? <FileLink value={target}>{target}</FileLink> : target}</span>
        <time>{millis !== undefined ? millis < 1000 ? `${millis}ms` : span(millis) : at !== undefined && state === "running" ? span(Math.max(0, now - at)) : "—"}</time>
        <small>{state}</small>
      </li>;
    })}</ol>
    {group.rows.length < group.count && <button type="button" disabled={requested} onClick={() => { setRequested(true); expand(); }}>Show all {group.count}</button>}
  </>;
}

function MemberStory({ owner, detail, group, now, openMember, expand }: {
  owner: string; detail?: Record<string, unknown>; group?: StepGroup; now: number; openMember(): void; expand(): void;
}) {
  const from = number(detail?.from), to = number(detail?.to), meta = text(detail?.meta);
  return <section className="cb-task-tape-story" aria-label="Member steps">
    <div className="cb-task-tape-story-head"><b>Steps · @{owner}</b><button type="button" onClick={openMember}>Open member</button></div>
    {from !== undefined && <div className="cb-task-tape-story-meta">{detail?.knownStart === false
      ? <>Recorded {stamp(from)}{to !== undefined && to !== from ? `–${stamp(to)}` : ""} · Start and duration unavailable</>
      : <>Start {stamp(from)} · End {to === undefined ? "—" : stamp(to)} · Total {span(Math.max(0, (to ?? now) - from))}</>}
      {meta && <> · {meta}</>}
    </div>}
    <StepRows group={group} now={now} expand={expand} />
  </section>;
}

function TaskStory({ task, detail, groups, now, openTask, expand }: {
  task: Task; detail?: Record<string, unknown>; groups: ReadonlyMap<number, StepGroup>; now: number; openTask(id: number): void; expand(index: number): void;
}) {
  const totals = records(detail?.stages), marks = records(detail?.marks);
  const periods = records(detail?.periods);
  const parts = Array.isArray(detail?.parts) ? detail.parts.flatMap(part => typeof part === "number" ? [part] : []) : [];
  return <section className="cb-task-tape-story" aria-label="Task story">
    <div className="cb-task-tape-story-head"><b>#{task.id} {task.title}</b><button type="button" onClick={() => openTask(task.id)}>Open task</button></div>
    <div className="cb-task-tape-story-meta">@{task.owner} · Start {stamp(task.from)} · End {task.to === undefined ? "—" : stamp(task.to)} · Total {span(Math.max(0, (task.to ?? now) - task.from))}</div>
    {detail && <>
      <div className="cb-task-tape-stages">{stages.map((stage, index) => {
        const active = detail.activeStage === index ? Math.max(0, now - (number(detail.stageSince) ?? now)) : 0;
        return <span key={stage}><b>{stage}</b><span>{span((number(totals[index]?.millis) ?? 0) + active)} · ×{number(totals[index]?.count) ?? 0}</span></span>;
      })}</div>
      {periods.length > 0 ? <ol className="cb-task-tape-periods" aria-label="Stage periods">{periods.map((period, index) => {
        const from = number(period.from) ?? task.from, to = number(period.to), actor = text(period.actor);
        const name = stages.find(stage => stage.toLowerCase() === period.stage), result = text(period.result);
        const failed = result === "check-back" || result === "review-back";
        const reason = failed && text(marks.find(mark => mark.at === to && mark.kind === result)?.finding);
        return <li key={index} data-failed={failed || undefined}>
          <div><time>{stamp(from)}</time> <b>{name}</b> <time>{span(Math.max(0, (to ?? now) - from))}</time>
            {actor && <> · @{actor}</>}{result === "check-back" ? " · failed" : result === "review-back" ? " · sent it back" : result ? ` · ${events[result] ?? result}` : ""}
          </div>
          {reason && <small>{reason}</small>}
          <StepRows group={groups.get(index)} now={now} expand={() => expand(index)} />
        </li>;
      })}</ol> : marks.length > 0 && <ol>{marks.map((mark, i) => <li key={i}><time>{stamp(number(mark.at) ?? task.from)}</time> {events[text(mark.kind) ?? ""]}
        {text(mark.actor) && <> · @{text(mark.actor)}</>}{text(mark.finding) && <small>{text(mark.finding)}</small>}</li>)}</ol>}
      {parts.length > 0 && <div className="cb-task-tape-parts"><b>Parts</b>{parts.map(id => <button type="button" key={id} onClick={() => openTask(id)}>#{id}</button>)}</div>}
    </>}
  </section>;
}
