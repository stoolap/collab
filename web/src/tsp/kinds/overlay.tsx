import { useLayoutEffect, useRef, type CSSProperties, type RefObject } from "react";
import { object, type Node } from "../../engine";
import { byData, classes, pick, plain, text, type NodeView, type Renderers } from "../common";
import { useNoticeCover } from "./chrome";
import { spans } from "./text";
import { Icon } from "./symbols";

/** While `active`, mark the surface's `main` and `dock` as covered by a sheet (`.sf-covered`). */
export function useCover(ref: RefObject<HTMLElement | null>, active: boolean) {
  useLayoutEffect(() => {
    const surface = active ? ref.current?.closest(".sf-surface") : null;
    if (!surface) return;
    const regions = [...surface.querySelectorAll<HTMLElement>(".sf-region.sf-main, .sf-region.sf-dock")];
    const count = (el: HTMLElement, by: number) => {
      const n = Number(el.dataset.covers ?? 0) + by;
      el.dataset.covers = String(n);
      el.classList.toggle("sf-covered", n > 0);
    };
    regions.forEach(el => count(el, 1));
    return () => regions.forEach(el => count(el, -1));
  }, [ref, active]);
}

type Anchor = { caret: boolean; id: string; above: boolean };
function anchorOf(value: unknown): Anchor | undefined {
  if (!object(value)) return;
  const node = text(value.node), caret = text(value.caret);
  if (node) return { caret: false, id: node, above: value.side === "above" };
  if (caret) return { caret: true, id: caret, above: false };
}
const outside = (node: Node) => object(node.props.actions) ? text(node.props.actions.outside) || undefined : undefined;

// Put an anchored card beside its node or caret: on the preferred side when it fits there or that
// side has as much room, else flipped; 8 px inside the layer; its body scrolls when short of room.
function place(root: HTMLElement, card: HTMLElement, anchor: Anchor, field: boolean) {
  const target = byData(root.getRootNode() as ParentNode, "id", anchor.id);
  const at = anchor.caret ? (field ? target?.querySelector(".sf-caret") : null) : target;
  const rect = at?.getBoundingClientRect();
  const lost = !rect || (!rect.width && !rect.height);
  card.classList.toggle("lost", lost);
  if (lost) return;
  card.style.maxHeight = "";
  const layer = root.getBoundingClientRect();
  const width = card.offsetWidth, height = card.offsetHeight;
  const below = rect.bottom - layer.top + 4, aboveEnd = rect.top - layer.top - 4;
  const room = { below: layer.height - below - 8, above: aboveEnd - 8 };
  const [first, second] = anchor.above ? [room.above, room.below] : [room.below, room.above];
  const above = height <= first || first >= second ? anchor.above : !anchor.above;
  const space = Math.max(0, above ? room.above : room.below);
  const shown = Math.min(height, space);
  if (height > space) card.style.maxHeight = `${space}px`;
  const x = rect.left - layer.left - (anchor.caret ? 10 : 0);
  card.style.left = `${Math.max(8, Math.min(x, layer.width - width - 8))}px`;
  card.style.top = `${Math.max(8, above ? aboveEnd - shown : below)}px`;
  card.classList.toggle("above", above);
}

