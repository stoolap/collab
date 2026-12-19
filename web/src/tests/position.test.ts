// @vitest-environment jsdom
import { afterEach, expect, test, vi } from "vitest";
import { asPosition, restorePosition } from "../tsp/input/position";
import type { ViewStore } from "../tsp/store";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

test("keeps only the surface, anchor, offset and focus from a saved position", () => {
  expect(asPosition({ surface: "s1", focus: "dock.reply", draft: "private", anchor: { node: "main.row", offset: -27.5, text: "private" } }))
    .toEqual({ surface: "s1", focus: "dock.reply", anchor: { node: "main.row", offset: -27.5 } });
});

test("ignores malformed positions and unusable anchors", () => {
  expect(asPosition(["s1"])).toBeUndefined();
  expect(asPosition({ surface: "s1", focus: [], anchor: { node: "main.row", offset: Infinity } })).toEqual({ surface: "s1" });
});

// A viewport 600 px high whose content grows after the first frame, as a reloaded page does.
function reloaded() {
  const observers: { run: () => void }[] = [];
  vi.stubGlobal("ResizeObserver", class {
    run: () => void;
    constructor(run: () => void) { this.run = run; observers.push(this); }
    observe() {}
    disconnect() { observers.splice(observers.indexOf(this), 1); }
  });
  const host = document.createElement("div");
  const root = host.attachShadow({ mode: "open" });
  root.innerHTML = '<div class="cb-main-viewport" data-following=""><div class="cb-main-content"><div data-id="main.20"></div></div></div>'
    + '<button class="cb-main-jump"></button>';
  document.body.append(host);
  const pane = root.querySelector<HTMLElement>(".cb-main-viewport")!;
  const row = root.querySelector<HTMLElement>('[data-id="main.20"]')!;
  const layout = { height: 2200, top: 0, row: 2040 };
  Object.defineProperty(pane, "scrollHeight", { get: () => layout.height });
  Object.defineProperty(pane, "clientHeight", { get: () => 600 });
  // The browser clamps the scroll to the content's end.
  Object.defineProperty(pane, "scrollTop", { get: () => layout.top, set: value => { layout.top = Math.max(0, Math.min(value, layout.height - 600)); } });
  pane.getBoundingClientRect = () => ({ top: 0 }) as DOMRect;
  row.getBoundingClientRect = () => ({ top: layout.row - layout.top }) as DOMRect;
  row.getClientRects = () => [{}] as unknown as DOMRectList;
  const grow = (height: number) => { layout.height = height; for (const observer of [...observers]) observer.run(); };
  return { root, pane, layout, grow, observers };
}

test("a restored row keeps its offset while the first layout grows", () => {
  vi.useFakeTimers();
  const { root, layout, grow } = reloaded();
  restorePosition(root, {} as ViewStore, { surface: "s1", anchor: { node: "main.20", offset: -71 } });
  // The row would sit at 2111 px: the 2200 px content clamps it to its end, 1600.
  expect(layout.top).toBe(1600);
  grow(2800);
  expect(layout.top).toBe(2111);
});

test("the hold ends when the person scrolls or after a second", () => {
  vi.useFakeTimers();
  const first = reloaded();
  restorePosition(first.root, {} as ViewStore, { surface: "s1", anchor: { node: "main.20", offset: -71 } });
  first.pane.dispatchEvent(new Event("wheel"));
  expect(first.observers).toHaveLength(0);

  const second = reloaded();
  restorePosition(second.root, {} as ViewStore, { surface: "s1", anchor: { node: "main.20", offset: -71 } });
  vi.advanceTimersByTime(1000);
  expect(second.observers).toHaveLength(0);
});

test("a press on the jump to the end, outside the pane, ends the hold", () => {
  vi.useFakeTimers();
  const { root, pane, layout, grow } = reloaded();
  restorePosition(root, {} as ViewStore, { surface: "s1", anchor: { node: "main.20", offset: -71 } });
  root.querySelector(".cb-main-jump")!.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  pane.scrollTop = 1600;
  grow(2800);
  expect(layout.top).toBe(1600);
});
