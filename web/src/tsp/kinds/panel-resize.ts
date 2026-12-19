const minPanelWidth = 320;

export function panelWidths(storageKey: string) {
  const widths = new Map<string, number>();
  try {
    const saved = JSON.parse(localStorage.getItem(storageKey) ?? "null");
    if (saved && typeof saved === "object" && !Array.isArray(saved)) {
      for (const [id, width] of Object.entries(saved)) {
        if (typeof width === "number" && Number.isFinite(width) && width >= minPanelWidth) widths.set(id, Math.round(width));
      }
    }
  } catch { /* Storage is optional. */ }
  return {
    get: (id: string) => widths.get(id),
    save(id: string, width?: number) {
      if (width === undefined) widths.delete(id);
      else widths.set(id, width);
      try { localStorage.setItem(storageKey, JSON.stringify(Object.fromEntries(widths))); } catch { /* Storage is optional. */ }
    },
  };
}

export function resizePanel(card: HTMLElement, id: string, widths: ReturnType<typeof panelWidths>) {
  const handle = card.ownerDocument.createElement("div");
  handle.className = "sf-split-handle sf-panel-resize";
  handle.tabIndex = 0;
  handle.hidden = true;
  handle.setAttribute("role", "separator");
  handle.setAttribute("aria-label", "Resize panel");
  handle.setAttribute("aria-orientation", "vertical");
  handle.setAttribute("aria-valuemin", String(minPanelWidth));
  const grip = card.ownerDocument.createElement("span");
  grip.className = "sf-split-grip";
  grip.setAttribute("aria-hidden", "true");
  handle.append(grip);
  card.prepend(handle);
  card.style.setProperty("--sf-panel-min", `${minPanelWidth}px`);

  let max = 0, drawn = 0, frame = 0;
  let preferred = widths.get(id);
  let drag: { pointer: number; x: number; width: number; next: number; ended: boolean } | undefined;
  const view = card.ownerDocument.defaultView!;
  const write = (width?: number) => {
    if (width === undefined) card.style.removeProperty("--sf-panel-preferred");
    else card.style.setProperty("--sf-panel-preferred", `${width}px`);
  };
  const save = (width?: number) => {
    preferred = width;
    widths.save(id, width);
  };
  const clamp = (width: number) => Math.max(minPanelWidth, Math.min(max, width));
  const cancel = () => {
    if (!drag) return;
    const pointer = drag.pointer;
    drag = undefined;
    view.cancelAnimationFrame(frame);
    frame = 0;
    handle.classList.remove("held");
    if (handle.hasPointerCapture(pointer)) handle.releasePointerCapture(pointer);
    write(preferred);
  };
  const paint = () => {
    frame = 0;
    if (!drag) return;
    const width = clamp(drag.next);
    if (drag.ended && width === drag.width) write(preferred);
    else if (width !== drawn) write(width);
    if (drag.ended) {
      if (width !== drag.width) save(width);
      drag = undefined;
    }
  };
  const queue = () => { if (!frame) frame = view.requestAnimationFrame(paint); };
  handle.onpointerdown = event => {
    if (event.button !== 0 || !event.isPrimary || drag || max <= minPanelWidth) return;
    event.preventDefault();
    handle.setPointerCapture(event.pointerId);
    drag = { pointer: event.pointerId, x: event.clientX, width: drawn, next: drawn, ended: false };
    handle.classList.add("held");
  };
  handle.onpointermove = event => {
    if (!drag || drag.ended || drag.pointer !== event.pointerId) return;
    drag.next = Math.round(drag.width + drag.x - event.clientX);
    queue();
  };
  handle.onpointerup = event => {
    event.stopPropagation(); // Do not give the surface's IME the keys on release.
    if (!drag || drag.pointer !== event.pointerId) return;
    drag.next = Math.round(drag.width + drag.x - event.clientX);
    drag.ended = true;
    handle.classList.remove("held");
    queue();
  };
  handle.onlostpointercapture = () => { if (!drag?.ended) cancel(); };
  handle.ondblclick = () => { cancel(); write(); save(); };
  handle.onkeydown = event => {
    if (event.key === "Tab") { event.stopPropagation(); return; }
    const wanted = event.key === "ArrowLeft" ? drawn + 8 : event.key === "ArrowRight" ? drawn - 8 :
      event.key === "Home" ? minPanelWidth : event.key === "End" ? max : undefined;
    if (wanted === undefined) return;
    event.preventDefault();
    const width = clamp(wanted);
    if (width === drawn) return;
    cancel();
    write(width);
    save(width);
  };
  write(preferred);
  return {
    limit(width: number) {
      const next = width >= minPanelWidth ? width : 0;
      if (next === max) return;
      max = next;
      if (max <= minPanelWidth) cancel();
      card.toggleAttribute("data-panel-resize", !!max);
      handle.hidden = max <= minPanelWidth;
      if (max) {
        card.style.setProperty("--sf-panel-max", `${max}px`);
        handle.setAttribute("aria-valuemax", String(max));
      }
    },
    measure() {
      const width = card.offsetWidth;
      if (width !== drawn) handle.setAttribute("aria-valuenow", String(width));
      drawn = width;
      return width;
    },
    dispose() {
      cancel();
      handle.remove();
      card.removeAttribute("data-panel-resize");
      card.style.removeProperty("--sf-panel-min");
      card.style.removeProperty("--sf-panel-max");
      card.style.removeProperty("--sf-panel-preferred");
    },
  };
}
