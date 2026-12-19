import { createElement, useCallback, useEffect, useLayoutEffect, useRef, useSyncExternalStore, type MouseEvent } from "react";
import { object, type Node } from "../../engine";
import { classes, text, type NodeView, type Renderers } from "../common";
import { disabled, isControl, isEl, nameOf, valueOf } from "../input/form";
import type { ViewStore } from "../store";
import { useStore } from "../view";

// The tags of Tern's elements/el, as drawn: `form` is a `div`, a checkbox or radio `input` a `span`.
const tags = new Set(["div", "span", "p", "section", "header", "footer", "nav", "aside", "main", "article", "figure", "blockquote",
  "ul", "ol", "li", "dl", "dt", "dd", "h1", "h2", "h3", "h4", "pre", "code", "kbd", "strong", "b", "em", "i", "del", "mark", "hr",
  "table", "thead", "tbody", "tr", "th", "td", "label", "button", "form", "input"]);
// Attributes Tern sets: `attrs` never writes them.
const owned = new Set(["data-id", "data-role", "data-tone", "data-mark", "data-href", "data-scope", "aria-label", "aria-checked"]);
const react: Record<string, string> = { colspan: "colSpan", rowspan: "rowSpan" };

/** The `error` Tern sends for a tag it does not draw, or undefined. */
export function unknownTag(p: Record<string, unknown>) {
  const tag = text(p.tag) ?? "div";
  if (tag !== "input") return tags.has(tag) ? undefined : `unknown el tag ${tag}`;
  if (p.type === "checkbox" || p.type === "radio") return;
  return typeof p.type === "string" ? `unknown el tag input type ${p.type}` : "unknown el tag input";
}

/** `attrs` names from the allowlist with string, number or boolean values; a control keeps its own role and name. */
export function allowed(value: unknown, control: boolean) {
  const out: Record<string, string> = {};
  if (!object(value)) return out;
  for (const [name, v] of Object.entries(value)) {
    if (typeof v !== "string" && typeof v !== "boolean" && !(typeof v === "number" && Number.isFinite(v))) continue;
    if (owned.has(name) || control && (name === "role" || name === "aria-labelledby")) continue;
    if (/^(data|aria)-[a-z0-9_-]+$/.test(name) || name === "role" || name === "colspan" || name === "rowspan") out[react[name] ?? name] = String(v);
  }
  return out;
}

const labelId = (store: ViewStore, id: string) => `cb-label-${store.surface.id}-${id}`;
const firstControl = (store: ViewStore, id: string): Node | undefined => {
  for (const child of store.node(id)?.children ?? []) {
    const node = store.node(child);
    const found = isControl(node) ? node : firstControl(store, child);
    if (found) return found;
  }
};

// A click flips the control and sends `change`; the store adds the form's `values`.
function flip(store: ViewStore, control: Node) {
  if (disabled(control) || !store.canAct(control.id) || !store.controls.flip(control)) return;
  const name = nameOf(control);
  store.emit({ ev: "change", id: control.id, ...name && { name }, value: valueOf(control), checked: store.controls.checked(control) });
}

function El({ node, attrs, children }: NodeView) {
  const store = useStore();
  const p = node.props;
  const tag = text(p.tag) ?? "div";
  const control: boolean = isControl(node);
  const problem = unknownTag(p);
  // Once per version of the node: a redraw or a remount sends nothing, a change sends it again.
  useEffect(() => { if (problem) store.report(node, problem); }, [store, node, problem]);
  const subscribe = useCallback((notify: () => void) => store.subscribe(node.id, notify), [store, node.id]);
  const checked = useSyncExternalStore(subscribe, () => control && store.controls.checked(node));
  const off = control && disabled(node);
  const ref = useRef<HTMLElement>(null);
  // `checked` and `disabled` are attributes on the control's span, as Tern draws them.
  useLayoutEffect(() => {
    if (!control) return;
    ref.current?.toggleAttribute("checked", checked);
    ref.current?.toggleAttribute("disabled", off);
  }, [control, checked, off]);

  // Tern keeps its own `sf` classes from a program; the Web keeps its `cb` ones too.
  const own = (text(p.class) ?? "").split(/\s+/).filter(name => name && !/^(sf|cb)(-|$)/.test(name));
  const props: Record<string, unknown> = {
    ...allowed(p.attrs, control), ...attrs, ref,
    className: classes("cb", "cb-el", ...own, p.hidden === true && "cb-hidden", attrs.style?.maxHeight !== undefined && "cb-clip", !!attrs.onClick && "cb-act"),
  };
  if (control) {
    let label = store.node(node.parent);
    while (label && !isEl(label, "label")) label = store.node(label.parent);
    Object.assign(props, {
      role: p.type, "aria-checked": checked, "aria-disabled": off,
      "aria-labelledby": label && !text(p.aria) ? labelId(store, label.id) : undefined,
      onClick: (e: MouseEvent<HTMLElement>) => { e.stopPropagation(); attrs.onClick?.(e); flip(store, node); },
    });
    return <span {...props} />;
  }
  if (problem) return <div {...props}>{tag === "input" ? null : <>{text(p.text) || null}{children}</>}</div>;
  if (tag === "hr") return <hr {...props} />;
  if (tag === "label") {
    props.id = labelId(store, node.id);
    // A click elsewhere in a label flips its first control, unless that one is disabled.
    props.onClick = (e: MouseEvent<HTMLElement>) => {
      attrs.onClick?.(e);
      const first = firstControl(store, node.id);
      if (first) flip(store, first);
    };
  }
  if (tag === "button") props.type = "button";
  return createElement(tag === "form" ? "div" : tag, props, text(p.text) || null, ...children);
}

export const elements = {
  el: { View: El, props: ["tag", "text", "attrs", "type", "name", "value", "checked", "disabled"] },
} satisfies Renderers;
