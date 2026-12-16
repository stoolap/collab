import { memo, type ReactNode, useCallback, useSyncExternalStore } from "react";
import { Button, Card, Code, Group, Markdown, Member, Status, type Tone } from "../core";
import { object, type Node } from "../engine";
import { actions, TspStore } from "./tsp-store";

const text = (value: unknown) => typeof value === "string" ? value : undefined;
const tones: Readonly<Record<string, Tone>> = { working: "working", running: "working", ask: "wait", done: "ok", error: "bad", failed: "bad" };
const status = (value: unknown) => typeof value === "string" && value ? <Status tone={Object.hasOwn(tones, value) ? tones[value] : "idle"}>{value}</Status> : null;

type Render = (node: Node, children: ReactNode, controls: ReactNode) => ReactNode;
interface Binding { props: readonly string[]; render: Render }
const binding = (props: readonly string[], render: Render): Binding => ({ props, render });

export const bindings: Readonly<Record<string, Binding>> = {
  avatar: binding(["key", "text"], ({ props }) => <Member name={text(props.text) ?? "?"} compact />),
  button: binding(["actions", "disabled", "key", "size", "text"], ({ props }, children, controls) => <>{controls || <Button disabled>{text(props.text) ?? "Action"}</Button>}{children}</>),
  code: binding(["key", "lang", "text"], ({ props }, children) => <><Code code={text(props.text) ?? ""} label={text(props.lang)} />{children}</>),
  col: binding(["hidden", "key", "role"], (_, children) => children),
  editor: binding(["key", "placeholder", "text"], ({ props }) => <Code code={text(props.text) || text(props.placeholder) || ""} label="Recorded draft (read only)" />),
  md: binding(["key", "role", "text"], ({ props }, children) => <><Markdown source={text(props.text) ?? ""} />{children}</>),
  message: binding(["author", "key", "status", "time"], ({ props }, children) => <section aria-label={text(props.author) ?? "Message"}>
    <header>{props.author ? <Member name={text(props.author) ?? "?"} /> : null} {text(props.time)} {status(props.status)}</header>
    {children}
  </section>),
  row: binding(["key", "role"], (_, children) => children),
  seg: binding(["key", "text", "title"], ({ props }, children) => <span title={text(props.title)}>{text(props.text)}{children}</span>),
  status: binding(["key", "role"], (_, children) => children),
  text: binding(["key", "role", "text", "title"], ({ props }, children) => <span title={text(props.title)}>{text(props.text)}{children}</span>),
  toast: binding(["key", "label", "sub", "text"], ({ props }, children) => <><Card kind={text(props.label)} title={text(props.text)}>{text(props.sub)}</Card>{children}</>),
  tool: binding(["ask", "collapsed", "collapsible", "key", "name", "role", "status", "title"], ({ props, children: ids }, children, controls) => <>
    <Card kind={text(props.name)} title={text(props.title)} end={status(props.status)} actions={controls}>
      {object(props.ask) && text(props.ask.text) ? <p>{text(props.ask.text)}</p> : null}
    </Card>
    {ids.length ? props.collapsible ? <Group summary="Tool output" defaultOpen={!props.collapsed}>{children}</Group> : children : null}
  </>),
};

export const roleBadges: Readonly<Record<string, { label: string; tone: Tone }>> = {
  "collab.for-me": { label: "For you", tone: "wait" },
  "collab.step.waits": { label: "Waiting", tone: "wait" },
};

function Controls({ store, node, choices }: { store: TspStore; node: Node; choices: ReturnType<typeof actions> }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(node.id, notify), [store, node.id]);
  const enabled = useSyncExternalStore(subscribe, () => store.canAct(node.id));
  const pending = store.pendingControls(node);
  return <>{choices.map(({ action, label }) => <Button key={action} disabled={!enabled} size={node.props.size === "sm" ? "small" : "normal"}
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
    onClick={event => store.activate(node.id, action, label, event.currentTarget, undefined, event.detail === 0)}>{label}</Button>)}
    {pending.length ? <Status tone="wait">Actions disabled: unsupported {pending.join(", ")}.</Status> : null}
  </>;
}

type Draw = (id: string) => void;
const Tile = memo(function Tile({ store, id, onDraw }: { store: TspStore; id: string; onDraw?: Draw }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]);
  const node = useSyncExternalStore(subscribe, () => store.node(id));
  if (!node) return null;
  onDraw?.(id);
  const entry = Object.hasOwn(bindings, node.kind) ? bindings[node.kind] : undefined;
  const role = text(node.props.role);
  const badge = role && Object.hasOwn(roleBadges, role) ? roleBadges[role] : undefined;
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
