import { useContext, useLayoutEffect, useRef, type ReactNode, type Ref } from "react";
import { object } from "../../engine";
import { classes, number, text, type NodeView, type Renderers } from "../common";
import { Toast } from "./notices";
import { inRail, NarrowRailSwitches, RailExtras, RailSegment } from "./rail";
import { spans } from "./text";
import { Icon } from "./symbols";

function Slot({ id, right, view, before }: { id: string; right: boolean; view: NodeView; before?: ReactNode }) {
  const isRight = view.useNodeValue(id, node => node?.kind === "seg" && node.props.side === "right");
  if (right !== isRight) return null;
  return before ? <>{before}{view.child(id)}</> : view.child(id);
}

function fit(row: HTMLDivElement) {
  const width = row.clientWidth;
  if (!width) return;
  const groups = [...row.children].slice(0, 2) as HTMLElement[];
  const cell = row.children[2]?.getBoundingClientRect().width ?? 0;
  const entries = groups.flatMap((group, side) => [...group.children].map((item, i) => ({ el: item as HTMLElement,
    distance: (side ? group.children.length - 1 - i : i) * 2 + side })));
  for (const group of groups) group.classList.remove("shrinks");
  for (const { el } of entries) { el.classList.remove("cb-drop", "shrinks"); el.style.removeProperty("--seg-fit"); }
  let excess = -width;
  const candidates = entries.flatMap(({ el, distance }) => {
    const size = el.getBoundingClientRect().width;
    excess += size;
    if (!el.classList.contains("cb-seg")) return [];
    return [{ el, distance, size, priority: Number(el.dataset.priority) || 0 }];
  }).sort((a, b) => a.priority - b.priority || b.distance - a.distance);
  let remaining = candidates.length;
  const shrink = (el: HTMLElement, size: number) => {
    el.classList.add("shrinks");
    el.parentElement?.classList.add("shrinks");
    el.style.setProperty("--seg-fit", `${Math.max(0, size)}px`);
  };
  for (const { el, size } of candidates) {
    if (excess <= 0) break;
    const fraction = Number(el.dataset.minFraction);
    const columns = Number(el.dataset.minColumns);
    if (remaining === 1 || Number.isFinite(fraction) || Number.isFinite(columns)) {
      const min = remaining === 1 ? 0 : Number.isFinite(fraction) ? fraction * width : columns * cell;
      const next = Math.max(Math.min(size, min), size - excess);
      shrink(el, next);
      excess -= size - next;
    } else {
      el.classList.add("cb-drop");
      excess -= size;
      remaining--;
    }
  }
}

export function Status(view: NodeView) {
  const extras = useContext(RailExtras);
  const rail = view.node.id === extras;
  const narrow = useContext(NarrowRailSwitches);
  const Connection = narrow?.extras === view.node.id ? narrow?.connectionSwitch : undefined;
  const row = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = row.current;
    if (!element || typeof ResizeObserver === "undefined") return;
    const draw = () => fit(element);
    let queued = 0;
    const queue = () => { if (!queued) queued = requestAnimationFrame(() => { queued = 0; draw(); }); };
    const resize = new ResizeObserver(queue);
    const mutations = new MutationObserver(queue);
    resize.observe(element);
    for (const group of [...element.children].slice(0, 2)) resize.observe(group);
    mutations.observe(element, { subtree: true, childList: true, characterData: true, attributes: true,
      attributeFilter: ["data-priority", "data-min-fraction", "data-min-columns"] });
    queue();
    return () => { resize.disconnect(); mutations.disconnect(); cancelAnimationFrame(queued); };
  }, []);
  return <div {...view.attrs} className={classes(view.attrs.className, view.node.props.transparent === true && "transparent")}
    role="group" aria-label={view.attrs["aria-label"] ?? "Status"}>
    <div className="cb-st-row" ref={row}>{[false, true].map(right => <div key={String(right)} className={right ? "cb-st-r" : "cb-st-l"}>
      {view.node.children.map(id => rail && inRail(extras, id) ? null : <Slot key={id} id={id} right={right} view={view}
        before={Connection && id === `${view.node.id}.keys` ? <Connection compact /> : undefined} />)}
    </div>)}<i className="cb-st-cell" aria-hidden="true" /></div>
  </div>;
}

export function Segment({ attrs, node, children, useNodeValue, canAct, emit, element, rail }: NodeView & { element?: Ref<HTMLDivElement> }) {
  const p = node.props;
  const inStatus = useNodeValue(node.parent, parent => parent?.kind === "status");
  if (rail) return <RailSegment attrs={attrs} node={node} element={element} />;
  const min = object(p.min) ? p.min.w : undefined;
  const cols = text(min)?.match(/^(\d+(?:\.\d+)?)ch$/)?.[1];
  const priority = typeof p.priority === "number" && Number.isFinite(p.priority) ? p.priority : undefined;
  const double = object(p.actions) ? text(p.actions.dblclick) : undefined;
  const roleIcon = text(p.role)?.match(/^collab\.view\.status\.([\w-]+)$/)?.[1];
  return <div {...attrs} ref={element} className={classes(attrs.className, !!double && !attrs.onClick && "cb-act")}
    style={inStatus ? { ...attrs.style, minWidth: undefined } : attrs.style}
    data-priority={priority} data-min-columns={cols} data-min-fraction={number(min)}
    onDoubleClick={double ? e => { e.stopPropagation(); if (canAct()) emit({ ev: "action", act: double }); } : undefined}>
    {(p.icon || roleIcon) != null && <span className="cb-seg-ic"><Icon name={p.icon ?? roleIcon} /></span>}
    {children.length > 0 && <span className="cb-seg-k">{children}</span>}
    <span className="cb-seg-t">{spans(p.spans ?? p.text)}</span>
  </div>;
}

export const chrome = {
  status: { View: Status, props: ["transparent"] },
  // `hovercard` is taken and not drawn: the web shows no card over a reference chip.
  seg: { View: Segment, props: ["text", "spans", "icon", "side", "priority", "hovercard", "project", "name", "count"] },
  toast: { View: Toast, props: ["text", "sub", "ttl", "action", "label", "signal", "time"] },
} satisfies Renderers;
