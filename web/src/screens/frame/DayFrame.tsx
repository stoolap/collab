import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Button, Composer, Popover, Row, Status, type Tone } from "../../core";
import type { Registry } from "../../engine";
import type { RecordedMessage } from "../../link";
import { colourOf, Tile } from "../tsp-region";
import { TspStream } from "../tsp-stream";
import { type DayStore, Player } from "./day";
import { about, DayDesk, DecisionView, find, useDock } from "./decisions";
import { Desk } from "./Desk";
import type { FakeEnd } from "./fake-end";
import { Frame } from "./Frame";
import { Appearance, suggestFrom } from "./FrameDemo";
import { Away, Crew, SampleMark, Waits, waitItem, type WaitItem } from "./parts";
import { sample, type Delivery, type Person } from "./sample";

const text = (value: unknown) => typeof value === "string" ? value : undefined;
const clock = (ms: number) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

/** The recording carries no review with its criteria and files: the desk shows the sample's, marked. */
const REVIEW = sample.decisions.find((d): d is Delivery => d.type === "delivery")!;
const REVIEW_KEY = `sample.review.${REVIEW.id}`;

export interface DayFrameProps {
  registry: Registry;
  messages: readonly RecordedMessage[];
  theme: string;
  onTheme: (t: string) => void;
}

/**
 * The Paper Kite day in the whole frame: the talk, the members, the tasks, what waits, the desk, the
 * queue and the bar all play from one recording. Each click goes to a fake end that records it.
 * Start again plays the day from an empty store; the draft stays.
 */
export function DayFrame({ registry, messages, theme, onTheme }: DayFrameProps) {
  const [run, setRun] = useState(0);
  const player = useMemo(() => new Player(registry, messages), [registry, messages, run]);
  useEffect(() => { player.play(); return () => player.pause(); }, [player]);
  // the app owns the draft: each edit comes back as an echo with its number, and only the newest one
  // counts, so a late echo never takes back a letter typed since
  const [draft, setDraft] = useState("");
  const seq = useRef(0);
  const edit = (value: string) => {
    setDraft(value);
    const n = ++seq.current;
    player.end.edit(value, n, (echo, at) => { if (at === seq.current) setDraft(echo); });
  };
  return <DayView key={run} player={player} again={() => setRun(r => r + 1)} theme={theme} onTheme={onTheme} draft={draft} onDraft={edit} />;
}

interface DayViewProps { player: Player; again: () => void; theme: string; onTheme: (t: string) => void; draft: string; onDraft: (v: string) => void }

