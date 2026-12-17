import { Fragment, useLayoutEffect, useRef, useState } from "react";
import { object } from "../../engine";
import { classes, extent, number, pick, text, type NodeView, type Renderers } from "../common";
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
  const panes = () => [...(box.current?.children ?? [])].filter(el => el.classList.contains("sf-split-pane")) as HTMLElement[];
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
  return <div {...attrs} className={classes(attrs.className, grow && "sf-viewport")} data-dir={vertical ? "col" : "row"} data-variant={look}>
    <div className={classes("sf-split-box", grow && "fill")} ref={box}
      style={{ height: extent(p.h) ?? (vertical && !grow ? extent("12lines") : undefined) }}>
      {children.map((child, i) => <Fragment key={i}>
        {i > 0 && <div className={classes("sf-split-handle", held === i - 1 && "held", p.active === i - 1 && "active")}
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
          <span className="sf-split-grip" aria-hidden="true" />
          {(held === i - 1 || p.active === i - 1) && <span className="sf-split-tip" aria-hidden="true">{
            shares.slice(i - 1, i + 1).map(share => `${Math.round(share * 100 / shares.reduce((a, b) => a + b, 0))}%`).join(" │ ")}</span>}
        </div>}
        <div className="sf-split-pane" style={{ flexGrow: shares[i], [vertical ? "minHeight" : "minWidth"]: min(i) }}>
          <div className="sf-split-body">{child}</div>
        </div>
      </Fragment>)}
    </div>
  </div>;
}

function Scroll({ node: { props: p }, attrs, children, emit }: NodeView) {
  const view = useRef<HTMLDivElement>(null);
  const dock = p.stick === "end";
  const fade = p.variant === "fade";
  const pin = useRef({ active: p.pinned !== false, top: 0 });
  const [edges, setEdges] = useState({ up: false, down: false, more: 0 });
  const [unread, setUnread] = useState(0);
  const baseline = useRef(children.length);
  const report = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const notify = useRef(emit);
  notify.current = emit;
  const followEnd = (el: HTMLElement) => {
    el.scrollTop = el.scrollHeight;
    pin.current.top = el.scrollTop;
  };
  const read = (el: HTMLElement) => {
    const up = el.scrollTop > 1;
    const down = el.scrollHeight - el.scrollTop - el.clientHeight > 1;
    const edge = el.getBoundingClientRect().bottom;
    const more = fade && down ? Array.from(el.children).filter(child => child.getBoundingClientRect().top >= edge).length : 0;
    setEdges(old => old.up === up && old.down === down && old.more === more ? old : { up, down, more });
  };
  useLayoutEffect(() => {
    const el = view.current!;
    pin.current.active = p.pinned !== false;
    if (dock && pin.current.active) followEnd(el);
  }, [p.pinned, dock]);
  useLayoutEffect(() => {
    const el = view.current!;
    const update = () => {
      if (dock && pin.current.active) followEnd(el);
      read(el);
    };
    if (dock && !pin.current.active) setUnread(old => old + Math.max(0, children.length - baseline.current));
    baseline.current = children.length;
    update();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(update);
    observer.observe(el);
    for (const child of el.children) observer.observe(child);
    return () => observer.disconnect();
  }, [children.length, dock, fade]);
  useLayoutEffect(() => () => clearTimeout(report.current), [p.report]);
  const noun = Array.isArray(p.noun) ? text(p.noun[edges.more === 1 ? 0 : 1]) : text(p.noun) && `${text(p.noun)}${edges.more === 1 ? "" : "s"}`;
  const max = object(p.max) ? extent(p.max.h) : undefined;
  const viewport = !!max || !!number(p.grow) || p.grow === true;
  return <div {...attrs} className={classes(attrs.className, viewport && "sf-viewport", "scroll", fade && "fade", dock && "stick", edges.down && "can")}>
    <div className={classes("sf-scroll-view", gap(p.gap), edges.up && "up", edges.down && "down", p.bar === "always" && "always")}
      ref={view} tabIndex={0} role={dock ? "log" : undefined}
      style={{ maxHeight: max }}
      onScroll={e => {
        const el = e.currentTarget;
        if (dock) {
          const end = el.scrollHeight - el.clientHeight;
          const top = el.scrollTop;
          if (pin.current.active) {
            // A scroll event can run after the content grows or the browser clamps the last write.
            if (Math.min(pin.current.top, end) - top > 1) pin.current.active = false;
            else if (end - top > 1) followEnd(el);
            else pin.current.top = top;
          } else if (end - top <= 1) {
            pin.current.active = true;
            pin.current.top = top;
          }
          if (pin.current.active) setUnread(0);
        }
        read(el);
        if (!p.report) return;
        clearTimeout(report.current);
        report.current = setTimeout(() => notify.current({ ev: "scroll", value: { top: el.scrollTop, left: el.scrollLeft,
          view: { w: el.clientWidth, h: el.clientHeight }, content: { w: el.scrollWidth, h: el.scrollHeight } } }), 120);
      }}>{children}</div>
    {edges.down && dock ? <div className="sf-scroll-dock"><ScrollJump aria-label={unread ? `Jump to end, ${unread} new` : "Jump to end"} onClick={() => {
      pin.current.active = true;
      followEnd(view.current!);
      setUnread(0);
    }}>{unread ? `${unread} new ` : null}</ScrollJump></div> : edges.down && fade &&
      <button type="button" className="sf-scroll-more on" onClick={() => view.current!.scrollBy({ top: view.current!.clientHeight * 0.85 })}>
        {edges.more ? `${edges.more} more${noun ? ` ${noun}` : ""}` : "More"} ↓</button>}
  </div>;
}

export const panes = {
  split: { props: ["variant", "dir", "sizes", "h", "active"], View: Split },
  scroll: { props: ["variant", "stick", "pinned", "bar", "gap", "noun", "report"], View: Scroll },
} satisfies Renderers;
