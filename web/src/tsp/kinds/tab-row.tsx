import { useLayoutEffect, useSyncExternalStore, type RefObject } from "react";

// A desktop window has a row of tabs above the page, and the person can hide it. The page then starts at the top of the
// window, and its member bar has the button that shows the row. The app sets these values on the root: `data-tabs-hidden`, and
// the room for the window's buttons, `--cb-window-controls` at the left on macOS and `--cb-window-controls-right` on Windows.
// It reads the events of this file. A browser does neither.
const hiddenMark = "data-tabs-hidden";
const isHidden = () => document.documentElement.hasAttribute(hiddenMark);
const hasRoom = (name: string) => parseFloat(document.documentElement.style.getPropertyValue(name)) > 0;
/** The macOS window has its buttons in the page, but not in fullscreen. */
const hasLeftButtons = () => hasRoom("--cb-window-controls");
const hasWindowButtons = () => hasLeftButtons() || hasRoom("--cb-window-controls-right");
const tell = (name: string, detail?: boolean) => window.dispatchEvent(new CustomEvent(name, { detail }));

function watchRoot(notify: () => void) {
  const marks = new MutationObserver(notify);
  marks.observe(document.documentElement, { attributeFilter: [hiddenMark, "style"] });
  return () => marks.disconnect();
}

// While a page connects again, the old view and the new one each have a bar.
let bars = 0, covered = false, said = false;
function sayBar() {
  const on = bars > 0 && !covered;
  if (on === said) return;
  said = on;
  tell("member-bar", on);
}

/** The bar does not work under the question that a lost connection shows. */
export function coverMemberBar(on: boolean) {
  covered = on;
  sayBar();
}

/** The layout of an installed Web app, whose bar is the window's title bar. A page with the window's buttons has the same. */
function titleRule(root: Node) {
  const rules = root instanceof ShadowRoot && root.querySelector("style")?.sheet?.cssRules;
  return Array.from(rules || []).find((rule): rule is CSSMediaRule => rule instanceof CSSMediaRule && rule.cssText.includes("--cb-title-width"));
}

/** Whether `event` presses a part of the bar's height that has nothing to press. It can be the shade of an open dialog. */
function onEmptyBar(event: MouseEvent, bar: HTMLElement) {
  if (event.button !== 0 || event.clientY >= bar.getBoundingClientRect().bottom) return false;
  return !event.composedPath().some(el => el instanceof Element &&
    el.matches("button, a[href], input, select, textarea, [contenteditable], [role='button'], .cb-member-detail, .cb-member-checklist"));
}

/** Move the macOS window from an empty part of the bar, and zoom it with a double click. WebView2 does both for `app-region`. */
function moveWindow(bar: HTMLElement) {
  let second: MouseEvent | undefined;
  const down = (event: MouseEvent) => {
    second = undefined;
    if (!onEmptyBar(event, bar)) return;
    // The focus stays where it is.
    event.preventDefault();
    event.stopImmediatePropagation();
    if (event.detail === 1) tell("window-drag");
    else if (event.detail === 2) second = event;
  };
  const up = (event: MouseEvent) => {
    const from = second;
    second = undefined;
    if (from?.clientX === event.clientX && from.clientY === event.clientY && event.detail === 2) tell("window-zoom");
  };
  window.addEventListener("mousedown", down, true);
  window.addEventListener("mouseup", up, true);
  return () => {
    window.removeEventListener("mousedown", down, true);
    window.removeEventListener("mouseup", up, true);
  };
}

/** Whether the bar must show the button for the hidden tab row. */
export function useHiddenTabs(bar: RefObject<HTMLElement | null>) {
  const hidden = useSyncExternalStore(watchRoot, isHidden), title = useSyncExternalStore(watchRoot, hasWindowButtons) && hidden;
  const moves = useSyncExternalStore(watchRoot, hasLeftButtons) && hidden;
  useLayoutEffect(() => {
    bars++;
    sayBar();
    return () => {
      bars--;
      sayBar();
    };
  }, []);
  useLayoutEffect(() => {
    if (!title || !bar.current) return;
    const media = titleRule(bar.current.getRootNode())?.media;
    if (!media) return;
    const before = media.mediaText;
    media.mediaText = "all";
    return () => { media.mediaText = before; };
  }, [title]);
  useLayoutEffect(() => {
    if (moves && bar.current) return moveWindow(bar.current);
  }, [moves]);
  return hidden;
}

/** With the row hidden the page can come under a pointer that rests: it moves up when the row goes, and a key brings another
 *  tab to the front. The pointer then comes from no element of the page, or from its root after `ignorePointer`. */
export const pageCameUnder = ({ relatedTarget: from }: { relatedTarget: EventTarget | null }) => isHidden() && (!from || from === document.documentElement);

/** The row pushes the page down under the pointer that pressed the button. Until then the page would find the pointer on a
 *  member's name and open its card, so nothing in the page is under the pointer until it moves. */
function ignorePointer({ screenX, screenY }: { screenX: number; screenY: number }) {
  const { style } = document.documentElement, controller = new AbortController();
  style.pointerEvents = "none";
  const back = (event: PointerEvent) => {
    if (event.type === "pointermove" && event.screenX === screenX && event.screenY === screenY) return;
    style.pointerEvents = "";
    controller.abort();
  };
  for (const name of ["pointermove", "pointerdown"] as const) window.addEventListener(name, back, { capture: true, signal: controller.signal });
}

/** `keys` gives the focus to the message box: the button leaves with the focus that a press from the keyboard needs. */
export const ShowTabs = ({ keys }: { keys: () => void }) => <button type="button" className="cb-show-tabs" aria-label="Show tabs" data-tip="Show tabs"
  onMouseDown={event => event.preventDefault()} onClick={event => {
    tell("show-tabs");
    if (event.detail === 0) keys();
    else ignorePointer(event);
  }} />;
