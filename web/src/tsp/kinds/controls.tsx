import { createContext, type CSSProperties, useContext, useId, useLayoutEffect, useMemo, useRef } from "react";
import { object, type Node } from "../../engine";
import { classes, extent, number, ownClick, pick, plain, text, type NodeView, type Renderers } from "../common";
import { DiffCells, DiffCounts, DiffPathHead } from "./diff";
import { PlanLine, TaskReviewLayout } from "./review";
import { spans } from "./text";
import { Icon, Keys, pixelMark } from "./symbols";
import { useStore } from "../view";
import type { ViewStore } from "../store";

const sizes = ["sm", "md"];
const action = (node: Node, gesture: "click" | "dblclick") => object(node.props.actions) ? text(node.props.actions[gesture]) || undefined : undefined;
const reviewLink = (target: EventTarget) => target instanceof Element && !!target.closest('a, [role="link"]');

function webAddress(href: unknown) {
  if (typeof href !== "string") return;
  try {
    const url = new URL(href);
    if ((url.protocol === "https:" || url.protocol === "http:") && url.hostname) return url.href;
  } catch { /* Keep the button's action for addresses that are not web links. */ }
}

function Button({ node, attrs, useNodeValue, canAct, press, emit }: NodeView) {
  const p = node.props;
  // A `buttons` group's size wins over the button's own.
  const groupSize = useNodeValue(node.parent, parent => parent?.kind === "buttons" ? pick(parent.props.size, sizes) : undefined);
  // Tern draws a sheet's close button as the key cap "esc"; the page draws an X at the normal button size (a small
  // icon-only button is only 22 px) and keeps the key in its title.
  const close = text(p.text) === "esc" && !text(p.icon);
  const label = close ? "" : text(p.text) ?? "";
  const icon = close ? "x" : text(p.icon);
  const reason = text(p.disabled);
  const disabled = p.disabled === true || !!reason;
  const busy = p.busy === true;
  const handlers = ownClick(press(current => current.props.disabled === true || text(current.props.disabled) || current.props.busy === true
    ? undefined : action(current, "click") ?? "click", act => emit({ ev: "action", act })));
  const keys = Array.isArray(p.keys) ? p.keys.map(text).filter(Boolean) : [];
  // The dialog's way out names Esc in the action row, not just in its title.
  const exit = p.role === "collab.view.dialog.exit";
  const store = useStore();
  // The program's focus comes with the frame that first draws the dialog, before this element exists.
  useLayoutEffect(() => { if (exit && store.focus === node.id) store.keys?.(); }, [exit, store, node.id]);
  const caps = exit ? keys : keys.filter(key => !/^esc(ape)?$/i.test(key!));
  const name = close ? "Close" : attrs["aria-label"] ?? (!label && icon ? attrs.title : undefined);
  const tip = reason ?? (close ? "Close  Esc" : attrs.title) ?? ((label || name) && keys.length ? `${label || name}  ${keys.join(" ")}` : name);
  const help = reason ?? (!close ? attrs.title : undefined);
  const description = help && help !== (name ?? label) ? help : keys.length > caps.length ? "Esc" : undefined;
  const descriptionId = useId();
  const appearance = {
    ...attrs, "aria-label": name,
    className: classes(attrs.className, !disabled && !busy && "cb-act", p.on === true && "on", disabled && "disabled", busy && "busy", !label && !!icon && "only-ic"),
    "data-variant": close ? "quiet" : pick(p.variant, ["primary", "quiet", "danger"]) ?? "default", "data-size": close ? "md" : groupSize ?? pick(p.size, sizes) ?? "md",
    title: tip ? "" : undefined, "data-tip": tip, "aria-describedby": description ? descriptionId : undefined,
  };
  const content = <>
    {busy ? <span className="cb-btn-ic"><span className="cb-orbit"><i /></span></span> : icon && <span className="cb-btn-ic"><Icon name={icon} /></span>}
    {label && <span className="cb-btn-label">{label}</span>}
    {caps.length > 0 && <Keys keys={caps} attrs={{ className: "cb-kbd" }} />}
    {description && <span id={descriptionId} hidden>{description}</span>}
  </>;
  const href = !disabled && !busy && action(node, "click") === "open" && webAddress(p.href);
  // Like a prose link, a native anchor reaches the viewer's opener without a group event.
  if (href && canAct()) return <a {...appearance} {...ownClick({})} href={href} target="_blank" rel="noopener noreferrer"
    onKeyDown={event => { if (event.key === "Enter") event.stopPropagation(); }}>{content}</a>;
  return <button type="button" {...appearance} {...handlers}
    aria-pressed={p.on === true ? true : undefined} aria-disabled={disabled || undefined} aria-busy={busy || undefined}>{content}</button>;
}

