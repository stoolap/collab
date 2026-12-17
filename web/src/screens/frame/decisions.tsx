import { useCallback, useMemo, useRef, useSyncExternalStore } from "react";
import { Button, Choices, Markdown, Status } from "../../core";
import { object, type Node } from "../../engine";
import { Tile, who } from "../tsp-region";
import { actions } from "../tsp-store";
import type { DayStore } from "./day";
import { DeskShell } from "./Desk";
import { Icon, type IconName } from "./icons";

const text = (value: unknown) => typeof value === "string" ? value : undefined;

/** The first node under `id`, itself included, that passes `test`. */
export function find(store: DayStore, id: string, test: (node: Node) => boolean): Node | undefined {
  const node = store.node(id);
  if (!node) return undefined;
  if (test(node)) return node;
  for (const child of node.children) {
    const found = find(store, child, test);
    if (found) return found;
  }
  return undefined;
}

/** Reads a part of the dock ("dock.tray") again when a frame changes it; it draws again only when what it read changed. */
export function useDock<T>(store: DayStore, key: string, read: () => T): T {
  const subscribe = useCallback((notify: () => void) => store.onDock(key, notify), [store, key]);
  const json = useSyncExternalStore(subscribe, () => JSON.stringify(read()));
  return useMemo(() => JSON.parse(json) as T, [json]);
}

export function useNode(store: DayStore, id: string) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]);
  return useSyncExternalStore(subscribe, () => store.node(id));
}

/** A decision as the page names it. `body`: the plan's text, a node of its own beside the card. */
export interface About { kind: string; icon: IconName; title: string; by?: string; when?: string; body?: string }

export function about(store: DayStore, id: string): About | undefined {
  const node = store.node(id);
  if (!node) return undefined;
  if (node.kind === "tool") {
    if (node.props.name === "plan") {
      let message = store.node(node.parent);
      while (message && message.kind !== "message") message = store.node(message.parent);
      const md = message ? find(store, message.id, n => n.kind === "md") : undefined;
      const [title, ...body] = (text(md?.props.text) ?? text(node.props.title) ?? "Plan").split("\n");
      return { kind: "Plan", icon: "plan", title, by: message ? who(message.props.author) : undefined, when: text(message?.props.time), body: body.join("\n").trimStart() };
    }
    const meta = Array.isArray(node.props.meta) ? node.props.meta : [];
    return { kind: "Permission", icon: "lock", title: text(node.props.command) || text(node.props.target) || text(node.props.title) || "Permission", by: text(meta[0]) ? who(meta[0]) : undefined };
  }
  const tag = text(find(store, id, n => n.props.role === "collab.choice.tag")?.props.text) ?? "";
  const questions = find(store, id, n => n.kind === "questions");
  const first = Array.isArray(questions?.props.items) ? questions.props.items.find(object) : undefined;
  const poll = /^poll/i.test(tag);
  return { kind: poll ? "Poll" : "Question", icon: poll ? "plan" : "clock", title: text(first?.prompt) ?? tag, by: /^@(\S+)/.exec(tag)?.[1] };
}

const OFF = "Off as recorded: collab turns it on after a pick, and this draft has no collab to do it.";

/** A question's or a poll's choices: a pick goes to the fake end at once; a question's submit sends the answers and closes it. */
function Questions({ store, decision, node }: { store: DayStore; decision: string; node: Node }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(node.id, notify), [store, node.id]);
  const picked = useSyncExternalStore(subscribe, () => store.picked(decision));
  const sent = useSyncExternalStore(subscribe, () => store.sent(decision));
  const items = (Array.isArray(node.props.items) ? node.props.items : []).filter(object).map((item, i) => ({
    id: text(item.id) ?? String(i),
    prompt: text(item.prompt) ?? "Question",
    choices: (Array.isArray(item.choices) ? item.choices : []).filter(object).map(c => ({ value: text(c.value) ?? "", label: text(c.label) ?? "", detail: text(c.detail) })),
  }));
  const labelOf = (item: (typeof items)[number], value: string) => item.choices.find(c => c.value === value)?.label ?? value;
  const submit = text(node.props.submit);
  const all = items.every(item => picked[item.id] !== undefined);
  return <>
    {items.map(item => <Choices key={item.id} label={item.prompt} choices={item.choices} value={picked[item.id] ?? ""} disabled={!!sent}
      onValueChange={value => store.pick(decision, node.id, item.id, value)} />)}
    {submit ? <div className="f-acts">
      <Button variant="primary" disabled={!!sent || !all} onClick={() => store.submit(decision, node.id,
        items.map(item => `${item.id}=${picked[item.id]}`).join(" "), items.map(item => labelOf(item, picked[item.id])).join(", "))}>{submit}</Button>
      {!all && !sent ? <span className="f-muted">Pick an answer first.</span> : null}
    </div> : null}
  </>;
}