function DayView({ player, again, theme, onTheme, draft, onDraft }: DayViewProps) {
  const { store, end } = player;
  const [open, setOpen] = useState<string | null>(null);
  // what was sent for the sample's review: it waits no more, and the rail says what went
  const [reviewed, setReviewed] = useState<string | null>(null);
  const waiting = useSyncExternalStore(store.onDecisions, store.waiting);
  const items: WaitItem[] = waiting.flatMap(id => {
    const a = about(store, id);
    return a ? [{ key: id, kind: a.kind, title: a.title }] : [];
  });
  if (!reviewed) items.push({ ...waitItem(REVIEW, true), key: REVIEW_KEY });
  const keys = items.map(i => i.key);
  const at = open ? keys.indexOf(open) : -1;
  const step = (by: number) => {
    if (!keys.length) return;
    setOpen(keys[at < 0 ? (by > 0 ? 0 : keys.length - 1) : (at + by + keys.length) % keys.length]);
  };
  const people = useDock(store, "dock.tray", () => tray(store));
  const placeholder = useDock(store, "dock.line", () =>text(store.node("dock.line.ed")?.props.placeholder) ?? "Write to the group");
  const nav = { at: at + 1, of: keys.length, onPrev: () => step(-1), onNext: () => step(1), onClose: () => setOpen(null), colourOf };

  return (
    <Frame
      brand={<><span className="f-grp">{sample.group}</span><span className="f-day">{sample.day}</span></>}
      crew={<Crew people={people} colourOf={colourOf} />}
      tools={<Appearance theme={theme} onTheme={onTheme} />}
      rail={<DayRail store={store} waiting={items.length} open={open} onOpen={setOpen} reviewed={reviewed} />}
      stream={<DayStream player={player} again={again} />}
      waits={<Waits items={items} open={open} onOpen={setOpen} />}
      composer={<>
        <section className="f-queue" aria-label="Messages no member has taken yet"><Tile store={store} id="dock.queue" /></section>
        <Composer value={draft} onChange={onDraft} label="Message to the group" placeholder={placeholder}
          onSend={(v) => { end.record("dock.line.ed", "send", v); onDraft(""); }}
          suggest={suggestFrom(people, sample.tasks, colourOf)} />
      </>}
      desk={open === REVIEW_KEY
        ? <Desk decision={REVIEW} sample {...nav} onAct={(action, note) => {
          end.record(REVIEW_KEY, action, note.trim() || undefined);
          setReviewed(action);
          setOpen(null);
        }} />
        : open ? <DayDesk key={open} store={store} id={open} {...nav} /> : null}
      deskKey={open ?? undefined}
      onCloseDesk={() => setOpen(null)}
      foot={<>
        <span className="f-w"><span className="f-dot" aria-hidden="true" />Recording · no connection</span>
        <span className="f-w f-segs"><Tile store={store} id="dock.line.bar.extras" /></span>
        <span className="f-sep" />
        <span className="f-w"><strong>{sample.foot.costToday}</strong> today<SampleMark /></span>
      </>}
    />
  );
}

/** The members from the recording's tray: who waits for the person or stopped says so in the tray's words. */
function tray(store: DayStore): Person[] {
  return (store.node("dock.tray")?.children ?? []).flatMap(id => {
    const card = store.node(id);
    if (!card) return [];
    const name = text(card.props.ref) ?? id;
    const state: Person["state"] = card.props.waiting === true ? "waits" : card.props.status === "stopped" ? "stopped" : "working";
    const doing = text(find(store, id, n => n.props.role === "omp.tray.call")?.props.text);
    // the role is the sample's: the tray has none
    return [{ name, role: sample.people.find(p => p.name === name)?.role ?? "", state, doing: state === "working" ? undefined : doing }];
  });
}

interface TaskOfDay { id: string; title: string; note?: string; done: boolean }

/** The tasks from the recording's task list. */
function hud(store: DayStore): TaskOfDay[] {
  const phases = store.node("dock.activity.tasks.hud")?.props.phases;
  return (Array.isArray(phases) ? phases : []).flatMap(phase => Array.isArray(phase?.items) ? phase.items : []).map(item => ({
    id: text(item?.id) ?? "",
    title: (text(item?.text) ?? "").replace(/^\d+ · /, ""),
    note: text(item?.note),
    done: item?.status === "done",
  }));
}

