import type { Effect } from "../engine";
import { byData } from "./common";

const scrolls = (el: Element) => /^(auto|scroll)$/.test(getComputedStyle(el).overflowY);
const nodeElement = (root: ShadowRoot, id: string) => byData(root, "id", id);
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
        // Task 1991 draws the caret and moves the focus.
        break;
      case "scroll":
        scroll(root, effect.id, effect.direction);
        break;
      case "reveal":
        if (effect === reveal) {
          beforeReveal?.(effect.id);
          revealNode(root, effect.id, effect.direction);
        }
        break;
    }
  }
}

// Scroll every container the node sits in, innermost first, up to the surface: in `main`
// that ends with the main viewport; in `dock` and `layer` only their own containers move.
function revealNode(root: ShadowRoot, id: string, position: string) {
  const target = nodeElement(root, id);
  if (!target) return;
  for (let el = target.parentElement; el && !el.classList.contains("sf-surface"); el = el.parentElement) {
    if (!scrolls(el) || el.scrollHeight <= el.clientHeight) continue;
    const box = el.getBoundingClientRect(), at = target.getBoundingClientRect();
    const top = at.top - box.top - el.clientTop, bottom = at.bottom - box.top - el.clientTop;
    const by = position === "start" ? top - (parseFloat(getComputedStyle(el).scrollPaddingTop) || 0)
      : top < 0 ? top : bottom > el.clientHeight ? Math.min(top, bottom - el.clientHeight) : 0;
    placed(el, el.scrollTop + by);
  }
}

// Move the nearest scroll container at or above the node. A picker's own pane is its list.
function scroll(root: ShadowRoot, id: string, direction: string) {
  const target = nodeElement(root, id);
  let el = target?.classList.contains("sf-picker") ? target.querySelector<HTMLElement>(".pk-scroll") : target;
  while (el && !el.classList.contains("sf-surface") && !scrolls(el)) el = el.parentElement;
  if (!el || el.classList.contains("sf-surface")) return;
  const line = parseFloat(getComputedStyle(el).lineHeight) || 18;
  const page = Math.max(line, el.clientHeight - line);
  const moves: Record<string, number> = {
    "line-up": el.scrollTop - line, "line-down": el.scrollTop + line, "page-up": el.scrollTop - page,
    "page-down": el.scrollTop + page, start: 0, end: el.scrollHeight,
  };
  if (Object.hasOwn(moves, direction)) placed(el, moves[direction]);
}
