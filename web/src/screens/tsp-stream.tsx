import { useCallback, useState, useSyncExternalStore } from "react";
import type { Node } from "../engine";
import { Tile } from "./tsp-region";
import type { TspStore } from "./tsp-store";

type Draw = (id: string) => void;
const none: readonly string[] = [];

/** How the talk places a child: a settled tool call folds with its neighbours; anything else stands alone. */
const place = (node: Node | undefined) =>
  node?.kind === "tool" && node.props.name !== "collab" && node.props.status !== "ask" && node.props.status !== "running" && node.props.status !== "error" ? "fold" : "own";

/** Subscribe to a node and to each of its children: a child's status decides where it goes. */
function useLayout(store: TspStore, id: string) {
  const own = useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]);
  // a new array whenever the children change, so the subscription below follows them
  const children = useSyncExternalStore(own, () => store.node(id)?.children ?? none);
  const subscribe = useCallback((notify: () => void) => {
    const off = [id, ...children].map(child => store.subscribe(child, notify));
    return () => off.forEach(f => f());
  }, [store, id, children]);
  // a string, so a frame that changes nothing here draws nothing here
  const layout = useSyncExternalStore(subscribe, () => (store.node(id)?.children ?? []).map(child => `${child}\t${place(store.node(child))}`).join("\n"));
  return layout ? layout.split("\n").map(line => line.split("\t") as [string, "fold" | "own"]) : [];
}

const changed = (store: TspStore, id: string) => {
  const node = store.node(id);
  if (!node || node.props.targetKind !== "path" || typeof node.props.target !== "string") return undefined;
  const diff = node.children.map(child => store.node(child)).find(child => child?.kind === "diff");
  let plus = 0, minus = 0;
  if (diff) for (const hunk of Array.isArray(diff.props.hunks) ? diff.props.hunks : []) {
    for (const line of Array.isArray(hunk?.lines) ? hunk.lines : []) {
      if (typeof line !== "string") continue;
      if (line.startsWith("+")) plus++;
      else if (line.startsWith("-")) minus++;
    }
  } else if (node.props.name === "write") {
    const lines = (Array.isArray(node.props.meta) ? node.props.meta : []).map(m => /^(\d+) lines?$/.exec(String(m))).find(Boolean);
    if (!lines) return undefined;
    plus = Number(lines[1]);
  } else return undefined;
  return `${node.props.target} +${plus} −${minus}`;
};

/** The folded run's line: how many calls, and every file they changed with its counts, so a fold hides no edit. */
function FoldHead({ store, ids, open, onToggle }: { store: TspStore; ids: string[]; open: boolean; onToggle: () => void }) {
  const run = ids.join("\n");
  const subscribe = useCallback((notify: () => void) => {
    const off = run.split("\n").flatMap(id => [store.subscribe(id, notify), ...(store.node(id)?.children ?? []).map(child => store.subscribe(child, notify))]);
    return () => off.forEach(f => f());
  }, [store, run]);
  const files = useSyncExternalStore(subscribe, () => ids.map(id => changed(store, id)).filter(Boolean).join(" · "));
  return <button type="button" className="c-group-trigger t-fold" aria-expanded={open} data-state={open ? "open" : "closed"} onClick={onToggle}>
    <svg className="c-group-chevron" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 4l4 4-4 4" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" /></svg>
    <span>{ids.length} tool calls</span>
    {files ? <span className="c-group-count c-mono">{files}</span> : null}
  </button>;
}

/**
 * The talk as the design draws it: each message, card and task event in one column, and a run of
 * settled tool calls folded under one line. A running or failed call stays open in its own place and
 * splits the run around it.
 *
 * Every child stays a direct child here whatever its run, so a call that settles and joins a fold is
 * not mounted again: its focus, the output the person opened and the line being read stay. The fold
 * only hides it, and not while the person is in it.
 */
export function TspStream({ store, id, onDraw }: { store: TspStore; id: string; onDraw?: Draw }) {
  const layout = useLayout(store, id);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [kept, setKept] = useState<ReadonlySet<string>>(new Set());
  const keep = (child: string) => { if (!kept.has(child)) setKept(new Set(kept).add(child)); };

  const out = [];
  for (let i = 0; i < layout.length;) {
    let end = i;
    while (end < layout.length && layout[end][1] === "fold") end++;
    const run = layout.slice(i, end).map(([child]) => child);
    if (run.length >= 2) {
      const first = run[0];
      const shown = open.has(first);
      out.push(<FoldHead key={`fold ${first}`} store={store} ids={run} open={shown} onToggle={() => {
        const next = new Set(open);
        if (shown) next.delete(first); else next.add(first);
        setOpen(next);
        // closing the fold by hand folds what was kept open in it too
        if (shown) setKept(new Set([...kept].filter(child => !run.includes(child))));
      }} />);
      for (const child of run) out.push(<div key={child} className="t-item" data-folded={!shown || undefined} hidden={!shown && !kept.has(child)}
        onFocusCapture={() => keep(child)}><Tile store={store} id={child} onDraw={onDraw} /></div>);
      i = end;
    } else {
      // one child that stands alone, or a run of one: no fold line for a single call
      const child = layout[i][0];
      out.push(<div key={child} className="t-item" onFocusCapture={() => keep(child)}><Tile store={store} id={child} onDraw={onDraw} /></div>);
      i++;
    }
  }
  return <div className="t-stream" data-node={id}>{out}</div>;
}
