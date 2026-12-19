import { object } from "../../engine";
import { byData } from "../common";
import { placed, visibleHeight } from "../effects";
import type { ViewStore } from "../store";

/** A position in a surface. It contains identifiers and offsets, never field values. */
export type Position = { surface: string; anchor?: { node: string; offset: number }; focus?: string };

const id = (value: unknown): value is string => typeof value === "string" && value.length > 0 && value.length <= 512;

export function asPosition(value: unknown): Position | undefined {
  if (!object(value) || !id(value.surface)) return;
  const { surface, anchor, focus } = value;
  return {
    surface, focus: id(focus) ? focus : undefined,
    anchor: object(anchor) && id(anchor.node) && typeof anchor.offset === "number" && Number.isFinite(anchor.offset)
      ? { node: anchor.node, offset: anchor.offset } : undefined,
  };
}

const viewport = (root: ShadowRoot) => root.querySelector<HTMLElement>(".cb-main-viewport");

export function capturePosition(root: ShadowRoot, store: ViewStore): Position | undefined {
  const pane = viewport(root);
  if (!pane) return;
  const active = root.activeElement;
  const focus = active === pane ? "main" : active && (active === store.ime?.text || active === store.ime?.secret) ? store.focus ?? undefined : active?.closest<HTMLElement>("[data-id]")?.dataset.id;
  const position: Position = { surface: store.surface.id, focus };
  if (pane.hasAttribute("data-following") || pane.scrollHeight - pane.clientHeight - pane.scrollTop <= 2) return position;

  const bounds = pane.getBoundingClientRect();
  const bottom = bounds.top + visibleHeight(pane);
  for (const node of pane.querySelectorAll<HTMLElement>("[data-id]")) {
    const row = node.getBoundingClientRect();
    if (row.height && row.bottom > bounds.top && row.top < bottom && node.dataset.id) {
      position.anchor = { node: node.dataset.id, offset: row.top - bounds.top };
      break;
    }
  }
  return position;
}

const holdInput = ["wheel", "keydown", "pointerdown", "touchstart"];

/**
 * Puts the row at its offset. The first frame can still grow after the row is drawn, and a row near the end
 * cannot reach its offset yet: the clamped viewport would then follow the end. So the row keeps its offset
 * while the layout grows, until the person scrolls, presses a key or a pointer, or a second passes. The root
 * hears the input, so the jump to the end and the composer, both outside the pane, also end the hold.
 */
function holdAnchor(root: ShadowRoot, pane: HTMLElement, row: HTMLElement, offset: number) {
  const place = () => placed(pane, pane.scrollTop + row.getBoundingClientRect().top - pane.getBoundingClientRect().top - offset);
  place();
  if (typeof ResizeObserver === "undefined") return;
  const observer = new ResizeObserver(() => row.isConnected ? place() : stop());
  const timer = setTimeout(stop, 1000);
  function stop() {
    observer.disconnect();
    clearTimeout(timer);
    for (const type of holdInput) root.removeEventListener(type, stop, true);
  }
  observer.observe(pane);
  if (pane.firstElementChild) observer.observe(pane.firstElementChild);
  for (const type of holdInput) root.addEventListener(type, stop, { capture: true, passive: true });
}

export function restorePosition(root: ShadowRoot, store: ViewStore, position: Position) {
  const pane = viewport(root);
  if (!pane) return;
  const anchor = position.anchor;
  const row = anchor && byData(pane, "id", anchor.node);
  if (row && row.getClientRects().length) holdAnchor(root, pane, row, anchor.offset);
  const focus = position.focus;
  if (focus && store.focus === focus) {
    store.keys?.();
  } else if (focus) {
    const node = focus === "main" ? pane : byData(root, "id", focus);
    if (node && node.getClientRects().length) {
      node.focus({ preventScroll: true });
      if (root.activeElement === node) return node;
    }
  }
}
