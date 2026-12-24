// The TSP surface draws its text and keeps its key box empty.
/** @param {"undo" | "redo" | "selectAll"} action */
(action) => {
  let field = document.activeElement;
  while (field?.shadowRoot?.activeElement) field = field.shadowRoot.activeElement;
  if (!field?.matches('.cb-ime')) {
    document.execCommand(action);
    return;
  }
  // An event has no native redo action that can put text back in the empty key box.
  const key = action === 'selectAll' ? 'a' : 'z';
  field.dispatchEvent(new KeyboardEvent('keydown', {
    key, code: key === 'a' ? 'KeyA' : 'KeyZ', shiftKey: action === 'redo', metaKey: true, bubbles: true, cancelable: true, composed: true,
  }));
}
