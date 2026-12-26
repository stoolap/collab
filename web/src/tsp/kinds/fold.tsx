import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from "react";
import type { Node } from "../../engine";
import { classes, localButton, type NodeView, type WorkFold } from "../common";
import { readThought, thoughtAfter, thoughtBefore, thoughtBodyId, thoughtLive, thoughtSection } from "./thought-model";
import { foldLayout, isFooter, mayFoldChildren, seconds, type FoldLayout, type Run, type Step } from "./fold-model";
import type { ViewStore } from "../store";
import { Icon } from "./symbols";
import { ChangeCounts, WorkActor, waitingForPermission, workActor } from "./work-meta";
import { ChangesButton } from "./changes";
import { recordsMove } from "./diff";

export type FoldOptions = { foldWork: boolean; foldThinking: boolean };
export type FoldSlot = { mark?: string; before?: ReactNode; work?: WorkFold; trail?: boolean; thought?: NodeView["thought"] };
export type FoldSlots = ReadonlyMap<string, FoldSlot>;
export type RevealFold = (id: string) => void;
type Mark = (id: string, mark?: string, children?: FoldSlots, work?: WorkFold, trail?: boolean) => ReactNode;
type Anchor = { item: HTMLElement; top: number; viewport: HTMLElement };
const empty: readonly string[] = [];
const memberBarId = "layer.member-bar";

const foldProps = ["chatPart", "role", "head", "live", "interrupted", "hidden", "stream", "at", "took", "name", "icon", "access", "command", "target", "targetKind", "status", "title", "intent", "meta"];
const same = (before: Node | undefined, next: Node | undefined) => before === next || !!before && !!next && before.kind === next.kind &&
  before.children === next.children && workActor(before.props.actor)?.text === workActor(next.props.actor)?.text &&
  foldProps.every(key => before.props[key] === next.props[key]);

const sameList = <T,>(a: readonly T[], b: readonly T[], eq: (a: T, b: T) => boolean) =>
  a === b || a.length === b.length && a.every((value, i) => eq(value, b[i]));
const sameIds = (a: readonly string[], b: readonly string[]) => sameList(a, b, (x, y) => x === y);
const sameThought = (a: Step["thought"], b: Step["thought"]) => a === b || !!a && !!b &&
  a.section === b.section && a.index === b.index && a.live === b.live && a.segmented === b.segmented;
const sameStep = (a: Step, b: Step) => a.id === b.id && sameIds(a.members, b.members) && a.actor === b.actor && a.label === b.label &&
  a.detail === b.detail && a.command === b.command && a.icon === b.icon && a.access === b.access && a.at === b.at &&
  a.took === b.took && a.added === b.added && a.removed === b.removed && a.moved === b.moved && a.status === b.status &&
  sameThought(a.thought, b.thought);
const sameFold = (a: FoldLayout, b: FoldLayout) => sameList(a.chains, b.chains, sameIds) && sameList(a.runs, b.runs, (x, y) =>
  x.before === y.before && x.working === y.working && x.openTail === y.openTail && x.last === y.last &&
  x.took === y.took && x.added === y.added && x.removed === y.removed &&
  sameList(x.steps, y.steps, sameStep));

