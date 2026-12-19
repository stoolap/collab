import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { classes, localButton, text, type NodeView } from "../common";
import { Icon } from "./symbols";

const closeDelay = 160;
const states = { p: "done", r: "active", f: "failed" } as const;
type Open = "hover" | "pinned" | null;

export function BackgroundRow({ node, attrs, children }: NodeView) {
  return <button {...attrs} type="button" data-status={text(node.props.status)}>{children}</button>;
}

export function BackgroundJobs({ node, attrs, children, canAct, emit }: NodeView) {
  const segments = text(node.props.states) ?? "";
  const failed = segments.includes("f");
  const [open, setOpen] = useState<Open>(null);
  const mode = useRef<Open>(null);
  const leave = useRef<number>(undefined);
  const button = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const output = useRef({ canAct, emit });
  output.current = { canAct, emit };
  const popupId = useId();
  const surface = open ? button.current?.closest<HTMLElement>(".sf-surface") : null;
  const change = (next: Open) => {
    const before = mode.current;
    if (before === next || (next !== null && !output.current.canAct())) return;
    mode.current = next;
    setOpen(next);
    if (!!before !== !!next && output.current.canAct()) output.current.emit({ ev: "action", act: "background.open", value: !!next });
  };
  const enter = () => window.clearTimeout(leave.current);
  const depart = () => {
    enter();
    leave.current = window.setTimeout(() => { if (mode.current === "hover") change(null); }, closeDelay);
  };
  useEffect(() => () => window.clearTimeout(leave.current), []);
  useLayoutEffect(() => {
    const anchor = button.current, card = popup.current;
    if (!surface || !anchor || !card) return;
    const scope = surface.getRootNode();
    const doc = surface.ownerDocument;
    const viewport = anchor.closest<HTMLElement>(".sf-main-viewport");
    const dock = surface.querySelector<HTMLElement>(":scope > .sf-dock");
    const place = () => {
      const frame = surface.getBoundingClientRect(), target = anchor.getBoundingClientRect();
      const view = viewport?.getBoundingClientRect() ?? frame;
      const bottom = Math.min(view.bottom, dock?.getBoundingClientRect().top ?? view.bottom);
      if (target.bottom <= view.top || target.top >= bottom) { change(null); return; }
      const inset = 8;
      card.style.width = `min(var(--theme-task-list-width), ${Math.max(0, frame.width - 2 * inset)}px)`;
      const width = card.getBoundingClientRect().width;
      card.style.left = `${Math.min(Math.max(inset, target.left - frame.left), frame.width - width - inset)}px`;
      card.style.bottom = `${frame.bottom - target.top + inset}px`;
      card.style.setProperty("--ck-room", `${Math.max(0, target.top - view.top - 2 * inset)}px`);
    };
    const outside = (event: Event) => {
      const path = event.composedPath();
      if (!path.includes(anchor) && !path.includes(card)) change(null);
    };
    const escape = (key: KeyboardEvent) => {
      // A job detail replaces its focused row. Escape still closes the card.
      if (key.key !== "Escape" || key.isComposing || (!key.composedPath().includes(surface) && key.target !== doc.body)) return;
      key.preventDefault();
      key.stopPropagation();
      change(null);
      anchor.focus({ preventScroll: true });
    };
    place();
    const sizes = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    for (const el of [surface, viewport, dock, anchor]) if (el) sizes?.observe(el);
    scope.addEventListener("scroll", place, true);
    doc.addEventListener("keydown", escape, true);
    doc.addEventListener("pointerdown", outside, true);
    return () => {
      sizes?.disconnect();
      scope.removeEventListener("scroll", place, true);
      doc.removeEventListener("keydown", escape, true);
      doc.removeEventListener("pointerdown", outside, true);
    };
  }, [surface]);
  return <div {...attrs}>
    <button ref={button} className={classes("sf-background-mark", failed && "failed")} type="button"
      aria-expanded={!!open} aria-controls={open ? popupId : undefined}
      onPointerEnter={event => { enter(); if (event.pointerType === "mouse" && !mode.current) change("hover"); }}
      onPointerLeave={depart} {...localButton(() => change(mode.current === "pinned" ? null : "pinned"))}>
      <Icon name="list-checks" /><span className="sf-member-task-bars" aria-hidden="true">{Array.from(segments, (state, i) =>
        <i key={i} data-state={states[state as keyof typeof states]} />)}</span><span>{segments.length} background</span>
    </button>
    {surface && createPortal(<div ref={popup} id={popupId} className="sf-checklist sf-ck-pop sf-background-pop" role="group" aria-label="Background jobs"
      onPointerEnter={enter} onPointerLeave={depart}>
      {node.props.open ? children : <span>Loading jobs…</span>}
    </div>, surface)}
  </div>;
}
