/** @param {boolean} allowNativeMenus */
allowNativeMenus => {
  /**
   * The selected text as a range that can be measured. WebKit hides a selection inside a shadow root from
   * `getRangeAt`, so the event's own roots are named. Without `getComposedRanges` it stays hidden, and no menu opens.
   * @param {EventTarget[]} path
   */
  const selected = path => {
    const selection = window.getSelection();
    if (!selection?.rangeCount) return null;
    if (!selection.getComposedRanges) return selection.getRangeAt(0);
    const shadowRoots = path.filter(node => node instanceof ShadowRoot);
    let found;
    try {
      found = selection.getComposedRanges({ shadowRoots })[0];
    } catch (error) {
      if (!(error instanceof TypeError)) throw error;
      // Older WebKit takes ShadowRoot arguments instead of an options object.
      found = /** @type {(...roots: ShadowRoot[]) => StaticRange[]} */ (/** @type {unknown} */ (selection.getComposedRanges)).apply(selection, shadowRoots)[0];
    }
    if (!found) return null;
    const range = document.createRange();
    range.setStart(found.startContainer, found.startOffset);
    range.setEnd(found.endContainer, found.endOffset);
    return range;
  };
  window.addEventListener("contextmenu", event => {
    if (allowNativeMenus) {
      const path = event.composedPath(), target = path[0];
      if (target instanceof Element && !target.closest("a[href], img, image")) {
        const field = /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (target.closest("input, textarea"));
        if (field && !field.matches(":disabled") && (field.localName === "textarea" ||
          ["text", "search", "url", "tel", "email", "password", "number"].includes(field.type))) return;
        if ((/** @type {HTMLElement | null} */ (target.closest("[contenteditable]")))?.isContentEditable) return;

        const range = selected(path);
        if (range && !range.collapsed && range.intersectsNode(target)) {
          for (const rect of range.getClientRects()) {
            if (rect.left <= event.clientX && event.clientX < rect.right && rect.top <= event.clientY && event.clientY < rect.bottom) return;
          }
        }
      }
    }
    // Leave propagation intact so Collab's task cards can still open their own menu.
    event.preventDefault();
  }, { capture: true });
}