function ComposerAction({ node, attrs, press, emit }: NodeView) {
  const stop = node.props.role === "collab.view.composer.stop";
  const click = action(node, "click");
  const handlers = ownClick(press(current => action(current, "click"), act => emit({ ev: "action", act })));
  return <button type="button" {...attrs} {...handlers}
    className={classes(attrs.className, "cb-button only-ic", !!click && "cb-act")}
    data-variant={stop ? "danger" : "primary"}
    aria-label={attrs["aria-label"] ?? (stop ? "Stop" : "Send")} disabled={!click}>
    <span aria-hidden="true" className="cb-btn-ic"><Icon name={stop ? "square" : "corner-down-right"} /></span>
  </button>;
}

const composerAction = { props: [], View: ComposerAction, ownClick: true };
export const composerRoles = {
  "collab.view.composer.stop": composerAction,
  "collab.view.composer.send": composerAction,
} satisfies Renderers;

function Buttons({ node: { props: p }, attrs, children }: NodeView) {
  const variant = pick(p.variant, ["split", "toolbar"]) ?? "joined";
  return <div {...attrs} className={classes(attrs.className, "cb-tint")} data-variant={variant} data-size={pick(p.size, sizes) ?? "md"}
    role={variant === "toolbar" ? "toolbar" : "group"} aria-label={text(p.label) ?? attrs["aria-label"]}>{children}</div>;
}

// A virtual list's rows only select and activate (Tern elements/lists): their own actions are not wired.
// Rows are not virtualized here: every row stays mounted, as no program sends a list long enough to need it yet.
const ListMode = createContext({ virtual: false, selectable: false, inbox: false, plan: false, diff: false, files: false });

const matchScroll = new WeakMap<ViewStore, { id: string; top: number }>();

