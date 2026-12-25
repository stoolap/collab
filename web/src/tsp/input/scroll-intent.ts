import { useCallback, useLayoutEffect, useRef, type RefObject } from "react";

export const followSlop = 12;
type ScrollIntent = (event: Event, towardEnd?: boolean) => boolean;
type WheelFollow = (view: HTMLElement, towardEnd: boolean) => void;
export type ScrollMotion = { height: number; cancel: (notify?: boolean) => void };
type JumpRef = RefObject<ScrollMotion | null>;
const jumpDuration = 350;

export function startScrollJump(view: HTMLElement, motion: JumpRef, finish: (end: number) => void, interrupted: () => void) {
  if (motion.current) return;
  const win = view.ownerDocument.defaultView!;
  const height = view.clientHeight;
  if (win.matchMedia("(prefers-reduced-motion: reduce)").matches) {
    const content = view.scrollHeight;
    view.scrollTop = content;
    finish(Math.max(0, content - height));
    return;
  }
  let start = view.scrollTop;
  let since: number | undefined;
  let frame = win.requestAnimationFrame(step);
  const jump = motion.current = {
    height,
    cancel(notify = true) {
      win.cancelAnimationFrame(frame);
      motion.current = null;
      if (notify) interrupted();
    },
  };
  function step(now: number) {
    const content = view.scrollHeight;
    const end = Math.max(0, content - jump.height);
    if (since === undefined) {
      since = now;
      start = Math.max(start, end - 3 * jump.height);
    }
    const t = (now - since) / jumpDuration;
    if (t >= 1) {
      view.scrollTop = content;
      motion.current = null;
      finish(end);
    } else {
      // Stay outside the follow tolerance until the finish.
      view.scrollTop = Math.max(0, Math.min(end - 3, end - (end - start) * (1 - t) ** 3));
      frame = win.requestAnimationFrame(step);
    }
  }
}

export function useScrollIntent(view: RefObject<HTMLElement | null>, enabled = true, motion?: JumpRef, wheelFollow?: WheelFollow) {
  const intent = useRef<ScrollIntent>(null);
  useLayoutEffect(() => {
    if (!enabled || !view.current) return;
    const input = new AbortController();
    intent.current = watchScrollIntent(view.current, input.signal, motion, wheelFollow);
    return () => { input.abort(); intent.current = null; motion?.current?.cancel(false); };
  }, [view, enabled, motion, wheelFollow]);
  return intent;
}

type ScrollPin = { active: boolean; top: number };

// The conversation, a panel and a terminal output follow their end by this rule.
export function followWheel(view: HTMLElement, towardEnd: boolean, following: boolean, follow: () => void, leave: () => void) {
  if (towardEnd) {
    // At the end a wheel input can have no scroll event to resume on.
    if (!following && view.scrollHeight - view.clientHeight - view.scrollTop <= 2) follow();
  } else if (following && view.scrollTop > 0) {
    // Leave before new content can pin the view between the wheel and scroll events.
    leave();
  }
}

export function usePinIntent(view: RefObject<HTMLElement | null>, pin: RefObject<ScrollPin>, enabled: boolean, motion?: JumpRef) {
  const wheelFollow = useCallback((el: HTMLElement, towardEnd: boolean) => {
    const state = pin.current;
    followWheel(el, towardEnd, state.active, () => {
      state.active = true;
      pinToEnd(el, state);
    }, () => {
      state.active = false;
      state.top = el.scrollTop;
    });
  }, [pin]);
  return useScrollIntent(view, enabled, motion, wheelFollow);
}

export function pinToEnd(view: HTMLElement, pin: ScrollPin) {
  view.scrollTop = view.scrollHeight;
  pin.top = view.scrollTop;
}

export function updateScrollPin(view: HTMLElement, pin: ScrollPin, event: Event, intent: ScrollIntent | null) {
  const top = view.scrollTop;
  const end = view.scrollHeight - view.clientHeight;
  if (!event.isTrusted || !pin.active) {
    // The first small step up is still at the end. A late event of the last pin has not moved.
    const leaving = event.isTrusted && (top === pin.top || top < pin.top && intent?.(event));
    pin.active = end - top <= 1 && !leaving;
    pin.top = top;
    return;
  }
  // Keep the old top, so that small steps add up.
  const up = Math.min(pin.top, end) - top;
  if (up > 0 && intent?.(event)) {
    if (up > followSlop) pin.active = false;
  } else if (end - top > 1) pinToEnd(view, pin);
  else pin.top = top;
}

// A native scroll event does not say why it moved. A layout clamp can be
// reported after the old range has already returned.
function watchScrollIntent(view: HTMLElement, signal: AbortSignal, motion?: JumpRef, wheelFollow?: WheelFollow): ScrollIntent {
  let recent = -Infinity;
  let down = false;
  let touchY: number | undefined;
  let pointer: number | undefined;
  let dragging = false;
  const mark = (event: Event, interrupt = true, towardEnd = true) => {
    recent = event.timeStamp;
    down = towardEnd;
    if (interrupt) motion?.current?.cancel();
  };
  const listen = { signal, capture: true, passive: true };
  view.addEventListener("wheel", event => {
    if (!event.isTrusted || !event.deltaY || event.ctrlKey) return;
    const towardEnd = event.deltaY > 0;
    if (wheelFollow) {
      if (event.defaultPrevented || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
      for (const target of event.composedPath()) {
        if (target === view) break;
        if (!(target instanceof HTMLElement)) continue;
        const end = target.scrollHeight - target.clientHeight;
        if (end <= 0) continue;
        const style = getComputedStyle(target);
        const canScroll = towardEnd ? target.scrollTop < end : target.scrollTop > 0;
        if (/^(auto|scroll)$/.test(style.overflowY) && (canScroll || style.overscrollBehaviorY !== "auto")) return;
      }
    }
    mark(event, true, towardEnd);
    wheelFollow?.(view, towardEnd);
  }, wheelFollow ? { signal, passive: true } : listen);
  view.addEventListener("touchstart", event => { if (event.isTrusted) touchY = event.touches[0]?.clientY; }, listen);
  view.addEventListener("touchmove", event => {
    if (!event.isTrusted) return;
    const y = event.touches[0]?.clientY;
    mark(event, true, y !== undefined && touchY !== undefined && y < touchY);
    touchY = y;
  }, listen);
  view.addEventListener("keydown", event => {
    if (!event.isTrusted || event.defaultPrevented ||
      !/^(ArrowUp|ArrowDown|PageUp|PageDown|Home|End| )$/.test(event.key)) return;
    // A focused viewport, not the program, owns the key that interrupts its jump.
    if (motion?.current && event.target === view) event.stopPropagation();
    mark(event, true, event.key === "ArrowDown" || event.key === "PageDown" || event.key === "End" || event.key === " " && !event.shiftKey);
  }, { signal });
  // Tab can enter from outside the viewport. The browser scrolls the new focus into view.
  view.addEventListener("focusin", event => {
    if (event.isTrusted && event.target instanceof Element && event.target !== view &&
      event.target.matches(":focus-visible")) mark(event, false, false);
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
    if (dragging) mark(event, false);
    pointer = undefined;
    dragging = false;
  };
  view.ownerDocument.addEventListener("pointerup", release, listen);
  view.ownerDocument.addEventListener("pointercancel", release, listen);
  view.ownerDocument.defaultView?.addEventListener("blur", () => { pointer = undefined; dragging = false; }, { signal });
  // An asynchronous wheel, key, or touch scroll can arrive after its input event.
  return (event, towardEnd) => dragging || (!towardEnd || down) && event.timeStamp - recent <= 250;
}
