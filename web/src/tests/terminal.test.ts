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
  expect(reports.capabilities()).toEqual({ apc: 65_536, credits: 2, cols: 80, cell: { w: 8, h: 18 },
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
