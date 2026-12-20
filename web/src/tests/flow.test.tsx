// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, test, vi } from "vitest";
import { parseRecording } from "../link/recording";
import { mountTsp, type Message } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";

const out = (verb: string, body: unknown): Message => ({ dir: "out", verb, body });
const frame = (s: number, ops: unknown, sf = "s") => out("f", { sf, s, ops });
const first = frame(1, [["add", "line", "s", null, { id: "line", k: "text", p: { text: "1" } }]]);
const text = (s: number) => frame(s, [["set", "line", { text: String(s) }]]);
const show = () => document.dispatchEvent(new Event("visibilitychange"));

function client(initiallyHidden = false) {
  let hidden = initiallyHidden;
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  const host = document.createElement("main");
  const node = (id: string) => host.firstElementChild?.shadowRoot?.querySelector<HTMLElement>(`[data-id="${id}"]`);
  const content = () => node("line")?.textContent;
  const sent: unknown[] = [];
  const receipts: { sf: string; s: number; drawn?: string | null }[] = [];
  let credits = 0;
  const tsp = mountTsp(host, { send(message) {
    sent.push(message.body);
    if (message.verb === "r") credits = message.body.credits;
    if (message.verb === "e" && message.body.ev === "ack" && "s" in message.body && typeof message.body.s === "number" && message.body.sf) {
      receipts.push({ sf: message.body.sf, s: message.body.s, drawn: content() });
    }
  } });
  return { tsp, node, content, sent, receipts,
    open(sf = "s", listen = true) { tsp.accept(out("o", { id: sf, listen })); },
    hello() { tsp.accept(out("q", { q: "hello", v: [1] })); },
    hidden(value: boolean) { hidden = value; show(); },
    async play(messages: Message[], sf: string) {
      expect(credits).toBe(2);
      // The SDK will not put a third unacknowledged frame on the wire.
      let next = 0;
      while (next < messages.length) {
        const acked = receipts.filter(receipt => receipt.sf === sf).at(-1)?.s ?? 0;
        const end = Math.min(messages.length, acked + credits);
        expect(end).toBeGreaterThan(next);
        await act(async () => { while (next < end) tsp.accept(messages[next++]); });
      }
      expect(receipts.at(-1)).toMatchObject({ sf, s: messages.length });
    },
    dispose() { act(() => tsp.dispose()); },
  };
}

afterEach(() => vi.restoreAllMocks());

test("the recorded day streams through two credits; a batch acknowledges only its final drawn frame", async () => {
  const view = client();
  const recording = Array.from(parseRecording(readFileSync("fixtures/paper-kite.jsonl", "utf8")), webReplayRoles);
  act(() => {
    for (const record of recording) if (record.dir === "out" && (record.verb === "q" || record.verb === "o")) view.tsp.accept(record);
  });
  await view.play(recording.filter(r => r.dir === "out" && r.verb === "f"), "s1");
  expect(view.receipts[0]).toMatchObject({ sf: "s1", s: 2 });
  view.dispose();
});

test("initially hidden pane returns credits and draws only the latest frame when shown", async () => {
  const view = client(true);
  act(() => { view.hello(); view.open(); });
  expect(view.sent[1]).toMatchObject({ ev: "resize", visible: false });
  await view.play([first, ...Array.from({ length: 99 }, (_, i) => text(i + 2))], "s");
  expect(view.content()).toBeUndefined();
  expect(view.receipts).toHaveLength(100);
  await act(async () => view.hidden(false));
  expect(view.content()).toBe("100");
  expect(view.receipts).toHaveLength(100);
  expect(view.sent.at(-1)).toEqual({ ev: "visible", visible: true });
  view.dispose();
});

test("ACK follows commit; hiding flushes the pending credit without waiting for a commit", async () => {
  const view = client();
  await act(async () => { view.hello(); view.open(); view.tsp.accept(first); view.tsp.accept(text(2)); });
  expect(view.receipts).toEqual([{ sf: "s", s: 2, drawn: "2" }]);
  await act(async () => {
    view.tsp.accept(text(3));
    expect(view.receipts).toHaveLength(1);
    view.hidden(true);
    expect(view.receipts.at(-1)).toEqual({ sf: "s", s: 3, drawn: "2" });
    view.tsp.accept(text(4));
  });
  expect(view.receipts.map(receipt => receipt.s)).toEqual([2, 3, 4]);
  await act(async () => view.hidden(false));
  expect(view.content()).toBe("4");
  view.dispose();
});

test("placement waits for one animation frame, holds credit, and cancels on close", async () => {
  const callbacks = new Map<number, FrameRequestCallback>();
  let request = 0;
  vi.spyOn(window, "requestAnimationFrame").mockImplementation(callback => {
    callbacks.set(++request, callback);
    return request;
  });
  vi.spyOn(window, "cancelAnimationFrame").mockImplementation(id => { callbacks.delete(id); });
  const draw = () => act(async () => {
    const pending = [...callbacks.values()];
    callbacks.clear();
    pending.forEach(callback => callback(0));
  });
  const view = client();
  await act(async () => { view.hello(); view.open(); view.tsp.accept(first); });
  await draw();
  const reveal = (s: number) => frame(s, [["reveal", "line", "start"]]);
  await act(async () => { view.tsp.accept(reveal(2)); view.tsp.accept(text(3)); });
  expect(view.content()).toBe("3");
  expect(view.receipts.map(receipt => receipt.s)).toEqual([1]);
  expect(callbacks.size).toBe(1);
  await draw();
  expect(view.receipts.map(receipt => receipt.s)).toEqual([1, 3]);

  await act(async () => view.tsp.accept(reveal(4)));
  expect(callbacks.size).toBe(1);
  await act(async () => view.hidden(true));
  expect(view.receipts.map(receipt => receipt.s)).toEqual([1, 3, 4]);
  await act(async () => view.hidden(false));
  await act(async () => view.tsp.accept(out("x", { id: "s" })));
  expect(callbacks.size).toBe(0);
  await draw();
  expect(view.receipts.map(receipt => receipt.s)).toEqual([1, 3, 4]);
  view.dispose();
});

