import { useLayoutEffect, useRef, type RefObject } from "react";

export const followSlop = 12;
type ScrollIntent = (event: Event) => boolean;

export function useScrollIntent(view: RefObject<HTMLElement | null>, enabled = true) {
  const intent = useRef<ScrollIntent>(null);
  useLayoutEffect(() => {
    if (!enabled || !view.current) return;
    const input = new AbortController();
    intent.current = watchScrollIntent(view.current, input.signal);
    return () => { input.abort(); intent.current = null; };
  }, [view, enabled]);
  return intent;
}

type ScrollPin = { active: boolean; top: number };

export function pinToEnd(view: HTMLElement, pin: ScrollPin) {
  view.scrollTop = view.scrollHeight;
  pin.top = view.scrollTop;
}

export function updateScrollPin(view: HTMLElement, pin: ScrollPin, event: Event, intent: ScrollIntent | null) {
  const top = view.scrollTop;
  const end = view.scrollHeight - view.clientHeight;
  if (!event.isTrusted || !pin.active) {
    pin.active = end - top <= 1;
    pin.top = top;
    return;
  }
  const up = Math.min(pin.top, end) - top;
  if (up > 1 && intent?.(event)) {
    if (up > followSlop) pin.active = false;
  } else if (end - top > 1) pinToEnd(view, pin);
  else pin.top = top;
}

// A native scroll event does not say why it moved. A layout clamp can be
// reported after the old range has already returned.
function watchScrollIntent(view: HTMLElement, signal: AbortSignal) {
  let recent = -Infinity;
  let pointer: number | undefined;
  let dragging = false;
  const mark = (event: Event) => { recent = event.timeStamp; };
  const listen = { signal, capture: true, passive: true };
  view.addEventListener("wheel", event => {
    if (event.isTrusted && event.deltaY && !event.ctrlKey) mark(event);
  }, listen);
  view.addEventListener("touchmove", event => { if (event.isTrusted) mark(event); }, listen);
  view.addEventListener("keydown", event => {
    if (event.isTrusted && !event.defaultPrevented &&
      /^(ArrowUp|ArrowDown|PageUp|PageDown|Home|End| )$/.test(event.key)) mark(event);
  }, { signal });
  // Tab can enter from outside the viewport. The browser scrolls the new focus into view.
  view.addEventListener("focusin", event => {
    if (event.isTrusted && event.target instanceof Element && event.target !== view &&
      event.target.matches(":focus-visible")) mark(event);
  }, listen);
  view.addEventListener("pointerdown", event => {
    if (!event.isTrusted || event.pointerType !== "mouse" || event.button !== 0) return;
    pointer = event.pointerId;
    // Chromium sends the scrollbar press to the view, but not the drag moves.
    dragging = event.target === view;
    if (dragging) mark(event);
  }, listen);
  view.ownerDocument.addEventListener("pointermove", event => {
    if (event.isTrusted && event.pointerId === pointer && event.buttons & 1) dragging = true;
  }, listen);
  const release = (event: PointerEvent) => {
    if (event.pointerId !== pointer) return;
    if (dragging) mark(event);
    pointer = undefined;
    dragging = false;
  };
  view.ownerDocument.addEventListener("pointerup", release, listen);
  view.ownerDocument.addEventListener("pointercancel", release, listen);
  view.ownerDocument.defaultView?.addEventListener("blur", () => { pointer = undefined; dragging = false; }, { signal });
  // An asynchronous wheel, key, or touch scroll can arrive after its input event.
  return (event: Event) => dragging || event.timeStamp - recent <= 250;
}