/** The rail: what happened while the person was away (the sample's), then the recording's tasks. */
function DayRail({ store, waiting, open, onOpen, reviewed }: { store: DayStore; waiting: number; open: string | null; onOpen: (key: string) => void; reviewed: string | null }) {
  const tasks = useDock(store, "dock.activity", () => hud(store));
  return (
    <>
      <Away s={sample} waiting={waiting} sample />
      <section className="f-tasks" aria-label="Tasks">
        <h2 className="f-rail-h"><span>Tasks</span><span>{tasks.length}</span></h2>
        {tasks.map(t => {
          // the review that waits for this task is the sample's; once answered, it opens no more
          const ours = String(REVIEW.task) === t.id;
          const review = ours && !reviewed;
          return <Row key={t.id} lead={<span className="f-muted">#{t.id}</span>} title={t.title} meta={t.note}
            metaEnd={t.done ? <Status tone="ok">finished</Status> : review ? <Status tone="wait">review for you</Status>
              : ours ? <Status tone="ok">Sent: {reviewed}</Status> : null}
            selected={review && open === REVIEW_KEY} onSelect={review ? () => onOpen(REVIEW_KEY) : undefined} />;
        })}
      </section>
    </>
  );
}

const TOAST_TONE: Record<string, Tone> = { success: "ok", error: "bad", warning: "wait" };
const TOAST_MS = 5_000;

/** The talk played at the recording's pace, then the dock's decisions, which Tern keeps over the composer. */
function DayStream({ player, again }: { player: Player; again: () => void }) {
  const { store } = player;
  const decisions = useSyncExternalStore(store.onDecisions, store.decisions);
  return <div className="f-col f-replay">
    <ReplayBar player={player} again={again} />
    <TspStream store={store} id="main" />
    {decisions.filter(id => store.node(id)?.parent === "dock").map(id => <div key={id} className="t-item" data-scroll-row=""><DecisionView store={store} id={id} /></div>)}
  </div>;
}

/** Pause, Start again, the clock, what was sent and the toasts: the clock's tick draws this bar only. */
function ReplayBar({ player, again }: { player: Player; again: () => void }) {
  const mode = useSyncExternalStore(player.subscribe, () => {
    const { at, playing } = player.state();
    return playing ? "playing" : at >= player.total ? "ended" : "paused";
  });
  const failed = useSyncExternalStore(player.subscribe, () => player.state().failed);
  return <div className="f-replay-bar" role="group" aria-label="Replay of the Paper Kite day">
    <Button size="small" variant="quiet" disabled={mode === "ended"} onClick={() => mode === "playing" ? player.pause() : player.play()}>{mode === "playing" ? "Pause" : "Play"}</Button>
    <Button size="small" variant="quiet" onClick={again}>Start again</Button>
    <ReplayClock player={player} />
    {failed ? <Status tone="bad">{failed}</Status> : null}
    <SentLog end={player.end} />
    <Toasts player={player} />
  </div>;
}

function ReplayClock({ player }: { player: Player }) {
  const display = useRef<HTMLSpanElement>(null);
  const total = clock(player.total);
  useEffect(() => {
    const mark = display.current;
    if (!mark) return;
    const update = () => { mark.textContent = `${clock(player.state().at)} / ${total}`; };
    update();
    return player.subscribe(update);
  }, [player, total]);
  return <span ref={display} className="c-mono" />;
}

function Toasts({ player }: { player: Player }) {
  const { store } = player;
  // a toast comes and goes as a whole part of the dock
  const toasts = useDock(store, "dock", () => (store.node("dock")?.children ?? []).flatMap(id => {
    const node = store.node(id);
    return node?.kind === "toast" ? [{ id, at: store.toastAt(id), text: text(node.props.text) ?? "", sub: text(node.props.sub), tone: text(node.props.tone) ?? "" }] : [];
  }));
  useSyncExternalStore(player.subscribe, () => {
    const at = player.state().at;
    let visible = 0;
    for (const t of toasts) if (at - t.at < TOAST_MS) visible++;
    return visible;
  });
  return <span className="f-toasts" role="status">
    {toasts.filter(t => player.state().at - t.at < TOAST_MS).map(t => <span key={t.id} className="f-toast">
      <Status tone={TOAST_TONE[t.tone] ?? "idle"}>{t.text}</Status>{t.sub ? <span>{t.sub}</span> : null}
    </span>)}
  </span>;
}

/** What the draft sent, newest last; nothing leaves the page. */
function SentLog({ end }: { end: FakeEnd }) {
  const log = useSyncExternalStore(end.subscribe, end.log);
  const [show, setShow] = useState(false);
  const say = (s: (typeof log)[number]) => `${s.node} · ${s.action}${s.value === undefined ? "" : ` · ${s.value}`}`;
  if (!log.length) return <span className="f-muted">Clicks go to a fake end</span>;
  return <Popover label="What the draft sent" open={show} onOpenChange={setShow}
    trigger={<button type="button" className="f-sent" aria-live="polite">Sent {log.length}: {say(log[log.length - 1])}</button>}>
    <ol className="f-sent-list">{log.map((s, i) => <li key={i}><span className="c-mono">{clock(s.at)}</span> {say(s)}</li>)}</ol>
  </Popover>;
}
