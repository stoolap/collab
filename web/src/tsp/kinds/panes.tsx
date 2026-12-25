import { Fragment, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { object } from "../../engine";
import { classes, extent, number, pick, text, type NodeView, type Renderers } from "../common";
import { pinToEnd, startScrollJump, updateScrollPin, usePinIntent, type ScrollMotion } from "../input/scroll-intent";
import { gap } from "./layout";
import { ScrollJump } from "./scroll-jump";

function sizes(raw: unknown, count: number) {
  const offered = Array.from({ length: count }, (_, i) => Array.isArray(raw) ? number(raw[i]) ?? 0 : 0);
  const known = offered.filter(share => share > 0).length;
  const sum = offered.reduce((a, b) => a + b, 0);
  const fill = (sum < 1 ? (1 - sum) / (count - known) : sum / known) || 1;
  const shares = offered.map(share => share || fill);
  const total = shares.reduce((a, b) => a + b, 0);
  return shares.map(share => share / total);
}

function Split({ node: { props: p }, attrs, children, canAct, emit }: NodeView) {
  const defaults = sizes(p.sizes, children.length);
  const source = defaults.join();
  const [resized, setResized] = useState<{ source: string; shares: number[] }>();
  const shares = resized?.source === source ? resized.shares : defaults;
  const box = useRef<HTMLDivElement>(null);
  const drag = useRef<{ start: number; source: string; spans: number[]; index: number } | undefined>(undefined);
  const [held, setHeld] = useState<number>();
  const vertical = p.dir === "col";
  const look = pick(p.variant, ["gutter", "tiles"]) ?? "hairline";
  const min = (i: number) => extent(Array.isArray(p.min) ? p.min[i] : p.min);
  const axis = vertical ? "height" : "width";
  const panes = () => [...(box.current?.children ?? [])].filter(el => el.classList.contains("cb-split-pane")) as HTMLElement[];
  const measures = () => panes().map(el => el.getBoundingClientRect()[axis]);
  const report = () => {
    const widths = measures();
    const total = widths.reduce((a, b) => a + b, 0);
    if (total) emit({ ev: "change", value: widths.map(width => Math.round(10000 * width / total) / 10000) });
  };
  const position = (event: { clientX: number; clientY: number }) => vertical ? event.clientY : event.clientX;
  const move = (spans: number[], i: number, shift: number) => {
    const all = panes();
    const floor = (n: number) => {
      const limit = getComputedStyle(all[n])[vertical ? "minHeight" : "minWidth"];
      return limit.endsWith("%") ? parseFloat(limit) * box.current!.getBoundingClientRect()[axis] / 100 : parseFloat(limit) || 0;
    };
    const delta = Math.min(Math.max(shift, floor(i) - spans[i]), spans[i + 1] - floor(i + 1));
    if (!delta) return;
    const shares = spans.slice();
    shares[i] += delta;
    shares[i + 1] -= delta;
    setResized({ source, shares });
  };
  const grow = !!number(p.grow);
  return <div {...attrs} className={classes(attrs.className, grow && "cb-viewport")} data-dir={vertical ? "col" : "row"} data-variant={look}>
    <div className={classes("cb-split-box", grow && "fill")} ref={box}
      style={{ height: extent(p.h) ?? (vertical && !grow ? extent("12lines") : undefined) }}>
      {children.map((child, i) => <Fragment key={i}>
        {i > 0 && <div className={classes("cb-split-handle", held === i - 1 && "held", p.active === i - 1 && "active")}
          role="separator" tabIndex={0} aria-orientation={vertical ? "horizontal" : "vertical"}
          onPointerDown={e => {
            if (e.button !== 0 || !canAct()) return;
            e.currentTarget.setPointerCapture(e.pointerId);
            drag.current = { start: position(e), spans: measures(), source, index: i - 1 };
            setHeld(i - 1);
          }} onPointerMove={e => {
            const active = drag.current;
            if (active && active.source === source && active.index === i - 1 && canAct()) move(active.spans, i - 1, position(e) - active.start);
          }} onLostPointerCapture={() => { drag.current = undefined; setHeld(undefined); }} onPointerUp={() => {
            const active = drag.current;
            drag.current = undefined;
            setHeld(undefined);
            if (active?.source === source && measures().some((width, n) => Math.abs(width - active.spans[n]) > 0.5)) report();
          }} onDoubleClick={() => {
            if (!canAct() || !resized) return;
            setResized(undefined);
            requestAnimationFrame(() => { if (box.current) report(); });
          }} onKeyDown={e => {
            const step = e.key === (vertical ? "ArrowUp" : "ArrowLeft") ? -8 : e.key === (vertical ? "ArrowDown" : "ArrowRight") ? 8 : 0;
            if (!step || !canAct()) return;
            e.preventDefault();
            move(measures(), i - 1, step);
            requestAnimationFrame(() => { if (box.current) report(); });
          }}>
          <span className="cb-split-grip" aria-hidden="true" />
          {(held === i - 1 || p.active === i - 1) && <span className="cb-split-tip" aria-hidden="true">{
            shares.slice(i - 1, i + 1).map(share => `${Math.round(share * 100 / shares.reduce((a, b) => a + b, 0))}%`).join(" │ ")}</span>}
        </div>}
        <div className="cb-split-pane" style={{ flexGrow: shares[i], [vertical ? "minHeight" : "minWidth"]: min(i) }}>
          <div className="cb-split-body">{child}</div>
        </div>
      </Fragment>)}
    </div>
  </div>;
}

export function Scroll({ node: { props: p }, attrs, children, emit, lead }: Pick<NodeView, "node" | "attrs" | "children" | "emit"> & { lead?: ReactNode }) {
  const view = useRef<HTMLDivElement>(null);
  const dock = p.stick === "end";
  const fade = p.variant === "fade";
  const showLead = lead !== undefined;
  const pin = useRef({ active: p.pinned !== false, top: 0 });
  const motion = useRef<ScrollMotion>(null);
  const userScroll = usePinIntent(view, pin, dock, motion);
  const [edges, setEdges] = useState({ up: false, down: false, more: 0 });
  const [unread, setUnread] = useState(0);
  const baseline = useRef(children.length);
  const report = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const notify = useRef(emit);
  notify.current = emit;
  const read = (el: HTMLElement) => {
    const up = el.scrollTop > 1;
    const down = el.scrollHeight - el.scrollTop - el.clientHeight > 1;
    let more = 0;
    if (fade && down) {
      const edge = el.getBoundingClientRect().bottom;
      for (const child of el.children) if (child.getBoundingClientRect().top >= edge) more++;
    }
    setEdges(old => old.up === up && old.down === down && old.more === more ? old : { up, down, more });
  };
  useLayoutEffect(() => {
    const el = view.current!;
    motion.current?.cancel(false);
    pin.current.active = p.pinned !== false && !showLead;
    if (!showLead && (!dock || !pin.current.active)) return;
    const win = el.ownerDocument.defaultView!;
    const frame = win.requestAnimationFrame(() => {
      if (showLead) el.scrollTop = 0;
      else if (pin.current.active) pinToEnd(el, pin.current);
    });
    return () => win.cancelAnimationFrame(frame);
  }, [p.pinned, dock, showLead]);
  useLayoutEffect(() => {
    const el = view.current!;
    const update = () => {
      if (motion.current) { motion.current.height = el.clientHeight; return; }
      if (dock && pin.current.active) pinToEnd(el, pin.current);
      read(el);
    };
    // React can call the updater after the baseline has moved.
    const added = Math.max(0, children.length - baseline.current);
    if (dock && !pin.current.active) setUnread(old => old + added);
    baseline.current = children.length;
    if (typeof ResizeObserver === "undefined") {
      const win = el.ownerDocument.defaultView!;
      const frame = win.requestAnimationFrame(update);
      return () => win.cancelAnimationFrame(frame);
    }
    const observer = new ResizeObserver(update);
    observer.observe(el);
    for (const child of el.children) observer.observe(child);
    return () => observer.disconnect();
  }, [children.length, dock, fade, showLead]);
  useLayoutEffect(() => () => clearTimeout(report.current), [p.report]);
  const noun = Array.isArray(p.noun) ? text(p.noun[edges.more === 1 ? 0 : 1]) : text(p.noun) && `${text(p.noun)}${edges.more === 1 ? "" : "s"}`;
  const max = object(p.max) ? extent(p.max.h) : undefined;
  const viewport = !!max || !!number(p.grow) || p.grow === true;
  return <div {...attrs} className={classes(attrs.className, viewport && "cb-viewport", "scroll", fade && "fade", dock && "stick", edges.down && "can")}>
    <div className={classes("cb-scroll-view", gap(p.gap), edges.up && "up", edges.down && "down", p.bar === "always" && "always")}
      ref={view} tabIndex={0} role={dock ? "log" : undefined}
      style={{ maxHeight: max }}
      onScroll={e => {
        const el = e.currentTarget;
        if (motion.current) {
          if (e.nativeEvent.isTrusted) return;
          motion.current.cancel(false);
        }
        if (dock) {
          updateScrollPin(el, pin.current, e.nativeEvent, userScroll.current);
          if (pin.current.active) setUnread(0);
        }
        read(el);
        if (!p.report) return;
        clearTimeout(report.current);
        report.current = setTimeout(() => notify.current({ ev: "scroll", value: { top: el.scrollTop, left: el.scrollLeft,
          view: { w: el.clientWidth, h: el.clientHeight }, content: { w: el.scrollWidth, h: el.scrollHeight } } }), 120);
      }}>{lead}{children}</div>
    {edges.down && dock ? <div className="cb-scroll-dock"><ScrollJump aria-label={unread ? `Jump to end, ${unread} new` : "Jump to end"} onClick={e => {
      const el = view.current!;
      if (e.currentTarget.matches(":focus")) el.focus({ preventScroll: true });
      pin.current.active = false;
      startScrollJump(el, motion, end => {
        pin.current.active = true;
        pin.current.top = end;
        setUnread(0);
        setEdges({ up: end > 1, down: false, more: 0 });
      }, () => read(el));
    }}>{unread ? `${unread} new ` : null}</ScrollJump></div> : edges.down && fade &&
      <button type="button" className="cb-scroll-more on" onClick={() => view.current!.scrollBy({ top: view.current!.clientHeight * 0.85 })}>
        {edges.more ? `${edges.more} more${noun ? ` ${noun}` : ""}` : "More"} ↓</button>}
  </div>;
}

export const panes = {
  split: { props: ["variant", "dir", "sizes", "h", "active"], View: Split },
  scroll: { props: ["variant", "stick", "pinned", "bar", "gap", "noun", "report"], View: Scroll },
} satisfies Renderers;
