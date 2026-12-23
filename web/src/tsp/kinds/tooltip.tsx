import { useLayoutEffect, useRef } from "react";

function trigger(target: EventTarget | null) {
  const anchor = target instanceof Element ? target.closest('[data-tip], [title]:not([title=""])') : null;
  return anchor?.hasAttribute("data-tip") ? anchor : null;
}

function place(tip: HTMLElement, anchor: Element) {
  const box = anchor.getBoundingClientRect();
  const viewport = tip.ownerDocument.documentElement;
  const gap = 8;
  const { width, height } = tip.getBoundingClientRect();
  const x = box.left + (box.width - width) / 2;
  const below = box.bottom + gap;
  const y = below + height <= viewport.clientHeight - gap ? below : box.top - height - gap;
  tip.style.left = `${Math.max(gap, Math.min(x, viewport.clientWidth - width - gap))}px`;
  tip.style.top = `${Math.max(gap, Math.min(y, viewport.clientHeight - height - gap))}px`;
}

/** A single top-layer tip for the surface. Triggers only supply text. */
export function Tooltip() {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const tip = ref.current;
    const surface = tip?.parentElement;
    if (!surface || !tip?.showPopover) return;
    const doc = tip.ownerDocument;
    const win = doc.defaultView;
    let active: Element | null = null;
    const observer = new MutationObserver(() => {
      if (!active) return;
      const text = active.getAttribute("data-tip");
      if (!text || !surface.contains(active)) hide();
      else if (tip.textContent !== text) {
        tip.textContent = text;
        place(tip, active);
      }
    });
    const hide = () => {
      if (!active) return;
      active = null;
      observer.disconnect();
      tip.hidePopover();
    };
    const show = (anchor: Element | null) => {
      if (active === anchor) return;
      const text = anchor?.getAttribute("data-tip");
      if (!anchor || !text || !surface.contains(anchor)) { hide(); return; }
      observer.disconnect();
      observer.observe(surface, { childList: true, subtree: true });
      observer.observe(anchor, { attributeFilter: ["data-tip"] });
      active = anchor;
      tip.textContent = text;
      tip.showPopover();
      place(tip, anchor);
    };
    const over = (event: PointerEvent) => {
      if (event.pointerType === "touch") return;
      const next = trigger(event.target);
      if (next !== trigger(event.relatedTarget)) show(next);
    };
    const out = (event: PointerEvent) => {
      if (active && active === trigger(event.target) && active !== trigger(event.relatedTarget)) hide();
    };
    const focus = (event: FocusEvent) => {
      if (event.target instanceof Element && event.target.matches(":focus-visible")) show(trigger(event.target));
    };
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape" || active && (event.key === "Enter" || event.key === " ") && trigger(event.composedPath()[0]) === active) hide();
    };
    const listeners = new AbortController();
    const opts = { capture: true, signal: listeners.signal };
    surface.addEventListener("pointerover", over, opts);
    surface.addEventListener("pointerout", out, opts);
    surface.addEventListener("focusin", focus, opts);
    surface.addEventListener("focusout", hide, opts);
    surface.addEventListener("scroll", hide, opts);
    doc.addEventListener("scroll", hide, opts);
    doc.addEventListener("pointerdown", hide, opts);
    doc.addEventListener("click", hide, opts);
    doc.addEventListener("keydown", key, opts);
    win?.addEventListener("resize", hide, opts);
    win?.addEventListener("blur", hide, opts);
    return () => { listeners.abort(); hide(); };
  }, []);
  // Each trigger carries its own accessible description. Do not announce it twice.
  return <div ref={ref} popover="manual" className="cb-tip" role="tooltip" aria-hidden="true" />;
}
