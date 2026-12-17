import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import type { Node } from "../engine";
import { Tile } from "./tsp-region";
import type { TspStore } from "./tsp-store";

type Draw = (id: string) => void;
const none: readonly string[] = [];

/** How the talk places a child: a settled tool call folds with its neighbours; anything else stands alone. */
const place = (node: Node | undefined) =>
  node?.kind === "tool" && node.props.name !== "collab" && node.props.status !== "ask" && node.props.status !== "running" && node.props.status !== "error" ? "fold" : "own";

/**
 * Subscribe to a node and to each of its children: a child's status decides where it goes.
 * `before` runs on each change before React draws it, while the page still shows the old layout.
 */
function useLayout(store: TspStore, id: string, before: () => void) {
  const own = useCallback((notify: () => void) => store.subscribe(id, notify), [store, id]);
  // a new array whenever the children change, so the subscription below follows them
  const children = useSyncExternalStore(own, () => store.node(id)?.children ?? none);
  // each child's place as last drawn: a child's change that keeps its place costs one check, not a new layout
  const places = useRef(new Map<string, string>());
  const subscribe = useCallback((notify: () => void) => {
    const changed = () => { before(); notify(); };
    const off = [store.subscribe(id, changed), ...children.map(child => store.subscribe(child, () => {
      if (place(store.node(child)) !== places.current.get(child)) changed();
    }))];
    return () => off.forEach(f => f());
  }, [store, id, children, before]);
  const snapshot = useRef({ children: none, layout: "" });
  // a string, so a frame that changes nothing here draws nothing here
  const layout = useSyncExternalStore(subscribe, () => {
    const now = store.node(id)?.children ?? none;
    const marks = now.map(child => place(store.node(child)));
    if (now === snapshot.current.children && marks.every((mark, i) => mark === places.current.get(now[i]))) return snapshot.current.layout;
    places.current = new Map(now.map((child, i) => [child, marks[i]]));
    snapshot.current = { children: now, layout: now.map((child, i) => `${child}\t${marks[i]}`).join("\n") };
    return snapshot.current.layout;
  });
  return { layout, items: layout ? layout.split("\n").map(line => line.split("\t") as [string, "fold" | "own"]) : [] };
}

/** The talk's item that holds a point of the page, if the point is in this talk. */
function itemOf(point: globalThis.Node | null | undefined, root: HTMLElement | null) {
  const item = (point instanceof Element ? point : point?.parentElement)?.closest<HTMLElement>(".t-item");
  return item && root?.contains(item) ? item : undefined;
}

/** The talk's item the person is in: the one holding their selected text, else their focus. */
function reading(root: HTMLElement | null) {
  const selection = document.getSelection();
  return itemOf(selection && !selection.isCollapsed ? selection.anchorNode : document.activeElement, root);
}

/** The nearest box that scrolls the talk. */
function scroller(element: HTMLElement) {
  for (let box = element.parentElement; box; box = box.parentElement) {
    if (box.scrollHeight > box.clientHeight && /auto|scroll/.test(getComputedStyle(box).overflowY)) return box;
  }
  return document.scrollingElement;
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
 * only hides it, and not while the person's focus or selected text is in it.
 */
export function TspStream({ store, id, onDraw }: { store: TspStore; id: string; onDraw?: Draw }) {
  const root = useRef<HTMLDivElement>(null);
  // where the item the person is in stood before a change, so a fold above it does not move the line they read;
  // measured only while their focus or selection is in the talk
  const anchor = useRef<{ item: HTMLElement; top: number }>(undefined);
  const mark = useCallback(() => {
    const item = reading(root.current);
    anchor.current = item && { item, top: item.getBoundingClientRect().top };
  }, []);
  const { layout: drawn, items: layout } = useLayout(store, id, mark);
  const last = useRef(drawn);
  useLayoutEffect(() => {
    const was = anchor.current;
    anchor.current = undefined;
    if (last.current === drawn) return;
    last.current = drawn;
    if (!was?.item.isConnected) return;
    const moved = was.item.getBoundingClientRect().top - was.top;
    const box = moved ? scroller(was.item) : null;
    if (box) box.scrollTop += moved;
  });
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [kept, setKept] = useState<ReadonlySet<string>>(new Set());
  const keep = useCallback((child: string) => setKept(now => now.has(child) ? now : new Set(now).add(child)), []);
  // text the person selected keeps its card in view too, as focus does: a fold must not take a selection away
  useEffect(() => {
    const selected = () => {
      const selection = document.getSelection();
      if (!selection || selection.isCollapsed) return;
      for (const end of [selection.anchorNode, selection.focusNode]) {
        const item = itemOf(end, root.current);
        if (item) keep(item.dataset.child!);
      }
    };
    document.addEventListener("selectionchange", selected);
    return () => document.removeEventListener("selectionchange", selected);
  }, [keep]);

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
      for (const child of run) out.push(<div key={child} className="t-item" data-scroll-row="" data-child={child} data-folded={!shown || undefined} hidden={!shown && !kept.has(child)}
        onFocusCapture={() => keep(child)}><Tile store={store} id={child} onDraw={onDraw} /></div>);
      i = end;
    } else {
      // one child that stands alone, or a run of one: no fold line for a single call
      const child = layout[i][0];
      out.push(<div key={child} className="t-item" data-scroll-row="" data-child={child} onFocusCapture={() => keep(child)}><Tile store={store} id={child} onDraw={onDraw} /></div>);
      i++;
    }
  }
  return <div ref={root} className="t-stream" data-node={id}>{out}</div>;
}
