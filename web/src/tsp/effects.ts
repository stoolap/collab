import type { Effect } from "../engine";
import { byData } from "./common";

const scrolls = (el: Element) => /^(auto|scroll)$/.test(getComputedStyle(el).overflowY);
const nodeElement = (root: ShadowRoot, id: string) => byData(root, "id", id);
// The Reader viewport continues behind the dock. Its scroll padding matches that part.
export const visibleHeight = (el: HTMLElement, style = getComputedStyle(el)) =>
  Math.max(0, el.clientHeight - (parseFloat(style.scrollPaddingBottom) || 0));
// A container an effect placed tells its own scroll handler at once, even when it did not move:
// the main viewport then stops following the bottom, which would undo the effect.
export const placed = (el: HTMLElement, top: number) => {
  el.scrollTop = top;
  el.dispatchEvent(new Event("scroll"));
};

/** Apply a frame's effects to the drawn surface. Call it after the frame's changes are in the DOM. */
export function applyEffects(root: ShadowRoot, effects: readonly Effect[], beforeReveal?: (id: string) => void) {
  // Only the latest `reveal` applies.
  const reveal = effects.filter(effect => effect.type === "reveal").at(-1);
  for (const effect of effects) {
    switch (effect.type) {
      case "focus":
        // ViewStore moves the focus and the editor draws the caret.
        break;
      case "scroll":
        scroll(root, effect.id, effect.direction);
        break;
      case "reveal":
        if (effect === reveal) {
          beforeReveal?.(effect.id);
          const target = nodeElement(root, effect.id);
          if (target) revealElement(target, effect.direction);
        }
        break;
    }
  }
}

// Scroll every container the node sits in, innermost first, up to the surface: in `main`
// that ends with the main viewport; in `dock` and `layer` only their own containers move.
export function revealElement(target: HTMLElement, position: string) {
  for (let el = target.parentElement; el && !el.classList.contains("cb-surface"); el = el.parentElement) {
    if (!scrolls(el) || el.scrollHeight <= el.clientHeight) continue;
    const box = el.getBoundingClientRect(), at = target.getBoundingClientRect();
    const top = at.top - box.top - el.clientTop, bottom = at.bottom - box.top - el.clientTop;
    const style = getComputedStyle(el);
    const height = visibleHeight(el, style);
    const by = position === "start" ? top - (parseFloat(style.scrollPaddingTop) || 0)
      : top < 0 ? top : bottom > height ? Math.min(top, bottom - height) : 0;
    placed(el, el.scrollTop + by);
  }
}

// Move the nearest scroll container at or above the node. A picker's own pane is its list.
function scroll(root: ShadowRoot, id: string, direction: string) {
  const target = nodeElement(root, id);
  let el = target?.classList.contains("cb-picker") ? target.querySelector<HTMLElement>(".cb-picker-scroll") : target;
  while (el && !el.classList.contains("cb-surface") && !scrolls(el)) el = el.parentElement;
  if (!el || el.classList.contains("cb-surface")) return;
  const style = getComputedStyle(el);
  const line = parseFloat(style.lineHeight) || 18;
  const page = Math.max(line, visibleHeight(el, style) - line);
  const moves: Record<string, number> = {
    "line-up": el.scrollTop - line, "line-down": el.scrollTop + line, "page-up": el.scrollTop - page,
    "page-down": el.scrollTop + page, start: 0, end: el.scrollHeight,
  };
  if (Object.hasOwn(moves, direction)) placed(el, moves[direction]);
}