function List({ node, attrs, children, useNodeValue }: NodeView) {
  const p = node.props;
  const store = useStore();
  const inbox = p.role === "collab.view.inbox.matches";
  const plan = p.role === "collab.view.review.plan.lines";
  const diff = p.role === "collab.view.review.diff";
  const files = useContext(TaskReviewLayout) && p.key === "files";
  const fileKey = useNodeValue(diff ? `${node.parent}.files` : "", list => text(list?.props.selected));
  const file = useNodeValue(fileKey ?? "", row => row?.props);
  const virtual = useNodeValue(node.id, (self, lookup) => self?.props.virtual === true ||
    (self ? self.children.length > 200 && self.children.every(id => lookup(id)?.kind === "item") : false));
  const scroller = useRef<HTMLDivElement>(null);
  const lines = object(p.max) ? number(p.max.lines) : undefined;
  const share = typeof p.max === "number" && p.max > 0 ? p.max : undefined;
  const max = lines ? `calc(${lines} * var(--cb-row))` : share ? `${share * 100}vh` : undefined;
  const viewport = !!max || !!attrs.style?.maxHeight || !!number(p.grow) || p.grow === true;
  const selected = text(p.selected);
  // SDK handlers are not on the wire. A list that reports a selection looks interactive;
  // a plain list can just display data, as the usage breakdown does.
  const selectable = selected !== undefined;
  // The review has a distinct action on each line, even for a long patch.
  const mode = useMemo(() => ({ virtual: virtual && !diff, selectable, inbox, plan, diff, files }), [virtual, selectable, inbox, plan, diff, files]);
  useLayoutEffect(() => {
    const view = scroller.current;
    const rows = selected && viewport ? view?.firstElementChild?.children ?? [] : [];
    const row = [...rows].find((el): el is HTMLElement => el instanceof HTMLElement && el.dataset.id === selected);
    if (!view || !row) return;
    const top = row.offsetTop - view.offsetTop, bottom = top + row.offsetHeight;
    if (top < view.scrollTop) view.scrollTop = top;
    else if (bottom > view.scrollTop + view.clientHeight) view.scrollTop = bottom - view.clientHeight;
  }, [selected, max, viewport]);
  useLayoutEffect(() => {
    const view = scroller.current;
    if (!inbox || !view) return;
    const saved = matchScroll.get(store);
    if (saved?.id === node.id) view.scrollTop = saved.top;
  }, [inbox, node.id, store]);
  const empty = !node.children.length;
  return <div {...attrs} role="listbox" tabIndex={inbox ? -1 : undefined}
    aria-label={inbox ? "Message search results" : files ? "Files" : diff ? "Changed lines" : undefined}
    aria-activedescendant={inbox && selected || undefined} className={classes(attrs.className, viewport && "cb-viewport", files && "cb-review-files")}>
    {files && <div className="cb-review-files-head"><strong>Files</strong> {node.children.length}</div>}
    {file && <DiffPathHead dir={plain(file.detail)} name={plain(file.label)} counts={plain(file.value)} />}
    <div ref={scroller} className={classes("cb-list-scroll", empty && "cb-hidden")} style={{ maxHeight: max }}
      onScroll={inbox ? e => { matchScroll.set(store, { id: node.id, top: e.currentTarget.scrollTop }); } : undefined}>
      <div className="cb-list-slot"><ListMode.Provider value={mode}>{children}</ListMode.Provider></div>
    </div>
    <div className={classes("cb-list-empty", (!empty || p.empty == null) && "cb-hidden")}>{spans(p.empty)}</div>
  </div>;
}

// The list's `filter` marks the label: the first case-insensitive occurrence of the trimmed query,
// else the characters of a fuzzy subsequence match, adjacent ones merged.
export function hits(label: string, query: string): [number, number][] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const lower = label.toLowerCase();
  const at = lower.indexOf(q);
  if (at >= 0) return [[at, at + q.length]];
  const runs: [number, number][] = [];
  let i = 0;
  for (const ch of q) {
    i = lower.indexOf(ch, i);
    if (i < 0) return [];
    const last = runs.at(-1);
    if (last && last[1] === i) last[1] = i + ch.length;
    else runs.push([i, i + ch.length]);
    i += ch.length;
  }
  return runs;
}

const inboxDecisions = { approval: "Needs approval", review: "Needs review", answer: "Needs answer" } as const;

function InboxItem({ row, detail, mark, value }: { row: Record<string, unknown>; detail: unknown; mark: ReturnType<typeof pixelMark>; value?: unknown }) {
  const { state } = row;
  const decision = state === "approval" || state === "review" || state === "answer" ? state : undefined;
  const kind = text(row.kind);
  const count = number(row.count) ?? 1;
  return <>
    {mark}
    <div className="cb-inbox-item-body">
      <div className="cb-inbox-item-head">
        <span className="cb-inbox-item-author">
          <span className="cb-inbox-item-name">@{text(row.name)}</span>
          {kind && <span className="cb-inbox-item-kind">{kind}</span>}
        </span>
        <span className="cb-inbox-item-time">
          {decision && <span className="cb-inbox-item-tag" data-state={decision}>{inboxDecisions[decision]}</span>}
          {row.unread === true && <span className="cb-inbox-item-unread" role="img" aria-label="Unread" />}
          {text(row.time)}
        </span>
      </div>
      <div className="cb-inbox-item-summary">
        <span className="cb-inbox-item-preview">{spans(detail)}</span>
        {value ? <span className="cb-inbox-item-count">{spans(value)}</span> : count > 1 && <span className="cb-inbox-item-count">{count}</span>}
      </div>
    </div>
  </>;
}

