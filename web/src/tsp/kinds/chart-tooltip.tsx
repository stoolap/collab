import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";

export type TipRow = { name?: string; value: string; color?: string; contextColor?: string; tone?: string };
export type ChartTip = { text?: string; label?: string; rows?: TipRow[]; angle?: number };
type FindTip = (mark: Element) => ChartTip | undefined;

export const tipMark = (label?: string, index = 0) => label ? {
  role: "img", "aria-label": label, "data-chart-tip": index,
} : {};

function anchorOf(mark: Element, angle?: number) {
  const at = mark.getBoundingClientRect();
  if (mark.classList.contains("col")) {
    const point = mark.querySelector(".vl")?.getBoundingClientRect();
    return { x: point?.left ?? at.left + at.width / 2, above: at.top, below: at.bottom };
  }
  if (mark.classList.contains("sg") && angle !== undefined) {
    const ring = mark.closest(".ring")!.getBoundingClientRect();
    const [dx, dy] = [Math.sin(angle), -Math.cos(angle)];
    const x = ring.left + ring.width * (1 + dx) / 2;
    const y = ring.top + ring.height * (1 + dy) / 2;
    return { x, above: y, below: y, side: Math.abs(dx) > Math.abs(dy) ? Math.sign(dx) : undefined, preferBelow: dy > 0 };
  }
  if (mark.classList.contains("mk")) {
    const y = at.top + at.height / 2;
    return { x: at.right, above: y, below: y, side: 1 };
  }
  return { x: at.left + at.width / 2, above: at.top, below: at.bottom };
}

function place(tip: HTMLElement, mark: Element, angle?: number) {
  const viewport = tip.ownerDocument.documentElement;
  const panel = mark.closest(".cb-usage-window")?.getBoundingClientRect();
  const gap = 6;
  const left = Math.max(0, panel?.left ?? 0) + gap;
  const right = Math.min(viewport.clientWidth, panel?.right ?? Infinity) - gap;
  const top = Math.max(0, panel?.top ?? 0) + gap;
  const bottom = Math.min(viewport.clientHeight, panel?.bottom ?? Infinity) - gap;
  const at = anchorOf(mark, angle);
  tip.style.maxWidth = `${Math.max(0, Math.min(280, right - left))}px`;
  tip.style.maxHeight = `${Math.max(0, bottom - top)}px`;
  if (!tip.matches(":popover-open")) tip.showPopover();
  const { width, height } = tip.getBoundingClientRect();
  const sideRoom = at.side === 1 ? at.x + gap + width <= right : at.x - gap - width >= left;
  const beside = Boolean(at.side && sideRoom);
  const x = beside ? at.side === 1 ? at.x + gap : at.x - gap - width : at.x - width / 2;
  const above = at.above - gap - height;
  const below = at.below + gap;
  const y = beside ? at.above - height / 2 : above < top || (at.preferBelow && below + height <= bottom) ? below : above;
  tip.style.left = `${Math.max(left, Math.min(right - width, x))}px`;
  tip.style.top = `${Math.max(top, Math.min(bottom - height, y))}px`;
}

/** Keep the hovered mark's state here, not in the plot that draws the data. */
export function ChartTooltip({ find }: { find?: FindTip }) {
  const tip = useRef<HTMLDivElement>(null);
  const selected = useRef<Element | null>(null);
  const touched = useRef(false);
  const [mark, setMark] = useState<Element | null>(null);
  const detail = mark && (find?.(mark) ?? { text: mark.getAttribute("aria-label") ?? undefined });
  const active = mark !== null;

  useEffect(() => {
    const chart = tip.current?.closest(".cb-chart");
    if (!chart) return;
    const target = (el: EventTarget | null) => {
      const mark = el instanceof Element ? el.closest("[data-chart-tip]") : null;
      return mark?.closest(".cb-chart") === chart ? mark : null;
    };
    const show = (next: Element | null) => {
      if (selected.current === next) return;
      selected.current = next;
      setMark(next);
    };
    const over = (event: Event) => {
      if ((event as PointerEvent).pointerType !== "touch") {
        touched.current = false;
        show(target(event.target));
      }
    };
    const leave = () => { if (!touched.current) show(null); };
    const tap = (event: Event) => {
      if ((event as PointerEvent).pointerType !== "touch") return;
      const at = target(event.target);
      touched.current = !!at;
      show(at);
    };
    chart.addEventListener("pointerover", over);
    chart.addEventListener("pointerleave", leave);
    chart.addEventListener("pointerup", tap);
    return () => {
      chart.removeEventListener("pointerover", over);
      chart.removeEventListener("pointerleave", leave);
      chart.removeEventListener("pointerup", tap);
    };
  }, []);

  useEffect(() => {
    const chart = active && tip.current?.closest(".cb-chart");
    if (!chart) return;
    const doc = chart.ownerDocument;
    const root = chart.getRootNode();
    const hide = () => { touched.current = false; selected.current = null; setMark(null); };
    const outside = (event: Event) => {
      const target = event.composedPath()[0];
      if (!(target instanceof Element) || !chart.contains(target.closest("[data-chart-tip]"))) hide();
    };
    const escape = (event: Event) => { if ((event as KeyboardEvent).key === "Escape") hide(); };
    // Scroll events do not bubble or cross the surface's shadow boundary.
    root.addEventListener("scroll", hide, true);
    if (root !== doc) doc.addEventListener("scroll", hide, true);
    doc.addEventListener("keydown", escape, true);
    doc.addEventListener("pointerdown", outside, true);
    doc.defaultView?.addEventListener("resize", hide);
    return () => {
      root.removeEventListener("scroll", hide, true);
      if (root !== doc) doc.removeEventListener("scroll", hide, true);
      doc.removeEventListener("keydown", escape, true);
      doc.removeEventListener("pointerdown", outside, true);
      doc.defaultView?.removeEventListener("resize", hide);
    };
  }, [active]);

  useLayoutEffect(() => {
    const el = tip.current;
    if (!el || !el.showPopover) return;
    if (!mark?.isConnected || !detail) {
      if (el.matches(":popover-open")) el.hidePopover();
      return;
    }
    mark.setAttribute("data-chart-active", "");
    place(el, mark, detail.angle);
    return () => mark.removeAttribute("data-chart-active");
  }, [mark, detail]);

  return <div ref={tip} popover="manual" role="tooltip" className="cb-chart-tip">
    {detail && (detail.text ? <span>{detail.text}</span> : <>
      {detail.label && <span className="cb-chart-tip-label">{detail.label}</span>}
      {detail.rows?.map(({ name, value, color, contextColor, tone }, i) => <span key={i} className="cb-chart-tip-row" data-context-color={contextColor} data-tone={tone}
        style={color ? { "--sc": color } as CSSProperties : undefined}>
        <i className="dot" aria-hidden="true" /><span>{name}</span><strong>{value}</strong>
      </span>)}
    </>)}
  </div>;
}
