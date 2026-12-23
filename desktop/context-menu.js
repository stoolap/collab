/** @param {boolean} allowNativeMenus */
allowNativeMenus => {
  window.addEventListener("contextmenu", event => {
    if (allowNativeMenus) {
      const target = event.composedPath()[0];
      if (target instanceof Element && !target.closest("a[href], img, image")) {
        const field = /** @type {HTMLInputElement | HTMLTextAreaElement | null} */ (target.closest("input, textarea"));
        if (field && !field.matches(":disabled") && (field.localName === "textarea" ||
          ["text", "search", "url", "tel", "email", "password", "number"].includes(field.type))) return;
        if ((/** @type {HTMLElement | null} */ (target.closest("[contenteditable]")))?.isContentEditable) return;

        const selection = window.getSelection();
        if (selection && !selection.isCollapsed && selection.containsNode(target, true)) {
          for (let i = 0; i < selection.rangeCount; i++) {
            for (const rect of selection.getRangeAt(i).getClientRects()) {
              if (rect.left <= event.clientX && event.clientX < rect.right && rect.top <= event.clientY && event.clientY < rect.bottom) return;
            }
          }
        }
      }
    }
    // Leave propagation intact so Collab's task cards can still open their own menu.
    event.preventDefault();
  }, { capture: true });
}
