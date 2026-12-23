import { memo, type CSSProperties, useLayoutEffect, useRef, useState } from "react";
import { object } from "../../engine";
import { attrsFor, classes, extent, number, pick, text, token, type NodeView, type Renderers } from "../common";
import type { ThoughtBlock, ThoughtSplit } from "../content/markdown-tokens";
import { revealFocus } from "../effects";
import { readThought, thoughtAfter, thoughtBefore, thoughtBodyId, thoughtLive, thoughtSection } from "./thought-model";
import { markdownBlocks, MarkdownTitle } from "./markdown";
import { spans, visibleText } from "./text";
import { Icon } from "./symbols";
import { WorkActor, workActor } from "./work-meta";
import { ReviewCapsule } from "./review";

const gap = (value: unknown) => `gap-${token(value) ?? "none"}`;

function Stack({ node: { props: p, kind }, attrs, children }: NodeView) {
  const align = pick(p.align, ["start", "center", "end", "baseline", "stretch"]);
  const justify = pick(p.justify, ["between", "end"]);
  const tip = p.role === "collab.view.composer.watch" ? attrs.title : undefined;
  return <div {...attrs} title={tip ? "" : attrs.title} data-tip={tip} aria-description={tip}
    data-status={text(p.status)} className={classes(attrs.className, gap(p.gap), align && `al-${align}`, justify && `js-${justify}`,
    p.wrap === true && "wrap", kind === "col" && "cb-stack", number(p.grow) ? "cb-growing" : !children.length && "cb-void")}>{children}</div>;
}

type Line = { top: number; bottom: number };

function mergeLines(boxes: Line[]): Line[] {
  boxes.sort((a, b) => a.top - b.top);
  const lines: Line[] = [];
  for (const box of boxes) {
    const last = lines.at(-1);
    if (last && box.top < last.bottom - 1) last.bottom = Math.max(last.bottom, box.bottom);
    else lines.push({ ...box });
  }
  return lines;
}

/** The visual lines of el's text and pictures, top to bottom: boxes that share a line are one line.
 * A text box grows to its whole line-height, so a line ends where the next one may start.
 * The walk starts at el's start, or its end, and stops once it has found more than `most` lines. */
export function textLines(el: Element, most = Infinity, fromEnd = false): Line[] {
  const boxes: Line[] = [];
  const range = document.createRange();
  const leading = new Map<Element, number>();
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
  if (fromEnd) while (walk.lastChild());
  const next = () => fromEnd ? walk.previousNode() : walk.nextNode();
  for (let node = fromEnd ? walk.currentNode : next(); node && node !== el; node = next()) {
    const text = node instanceof Text && node.parentElement;
    const rects = text ? (range.selectNodeContents(node), range.getClientRects())
      : node instanceof HTMLImageElement || node instanceof SVGSVGElement || node instanceof HTMLCanvasElement ? node.getClientRects() : [];
    let line = 0;
    if (text) {
      line = leading.get(text) ?? Number.parseFloat(getComputedStyle(text).lineHeight);
      leading.set(text, line);
    }
    for (const { top, bottom } of rects) {
      const extra = Math.max(0, ((line || 0) - (bottom - top)) / 2);
      if (bottom > top) boxes.push({ top: top - extra, bottom: bottom + extra });
    }
    if (boxes.length > most) {
      const lines = mergeLines(boxes);
      if (lines.length > most) return lines;
    }
  }
  return mergeLines(boxes);
}

/** A preview's cut: its height shows `lines` whole lines of el from the start, or from the end; no height when every line fits. */
export type Clip = { height?: number; hidden: number };

/** Past the cut, at most `counted` lines are measured; the rest are counted by their height in lines of the last one measured.
 * Output of even lines (a command's) needs only the line after the cut, so a growing stream's cost stays flat. */
