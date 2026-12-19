/** What opened a panel, modal or popup, and whether the keyboard had reached it. */
export type Opener = { el: HTMLElement; keyboard: boolean } | null;

/** Read as the surface opens: after a pointer press the opener holds the focus without :focus-visible. */
export function opener(el: Element | null | undefined): Opener {
  return el instanceof HTMLElement ? { el, keyboard: el.matches(":focus-visible") } : null;
}

/**
 * Gives the keys back as a surface closes. An opener the keyboard reached takes them again.
 * Else the page's keyboard field takes them, unless the person moved the focus to something else:
 * a pointer opener keeps no focus ring, and Enter does not open the surface again.
 */
export function returnFocus(from: Opener, scope: Node, keys: (() => void) | undefined, closing?: Element | null) {
  if (from?.keyboard && from.el.isConnected) {
    from.el.focus({ preventScroll: true });
    return;
  }
  const root = scope.getRootNode() as Document | ShadowRoot;
  const active = root.activeElement;
  const host = (root as ShadowRoot).host;
  if (!active || !active.isConnected || active === active.ownerDocument.body || active === host || active === from?.el || !!closing?.contains(active)) {
    keys?.();
  }
}
