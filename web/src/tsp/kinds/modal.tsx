import { useLayoutEffect, useRef, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import type { ViewStore } from "../store";

/**
 * A local modal window: it opens as it mounts, keeps Tab inside, closes on Esc or a press
 * and release outside its content, and gives the focus back to what held it when it unmounts.
 */
export function Modal({ store, className, labelledBy, close, returnTo, dialog, outside, onKey, children }: {
  store: ViewStore;
  className: string;
  labelledBy: string;
  close(): void;
  /** Takes the focus back on close; else what held it when the window opened. */
  returnTo?: HTMLElement | null;
  dialog?: RefObject<HTMLDialogElement | null>;
  /** More targets than the backdrop that count as outside. */
  outside?(target: EventTarget): boolean;
  onKey?(event: KeyboardEvent<HTMLDialogElement>): void;
  children: ReactNode;
}) {
  const own = useRef<HTMLDialogElement>(null);
  const ref = dialog ?? own;
  const pressedOutside = useRef(false);
  const back = useRef(returnTo);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (!back.current) {
      const focus = (el.getRootNode() as ShadowRoot | Document).activeElement;
      back.current = focus instanceof HTMLElement ? focus : null;
    }
    el.showModal();
    el.querySelector<HTMLElement>("[data-autofocus]")?.focus({ preventScroll: true });
    return () => {
      const root = el.getRootNode() as ShadowRoot | Document;
      el.close();
      if (back.current?.isConnected) back.current.focus({ preventScroll: true });
      const focus = root.activeElement;
      if (!focus || focus === el.ownerDocument.body || focus === el) store.keys?.();
      back.current = null;
    };
  }, [ref, store]);
  const isOutside = (target: EventTarget) => target === ref.current || !!outside?.(target);
  return <dialog ref={ref} className={className} aria-labelledby={labelledBy}
    onCancel={e => { e.preventDefault(); close(); }}
    onKeyDown={e => {
      e.stopPropagation();
      if (e.key === "Escape") { e.preventDefault(); close(); return; }
      if (e.key === "Tab") {
        const stops = [...e.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled), [tabindex='0']")];
        const first = stops[0], last = stops.at(-1);
        if (e.target === (e.shiftKey ? first : last)) {
          e.preventDefault();
          (e.shiftKey ? last : first)?.focus();
        }
        return;
      }
      onKey?.(e);
    }} onPaste={e => { e.stopPropagation(); e.preventDefault(); }} onPointerUp={e => e.stopPropagation()}
    onPointerDown={e => { pressedOutside.current = isOutside(e.target); }}
    onClick={e => {
      // The window may sit inside a view that handles clicks; they stay in the window.
      e.stopPropagation();
      if (pressedOutside.current && isOutside(e.target)) close();
    }}>
    {children}
  </dialog>;
}