export function clipLines(el: HTMLElement, lines: number, fromEnd = false, counted = Infinity): Clip {
  const most = lines + counted;
  const found = textLines(el, most, fromEnd);
  if (found.length <= lines) return { hidden: 0 };
  // Line boxes in el's scrolled content, from its top edge.
  const top = el.getBoundingClientRect().top - el.scrollTop;
  let hidden = found.length - lines;
  if (found.length > most) {
    const style = getComputedStyle(el), far = fromEnd ? found[0] : found.at(-1)!;
    const rest = fromEnd ? far.top - (top + Number.parseFloat(style.paddingTop))
      : top + el.scrollHeight - Number.parseFloat(style.paddingBottom) - far.bottom;
    hidden += Math.max(0, Math.round(rest / (far.bottom - far.top)));
  }
  return { hidden, height: fromEnd ? Math.floor(el.scrollHeight - (found[found.length - lines].top - top)) : Math.ceil(found[lines - 1].bottom - top) };
}

export const sameClip = (prior: Clip | undefined, next: Clip) => prior && prior.height === next.height && prior.hidden === next.hidden ? prior : next;

function Section(view: NodeView) {
  return thoughtSection(view.node) ? <ThoughtSection {...view} /> : <Disclosure {...view} />;
}

const ThoughtLine = memo(function ThoughtLine({ step, index, links, windowHidden, streaming, showHead, author, actor, lead, collapsible, press, emit, sectionKey, pin }: {
  step: ThoughtBlock; index: number; links: number; windowHidden: boolean; streaming: boolean; showHead: boolean; author?: string;
  actor?: ReturnType<typeof workActor>; lead?: boolean;
  collapsible: boolean; sectionKey?: string; pin?: NonNullable<NodeView["thought"]>["pin"];
} & Pick<NodeView, "press" | "emit">) {
  const [closed, setClosed] = useState(false);
  const hidden = collapsible && closed;
  const toggle = () => {
    setClosed(!hidden);
    pin?.(index, hidden);
    emit({ ev: "toggle", collapsed: !hidden, ...(sectionKey !== undefined ? { key: sectionKey } : {}) });
  };
  const before = !!(links & thoughtBefore), after = !!(links & thoughtAfter);
  const stepHead = actor !== undefined || lead !== undefined;
  return <div className={classes("cb-thought-step", (!!step.title || hidden) && "titled", before && "links-before", after && "links-after")}
    data-thought-step={index} data-work-head={stepHead ? "" : undefined} data-solo={actor && lead === undefined ? "" : undefined} hidden={windowHidden}>
    <div className={classes("cb-section-head", stepHead && "cb-step-head")} role={collapsible ? "button" : undefined} tabIndex={collapsible ? 0 : undefined}
      data-trail={lead !== undefined ? "" : undefined} data-lead={actor && (lead ?? true) ? "" : undefined} data-solo={actor && lead === undefined ? "" : undefined}
      aria-expanded={collapsible ? !hidden : undefined} aria-label={collapsible ? (actor ? `${text(actor.text)} · Thought${step.title ? ` · ${step.title}` : ""}` : !step.title ? "Thought" : undefined) : undefined}
      {...(collapsible ? press(current => current.props.collapsible === true ? "toggle" : undefined, toggle) : {})}>
      {stepHead ? <WorkActor actor={actor} lead={lead ?? true} /> :
        <span className="cb-thought-marker" aria-hidden="true">{before ? <i /> : <Icon name="brain" />}</span>}
      {hidden && <span className="cb-thought-label">Thought</span>}
      {step.title && <div className="cb-head">{author && `${author} · `}<MarkdownTitle title={step.title} /></div>}
      {hidden && <Icon name="chevron-right" />}
    </div>
    <div className="cb-section-body cb-stack" hidden={hidden}>
      {!step.pending && markdownBlocks(step.parts, streaming, showHead, !step.title && author ? `${author} · ` : undefined)}
    </div>
  </div>;
});