/** One part of collab's question or poll: the choices answer here; a button the recording keeps off says why. */
function Part({ store, decision, id }: { store: DayStore; decision: string; id: string }) {
  const node = useNode(store, id);
  if (!node) return null;
  if (node.kind === "questions") return <Questions store={store} decision={decision} node={node} />;
  if (node.kind === "editor") {
    return <div className="f-choice-col">
      <textarea className="f-field" rows={2} readOnly value={text(node.props.text) ?? ""} placeholder={text(node.props.placeholder)} aria-label="Why (read only)" />
      <span className="f-muted">{OFF}</span>
    </div>;
  }
  if (node.kind === "button" && node.props.disabled === true) {
    return <span className="f-choice-row"><Tile store={store} id={id} /><span className="f-muted">{OFF}</span></span>;
  }
  if (node.kind === "col" || node.kind === "row") {
    return <div className={node.kind === "row" ? "f-choice-row" : "f-choice-col"}>
      {node.children.map(child => <Part key={child} store={store} decision={decision} id={child} />)}
    </div>;
  }
  return <Tile store={store} id={id} />;
}

function useSent(store: DayStore, id: string) {
  return useSyncExternalStore(useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]), () => store.sent(id));
}

/** A decision as the talk and the desk draw it: an approval card, or collab's question or poll, answerable. */
export function DecisionView({ store, id }: { store: DayStore; id: string }) {
  const node = useNode(store, id);
  const sent = useSent(store, id);
  if (!node) return null;
  if (node.kind === "tool") return <Tile store={store} id={id} />;
  return <div className="f-choice" data-node={id}>
    {sent ? <Status tone="ok">{sent}</Status> : null}
    <Part store={store} decision={id} id={id} />
  </div>;
}

/** What the desk keeps of a decision, so it still says what it was once the recording closes it. */
interface Kept { about: About; labels: string[]; sent?: string }

/** A decision of the recording on the desk. Closed by the recording, it stays here and says so; its buttons go off. */
export function DayDesk({ store, id, at, of, onPrev, onNext, onClose, colourOf }: {
  store: DayStore; id: string; at: number; of: number; onPrev: () => void; onNext: () => void; onClose: () => void; colourOf: (n: string) => number;
}) {
  const node = useNode(store, id);
  const sent = useSent(store, id);
  const kept = useRef<Kept | undefined>(undefined);
  const now = node ? about(store, id) : undefined;
  if (node && now) {
    const buttons: string[] = [];
    const walk = (n: Node | undefined) => {
      if (!n) return;
      buttons.push(...actions(n).map(a => a.label || text(n.props.title)?.split(":")[0] || a.action));
      n.children.forEach(child => walk(store.node(child)));
    };
    walk(node);
    kept.current = { about: now, labels: buttons, sent };
  }
  const k = kept.current;
  if (!k) return null;
  const body = node ? <>
    {k.about.body ? <Markdown source={k.about.body} /> : null}
    <DecisionView store={store} id={id} />
  </> : <div className="f-closed">
    <Status tone="idle">Closed in the recording: it waits for no answer now.</Status>
    {k.sent ? <Status tone="ok">{k.sent}</Status> : null}
    <div className="f-acts">{k.labels.map(label => <Button key={label} disabled>{label}</Button>)}</div>
  </div>;
  return <DeskShell kind={<><Icon name={k.about.icon} />{k.about.kind}</>} at={at} of={of} onPrev={onPrev} onNext={onNext} onClose={onClose}
    title={k.about.title} by={k.about.by} when={k.about.when} colourOf={colourOf} body={body} />;
}