function Item({ node, attrs, children, useNodeValue, canAct, emit, press }: NodeView) {
  const p = node.props;
  const list = useNodeValue(node.parent, parent => parent?.kind === "list" ? parent.id : undefined);
  const selected = useNodeValue(node.parent, parent => parent?.kind === "list" && parent.props.selected === node.id);
  const filter = useNodeValue(node.parent, parent => parent?.kind === "list" ? text(parent.props.filter) : undefined);
  const mode = useContext(ListMode);
  const virtual = mode.virtual && list !== undefined;
  const disabled = p.disabled === true;
  // The item's own action, or undefined for the row's default gesture.
  const itemAction = (current: Node, gesture: "click" | "dblclick") => virtual ? undefined : action(current, gesture);
  const send = (act: string | undefined, gesture: "select" | "activate") =>
    emit(act === undefined ? { ev: gesture, id: list ?? node.id, item: node.id } : { ev: "action", act });
  // "" marks the default gesture: an action name is never empty.
  const click = ownClick(press(current => current.props.disabled === true ? undefined : itemAction(current, "click") ?? "",
    act => send(act || undefined, "select")));
  const label = plain(p.label);
  const dir = mode.files ? plain(p.detail) : "";
  const path = dir ? `${dir}/${label}` : label;
  const icon = text(p.icon);
  // A mark that names an icon has no pixel face.
  const mark = !icon && object(p.mark) ? p.mark.icon ? <span className="av-pixel-mark" aria-hidden="true"><Icon name={p.mark.icon} /></span> : pixelMark(p.mark) : null;
  const inbox = object(p.inboxRow) ? p.inboxRow : undefined;
  const planRow = mode.plan && !disabled;
  const diffRow = mode.diff ? disabled ? icon === "pen" ? "note" : "hunk" : "line" : undefined;
  const sign = diffRow === "line" ? label[0] : undefined;
  return <div {...attrs} {...click} id={mode.inbox ? node.id : undefined} role={list ? "option" : undefined} aria-selected={list ? selected : undefined}
    aria-description={mode.files && dir ? path : undefined}
    data-plan-row={mode.plan ? planRow ? "line" : "note" : undefined}
    data-diff-row={diffRow}
    aria-disabled={disabled || undefined} className={classes(attrs.className, selected && "sel", disabled && "off", inbox && "cb-inbox-item",
      diffRow === "hunk" && "cb-dsep", diffRow === "line" && "cb-dl", sign === "+" && "add", sign === "-" && "del",
      inbox?.unread === true && "cb-inbox-item-new", inbox?.state === "failed" && "cb-inbox-item-failed",
      !disabled && ((list !== undefined && mode.selectable) || !!itemAction(node, "click") || !!itemAction(node, "dblclick")) && "cb-act")}
    // As Tern does: each click of a double click selects, but an item's own action runs once.
    onPointerDown={planRow ? e => { if (!reviewLink(e.target)) click.onPointerDown(e); } : click.onPointerDown}
    onClick={e => {
      if (planRow && reviewLink(e.target)) return;
      if (e.detail <= 1) return click.onClick(e);
      e.stopPropagation();
      if (!itemAction(node, "click") && !disabled && canAct()) send(undefined, "select");
    }}
    onDoubleClick={e => { e.stopPropagation(); if (!disabled && !(planRow && reviewLink(e.target)) && canAct()) send(itemAction(node, "dblclick"), "activate"); }}>
    {inbox ? <InboxItem row={inbox} detail={p.detail} mark={mark} value={mode.inbox ? p.value : undefined} /> : planRow ? <>
      <span className="cb-review-gutter">{plain(p.value)}</span>
      <div className="cb-review-line"><PlanLine source={label} /></div>
      <span className="cb-review-hover-pen" aria-hidden="true"><Icon name="pen" /></span>
    </> : diffRow === "line" ? <>
      <DiffCells at={plain(p.value)} mark={sign === " " ? "\u00a0" : sign ?? ""}>{label.slice(2)}</DiffCells>
      <span className="cb-review-hover-pen" aria-hidden="true"><Icon name="pen" /></span>
    </> : diffRow === "hunk" ? label : mode.files ? <>
      <span className="cb-item-label" title={path}><bdi>{label}</bdi></span>
      <span className="cb-item-detail" title={dir}>{dir}</span>
      <span className="cb-item-value">{icon === "pen" && <span className="cb-review-file-dot" role="img" aria-label="Has notes" />}
        <DiffCounts value={plain(p.value)} /></span>
    </> : <>
      <span className={classes("cb-item-ic", !icon && !mark && "cb-hidden")}>{mark ?? <Icon name={icon} />}</span>
      {children.length ? <span className="cb-item-field">{children}</span>
        : <span className="cb-item-label">{spans(p.label, filter ? hits(label, filter) : [])}</span>}
      <span className={classes("cb-item-detail", p.detail == null && "cb-hidden")}>{spans(p.detail)}</span>
      <span className={classes("cb-item-value", !plain(p.value) && "cb-hidden")}>{spans(p.value)}</span>
      {Array.isArray(p.hint) && p.hint.length > 0 && <Keys keys={p.hint} attrs={{ className: "cb-item-hint" }} />}
    </>}
  </div>;
}

