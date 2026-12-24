import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { classes, localButton, text, type NodeView } from "../common";
import { opener, returnFocus } from "../input/return-focus";
import { useStore } from "../view";
import { ProgressBars } from "./progress-bars";
import { Icon } from "./symbols";

const closeDelay = 160;
const states = { p: "done", r: "active", f: "failed" } as const;
type Open = "hover" | "pinned" | null;

export function BackgroundRow({ node, attrs, children }: NodeView) {
  return <button {...attrs} type="button" data-status={text(node.props.status)}>{children}</button>;
}

/** A name of more than ten characters is cut. The avatar before it gives a screen reader the whole name. */
export function BackgroundOwner({ node, attrs }: NodeView) {
  const name = [...(text(node.props.text) ?? "")];
  return <span {...attrs} aria-hidden="true">{name.length > 10 ? `${name.slice(0, 9).join("")}…` : name.join("")}</span>;
}

function JobAction({ icon, label, act, emit, canAct }: { icon: string; label: string; act: string } & Pick<NodeView, "emit" | "canAct">) {
  return <button type="button" className="cb-icon-action cb-background-act" aria-label={label} data-act={act}
    {...localButton(() => { if (canAct()) emit({ ev: "action", act }); })}>
    <Icon name={icon} /><span className="cb-rail-tip" role="tooltip">{label}</span>
  </button>;
}

/** One background job, open in the jobs card: a head row (state, `@member · id`, elapsed, outcome, Stop, Back), the
 *  command in at most two lines, then its CI run (child 1) or its plain log, which scrolls on its own from its end.
 *  With `run` it is a long run of the member's own call: no Stop, and `log` is a sentence, no output. */
export function BackgroundDetail({ node, attrs, children, canAct, emit }: NodeView) {
  const p = node.props;
  const status = text(p.status) ?? "running", run = p.run === true;
  const command = text(p.command) ?? "", path = text(p.path), log = text(p.log);
  const code = typeof p.exitCode === "number" ? p.exitCode : undefined;
  const outcome = status === "failed" ? (code ? `exit ${code}` : "failed") : undefined;
  const ci = children[1];
  // The body scrolls under the head and the command; a log opens at its end and follows it while read there.
  const out = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  useLayoutEffect(() => {
    const el = out.current;
    if (el && !ci && atEnd.current) el.scrollTop = el.scrollHeight;
  }, [log, ci]);
  return <div {...attrs} className={classes(attrs.className, "cb-background-detail")} data-status={status}>
    <div className="cb-background-head">
      <span className="cb-background-label" title={path}>{text(p.label)}</span>
      {children[0]}
      {outcome && <span className="cb-background-outcome">{outcome}</span>}
      {status === "running" && !run && <JobAction icon="square" label="Stop job" act="background.stop" emit={emit} canAct={canAct} />}
      <JobAction icon="arrow-left" label={run ? "Back to the list" : "Back to jobs"} act="background.back" emit={emit} canAct={canAct} />
    </div>
    {command && <code className="cb-background-command" title={command}>{command}</code>}
    {(ci || log !== undefined) && <div ref={out} className="cb-background-body" tabIndex={0} role="region" aria-label={run ? "Run progress" : "Job output"}
      onScroll={event => { const el = event.currentTarget; atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 2; }}>
      {ci ?? (run ? <p className="cb-background-note">{log}</p> : <pre className="cb-background-log">{log || "no output yet"}</pre>)}</div>}
  </div>;
}

export function BackgroundJobs({ node, attrs, children, canAct, emit }: NodeView) {
  const segments = text(node.props.states) ?? "";
  const [open, setOpen] = useState<Open>(null);
  const mode = useRef<Open>(null);
  const leave = useRef<number>(undefined);
  const button = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const output = useRef({ canAct, emit });
  output.current = { canAct, emit };
  const popupId = useId();
  const store = useStore();
  const surface = open ? button.current?.closest<HTMLElement>(".cb-surface") : null;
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
    const from = opener(anchor);
    const viewport = anchor.closest<HTMLElement>(".cb-main-viewport");
    const dock = surface.querySelector<HTMLElement>(":scope > .cb-dock");
    const place = () => {
      const frame = surface.getBoundingClientRect(), target = anchor.getBoundingClientRect();
      const view = viewport?.getBoundingClientRect() ?? frame;
      const bottom = Math.min(view.bottom, dock?.getBoundingClientRect().top ?? view.bottom);
      if (target.bottom <= view.top || target.top >= bottom) {
        // The stream can grow between the scroll event and the resize observer that follows its end.
        if (!viewport?.hasAttribute("data-following")) change(null);
        return;
      }
      const inset = 8;
      card.style.width = `min(var(--theme-background-list-width), ${Math.max(0, frame.width - 2 * inset)}px)`;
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
      returnFocus(from, anchor, store?.keys, card);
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
  // The long runs of the members' own calls: beside the background jobs, not among them.
  const runs = typeof node.props.runs === "number" ? node.props.runs : 0;
  const name = runs === 0 ? "Background jobs" : segments ? "Runs and background jobs" : "Runs";
  let running = 0, failed = 0;
  const bars = Array.from(segments, state => {
    if (state === "r") running++;
    if (state === "f") failed++;
    return states[state as keyof typeof states];
  });
  return <div {...attrs}>
    <button ref={button} className="cb-background-mark" type="button"
      aria-expanded={!!open} aria-controls={open ? popupId : undefined}
      onPointerEnter={event => { enter(); if (event.pointerType === "mouse" && !mode.current) change("hover"); }}
      onPointerLeave={depart} {...localButton(() => change(mode.current === "pinned" ? null : "pinned"))}>
      <Icon name="list-checks" /><ProgressBars states={[...Array.from({ length: runs }, () => states.r), ...bars]} />
      <span>{runs > 0 && <>{runs} {runs === 1 ? "run" : "runs"}{segments && " · "}</>}
        {runs > 0 && !segments ? null : running > 0 ? <>{running}<span className="cb-background-word"> background</span></> : failed === 0 ? "Finished" : null}
        {failed > 0 && <span className="cb-background-failure-label">{running > 0 && " · "}<span className="cb-background-failures">{failed} failed</span></span>}</span>
    </button>
    {surface && createPortal(<div ref={popup} id={popupId} className="cb-checklist cb-ck-pop cb-background-pop" role="group" aria-label={name}
      onPointerEnter={enter} onPointerLeave={depart}>
      {node.props.open ? children : <span>Loading jobs…</span>}
    </div>, surface)}
  </div>;
}
