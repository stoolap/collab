import { memo, type ReactNode, useCallback, useSyncExternalStore } from "react";
import { Button, Card, Choices, Code, Diff, type DiffLine, Group, Markdown, Member, Status, type Tone } from "../core";
import { object, type Node } from "../engine";
import { actions, TspStore } from "./tsp-store";
import "./tsp-stream.css";

const text = (value: unknown) => typeof value === "string" ? value : undefined;
const list = (value: unknown) => Array.isArray(value) ? value.filter((x): x is string => typeof x === "string") : [];
const tones: Readonly<Record<string, Tone>> = { working: "working", running: "working", ask: "wait", done: "ok", error: "bad", failed: "bad" };
const status = (value: unknown) => typeof value === "string" && value ? <Status tone={Object.hasOwn(tones, value) ? tones[value] : "idle"}>{value}</Status> : null;
/** A member's name without Tern's "@". */
export const who = (value: unknown) => (text(value) ?? "?").replace(/^@/, "");
/** The same member gets the same colour in every recording: the theme has four. */
export const colourOf = (name: string) => [...name].reduce((sum, c) => sum + c.codePointAt(0)!, 0) % 4;
/** Tern's spans as plain text: the web draws its own emphasis. */
const spans = (value: unknown) => Array.isArray(value) ? value.map(span => object(span) ? text(span.t) ?? "" : "").join("") : undefined;
const plain = (value: string) => value.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "");
const seconds = (ms: unknown) => typeof ms === "number" ? `${(ms / 1000).toFixed(1)} s` : undefined;

type Render = (node: Node, children: ReactNode[], controls: ReactNode) => ReactNode;
/** `role`: the binding draws the node's role itself, so the tile adds no badge for it. */
interface Binding { props: readonly string[]; render: Render; role?: true }
const binding = (props: readonly string[], render: Render, role?: true): Binding => ({ props, render, role });
/** The children but the ones named, by their node IDs. */
const without = (node: Node, children: ReactNode[], ...ids: unknown[]) => children.filter((_, i) => !ids.includes(node.children[i]));

/** What a tool's head says on its right: how it went, how long it took, its counts. */
function toolEnd({ props }: Node) {
  const failed = props.status === "error" ? `failed${typeof props.exit === "number" ? ` · exit ${props.exit}` : ""}` : undefined;
  const state = failed ? <Status tone="bad">{failed}</Status> : props.status === "running" ? <Status tone="working">running</Status> : undefined;
  const meta = [...list(props.meta), seconds(props.took)].filter(Boolean).join(" · ");
  return state || meta ? <>{meta ? <span>{meta}</span> : null}{state}</> : undefined;
}

/** A task event (claimed, finished, merged): one line in the talk, not a card; its detail folds under it. */
function taskEvent(node: Node, children: ReactNode[]) {
  const role = text(node.props.role);
  const tone: Tone = role === "collab.step.ok" ? "ok" : role === "collab.step.waits" ? "wait" : "idle";
  const line = <Status tone={tone}>{text(node.props.title)}</Status>;
  // the line itself opens its detail: an event stays one line in the talk
  return <div className="t-event">
    {children.length && node.props.collapsible ? <Group summary={line} defaultOpen={!node.props.collapsed}>{children}</Group> : <>{line}{children}</>}
  </div>;
}

/** An approval card: what it asks to act on (the plan, the command or the file), a warning if one comes with it, and its choices. */
function askCard(node: Node, children: ReactNode[], controls: ReactNode) {
  const { props } = node;
  const command = text(props.command);
  // a file, pattern or query the permission is for; a command comes in its own block below
  const target = text(props.target);
  const said = object(props.ask) ? text(props.ask.text) : undefined;
  // a command card's ask text starts with the command; what follows is a warning to read before the choice
  const warning = said && command && said.startsWith(command) ? said.slice(command.length).trim() : command ? undefined : said;
  return <Card kind={text(props.title)} end={list(props.meta).join(" · ") || undefined} actions={controls}
    title={target ? <span className="c-mono">{target}</span> : undefined}>
    {command ? <Code code={command} label="Command" /> : null}
    {warning ? <p className="t-warning">{warning}</p> : null}
    {children}
  </Card>;
}

/** A tool call: what it worked on, how it went, and its output folded unless it is running or failed. */
function toolCard(node: Node, children: ReactNode[], controls: ReactNode) {
  const { props } = node;
  const target = text(props.target) || text(props.command);
  const open = props.status === "running" || props.status === "error" || !props.collapsed;
  return <Card kind={text(props.title) ?? text(props.name)} end={toolEnd(node)} actions={controls}
    title={target ? <span className="c-mono">{target}</span> : undefined}>
    {props.status !== "ask" && text(props.note) ? <p className="t-note">{text(props.note)}</p> : null}
    {children.length ? props.collapsible ? <Group summary="Output" defaultOpen={open}>{children}</Group> : children : null}
  </Card>;
}

