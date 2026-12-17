import { memo, type CSSProperties, useLayoutEffect, useRef, useState } from "react";
import { object } from "../../engine";
import { attrsFor, classes, extent, number, pick, text, token, type NodeView, type Renderers } from "../common";
import type { ThoughtBlock, ThoughtSplit } from "../content/markdown-tokens";
import { readThought, thoughtBodyId, thoughtLive, thoughtSection } from "./thought-model";
import { markdownBlocks, MarkdownTitle } from "./markdown";
import { spans } from "./text";
import { Icon } from "./symbols";

const gap = (value: unknown) => `gap-${token(value) ?? "none"}`;

function Stack({ node: { props: p, kind }, attrs, children }: NodeView) {
  const align = pick(p.align, ["start", "center", "end", "baseline", "stretch"]);
  const justify = pick(p.justify, ["between", "end"]);
  return <div {...attrs} data-status={text(p.status)} className={classes(attrs.className, gap(p.gap), align && `al-${align}`, justify && `js-${justify}`,
    p.wrap === true && "wrap", kind === "col" && "sf-stack", number(p.grow) ? "sf-growing" : !children.length && "sf-void")}>{children}</div>;
}

type Line = { top: number; bottom: number };

/** The visual lines of el's text and pictures, top to bottom: boxes that share a line are one line.
 * A text box grows to its whole line-height, so a line ends where the next one may start. */
export function textLines(el: Element): Line[] {
  const boxes: Line[] = [];
  const range = document.createRange();
  const leading = new Map<Element, number>();
  const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
  for (let node = walk.nextNode(); node; node = walk.nextNode()) {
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
  }
  boxes.sort((a, b) => a.top - b.top);
  const lines: Line[] = [];
  for (const box of boxes) {
    const last = lines.at(-1);
    if (last && box.top < last.bottom - 1) last.bottom = Math.max(last.bottom, box.bottom);
    else lines.push({ ...box });
  }
  return lines;
}

function Section(view: NodeView) {
  return thoughtSection(view.node) ? <ThoughtSection {...view} /> : <Disclosure {...view} />;
}

