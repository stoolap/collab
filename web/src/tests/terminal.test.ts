// @vitest-environment jsdom
import { afterEach, expect, test, vi } from "vitest";
import { terminalReports, type TerminalEvent } from "../tsp/terminal";

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

test("hello and pane reports use SDK field names and stop when the last surface closes", () => {
  let width = 640;
  let hidden = true;
  let resize!: () => void;
  const observe = vi.fn(), disconnect = vi.fn();
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { resize = callback; }
    observe = observe;
    disconnect = disconnect;
  });
  const motion = Object.assign(new EventTarget(), { matches: true });
  vi.stubGlobal("matchMedia", vi.fn(() => motion));
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ measureText: () => ({ width: 8 }) } as unknown as CanvasRenderingContext2D);
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  const host = document.createElement("main");
  vi.spyOn(host, "clientWidth", "get").mockImplementation(() => width);
  const sent: TerminalEvent[] = [];
  const reports = terminalReports(host, event => sent.push(event));
  expect(reports.capabilities()).toEqual({ apc: 65_536, credits: 8, cols: 80, cell: { w: 8, h: 18 },
    hour12: new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions().hour12, reduceMotion: true });
  reports.theme(true);
  expect(sent).toEqual([]);
  reports.setActive(true);
  expect(observe).toHaveBeenCalledWith(host);
  expect(sent).toEqual([{ ev: "resize", cols: 80, cell: { w: 8, h: 18 }, visible: false }]);

  hidden = false;
  reports.visibility();
  reports.visibility();
  width = 0;
  resize();
  width = 647;
  resize();
  width = 480;
  resize();
  motion.matches = false;
  motion.dispatchEvent(new Event("change"));
  reports.theme(true);
  expect(sent.slice(1)).toEqual([
    { ev: "visible", visible: true },
    { ev: "resize", cols: 60, cell: { w: 8, h: 18 }, visible: true },
    { ev: "motion", reduce: false },
    { ev: "theme", dark: true },
  ]);

  reports.dispose();
  expect(disconnect).toHaveBeenCalledOnce();
  width = 320;
  hidden = true;
  resize();
  reports.visibility();
  motion.dispatchEvent(new Event("change"));
  reports.theme(false);
  expect(sent).toHaveLength(5);
});

test("the mounted mono font updates the cell after loading and stops after dispose", () => {
  const host = document.createElement("main");
  host.style.setProperty("--tsp-mono", '"Page Mono", monospace');
  vi.spyOn(host, "clientWidth", "get").mockReturnValue(1100);
  const fonts = Object.assign(new EventTarget(), { load: vi.fn().mockResolvedValue([]) });
  vi.stubGlobal("ResizeObserver", undefined);
  const doc = host.ownerDocument;
  Object.defineProperty(doc, "fonts", { configurable: true, value: fonts });
  let advance = 8;
  const ctx = { font: "", measureText: () => ({ width: advance }) };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(ctx as unknown as CanvasRenderingContext2D);
  const sent: TerminalEvent[] = [];
  const reports = terminalReports(host, event => sent.push(event));
  try {
    expect(reports.capabilities().cols).toBe(137); // Pane width, not the 880px Reader measure.
    expect(ctx.font).toBe('13px "Page Mono", monospace');
    reports.setActive(true);
    expect(fonts.load).toHaveBeenCalledWith(ctx.font, "0");
    advance = 7.8;
    fonts.dispatchEvent(new Event("loadingdone"));
    expect(sent.at(-1)).toMatchObject({ ev: "resize", cols: 141, cell: { w: 7.8, h: 18 } });
    // A different cell still merits a report when rounding keeps the same cols.
    advance = 7.79;
    fonts.dispatchEvent(new Event("loadingdone"));
    fonts.dispatchEvent(new Event("loadingdone"));
    expect(sent).toHaveLength(3);
    expect(sent.at(-1)).toMatchObject({ ev: "resize", cols: 141, cell: { w: 7.79, h: 18 } });
    reports.dispose();
    advance = 7;
    fonts.dispatchEvent(new Event("loadingdone"));
    expect(sent).toHaveLength(3);
  } finally {
    reports.dispose();
    Reflect.deleteProperty(doc, "fonts");
  }
});
