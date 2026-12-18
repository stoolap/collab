import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type Ref } from "react";
import { object } from "../../engine";
import { classes, number, ownClick, pick, text, type NodeView } from "../common";
import { spans } from "./text";
import { Icon } from "./symbols";

function Slot({ id, right, view }: { id: string; right: boolean; view: NodeView }) {
  const isRight = view.useNodeValue(id, node => node?.kind === "seg" && node.props.side === "right");
  return right === isRight ? view.child(id) : null;
}

function fit(row: HTMLDivElement) {
  const width = row.clientWidth;
  if (!width) return;
  const groups = [...row.children].slice(0, 2) as HTMLElement[];
  const cell = row.children[2]?.getBoundingClientRect().width ?? 0;
  const entries = groups.flatMap((group, side) => [...group.children].map((item, i) => ({ el: item as HTMLElement,
    distance: (side ? group.children.length - 1 - i : i) * 2 + side })));
  for (const group of groups) group.classList.remove("shrinks");
  for (const { el } of entries) { el.classList.remove("sf-drop", "shrinks"); el.style.removeProperty("--seg-fit"); }
  let excess = -width;
  const candidates = entries.flatMap(({ el, distance }) => {
    const size = el.getBoundingClientRect().width;
    excess += size;
    if (!el.classList.contains("sf-seg")) return [];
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
      el.classList.add("sf-drop");
      excess -= size;
      remaining--;
    }
  }
}

export function Status(view: NodeView) {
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
    draw();
    return () => { resize.disconnect(); mutations.disconnect(); cancelAnimationFrame(queued); };
  }, []);
  return <div {...view.attrs} className={classes(view.attrs.className, view.node.props.transparent === true && "transparent")}
    role="group" aria-label={view.attrs["aria-label"] ?? "Status"}>
    <div className="sf-st-row" ref={row}>{[false, true].map(right => <div key={String(right)} className={right ? "sf-st-r" : "sf-st-l"}>
      {view.node.children.map(id => <Slot key={id} id={id} right={right} view={view} />)}
    </div>)}<i className="sf-st-cell" aria-hidden="true" /></div>
  </div>;
}

export function Segment({ attrs, node, children, useNodeValue, canAct, emit, element }: NodeView & { element?: Ref<HTMLDivElement> }) {
  const p = node.props;
  const inStatus = useNodeValue(node.parent, parent => parent?.kind === "status");
  const min = object(p.min) ? p.min.w : undefined;
  const cols = text(min)?.match(/^(\d+(?:\.\d+)?)ch$/)?.[1];
  const priority = typeof p.priority === "number" && Number.isFinite(p.priority) ? p.priority : undefined;
  const double = object(p.actions) ? text(p.actions.dblclick) : undefined;
  const roleIcon = text(p.role)?.match(/^omp\.status\.([\w-]+)$/)?.[1];
  return <div {...attrs} ref={element} className={classes(attrs.className, !!double && !attrs.onClick && "sf-act")}
    style={inStatus ? { ...attrs.style, minWidth: undefined } : attrs.style}
    data-priority={priority} data-min-columns={cols} data-min-fraction={number(min)}
    onDoubleClick={double ? e => { e.stopPropagation(); if (canAct()) emit({ ev: "action", act: double }); } : undefined}>
    {(p.icon || roleIcon) != null && <span className="sf-seg-ic"><Icon name={p.icon ?? roleIcon} /></span>}
    {children.length > 0 && <span className="sf-seg-k">{children}</span>}
    <span className="sf-seg-t">{spans(p.spans ?? p.text)}</span>
  </div>;
}

type Notice = { token: symbol; body: ReactNode; important: boolean; remaining: number };
type NoticeApi = { show(notice: Notice): void; hide(token: symbol): void; cover(): () => void };
const Notices = createContext<NoticeApi | null>(null);
const Visible = createContext<Notice | undefined>(undefined);

export function ToastProvider({ children }: { children: ReactNode }) {
  const [notice, setNotice] = useState<Notice>();
  const [covers, setCovers] = useState(0);
  const api = useMemo<NoticeApi>(() => ({
    show(next) { setNotice(old => old?.important && !next.important ? old : next); },
    hide(token) { setNotice(old => old?.token === token ? undefined : old); },
    cover() { setCovers(n => n + 1); return () => setCovers(n => n - 1); },
  }), []);
  return <Notices.Provider value={api}><Visible.Provider value={covers ? undefined : notice}>{children}</Visible.Provider></Notices.Provider>;
}

/** A sheet keeps notices and their actions waiting until it closes. */
export function useNoticeCover(active: boolean) {
  const api = useContext(Notices);
  useLayoutEffect(() => active ? api?.cover() : undefined, [active, api]);
}

export function ToastLayer() {
  const api = useContext(Notices);
  const notice = useContext(Visible);
  useEffect(() => {
    if (!api || !notice) return;
    const start = performance.now();
    const timeout = setTimeout(() => api.hide(notice.token), notice.remaining);
    return () => {
      clearTimeout(timeout);
      notice.remaining = Math.max(0, notice.remaining - (performance.now() - start));
    };
  }, [api, notice]);
  return <div className="sf-toast-layer">{notice?.body}</div>;
}

export function Toast({ node, attrs, press, emit }: NodeView) {
  const p = node.props;
  const host = useContext(Notices);
  const body = text(p.text) ?? "";
  const action = text(p.action);
  const label = text(p.label) ?? action?.replace(/[._=-].*$/, "").replace(/^./, ch => ch.toUpperCase());
  const tone = p.tone === "warn" ? "warning" : pick(p.tone, ["error", "warning", "info", "accent", "neutral", "pending", "muted", "success"]) ?? "success";
  const urgent = tone === "warning" || tone === "error";
  const sub = text(p.sub);
  const ttl = Math.min(number(p.ttl) ?? Infinity, action ? 6000 : tone === "success" ? 2200 : 5200);
  useEffect(() => {
    if (!host || !(body || sub) || !ttl || document.hidden) return;
    const token = Symbol();
    const dismiss = () => host.hide(token);
    const handlers = ownClick(press(current => text(current.props.action), act => { dismiss(); emit({ ev: "action", act }); }));
    host.show({ token, remaining: ttl, important: !!action || urgent, body:
      <div className={classes("toast", tone === "error" ? "err" : tone === "warning" ? "warn" : tone !== "success" && "info")}
        role={tone === "error" ? "alert" : "status"} aria-live={tone === "error" ? "assertive" : "polite"}>
        <Icon name={tone === "success" ? "check" : urgent ? "warn" : "info"} />
        <div className="toast-text">
          {body && <span className="toast-head" title={body}>{body}</span>}
          {sub && <span className="toast-sub" title={sub}>{sub}</span>}
        </div>
        {action && <button type="button" className="sf-button" {...handlers}>{label}</button>}
      </div> });
    return dismiss;
  }, [host, body, sub, tone, ttl, label, action, urgent]);
  return <div {...attrs} aria-hidden="true" />;
}
