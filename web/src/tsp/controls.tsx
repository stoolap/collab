import { createContext, type CSSProperties, useContext, useId, useLayoutEffect, useRef } from "react";
import { object, type Node } from "../engine";
import { classes, extent, number, pick, plain, spans, text, type NodeView, type Renderers } from "./common";

const sizes = ["sm", "md"];
const action = (node: Node, gesture: "click" | "dblclick") => object(node.props.actions) ? text(node.props.actions[gesture]) || undefined : undefined;
// A control's press is its own: it neither starts nor ends a press of an ancestor with `actions.click`.
const own = (handlers: ReturnType<NodeView["press"]>): ReturnType<NodeView["press"]> => ({
  ...handlers,
  onPointerDown: e => { e.stopPropagation(); handlers.onPointerDown(e); },
  onClick: e => { e.stopPropagation(); handlers.onClick(e); },
});
// Icons and keycaps are the `icon` and `kbd` kinds' (task 1980); until then a mark holds their place.
const Icon = ({ className }: { className: string }) => <span className={className} aria-hidden="true">·</span>;
const Keys = ({ keys, className }: { keys: unknown; className: string }) => Array.isArray(keys) && keys.length
  ? <span className={classes(className, "kbds")}>{keys.map((key, i) => <span key={i} className="kbd">{text(key)}</span>)}</span> : null;

function Button({ node, attrs, useNodeValue, press, emit }: NodeView) {
  const p = node.props;
  // A `buttons` group's size wins over the button's own.
  const groupSize = useNodeValue(node.parent, parent => parent?.kind === "buttons" ? pick(parent.props.size, sizes) : undefined);
  const label = text(p.text) ?? "";
  const icon = text(p.icon);
  const reason = text(p.disabled);
  const disabled = p.disabled === true || !!reason;
  const busy = p.busy === true;
  const handlers = own(press(current => current.props.disabled === true || text(current.props.disabled) || current.props.busy === true
    ? undefined : action(current, "click") ?? "click", act => emit({ ev: "action", act })));
  const keys = Array.isArray(p.keys) ? p.keys.map(text).filter(Boolean) : [];
  return <button type="button" {...attrs} {...handlers}
    className={classes(attrs.className, p.on === true && "on", disabled && "disabled", busy && "busy", !label && !!icon && "only-ic")}
    data-variant={pick(p.variant, ["primary", "quiet", "danger"]) ?? "default"} data-size={groupSize ?? pick(p.size, sizes) ?? "md"}
    title={reason ?? attrs.title ?? (label && keys.length ? `${label}  ${keys.join(" ")}` : undefined)}
    aria-pressed={p.on === true ? true : undefined} aria-disabled={disabled || undefined} aria-busy={busy || undefined}>
    {busy ? <span className="sf-btn-ic"><span className="sf-orbit"><i /></span></span> : icon && <Icon className="sf-btn-ic" />}
    {label && <span className="sf-btn-label">{label}</span>}
    <Keys keys={p.keys} className="sf-kbd" />
  </button>;
}

function Buttons({ node: { props: p }, attrs, children }: NodeView) {
  const variant = pick(p.variant, ["split", "toolbar"]) ?? "joined";
  return <div {...attrs} data-variant={variant} data-size={pick(p.size, sizes) ?? "md"}
    role={variant === "toolbar" ? "toolbar" : "group"} aria-label={text(p.label) ?? attrs["aria-label"]}>{children}</div>;
}

// A virtual list's rows only select and activate (Tern elements/lists): their own actions are not wired.
// Rows are not virtualized here: every row stays mounted, as no program sends a list long enough to need it yet.
const Virtual = createContext(false);

