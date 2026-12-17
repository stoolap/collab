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

const viewport = (root: ShadowRoot) => root.querySelector<HTMLElement>(".sf-main-viewport");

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

export function restorePosition(root: ShadowRoot, store: ViewStore, position: Position) {
  const pane = viewport(root);
  if (!pane) return;
  const anchor = position.anchor;
  const row = anchor && byData(pane, "id", anchor.node);
  if (row && row.getClientRects().length) {
    placed(pane, pane.scrollTop + row.getBoundingClientRect().top - pane.getBoundingClientRect().top - anchor.offset);
  }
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