test("closing before the first placement leaves firstDraw for the next connected surface", async () => {
  vi.useFakeTimers();
  const host = document.body.appendChild(document.createElement("main"));
  const firstDraw = vi.fn();
  const tsp = mountTsp(host, { firstDraw, send() {} });
  const open = (id: string) => act(async () => {
    tsp.accept(out("o", { id }));
    tsp.accept(frame(1, [["add", "line", id, null, { id: "line", k: "text", p: { text: id } }], ["reveal", "line", "start"]], id));
  });
  try {
    await open("s");
    expect(firstDraw).not.toHaveBeenCalled();
    await act(async () => tsp.accept(out("x", { id: "s" })));
    await act(async () => vi.advanceTimersToNextFrame());
    expect(firstDraw).not.toHaveBeenCalled();
    await open("replacement");
    await act(async () => vi.advanceTimersToNextFrame());
    expect(firstDraw).toHaveBeenCalledTimes(1);
  } finally {
    act(() => tsp.dispose());
    host.remove();
    vi.useRealTimers();
  }
});

test("operation errors return credit; discarded envelopes and non-listening surfaces do not", async () => {
  const view = client();
  act(() => { view.hello(); view.open(); view.open("passive", false); });
  const invalid = (s: number) => frame(s, [["set", "missing", { text: "no" }]]);
  await view.play([first, invalid(2), invalid(3), invalid(4), text(5)], "s");
  expect(view.content()).toBe("5");
  expect(view.sent.filter(event => (event as { ev?: string }).ev === "error")).toEqual([2, 3, 4].map(s =>
    ({ ev: "error", sf: "s", s, op: 0, msg: "Unknown ID: missing" })));
  const latest = view.receipts.length;
  await act(async () => {
    view.tsp.accept(frame(1, [["focus", "passive-missing"]], "passive"));
    view.tsp.accept(frame(6, "invalid envelope"));
    view.tsp.accept(frame(1, [], "not-open"));
  });
  expect(view.receipts).toHaveLength(latest);
  expect(view.sent).not.toContainEqual(expect.objectContaining({ ev: "error", sf: "passive" }));
  expect(view.sent).toContainEqual({ ev: "error", sf: "s", s: 6, msg: "Expected frame operations" });
  expect(view.sent).toContainEqual({ ev: "error", sf: "not-open", s: 1, msg: "Frame surface is not open" });
  await act(async () => view.tsp.accept(text(7)));
  expect(view.content()).toBe("7");
  view.dispose();
});

test("startup focus on the not-yet-drawn editor does not suppress the first frame or its button", async () => {
  const view = client();
  await act(async () => {
    view.hello(); view.open();
    // Before task 1870 the SDK sent this focus in a frame before the first draw.
    view.tsp.accept(frame(1, [["focus", "dock.line.ed"]]));
  });
  expect(view.sent.slice(-2)).toEqual([
    { ev: "error", sf: "s", s: 1, op: 0, msg: "Unknown ID: dock.line.ed" },
    { ev: "ack", sf: "s", s: 1 },
  ]);
  await act(async () => view.tsp.accept(frame(2, [
    ["add", "dock.line.ed", "s", null, { id: "dock.line.ed", k: "editor" }],
    ["set", "missing", { text: "not logged" }],
    ["add", "open", "s", null, { id: "open", k: "button", p: { text: "Open", actions: { click: "open" } } }],
  ])));
  expect(view.sent.slice(-2)).toEqual([
    { ev: "error", sf: "s", s: 2, op: 1, msg: "Unknown ID: missing" },
    { ev: "ack", sf: "s", s: 2 },
  ]);
  expect(view.node("dock.line.ed")).toBeTruthy();
  await userEvent.setup().click(view.node("open")!);
  expect(view.sent.at(-1)).toEqual({ ev: "action", sf: "s", id: "open", act: "open" });
  view.dispose();
});

test("sequence-free frames apply without credit, and separate commits echo repeated or decreasing sequence tags", async () => {
  const view = client();
  await act(async () => { view.hello(); view.open(); view.tsp.accept(first); });
  for (const [s, label] of [[undefined, "no s"], ["bad", "string s"], [-1, "negative s"]] as const) {
    await act(async () => view.tsp.accept(out("f", { sf: "s", s, ops: [["focus", "missing"], ["set", "line", { text: label }]] })));
    expect(view.sent.at(-1)).toEqual({ ev: "error", sf: "s", s: 0, op: 0, msg: "Unknown ID: missing" });
    expect(view.content()).toBe(label);
  }
  expect(view.receipts.map(receipt => receipt.s)).toEqual([1]);
  for (const s of [7, 7, 3]) await act(async () => view.tsp.accept(text(s)));
  expect(view.receipts).toEqual([1, 7, 7, 3].map(s => ({ sf: "s", s, drawn: String(s) })));
  view.dispose();
});
