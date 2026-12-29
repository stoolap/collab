import { useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent } from "react";
import { object } from "../../engine";
import { localButton, number, text, type NodeView, type Roles } from "../common";
import { useNow } from "./motion";
import { Icon, pixelMark } from "./symbols";
import { WindowClose, WindowHead } from "./window-head";
import { ProseLink } from "./text";

type Row = Record<string, unknown>;
const rows = (value: unknown): Row[] => Array.isArray(value) ? value.filter(object) : [];
const age = (at: unknown, now: number) => {
  const stamp = number(at);
  if (stamp === undefined) return;
  const minutes = Math.max(0, Math.floor((now / 1000 - stamp) / 60));
  return minutes < 1 ? "<1m" : minutes < 60 ? `${minutes}m` : minutes < 1440 ? `${Math.floor(minutes / 60)}h` : `${Math.floor(minutes / 1440)}d`;
};
const clock = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const counts = new Intl.NumberFormat(undefined, { notation: "compact" });
const time = (at: unknown) => number(at) === undefined ? undefined : clock.format(Number(at) * 1000);
const labels: Record<string, string> = { open: "Open", work: "In work", check: "Check", review: "In review", scheduled: "Scheduled", approved: "Approved", merged: "Merged", done: "Done", dropped: "Dropped" };
const stageLabels: Record<string, string> = { open: "Added", work: labels.work, check: labels.check, review: "Review", approved: labels.approved, merged: labels.merged, dropped: labels.dropped };
const chip = (row: Row) => row.plan ? "Plan waits for you" : text(row.prWait) ?? (row.heldReply ? `Reply #${row.heldReply} received` : row.question ? `Waits for #${row.question}` : row.wait ? `Waits for ${row.wait}` : labels[text(row.state) ?? ""]);
const releaseBy = (row: Row) => `Waits for ${text(row.releaseBy) ? `@${row.releaseBy}` : "you"} to release`;
const finalState = (row: Row) => row.state === "done" || row.state === "dropped" || row.state === "merged" || row.state === "approved";
const waiting = (row: Row) => !row.plan && !!(row.question || row.wait || row.heldReply);
const filters = [
  ["All", (_row: Row) => true],
  ["Needs you", (row: Row) => row.needsYou === true],
  ["In work", (row: Row) => row.state === "work"],
  ["In review", (row: Row) => row.state === "review" || row.state === "check"],
  ["Open", (row: Row) => row.state === "open"],
] as const;

type Mode = "edit" | "drop" | "reopen";
type Form = { id: number; mode: Mode; title?: string; accept?: string; request?: string };
const names = { edit: "Edit task", drop: "Drop task", reopen: "Reopen task" };

function TaskForm({ form, detail, error, waiting, close, submit }: {
  form: Form; detail?: Row; error?: string; waiting: boolean; close(): void; submit(value: Row): void;
}) {
  const editor = useRef<HTMLFormElement>(null);
  const [title, setTitle] = useState(form.title ?? "");
  const [accept, setAccept] = useState(form.accept ?? "");
  const [reason, setReason] = useState("");
  const { mode } = form;
  const titleChanged = form.title !== undefined && title.trim() !== form.title;
  const acceptChanged = form.accept !== undefined && accept !== form.accept;
  const ready = !waiting && (mode === "edit" ? (titleChanged || acceptChanged) && (form.title === undefined || !!title.trim()) : !!reason.trim());
  useLayoutEffect(() => {
    editor.current?.querySelector<HTMLElement>("input:not([readonly]), textarea:not([readonly]), button:not([disabled])")?.focus();
  }, []);
  return <form ref={editor} className="cb-task-form" aria-label={names[mode]} aria-busy={waiting || undefined}
    onPointerUp={e => e.stopPropagation()} onSubmit={e => {
      e.preventDefault();
      if (!ready) return;
      submit(mode === "edit" ? {
        title: titleChanged ? { base: form.title, value: title } : undefined,
        accept: acceptChanged ? { base: form.accept, value: accept } : undefined,
      } : { reason });
    }}>
    <h3>{names[mode]}</h3>
    {mode === "edit" ? <>
      <label>Title<input value={form.title === undefined && object(detail?.row) ? text(detail.row.title) ?? "" : title}
        readOnly={waiting || form.title === undefined} onChange={e => setTitle(e.target.value)} /></label>
      <label>Acceptance criteria <small>One criterion per line.</small><textarea rows={5}
        value={form.accept === undefined ? rows(detail?.accept).map(item => text(item.line)).join("\n") : accept}
        readOnly={waiting || form.accept === undefined} onChange={e => setAccept(e.target.value)} /></label>
      {(form.title === undefined || form.accept === undefined) && <p>Fields with hidden text are read-only here. Use <code>/task-edit</code> to edit them.</p>}
    </> : <label>{mode === "drop" ? "Reason" : "Handoff"}<input value={reason} readOnly={waiting} onChange={e => setReason(e.target.value)} /></label>}
    {error && <p role="alert">{error}</p>}
    <div className="cb-task-form-actions">
      <button type="submit" disabled={!ready} {...localButton(() => {})}>{mode === "edit" ? "Save" : mode === "drop" ? "Drop task" : "Reopen task"}</button>
      <button type="button" {...localButton(close)}>Cancel</button>
    </div>
  </form>;
}