const diffLines = (hunks: unknown): DiffLine[] => (Array.isArray(hunks) ? hunks : []).flatMap(hunk => [
  ...(object(hunk) && text(hunk.header) ? [{ kind: "hunk" as const, text: text(hunk.header)! }] : []),
  ...list(object(hunk) ? hunk.lines : undefined).map((line): DiffLine =>
    line.startsWith("+") ? { kind: "add", text: line.slice(1) } : line.startsWith("-") ? { kind: "del", text: line.slice(1) } : { kind: "ctx", text: line.replace(/^ /, "") }),
]);

export const bindings: Readonly<Record<string, Binding>> = {
  ansi: binding(["key", "text"], ({ props }, children) => <><Code code={plain(text(props.text) ?? "")} label="Output" />{children}</>),
  avatar: binding(["key", "seed", "text"], ({ props }) => <Member name={who(props.text)} colour={colourOf(who(props.text))} compact />),
  button: binding(["actions", "disabled", "key", "size", "text", "title"], ({ props }, children, controls) => <>{controls || <Button disabled>{text(props.text) ?? "Action"}</Button>}{children}</>),
  checklist: binding(["key", "phases"], ({ props }) => <ul className="t-checklist">
    {(Array.isArray(props.phases) ? props.phases : []).flatMap(phase => object(phase) && Array.isArray(phase.items) ? phase.items : []).map((item, i) => object(item)
      ? <li key={text(item.id) ?? i}><Status tone={item.status === "active" ? "working" : item.status === "done" ? "ok" : "idle"}>{text(item.text)}</Status>{text(item.note) ? <span className="t-note">{text(item.note)}</span> : null}</li>
      : null)}
  </ul>),
  code: binding(["key", "lang", "text"], ({ props }, children) => <><Code code={text(props.text) ?? ""} label={text(props.lang)} />{children}</>),
  col: binding(["hidden", "key", "role"], (_, children) => children),
  diff: binding(["hunks", "key", "path"], ({ props }) => <Diff lines={diffLines(props.hunks)} label={`Changes in ${text(props.path) ?? "the file"}`} />),
  editor: binding(["key", "placeholder", "text"], ({ props }) => <Code code={text(props.text) || text(props.placeholder) || ""} label="Recorded draft (read only)" />),
  // Tern's icon names are its own; the web draws no icon it cannot name, and the words beside it stay
  icon: binding(["key", "name"], () => null),
  kbd: binding(["key", "keys"], ({ props }) => <kbd className="t-kbd">{list(props.keys).join("+")}</kbd>),
  // the message's status says "for you"; the badge would say it twice
  md: binding(["key", "role", "text"], ({ props }, children) => <><Markdown source={text(props.text) ?? ""} />{children}</>, true),
  message: binding(["author", "avatar", "chatPart", "continued", "key", "side", "status", "time"], message),
  questions: binding(["items", "key"], ({ props }) => <>{(Array.isArray(props.items) ? props.items : []).map((item, i) => object(item)
    ? <Choices key={text(item.id) ?? i} label={text(item.prompt) ?? "Question"} disabled
      choices={(Array.isArray(item.choices) ? item.choices : []).flatMap(c => object(c) ? [{ value: text(c.value) ?? "", label: text(c.label) ?? "", detail: text(c.detail) }] : [])} />
    : null)}</>),
  row: binding(["key", "role"], (_, children) => children),
  section: binding(["chatPart", "collapsed", "collapsible", "head", "key", "role"], ({ props }, children) =>
    <Group summary={text(props.head) ?? "Thinking"} defaultOpen={!props.collapsed}>{children}</Group>, true),
  seg: binding(["key", "spans", "text", "title"], ({ props }, children) => <span title={text(props.title)}>{text(props.text) ?? spans(props.spans)}{children}</span>),
  status: binding(["key", "role"], (_, children) => children),
  text: binding(["chatPart", "key", "role", "spans", "text", "title"], ({ props }, children) => props.chatPart === "notice"
    ? <p className="t-notice">{text(props.text) ?? spans(props.spans)}{children}</p>
    : <span title={text(props.title)}>{text(props.text) ?? spans(props.spans)}{children}</span>),
  toast: binding(["key", "label", "sub", "text"], ({ props }, children) => <><Card kind={text(props.label)} title={text(props.text)}>{text(props.sub)}</Card>{children}</>),
  tool: binding(["ask", "collapsed", "collapsible", "command", "confirm", "exit", "key", "meta", "name", "note", "role", "status", "target", "targetKind", "title", "took"],
    (node, children, controls) => node.props.name === "collab" && !object(node.props.ask) ? taskEvent(node, children)
      : object(node.props.ask) && node.props.status === "ask" ? askCard(node, children, controls) : toolCard(node, children, controls), true),
};

