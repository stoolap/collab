import type { Delta } from "../../engine";
import { byData } from "../common";
import type { ViewStore } from "../store";

const dimIn = (root: HTMLElement) => root.firstElementChild?.classList.contains("cb-ov-dim") ? root.firstElementChild as HTMLElement : null;
const cardIn = (root: HTMLElement) => (dimIn(root)?.nextElementSibling ?? root.firstElementChild) as HTMLElement;
const resting = { transform: "none", opacity: "1" };
const visual = (el: HTMLElement) => {
  const { transform, opacity } = getComputedStyle(el);
  return { transform, opacity };
};
const edge = (el: HTMLElement) => ({ transform: getComputedStyle(el).getPropertyValue("--cb-sheet-offset").trim(), opacity: "0" });
export const reduceSheetMotion = (el: Element) => el.ownerDocument.defaultView?.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
export function sheetTiming(el: Element, kind: "enter" | "slide" | "dim" | "exit" | "fade") {
  const css = getComputedStyle(el);
  const value = css.getPropertyValue(`--theme-motion-sheet-${kind}`).trim();
  return { duration: parseFloat(value) * (value.endsWith("ms") ? 1 : 1000),
    easing: css.getPropertyValue("--theme-motion-sheet-easing").trim() };
}

/** Slide the conversation and the dock from where `.cb-main` was to where it is now: a move only, not a resize. */
export function slideReader(surface: HTMLElement, before: DOMRect, timing: KeyframeAnimationOptions) {
  const main = surface.querySelector<HTMLElement>(".cb-main");
  if (!main) return [];
  const after = main.getBoundingClientRect();
  const dx = before.left - after.left;
  if (Math.abs(dx) < 1 || Math.abs(before.width - after.width) > 1) return [];
  const parts = surface.querySelectorAll<HTMLElement>(":scope > :is(.cb-main-area, .cb-dock)");
  return Array.from(parts, part => part.animate([{ transform: `translateX(${dx}px)` }, { transform: "none" }], timing));
}

type Moving = { root: HTMLElement; leaving: boolean; entering?: Animation[] };
type Exit = { copy: HTMLElement; remove: () => void };

/** Only a painted sheet can leave. The copy has no live controls or program node IDs. */
export class SheetMotion {
  readonly #live = new Map<string, Moving>();
  readonly #exits = new Map<string, Exit>();

  draw(id: string, root: HTMLElement, open: boolean, animate: boolean) {
    const current = this.#live.get(id);
    if (!open) {
      if (current?.root === root) this.forget(id, root);
      return;
    }
    if (current?.root === root && !current.leaving) return;
    root.inert = false;
    root.style.visibility = "";
    const entry: Moving = { root, leaving: false };
    this.#live.set(id, entry);
    const exit = this.#exits.get(id);
    const card = cardIn(root), dim = dimIn(root);
    const motion = animate && typeof card.animate === "function";
    const reduced = motion && reduceSheetMotion(root);
    const previous = motion && !reduced && exit ? visual(cardIn(exit.copy)) : undefined;
    const previousDim = motion && !reduced && exit && dimIn(exit.copy);
    const opacity = previousDim ? visual(previousDim).opacity : "0";
    exit?.remove();
    if (!motion) return;
    const kind = reduced ? "fade" : root.matches(".at-side, .at-top, .at-bottom") ? "slide" : "enter";
    const start = reduced ? { opacity: 0 } : previous ?? { ...edge(card), opacity: kind === "slide" ? "1" : "0" };
    entry.entering = [card.animate([start, reduced ? { opacity: 1 } : resting], sheetTiming(root, kind))];
    if (dim) entry.entering.push(dim.animate([{ opacity }, { opacity: 1 }], sheetTiming(root, reduced ? "fade" : "dim")));
  }

  forget(id: string, root: HTMLElement) {
    const entry = this.#live.get(id);
    if (entry?.root !== root) return;
    entry.entering?.forEach(animation => animation.cancel());
    this.#live.delete(id);
  }

