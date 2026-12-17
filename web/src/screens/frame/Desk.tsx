import { useId, useRef, useState, type ReactNode } from "react";
import { Button, Code, Diff, Markdown, Member } from "../../core";
import type { Decision, Delivery } from "./sample";
import { Icon } from "./icons";
import { SampleMark } from "./parts";

const KIND: Record<Decision["type"], { label: string; icon: "clock" | "plan" | "lock"; go: string; no: string; why?: string; goNote: string }> = {
  delivery: { label: "Review · your decision", icon: "clock", go: "Approve", no: "Send back", why: "Why it goes back (needed to send back)", goNote: "Approve merges the branch." },
  plan: { label: "Plan · your approval", icon: "plan", go: "Approve", no: "Send back", why: "What to change (needed to send back)", goNote: "Approve starts the work." },
  permission: { label: "Permission · your answer", icon: "lock", go: "Allow once", no: "Deny", goNote: "Allow once runs this command one time." },
};

export interface DeskProps {
  decision: Decision;
  /** Its place among what waits: 1-based, and how many wait. */
  at: number;
  of: number;
  onPrev: () => void;
  onNext: () => void;
  onClose: () => void;
  onAct: (action: string, note: string) => void;
  colourOf: (name: string) => number;
  /** Drawn from the sample, not the recording: the desk says so. */
  sample?: boolean;
}

function Section({ title, extra, children }: { title: string; extra?: ReactNode; children: ReactNode }) {
  return (
    <section className="f-sec">
      <h3>{title}{extra ? <span className="f-muted">{extra}</span> : null}</h3>
      {children}
    </section>
  );
}

function DeliveryBody({ d }: { d: Delivery }) {
  const [file, setFile] = useState(0);
  const checked = d.criteria.filter((c) => c.checked).length;
  const f = d.files[file];
  return (
    <>
      <Section title="What it had to do" extra={`${checked} of ${d.criteria.length} checked by ${d.reviewer}`}>
        <ul className="f-crit">
          {d.criteria.map((c, i) => (
            <li key={i} data-checked={c.checked ? true : undefined}>
              <Icon name={c.checked ? "check" : "clock"} label={c.checked ? "Checked" : "Not checked"} />
              <div>
                <div>{c.text}</div>
                <div className="f-ev">{c.checked ? `${d.reviewer} checked: ${c.checked}` : <strong>No review checks this. Check it yourself before you approve.</strong>}</div>
              </div>
            </li>
          ))}
        </ul>
      </Section>
      <Section title="Owner's note"><p>{d.note}</p></Section>
      {d.outside ? <Section title="Outside the task"><p className="f-scope"><strong>{d.reviewer}:</strong> {d.outside}</p></Section> : null}
      <Section title="Changed files" extra={String(d.files.length)}>
        <div className="f-files">
          <div className="f-tabs" role="group" aria-label="Changed files">
            {d.files.map((x, i) => (
              <button key={x.path} type="button" aria-pressed={i === file} onClick={() => setFile(i)}>
                <span className="f-fs" data-state={x.state} title={x.state}>{x.state[0].toUpperCase()}</span>
                <span className="c-mono">{x.path}</span>
                <span className="c-sr">, {x.state}</span>
              </button>
            ))}
          </div>
          {f ? <Diff lines={f.lines} label={`Changes in ${f.path}`} /> : null}
        </div>
      </Section>
    </>
  );
}

export interface DeskShellProps {
  /** The kind's icon and words, over the title. */
  kind: ReactNode;
  /** Its place among what waits (1-based; 0 when it waits no more), and how many wait. */
  at: number;
  of: number;
  onPrev: () => void;
  onNext: () => void;
  onClose: () => void;
  title: string;
  by?: string;
  when?: string;
  task?: number | string;
  colourOf: (name: string) => number;
  body: ReactNode;
  foot?: ReactNode;
}

/** The desk around one decision: its kind, where it is among what waits, who asks, the body and the buttons. */
export function DeskShell({ kind, at, of, onPrev, onNext, onClose, title, by, when, task, colourOf, body, foot }: DeskShellProps) {
  const titleId = useId();
  return (
    <section className="f-desk-in" aria-labelledby={titleId}>
      <div className="f-dh">
        <div className="f-dh-row">
          <Button variant="quiet" size="small" className="f-back" onClick={onClose}><Icon name="left" />Talk</Button>
          <span className="f-kind">{kind}</span>
          <span className="f-nav">
            <span>{at ? `${at} of ${of} waiting` : `${of} waiting`}</span>
            <Button variant="quiet" size="small" aria-label="Previous waiting" disabled={of < (at ? 2 : 1)} onClick={onPrev}><Icon name="left" /></Button>
            <Button variant="quiet" size="small" aria-label="Next waiting" disabled={of < (at ? 2 : 1)} onClick={onNext}><Icon name="right" /></Button>
            <Button variant="quiet" size="small" className="f-x" aria-label="Close the desk" onClick={onClose}><Icon name="x" /></Button>
          </span>
        </div>
        <h2 id={titleId} tabIndex={-1} data-desk-start>{title}</h2>
        {by || when ? <div className="f-by">{by ? <Member name={by} colour={colourOf(by)} /> : null}{when ? <span>{when}</span> : null}{task ? <span className="f-task">#{task}</span> : null}</div> : null}
      </div>
      <div className="f-db" tabIndex={0} aria-label={`${title}: details`}>{body}</div>
      {foot ? <div className="f-df">{foot}</div> : null}
    </section>
  );
}

/** One decision, whole: what was asked, what was done, who checked what, and the buttons. */
export function Desk({ decision: d, at, of, onPrev, onNext, onClose, onAct, colourOf, sample }: DeskProps) {
  const k = KIND[d.type];
  const [note, setNote] = useState("");
  const [missing, setMissing] = useState(false);
  const noteRef = useRef<HTMLTextAreaElement>(null);
  const errId = useId();
  const no = () => {
    if (k.why && !note.trim()) { setMissing(true); noteRef.current?.focus(); return; }
    onAct(k.no, note);
  };
  return (
    <DeskShell
      kind={<><Icon name={k.icon} />{k.label}{sample ? <SampleMark /> : null}</>}
      at={at} of={of} onPrev={onPrev} onNext={onNext} onClose={onClose}
      title={d.title} by={d.by} when={d.at} task={d.task} colourOf={colourOf}
      body={<>
        {d.type === "delivery" ? <DeliveryBody d={d} /> : null}
        {d.type === "plan" ? <Markdown source={d.body} /> : null}
        {d.type === "permission" ? (
          <>
            <Section title="Command"><Code code={d.target} /></Section>
            <Section title="Why"><p>{d.reason}</p></Section>
          </>
        ) : null}
      </>}
      foot={<>
        {k.why ? (
          <>
            <textarea
              ref={noteRef}
              className="f-field"
              rows={2}
              value={note}
              placeholder={k.why}
              aria-label={k.why}
              aria-invalid={missing || undefined}
              aria-describedby={missing ? errId : undefined}
              onChange={(ev) => { setNote(ev.target.value); setMissing(false); }}
            />
            {missing ? <div id={errId} className="f-err" role="alert">Write why it goes back first.</div> : null}
          </>
        ) : null}
        <div className="f-acts">
          <Button variant="primary" onClick={() => onAct(k.go, note)}>{k.go}</Button>
          <Button onClick={no}>{k.no}</Button>
          <span className="f-muted">{k.goNote}</span>
        </div>
      </>}
    />
  );
}