function observe(store: ViewStore, options: FoldOptions, before: (canMove: boolean) => void) {
  const collect = () => {
    const ids = store.node("main")?.children ?? empty;
    return { ids, ...foldLayout(ids, store.node, options.foldWork, options.foldThinking) };
  };
  let snapshot = collect();
  return {
    get: () => snapshot,
    subscribe(notify: () => void) {
      const watched = new Map<string, { node: Node; off: () => void }>();
      const sync = () => {
        const seen = new Set<string>();
        const listen = (id: string, deep: boolean) => {
          const node = store.node(id);
          if (!node) return;
          seen.add(id);
          if (!watched.has(id)) watched.set(id, { node, off: store.subscribe(id, () => changed(id)) });
          else watched.get(id)!.node = node;
          if (deep || mayFoldChildren(node)) for (const child of node.children) listen(child, true);
        };
        for (const id of snapshot.ids) listen(id, false);
        for (const [id, entry] of watched) if (!seen.has(id)) { entry.off(); watched.delete(id); }
      };
      function changed(id: string) {
        if (id === "main") {
          if (snapshot.ids === (store.node("main")?.children ?? empty)) return;
        } else {
          const entry = watched.get(id), node = store.node(id);
          const moveChanged = options.foldWork && entry && node?.kind === "diff" && entry.node.props !== node.props &&
            recordsMove(entry.node.props) !== recordsMove(node.props);
          if (!moveChanged && same(entry?.node, node)) {
            if (!options.foldWork || !entry || node?.kind !== "md" || entry.node === node || entry.node.props.text === node.props.text) return;
            const section = store.node(node.parent);
            if (!section || !thoughtSection(section) || thoughtBodyId(section) !== id) return;
            const live = thoughtLive(section, node);
            const prior = readThought(entry.node, live);
            entry.node = node;
            if (readThought(node, live, prior).steps.length === prior.steps.length) return;
          }
        }
        const next = collect();
        const foldChanged = !sameFold(snapshot, next);
        const idsChanged = !sameIds(snapshot.ids, next.ids);
        // The store has the next fold, but React still draws the old one here.
        const redraw = foldChanged || idsChanged;
        if (redraw) {
          before(foldChanged || !snapshot.ids.every((id, i) => id === next.ids[i]));
          snapshot = next;
        }
        sync();
        if (redraw) notify();
      }
      const off = store.subscribe("main", () => changed("main"));
      sync();
      changed("main");
      return () => { off(); watched.forEach(entry => entry.off()); };
    },
  };
}

function selected(root: HTMLElement) {
  const shadow = root.getRootNode() as ShadowRoot;
  // Document ranges in Chromium can retarget across a shadow boundary.
  const local = (shadow as ShadowRoot & { getSelection?: () => Selection | null }).getSelection?.();
  if (local?.rangeCount && !local.isCollapsed) return local.getRangeAt(0);
  const selection = root.ownerDocument.getSelection();
  if (selection?.rangeCount && !selection.isCollapsed) return selection.getRangeAt(0);
}

function foldFocus(root: HTMLElement | null) {
  const focus = (root?.getRootNode() as ShadowRoot | undefined)?.activeElement;
  return focus && root?.contains(focus) ? focus : null;
}

const protection = (focus: Element | null, range: Range | undefined) => focus || range ?
  [focus, range?.startContainer, range?.startOffset, range?.endContainer, range?.endOffset] as const : noProtection;
const noProtection = [] as const;

function reading(root: HTMLElement, range: Range | undefined): Anchor | undefined {
  const viewport = root.closest<HTMLElement>(".cb-main-viewport");
  if (!viewport || viewport.hasAttribute("data-following") || !viewport.clientHeight) return;
  const focus = (root.getRootNode() as ShadowRoot).activeElement;
  const point = range?.startContainer;
  const box = (point instanceof Element ? point : point?.parentElement ?? focus)?.closest<HTMLElement>("[data-id]");
  if (box && root.contains(box)) return { viewport, item: box, top: box.getBoundingClientRect().top };
  if (viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight < 2) return;
  const top = viewport.getBoundingClientRect().top;
  for (const child of root.children) {
    if (!(child instanceof HTMLElement)) continue;
    const rect = child.getBoundingClientRect();
    if (rect.bottom <= top || !rect.height) continue;
    if (child.dataset.id) return { viewport, item: child, top: rect.top };
    if (child.classList.contains("cb-work-run")) for (const row of child.children) {
      if (!(row instanceof HTMLElement) || !row.dataset.id) continue;
      const box = row.getBoundingClientRect();
      if (box.bottom > top && box.height) return { viewport, item: row, top: box.top };
    }
  }
}

function Stat({ added, removed }: { added: number; removed: number }) {
  if (!added && !removed) return null;
  return <span className="cb-fold-stat"><ChangeCounts added={added} removed={removed} /></span>;
}