const ThoughtLine = memo(function ThoughtLine({ step, index, windowHidden, streaming, showHead, author, collapsible, press, emit, sectionKey, pin }: {
  step: ThoughtBlock; index: number; windowHidden: boolean; streaming: boolean; showHead: boolean; author?: string;
  collapsible: boolean; sectionKey?: string; pin?: NonNullable<NodeView["thought"]>["pin"];
} & Pick<NodeView, "press" | "emit">) {
  const [closed, setClosed] = useState(false);
  const hidden = collapsible && closed;
  const toggle = () => {
    setClosed(!hidden);
    pin?.(index, hidden);
    emit({ ev: "toggle", collapsed: !hidden, ...(sectionKey !== undefined ? { key: sectionKey } : {}) });
  };
  return <div className={classes("sf-thought-step", !!step.title && "titled")} data-thought-step={index} hidden={windowHidden}>
    <div className="sf-section-head" role={collapsible ? "button" : undefined} tabIndex={collapsible ? 0 : undefined}
      aria-expanded={collapsible ? !hidden : undefined} aria-label={collapsible && !step.title ? "Thought details" : undefined}
      {...(collapsible ? press(current => current.props.collapsible === true ? "toggle" : undefined, toggle) : {})}>
      <Icon name="brain" />
      {step.title && <div className="sf-head">{author && `${author} · `}<MarkdownTitle title={step.title} /></div>}
    </div>
    <div className="sf-section-body sf-stack" hidden={hidden}>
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
  const author = text(p.author);
  const parsed = prior.current = readThought(body, live, prior.current);
  return <div {...attrs}><div {...attrsFor(body, true)}>
    {parsed.steps.map((step, index) => <ThoughtLine key={index} step={step} index={index} windowHidden={thought?.hidden?.has(index) === true}
      streaming={live && index === parsed.steps.length - 1} showHead={body.props.head === "always"}
      collapsible={collapsible} author={author} press={press} emit={emit} sectionKey={text(p.key)} pin={thought?.pin} />)}
  </div></div>;
}

function Disclosure({ node, attrs, child, canAct, emit, press, thought, legacyThought = false }: NodeView & { legacyThought?: boolean }) {
  const { kind, props: p } = node;
  const card = kind === "card";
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
  // The preview ends at the bottom of its last whole line; until measured it falls back to lines of --sf-lh.
  const [clip, setClip] = useState<{ height?: number; hidden: number }>();
  useLayoutEffect(() => {
    if (!closed || !lines || !body.current || typeof ResizeObserver === "undefined") return;
    const el = body.current;
    const measure = () => {
      const found = textLines(el);
      const height = found.length > lines ? Math.ceil(found[lines - 1].bottom - el.getBoundingClientRect().top) : undefined;
      const hidden = Math.max(0, found.length - lines);
      setClip(prior => prior && prior.height === height && prior.hidden === hidden ? prior : { height, hidden });
    };
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    for (const child of el.children) observer.observe(child);
    measure();
    return () => observer.disconnect();
  }, [closed, lines, node.children]);
  const toggle = () => {
    if (!canAct()) return;
    setFold({ initial, closed: !closed });
    if (legacyThought) thought?.pin(0, closed);
    emit({ ev: "toggle", collapsed: !closed, ...(typeof p.key === "string" ? { key: p.key } : {}) });
  };
  const handlers = press(current => current.props.collapsible === true ? "toggle" : undefined, toggle);
  const head = headId ? child(headId) : spans(p.head);
  const icon = card && text(p.icon);
  const hasHead = head != null || collapsible || !!(card && (status || p.meta || endId));
  const bodyAction = ({ props }: typeof node) => props.collapsible === true && object(props.actions) && props.actions.click === "toggle" ? "toggle" : undefined;
  const bodyPress = card && bodyAction(node) ? press(bodyAction, toggle) : undefined;
  const isControl = (target: EventTarget) => target instanceof Element && target.closest("button, a, input, select, textarea, [role=button], [contenteditable]");
  return <div {...attrs} style={{ ...attrs.style, ...(lines && (!clip || clip.height) ? { "--sf-clamp": clip?.height ? `${clip.height}px` : `calc(${lines} * var(--sf-lh))` } : {}) } as CSSProperties}
    className={classes(attrs.className, collapsible && "collapsible", closed && "collapsed", closed && (lines ? "clamped" : "nopreview"),
      card && p.inset === true && "inset", card && p.variant === "bare" && "bare", card && p.selected === true && "selected",
      card && !hasHead && "nohead", card && !icon && "noic")}>
    {hasHead && <div
      className={classes(`sf-${kind}-head`, card && !!p.meta && "meta")}
      role={collapsible ? "button" : undefined} tabIndex={collapsible ? 0 : undefined} aria-expanded={collapsible ? !closed : undefined}
      {...(collapsible ? handlers : {})}>
      {legacyThought ? <Icon name="brain" /> : !card && collapsible && <span className="sf-chev" aria-hidden="true" />}
      {icon && <span className="sf-card-ic" aria-hidden="true"><Icon name={icon} /></span>}
      <div className="sf-head">{head}</div>
      {card && p.meta != null && <span className="sf-card-meta">{spans(p.meta)}</span>}
      {endId && <div className="sf-card-end" onPointerDown={e => e.stopPropagation()} onClick={e => e.stopPropagation()}>{child(endId)}</div>}
      {card && status && <span className={`sf-chip st-${status}`}>{({ pending: "Pending", running: "Running", done: "Done", error: "Failed", cancelled: "Cancelled" })[status]}</span>}
      {card && collapsible && <span className="sf-chev" aria-hidden="true" />}
    </div>}
    <div className={classes(`sf-${kind}-body sf-stack`, !!bodyPress && "sf-act")} ref={body}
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
    {closed && lines > 0 && !!clip?.hidden && <button type="button" className="sf-more" title={`Show all ${clip.hidden} more lines`} {...handlers}>{clip.hidden} more {clip.hidden === 1 ? "line" : "lines"}</button>}
  </div>;
}

function Rule({ node, attrs, child }: NodeView) {
  const { label, variant, end, time, icon } = node.props;
  const look = pick(variant, ["note", "pin"]);
  const endId = node.children.find(id => id === end);
  const labelNode = <span className={`sf-rule-${look === "pin" ? "pill" : "label"}`}>
    {typeof icon === "string" && icon && <span className="sf-rule-ic" aria-hidden="true"><Icon name={icon} /></span>}{spans(label)}
    {look !== "note" && text(time) && <span className="sf-rule-time"> · {text(time)}</span>}
  </span>;
  return <div {...attrs} role={endId ? "group" : "separator"} className={classes(attrs.className, look && `v-${look}`, look === "note" && !!endId && "framed")}>
    {labelNode}{look === "note" && text(time) && <span className="sf-rule-time">{text(time)}</span>}
    {endId && <span className="sf-rule-end">{child(endId)}</span>}
  </div>;
}

function Spacer({ node, attrs }: NodeView) {
  return <div {...attrs} className={`${attrs.className} sz-${token(node.props.size) ?? "md"}`} aria-hidden="true" />;
}

function Empty({ node: { props: p }, attrs, children }: NodeView) {
  const variant = pick(p.variant, ["inline", "drop"]) ?? "center";
  return <div {...attrs} role="status" data-variant={variant} className={classes(attrs.className, variant === "inline" && p.frame === true && "framed", variant === "drop" && p.over === true && "over")}>
    <div className="sf-empty-in">
      {p.icon !== "" && <span className="sf-empty-ic" aria-hidden="true">{typeof p.icon === "string" ? <Icon name={p.icon} /> : variant === "drop" ? "+" : "◇"}</span>}
      <div className="sf-empty-copy"><div className="sf-empty-title">{spans(p.title)}</div><div className="sf-empty-text">{spans(p.text)}</div></div>
      {children.length > 0 && <div className="sf-empty-acts">{children}</div>}
    </div>
  </div>;
}

const stackProps = ["gap", "align", "justify", "wrap"];
const foldProps = ["head", "collapsible", "collapsed"];
export const layout = {
  col: { props: stackProps, View: Stack }, row: { props: stackProps, View: Stack },
  section: { props: [...foldProps, "took", "author"], View: Section },
  card: { props: [...foldProps, "end", "icon", "meta", "status", "preview", "selected", "inset", "variant"], View: Disclosure },
  rule: { props: ["variant", "label", "time", "icon", "end"], View: Rule },
  spacer: { props: ["size"], View: Spacer },
  empty: { props: ["variant", "icon", "text", "frame", "over"], View: Empty },
} satisfies Renderers;

export { extent, gap };
