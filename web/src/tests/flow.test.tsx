// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { act } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { parseRecording } from "../link";
import { mountTsp, type Message } from "../tsp";

const out = (verb: string, body: unknown): Message => ({ dir: "out", verb, body });
const frame = (s: number, ops: unknown, sf = "s") => out("f", { sf, s, ops });
const first = frame(1, [["add", "line", "s", null, { id: "line", k: "text", p: { text: "1" } }]]);
const text = (s: number) => frame(s, [["set", "line", { text: String(s) }]]);
const show = () => document.dispatchEvent(new Event("visibilitychange"));

function client(initiallyHidden = false) {
  let hidden = initiallyHidden;
  vi.spyOn(document, "hidden", "get").mockImplementation(() => hidden);
  const host = document.createElement("main");
  const content = () => host.firstElementChild?.shadowRoot?.querySelector('[data-id="line"]')?.textContent;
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
  return { tsp, content, sent, receipts,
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
  const recording = [...parseRecording(readFileSync("fixtures/paper-kite.jsonl", "utf8"))];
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

test("operation errors return credit; discarded envelopes and non-listening surfaces do not", async () => {
  const view = client();
  act(() => { view.hello(); view.open(); view.open("passive", false); });
  const invalid = (s: number) => frame(s, [["set", "missing", { text: "no" }]]);
  await view.play([first, invalid(2), invalid(3), invalid(4), text(5)], "s");
  expect(view.sent).toContainEqual(expect.objectContaining({ ev: "error", sf: "s" }));
  const latest = view.receipts.length;
  await act(async () => {
    view.tsp.accept(frame(1, [], "passive"));
    view.tsp.accept(frame(6, "invalid envelope"));
    view.tsp.accept(frame(1, [], "not-open"));
  });
  expect(view.receipts).toHaveLength(latest);
  view.dispose();
});