function StepLine({ step, actor, lead, end, open, toggle }: { step: Step; actor: ReturnType<typeof workActor>; lead: boolean; end: boolean; open: boolean; toggle: () => void }) {
  return <div className={classes("cb-step-head", end && "cb-work-tail")} data-trail="" data-lead={lead && actor ? "" : undefined} data-state={step.status}>
    <WorkActor actor={actor} lead={lead} />
    <button type="button" className="cb-work-line cb-step-content" aria-expanded={open} title={step.took ? seconds(step.took) : undefined}
      aria-label={[step.actor, step.label, step.detail].filter(Boolean).join(" · ")} {...localButton(toggle)}>
      <span className="cb-fold-label" data-access={step.access}>{step.label}</span><Stat added={step.added} removed={step.removed} />
      {step.detail && <span className={classes("cb-fold-detail", step.command && "command")}>{step.detail}</span>}
    </button>
  </div>;
}

function OlderSteps({ steps }: { steps: readonly Step[] }) {
  const icons = new Set<string>();
  for (const step of steps) {
    if (step.icon) icons.add(step.icon);
    if (icons.size === 4) break;
  }
  return <span className="cb-fold-older">{steps.length} earlier {steps.length === 1 ? "step" : "steps"}{[...icons].map(name => <Icon key={name} name={name} />)}</span>;
}

function workTitle(run: Run, working = run.working, clock?: ReactNode) {
  const status = clock ? "Compacting" : working ? "Working" : "Worked";
  const time = clock || (run.took > 0 ? <span>{seconds(run.took)}</span> : undefined);
  const count = run.steps.length;
  return <span className="cb-work-head-line"><span className="cb-work-ring" data-running={clock || working ? true : undefined} aria-hidden="true" />
    <strong>{status}</strong>{time}
    {count > 0 && <span>{`${time ? "· " : ""}${count} ${count === 1 ? "step" : "steps"}`}</span>}</span>;
}

// The member cards say who works. A bar without cards, or a card without a status, tells nothing.
const restStates = new Set<unknown>(["done", "queued", "stopped", "failed"]);
function membersRest(store: ViewStore, bar: readonly string[]) {
  let cards = false;
  for (const id of bar) {
    const props = store.node(id)?.props;
    if (props?.role !== "collab.view.tray.card") continue;
    if (!restStates.has(props.status)) return false;
    cards = true;
  }
  return cards;
}

function TailWorkTitle({ run, store, card, render }: { run: Run; store: ViewStore; card?: string; render: Mark }) {
  const subscribeBar = useCallback((notify: () => void) => store.subscribe(memberBarId, notify), [store]);
  const bar = useSyncExternalStore(subscribeBar, () => store.node(memberBarId)?.children ?? empty);
  const subscribe = useCallback((notify: () => void) => {
    const off = bar.map(id => store.subscribe(id, notify));
    return () => off.forEach(stop => stop());
  }, [store, bar]);
  const compacting = useSyncExternalStore(subscribe, () => !!card && store.node(card)?.props.compacting === true);
  const rest = useSyncExternalStore(subscribe, () => membersRest(store, bar));
  const actor = run.steps.at(-1)?.actor;
  const show = compacting && !run.steps.some(step => step.actor !== actor && (step.status === "pending" || step.status === "running" || step.thought?.live));
  return workTitle(run, run.working || run.last && !rest, show ? render(`${card}.head.time`) : undefined);
}

function tailMemberCard(ids: readonly string[], run: Run | undefined, node: ViewStore["node"]) {
  const last = run?.steps.at(-1);
  if (!last?.actor || last.status === "cancelled") return;
  for (let i = ids.length - 1; i >= 0; i--) {
    const id = ids[i], row = node(id);
    if (!row || row.props.hidden === true || row.kind === "toast" || isFooter(row)) continue;
    return id === (last.members.at(-1) ?? last.id) ? `${memberBarId}.${last.actor}` : undefined;
  }
}