function Overlay({ node, attrs, child, useNodeValue, press, emit }: NodeView) {
  const p = node.props;
  const root = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLDivElement>(null);
  const side = pick(p.side, ["right", "left", "bottom"]);
  const anchor = side ? undefined : anchorOf(p.anchor);
  const fraction = side && typeof p.size === "number" && p.size > 0 && p.size <= 1 ? p.size : undefined;
  const named = pick(p.size, side ? ["sm", "md", "lg"] : ["sm", "md", "lg", "full"]);
  const size = fraction ? undefined : named ?? (anchor ? "sm" : "md");
  const at = side ? "side" : anchor ? (anchor.caret ? "caret" : "node") : pick(p.anchor, ["top", "bottom"]) ?? "center";
  const modal = p.modal === true;
  // A caret anchor counts only on an editor or input.
  const field = useNodeValue(anchor?.id ?? "", target => target?.kind === "editor" || target?.kind === "input");
  useCover(root, modal || size === "full");
  useNoticeCover(p.hidden !== true);
  useLayoutEffect(() => {
    const sheet = root.current;
    const layer = sheet?.parentElement;
    const dock = layer?.previousElementSibling;
    if (modal || (side !== "left" && side !== "right") || !sheet || !layer?.classList.contains("sf-layer") || !dock?.classList.contains("sf-dock")) return;
    // The non-modal sheet and its outside target stop above the dock.
    const fit = () => {
      const bounds = dock.getBoundingClientRect();
      sheet.style.bottom = bounds.height ? `${Math.max(0, layer.getBoundingClientRect().bottom - bounds.top)}px` : "";
    };
    fit();
    const sizes = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(fit);
    sizes?.observe(layer);
    sizes?.observe(dock);
    return () => { sizes?.disconnect(); sheet.style.removeProperty("bottom"); };
  }, [modal, side]);
  const spot = useRef(() => {});
  spot.current = () => { if (anchor && root.current && card.current) place(root.current, card.current, anchor, field); };
  useLayoutEffect(() => spot.current());
  const key = anchor && `${anchor.caret}\n${anchor.id}`;
  useLayoutEffect(() => {
    const el = root.current!;
    if (!key || typeof ResizeObserver === "undefined") return;
    const scope = el.getRootNode() as ParentNode & EventTarget;
    let frame = 0;
    const later = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(() => spot.current()); };
    // The anchor moves with the layer's size, the card's, a scroll, and any change drawn in main or the dock.
    const sizes = new ResizeObserver(later);
    for (const watched of [el, card.current]) if (watched) sizes.observe(watched);
    const changes = new MutationObserver(later);
    for (const region of scope.querySelectorAll(".sf-region.sf-main, .sf-region.sf-dock")) {
      changes.observe(region, { childList: true, subtree: true, characterData: true, attributes: true });
    }
    scope.addEventListener("scroll", later, true);
    return () => { cancelAnimationFrame(frame); sizes.disconnect(); changes.disconnect(); scope.removeEventListener("scroll", later, true); };
  }, [key]);
  const away = outside(node);
  const events = press(outside, act => emit({ ev: "action", act }));
  const head = plain(p.head).trim() ? p.head : undefined;
  const endId = node.children.find(id => id === p.end);
  const footId = node.children.find(id => id === p.foot && id !== endId);
  const icon = text(p.icon) ?? (text(p.role)?.startsWith("omp.overlay.") ? text(p.role) : undefined);
  // A press outside the card: only the card's own presses reach its nodes.
  const inCard = (target: EventTarget) => target instanceof globalThis.Node && !!card.current?.contains(target);
  return <div {...attrs} ref={root}
    className={classes(attrs.className, size && `sz-${size}`, `at-${at}`, side && `side-${side}`, side && p.variant === "inset" && "inset", modal && "modal")}
    style={{ ...attrs.style, pointerEvents: away ? "auto" : undefined }}
    onPointerDown={away ? e => { if (!inCard(e.target)) events.onPointerDown(e); } : undefined}
    onPointerCancel={away ? events.onPointerCancel : undefined}
    onClick={away ? e => { if (!inCard(e.target)) events.onClick(e); } : undefined}>
    {modal && <div className="sf-ov-dim" aria-hidden="true" />}
    <div ref={card} className={classes("sf-ov-card", !head && "nohead", !!footId && "foot")} role="dialog" aria-modal={modal || undefined}
      aria-label={text(p.aria) ?? (plain(head) || undefined)} style={fraction ? { "--ov-size": `${Math.round(fraction * 10000) / 100}%` } as CSSProperties : undefined}>
      {head !== undefined && <div className="sf-ov-head">
        <span className={classes("sf-ov-ic", !icon && "sf-hidden")} aria-hidden="true"><Icon name={icon} /></span>
        <span className="sf-ov-title">{spans(head)}</span>
        <span className="sf-ov-meta">{spans(p.meta)}</span>
        {endId && <div className="sf-ov-end">{child(endId)}</div>}
      </div>}
      <div className="sf-ov-body">{node.children.filter(id => id !== endId && id !== footId).map(child)}</div>
      {footId && <div className="sf-ov-foot">{child(footId)}</div>}
    </div>
  </div>;
}

export const overlay = {
  overlay: { props: ["anchor", "side", "variant", "size", "modal", "head", "icon", "meta", "end", "foot"], View: Overlay },
} satisfies Renderers;