function Field({ node: { props: p }, attrs, children }: NodeView) {
  const id = useId();
  const variant = pick(p.variant, ["row", "grid"]) ?? "stacked";
  const error = p.error === true || (text(p.error) ?? "") !== "";
  const warning = !error && (p.warning === true || (text(p.warning) ?? "") !== "");
  const note = error ? p.error : warning ? p.warning : p.hint;
  const hasNote = note != null && note !== true && plain(note) !== "";
  const hasLabel = p.label != null && plain(p.label) !== "";
  const width = variant === "grid" ? extent(p.labelWidth) ?? extent("12ch") : undefined;
  return <div {...attrs} role="group" data-variant={variant}
    style={{ ...attrs.style, ...(width ? { "--cb-field-lw": width } : {}) } as CSSProperties}
    aria-labelledby={hasLabel ? `${id}-label` : undefined} aria-describedby={hasNote ? `${id}-note` : undefined}
    className={classes(attrs.className, error && "bad", warning && "warn", p.required === true && "req", !hasLabel && "nolbl", !hasNote && "nonote")}>
    <div className="cb-field-lbl" id={`${id}-label`}>
      {variant === "row" && (error || warning) && <span className="cb-field-ic"><Icon name="warn" /></span>}
      <span className="cb-field-t">{spans(p.label)}</span>
      <span className={classes("cb-field-req", p.required !== true && "cb-hidden")} data-tip="Required" aria-label="Required">*</span>
    </div>
    <div className="cb-field-ctl">{children}</div>
    <div className="cb-field-note" id={`${id}-note`} role={error || warning ? "alert" : undefined}>
      {(error || warning) && <span className="cb-field-ic"><Icon name="warn" /></span>}
      <span className="cb-field-msg">{hasNote ? spans(note) : null}</span>
    </div>
  </div>;
}

export const controls = {
  button: { props: ["text", "icon", "keys", "variant", "size", "on", "disabled", "busy"], View: Button, ownClick: true },
  buttons: { props: ["variant", "size", "label"], View: Buttons },
  list: { props: ["selected", "filter", "empty", "max", "virtual"], View: List },
  item: { props: ["label", "detail", "value", "icon", "hint", "disabled", "mark", "inboxRow", "usageMember"], View: Item, ownClick: true },
  field: { props: ["label", "hint", "error", "warning", "required", "labelWidth", "variant"], View: Field },
} satisfies Renderers;