export const FoldedMain = memo(function FoldedMain({ store, root, options, reveal, render }: {
  store: ViewStore; root: RefObject<HTMLElement | null>; options: FoldOptions; reveal?: RefObject<RevealFold | null>; render: Mark;
}) {
  const anchor = useRef<Anchor | undefined>(undefined);
  const selection = useRef<Range | undefined>(undefined);
  const drawnProtection = useRef<ReturnType<typeof protection>>(noProtection);
  useEffect(() => {
    const doc = root.current?.ownerDocument;
    if (!doc) return;
    const update = () => { selection.current = root.current ? selected(root.current) : undefined; };
    update();
    doc.addEventListener("selectionchange", update);
    return () => doc.removeEventListener("selectionchange", update);
  }, [root]);
  const read = useCallback((canMove = true) => {
    const area = root.current;
    // Even an append can close an output if its selection or focus protection changed.
    if (!area || !canMove && sameList(drawnProtection.current, protection(foldFocus(area), selection.current), (a, b) => a === b)) return;
    // A real fold can arrive before the browser delivers selectionchange.
    selection.current = selected(area);
    anchor.current ??= reading(area, selection.current);
  }, [root]);
  const source = useMemo(() => observe(store, options, read), [store, options, read]);
  const layout = useSyncExternalStore(source.subscribe, source.get);
  const [rows, setRows] = useState<ReadonlySet<string>>(() => new Set());
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set());
  // Explicit closure wins over the hold for focus or selection in the output.
  const [work, setWork] = useState<ReadonlyMap<string, boolean>>(() => new Map());
  const setWorkOpen = useCallback((id: string, show: boolean) => {
    read();
    setWork(old => new Map(old).set(id, show));
  }, [read]);
  const [pins, setPins] = useState<ReadonlyMap<string, ReadonlySet<number>>>(() => new Map());
  const pin = (section: string, indices: readonly number[], show: boolean) => {
    read();
    setPins(old => {
      const next = new Map(old), picked = new Set(old.get(section));
      for (const index of indices) if (show) picked.add(index); else picked.delete(index);
      if (picked.size) next.set(section, picked); else next.delete(section);
      return next;
    });
  };
  const change = (set: typeof setOpen, keys: readonly string[], show: boolean) => {
    read();
    set(old => {
      if (keys.every(id => old.has(id) === show)) return old;
      const next = new Set(old);
      for (const id of keys) if (show) next.add(id); else next.delete(id);
      return next;
    });
  };
  const area = root.current;
  const range = selection.current;
  const focus = foldFocus(area);
  const held = protection(focus, range);
  const protectedIds = new Set<string>();
  const protectedThoughts = new Set<HTMLElement>();
  const focusedThought = focus?.closest<HTMLElement>("[data-thought-step]");
  if (focusedThought) protectedThoughts.add(focusedThought);
  const focusedHead = focus?.closest(".cb-work-step > .cb-tool-head")?.parentElement;
  for (let here = focus; here && here !== area; here = here.parentElement) {
    if (here !== focusedHead && here instanceof HTMLElement && here.dataset.id) protectedIds.add(here.dataset.id);
  }
  if (area && range) for (const part of area.querySelectorAll<HTMLElement>("[data-id]")) {
    if (range.intersectsNode(part)) protectedIds.add(part.dataset.id!);
  }
  if (area && range) for (const step of area.querySelectorAll<HTMLElement>("[data-thought-step]")) {
    if (range.intersectsNode(step)) protectedThoughts.add(step);
  }
  const keepThought = (id: string, index: number) => {
    if (open.has(id) || pins.get(id)?.has(index)) return true;
    for (const step of protectedThoughts) if (step.dataset.thoughtStep === String(index) && step.closest(".cb-section")?.getAttribute("data-id") === id) return true;
    return false;
  };
  const protectedStep = (ids: readonly string[]) => ids.some(id => protectedIds.has(id));
  const main = new Map<string, FoldSlot>();
  const nested = new Map<string, FoldSlots>();
  const opening = new Map<string, string[]>();
  const workOpening = new Map<string, string>();
  const thoughtSlots = new Map<string, { reply: string; count: number; hidden: Set<number>; links: number[]; leads: boolean[] }>();
  const mark = (id: string, slot: FoldSlot, owner?: string) => {
    let slots = owner ? nested.get(owner) as Map<string, FoldSlot> | undefined : main;
    if (!slots && owner) { slots = new Map(); nested.set(owner, slots); }
    if (slots) {
      const prior = slots.get(id);
      slots.set(id, { ...prior, ...slot, mark: classes(prior?.mark, slot.mark) });
    }
  };
  const tailRun = layout.runs.at(-1);
  const tailCard = tailMemberCard(layout.ids, tailRun, store.node);
  for (const run of layout.runs) {
    const keys = run.steps.map(step => step.id);
    const start = Math.max(0, run.steps.length - 5);
    const keep = (step: Step) => step.thought ? step.thought.live || keepThought(step.thought.section, step.thought.index)
      : work.get(step.id) ?? (step.members.some(id => open.has(id)) || protectedStep(step.members));
    const keepsHead = (step: Step) => focusedHead?.getAttribute("data-id") === step.id;
    const earlierSteps = run.steps.slice(0, start).filter(step => !keep(step) && !keepsHead(step) &&
      (step.status !== "ask" || !waitingForPermission(store.node(step.id))));
    const earlier = earlierSteps.length;
    const all = earlier > 0 && keys.some(id => rows.has(id));
    const title = run === tailRun ? <TailWorkTitle run={run} store={store} card={tailCard} render={render} /> : workTitle(run);
    // The toggle covers the head; the count is its own button above it, never inside it.
    mark(run.before, { before: <div className={classes("cb-work-head", earlier > 0 && "cb-work-toggles")} data-older={earlier > 0 && !all ? "" : undefined}>
      {earlier ? <button type="button" className="cb-work-toggle" aria-expanded={all} {...localButton(() => change(setRows, keys, !all))}>
        {title}{!all && <OlderSteps steps={earlierSteps} />}
      </button> : title}
      <ChangesButton store={store} steps={run.steps} added={run.added} removed={run.removed} />
      {earlier > 0 && <Icon name={all ? "chevron-down" : "chevron-right"} />}
    </div> });
    const replies = new Map<string, boolean>();
    let prevLinks: number[] | undefined, prevIndex = 0;
    let priorActor: string | undefined;
    for (const [i, step] of run.steps.entries()) {
      const end = i === run.steps.length - 1;
      const inWindow = all || i >= start;
      const lead = step.actor !== undefined && step.actor !== priorActor;
      if (step.thought) {
        const { section, index, segmented } = step.thought;
        let slot = thoughtSlots.get(section);
        if (!slot) thoughtSlots.set(section, slot = { reply: step.id, count: 0, hidden: new Set(), links: [], leads: [] });
        slot.count++;
        const shown = inWindow || keep(step);
        if (!shown) slot.hidden.add(index);
        else { slot.leads[index] = lead; priorActor = step.actor; }
        if (!segmented) prevLinks = undefined;
        else if (shown) {
          slot.links[index] = prevLinks ? thoughtBefore : 0;
          if (prevLinks) prevLinks[prevIndex] |= thoughtAfter;
          prevLinks = slot.links;
          prevIndex = index;
        }
        replies.set(step.id, shown || replies.get(step.id) === true);
        if (end) mark(step.id, { mark: "cb-work-tail-thought" });
        for (const id of step.members) mark(id, { mark: shown ? "cb-work" : "cb-folded" });
        continue;
      }
      prevLinks = undefined;
      const now = run.openTail && end;
      const shown = now || keep(step);
      const node = store.node(step.id);
      const waiting = waitingForPermission(node);
      const standaloneAsk = node?.props.status === "ask" && !waiting;
      const integrated = !now && node?.kind === "tool" && !standaloneAsk;
      const visible = shown || inWindow || keepsHead(step) || waiting;
      if (visible) priorActor = step.actor;
      const line = !integrated && !now && visible && <StepLine step={step} actor={workActor(node?.props.actor)} lead={lead} end={end}
        open={shown} toggle={() => change(setOpen, step.members, !shown)} />;
      if (line) mark(step.id, { before: <>{main.get(step.id)?.before}{line}</> });
      for (const id of step.members) {
        if (integrated) workOpening.set(id, step.id);
        else opening.set(id, step.members);
        const toolbar = integrated && id === step.id && visible;
        mark(id, { work: toolbar ? { open: shown, added: step.added, removed: step.removed, setOpen: setWorkOpen } : undefined,
          trail: id === step.id && !standaloneAsk ? lead : undefined,
          mark: classes("cb-work", end && (id === step.id && (toolbar || now && !standaloneAsk) ? "cb-work-tail" : "cb-work-past-tail"),
            now && "cb-work-now", toolbar && "cb-work-step", shown ? !now && "cb-work-open" : !toolbar && "cb-folded") });
      }
    }
    for (const [id, shown] of replies) mark(id, { mark: shown ? "cb-work cb-work-thought" : "cb-folded" });
  }
  for (const [id, slot] of thoughtSlots) {
    mark(id, { mark: slot.hidden.size === slot.count ? "cb-folded" : undefined,
      thought: { hidden: slot.hidden, links: slot.links, leads: slot.leads, pin: (index, show) => pin(id, [index], show) } }, slot.reply);
  }
  for (const chain of layout.chains) {
    const shown = chain.some(id => open.has(id)) || protectedStep(chain);
    const first = chain.find(id => {
      const slot = thoughtSlots.get(id);
      return !slot || slot.hidden.size < slot.count;
    });
    for (const id of chain) {
      const owner = store.node(id)?.parent;
      if (!owner) continue;
      opening.set(id, chain);
      mark(id, { mark: classes("cb-thinking", !shown && "cb-folded"), before: first === id &&
        <button type="button" className="cb-thinking-head" aria-expanded={shown} {...localButton(() => change(setOpen, chain, !shown))}>
          <Icon name="brain" /> Thought{chain.length > 1 ? `s · ${chain.length}` : ""}
        </button> }, owner);
    }
  }
  useLayoutEffect(() => {
    drawnProtection.current = held;
    const was = anchor.current;
    anchor.current = undefined;
    if (was?.item.isConnected && was.item.getClientRects().length) was.viewport.scrollTop += was.item.getBoundingClientRect().top - was.top;
    if (!reveal) return;
    reveal.current = (id: string) => {
      const show = new Set<string>();
      for (let node = store.node(id); node; node = store.node(node.parent)) {
        const step = workOpening.get(node.id);
        if (step !== undefined) setWorkOpen(step, true);
        for (const member of opening.get(node.id) ?? []) show.add(member);
        const thought = thoughtSlots.get(node.id);
        if (thought) pin(node.id, Array.from({ length: thought.count }, (_, index) => index), true);
      }
      if (show.size) change(setOpen, [...show], true);
    };
    return () => { reveal.current = null; };
  });
  const children: ReactNode[] = [];
  const runs = new Map(layout.runs.map(run => [run.before, run]));
  let workRun: { id: string; last: string; hasActor: boolean; rows: ReactNode[] } | undefined;
  for (const id of layout.ids) {
    const run = runs.get(id);
    const last = run?.steps.at(-1);
    if (run && last && !workRun) workRun = { id, last: last.members.at(-1) ?? last.id, hasActor: run.steps.some(step => !!step.actor), rows: [] };
    const slot = main.get(id);
    const destination = workRun?.rows ?? children;
    if (slot?.before) destination.push(<Fragment key={`fold:${id}`}>{slot.before}</Fragment>);
    destination.push(render(id, slot?.mark, nested.get(id), slot?.work, slot?.trail));
    if (workRun?.last === id) {
      children.push(<div className="cb-work-run" key={`run:${workRun.id}`} data-actors={workRun.hasActor ? "" : undefined}>{workRun.rows}</div>);
      workRun = undefined;
    }
  }
  return children;
});
