// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act, fireEvent } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { killMs } from "../tsp/kinds/tray";
import { webReplayRoles } from "../tsp/role-names";
import { isPaneReport } from "./tsp-fixture";

const fixture = Array.from(parseRecording(readFileSync("fixtures/kinds/tray.jsonl", "utf8")), webReplayRoles).filter(message => message.dir === "out");
/** The room the transcript keeps, in px. */
const transcript = 200;

function mount() {
  const host = document.createElement("main");
  document.body.append(host);
  const sent: Record<string, unknown>[] = [];
  const tsp = mountTsp(host, { send: message => { if (message.verb === "e" && !isPaneReport(message)) sent.push(message.body); } });
  act(() => { for (const message of fixture) tsp.accept(message); });
  let sequence = 1;
  const frame = (...ops: unknown[][]) => act(() => tsp.accept({ dir: "out", verb: "f", body: { sf: "s1", s: ++sequence, ops } }));
  const shadow = () => host.firstElementChild!.shadowRoot!;
  const $ = (selector: string) => shadow().querySelector<HTMLElement>(selector);
  const menu = (ref: string) => act(() => { fireEvent.contextMenu($(`[data-id="dock.tray.${ref}"]`)!); });
  const rows = () => [...shadow().querySelectorAll(".pop > .mi")].map(row => row.textContent);
  const done = () => { act(() => tsp.dispose()); host.remove(); };
  return { sent, frame, $, menu, rows, done };
}

afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

test("Kill goes only on a second press within three seconds", () => {
  vi.useFakeTimers();
  const view = mount();
  const kill = () => {
    view.menu("cedar");
    act(() => { fireEvent.click(view.$(".pop > .mi.danger")!); });
  };
  kill();
  expect(view.$(".cb-tray-kill")?.textContent).toBe("Kill? Press again");
  act(() => vi.advanceTimersByTime(killMs));
  expect(view.$(".cb-tray-kill")).toBeNull();
  // Kill after the three seconds asks again.
  kill();
  expect(view.sent).toEqual([]);
  act(() => vi.advanceTimersByTime(killMs - 1));
  // Kill in the menu is the second press too.
  kill();
  expect(view.sent).toEqual([{ ev: "action", id: "dock.tray", act: "tray.kill", value: "cedar", sf: "s1" }]);
  expect(view.$(".cb-tray-kill")).toBeNull();
  view.done();
});

test("a frame that makes the tray read-only, stops the agent or drops its card disarms Kill and the menu", () => {
  const view = mount();
  const arm = () => {
    view.menu("cedar");
    act(() => { fireEvent.click(view.$(".pop > .mi.danger")!); });
    expect(view.$(".cb-tray-kill")).not.toBeNull();
  };
  arm();
  view.frame(["set", "dock.tray", { readonly: true }]);
  expect(view.$(".cb-tray-kill")).toBeNull();
  view.frame(["set", "dock.tray", { readonly: false }]);
  // The confirm does not come back with the right to kill.
  expect(view.$(".cb-tray-kill")).toBeNull();
  arm();
  view.frame(["set", "dock.tray.cedar", { status: "stopped" }]);
  expect(view.$(".cb-tray-kill")).toBeNull();
  view.frame(["set", "dock.tray.cedar", { status: "running" }]);
  arm();
  view.frame(["del", "dock.tray.cedar"]);
  expect(view.$(".cb-tray-kill")).toBeNull();
  // An open menu goes with its card's offer: a stopped job's menu loses Cancel, a dropped card's menu closes.
  view.menu("cedar/b1");
  view.frame(["set", "dock.tray.cedar/b1", { status: "stopped" }]);
  expect(view.rows()).toEqual(["Open", "Dismiss", "Dismiss All Finished"]);
  view.frame(["del", "dock.tray.cedar/b1"]);
  expect(view.$(".pop")).toBeNull();
  expect(view.sent).toEqual([]);
  view.done();
});

test("each card's menu offers what Tern's offers; the done card has none; a read-only tray offers only Open", () => {
  const view = mount();
  const menus = Object.fromEntries(["cedar", "finch", "moss", "cedar/b1", "wren", "juniper"].map(ref => {
    view.menu(ref);
    const rows = view.rows();
    act(() => { fireEvent.pointerDown(view.$(".cb-tray-backdrop")!); });
    return [ref, rows];
  }));
  expect(menus).toEqual({
    cedar: ["Open chat", "Steer…", "Stop turn", "Kill"],
    finch: ["Open chat", "Kill", "Dismiss", "Dismiss All Finished"],
    moss: ["Open chat", "Steer…", "Stop turn", "Kill"],
    "cedar/b1": ["Open", "Cancel"],
    wren: ["Open chat", "Dismiss", "Dismiss All Finished"],
    juniper: ["Open chat", "Kill", "Dismiss", "Dismiss All Finished"],
  });
  view.menu("done");
  expect(view.$(".pop")).toBeNull();
  view.frame(["set", "dock.tray", { readonly: true }]);
  view.menu("cedar");
  expect(view.rows()).toEqual(["Open chat"]);
  expect(view.$(".cb-tray-tape")).toBeNull();
  // Escape closes the menu and reaches no one.
  act(() => { fireEvent.keyDown(view.$(".pop > .mi")!, { key: "Escape" }); });
  expect(view.$(".pop")).toBeNull();
  expect(view.sent).toEqual([]);
  view.done();
});