function ThoughtSection(view: NodeView) {
  const { node, attrs, useNodeValue, thought, press, emit } = view;
  const p = node.props;
  const body = useNodeValue(thoughtBodyId(node) ?? "", item => item);
  const prior = useRef<ThoughtSplit | undefined>(undefined);
  if (body?.kind !== "md") return <Disclosure {...view} legacyThought />;
  const collapsible = p.collapsible === true;
  const live = thoughtLive(node, body);
  const actor = workActor(p.actor);
  const author = actor ? undefined : text(p.author);
  const parsed = prior.current = readThought(body, live, prior.current);
  return <div {...attrs}><div {...attrsFor(body, true)}>
    {parsed.steps.map((step, index) => <ThoughtLine key={index} step={step} index={index} windowHidden={thought?.hidden?.has(index) === true}
      links={thought ? thought.links[index] ?? 0 : (index ? thoughtBefore : 0) | (index < parsed.steps.length - 1 ? thoughtAfter : 0)}
      streaming={live && index === parsed.steps.length - 1} showHead={body.props.head === "always"}
      collapsible={collapsible} author={author} actor={actor} lead={thought?.leads[index]} press={press} emit={emit} sectionKey={text(p.key)} pin={thought?.pin} />)}
  </div></div>;
}

function Disclosure({ node, attrs, child, canAct, emit, press, thought, useNodeValue, legacyThought = false }: NodeView & { legacyThought?: boolean }) {
  const { kind, props: p } = node;
  const card = kind === "card";
  const review = p.role === "collab.view.review.handover" || p.role === "collab.view.review.sent-back";
  // A review card's title stays on one line; its tooltip has the whole text.
  const title = review ? node.children.find(id => id.endsWith(".title")) : undefined;
  const tip = useNodeValue(title ?? "", item => item ? visibleText(item.props.spans ?? item.props.text) : "");
  const initial = !legacyThought && p.collapsed === true;
  const [fold, setFold] = useState({ initial, closed: initial });
  if (fold.initial !== initial) setFold({ initial, closed: initial });
  const collapsible = p.collapsible === true;
  const closed = collapsible && (fold.initial === initial ? fold.closed : initial);
  const lines = card && p.preview === "auto" ? 10 : card && typeof p.preview === "object" && p.preview && "lines" in p.preview
    ? Math.floor(number(p.preview.lines) ?? 0) : 0;
  const headId = node.children.find(id => id === p.head);
  const endId = card ? node.children.find(id => id === p.end && id !== headId) : undefined;
  const status = pick(p.status, ["pending", "running", "done", "error", "cancelled"]);
  const body = useRef<HTMLDivElement>(null);
  // The preview ends at the bottom of its last whole line; until measured it falls back to lines of --cb-lh.
  const [clip, setClip] = useState<Clip>();
  useLayoutEffect(() => {
    if (!closed || !lines || !body.current || typeof ResizeObserver === "undefined") return;
    const el = body.current;
    const measure = () => {
      const next = clipLines(el, lines);
      setClip(prior => sameClip(prior, next));
    };
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    for (const child of el.children) observer.observe(child);
    return () => observer.disconnect();
  }, [closed, lines, node.children]);
  const toggle = () => {
    if (!canAct()) return;
    setFold({ initial, closed: !closed });
    if (legacyThought) thought?.pin(0, closed);
    emit({ ev: "toggle", collapsed: !closed, ...(typeof p.key === "string" ? { key: p.key } : {}) });
  };
  const reveal = useRef<Element | null>(null);
  useLayoutEffect(() => {
    if (closed) return;
    if (reveal.current) revealFocus(reveal.current);
    reveal.current = null;
  }, [closed]);
  const handlers = press(current => current.props.collapsible === true ? "toggle" : undefined, toggle);
  const more = closed && lines > 0 && !!clip?.hidden && <button type="button" className="cb-more" {...handlers}>Show all {clip.hidden} more {clip.hidden === 1 ? "line" : "lines"}<Icon name="chevron-down" /></button>;
  const clamp = lines && (!clip || clip.height) ? { "--cb-clamp": clip?.height ? `${clip.height}px` : `calc(${lines} * var(--cb-lh))` } : {};
  if (review) {
    const actor = workActor(p.actor);
    const note = node.children.find(id => id.endsWith(".note"));
    const shot = node.children.find(id => id.endsWith(".shot"));
    const ordered = node.children.filter(id => id !== headId && id !== endId && id !== title && id !== note && id !== shot);
    // A note that fits in its preview has nothing to fold: the head is no control then.
    const folds = collapsible && !!note && (!closed || !clip || clip.hidden > 0);
    return <div {...attrs} style={{ ...attrs.style, ...clamp } as CSSProperties} className={classes(attrs.className, "cb-review-card")} data-review-state={text(p.reviewState)}>
      <div className="cb-step-head" data-solo="" data-lead={actor ? "" : undefined}
        role={folds ? "button" : undefined} tabIndex={folds ? 0 : undefined}
        aria-expanded={folds ? !closed : undefined} aria-label={folds && actor ? `${text(actor.text)} · ${text(p.head)}` : undefined}
        {...(folds ? handlers : {})}>
        <WorkActor actor={actor} lead />
        <strong>{spans(p.head)}</strong>
      </div>
      {title && <div className="cb-handover-title" title={tip || undefined}>{child(title)}</div>}
      {p.reviewState !== undefined && <div className="cb-review-capsule"><ReviewCapsule state={text(p.reviewState)} reviewer={text(p.reviewer)} /></div>}
      <div className="cb-review-detail cb-stack">
        {note && <div className="cb-review-note" data-folded={closed ? "" : undefined} ref={body} onFocus={event => {
          // A link under the fold is still in the tab order, and focus may already have scrolled the clip to it.
          const note = event.currentTarget;
          if (!folds || !closed || event.target.getBoundingClientRect().bottom + note.scrollTop <= note.getBoundingClientRect().bottom) return;
          note.scrollTop = 0;
          reveal.current = event.target;
          toggle();
        }}>{child(note)}</div>}
        {more}
        {shot && child(shot)}
        {ordered.map(child)}
        {endId && child(endId)}
      </div>
    </div>;
  }
  const head = headId ? child(headId) : spans(p.head);
  const icon = card && text(p.icon);
  const hasHead = head != null || collapsible || !!(card && (status || p.meta || endId));
  const bodyAction = ({ props }: typeof node) => props.collapsible === true && object(props.actions) && props.actions.click === "toggle" ? "toggle" : undefined;
  const bodyPress = card && bodyAction(node) ? press(bodyAction, toggle) : undefined;
  const isControl = (target: EventTarget) => target instanceof Element && target.closest("button, a, input, select, textarea, [role=button], [contenteditable]");
  return <div {...attrs} style={{ ...attrs.style, ...clamp } as CSSProperties}
    className={classes(attrs.className, collapsible && "collapsible", closed && "collapsed", closed && (lines ? "clamped" : "nopreview"),
      card && p.inset === true && "inset", card && p.variant === "bare" && "bare", card && p.selected === true && "selected",
      card && !hasHead && "nohead", card && !icon && "noic")}>
    {hasHead && <div
      className={classes(`cb-${kind}-head`, card && !!p.meta && "meta")}
      role={collapsible ? "button" : undefined} tabIndex={collapsible ? 0 : undefined} aria-expanded={collapsible ? !closed : undefined}
      {...(collapsible ? handlers : {})}>
      {legacyThought ? <Icon name="brain" /> : !card && collapsible && <span className="cb-chev" aria-hidden="true" />}
      {icon && <span className="cb-card-ic" aria-hidden="true"><Icon name={icon} /></span>}
      <div className="cb-head">{head}</div>
      {card && p.meta != null && <span className="cb-card-meta">{spans(p.meta)}</span>}
      {endId && <div className="cb-card-end" onPointerDown={e => e.stopPropagation()} onClick={e => e.stopPropagation()}>{child(endId)}</div>}
      {card && status && <span className={`cb-chip st-${status}`}>{({ pending: "Pending", running: "Running", done: "Done", error: "Failed", cancelled: "Cancelled" })[status]}</span>}
      {card && collapsible && <span className="cb-chev" aria-hidden="true" />}
    </div>}
    <div className={classes(`cb-${kind}-body cb-stack`, !!bodyPress && "cb-act")} ref={body}
      onPointerDown={bodyPress && (e => {
        if (isControl(e.target)) return;
        e.stopPropagation();
        bodyPress.onPointerDown(e);
      })}
      onPointerCancel={bodyPress?.onPointerCancel}
      onClick={bodyPress && (e => {
        if (isControl(e.target)) return;
        e.stopPropagation();
        bodyPress.onClick(e);
      })}>{node.children.filter(id => id !== headId && id !== endId).map(child)}</div>
    {more}
  </div>;
}