/** A message: the member's square, name and time on one line, then what they said and its cards in one column. */
function message(node: Node, children: ReactNode[]) {
  const { props } = node;
  const name = who(props.author);
  const time = text(props.time);
  return <article className="t-turn" aria-label={`${name}${time ? `, ${time}` : ""}`} data-side={text(props.side)}>
    {props.continued === true ? null : <header className="t-turn-hd">
      <Member name={name} colour={colourOf(name)} />{time ? <time>{time}</time> : null}
      {text(props.status) ? <Status tone="wait">{text(props.status)}</Status> : null}
    </header>}
    <div className="t-turn-body">{without(node, children, props.avatar)}</div>
  </article>;
}

export const roleBadges: Readonly<Record<string, { label: string; tone: Tone }>> = {
  "collab.for-me": { label: "For you", tone: "wait" },
  "collab.step.ok": { label: "Done", tone: "ok" },
  "collab.step.waits": { label: "Waiting", tone: "wait" },
};

function Controls({ store, node, choices }: { store: TspStore; node: Node; choices: ReturnType<typeof actions> }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(node.id, notify), [store, node.id]);
  const enabled = useSyncExternalStore(subscribe, () => store.canAct(node.id));
  const sent = useSyncExternalStore(subscribe, () => store.sent(node.id));
  const pending = store.pendingControls(node);
  const variant = node.props.variant === "quiet" || node.props.variant === "primary" ? node.props.variant : undefined;
  const title = text(node.props.title);
  // Tern draws an icon for a button without text; the web names it by its title's first words ("Steer: …")
  const shown = (label: string) => label || title?.split(":")[0];
  return <>{choices.map(({ action, label }) => <Button key={action} disabled={!enabled} size={node.props.size === "sm" ? "small" : "normal"}
    variant={variant} title={title} aria-label={label ? undefined : title}
    onPointerDown={event => { if (event.button === 0) store.press(node.id, action, label, event.currentTarget); }}
    onPointerCancel={event => store.cancel(event.currentTarget)}
    onBlur={event => store.cancel(event.currentTarget)}
    onKeyDown={event => {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      if (!event.repeat) store.press(node.id, action, label, event.currentTarget, event.key);
    }}
    onKeyUp={event => {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      store.activate(node.id, action, label, event.currentTarget, event.key);
    }}
    onClick={event => store.activate(node.id, action, label, event.currentTarget, undefined, event.detail === 0)}>{shown(label)}</Button>)}
    {sent ? <Status tone="ok">{sent}</Status> : null}
    {pending.length ? <Status tone="wait">Actions disabled: unsupported {pending.join(", ")}.</Status> : null}
  </>;
}

type Draw = (id: string) => void;
export const Tile = memo(function Tile({ store, id, onDraw }: { store: TspStore; id: string; onDraw?: Draw }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]);
  const node = useSyncExternalStore(subscribe, () => store.node(id));
  if (!node) return null;
  onDraw?.(id);
  const entry = Object.hasOwn(bindings, node.kind) ? bindings[node.kind] : undefined;
  const role = text(node.props.role);
  const badge = role && !entry?.role && Object.hasOwn(roleBadges, role) ? roleBadges[role] : undefined;
  const warnings = store.warnings(node);
  const children = node.children.map(child => <Tile key={child} store={store} id={child} onDraw={onDraw} />);
  const choices = actions(node);
  const controls = choices.length ? <Controls store={store} node={node} choices={choices} /> : null;
  return <div data-node={id} data-kind={node.kind} hidden={node.props.hidden === true}>
    {!entry ? <Status tone="wait">{Object.hasOwn(store.registry.pending.kinds, node.kind) ? "Not yet rendered" : "Unknown kind"}: {node.kind}</Status> : null}
    {entry && warnings.length ? <Status tone="wait">{warnings.join(" · ")}</Status> : null}
    {badge ? <Status tone={badge.tone}>{badge.label}</Status> : null}
    {entry ? entry.render(node, children, controls) : children}
  </div>;
});

/** Bind a single region by its TSP ID. Omit the ID only when showing a whole surface. */
export function TspRegion({ store, id, onDraw }: { store: TspStore; id?: string; onDraw?: Draw }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe("", notify), [store]);
  const roots = useSyncExternalStore(subscribe, store.roots);
  const error = useSyncExternalStore(subscribe, store.error);
  return <>{error ? <Status tone="bad">Surface out of date: {error}</Status> : null}
    {(id ? [id] : roots).map(root => <Tile key={root} id={root} store={store} onDraw={onDraw} />)}
  </>;
}