test("the viewed agent's card is marked, MAIN is the way back, and the counts count the done card's agents", () => {
  const view = mount();
  expect(view.$('[data-id="dock.tray.juniper"]')!.className).toContain("viewed");
  expect(view.$(".cb-tray-main")!.className).toContain("live");
  expect([...view.$(".cb-tray-counts")!.children].map(span => `${span.getAttribute("data-status")} ${span.textContent}`))
    .toEqual(["failed 1", "queued 1", "running 3", "done 4", "stopped 1"]);
  // Without the viewing header MAIN only says where the user is.
  view.frame(["del", "dock.line.focus"]);
  expect(view.$(".cb-tray-main")!.className).not.toContain("live");
  expect(view.$(".viewed")).toBeNull();
  act(() => { fireEvent.click(view.$(".cb-tray-main")!); });
  expect(view.sent).toEqual([]);
  view.done();
});

test("the cards come in a quarter second after the tray stops being quiet and fold nearly a second after it turns quiet", () => {
  vi.useFakeTimers();
  const view = mount();
  const cards = () => !!view.$(".cb-tray-cards");
  // While the composer views an agent the tray holds its cards up, quiet or not.
  view.frame(["set", "dock.tray", { quiet: true }]);
  act(() => vi.advanceTimersByTime(5000));
  expect(cards()).toBe(true);
  view.frame(["del", "dock.line.focus"]);
  act(() => vi.advanceTimersByTime(949));
  expect(cards()).toBe(true);
  act(() => vi.advanceTimersByTime(1));
  expect(cards()).toBe(false);
  expect(view.$(".cb-tray-dots")!.children).toHaveLength(8);
  view.frame(["set", "dock.tray", { quiet: false }]);
  act(() => vi.advanceTimersByTime(249));
  expect(cards()).toBe(false);
  act(() => vi.advanceTimersByTime(1));
  expect(cards()).toBe(true);
  view.frame(["set", "dock.tray", { quiet: true }]);
  // Never under the user: the pointer in the tray holds the cards.
  act(() => { fireEvent.pointerEnter(view.$('[data-id="dock.tray"]')!); });
  act(() => vi.advanceTimersByTime(5000));
  expect(cards()).toBe(true);
  act(() => { fireEvent.pointerLeave(view.$('[data-id="dock.tray"]')!); });
  act(() => vi.advanceTimersByTime(950));
  expect(cards()).toBe(false);
  // A click on a dot brings the cards in while the user stays.
  act(() => { fireEvent.click(view.$(".cb-tray-pip")!); });
  expect(cards()).toBe(true);
  expect(view.sent).toEqual([]);
  view.done();
});

test("a short pane shrinks the cards to one line, then to the dots, so the transcript keeps 200 px", () => {
  let viewport = 1000;
  let fullTierHeight = 88;
  const observers: (() => void)[] = [];
  vi.stubGlobal("ResizeObserver", class { constructor(run: () => void) { observers.push(run); } observe() {} disconnect() {} });
  // Supply the viewport and the measured full tier because jsdom does not lay them out.
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get(this: HTMLElement) { return this.classList.contains("cb-main-viewport") ? viewport : 0; } });
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", { configurable: true, get(this: HTMLElement) { return this.classList.contains("cb-tray-fit") ? fullTierHeight : 0; } });
  try {
    const view = mount();
    const tray = () => view.$('[data-id="dock.tray"]')!.classList;
    const resize = (px: number) => { viewport = px; act(() => observers.forEach(run => run())); };
    expect(tray().contains("tier-full") && tray().contains("peek")).toBe(true);
    // No room for the closer look: a click closes the one that shows and opens the card.
    resize(transcript + 100);
    expect(tray().contains("tier-full") && !tray().contains("peek")).toBe(true);
    act(() => { fireEvent.click(view.$('[data-id="dock.tray.moss"]')!); });
    expect(view.sent.map(e => `${e.act} ${e.value}`)).toEqual(["tray.peek ", "tray.open moss"]);
    fullTierHeight = 110;
    resize(transcript + 100);
    expect(tray().contains("tier-row")).toBe(true);
    resize(transcript + 50);
    expect(tray().contains("tier-row")).toBe(true);
    expect(view.$(".cb-tray-card.line")!.dataset.id).toBe("dock.tray.moss");
    resize(transcript + 10);
    expect(tray().contains("tier-row")).toBe(true);
    act(() => { fireEvent.keyDown(view.$(".cb-ime")!, { key: "Tab" }); });
    expect(tray().contains("tier-dots")).toBe(true);
    view.done();
  } finally {
    delete (HTMLElement.prototype as { clientHeight?: number }).clientHeight;
    delete (HTMLElement.prototype as { offsetHeight?: number }).offsetHeight;
  }
});