function Rule({ node, attrs, child }: NodeView) {
  const { label, variant, end, time, icon } = node.props;
  const look = pick(variant, ["note", "pin"]);
  const endId = node.children.find(id => id === end);
  const labelNode = <span className={`cb-rule-${look === "pin" ? "pill" : "label"}`}>
    {typeof icon === "string" && icon && <span className="cb-rule-ic" aria-hidden="true"><Icon name={icon} /></span>}{spans(label)}
    {look !== "note" && text(time) && <span className="cb-rule-time"> · {text(time)}</span>}
  </span>;
  return <div {...attrs} role={endId ? "group" : "separator"} className={classes(attrs.className, look && `v-${look}`, look === "note" && !!endId && "framed")}>
    {labelNode}{look === "note" && text(time) && <span className="cb-rule-time">{text(time)}</span>}
    {endId && <span className="cb-rule-end">{child(endId)}</span>}
  </div>;
}

function Spacer({ node, attrs }: NodeView) {
  return <div {...attrs} className={`${attrs.className} sz-${token(node.props.size) ?? "md"}`} aria-hidden="true" />;
}

function Empty({ node: { props: p }, attrs, children }: NodeView) {
  const variant = pick(p.variant, ["inline", "drop"]) ?? "center";
  return <div {...attrs} role="status" data-variant={variant} className={classes(attrs.className, variant === "inline" && p.frame === true && "framed", variant === "drop" && p.over === true && "over")}>
    <div className="cb-empty-in">
      {p.icon !== "" && <span className="cb-empty-ic" aria-hidden="true">{typeof p.icon === "string" ? <Icon name={p.icon} /> : variant === "drop" ? "+" : "◇"}</span>}
      <div className="cb-empty-copy"><div className="cb-empty-title">{spans(p.title)}</div><div className="cb-empty-text">{spans(p.text)}</div></div>
      {children.length > 0 && <div className="cb-empty-acts">{children}</div>}
    </div>
  </div>;
}

const stackProps = ["gap", "align", "justify", "wrap"];
const foldProps = ["head", "collapsible", "collapsed"];
export const layout = {
  // A reply's `at` is taken and not drawn: the web draws no live clock on it.
  col: { props: [...stackProps, "at", "memberOfDay", "usageLimit", "performance", "typed"], View: Stack }, row: { props: stackProps, View: Stack },
  section: { props: [...foldProps, "took", "author", "actor"], View: Section },
  card: { props: [...foldProps, "end", "icon", "meta", "status", "preview", "selected", "inset", "variant", "actor", "reviewState", "reviewer"], View: Disclosure },
  rule: { props: ["variant", "label", "time", "icon", "end"], View: Rule },
  spacer: { props: ["size"], View: Spacer },
  empty: { props: ["variant", "icon", "text", "frame", "over"], View: Empty },
} satisfies Renderers;

export { extent, gap };