  dismiss(id: string, root: HTMLElement) {
    if (this.#live.get(id)?.root !== root) return;
    this.#leave(id, root);
    this.forget(id, root);
  }

  beforeDraw(store: ViewStore, delta: Delta) {
    if (!this.#live.size || !delta.changes.length && !delta.reset) return;
    let restore: HTMLElement | null = null;
    for (const [id, entry] of this.#live) {
      const { root } = entry;
      let visible = store.node(id);
      while (visible && visible.props.hidden !== true && visible.parent !== store.surface.id) visible = store.node(visible.parent);
      if (visible && visible.props.hidden !== true) {
        // An ancestor can reappear without rendering the sheet again. A sheet that is itself
        // hidden will redraw when its own hidden property changes.
        if (entry.leaving && !root.classList.contains("cb-hidden")) this.draw(id, root, true, store.sheetMotionReady);
        continue;
      }
      if (entry.leaving) continue;
      const active = (root.getRootNode() as ShadowRoot).activeElement;
      const box = active === store.ime?.text || active === store.ime?.secret;
      const ownsKeys = (box || !active || active.classList.contains("cb-surface")) && store.focus && byData(root, "id", store.focus);
      if (!restore && (root.contains(active) || ownsKeys))
        restore = root.closest<HTMLElement>(".cb-surface");
      this.#leave(id, root);
      entry.leaving = true;
      root.inert = true;
      root.style.visibility = "hidden";
      entry.entering?.forEach(animation => animation.cancel());
    }
    if (restore && !delta.effects.some(effect => effect.type === "focus")) store.restoreComposer(restore);
  }

  #leave(id: string, root: HTMLElement) {
    const card = cardIn(root), dim = dimIn(root);
    const doc = root.ownerDocument;
    if (!root.parentElement || doc.hidden || reduceSheetMotion(root) || typeof card.animate !== "function") return;
    const copy = root.cloneNode(true) as HTMLElement;
    copy.classList.add("cb-sheet-exit");
    copy.inert = true;
    copy.setAttribute("aria-hidden", "true");
    copy.removeAttribute("data-id");
    cardIn(copy).removeAttribute("id");
    for (const node of copy.querySelectorAll("[data-id], [role], [autofocus]")) {
      node.removeAttribute("data-id");
      node.removeAttribute("role");
      node.removeAttribute("autofocus");
    }
    root.before(copy);
    // Cloning does not copy the position of an inner viewport.
    const scrolls = ".cb-ov-body, .cb-scroll-view, .cb-list-scroll";
    const from = root.querySelectorAll<HTMLElement>(scrolls), to = copy.querySelectorAll<HTMLElement>(scrolls);
    from.forEach((view, i) => { to[i].scrollTop = view.scrollTop; to[i].scrollLeft = view.scrollLeft; });
    const timing = sheetTiming(root, "exit"), copyCard = cardIn(copy), copyDim = dimIn(copy);
    const start = visual(card);
    const end = edge(card);
    if (root.matches(".at-side, .at-top, .at-bottom")) end.opacity = start.opacity;
    const move = copyCard.animate([start, end], { ...timing, fill: "both" });
    const shade = dim && copyDim?.animate([{ opacity: visual(dim).opacity }, { opacity: 0 }], { ...timing, fill: "both" });
    const hidden = () => { if (doc.hidden) remove(); };
    const remove = () => {
      if (this.#exits.get(id)?.copy !== copy) return;
      this.#exits.delete(id);
      clearTimeout(timer);
      doc.removeEventListener("visibilitychange", hidden);
      move.cancel();
      shade?.cancel();
      copy.remove();
    };
    const timer = setTimeout(remove, timing.duration + 34);
    this.#exits.set(id, { copy, remove });
    doc.addEventListener("visibilitychange", hidden);
    void move.finished.then(remove, remove);
  }

  dispose() {
    for (const exit of this.#exits.values()) exit.remove();
    for (const [id, { root }] of this.#live) this.forget(id, root);
  }
}
