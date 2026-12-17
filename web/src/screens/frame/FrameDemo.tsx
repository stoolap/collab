import { useState } from "react";
import { Button, Choices, Composer, Member, Popover, type Suggestion } from "../../core";
import { Desk } from "./Desk";
import { Frame } from "./Frame";
import { Icon } from "./icons";
import { Crew, KIND_WORD, Rail, SampleTalk, Waits, waitItem } from "./parts";
import { arriving, sample, type Decision, type Person } from "./sample";

const THEMES = [
  { value: "system", label: "Same as the system" },
  { value: "github-light", label: "GitHub Light" },
  { value: "github-dark", label: "GitHub Dark" },
];

/** The top bar's appearance button: the theme. */
export function Appearance({ theme, onTheme }: { theme: string; onTheme: (t: string) => void }) {
  const [look, setLook] = useState(false);
  return (
    <Popover label="Appearance" open={look} onOpenChange={setLook} trigger={<button type="button" className="f-icon" aria-label="Appearance"><Icon name="look" /></button>}>
      <Choices label="Theme" choices={THEMES} value={theme} onValueChange={onTheme} />
    </Popover>
  );
}

/** The composer's "@" list from the members and "#" list from the tasks. */
export const suggestFrom = (people: Person[], tasks: { id: number | null; title: string }[], colourOf: (n: string) => number) =>
  (trigger: "@" | "#", q: string): Suggestion[] =>
    trigger === "@"
      ? people.filter((p) => p.name.startsWith(q.toLowerCase())).map((p) => ({ id: p.name, label: <Member name={p.name} colour={colourOf(p.name)} />, detail: p.role, insert: "@" + p.name }))
      : tasks.filter((t) => t.id != null && String(t.id).startsWith(q)).map((t) => ({ id: String(t.id), label: <span className="c-mono">#{t.id}</span>, detail: t.title, insert: "#" + t.id }));

export interface FrameDemoProps {
  theme: string;
  onTheme: (t: string) => void;
  /** The decision open at the start, by id. */
  desk?: number | null;
  /** What a button sends; the sample only records it. */
  onSend?: (what: string) => void;
}

/** The frame filled with the sample; DayFrame fills it from the recording. */
export function FrameDemo({ theme, onTheme, desk = null, onSend }: FrameDemoProps) {
  const [extra, setExtra] = useState<Decision[]>([]);
  const [answers, setAnswers] = useState<Record<number, string>>({});
  const [open, setOpen] = useState<number | null>(desk);
  const [draft, setDraft] = useState(sample.draft);
  const [sent, setSent] = useState<string[]>([]);

  const all = [...sample.decisions, ...extra];
  const waiting = all.filter((d) => !(d.id in answers));
  const on = waiting.find((d) => d.id === open) ?? null;
  const at = on ? waiting.indexOf(on) : -1;
  const people = sample.people;
  const colourOf = (n: string) => Math.max(0, people.findIndex((p) => p.name === n)) % 4;
  const roleOf = (n: string) => people.find((p) => p.name === n)?.role ?? "";
  const record = (what: string) => { setSent((s) => [...s, what]); onSend?.(what); };
  const step = (by: number) => { if (at >= 0) setOpen(waiting[(at + by + waiting.length) % waiting.length].id); };
  const act = (d: Decision, action: string, note: string) => {
    record(`${action} ${KIND_WORD[d.type].toLowerCase()} ${d.id}${note.trim() ? `: ${note.trim()}` : ""}`);
    setAnswers((a) => ({ ...a, [d.id]: action }));
    const rest = waiting.filter((x) => x.id !== d.id);
    setOpen(rest.length ? rest[Math.min(at, rest.length - 1)].id : null);
  };
  const suggest = suggestFrom(people, sample.tasks, colourOf);

  return (
    <Frame
      brand={<><span className="f-grp">{sample.group}</span><span className="f-day">{sample.day}</span></>}
      crew={<Crew people={people} colourOf={colourOf} />}
      tools={<Appearance theme={theme} onTheme={onTheme} />}
      rail={<Rail s={sample} waiting={waiting} onOpen={setOpen} open={on?.id ?? null} />}
      stream={<SampleTalk all={all} answers={answers} open={on?.id ?? null} onOpen={setOpen} colourOf={colourOf} roleOf={roleOf} />}
      waits={<Waits items={waiting.map((d) => waitItem(d))} open={on ? String(on.id) : null} onOpen={(key) => setOpen(Number(key))} />}
      composer={
        <Composer
          value={draft}
          onChange={setDraft}
          onSend={(v) => { record(`message: ${v}`); setDraft(""); }}
          placeholder="Write to the group"
          label="Message to the group"
          suggest={suggest}
        />
      }
      desk={on ? (
        <Desk
          key={on.id}
          decision={on}
          at={at + 1}
          of={waiting.length}
          onPrev={() => step(-1)}
          onNext={() => step(1)}
          onClose={() => setOpen(null)}
          onAct={(action, note) => act(on, action, note)}
          colourOf={colourOf}
        />
      ) : null}
      deskKey={on?.id}
      onCloseDesk={() => setOpen(null)}
      foot={
        <>
          <span className="f-w"><span className="f-dot" aria-hidden="true" />{sample.foot.connection}</span>
          <span className="f-w"><span className="c-mono">main {sample.foot.main}</span> {sample.foot.mainAt}</span>
          <span className="f-w"><strong>{sample.foot.costToday}</strong> today</span>
          <span className="f-sep" />
          {sent.length ? <span className="f-w" aria-live="polite">Sent (sample): {sent[sent.length - 1]}</span> : null}
          <Button variant="quiet" size="small" disabled={extra.length > 0} onClick={() => setExtra([arriving])}>Add a sample ask</Button>
          <span className="f-w f-lo">Last event {sample.foot.lastEvent}</span>
        </>
      }
    />
  );
}