function List({ node, attrs, children, useNodeValue }: NodeView) {
  const p = node.props;
  const virtual = useNodeValue(node.id, (self, lookup) => self?.props.virtual === true ||
    (self ? self.children.length > 200 && self.children.every(id => lookup(id)?.kind === "item") : false));
  const scroller = useRef<HTMLDivElement>(null);
  const lines = object(p.max) ? number(p.max.lines) : undefined;
  const share = typeof p.max === "number" && p.max > 0 ? p.max : undefined;
  const max = lines ? `calc(${lines} * var(--sf-row))` : share ? `${share * 100}vh` : undefined;
  const selected = text(p.selected);
  useLayoutEffect(() => {
    const view = scroller.current;
    const rows = selected && max ? view?.firstElementChild?.children ?? [] : [];
    const row = [...rows].find((el): el is HTMLElement => el instanceof HTMLElement && el.dataset.id === selected);
    if (!view || !row) return;
    const top = row.offsetTop - view.offsetTop, bottom = top + row.offsetHeight;
    if (top < view.scrollTop) view.scrollTop = top;
    else if (bottom > view.scrollTop + view.clientHeight) view.scrollTop = bottom - view.clientHeight;
  }, [selected, max]);
  const empty = !node.children.length;
  return <div {...attrs} role="listbox">
    <div ref={scroller} className={classes("sf-list-scroll", !!max && "max", empty && "sf-hidden")} style={{ maxHeight: max }}>
      <div className="sf-list-slot"><Virtual.Provider value={virtual}>{children}</Virtual.Provider></div>
    </div>
    <div className={classes("sf-list-empty", (!empty || p.empty == null) && "sf-hidden")}>{spans(p.empty)}</div>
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

function Item({ node, attrs, children, useNodeValue, canAct, emit, press }: NodeView) {
  const p = node.props;
  const list = useNodeValue(node.parent, parent => parent?.kind === "list" ? parent.id : undefined);
  const selected = useNodeValue(node.parent, parent => parent?.kind === "list" && parent.props.selected === node.id);
  const filter = useNodeValue(node.parent, parent => parent?.kind === "list" ? text(parent.props.filter) : undefined);
  const virtual = useContext(Virtual) && list !== undefined;
  const disabled = p.disabled === true;
  // The item's own action, or undefined for the row's default gesture.
  const itemAction = (current: Node, gesture: "click" | "dblclick") => virtual ? undefined : action(current, gesture);
  const send = (act: string | undefined, gesture: "select" | "activate") =>
    emit(act === undefined ? { ev: gesture, id: list ?? node.id, item: node.id } : { ev: "action", act });
  // "" marks the default gesture: an action name is never empty.
  const click = own(press(current => current.props.disabled === true ? undefined : itemAction(current, "click") ?? "",
    act => send(act || undefined, "select")));
  const label = plain(p.label);
  const icon = text(p.icon);
  return <div {...attrs} {...click} role={list ? "option" : undefined} aria-selected={list ? selected : undefined}
    aria-disabled={disabled || undefined} className={classes(attrs.className, selected && "sel", disabled && "off", !!itemAction(node, "click") && "sf-act")}
    // As Tern does: each click of a double click selects, but an item's own action runs once.
    onClick={e => { if (e.detail <= 1 || !itemAction(node, "click")) click.onClick(e); else e.stopPropagation(); }}
    onDoubleClick={e => { e.stopPropagation(); if (!disabled && canAct()) send(itemAction(node, "dblclick"), "activate"); }}>
    <Icon className={classes("sf-item-ic", !icon && "sf-hidden")} />
    {children.length ? <span className="sf-item-field">{children}</span>
      : <span className="sf-item-label">{spans(p.label, filter ? hits(label, filter) : [])}</span>}
    <span className={classes("sf-item-detail", p.detail == null && "sf-hidden")}>{spans(p.detail)}</span>
    <span className={classes("sf-item-value", !plain(p.value) && "sf-hidden")}>{spans(p.value)}</span>
    <Keys keys={p.hint} className="sf-item-hint" />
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
    style={{ ...attrs.style, ...(width ? { "--sf-field-lw": width } : {}) } as CSSProperties}
    aria-labelledby={hasLabel ? `${id}-label` : undefined} aria-describedby={hasNote ? `${id}-note` : undefined}
    className={classes(attrs.className, error && "bad", warning && "warn", p.required === true && "req", !hasLabel && "nolbl", !hasNote && "nonote")}>
    <div className="sf-field-lbl" id={`${id}-label`}>
      {variant === "row" && (error || warning) && <Icon className="sf-field-ic" />}
      <span className="sf-field-t">{spans(p.label)}</span>
      <span className={classes("sf-field-req", p.required !== true && "sf-hidden")} title="Required">*</span>
    </div>
    <div className="sf-field-ctl">{children}</div>
    <div className="sf-field-note" id={`${id}-note`} role={error || warning ? "alert" : undefined}>
      {(error || warning) && <Icon className="sf-field-ic" />}
      <span className="sf-field-msg">{hasNote ? spans(note) : null}</span>
    </div>
  </div>;
}

export const controls = {
  button: { props: ["text", "icon", "keys", "variant", "size", "on", "disabled", "busy"], View: Button, ownClick: true },
  buttons: { props: ["variant", "size", "label"], View: Buttons },
  list: { props: ["selected", "filter", "empty", "max", "virtual"], View: List },
  item: { props: ["label", "detail", "value", "icon", "hint", "disabled"], View: Item, ownClick: true },
  field: { props: ["label", "hint", "error", "warning", "required", "labelWidth", "variant"], View: Field },
} satisfies Renderers;
