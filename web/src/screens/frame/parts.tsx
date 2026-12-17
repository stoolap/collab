import { Fragment, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { Button, Card, Member, Popover, Row, Status, Steps, type Tone } from "../../core";
import "../tsp-stream.css";
import type { Decision, Person, Sample, TaskLine } from "./sample";

export const KIND_WORD: Record<Decision["type"], string> = { delivery: "Review", plan: "Plan", permission: "Permission" };
/** A sample decision as what waits. */
export const waitItem = (d: Decision, sample?: boolean): WaitItem => ({ key: String(d.id), kind: KIND_WORD[d.type], title: d.title, sample });
const TONE: Record<Person["state"], Tone> = { working: "working", waits: "wait", stopped: "bad", idle: "idle" };
const SAID: Record<Person["state"], string> = { working: "working", waits: "waits for you", stopped: "stopped", idle: "idle" };

/** The members in the top bar: a calm or working member is its square; who waits or stopped shows its name and why. */
export function Crew({ people, colourOf }: { people: Person[]; colourOf: (name: string) => number }) {
  const loud = (p: Person) => p.state === "waits" || p.state === "stopped";
  const stopped = people.filter((p) => p.state === "stopped").length;
  return (
    <>
    {/* narrow: one line in place of the list */}
    <span className="f-crew-sum">{people.length} members{stopped ? <> · <strong>{stopped} stopped</strong></> : null}</span>
    <ul className="f-crew" aria-label="Members">
      {people.map((p) => (
        <li key={p.name} data-loud={loud(p) || undefined} title={`${p.name} · ${p.role} · ${p.doing ?? SAID[p.state]}`}>
          <Member name={p.name} colour={colourOf(p.name)} compact={!loud(p)} />
          {loud(p) ? <Status tone={TONE[p.state]}>{p.doing ?? SAID[p.state]}</Status> : <span className="c-sr">{p.doing ?? SAID[p.state]}</span>}
          {p.state === "working" ? <span className="f-dot" aria-hidden="true" /> : null}
        </li>
      ))}
    </ul>
    </>
  );
}

/** Marks what the draft draws from its sample, not from the recording. */
export const SampleMark = () => <span className="f-sample">Sample</span>;

/** What happened while the person was away. */
export function Away({ s, waiting, sample }: { s: Sample; waiting: number; sample?: boolean }) {
  const ids = (xs: number[]) => xs.map((x) => <span key={x} className="f-task">#{x}</span>);
  return (
    <section className="f-away" aria-label="While you were away">
      <div className="f-away-hd"><span><strong>While you were away</strong>{sample ? <SampleMark /> : null}</span><span className="f-muted">{s.away.from}–{s.away.to}</span></div>
      <dl>
        <dt>Finished</dt><dd>{ids(s.away.finished)}</dd>
        <dt>Merged</dt><dd>{ids(s.away.merged)}</dd>
        <dt>Stopped</dt><dd>{s.away.stopped.map((n) => <span key={n}>{n}</span>)}</dd>
        <dt>For you</dt><dd>{waiting} waiting</dd>
      </dl>
    </section>
  );
}

/** The rail: what happened while the person was away, then each task on its steps. */
export function Rail({ s, waiting, onOpen, open }: { s: Sample; waiting: Decision[]; onOpen: (id: number) => void; open: number | null }) {
  return (
    <>
      <Away s={s} waiting={waiting.length} />
      <section className="f-tasks" aria-label="Tasks">
        <h2 className="f-rail-h"><span>Tasks</span><span>{s.tasks.filter((t) => t.id != null).length}</span></h2>
        {s.tasks.map((t, i) => <TaskRow key={i} t={t} waiting={waiting} onOpen={onOpen} open={open} />)}
      </section>
    </>
  );
}

function TaskRow({ t, waiting, onOpen, open }: { t: TaskLine; waiting: Decision[]; onOpen: (id: number) => void; open: number | null }) {
  const at = t.steps.findIndex((x) => x === "now" || x === "you" || x === "bad");
  const step = at < 0 ? `step ${t.steps.length} of ${t.steps.length}` : `step ${at + 1} of ${t.steps.length}`;
  // the decision this task waits on, if one does
  const d = waiting.find((x) => (t.kind === "Plan" ? x.type === "plan" && x.title === t.title : x.type === "delivery" && x.task === t.id));
  return (
    <Row
      lead={t.id != null ? <span className="f-muted">#{t.id}</span> : <span className="f-muted">{t.kind}</span>}
      title={t.title}
      body={<Steps steps={t.steps} label={`${t.state}, ${step}`} />}
      meta={t.state}
      metaEnd={t.forYou ? <Status tone="wait">{t.forYou} for you</Status> : null}
      selected={d != null && d.id === open}
      onSelect={d ? () => onOpen(d.id) : undefined}
    />
  );
}

/** One thing that waits for the person, by the key the desk opens it with. */
export interface WaitItem { key: string; kind: string; title: string; sample?: boolean }

/**
 * What waits for the person: one button each, the one on the desk marked. The strip holds one line:
 * what does not fit whole goes behind a "+N" button, never cut in half.
 */
export function Waits({ items, open, onOpen }: { items: WaitItem[]; open: string | null; onOpen: (key: string) => void }) {
  const list = useRef<HTMLUListElement>(null);
  const [hidden, setHidden] = useState(0);
  const [more, setMore] = useState(false);
  // the list wraps; an item on a line below the first is out of sight
  useLayoutEffect(() => {
    const ul = list.current;
    if (!ul) return;
    const count = () => {
      const lis = [...ul.children] as HTMLElement[];
      const top = lis[0]?.offsetTop ?? 0;
      setHidden(lis.filter((li) => li.offsetTop > top).length);
    };
    count();
    const watch = new ResizeObserver(count);
    watch.observe(ul);
    return () => watch.disconnect();
  }, [items]);
  const shown = items.length - hidden;
  // an item that held the focus went out of sight: +N, which now holds it, takes the focus
  const moreRef = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    const at = document.activeElement;
    if (at && list.current?.contains(at) && at.closest("[inert]")) moreRef.current?.focus();
  }, [hidden]);
  const item = (d: WaitItem, then?: () => void) => (
    <button type="button" aria-current={d.key === open || undefined} onClick={() => { then?.(); onOpen(d.key); }}>
      <span className="f-muted">{d.kind}</span>{" "}<span className="f-wait-title">{d.title}</span>{d.sample ? <SampleMark /> : null}
    </button>
  );
  return (
    <div className="f-waits-in" role="group" aria-label="What waits for you">
      <span className="f-wlbl"><span className="f-n">{items.length}</span> for you</span>
      {items.length === 0 ? <span className="f-muted">Nothing waits for you.</span> : null}
      <ul ref={list}>
        {items.map((d, i) => <li key={d.key} inert={i >= shown || undefined}>{item(d)}</li>)}
      </ul>
      {hidden ? (
        <Popover label="More that waits for you" open={more} onOpenChange={setMore}
          trigger={<button ref={moreRef} type="button" className="f-more" aria-label={`${hidden} more waiting`}>+{hidden}</button>}>
          <ul className="f-more-list">{items.slice(shown).map((d) => <li key={d.key}>{item(d, () => setMore(false))}</li>)}</ul>
        </Popover>
      ) : null}
    </div>
  );
}

function Turn({ who, role, at, colour, children }: { who: string; role?: string; at: string; colour: number; children: ReactNode }) {
  return (
    <article className="t-turn">
      <div className="t-turn-hd"><Member name={who} role={role} colour={colour} /><time>{at}</time></div>
      <div className="t-turn-body">{children}</div>
    </article>
  );
}

/** The sample talk. 1971's replay of a real recording takes this place. */
export function SampleTalk({ all, answers, open, onOpen, colourOf, roleOf }: { all: Decision[]; answers: Record<number, string>; open: number | null; onOpen: (id: number) => void; colourOf: (n: string) => number; roleOf: (n: string) => string }) {
  const card = (d: Decision) => (
    <Card
      kind={KIND_WORD[d.type]}
      end={answers[d.id] ?? (d.id === open ? "on the desk" : "waits for you")}
      title={d.title}
      current={d.id === open}
      answered={d.id in answers}
      actions={d.id in answers ? null : <Button onClick={() => onOpen(d.id)}>Open on the desk</Button>}
    >
      {d.type === "permission" ? <span className="c-mono">{d.target}</span> : null}
    </Card>
  );
  const turn = (who: string, at: string, body: ReactNode) => <Turn who={who} role={roleOf(who)} at={at} colour={colourOf(who)}>{body}</Turn>;
  const say = (text: string) => <p className="f-say">{text}</p>;
  const FIXED = [127, 43, 131];
  const at = (id: number, body: (x: Decision) => ReactNode) => { const x = all.find((y) => y.id === id); return x ? body(x) : null; };
  return (
    <div className="f-col">
      {turn("moss", "09:00", say("I split the export and queue so neither depends on the other."))}
      {turn("cedar", "09:04", say("I am checking header order against the saved fixture. The fixture is enough."))}
      <p className="f-sys"><Status tone="ok">merged</Status> #41 Keep the export headers stable · demo-41</p>
      {at(127, (x) => turn("moss", "09:06", card(x)))}
      {at(43, (x) => turn("finch", "09:13", <>{say("The test and screenshot are ready. The final decision is yours.")}{card(x)}</>))}
      <p className="f-sys"><Status tone="bad">stopped</Status> pebble: Fixture checksum does not match. The offline queue was not changed.</p>
      {at(131, (x) => turn("cedar", "09:14", card(x)))}
      {turn("moss", "09:15", say("One caution: the queue test checks the order within one batch, not the order across reconnects. If the comparison uses the short fixture it will look complete even though the reconnect case did not run. The simplest way to avoid that confusion is to name the fixture in the delivery note, then show the two batches in the evidence."))}
      {all.filter((x) => !FIXED.includes(x.id)).map((x) => <Fragment key={x.id}>{turn(x.by, x.at, card(x))}</Fragment>)}
    </div>
  );
}