function Person({ value, role, match }: { value: unknown; role?: string; match?: Row }) {
  if (!object(value)) return <span>no owner</span>;
  return <span className="cb-task-person">{object(value.mark) && pixelMark(value.mark)}{role
    ? <span>{text(value.name)}<span className="cb-task-role"> · {role}</span></span> : match ? <Match value={match} /> : text(value.name)}</span>;
}

function Match({ value }: { value: Row }) {
  return <>{text(value.before)}<mark>{text(value.marked)}</mark>{text(value.after)}</>;
}

function State({ row }: { row: Row }) {
  const label = chip(row);
  return <>{label && <span className="cb-task-chip" data-state={waiting(row) ? "wait" : row.needsYou ? "needs" : text(row.state)}>{label}</span>}
    {row.sentBack === true && <span className="cb-task-returned">Sent back{row.findings ? ` · ${row.findings} ${row.findings === 1 ? "finding" : "findings"}` : ""}</span>}</>;
}

function TaskRow({ row, now, indent, target, open }: { row: Row; now: number; indent?: boolean; target?: boolean; open(id: number): void }) {
  const id = number(row.id);
  if (id === undefined) return null;
  const progress = Array.isArray(row.progress) ? row.progress : [];
  const match = object(row.match) ? row.match : undefined;
  return <button type="button" className="cb-task-row" data-task-row={id} data-indent={indent || undefined} data-task-target={target || undefined}
    {...localButton(() => open(id))}>
    <span className="cb-task-mark" data-state={row.needsYou ? "needs" : waiting(row) ? "wait" : text(row.state)} data-waiting={waiting(row) || undefined} aria-hidden="true" />
    <span className="cb-task-row-main"><span className="cb-task-title"><span>{match?.field === "id" ? <Match value={match} /> : `#${id}`}</span> {match?.field === "title" ? <Match value={match} /> : text(row.title)}</span>
      <span className="cb-task-line"><State row={row} />{progress.length === 2 && <span className="cb-task-progress">
        <span aria-hidden="true" style={{ "--cb-task-progress": `${100 * Number(progress[0]) / Number(progress[1])}%` } as CSSProperties} />{progress.join(" of ")} parts</span>}
        <Person value={row.owner} match={match?.field === "owner" ? match : undefined} />{object(row.reviewer) && row.state === "review" && <>→ <Person value={row.reviewer} /></>}
        {match && number(row.parent) !== undefined && <span>Part of #{number(row.parent)}</span>}
        {age(row.since, now) && <span>{age(row.since, now)}</span>}{text(row.effort) && <span>effort {text(row.effort)}</span>}</span>
      {!!row.heldReply && <span className="cb-task-note">{releaseBy(row)}</span>}
      {!!text(row.note) && <span className="cb-task-note">{text(row.note)}</span>}
      {match && !["id", "title", "owner"].includes(String(match.field)) && <span className="cb-task-note">{text(match.field)}: <Match value={match} /></span>}
    </span>
  </button>;
}

function TasksPanel({ node, attrs, emit, canAct, children }: NodeView) {
  const p = node.props;
  const [filter, setFilter] = useState(0);
  const [finishedOpen, setFinishedOpen] = useState(false);
  const [menu, setMenu] = useState(false);
  const [draft, setDraft] = useState<Form>();
  const [notice, setNotice] = useState<string>();
  const scroll = useRef<HTMLDivElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const edit = useRef<HTMLButtonElement>(null);
  const more = useRef<HTMLButtonElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const restore = useRef({ y: 0, id: undefined as number | undefined });
  const previous = useRef<number | undefined>(undefined);
  const selected = number(p.selected);
  const searchState = text(p.searchState);
  const detail = object(p.detail) ? p.detail : undefined;
  const form = draft?.id === selected ? draft : undefined;
  const result = form?.request && object(p.changeResult) && p.changeResult.id === form.id && p.changeResult.request === form.request ? p.changeResult : undefined;
  const finish = (mode: Mode) => {
    setDraft(undefined);
    ((mode === "edit" ? edit.current : more.current) ?? back.current)?.focus({ preventScroll: true });
  };
  const start = (mode: Mode) => {
    if (selected === undefined || !detail || !canAct()) return;
    setMenu(false);
    setNotice(undefined);
    setDraft({ id: selected, mode, title: text(detail.editTitle), accept: text(detail.editAccept) });
    if (scroll.current) scroll.current.scrollTop = 0;
  };
  const now = useNow(() => 60_000, () => 60_000);
  const go = (act: string, value = selected) => { if (canAct()) emit({ ev: "action", act, value }); };
  const open = (id: number) => {
    if (selected === undefined) restore.current = { id, y: scroll.current?.scrollTop ?? 0 };
    go("detail", id);
  };
  useLayoutEffect(() => {
    if (selected !== undefined && selected !== previous.current) {
      if (scroll.current) scroll.current.scrollTop = 0;
      back.current?.focus({ preventScroll: true });
    } else if (selected === undefined && previous.current !== undefined && scroll.current) {
      const target = scroll.current.querySelector<HTMLButtonElement>(`[data-task-row="${restore.current.id}"]`);
      (target ?? close.current)?.focus({ preventScroll: true });
      scroll.current.scrollTop = restore.current.y;
    }
    previous.current = selected;
    setMenu(false);
    setDraft(undefined);
    setNotice(undefined);
  }, [selected]);
  useLayoutEffect(() => {
    if (searchState === "pending" && scroll.current) scroll.current.scrollTop = 0;
  }, [searchState]);
  useLayoutEffect(() => {
    if (p.searchFirst) scroll.current?.querySelector<HTMLButtonElement>("[data-task-row]")?.focus();
  }, [p.searchFirst]);
  useLayoutEffect(() => {
    if (!form || result?.ok !== true) return;
    finish(form.mode);
    setNotice(text(result.text));
  }, [form, result]);
  const move = (e: KeyboardEvent<HTMLElement>) => {
    if (form && e.key === "Escape" && !e.nativeEvent.isComposing) {
      e.preventDefault(); e.stopPropagation();
      finish(form.mode);
      return;
    }
    const target = e.target instanceof HTMLElement ? e.target.closest<HTMLButtonElement>("[data-task-row]") : null;
    if (searchState && target && e.key === "Enter" && !e.nativeEvent.isComposing) {
      e.preventDefault(); e.stopPropagation();
      open(Number(target.dataset.taskRow));
      return;
    }
    if (!target || (e.key !== "ArrowDown" && e.key !== "ArrowUp")) return;
    const buttons = [...(scroll.current?.querySelectorAll<HTMLButtonElement>("[data-task-row]") ?? [])];
    const index = buttons.indexOf(target);
    if (index < 0) return;
    e.preventDefault(); e.stopPropagation();
    if (index === 0 && e.key === "ArrowUp" && searchState) go("search-focus");
    else buttons[index + (e.key === "ArrowDown" ? 1 : -1)]?.focus();
  };
  const all = rows(p.rows);
  const active = all.filter(row => !finalState(row));
  const polls = rows(p.polls), finished = rows(p.finished);
  const chosen = filters[filter] && active.some(filters[filter][1]) ? filter : 0;
  const filtered = active.filter(filters[chosen][1]);
  const needy = filtered.filter(row => row.needsYou);
  const other = filtered.filter(row => !row.needsYou);
  const doneParts = chosen === 0 ? all.filter(item => !active.includes(item) && item.parent != null) : [];
  const ordered = [...other.filter(row => row.parent == null).sort((a, b) => Number(!!b.progress) - Number(!!a.progress) || Number(b.id) - Number(a.id))
    .flatMap(parent => [parent, ...other.filter(row => row.parent === parent.id), ...doneParts.filter(part => part.parent === parent.id)]),
    ...[...other.filter(row => row.parent != null), ...doneParts].filter(row => !other.some(parent => parent.id === row.parent))];
  const row = detail && object(detail.row) ? detail.row : {};
  const actions = Array.isArray(detail?.actions) ? detail.actions : [];
  const has = (action: string) => actions.includes(action);
  const renderRow = (item: Row, indent = false) => <TaskRow key={number(item.id)} row={item} open={open} now={now} indent={indent} target={item.id === restore.current.id} />;
  const searchIndex = node.children.findIndex(id => id.endsWith(".task-search"));
  const planChildren = children.filter((_child, i) => node.children[i]?.includes(".plan-") === true);
  const settings = children.filter((_child, i) => i !== searchIndex && node.children[i]?.includes(".plan-") !== true);
  const matches = rows(p.searchRows);
  return <section {...attrs} className="cb-tasks" onKeyDown={move}>
    <WindowHead className="cb-tasks-head">
      {selected === undefined ? <><span className="cb-task-crumb"><Icon name="list-checks" /><strong>Tasks</strong></span>
        <button type="button" {...localButton(() => go("new"))}><Icon name="plus" />New task</button>
        {!searchState && <span className="cb-task-count">{active.length} open {active.length === 1 ? "task" : "tasks"}</span>}</> : <>
        <span className="cb-task-crumb"><button ref={back} type="button" aria-label="Back to Tasks" {...localButton(() => go("back"))}><Icon name="chevron-left" />Tasks</button>
          {number(row.parent) !== undefined && <><span>/</span><button type="button" {...localButton(() => open(Number(row.parent)))}>#{number(row.parent)}</button></>}
          <span>/</span><strong>#{selected}</strong></span>
        <span className="cb-task-head-actions">{has("assign") && <button type="button" {...localButton(() => go("assign"))}>Assign</button>}
          {has("edit") && <button ref={edit} type="button" {...localButton(() => { if (!form) start("edit"); })}>Edit</button>}
          {has("approve") && <button type="button" {...localButton(() => go("approve"))}>Approve</button>}
          {has("send-back") && <button type="button" {...localButton(() => go("send-back"))}>Send back</button>}
          {has("export") && <button ref={more} type="button" aria-label="More task actions" aria-expanded={menu} {...localButton(() => { if (!form) setMenu(!menu); })}><Icon name="more-horizontal" /></button>}
          {menu && <span className="cb-task-menu">{has("export") && <button type="button" {...localButton(() => { setMenu(false); go("export"); })}>Export</button>}
            {has("copy") && <button type="button" {...localButton(() => { setMenu(false); go("copy"); })}>Copy id</button>}
            {has("drop") && <button type="button" {...localButton(() => start("drop"))}>Drop</button>}
            {has("reopen") && <button type="button" {...localButton(() => start("reopen"))}>Reopen</button>}</span>}</span>
      </>}
      <WindowClose ref={close} escape={!form && !searchState} {...localButton(() => go("close"))} />
      {searchIndex >= 0 && children[searchIndex]}
    </WindowHead>
    {selected === undefined && !searchState && active.length > 0 && <nav className="cb-task-filters" aria-label="Filter tasks">{filters.map(([label, match], i) => {
      const n = active.filter(match).length;
      return n > 0 && <button key={label} type="button" aria-pressed={chosen === i} {...localButton(() => setFilter(i))}>{label} {n}</button>;
    })}</nav>}
    <div className="cb-task-main"><div ref={scroll} className="cb-tasks-scroll">
      {selected === undefined ? searchState ? <>
        {matches.length ? matches.map(item => renderRow(item)) : <p role="status">{searchState === "pending" ? "Searching…" :
          searchState === "failed" ? "Could not search tasks" : searchState === "stopped" ? "Search stopped" : "No tasks match"}</p>}
      </> : <>
        {!active.length && !polls.length && <p>No open tasks</p>}
        {(needy.length > 0 || planChildren.length > 0) && <section><h3>Needs you</h3>{needy.map(item => renderRow(item))}{planChildren}</section>}
        {ordered.length > 0 && <section><h3>In progress</h3>{ordered.map(item => renderRow(item, item.parent != null))}</section>}
        {polls.length > 0 && <section><h3>Polls</h3>{polls.map(poll => <div className="cb-task-poll" key={text(poll.id)}><span>poll {text(poll.id)}</span> {text(poll.question)}<small>{text(poll.voted)} voted</small></div>)}</section>}
        {settings}
        {finished.length > 0 && <section><button type="button" className="cb-task-finished" aria-expanded={finishedOpen} {...localButton(() => setFinishedOpen(!finishedOpen))}>
          Finished {number(p.finishedToday) !== undefined && <span>{number(p.finishedToday)} today</span>}<Icon name={finishedOpen ? "chevron-down" : "chevron-right"} />
        </button>{finishedOpen && finished.map(item => renderRow(item))}</section>}
      </> : <>
        {notice && <p role="status">{notice}</p>}
        {form && <TaskForm key={`${form.id}:${form.mode}`} form={form} detail={detail} error={result?.ok === false ? text(result.text) : undefined}
          waiting={!!form.request && !result} close={() => finish(form.mode)} submit={value => {
            if (!canAct()) return;
            const request = Array.from(crypto.getRandomValues(new Uint32Array(4)), n => n.toString(16).padStart(8, "0")).join("");
            setDraft({ ...form, request });
            emit({ ev: "action", act: "change", value: { ...value, id: form.id, request, mode: form.mode } });
          }} />}
        {detail && <><TaskDetail detail={detail} row={row} now={now} go={go} renderRow={renderRow} />{planChildren}</>}
      </>}
    </div>
    {selected !== undefined && settings}</div>
  </section>;
}

function taskProse(value: string | undefined) {
  return value?.split(/`([^`\n]+)`/).map((part, i) => i % 2 ? <code key={i}>{part}</code> : part);
}

function TaskDetail({ detail, row, now, go, renderRow }: { detail: Row; row: Row; now: number; go(act: string): void; renderRow(row: Row, indent?: boolean): React.ReactNode }) {
  const current = object(detail.now) ? detail.now : undefined;
  const branch = object(detail.branch) ? detail.branch : undefined;
  const final = finalState(row);
  const commit = text(detail.commit);
  const source = number(detail.source);
  const title = text(row.title);
  const tail = ` (from #${source})`;
  const state = text(row.state) ?? "";
  const since = age(row.since, now), added = age(detail.added, now);
  const prWait = object(detail.prWait) ? detail.prWait : undefined;
  const prUrl = text(prWait?.url);
  const prCommits = Array.isArray(prWait?.commits) ? prWait.commits.map(text) : [];
  const panels = [
    ["Owner", object(row.owner) && <Person value={row.owner} role={text(detail.role)} />],
    ["Reviewer", object(row.reviewer) && <Person value={row.reviewer} />],
    ["Effort", text(row.effort) && [text(row.effort), text(detail.effortBy)].filter(Boolean).join(" · ")],
    ["Added by",(text(detail.author) || source !== undefined) && <>{text(detail.author)}{source !== undefined && `${text(detail.author) ? " · " : ""}from #${source}`}</>],
    ["Part of", number(row.parent) !== undefined && `#${row.parent}`],
    ["Branch", branch && !(final && number(branch.ahead) === 0) && <><code>{text(branch.name)}</code> · {number(branch.ahead)} commits ahead</>],
    ["Commit", commit && <code>{commit.slice(0, 7)}</code>],
    ["PR", number(detail.pr) !== undefined && `#${detail.pr}`],
    ["Wait", prWait ? (prUrl ? <ProseLink href={prUrl}>PR #{number(prWait.number)}</ProseLink> : `PR #${number(prWait.number)}`) : row.heldReply ? <>{releaseBy(row)}. To release, run <code>/task-wait {number(row.id)}</code>.</> : row.wait ? `Task #${row.wait}` : row.question ? `Question #${row.question}` : undefined],
  ] as const;
  const criteria = rows(detail.accept), parts = rows(detail.parts), events = rows(detail.history);
  const stages = rows(detail.stages);
  const stateStage = stageLabels[state];
  let latest = -1, latestAt = -Infinity;
  for (const [i, stage] of stages.entries()) {
    const at = number(stage.at);
    if (at !== undefined && (at > latestAt || (at === latestAt && stages[latest]?.label !== stateStage))) {
      latest = i;
      latestAt = at;
    }
  }
  const measurements = Array.isArray(detail.measurements) ? detail.measurements.filter((s): s is string => typeof s === "string") : [];
  return <article className="cb-task-detail" data-task-target>
    <h2>{source !== undefined && title?.endsWith(tail) ? title.slice(0, -tail.length) : title}</h2>
    <div className="cb-task-line"><State row={row} />{(since || added) && <span>
      {since && (final ? `${state} ${since} ago` : `${since} in this state`)}{since && added && " · "}{added && `added ${added} ago`}
    </span>}</div>
    <ol className="cb-task-stages">{stages.map((stage, i) => <li key={text(stage.label)} aria-current={!final && i === latest ? "step" : undefined}
      data-stage={i === latest && final ? state === "dropped" ? "dropped" : "finished" : i !== latest && number(stage.at) !== undefined ? "done" : undefined}>
      <span aria-hidden="true" /><strong>{text(stage.label)}</strong><time>{time(stage.at)}</time>
    </li>)}</ol>
    {prWait?.release === true && <p className="cb-task-note cb-task-pr-stage">
      {prCommits.length === 2 && <>approved <code>{prCommits[0]}</code>, merged <code>{prCommits[1]}</code> · </>}
      To release, run <code>/task-wait {number(row.id)}</code>.
    </p>}
    {current && <section><h3>Now</h3><div className="cb-task-now"><strong><Person value={row.owner} /></strong>
      {text(current.label) && <span> · {text(current.label)}{age(current.at, now) && ` · ${age(current.at, now)} ago`}</span>}
      <div className="cb-task-line">{[["steps", "steps"], ["requests", "requests"], ["input", "in"], ["output", "out"]].map(([key, label]) =>
        number(current[key]) !== undefined && <span key={key}>{counts.format(Number(current[key]))} {label}</span>)}</div>
      <button type="button" {...localButton(() => go("tape"))}>Open in Work Tape <span aria-hidden="true">→</span></button></div></section>}
    <dl>{panels.map(([label, value]) => value && <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
    {criteria.length > 0 && <section className="cb-task-prose"><h3>Accept</h3><ul>{criteria.map((criterion, i) => {
      const line = text(criterion.line);
      return <li key={i}>{criterion.passed === true && <span className="cb-task-passed" role="img" aria-label="Check passed"><Icon name="check" /></span>}
        {line?.startsWith("$ ") ? <code>{line}</code> : taskProse(line)}</li>;
    })}</ul></section>}
    {!!text(detail.note) && <section className="cb-task-prose"><h3>Done note</h3><p>{taskProse(text(detail.note))}</p></section>}
    {!!text(detail.handoff) && <section className="cb-task-prose"><h3>Handoff</h3><p>{taskProse(text(detail.handoff))}</p></section>}
    {measurements.length > 0 && <section><h3>Measurements</h3><ul>{measurements.map((measurement, i) => <li key={i}>{measurement}</li>)}</ul></section>}
    {parts.length > 0 && <section><h3>Parts</h3>{parts.map(part => renderRow(part, true))}</section>}
    {events.length > 0 && <section><h3>History</h3><ol className="cb-task-history">{events.map(event => <li key={number(event.id)}>
      <time>{time(event.at)}</time><div>{text(event.sentence) ?? `${text(event.actor) ?? ""} ${text(event.step) ?? ""}`}
        {text(event.ref) && <> <span className="cb-task-history-ref">{text(event.ref)}</span></>}
        {!!text(event.detail) && <small>{text(event.detail)}</small>}</div></li>)}</ol>
      {!!number(detail.earlier) && <small>{number(detail.earlier)} earlier</small>}</section>}
  </article>;
}

export const tasksRoles = {
  "collab.view.tasks": { props: ["rows", "finished", "finishedToday", "polls", "selected", "detail", "changeResult", "searchState", "searchRows", "searchFirst"], View: TasksPanel },
} satisfies Roles;
